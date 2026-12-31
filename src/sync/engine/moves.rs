//! 名前を変えたメモを、ほかの端末に移動として伝え、受け取った端末でも名前を変える。
//! 送る順は、新しい名前、前の名前への印（`moved_text`）、前の名前の削除。どこで切れても、文章はどちらかの名前で残り、
//! 次の回に続きから進む。削除の行にも印の `hash` が残るので、後から同期した端末も、どこへ移ったかが分かる。
//! 印の文は、どの端末でもファイルに書かない。まだ消えていなくても、消えたものとして扱う。
use super::plan::Plan;
use super::receive::Failed;
use super::{Halted, Outgoing, Round, between, hash};
use crate::store::writing_after_others;
use crate::sync::files::{file_name, join, parent};
use crate::sync::moves::{mark_text, moved_text_over};
use crate::sync::scan::Listings;
use crate::sync::{Change, Chosen, Entry, Kind, Local, Mark, Moves, Row, Transport, key, moved_text};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;

impl<T: Transport> Round<'_, T> {
    /// `renames.txt` と `deletions.txt` を読む。画面は、ファイルを変えてから書き足すまで鍵を持つ。フォルダを調べた後に、
    /// 同じ鍵を取って読めば、前の名前がないのに移動を知らない、ということがない。
    pub(super) fn load_moves(&mut self) {
        let _writing = writing_after_others();
        self.moves = Moves::load(&self.places.moves);
        // 同じ名前のファイルがまたあるなら、消したのは前のメモ。残すと、後でなくなったときに、理由が分からなくても尋ねない。
        // 忘れられなくても、次に調べるときにまた試す
        let is_gone = |path: &str| fs::symlink_metadata(self.places.folder.join(path)).is_err();
        let _ = Chosen::keep(&self.places.chosen, is_gone);
        self.chosen = Chosen::load(&self.places.chosen);
        for (old, _) in self.moves.iter() {
            // 前の名前のファイルがまたあるなら、その名前は、もう別のメモのもの
            let there = self.scan.files.get(old).filter(|local| fs::symlink_metadata(&local.file).is_ok());
            if let Some(local) = there {
                self.reused.insert(old.clone(), local.hash.clone());
            }
        }
    }

    /// 端末にない `key` のメモは、使う人がアプリの中で消したものか。名前を変えてから消したものも含む。
    pub(super) fn is_chosen(&self, key: &str) -> bool {
        self.chosen.has(key) || self.moves.get(key).is_some_and(|to| self.chosen.has(to))
    }

    /// 送り終えたものと、ほかの端末の直しが届いて、またファイルがあるものを忘れる。
    pub(super) fn prune_chosen(&self) {
        if self.chosen == Chosen::default() {
            return;
        }
        let _writing = writing_after_others();
        let moves = Moves::load(&self.places.moves);
        let is_known =
            |key: &str| self.record.files.contains_key(key) || self.record.doubts.contains_key(key);
        // 消せなくても、次の回にまた試す
        let _ = Chosen::keep(&self.places.chosen, |path| {
            let key = key(path);
            let is_there = fs::symlink_metadata(self.places.folder.join(path)).is_ok();
            !is_there && (is_known(&key) || moves.iter().any(|(old, to)| *to == key && is_known(old)))
        });
    }

    /// 調べている間に名前が変わると、前の名前も新しい名前も見つからないことがある。もう 1 度調べれば分かる。
    pub(super) fn has_missed_move(&self) -> bool {
        let hidden = self.hidden();
        let is_there = |key: &String| self.scan.files.contains_key(key) || self.is_hidden(&hidden, key);
        self.moves
            .iter()
            .any(|(old, to)| self.record.files.contains_key(old) && !is_there(old) && !is_there(to))
    }

    /// 前の名前を使い直した別のメモが、もうサーバーに届いたもの。`renames.txt` の行は、そのメモの行き先ではない。
    /// 届く前は、サーバーにあるのは初めのメモなので、行を残す。
    fn reused(&self) -> BTreeSet<String> {
        let is_synced = |(old, hash): &(&String, &String)| self.known_hash(old) == Some(*hash);
        self.reused.iter().filter(is_synced).map(|(old, _)| old.clone()).collect()
    }

    /// 調べた後に、この名前のメモの名前が変わったか。今この名前にあるのは、別のメモかもしれない。
    /// 中身を読んだ後に呼ぶ。画面は、名前を変えたことを書き足してから、空いた名前に別のメモを書くので、見落とさない。
    pub(super) fn has_just_moved(&self, key: &str) -> bool {
        self.moves.get(key).is_none() && Moves::load(&self.places.moves).get(key).is_some()
    }

    /// `from` にあった文章は、`to` にある。`from` へ移したメモの行き先も `to` にする。
    /// そうしないと、`from` に届いたほかのメモを、移した先とみなし、文章が届く前に前の名前を消す。
    pub(super) fn redirect(&mut self, from: &str, to: &str) -> io::Result<()> {
        Moves::redirect(&self.places.moves, from, to)?;
        self.moves.redirect_here(from, to);
        Ok(())
    }

    /// 使い直した名前の行を捨てる。同じ回の後のほうで切れても、残さない。
    pub(super) fn forget_reused(&mut self) {
        let reused = self.reused();
        // できなければ、次に保存するときか、次の回に、また試す
        if !reused.is_empty() && Moves::forget(&self.places.moves, &reused).is_ok() {
            self.reused.retain(|old, _| !reused.contains(old));
            self.moves.forget_here(&reused);
        }
    }

    /// 端末で名前を変えたメモの、今の名前。`renames.txt` だけでは信じず、移した先があるものだけ。
    pub(super) fn moved_to(&self, key: &str) -> Option<&str> {
        let to = self.moves.get(key).filter(|to| self.scan.files.contains_key(*to))?;
        let is_reused = self.reused().contains(key);
        (Kind::of(key) == Some(Kind::Note) && !is_reused).then_some(to)
    }

    /// 移した先の名前が、まだサーバーにないか。それまでは、前の名前に上書きしない。
    /// 移した先が前からある名前なら、中身が届いたかは見ない。入れ替えた 2 つが、互いを待ち続けるため。
    pub(super) fn is_on_its_way(&self, key: &str) -> bool {
        self.is_held(key) || self.moved_to(key).is_some_and(|to| self.live_hash(to).is_none())
    }

    /// 移した先が端末にあるのに、大きすぎるなどで送れないか。サーバーにあるのは、前の名前の文章だけなので、残す。
    /// 印だけになった前の名前には、残す文章はない。
    pub(super) fn is_held(&self, key: &str) -> bool {
        let Some(to) = self.moves.get(key) else { return false };
        let is_skipped = match self.scan.files.get(to) {
            Some(local) => !self.is_usable(&local.path) || self.record.unknown.contains_key(to),
            None => self.is_hidden(&self.hidden(), to),
        };
        is_skipped && self.live_hash(key).is_some() && !self.reused().contains(key)
    }

    /// 印の `hash` を `marked` に覚え、受け取った印ごとの、前の `key` から、今の `key` を返す。
    pub(super) fn destinations(&mut self) -> BTreeMap<String, String> {
        if self.waiting.is_empty() && self.record.marks.is_empty() {
            return BTreeMap::new();
        }
        let known = self.waiting.keys().chain(self.record.files.keys()).chain(self.scan.files.keys());
        let known: BTreeSet<&String> = known.collect();
        // 置き換えた文章の `hash` も書いた印は、長さの合う名前だけを試す
        let mut by_size: BTreeMap<u64, Vec<&String>> = BTreeMap::new();
        for key in &known {
            let size = moved_text_over(key, &hash(b"")).len() as u64;
            by_size.entry(size).or_default().push(key);
        }
        let marks: BTreeMap<_, _> =
            known.into_iter().map(|key| (hash(moved_text(key).as_bytes()), key)).collect();
        // 手元のファイルの中身と同じなら、印ではなく、人が書いたもの
        let is_written =
            |key: &str, hash: &str| self.scan.files.get(key).is_some_and(|local| local.hash == hash);
        let mut next: BTreeMap<&String, &String> = BTreeMap::new();
        for (key, row) in self.waiting.iter().filter(|(_, row)| row.kind == Kind::Note) {
            // その印が、手元の記録と同じ文章を置き換えたものか。違えば、同じ名前を使った別のメモの行き先
            let bound = || {
                let replaced = self.known_hash(key)?;
                let mut fits = by_size.get(&row.size)?.iter().copied();
                fits.find(|to| hash(moved_text_over(to, replaced).as_bytes()) == row.hash)
            };
            let to = marks.get(&row.hash).copied().or_else(bound);
            if let Some(to) = to.filter(|_| !is_written(key, &row.hash)) {
                next.insert(key, to);
            }
        }
        let sent =
            self.record.marks.iter().flat_map(|(key, mark)| mark.sent.iter().map(move |hash| (key, hash)));
        let sent = sent.filter(|(key, hash)| !is_written(key, hash)).map(|(_, hash)| hash);
        let received = next.keys().filter_map(|key| self.waiting.get(*key)).map(|row| &row.hash);
        let marked: Vec<String> = sent.chain(received).cloned().collect();
        // 続けて名前を変えたなら、最後まで。元に戻って輪になるなら、行き先はない
        let last = |key: &String| {
            let (mut seen, mut at) = (BTreeSet::from([key]), *next.get(key)?);
            while let Some(to) = next.get(at) {
                if !seen.insert(at) {
                    return None;
                }
                at = to;
            }
            (!seen.contains(at)).then(|| at.clone())
        };
        let found = next.keys().filter_map(|key| Some(((*key).clone(), last(key)?))).collect();
        self.marked.extend(marked);
        found
    }

    /// 前の名前に印を付けてから消す。移した先の、今の中身がサーバーに届いたものだけ。
    /// 移した先の名前が前からあれば、そこにあるのは、まだ別のメモの文章かもしれない。
    pub(super) fn send_moves(&mut self, moves: Vec<(String, String, u64)>) -> Result<bool, Halted> {
        let (mut marks, mut hashes, mut listings) = (Vec::new(), BTreeMap::new(), Listings::default());
        for (key, path, base) in &moves {
            let (Some(to), Some(known)) = (self.moved_to(key), self.known_hash(key)) else { continue };
            if self.scan.files.get(to).map(|local| &local.hash) != self.live_hash(to) {
                self.work_left = true;
                continue;
            }
            // 前の回に付けた印があれば、送り直しても同じ文になるよう、置き換えた文章を引き継ぐ
            let mut mark = self.record.marks.get(key).filter(|mark| mark.sent.contains(known)).cloned();
            // 記録をなくす前に付けた印は、作り直せない。そのまま消す
            if mark.as_ref().is_some_and(|mark| mark.replaced == *known) {
                hashes.insert(key.clone(), known.clone());
                continue;
            }
            let mark = mark.get_or_insert_with(|| Mark { replaced: known.clone(), sent: BTreeSet::new() });
            let text = mark_text(path, to, &mark.replaced);
            let hash = hash(text.as_bytes());
            hashes.insert(key.clone(), hash.clone());
            // 前の回に、印までは届いている
            if *known == hash {
                continue;
            }
            mark.sent.insert(hash.clone());
            let mark = std::mem::take(mark);
            // 調べた後に戻したファイルの名前には、送らない
            if !listings.is_gone(&self.places.folder, path) {
                self.work_left = true;
                continue;
            }
            let (file, size) = (self.places.folder.join(path), text.len() as u64);
            let local = Local { path: path.clone(), file, stamp: None, hash, size, kind: Kind::Note };
            // 答えが届かなくても印だと分かるよう、`upload` が送る前に保存する
            self.record.marks.insert(key.clone(), mark);
            marks.push(Outgoing { key: key.clone(), local, base: *base, text: Some(text) });
        }
        self.marked.extend(hashes.values().cloned());
        self.unmarked.clear();
        let mut again = self.upload(marks)?;
        // 印が断られたら、ただの削除にする。届いたか分からなければ消さない。削除が先に届くと、移動だと伝わらない。
        // ほかの端末が先に変えていれば、その行を受け取って、決め直す
        let ready = |(key, path, _): (String, String, u64)| {
            let entry = self.record.files.get(&key).filter(|_| !self.waiting.contains_key(&key))?;
            let is_ready = hashes.get(&key) == Some(&entry.hash) || self.unmarked.contains(&key);
            is_ready.then_some((key, path, entry.seq))
        };
        let deletions = moves.into_iter().filter_map(ready).collect();
        again |= self.delete(deletions)?;
        Ok(again)
    }

    /// ほかの端末で消したファイルを端末から外し、移したファイルの名前を変える。
    /// 名前を変えるときは、次の順にする。どこで終わっても、次の回に同じところへ進む。
    /// 1. 前の名前と新しい名前の両方の `doubts` を保存する。まだ何も変えていないので、行もそのまま待つ。
    /// 2. 鍵を取り、どちらの名前も調べたときのままなら、名前を変える。ここで終わっても、新しい名前にあるのが
    ///    前の中身だと 1 で分かるので、人が書いたものとは取り違えず、控えも作らない。
    /// 3. 記録を新しい名前に移す。新しい中身は、この後に、ほかの変更と同じように書く。
    pub(super) fn remove(&mut self, plan: &mut Plan) -> Result<(), Halted> {
        let removals = std::mem::take(&mut plan.removals);
        if removals.is_empty() {
            return Ok(());
        }
        self.check_root()?;
        let (mut arriving, mut taken) = (BTreeMap::new(), BTreeSet::new());
        for (key, local) in &removals {
            self.doubt_change(key, None);
            let Some(row) = self.arriving(plan, key, local) else { continue };
            let to = super::key(&row.path);
            // 2 つが同じ名前になったなら、初めの 1 つだけの名前を変える
            if taken.insert(to.clone()) {
                self.doubt(&to).change = Some(Change { hash: Some(local.hash.clone()), before: None });
                arriving.insert(key.clone(), (to, row));
            }
        }
        self.save()?;
        let leaving: BTreeSet<String> = removals.iter().map(|(key, _)| key.clone()).collect();
        for (key, local) in removals {
            self.check_stop()?;
            if let Some((to, row)) = arriving.get(&key) {
                self.follow(&key, &local, to, row)?;
                continue;
            }
            // 移した先がもう手元にあるなら、前のファイルは外し、画面にはそちらを見せる
            let to = plan.moves.get(&key).filter(|to| !leaving.contains(*to));
            let to = to.and_then(|to| self.scan.files.get(to)).map(|there| there.file.clone());
            self.remove_local(&key, &local, to)?;
        }
        Ok(())
    }

    /// 手元のファイルの名前を変えるだけでよいなら、その後に受け取る行。
    fn arriving(&self, plan: &Plan, key: &str, local: &Local) -> Option<Row> {
        let to = plan.moves.get(key).filter(|to| !self.scan.files.contains_key(*to))?;
        let row = &plan.incoming.iter().find(|file| file.key == *to)?.row;
        // 手元にあるものより前に書かれた中身は、その続きではない。上書きせずに `removed` に残す
        let is_later = row.seq > self.record.files.get(key)?.seq;
        let is_link = fs::symlink_metadata(&local.file).is_ok_and(|meta| meta.is_symlink());
        (row.kind == Kind::Note && is_later && !is_link).then(|| row.clone())
    }

    /// 移したファイルの名前を変え、記録を合わせる。調べたときと違えば、何もせずに次の回を待つ。
    fn follow(&mut self, key: &str, local: &Local, to: &str, row: &Row) -> Result<(), Halted> {
        let moved = self.rename_unchanged(local, &row.path);
        if let Err(Failed::All(why)) = moved {
            return Err(why);
        }
        if let Ok(Some(moved)) = &moved {
            let seq = self.record.files.get(key).map_or(0, |entry| entry.seq);
            let entry = Entry { path: moved.path.clone(), seq, hash: moved.hash.clone(), stamp: None };
            self.forget(key);
            self.record.files.insert(to.to_owned(), entry);
            self.scan.files.insert(to.to_owned(), moved.clone());
            self.report.removed.push(local.file.clone());
        } else {
            self.undoubt(key, |doubt| doubt.change = None);
        }
        self.undoubt(to, |doubt| doubt.change = None);
        match moved {
            Ok(None) => self.work_left = true,
            Err(Failed::One(e)) => self.failed(&local.path, &e),
            _ => {}
        }
        Ok(())
    }

    fn rename_unchanged(&mut self, local: &Local, wanted: &str) -> Result<Option<Local>, Failed> {
        let Some(seen) = self.read_unchanged(local)? else { return Ok(None) };
        let (folder, spelling) = self.enter(parent(wanted))?;
        let name = file_name(wanted);
        let file: PathBuf = folder.join(name);
        between();
        let _writing = writing_after_others();
        self.check_root().map_err(Failed::All)?;
        if !self.is_still(local, &seen)? || !self.is_free(&folder, name)? {
            return Ok(None);
        }
        fs::rename(&local.file, &file)?;
        self.touch(&local.file);
        self.touch(&file);
        (self.hooks.renamed)(&local.file, &file);
        Ok(Some(Local { path: join(&spelling, name), file, stamp: None, ..local.clone() }))
    }
}
