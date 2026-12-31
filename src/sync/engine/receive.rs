//! サーバーの変更を受け取り、端末のファイルを書き、外し、名前を変える。
use super::plan::Plan;
use super::send::Answers;
use super::{
    Base, Halted, Incoming, Outgoing, Refused, Round, Skip, between, group_len, hash, max_bytes, stopped,
};
use crate::store::{
    self, Doubtful, Replacement, Stamp, conflict_path, daily_start, is_empty_note, merge_note, wait_for_disk,
    writing_after_others,
};
use crate::sync::files::{
    file_name, join, keys_in, name_on_disk, names_in, parent, removed_path, write_durably,
};
use crate::sync::moves::is_moved_text;
use crate::sync::scan::is_gone;
use crate::sync::{Changes, Entry, Failure, Kind, Local, Merging, Record, Row, Transport, Unknown, key};
use jiff::ToSpan as _;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// これより先の未来の日時のファイルは、書き終わったかが分かるまで待たない。ずっと分からないことがある。
const FUTURE: Duration = Duration::from_secs(60);

/// 1 つのファイルを書けなかった理由。
pub(super) enum Failed {
    /// ほかのファイルは続ける。
    One(io::Error),
    All(Halted),
}

impl From<io::Error> for Failed {
    fn from(e: io::Error) -> Failed {
        Failed::One(e)
    }
}

impl From<ErrorKind> for Failed {
    fn from(kind: ErrorKind) -> Failed {
        Failed::One(kind.into())
    }
}

/// 鍵を取る前に読んだ、手元のファイル。
pub(super) struct Seen {
    /// リンクをたどった先。
    target: PathBuf,
    pub(super) body: Vec<u8>,
    /// 同じなら中身も同じとみなせるときだけある。
    pub(super) stamp: Option<Stamp>,
}

/// 手元の内容と、サーバーの内容をまとめた結果。
enum Tried {
    Merged(Vec<u8>),
    /// まとめられない。控えに回す。
    Apart,
    /// 手元のファイルが変わったばかり。何もせず、次の回に試す。
    TooEarly,
}

impl<T: Transport> Round<'_, T> {
    /// 別のサーバーなら、覚えたことを捨てて、初めての同期にする。
    pub(super) fn meet_server(&mut self) -> Result<(), Halted> {
        let server = self.remote.status().map_err(|e| Some(stopped(e)))?;
        if self.record.server != server {
            self.record = Record::new(server, &self.places.folder);
            self.waiting.clear();
            self.is_dirty = true;
            *self.full = Refused::default();
            // 消せずに残っても、どの行の元にもならない
            let _ = self.bases.clear();
        }
        self.full.follow(self.remote.usage());
        // 覚えられないなら、何かを動かす前にやめる
        self.save()
    }

    /// サーバーの変更を `waiting` に入れる。前から待っているものより新しい行が来たら true。
    pub(super) fn receive(&mut self) -> Result<bool, Halted> {
        self.received_at = SystemTime::now();
        let stale = std::mem::take(&mut self.stale);
        let Changes { rows, unknown, next: since } =
            self.remote.changes(self.record.since).map_err(|e| Some(stopped(e)))?;
        let seqs = rows.iter().map(|row| row.seq).chain(unknown.iter().map(|row| row.seq));
        self.trust_refusals(stale, seqs.collect());
        let mut is_new = false;
        for row in rows {
            is_new |= !self.sent.contains(&row.seq) && self.wait_for(row);
        }
        for row in unknown {
            is_new |= self.set_aside(row);
        }
        self.sent.clear();
        if since != self.record.since {
            self.record.since = since;
            self.is_dirty = true;
        }
        Ok(is_new)
    }

    /// 断られた要求が 1 度も届いていないと分かれば、`doubts` から除く。同じものをまとめ直せる。
    /// 答えは断られても、その前に通信がやり直されて、1 度は届いていたのかもしれない。そのときの行は、断られたときの行に
    /// 置き換わったので、受け取った変更の `seq` が 1 つ抜ける。抜けがなければ、届いていない。
    fn trust_refusals(&mut self, stale: BTreeMap<String, (String, u64)>, seqs: BTreeSet<u64>) {
        let mut until = self.record.since + 1;
        while seqs.contains(&until) || self.sent.contains(&until) {
            until += 1;
        }
        for (key, (hash, seq)) in stale {
            if (self.record.since + 1..=until).contains(&seq) {
                self.undoubt(&key, |doubt| doubt.sent.retain(|sent, _| *sent != hash));
            }
        }
    }

    /// 自分の要求でできた行を、後で受け取らないようにする。
    /// 自分の削除が後から届くと、その間に戻したファイルを、もう一度外してしまう。
    pub(super) fn pass(&mut self, seq: u64) {
        if seq > self.record.since {
            self.sent.insert(seq);
        }
        // すぐ次の `seq` なら、間にほかの行はない
        while self.sent.remove(&(self.record.since + 1)) {
            self.record.since += 1;
        }
    }

    /// もう当てたか、もっと新しい行があるなら、何もせず false。
    pub(super) fn wait_for(&mut self, row: Row) -> bool {
        let key = key(&row.path);
        if self.newest(&key) >= Some(row.seq) {
            return false;
        }
        self.record.unknown.remove(&key);
        self.waiting.insert(key, row);
        self.is_dirty = true;
        true
    }

    /// 知らない種類の行を取っておく。そのファイルには、知っている種類の新しい行が来るまで、何もしない。
    fn set_aside(&mut self, row: Unknown) -> bool {
        let key = key(&row.path);
        if self.newest(&key) >= Some(row.seq) {
            return false;
        }
        self.waiting.remove(&key);
        self.record.unknown.insert(key, row);
        self.is_dirty = true;
        true
    }

    /// これまでに見た行の `seq`。
    fn newest(&self, key: &str) -> Option<u64> {
        let seqs = [
            self.record.files.get(key).map(|entry| entry.seq),
            self.waiting.get(key).map(|row| row.seq),
            self.record.unknown.get(key).map(|row| row.seq),
        ];
        seqs.into_iter().flatten().max()
    }

    /// 記録とファイルを合わせ、待っていた行を終わりにする。
    pub(super) fn remember(&mut self, key: &str, path: String, row: &Row, stamp: Option<Stamp>) {
        let entry = Entry { path, seq: row.seq, hash: row.hash.clone(), stamp };
        self.record.files.insert(key.to_owned(), entry);
        if self.waiting.get(key).is_some_and(|waiting| waiting.seq <= row.seq) {
            self.waiting.remove(key);
        }
        let now = self.received_at;
        self.undoubt(key, |doubt| doubt.answer(row.seq, now));
        self.is_dirty = true;
    }

    pub(super) fn forget(&mut self, key: &str) {
        self.is_dirty |= self.record.files.remove(key).is_some()
            | self.waiting.remove(key).is_some()
            | self.record.doubts.remove(key).is_some();
    }

    /// 中身がサーバーと同じになっているものの、記録と、名前の書き方を合わせる。
    pub(super) fn accept(&mut self, same: Vec<(String, Local, Row)>) -> Result<(), Halted> {
        for (key, local, row) in same {
            self.check_stop()?;
            let _writing = writing_after_others();
            self.check_root()?;
            self.touch(&local.file);
            let path = self.respell(&local, &row.path);
            let stamp = local.stamp.filter(|_| path == local.path);
            self.remember(&key, path, &row, stamp);
        }
        Ok(())
    }

    /// 受け取って、端末に書く。新しい行が来ていて、やり直すべきなら true。
    pub(super) fn download(&mut self, plan: &mut Plan) -> Result<bool, Halted> {
        let mut again = false;
        plan.incoming.sort_by_key(|file| file.row.kind == Kind::Image);
        let mut rest = plan.incoming.as_slice();
        while !rest.is_empty() {
            self.check_stop()?;
            let (group, after) = rest.split_at(group_len(rest.iter().map(|file| file.row.size)));
            rest = after;
            let rows: Vec<Row> = group.iter().map(|file| file.row.clone()).collect();
            let mut answers = Answers::default();
            let bodies = self.remote.get(&rows);
            self.there = keys_in(&self.places.folder);
            self.check_root()?;
            for (file, _) in group.iter().zip(&bodies).filter(|(_, body)| body.is_ok()) {
                self.doubt_change(&file.key, Some(file.row.hash.clone()));
            }
            self.save()?;
            let before = self.report.written.len();
            let taken = self.take_group(group, bodies, &mut plan.outgoing, &mut answers);
            // 途中でやめても、書いた分は伝える
            if self.report.written.len() > before {
                (self.hooks.written)(&self.report.written[before..]);
            }
            taken?;
            again |= self.finish_group(answers)?;
        }
        Ok(again)
    }

    fn take_group(
        &mut self,
        group: &[Incoming],
        bodies: Vec<Result<Vec<u8>, Failure>>,
        outgoing: &mut Vec<Outgoing>,
        answers: &mut Answers,
    ) -> Result<(), Halted> {
        for (file, body) in group.iter().zip(bodies) {
            match body {
                // 移した先を知らない印は、中身で分かる。書かずに、消えたものとして決め直す
                Ok(body) if file.row.kind == Kind::Note && is_moved_text(&body) => {
                    self.marked.insert(file.row.hash.clone());
                    self.undoubt(&file.key, |doubt| doubt.change = None);
                    answers.again = true;
                }
                Ok(body) => {
                    self.check_stop()?;
                    outgoing.extend(self.take(file, &body)?);
                }
                // 行を読んだ後に消えたか、中身だけがなくなった。行は待たせておく
                Err(Failure::NotFound) => {
                    self.skipped.insert(file.row.path.clone(), Skip::NoContent);
                    answers.has_doubt = true;
                }
                Err(failure) => self.refused(&file.key, &file.row.path, failure, answers),
            }
        }
        Ok(())
    }

    /// 受け取った中身を 1 つ書く。手元が調べたときと違えば、書かずに次の回を待つ。
    /// 控えを作るか、まとめたら、送るものとして返す。
    fn take(&mut self, file: &Incoming, body: &[u8]) -> Result<Option<Outgoing>, Halted> {
        let local = self.scan.files.get(&file.key).cloned();
        self.check_root()?;
        let mut to_send = None;
        let written = match &local {
            Some(local) => self.write_over(local, file, body, &mut to_send),
            None => self.write_new_file(&file.row, body),
        };
        match written {
            Ok(Some(path)) => {
                self.report.written.push(self.places.folder.join(&path));
                self.remember(&file.key, path, &file.row, None);
                match (&to_send, self.scan.files.get_mut(&file.key)) {
                    (Some(merged), Some(local)) if merged.key == file.key => local.clone_from(&merged.local),
                    (None, Some(local)) => local.hash.clone_from(&file.row.hash),
                    _ => {}
                }
                // 前の名前が、ほかの端末の変更で戻った
                if self.moves.get(&file.key).is_some() {
                    self.reused.insert(file.key.clone(), file.row.hash.clone());
                }
            }
            Ok(None) => self.undoubt(&file.key, |doubt| (doubt.change, doubt.merging) = (None, None)),
            Err(Failed::One(e)) => self.failed(&file.row.path, &e),
            Err(Failed::All(why)) => return Err(why),
        }
        Ok(to_send)
    }

    /// 書いた後の、ディスクの上の名前を返す。書かなかったら None。
    /// 時間のかかることは鍵を取る前に済ませ、鍵を持つ間は、中身がそのままかを確かめて名前を変えるだけにする。
    fn write_over(
        &mut self,
        local: &Local,
        file: &Incoming,
        body: &[u8],
        to_send: &mut Option<Outgoing>,
    ) -> Result<Option<String>, Failed> {
        let Some(seen) = self.read_unchanged(local)? else {
            self.work_left = true;
            return Ok(None);
        };
        let merged = match self.merge(file, local, body, &seen)? {
            Tried::Merged(text) => Some(text),
            Tried::Apart => None,
            Tried::TooEarly => {
                self.work_left = true;
                return Ok(None);
            }
        };
        // 手元の変更が、すべてサーバーの中身に入っていれば、受け取るだけでよい
        let has_ours = merged.as_deref() == Some(body);
        if let Some(text) = merged.filter(|_| !has_ours)
            && let Some(written) = self.write_merged(local, file, &seen, body, &text, to_send)?
        {
            return Ok(written);
        }
        let copy = to_send;
        let new = Replacement::prepare(&seen.target, body)?.dated(modified(&file.row));
        // 印はファイルに書かないので、同じ文章があれば、人が書いたもの。ほかの端末はそれを見ずに上書きしている
        if file.keeps_both && !has_ours || is_moved_text(&seen.body) {
            let (kept, path) = self.copy_path(local);
            write_durably(&kept, &seen.body)?;
            self.touch(&kept);
            self.report.conflicts.push(kept.clone());
            (self.hooks.copied)(&kept);
            let key = key(&path);
            *copy = Some(Outgoing {
                key,
                local: Local { path, file: kept, stamp: None, ..local.clone() },
                base: 0,
                text: None,
            });
            // 置き換えた後に終わっても、移したメモの文章が控えにあると分かるよう、先に書く
            if let Err(e) = self.moved_to_copy(&file.key, copy) {
                self.take_back(&file.key, copy, &seen.body);
                return Err(e.into());
            }
        }
        let kept = copy.as_ref().map(|copy| copy.local.file.as_path());
        match self.put_over(local, &seen, new, kept, &file.row.path) {
            Ok(Some(path)) => Ok(Some(path)),
            // 読んだ後に、人が変えた。今の中身とは、次の回に合わせる。
            // 控えは、前の中身の最後の 1 つかもしれないので残す
            Ok(None) => {
                self.work_left = true;
                Ok(None)
            }
            Err(e) => {
                // 元のファイルに残っているなら、控えは要らない。残すと、次の回にもう 1 つできる
                if fs::read(&seen.target).is_ok_and(|now| now == seen.body) {
                    self.take_back(&file.key, copy, &seen.body);
                }
                Err(e)
            }
        }
    }

    /// サーバーの `body` と、手元の `seen` をまとめる。
    /// 消して作り直したメモや、空いた名前に書いたメモは、元の中身とは別のものなので、まとめない。
    fn merge(&self, file: &Incoming, local: &Local, body: &[u8], seen: &Seen) -> io::Result<Tried> {
        let base = file.base.as_ref().filter(|_| !is_moved_text(&seen.body));
        let (text, is_guessed) = match base {
            Some(Base::Known(hash)) => (self.bases.find(hash), false),
            Some(Base::Daily(date)) => (Some(daily_start(*date).into_bytes()), true),
            None => (None, false),
        };
        let Some(text) = text else { return Ok(Tried::Apart) };
        // 空のものは、画面が保存していても疑う。ほかのアプリが、書き始めに空にしたところと見分けられない
        let is_saved = !is_empty_note(&seen.body) && (self.hooks.is_saved)(&local.path, &seen.body);
        let doubtful = if is_saved {
            Doubtful::Neither
        } else if seen.stamp.is_some() {
            Doubtful::Second
        } else {
            // ほかのアプリが、まだ書いている途中かもしれない。まとめると、残りの行を消したことになる
            let is_far = fs::metadata(&seen.target)?.modified()? > SystemTime::now() + FUTURE;
            return Ok(if is_far { Tried::Apart } else { Tried::TooEarly });
        };
        let base = if is_guessed { store::Base::Guessed(&text) } else { store::Base::Known(&text) };
        let is_daily = self.daily_date(&local.path).is_some();
        let merged = merge_note(base, body, &seen.body, is_daily, doubtful);
        Ok(merged.map_or(Tried::Apart, Tried::Merged))
    }

    /// まとめた `text` に置き換えて、`write_over` と同じものを返し、送るものを `to_send` に入れる。
    /// 手元の変更は、まだほかのどこにもない。途中で終わるとなくなる書き方しかできなければ、
    /// 何も変えずに None を返し、控えに回す。
    fn write_merged(
        &mut self,
        local: &Local,
        file: &Incoming,
        seen: &Seen,
        body: &[u8],
        text: &[u8],
        to_send: &mut Option<Outgoing>,
    ) -> Result<Option<Option<String>>, Failed> {
        // 後で書いたほうの日時にする。手元の時計が進んでいたことがあっても、未来にはしない
        let time = fs::metadata(&seen.target)?.modified()?.max(modified(&file.row)).min(SystemTime::now());
        let Some(new) = Replacement::prepare(&seen.target, text)?.dated(time).at_once() else {
            return Ok(None);
        };
        // 送る前にサーバーがまた変わったら、これを元にまとめる。取っておけなければ、控えになるだけ
        let _ = self.bases.keep(body);
        let hash = hash(text);
        let doubt = self.doubt(&file.key);
        let before = doubt.change.take().and_then(|change| change.before);
        let Row { path, seq, hash: row_hash, .. } = file.row.clone();
        let row = Entry { path, seq, hash: row_hash, stamp: None };
        doubt.merging = Some(Merging { hash: hash.clone(), before, row });
        // 書いた後に終わっても、届いた中身と取り違えないよう、先に覚える
        self.save().map_err(Failed::All)?;
        let path = match self.put_over(local, seen, new, None, &file.row.path) {
            Ok(Some(path)) => path,
            Ok(None) => {
                self.work_left = true;
                return Ok(Some(None));
            }
            Err(Failed::One(e)) if e.kind() == ErrorKind::PermissionDenied => {
                // 名前を変えられない。控えを作ってから、直接書く
                self.undoubt(&file.key, |doubt| doubt.merging = None);
                self.doubt_change(&file.key, Some(file.row.hash.clone()));
                self.save().map_err(Failed::All)?;
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let at = if path == local.path { local.file.clone() } else { self.places.folder.join(&path) };
        let size = text.len() as u64;
        let local = Local { path: path.clone(), file: at, stamp: None, hash, size, kind: local.kind };
        *to_send = Some(Outgoing { key: file.key.clone(), local, base: file.row.seq, text: None });
        #[cfg(test)]
        super::merges::add(&path, [&seen.body, body], text, matches!(file.base, Some(Base::Daily(_))));
        Ok(Some(Some(path)))
    }

    /// 手元が `seen` のままで、作った控えの `kept` も残っていれば置き換えて、ディスクの上の名前を返す。
    /// 変わっていれば None。
    fn put_over(
        &mut self,
        local: &Local,
        seen: &Seen,
        new: Replacement,
        kept: Option<&Path>,
        wanted: &str,
    ) -> Result<Option<String>, Failed> {
        between();
        let writing = writing_after_others();
        self.check_root().map_err(Failed::All)?;
        let is_kept = kept.is_none_or(|kept| has_same(kept, &seen.body, local.kind));
        if !is_kept || !self.is_still(local, seen)? {
            return Ok(None);
        }
        let written = new.commit()?;
        self.touch(&seen.target);
        let path = self.respell(local, wanted);
        drop(writing);
        written.map_or(Ok(()), |file| wait_for_disk(&file))?;
        Ok(Some(path))
    }

    /// `key` の文章を `copy` に写した。
    fn moved_to_copy(&mut self, key: &str, copy: &Option<Outgoing>) -> io::Result<()> {
        let Some(copy) = copy else { return Ok(()) };
        self.redirect(key, &copy.key)?;
        // 移した先は、調べたときにあったものだけを信じる
        self.scan.files.insert(copy.key.clone(), copy.local.clone());
        Ok(())
    }

    /// 要らなくなった控えを消す。消せないか、もう書き足されていれば、ほかの控えと同じように知らせて、送る。
    fn take_back(&mut self, key: &str, copy: &mut Option<Outgoing>, ours: &[u8]) {
        let writing = writing_after_others();
        let is_removed =
            |file: &Path| fs::read(file).is_ok_and(|now| now == ours) && fs::remove_file(file).is_ok();
        let taken = copy.take_if(|copy| is_removed(&copy.local.file));
        drop(writing);
        if let Some(taken) = taken {
            self.report.conflicts.pop();
            self.scan.files.remove(&taken.key);
            // 戻せなければ、移した先のないものとして、ただの削除になる。文章は、今の名前で送られる
            let _ = self.redirect(&taken.key, key);
        }
    }

    /// 控えのディスクの上のパスと、相対パス。
    /// 同じ秒にほかの端末が作った控えや、大文字と小文字だけが違うファイルがあれば、時刻をずらす。
    fn copy_path(&self, local: &Local) -> (PathBuf, String) {
        let mut time = self.now;
        loop {
            let kept = conflict_path(&local.file, self.conflict_label, time);
            let name = kept.file_name().unwrap_or_default().to_string_lossy();
            let path = rune_unicode::to_nfc(&join(parent(&local.path), &name)).into_owned();
            let key = key(&path);
            let is_taken = self.there.contains_key(&key) || self.newest(&key).is_some();
            if !is_taken {
                return (kept, path);
            }
            time = time.saturating_add(1.second());
        }
    }

    /// 調べたときになかったファイルを作る。その後にできていたら、書かずに None。
    fn write_new_file(&mut self, row: &Row, body: &[u8]) -> Result<Option<String>, Failed> {
        let path = &row.path;
        // 大文字と小文字を区別するディスクでは、違う書き方の名前があることもある
        match self.there.get(&key(path)) {
            Some(true) => return Err(ErrorKind::IsADirectory.into()),
            Some(false) => {
                self.work_left = true;
                return Ok(None);
            }
            None => {}
        }
        let (folder, spelling) = self.enter(parent(path))?;
        let name = file_name(path);
        let file = folder.join(name);
        if !self.is_free(&folder, name)? {
            return Ok(None);
        }
        let new = Replacement::prepare(&file, body)?.dated(modified(row));
        between();
        let writing = writing_after_others();
        self.check_root().map_err(Failed::All)?;
        if !self.is_free(&folder, name)? {
            return Ok(None);
        }
        let written = new.commit()?;
        drop(writing);
        written.map_or(Ok(()), |file| wait_for_disk(&file))?;
        self.touch(&file);
        Ok(Some(join(&spelling, name)))
    }

    /// `folder` に `name` を作ってよいか。
    pub(super) fn is_free(&mut self, folder: &Path, name: &str) -> io::Result<bool> {
        let file = folder.join(name);
        match fs::symlink_metadata(&file) {
            Ok(_) => {
                // ディスクだけが同じとみなす、別の名前のファイルなら、いつまで待っても書けない
                let is_same = names_in(folder)?.iter().any(|(_, shown)| key(shown) == key(name));
                self.work_left |= is_same;
                if is_same { Ok(false) } else { Err(ErrorKind::InvalidFilename.into()) }
            }
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            // iCloud が、中身を手元から外していれば false
            Err(_) => Ok(is_gone(&file)),
        }
    }

    /// 中身が調べたときのままで、フォルダの外を指していなければ、読んだもの。
    pub(super) fn read_unchanged(&self, local: &Local) -> io::Result<Option<Seen>> {
        // 読んでいる間に変わっても分かるよう、先に見ておく
        let now = SystemTime::now();
        let stamp = fs::metadata(&local.file).ok().and_then(|meta| Stamp::settled(&meta, now));
        let Some((target, body)) = self.read(local)? else { return Ok(None) };
        Ok((hash(&body) == local.hash).then_some(Seen { target, body, stamp }))
    }

    /// ファイルが、`seen` を読んだときのままか。鍵を持って呼ぶ。
    /// 画像は 25 MB にもなるので、様子が同じなら読まない。変わったばかりの画像では様子に頼れないので、
    /// そのときだけ読むが、直前にも読んでいるので、ディスクは待たない。
    pub(super) fn is_still(&self, local: &Local, seen: &Seen) -> io::Result<bool> {
        let look = || {
            if self.target(&local.file)?.as_ref() != Some(&seen.target) {
                return Ok(false);
            }
            let meta = fs::metadata(&seen.target)?;
            if meta.len() != seen.body.len() as u64 {
                return Ok(false);
            }
            if local.kind == Kind::Image && seen.stamp.as_ref() == Some(&Stamp::new(&meta)) {
                return Ok(true);
            }
            Ok(fs::read(&seen.target)? == seen.body)
        };
        look().or_else(|e: io::Error| if e.kind() == ErrorKind::NotFound { Ok(false) } else { Err(e) })
    }

    /// リンクをたどった先。フォルダの外なら None。途中のフォルダがリンクに変わっていても、たどって確かめる。
    fn target(&self, file: &Path) -> io::Result<Option<PathBuf>> {
        for at in file.ancestors().take_while(|at| *at != self.places.folder) {
            if fs::symlink_metadata(at)?.is_symlink() {
                let target = fs::canonicalize(file)?;
                return Ok(target.starts_with(fs::canonicalize(&self.places.folder)?).then_some(target));
            }
        }
        Ok(Some(file.to_owned()))
    }

    /// 上限を超えるものは、上限より 1 バイト多く読んだところまで。消えたか、フォルダの外を指していれば None。
    pub(super) fn read(&self, local: &Local) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
        let read = || {
            let Some(target) = self.target(&local.file)? else { return Ok(None) };
            let mut body = Vec::new();
            fs::File::open(&target)?.take(max_bytes(local.kind) + 1).read_to_end(&mut body)?;
            Ok(Some((target, body)))
        };
        read().or_else(|e: io::Error| if e.kind() == ErrorKind::NotFound { Ok(None) } else { Err(e) })
    }

    /// サーバーでのフォルダの名前から、ディスクの上のパスと名前。なければ作る。リンクの先には入らない。
    /// 大文字と小文字や濁点の書き方だけが違うフォルダが同じ場所なら、それを使う。
    pub(super) fn enter(&mut self, folder: &str) -> io::Result<(PathBuf, String)> {
        if folder.is_empty() {
            return Ok((self.places.folder.clone(), String::new()));
        }
        let (above, part) = (self.enter(parent(folder))?, file_name(folder));
        let found = match self.folders.get(folder) {
            Some(found) => found.clone(),
            None => {
                let wanted = above.0.join(part);
                let name = match name_on_disk(&above.0, part)? {
                    Some(name) => name,
                    None => fs::create_dir(&wanted).map(|()| part.into())?,
                };
                let path = join(&above.1, &rune_unicode::to_nfc(&name.to_string_lossy()));
                (above.0.join(name), path)
            }
        };
        if !fs::symlink_metadata(&found.0)?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
        self.folders.insert(folder.to_owned(), found.clone());
        Ok(found)
    }

    /// できれば `wanted` の書き方にし、ディスクの上の、本当の名前を返す。
    fn respell(&mut self, local: &Local, wanted: &str) -> String {
        if local.path == wanted {
            return local.path.clone();
        }
        let Ok(Some(path)) = self.rename(local, wanted) else { return local.path.clone() };
        self.touch(&local.file);
        self.touch(&self.places.folder.join(&path));
        if fs::symlink_metadata(&local.file).is_err() {
            self.report.removed.push(local.file.clone());
        }
        path
    }

    /// 大文字と小文字だけが違う名前に変える。変えなければ None。
    /// 端末のフォルダの名前は変えない。2 台が、互いの名前に直し続けることになるため。
    fn rename(&mut self, local: &Local, wanted: &str) -> io::Result<Option<String>> {
        let (folder, spelling) = self.enter(parent(wanted))?;
        let name = file_name(wanted);
        let wanted = join(&spelling, name);
        if wanted == local.path {
            return Ok(None);
        }
        let names = names_in(&folder)?;
        let has = |name: &str| names.iter().any(|(_, shown)| shown == name);
        if has(name) {
            // 調べた後に、人がこの名前に変えていた。大文字と小文字を区別するディスクでは、別のファイルかもしれない
            return Ok((!has(file_name(&local.path))).then_some(wanted));
        }
        fs::rename(&local.file, folder.join(name))?;
        let found = name_on_disk(&folder, name)?.ok_or(ErrorKind::NotFound)?;
        (self.hooks.renamed)(&local.file, &folder.join(&found));
        Ok(Some(join(&spelling, &rune_unicode::to_nfc(&found.to_string_lossy()))))
    }

    /// `removed` に移す。`to` は、代わりに見るべきファイル。
    pub(super) fn remove_local(
        &mut self,
        key: &str,
        local: &Local,
        to: Option<PathBuf>,
    ) -> Result<(), Halted> {
        self.check_root()?;
        match self.put_away(local, to.as_deref()) {
            Ok(true) => {
                self.forget(key);
                self.report.removed.push(local.file.clone());
            }
            Ok(false) => {
                self.work_left = true;
                self.undoubt(key, |doubt| doubt.change = None);
            }
            Err(Failed::One(e)) => self.failed(&local.path, &e),
            Err(Failed::All(why)) => return Err(why),
        }
        Ok(())
    }

    /// 調べたときのままなら移して true。別のディスクなら、写し終えてから消す。リンクは、先の中身を写す。
    fn put_away(&mut self, local: &Local, to_see: Option<&Path>) -> Result<bool, Failed> {
        let Some(seen) = self.read_unchanged(local)? else { return Ok(false) };
        let to = removed_path(&self.places.removed, &local.path, self.now)?;
        if !fs::symlink_metadata(&local.file)?.is_symlink() {
            between();
            let _writing = writing_after_others();
            self.check_root().map_err(Failed::All)?;
            if !self.is_still(local, &seen)? {
                return Ok(false);
            }
            self.tell_leaving(local, to_see);
            if fs::rename(&local.file, &to).is_ok() {
                self.touch(&local.file);
                self.touch(&to);
                return Ok(true);
            }
        }
        write_durably(&to, &seen.body)?;
        let removed = self.remove_copied(local, &seen, to_see);
        if !matches!(removed, Ok(true)) {
            // 元のファイルが残っているので、写しは要らない
            let _ = fs::remove_file(&to);
        }
        removed
    }

    /// `removed` に写した後の、元のファイルを消す。写した後に変わっていれば false。
    fn remove_copied(&mut self, local: &Local, seen: &Seen, to_see: Option<&Path>) -> Result<bool, Failed> {
        between();
        let _writing = writing_after_others();
        self.check_root().map_err(Failed::All)?;
        if !self.is_still(local, seen)? {
            return Ok(false);
        }
        self.tell_leaving(local, to_see);
        fs::remove_file(&local.file)?;
        self.touch(&local.file);
        Ok(true)
    }

    fn tell_leaving(&self, local: &Local, to_see: Option<&Path>) {
        match to_see {
            Some(to) => (self.hooks.renamed)(&local.file, to),
            None => (self.hooks.removing)(&local.file),
        }
    }
}

/// 今作った控えが、まだあるか。画像は大きいので、大きさだけを見る。
fn has_same(kept: &Path, body: &[u8], kind: Kind) -> bool {
    fs::metadata(kept).is_ok_and(|meta| meta.len() == body.len() as u64)
        && (kind == Kind::Image || fs::read(kept).is_ok_and(|now| now == body))
}

/// 受け取ったファイルに付ける更新日時。ないか、未来なら、今。
/// 書いたばかりなのに古い日時になるが、変わったことは見落とさない。記録の `stamp` は、書いた後は None なので、
/// 次に必ず中身を読む。読んだ後の `stamp` は、更新日時が 3 秒より前のときだけ使い、その後に人が書けば、
/// 日時はそのときのものに変わる。日時を戻す道具で変えても、Unix では ctime とファイルの番号で分かる。
fn modified(row: &Row) -> SystemTime {
    let now = SystemTime::now();
    let time = row.modified.and_then(|time| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(time)));
    time.filter(|time| *time <= now).unwrap_or(now)
}
