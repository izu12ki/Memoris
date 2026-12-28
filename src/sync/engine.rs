//! 1 回の同期。フォルダを調べ、受け取り、端末に書き、削除を送り、追加と変更を送る。
//! どこで止まっても、書いた文章が、フォルダか控えか `removed` かサーバーに残る順に行う。
use super::remote::is_safe;
use super::scan::{is_gone, is_same_folder};
use super::{
    Action, Entry, Failure, Kind, Local, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Record, Remote, Row, Scan,
    Transport, Upload, Usage, decide, has_usable_name, key, scan, too_many,
};
use crate::store::{Stamp, WRITES, conflict_path, daily_start, replace, wait_for_disk};
use jiff::ToSpan as _;
use jiff::civil::{Date, DateTime};
use rune_sha::{hex_lower, sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::PoisonError;

/// サーバーが先に変わっていたときに、調べるところからやり直す回数。
const ATTEMPTS: usize = 3;
/// 一度に送り受けする、中身の合計と数。終わるごとに記録を保存する。
const GROUP_BYTES: u64 = 32_000_000;
const GROUP_FILES: usize = 100;
/// `removed` に残す日数。
const KEEP_REMOVED_DAYS: i64 = 30;
/// `removed` に移したファイルの名前に付ける。`a.md` は `a (removed 2026-12-28 153045).md` になる。
const REMOVED_MARK: &str = " (removed ";
const REMOVED_TIME: &str = "%Y-%m-%d %H%M%S";
/// ファイル名の長さの上限。どの OS でもこれより短ければ使える。
const MAX_NAME_BYTES: usize = 255;

pub struct Places {
    /// メモのフォルダ。
    pub folder: PathBuf,
    /// `sync.json`。
    pub record: PathBuf,
    /// 同期が端末から外したファイルを移す場所。メモのフォルダの外にする。
    pub removed: PathBuf,
    /// Windows の名前の決まりを使うか。`cfg!(windows)` を渡す。
    pub windows: bool,
}

/// `ManyGone` で止まった後に、使う人が選んだこと。その 1 回だけに効く。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    DeleteEverywhere,
    RestoreFromServer,
}

#[derive(Debug, Default)]
pub struct Report {
    pub usage: Option<Usage>,
    /// 同期が端末から外したパス。画面は、これを作り直さない。
    pub removed: Vec<PathBuf>,
    pub conflicts: Vec<PathBuf>,
    /// 名前か大きさのために、同期していないファイル。サーバーに中身がないものも入る。
    pub skipped: Vec<String>,
    pub stopped: Option<Stopped>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stopped {
    Offline,
    Unauthorized,
    Misconfigured,
    DailyLimit,
    Full,
    FolderMissing,
    FolderChanged,
    /// たくさんのファイルが一度になくなった。その削除は、まだ送っていない。
    ManyGone(usize),
    /// 端末に書けなかった。書けたものは、そのまま進めてある。
    Disk(String),
    /// 約束にない答え。
    Server(u16),
}

/// 途中でやめる理由。None は、`stop` に従ったとき。
type Halted = Option<Stopped>;

/// 1 回の同期を行う。画面とは別のスレッドで呼ぶ。`stop` が true を返したら、きりのよいところでやめる。
pub fn sync<T: Transport>(
    places: &Places,
    remote: &Remote<T>,
    conflict_label: &str,
    daily: &str,
    answer: Option<Answer>,
    now: DateTime,
    stop: &dyn Fn() -> bool,
) -> Report {
    let known = Record::load(&places.record);
    if known.as_ref().is_some_and(|record| record.folder != places.folder) {
        return Report { stopped: Some(Stopped::FolderChanged), ..Report::default() };
    }
    let Ok(root) = fs::metadata(&places.folder) else {
        return Report { stopped: Some(Stopped::FolderMissing), ..Report::default() };
    };
    let record = known.unwrap_or_else(|| new_record(String::new(), &places.folder));
    let mut round = Round {
        places,
        remote,
        conflict_label,
        daily: relative(daily),
        now,
        stop,
        root,
        waiting: record.waiting.iter().map(|row| (key(&row.path), row.clone())).collect(),
        record,
        sent: BTreeSet::new(),
        is_dirty: false,
        scan: Scan::default(),
        folders: BTreeMap::new(),
        there: BTreeSet::new(),
        skipped: BTreeSet::new(),
        unfinished: None,
        report: Report::default(),
    };
    let finished = round.run(answer);
    let saved = round.save();
    if finished.is_ok() {
        clean_removed(&places.removed, now);
    }
    // 名前が使えずに待っている行も、毎回すべて知らせる
    let unusable = round.waiting.values().filter(|row| !row.deleted && !round.is_usable(&row.path));
    let skipped: BTreeSet<String> =
        unusable.map(|row| row.path.clone()).chain(round.skipped.clone()).collect();
    Report {
        usage: remote.usage(),
        skipped: skipped.into_iter().collect(),
        stopped: finished.err().flatten().or(round.unfinished).or(saved.err().flatten()),
        ..round.report
    }
}

fn new_record(server: String, folder: &Path) -> Record {
    Record { server, folder: folder.to_owned(), since: 0, files: BTreeMap::new(), waiting: Vec::new() }
}

/// 受け取る 1 つのファイル。
struct Incoming {
    key: String,
    row: Row,
    /// 手元の内容を控えに残す。
    keeps_both: bool,
}

/// 送る 1 つのファイル。
struct Outgoing {
    key: String,
    local: Local,
    base: u64,
}

/// 調べた結果から決めた、通信の要る仕事。
#[derive(Default)]
struct Plan {
    incoming: Vec<Incoming>,
    /// 削除を送る `key`、パス、`base`。
    deletions: Vec<(String, String, u64)>,
    outgoing: Vec<Outgoing>,
}

struct Round<'a, T: Transport> {
    places: &'a Places,
    remote: &'a Remote<T>,
    conflict_label: &'a str,
    /// デイリーノートのフォルダ。区切りは `/`。
    daily: String,
    now: DateTime,
    stop: &'a dyn Fn() -> bool,
    /// 調べたときのフォルダ。ディスクが外れて、同じ名前の別のフォルダになったら見分ける。
    root: fs::Metadata,
    record: Record,
    /// `record.waiting` の今の中身。鍵はパスの `key`。保存するときに写す。
    waiting: BTreeMap<String, Row>,
    /// 自分の要求でできた行の `seq` のうち、`since` より後のもの。
    sent: BTreeSet<u64>,
    /// 記録を、保存した後に変えた。
    is_dirty: bool,
    scan: Scan,
    /// サーバーでのフォルダの名前から、ディスクの上のパスと、その名前。
    folders: BTreeMap<String, (PathBuf, String)>,
    /// 書く直前にディスクにあった、すべての名前の `key`。
    there: BTreeSet<String>,
    skipped: BTreeSet<String>,
    /// 一部だけできなかった理由。ほかのファイルは続ける。
    unfinished: Option<Stopped>,
    report: Report,
}

impl<T: Transport> Round<'_, T> {
    fn run(&mut self, answer: Option<Answer>) -> Result<(), Halted> {
        // 使う人が、なくなってよいと答えたもの
        let mut approved = BTreeSet::new();
        for attempt in 0..ATTEMPTS {
            self.check_stop()?;
            if attempt > 0 {
                self.root = fs::metadata(&self.places.folder).map_err(|_| Some(Stopped::FolderMissing))?;
            }
            self.look()?;
            let gone = self.gone();
            if attempt == 0 {
                match answer {
                    Some(Answer::DeleteEverywhere) => approved = gone.iter().cloned().collect(),
                    Some(Answer::RestoreFromServer) => self.forget_to_restore(&gone)?,
                    None => {}
                }
            }
            self.refuse_many_gone(&approved)?;
            if attempt == 0 {
                self.meet_server()?;
            }
            self.receive()?;
            let mut plan = self.settle()?;
            let mut again = self.download(&mut plan)?;
            again |= self.delete(plan.deletions)?;
            again |= self.upload(plan.outgoing)?;
            if !self.sent.is_empty() {
                // ほかの端末の行が間にある。それを受け取れば、自分の行も過ぎる
                again |= self.receive()?;
            }
            if !again {
                break;
            }
        }
        Ok(())
    }

    fn check_stop(&self) -> Result<(), Halted> {
        if (self.stop)() { Err(None) } else { Ok(()) }
    }

    /// フォルダが、調べたときのものか。外れたディスクの跡の、空のフォルダには書かない。
    fn check_root(&self) -> Result<(), Halted> {
        let same = fs::metadata(&self.places.folder).is_ok_and(|now| is_same_folder(&self.root, &now));
        if same { Ok(()) } else { Err(Some(Stopped::FolderMissing)) }
    }

    fn save(&mut self) -> Result<(), Halted> {
        if self.is_dirty {
            self.record.waiting = self.waiting.values().cloned().collect();
            self.record.save(&self.places.record).map_err(|e| Some(Stopped::Disk(e.to_string())))?;
            self.is_dirty = false;
        }
        Ok(())
    }

    fn is_usable(&self, path: &str) -> bool {
        has_usable_name(path, self.places.windows)
    }

    /// フォルダを調べる。前の回の「できなかったもの」は、ここで数え直す。
    fn look(&mut self) -> Result<(), Halted> {
        self.scan = scan(&self.places.folder, &self.record).map_err(|_| Some(Stopped::FolderMissing))?;
        self.folders.clear();
        self.unfinished = None;
        let refused = |path: &&String| !is_safe(path) || path.contains(char::REPLACEMENT_CHARACTER);
        let unusable = self.scan.files.values().map(|local| &local.path).filter(|path| !self.is_usable(path));
        let skipped = self.scan.too_large.iter().chain(&self.scan.clashing);
        let skipped = skipped.chain(self.scan.unknown.iter().filter(refused)).chain(unusable);
        self.skipped = skipped.cloned().collect();
        Ok(())
    }

    /// ディスクにあるかもしれないが、中を知らない。消えたことにも、書き込むこともしない。
    fn is_hidden(&self, hidden: &BTreeSet<String>, key: &str) -> bool {
        !self.scan.files.contains_key(key)
            && (hidden.contains(key) || key.match_indices('/').any(|(at, _)| hidden.contains(&key[..at])))
    }

    fn hidden(&self) -> BTreeSet<String> {
        let lists = [&self.scan.unknown, &self.scan.too_large, &self.scan.clashing];
        lists.into_iter().flatten().map(|path| key(path)).collect()
    }

    /// 端末から消えたもの。ほかの端末で消したと分かっているものは、削除を送らないので数えない。
    fn gone(&self) -> Vec<String> {
        let hidden = self.hidden();
        let is_gone = |key: &&String| {
            !self.scan.files.contains_key(*key) && !self.is_hidden(&hidden, key) && !self.is_deleted(key)
        };
        self.record.files.keys().filter(is_gone).cloned().collect()
    }

    fn is_deleted(&self, key: &str) -> bool {
        self.waiting.get(key).is_some_and(|row| row.deleted)
    }

    fn refuse_many_gone(&self, approved: &BTreeSet<String>) -> Result<(), Halted> {
        let known = self.record.files.keys().filter(|key| !approved.contains(*key) && !self.is_deleted(key));
        let gone = self.gone().iter().filter(|key| !approved.contains(*key)).count();
        if too_many(known.count(), gone).is_some() { Err(Some(Stopped::ManyGone(gone))) } else { Ok(()) }
    }

    /// なくなったものを忘れて、サーバーの行を最初から受け取り直す。
    fn forget_to_restore(&mut self, gone: &[String]) -> Result<(), Halted> {
        for key in gone {
            self.record.files.remove(key);
        }
        self.record.since = 0;
        self.is_dirty = true;
        self.save()
    }

    /// 別のサーバーなら、覚えたことを捨てて、初めての同期にする。
    fn meet_server(&mut self) -> Result<(), Halted> {
        let server = self.remote.status().map_err(|e| Some(stopped(e)))?;
        if self.record.server != server {
            self.record = new_record(server, &self.places.folder);
            self.waiting.clear();
            self.is_dirty = true;
        }
        // 覚えられないなら、何かを動かす前にやめる
        self.save()
    }

    /// サーバーの変更を `waiting` に入れる。前から待っているものより新しい行が来たら true。
    fn receive(&mut self) -> Result<bool, Halted> {
        let (rows, since) = self.remote.changes(self.record.since).map_err(|e| Some(stopped(e)))?;
        let mut is_new = false;
        for row in rows {
            is_new |= !self.sent.contains(&row.seq) && self.wait_for(row);
        }
        self.sent.clear();
        if since != self.record.since {
            self.record.since = since;
            self.is_dirty = true;
        }
        Ok(is_new)
    }

    /// 自分の要求でできた行を、後で受け取らないようにする。
    /// 自分の削除が後から届くと、その間に戻したファイルを、もう一度外してしまう。
    fn pass(&mut self, seq: u64) {
        if seq > self.record.since {
            self.sent.insert(seq);
        }
        // すぐ次の `seq` なら、間にほかの行はない
        while self.sent.remove(&(self.record.since + 1)) {
            self.record.since += 1;
        }
    }

    /// もう当てたか、もっと新しい行があるなら、何もせず false。
    fn wait_for(&mut self, row: Row) -> bool {
        let key = key(&row.path);
        let known = self.record.files.get(&key).map(|entry| entry.seq);
        if known.max(self.waiting.get(&key).map(|row| row.seq)) >= Some(row.seq) {
            return false;
        }
        self.waiting.insert(key, row);
        self.is_dirty = true;
        true
    }

    /// 記録とファイルを合わせ、待っていた行を終わりにする。
    fn remember(&mut self, key: &str, path: String, row: &Row, stamp: Option<Stamp>) {
        let entry = Entry { path, seq: row.seq, hash: row.hash.clone(), stamp };
        self.record.files.insert(key.to_owned(), entry);
        if self.waiting.get(key).is_some_and(|waiting| waiting.seq <= row.seq) {
            self.waiting.remove(key);
        }
        self.is_dirty = true;
    }

    fn forget(&mut self, key: &str) {
        self.is_dirty |= self.record.files.remove(key).is_some() | self.waiting.remove(key).is_some();
    }

    /// 1 件ずつ決め、通信の要らないものは、ここで済ませる。
    fn settle(&mut self) -> Result<Plan, Halted> {
        if self.waiting.values().any(|row| row.deleted) {
            // 移した後に覚えずに終わると、次の回に、たくさんなくなったように見える
            self.save()?;
        }
        let mut plan = Plan::default();
        let hidden = self.hidden();
        let keys: BTreeSet<String> = self
            .scan
            .files
            .keys()
            .chain(self.record.files.keys())
            .chain(self.waiting.keys())
            .cloned()
            .collect();
        for key in keys {
            self.check_stop()?;
            if self.is_hidden(&hidden, &key) {
                continue;
            }
            let local = self.scan.files.get(&key).cloned();
            let entry = self.record.files.get(&key).cloned();
            let row = self.waiting.get(&key).cloned();
            let paths = [local.as_ref().map(|l| &l.path), entry.as_ref().map(|e| &e.path)];
            let written = row.as_ref().filter(|row| !row.deleted).map(|row| &row.path);
            if !paths.into_iter().chain([written]).flatten().all(|path| self.is_usable(path)) {
                continue;
            }
            let template = local.as_ref().is_some_and(|local| self.is_template(local));
            match (decide(local.as_ref(), entry.as_ref(), row.as_ref(), template), local, entry, row) {
                // 大文字と小文字だけを変えた
                (Action::Nothing, Some(local), Some(entry), None) if local.path != entry.path => {
                    plan.outgoing.push(Outgoing { key, local, base: entry.seq });
                }
                (Action::Nothing, Some(local), Some(entry), None) => {
                    if local.stamp.is_some() && local.stamp != entry.stamp {
                        self.record.files.insert(key, Entry { stamp: local.stamp, ..entry });
                        self.is_dirty = true;
                    }
                }
                (Action::Nothing | Action::Forget, ..) => self.forget(&key),
                (Action::Remember, Some(local), _, Some(row)) => {
                    let _writing = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
                    self.check_root()?;
                    let path = self.respell(&local, &row.path);
                    let stamp = local.stamp.filter(|_| path == local.path);
                    self.remember(&key, path, &row, stamp);
                }
                (Action::RemoveLocal, Some(local), ..) => self.remove_local(&key, &local)?,
                (Action::Download, _, _, Some(row)) => {
                    plan.incoming.push(Incoming { key, row, keeps_both: false });
                }
                (Action::KeepBoth, _, _, Some(row)) => {
                    plan.incoming.push(Incoming { key, row, keeps_both: true });
                }
                (Action::Upload { base }, Some(local), ..) => {
                    plan.outgoing.push(Outgoing { key, local, base })
                }
                (Action::RemoveRemote { base }, _, Some(entry), _) => {
                    plan.deletions.push((key, entry.path, base));
                }
                (action, ..) => unreachable!("{action:?} {key}"),
            }
        }
        if !(plan.incoming.is_empty() && plan.deletions.is_empty() && plan.outgoing.is_empty()) {
            // 通信は長くかかることがある
            self.save()?;
        }
        Ok(plan)
    }

    /// 開いただけのデイリーノートか。
    fn is_template(&self, local: &Local) -> bool {
        let (folder, name) = local.path.rsplit_once('/').unwrap_or(("", &local.path));
        let date = name.strip_suffix(".md").and_then(|stem| stem.parse::<Date>().ok());
        date.is_some_and(|date| {
            name == format!("{date}.md")
                && key(folder) == key(&self.daily)
                && local.hash == hash(daily_start(date).as_bytes())
        })
    }

    /// 受け取って、端末に書く。新しい行が来ていて、やり直すべきなら true。
    fn download(&mut self, plan: &mut Plan) -> Result<bool, Halted> {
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
            for (file, body) in group.iter().zip(bodies) {
                match body {
                    Ok(body) => {
                        self.check_stop()?;
                        plan.outgoing.extend(self.take(file, &body)?);
                    }
                    // 行を読んだ後に消えたか、中身だけがなくなった。行は待たせておく
                    Err(Failure::NotFound) => {
                        self.skipped.insert(file.row.path.clone());
                        answers.has_doubt = true;
                    }
                    Err(failure) => self.refused(&file.key, &file.row.path, failure, &mut answers),
                }
            }
            again |= self.finish_group(answers)?;
        }
        Ok(again)
    }

    /// 受け取った中身を 1 つ書く。手元が調べたときと違えば、書かずに次の回を待つ。
    /// 控えを作ったら、送るものとして返す。
    fn take(&mut self, file: &Incoming, body: &[u8]) -> Result<Option<Outgoing>, Halted> {
        let local = self.scan.files.get(&file.key).cloned();
        let _writing = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
        self.check_root()?;
        let mut copy = None;
        let written = match &local {
            Some(local) => self.write_over(local, file, body, &mut copy),
            None => self.write_new_file(&file.row.path, body),
        };
        match written {
            Ok(Some(path)) => self.remember(&file.key, path, &file.row, None),
            Ok(None) => {}
            Err(e) => self.failed(&file.row.path, &e),
        }
        Ok(copy)
    }

    /// 書いた後の、ディスクの上の名前を返す。書かなかったら None。
    fn write_over(
        &mut self,
        local: &Local,
        file: &Incoming,
        body: &[u8],
        copy: &mut Option<Outgoing>,
    ) -> io::Result<Option<String>> {
        let Some((target, ours)) = self.read_unchanged(local)? else { return Ok(None) };
        if file.keeps_both {
            let (kept, path) = self.copy_path(local);
            write_durably(&kept, &ours)?;
            self.report.conflicts.push(kept.clone());
            let key = key(&path);
            *copy = Some(Outgoing {
                key,
                local: Local { path, file: kept, stamp: None, ..local.clone() },
                base: 0,
            });
        }
        if let Err(e) = replace(&target, body) {
            // 元のファイルに残っているなら、控えは要らない。残すと、次の回にもう 1 つできる
            if copy.is_some() && fs::read(&target).is_ok_and(|now| now == ours) {
                let kept = self.report.conflicts.pop();
                kept.map(fs::remove_file).transpose()?;
                *copy = None;
            }
            return Err(e);
        }
        Ok(Some(self.respell(local, &file.row.path)))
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
            let is_taken = self.there.contains(&key)
                || self.waiting.contains_key(&key)
                || self.record.files.contains_key(&key);
            if !is_taken {
                return (kept, path);
            }
            time = time.saturating_add(1.second());
        }
    }

    /// 調べたときになかったファイルを作る。その後にできていたら、書かずに None。
    fn write_new_file(&mut self, path: &str, body: &[u8]) -> io::Result<Option<String>> {
        if self.there.contains(&key(path)) {
            // 大文字と小文字を区別するディスクでは、違う書き方でできていることがある
            let is_folder =
                fs::symlink_metadata(self.places.folder.join(path)).is_ok_and(|meta| meta.is_dir());
            return if is_folder { Err(ErrorKind::IsADirectory.into()) } else { Ok(None) };
        }
        let (folder, spelling) = self.enter(parent(path))?;
        let name = file_name(path);
        let file = folder.join(name);
        match fs::symlink_metadata(&file) {
            Ok(_) => {
                // ディスクだけが同じとみなす、別の名前のファイルなら、いつまで待っても書けない
                let is_same = names_in(&folder)?.iter().any(|(_, shown)| key(shown) == key(name));
                return if is_same { Ok(None) } else { Err(ErrorKind::InvalidFilename.into()) };
            }
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            // iCloud が、中身を手元から外している
            Err(_) if !is_gone(&file) => return Ok(None),
            Err(_) => {}
        }
        replace(&file, body)?;
        Ok(Some(join(&spelling, name)))
    }

    /// 中身が調べたときのままで、フォルダの外を指していなければ、リンクをたどった先と中身を返す。
    fn read_unchanged(&self, local: &Local) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
        let Some((target, body)) = self.read(local)? else { return Ok(None) };
        Ok((hash(&body) == local.hash).then_some((target, body)))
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
    fn read(&self, local: &Local) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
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
    fn enter(&mut self, folder: &str) -> io::Result<(PathBuf, String)> {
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
        // 大文字と小文字を区別するディスクには、その名前の別のファイルがあるかもしれない
        if join(&spelling, name) == local.path || names_in(&folder)?.iter().any(|(_, shown)| shown == name) {
            return Ok(None);
        }
        fs::rename(&local.file, folder.join(name))?;
        let found = name_on_disk(&folder, name)?.ok_or(ErrorKind::NotFound)?;
        Ok(Some(join(&spelling, &rune_unicode::to_nfc(&found.to_string_lossy()))))
    }

    /// ほかの端末で消したファイルを、`removed` に移す。
    fn remove_local(&mut self, key: &str, local: &Local) -> Result<(), Halted> {
        let _writing = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
        self.check_root()?;
        let moved = self.read_unchanged(local).and_then(|found| {
            let Some((_, body)) = found else { return Ok(false) };
            put_away(&local.file, &body, &removed_path(&self.places.removed, &local.path, self.now)?)?;
            Ok(true)
        });
        match moved {
            Ok(true) => {
                self.forget(key);
                self.report.removed.push(local.file.clone());
            }
            Ok(false) => {}
            Err(e) => self.failed(&local.path, &e),
        }
        Ok(())
    }

    /// 1 つのファイルを端末に書けなかった。行は待たせておき、ほかのファイルを続ける。
    fn failed(&mut self, path: &str, error: &io::Error) {
        match error.kind() {
            // この端末では、その名前のファイルを作れない
            ErrorKind::NotADirectory
            | ErrorKind::IsADirectory
            | ErrorKind::InvalidFilename
            | ErrorKind::InvalidInput => drop(self.skipped.insert(path.to_owned())),
            // 書く間に、手元が変わった
            ErrorKind::NotFound | ErrorKind::AlreadyExists => {}
            _ => drop(self.unfinished.get_or_insert(Stopped::Disk(format!("{path}: {error}")))),
        }
    }

    fn delete(&mut self, deletions: Vec<(String, String, u64)>) -> Result<bool, Halted> {
        let mut again = false;
        for group in deletions.chunks(GROUP_FILES) {
            self.check_stop()?;
            // 調べた後に戻したファイルの削除を送らない
            let is_gone = |path: &str| is_gone(&self.places.folder.join(path));
            let group: Vec<_> = group.iter().filter(|(_, path, _)| is_gone(path)).collect();
            self.check_root()?;
            let files: Vec<_> = group.iter().map(|(_, path, base)| (path.clone(), *base)).collect();
            let mut answers = Answers::default();
            for ((key, path, _), answer) in group.into_iter().zip(self.remote.delete(&files)) {
                match answer {
                    Ok(row) if row.deleted && super::key(&row.path) == *key => {
                        self.record.files.remove(key);
                        self.is_dirty = true;
                        self.pass(row.seq);
                    }
                    Ok(_) => answers.stop(Stopped::Server(200)),
                    Err(failure) => self.refused(key, path, failure, &mut answers),
                }
            }
            again |= self.finish_group(answers)?;
        }
        Ok(again)
    }

    fn upload(&mut self, mut outgoing: Vec<Outgoing>) -> Result<bool, Halted> {
        outgoing.sort_by_key(|file| file.local.kind == Kind::Image);
        let mut again = false;
        let mut rest = outgoing.as_slice();
        while !rest.is_empty() {
            self.check_stop()?;
            let (group, after) = rest.split_at(group_len(rest.iter().map(|file| file.local.size)));
            rest = after;
            let (mut sent, mut uploads) = (Vec::new(), Vec::new());
            for file in group {
                self.check_stop()?;
                let path = &file.local.path;
                let body = match self.read(&file.local) {
                    Ok(Some((_, body))) => body,
                    Ok(None) => continue,
                    Err(e) => {
                        self.failed(path, &e);
                        continue;
                    }
                };
                if body.len() as u64 > max_bytes(file.local.kind) {
                    self.skipped.insert(path.clone());
                    continue;
                }
                let hash = hash(&body);
                sent.push((file, hash.clone()));
                uploads.push(Upload { path: path.clone(), base: file.base, hash, body });
            }
            let mut answers = Answers::default();
            for ((file, hash), answer) in sent.into_iter().zip(self.remote.put(uploads)) {
                let Outgoing { key, local, .. } = file;
                match answer {
                    Ok(row) if !row.deleted && row.hash == hash && super::key(&row.path) == *key => {
                        // 調べた後に変わった中身を送ったなら、次も必ず読む
                        let stamp = local.stamp.clone().filter(|_| hash == local.hash);
                        self.remember(key, local.path.clone(), &row, stamp);
                        self.pass(row.seq);
                    }
                    Ok(_) => answers.stop(Stopped::Server(200)),
                    Err(failure) => self.refused(key, &local.path, failure, &mut answers),
                }
            }
            again |= self.finish_group(answers)?;
        }
        Ok(again)
    }

    /// 1 つのファイルの失敗を、待つ、飛ばす、やめるに分ける。
    fn refused(&mut self, key: &str, path: &str, failure: Failure, answers: &mut Answers) {
        match failure {
            Failure::Offline => {
                answers.has_doubt = true;
                self.unfinished.get_or_insert(Stopped::Offline);
            }
            Failure::Stale(row) if super::key(&row.path) == key => {
                self.wait_for(row);
                answers.again = true;
            }
            // サーバーにその行がない。新しいファイルとして送り直す
            Failure::NotFound => {
                self.is_dirty |= self.record.files.remove(key).is_some();
                answers.again = true;
            }
            // やり直しても残るなら、サーバーがほかのファイルと同じ名前とみなしている
            Failure::NameTaken | Failure::Stale(_) => {
                self.skipped.insert(path.to_owned());
                answers.again = true;
            }
            Failure::TooLarge | Failure::Unexpected(400 | 413) => drop(self.skipped.insert(path.to_owned())),
            other => answers.stop(stopped(other)),
        }
    }

    /// 記録を保存する。答えのないものがあれば、つながっているかを確かめてから続ける。
    fn finish_group(&mut self, answers: Answers) -> Result<bool, Halted> {
        self.save()?;
        if answers.stopped.is_some() {
            return Err(answers.stopped);
        }
        let is_new = answers.has_doubt && self.receive()?;
        Ok(answers.again || is_new)
    }
}

/// 1 回のまとまりの答えから分かったこと。
#[derive(Default)]
struct Answers {
    /// サーバーが先に変わっていた。
    again: bool,
    /// 答えがないか、受け取った行と合わない。
    has_doubt: bool,
    stopped: Option<Stopped>,
}

impl Answers {
    fn stop(&mut self, stopped: Stopped) {
        self.stopped.get_or_insert(stopped);
    }
}

fn stopped(failure: Failure) -> Stopped {
    match failure {
        Failure::Offline => Stopped::Offline,
        Failure::Unauthorized => Stopped::Unauthorized,
        Failure::Misconfigured => Stopped::Misconfigured,
        Failure::DailyLimit => Stopped::DailyLimit,
        Failure::Full => Stopped::Full,
        Failure::NotFound => Stopped::Server(404),
        Failure::Stale(_) | Failure::NameTaken => Stopped::Server(409),
        Failure::TooLarge => Stopped::Server(413),
        Failure::Unexpected(status) => Stopped::Server(status),
    }
}

/// 先頭から、一度に送り受けする数。大きい 1 件は、それだけにする。
fn group_len(sizes: impl Iterator<Item = u64>) -> usize {
    let mut total = 0;
    let fits = |size: &u64| {
        total += size;
        total <= GROUP_BYTES
    };
    sizes.take(GROUP_FILES).take_while(fits).count().max(1)
}

fn max_bytes(kind: Kind) -> u64 {
    if kind == Kind::Note { MAX_NOTE_BYTES } else { MAX_IMAGE_BYTES }
}

fn hash(body: &[u8]) -> String {
    hex_lower(&sha256(body))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") }
}

/// 設定に書いたフォルダを、`/` で区切った相対パスにする。
fn relative(folder: &str) -> String {
    let parts = Path::new(folder).components().filter_map(|part| match part {
        Component::Normal(part) => part.to_str(),
        _ => None,
    });
    rune_unicode::to_nfc(&parts.collect::<Vec<_>>().join("/")).into_owned()
}

/// フォルダの中の、ディスクの上の名前と、NFC にした名前。
fn names_in(folder: &Path) -> io::Result<Vec<(std::ffi::OsString, String)>> {
    let name = |entry: io::Result<fs::DirEntry>| {
        let name = entry?.file_name();
        let shown = rune_unicode::to_nfc(&name.to_string_lossy()).into_owned();
        Ok((name, shown))
    };
    fs::read_dir(folder)?.map(name).collect()
}

/// `folder` の中のすべての名前の `key`。フォルダの名前も入れ、リンクの先は見ない。読めないところは飛ばす。
fn keys_in(folder: &Path) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let mut folders = vec![(folder.to_owned(), String::new())];
    while let Some((at, above)) = folders.pop() {
        for entry in fs::read_dir(&at).into_iter().flatten().flatten() {
            let path = join(&above, &rune_unicode::to_nfc(&entry.file_name().to_string_lossy()));
            keys.insert(key(&path));
            // `.` で始まるフォルダは同期しない
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !file_name(&path).starts_with('.') {
                folders.push((entry.path(), path));
            }
        }
    }
    keys
}

/// `folder/name` で開けるものの、ディスクの上の名前。
/// 濁点の書き方だけが違う名前は、ディスクが区別していても、同じ名前とみなす。
fn name_on_disk(folder: &Path, name: &str) -> io::Result<Option<std::ffi::OsString>> {
    let names = names_in(folder)?;
    if let Some((found, _)) = names.iter().find(|(_, shown)| shown == name) {
        return Ok(Some(found.clone()));
    }
    match fs::symlink_metadata(folder.join(name)) {
        Ok(_) => {
            let same = names.into_iter().find(|(_, shown)| key(shown) == key(name));
            Ok(Some(same.map_or_else(|| name.into(), |(found, _)| found)))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 新しいファイルを書き、停電しても残るところまで待つ。書けなければ、書きかけを残さない。
fn write_durably(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut new = fs::File::create_new(file)?;
    let written = new.write_all(bytes).and_then(|()| wait_for_disk(&new));
    if written.is_err() {
        drop(new);
        let _ = fs::remove_file(file);
    }
    #[cfg(unix)]
    if let Some(folder) = file.parent().and_then(|folder| fs::File::open(folder).ok()) {
        let _ = wait_for_disk(&folder);
    }
    written
}

/// `removed` の中の、まだ使われていない名前。フォルダも作る。
fn removed_path(removed: &Path, path: &str, now: DateTime) -> io::Result<PathBuf> {
    let folder = removed.join(parent(path));
    fs::create_dir_all(&folder)?;
    let (stem, extension) = file_name(path).rsplit_once('.').unwrap_or((path, "md"));
    let time = now.strftime(REMOVED_TIME).to_string();
    for n in 1.. {
        let number = if n == 1 { String::new() } else { format!("-{n}") };
        let end = format!("{REMOVED_MARK}{time}{number}).{extension}");
        let mut stem = stem.to_owned();
        while stem.len() + end.len() > MAX_NAME_BYTES && stem.pop().is_some() {}
        let file = folder.join(stem + &end);
        match fs::symlink_metadata(&file) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(file),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    unreachable!()
}

/// `to` に移す。別のディスクなら、写し終えてから消す。リンクは、先の中身を写す。
fn put_away(file: &Path, body: &[u8], to: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(file)?.is_symlink() && fs::rename(file, to).is_ok() {
        return Ok(());
    }
    write_durably(to, body)?;
    let removed = fs::remove_file(file);
    if removed.is_err() {
        // 元のファイルが残っているので、写しは要らない
        let _ = fs::remove_file(to);
    }
    removed
}

/// 名前に付けた日時。同期が付けた形の名前でなければ None。ファイルの更新日時は、メモを書いた時刻なので使わない。
fn removed_at(name: &str) -> Option<DateTime> {
    let (stem, _) = name.rsplit_once('.')?;
    let mark = stem.rsplit_once(REMOVED_MARK)?.1.strip_suffix(')')?;
    let (time, number) = mark.split_at_checked("2026-12-28 153045".len())?;
    let is_number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    (number.is_empty() || number.strip_prefix('-').is_some_and(is_number)).then_some(())?;
    let at = DateTime::strptime(REMOVED_TIME, time).ok()?;
    (at.strftime(REMOVED_TIME).to_string() == time).then_some(at)
}

/// 同期が移してから 30 日を過ぎたファイルを消す。人が置いたものと、リンクの先には触らない。消したら true。
fn clean_removed(folder: &Path, now: DateTime) -> bool {
    let is_folder = fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir());
    let (Ok(until), true) = (now.checked_sub(KEEP_REMOVED_DAYS.days()), is_folder) else { return false };
    let mut has_removed = false;
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if clean_removed(&entry.path(), now) {
                // 空になったときだけ消える
                has_removed |= fs::remove_dir(entry.path()).is_ok();
            }
        } else if kind.is_file()
            && entry.file_name().to_str().and_then(removed_at).is_some_and(|at| at < until)
        {
            has_removed |= fs::remove_file(entry.path()).is_ok();
        }
    }
    has_removed
}

#[cfg(test)]
mod tests {
    use super::super::fake::FakeServer;
    use super::super::{Method, Offline, Request, Response};
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime};
    use tempfile::TempDir;

    const NOW: DateTime = DateTime::constant(2026, 12, 28, 15, 30, 45, 0);
    const COPY: &str = "a (競合 2026-12-28 153045).md";
    const REMOVED: &str = "a (removed 2026-12-28 153045).md";

    /// 1 台の端末。メモのフォルダと設定フォルダを、1 つの一時フォルダの中に作る。
    struct Device {
        dir: TempDir,
        places: Places,
    }

    impl Device {
        fn new() -> Device {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            fs::create_dir(at("notes")).unwrap();
            let (folder, record, removed) = (at("notes"), at("config/sync.json"), at("config/removed"));
            Device { places: Places { folder, record, removed, windows: false }, dir }
        }

        fn with(files: &[(&str, &str)]) -> Device {
            let device = Device::new();
            files.iter().for_each(|(path, text)| device.write(path, text));
            device
        }

        fn at(&self, path: &str) -> PathBuf {
            self.places.folder.join(path)
        }

        fn write(&self, path: &str, text: &str) {
            fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
            fs::write(self.at(path), text).unwrap();
        }

        fn delete(&self, path: &str) {
            fs::remove_file(self.at(path)).unwrap();
        }

        fn read(&self, path: &str) -> Option<String> {
            fs::read_to_string(self.at(path)).ok()
        }

        /// メモのフォルダの中のすべて。
        fn files(&self) -> BTreeMap<String, String> {
            tree(&self.places.folder)
        }

        fn removed(&self) -> BTreeMap<String, String> {
            tree(&self.places.removed)
        }

        fn record(&self) -> Record {
            Record::load(&self.places.record).unwrap()
        }

        fn run<T: Transport>(&self, transport: T, answer: Option<Answer>) -> Report {
            sync(&self.places, &Remote::new(transport), "競合", "daily", answer, NOW, &|| false)
        }

        fn sync(&self, server: &FakeServer) -> Report {
            self.run(server.clone(), None)
        }

        /// すべて済み、飛ばしたものもない。
        fn sync_all(&self, server: &FakeServer) -> Report {
            let report = self.sync(server);
            assert_eq!((&report.stopped, &report.skipped), (&None, &vec![]));
            assert_eq!(self.record().waiting, []);
            report
        }
    }

    fn tree(folder: &Path) -> BTreeMap<String, String> {
        let read = |path: String| {
            let body = fs::read(folder.join(&path)).unwrap_or_default();
            (path, String::from_utf8_lossy(&body).into_owned())
        };
        names(folder).into_iter().map(read).collect()
    }

    /// フォルダの中のすべてのファイル。
    fn names(folder: &Path) -> BTreeSet<String> {
        let mut files = BTreeSet::new();
        let mut folders = vec![(folder.to_owned(), String::new())];
        while let Some((at, path)) = folders.pop() {
            for entry in fs::read_dir(at).into_iter().flatten().flatten() {
                let path = join(&path, &rune_unicode::to_nfc(entry.file_name().to_str().unwrap()));
                if entry.file_type().unwrap().is_dir() {
                    folders.push((entry.path(), path));
                } else {
                    files.insert(path);
                }
            }
        }
        files
    }

    fn map(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files.iter().map(|(path, text)| (path.to_string(), text.to_string())).collect()
    }

    /// 同じサーバーの 2 台で、`files` を同期し終えたところ。
    fn pair(files: &[(&str, &str)]) -> (FakeServer, Device, Device) {
        let (server, a, b) = (FakeServer::default(), Device::with(files), Device::new());
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), map(files));
        // 自分が送った行も、受け取り終える
        a.sync_all(&server);
        (server, a, b)
    }

    /// 要求の前に `before` を呼ぶ。返事を返したら、サーバーには送らない。
    struct Meddler<F> {
        server: FakeServer,
        before: F,
    }

    impl<F: Fn(&Request) -> Option<Response> + Send> Transport for Meddler<F> {
        fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
            let one = |request| match (self.before)(request) {
                Some(reply) => Ok(reply),
                None => self.server.send(std::slice::from_ref(request)).remove(0),
            };
            requests.iter().map(one).collect()
        }
    }

    /// `method` で `path` に触る、最初の要求の前に 1 度だけ `act` を行う。
    fn just_before(
        server: &FakeServer,
        method: Method,
        path: &'static str,
        act: impl Fn() + Send,
    ) -> impl Transport {
        let done = Mutex::new(false);
        let before = move |request: &Request| {
            if request.method == method && request.target.ends_with(path) {
                let mut done = done.lock().unwrap();
                if !*done {
                    act();
                }
                *done = true;
            }
            None
        };
        Meddler { server: server.clone(), before }
    }

    /// `method` で `path` に触る要求に、いつもこの答えを返す。
    fn answering(
        server: &FakeServer,
        method: Method,
        path: &'static str,
        status: u16,
        body: &str,
    ) -> impl Transport {
        let body = body.as_bytes().to_vec();
        let before = move |request: &Request| {
            let headers = vec![("Memoris-Api".into(), "1".into())];
            (request.method == method && request.target.ends_with(path)).then(|| Response {
                status,
                headers,
                body: body.clone(),
            })
        };
        Meddler { server: server.clone(), before }
    }

    /// 1 度でも送れば失敗する。
    struct NeverSends;

    impl Transport for NeverSends {
        fn send(&self, _: &[Request]) -> Vec<Result<Response, Offline>> {
            panic!("通信した")
        }
    }

    /// 端末を使わずに、サーバーを変える。
    fn put(server: &FakeServer, path: &str, base: u64, body: &str) -> Row {
        let upload = Upload { path: path.into(), base, hash: hash(body.as_bytes()), body: body.into() };
        Remote::new(server.clone()).put(vec![upload]).remove(0).unwrap()
    }

    fn last_seq(server: &FakeServer) -> u64 {
        server.rows().last().map_or(0, |row| row.seq)
    }

    fn make_old(file: &Path, secs: u64) {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000 + secs);
        fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
    }

    #[cfg(unix)]
    fn set_mode(file: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// 大文字と小文字を区別するディスクか。
    fn is_case_sensitive() -> bool {
        let device = Device::with(&[("a.md", "")]);
        !device.at("A.md").exists()
    }

    #[test]
    fn changes_reach_the_other_device() {
        let (server, a, b) = pair(&[("a.md", "one"), ("daily/深い/b.md", "b"), ("img/p.png", "p")]);
        a.write("a.md", "two");
        a.write("new/c.md", "c");
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), a.files());
        assert_eq!((b.read("a.md").unwrap(), b.read("new/c.md").unwrap()), ("two".into(), "c".into()));

        a.delete("a.md");
        a.delete("daily/深い/b.md");
        assert_eq!(a.sync_all(&server).removed, [] as [PathBuf; 0]);
        let report = b.sync_all(&server);
        assert_eq!(report.removed, [b.at("a.md"), b.at("daily/深い/b.md")]);
        assert_eq!(b.files(), a.files());
        let removed = [(REMOVED, "two"), ("daily/深い/b (removed 2026-12-28 153045).md", "b")];
        assert_eq!(b.removed(), map(&removed));
        // 空になったフォルダは残す
        assert!(b.at("daily/深い").is_dir());
        assert_eq!(report.usage, Remote::new(server.clone()).status().ok().and(b.sync(&server).usage));
        assert!(report.usage.is_some());
    }

    #[test]
    fn nothing_is_sent_or_written_when_nothing_changed() {
        let (server, a, b) = pair(&[("a.md", "one"), ("p.png", "p")]);
        a.sync_all(&server);
        let seq = last_seq(&server);
        let saved = |device: &Device| fs::metadata(&device.places.record).unwrap().modified().unwrap();
        let before = (saved(&a), saved(&b));
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((last_seq(&server), (saved(&a), saved(&b))), (seq, before));
    }

    #[test]
    fn edits_on_two_devices_keep_both() {
        let (server, a, b) = pair(&[("a.md", "one"), ("p.png", "one")]);
        for (device, text) in [(&a, "from a"), (&b, "from b")] {
            device.write("a.md", text);
            device.write("p.png", text);
        }
        a.sync_all(&server);
        let report = b.sync_all(&server);
        let picture = "p (競合 2026-12-28 153045).png";
        assert_eq!(report.conflicts, [b.at(COPY), b.at(picture)]);
        a.sync_all(&server);
        let all = map(&[("a.md", "from a"), (COPY, "from b"), ("p.png", "from a"), (picture, "from b")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
    }

    #[test]
    fn an_edit_wins_over_a_deletion() {
        for editor_first in [true, false] {
            let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
            a.delete("a.md");
            b.write("a.md", "edited");
            let order = if editor_first { [&b, &a, &b] } else { [&a, &b, &a] };
            for device in order {
                device.sync_all(&server);
            }
            let all = map(&[("a.md", "edited"), ("b.md", "b")]);
            assert_eq!((a.files(), b.files()), (all.clone(), all), "{editor_first}");
        }
    }

    #[test]
    fn a_change_of_case_reaches_the_other_device_as_one_file() {
        let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
        fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
        a.sync_all(&server);
        b.sync_all(&server);
        let all = map(&[("A.md", "one"), ("b.md", "b")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
        assert_eq!(b.record().files["a.md"].path, "A.md");
        let seq = last_seq(&server);
        for device in [&a, &b, &a] {
            device.sync_all(&server);
        }
        assert_eq!(last_seq(&server), seq);

        // 中身と一緒に変えても、控えはできない
        fs::rename(b.at("A.md"), b.at("a.MD")).unwrap();
        b.write("a.MD", "two");
        b.sync_all(&server);
        assert_eq!(a.sync_all(&server).conflicts, [] as [PathBuf; 0]);
        assert_eq!(a.files(), map(&[("a.MD", "two"), ("b.md", "b")]));
    }

    #[test]
    fn a_renamed_file_that_is_no_longer_there_is_reported() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
        a.sync_all(&server);
        let gone = if is_case_sensitive() { vec![b.at("a.md")] } else { vec![] };
        assert_eq!(b.sync_all(&server).removed, gone);
    }

    #[test]
    fn folders_that_differ_only_in_case_do_not_fight() {
        let server = FakeServer::default();
        let (a, b) = (Device::with(&[("daily/a.md", "a")]), Device::with(&[("Daily/b.md", "b")]));
        a.sync_all(&server);
        b.sync_all(&server);
        a.sync_all(&server);
        let seq = last_seq(&server);
        for _ in 0..3 {
            a.sync_all(&server);
            b.sync_all(&server);
        }
        assert_eq!(last_seq(&server), seq);
        for device in [&a, &b] {
            let files = device.files().into_iter().map(|(path, text)| (key(&path), text));
            assert_eq!(files.collect::<BTreeMap<_, _>>(), map(&[("daily/a.md", "a"), ("daily/b.md", "b")]));
        }
        if !is_case_sensitive() {
            assert_eq!(b.record().files["daily/a.md"].path, "Daily/a.md");
        }
        // 相手のフォルダのメモを直しても、続かない
        b.write(&b.record().files["daily/a.md"].path, "edited");
        b.sync_all(&server);
        a.sync_all(&server);
        let seq = last_seq(&server);
        b.sync_all(&server);
        a.sync_all(&server);
        assert_eq!((last_seq(&server), a.files().len()), (seq, 2));
    }

    #[test]
    fn a_folder_with_a_decomposed_name_is_used_as_it_is() {
        let server = FakeServer::default();
        let (a, b) = (Device::with(&[("が/a.md", "a")]), Device::with(&[("か\u{3099}/b.md", "b")]));
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(fs::read_dir(&b.places.folder).unwrap().count(), 1);
        assert_eq!(b.files(), map(&[("が/a.md", "a"), ("が/b.md", "b")]));
    }

    #[cfg(unix)]
    #[test]
    fn what_could_not_be_written_waits_without_blocking_the_rest() {
        let (server, a, b) = pair(&[("shut/a.md", "one"), ("b.md", "b"), ("c.md", "c")]);
        a.write("shut/new.md", "new");
        a.write("z.md", "z");
        a.delete("shut/a.md");
        a.sync_all(&server);
        set_mode(&b.at("shut"), 0o500);
        if fs::write(b.at("shut/root.md"), "").is_ok() {
            return; // root なら、何でも書ける
        }
        b.write("mine.md", "mine");
        let first = b.sync(&server);
        let second = b.sync(&server);
        set_mode(&b.at("shut"), 0o700);
        for report in [first, second] {
            assert!(matches!(report.stopped, Some(Stopped::Disk(_))), "{:?}", report.stopped);
            assert_eq!(report.removed, [] as [PathBuf; 0]);
        }
        // ほかのファイルは、受け取りも送りもした
        assert_eq!((b.read("z.md"), server.body("mine.md")), (Some("z".into()), Some(b"mine".to_vec())));
        assert_eq!(server.body("shut/new.md"), Some(b"new".to_vec()));
        assert_eq!((b.record().waiting.len(), b.removed()), (2, map(&[])));

        b.sync_all(&server);
        assert_eq!((b.read("shut/new.md"), b.read("shut/a.md")), (Some("new".into()), None));
        assert_eq!(b.removed().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_note_does_not_collect_copies() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        a.write("a.md", "from a");
        a.sync_all(&server);
        b.write("a.md", "from b");
        set_mode(&b.at("a.md"), 0o400);
        for _ in 0..2 {
            let report = b.sync(&server);
            assert!(matches!(report.stopped, Some(Stopped::Disk(_))));
            assert_eq!((report.conflicts, b.files()), (vec![], map(&[("a.md", "from b")])));
        }
        set_mode(&b.at("a.md"), 0o600);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("a.md", "from a"), (COPY, "from b")]));
    }

    #[test]
    fn an_edit_while_sending_goes_out_in_the_next_round() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        a.write("a.md", "two");
        let file = a.at("a.md");
        // 読んで送っている間に、続きを書いた
        let report = a
            .run(just_before(&server, Method::Put, "a.md", move || fs::write(&file, "three").unwrap()), None);
        assert_eq!(report.stopped, None);
        assert_eq!((server.body("a.md"), a.read("a.md")), (Some(b"two".to_vec()), Some("three".into())));
        assert_eq!(a.record().files["a.md"].hash, hash(b"two"));
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((b.read("a.md"), b.files().len()), (Some("three".into()), 1));
    }

    #[test]
    fn records_what_was_sent_and_not_what_was_scanned() {
        let server = FakeServer::default();
        let a = Device::with(&[("a.md", "note"), ("b.md", "one"), ("p.png", "p")]);
        for path in ["a.md", "b.md", "p.png"] {
            make_old(&a.at(path), 0);
        }
        // 調べた後、送る前に変える。更新日時は同じ
        let file = a.at("p.png");
        let change = move || {
            fs::write(&file, "q").unwrap();
            make_old(&file, 0);
        };
        let report = a.run(just_before(&server, Method::Put, "a.md", change), None);
        assert_eq!((report.stopped, server.body("p.png")), (None, Some(b"p".to_vec())));

        let file = a.at("b.md");
        let change = move || {
            fs::write(&file, "two").unwrap();
            make_old(&file, 0);
        };
        a.write("b.md", "zero");
        make_old(&a.at("b.md"), 0);
        a.run(just_before(&server, Method::Get, "status", change), None);
        let record = a.record();
        // 調べたときの中身を送ったものだけ、次は読まずに済む
        assert_eq!(record.files["a.md"].stamp.as_ref().map(|stamp| stamp.len), Some(4));
        assert_eq!((&*record.files["b.md"].hash, &record.files["b.md"].stamp), (&*hash(b"two"), &None));
        assert_eq!(server.body("b.md"), Some(b"two".to_vec()));
        assert_eq!(server.body("p.png"), Some(b"q".to_vec()));
    }

    #[test]
    fn an_edit_while_receiving_is_never_written_over() {
        // 受け取る前に、変えていない、変えた、なかった
        for (before, during) in [("one", "edited"), ("changed", "edited"), ("", "edited")] {
            let (server, a, b) = pair(&[("a.md", "one"), ("other.md", "")]);
            a.write("a.md", "from a");
            a.write("new.md", "from a");
            a.sync_all(&server);
            let path = if before.is_empty() { "new.md" } else { "a.md" };
            if !before.is_empty() {
                b.write(path, before);
            }
            let file = b.at(path);
            let report = b.run(
                just_before(&server, Method::Get, path, move || fs::write(&file, during).unwrap()),
                None,
            );
            assert_eq!((report.stopped, b.read(path)), (None, Some(during.into())), "{before}");
            assert_eq!(b.record().waiting.len(), 1);
            b.sync_all(&server);
            let mut texts: Vec<_> = b.files().into_values().filter(|text| text != "from a").collect();
            texts.sort();
            assert_eq!(texts, ["", "edited"], "{before}");
            assert_eq!(b.read(path), Some("from a".into()));
        }
    }

    /// 同じ秒に作った控えが、大文字と小文字だけの違う名前にならない。
    #[test]
    fn copies_made_in_the_same_second_get_their_own_names() {
        let server = FakeServer::default();
        let devices = [("a.md", "one"), ("A.md", "two"), ("a.MD", "three")];
        let devices = devices.map(|file| Device::with(&[file]));
        for _ in 0..2 {
            for device in &devices {
                device.sync_all(&server);
            }
        }
        for device in &devices {
            let texts: BTreeSet<String> = device.files().into_values().collect();
            assert_eq!(texts, ["one", "two", "three"].map(String::from).into());
            assert_eq!((device.files().len(), device.removed().len()), (3, 0));
        }
    }

    /// 大文字と小文字だけが違うファイルを、受け取っている間に作った。
    #[test]
    fn a_file_made_while_receiving_is_found_in_any_case() {
        let server = FakeServer::default();
        let b = Device::with(&[("sub/b.md", "")]);
        put(&server, "Sub/A.md", 0, "from a");
        let file = b.at("sub/a.md");
        let transport = just_before(&server, Method::Get, "A.md", move || fs::write(&file, "mine").unwrap());
        let report = b.run(transport, None);
        assert_eq!((report.stopped, report.skipped), (None, vec![]));
        assert_eq!(b.files(), map(&[("sub/a.md", "mine"), ("sub/b.md", "")]));
        b.sync_all(&server);
        let texts: BTreeSet<String> = b.files().into_values().collect();
        assert_eq!(texts, ["", "from a", "mine"].map(String::from).into());
    }

    #[test]
    fn compares_the_contents_and_not_only_the_time() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        a.write("a.md", "from a");
        a.sync_all(&server);
        let file = b.at("a.md");
        make_old(&file, 0);
        // 長さも更新日時も同じ
        let change = move || {
            fs::write(&file, "two").unwrap();
            make_old(&file, 0);
        };
        b.run(just_before(&server, Method::Get, "a.md", change), None);
        assert_eq!(b.read("a.md"), Some("two".into()));
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("a.md", "from a"), (COPY, "two")]));
    }

    #[test]
    fn an_edit_before_a_removal_is_kept() {
        let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
        a.delete("a.md");
        a.sync_all(&server);
        let file = b.at("a.md");
        let report = b.run(
            just_before(&server, Method::Get, "changes?since=2", move || fs::write(&file, "two").unwrap()),
            None,
        );
        assert_eq!((report.removed, b.read("a.md")), (vec![], Some("two".into())));
        b.sync_all(&server);
        a.sync_all(&server);
        assert_eq!(a.read("a.md"), Some("two".into()));
    }

    #[test]
    fn a_file_put_back_before_its_deletion_is_sent_stays() {
        let (server, a, _) = pair(&[("a.md", "one"), ("b.md", "b")]);
        a.delete("a.md");
        let file = a.at("a.md");
        let report = a.run(
            just_before(&server, Method::Get, "changes?since=2", move || fs::write(&file, "one").unwrap()),
            None,
        );
        assert_eq!((report.stopped, server.body("a.md")), (None, Some(b"one".to_vec())));
        a.sync_all(&server);
        assert_eq!((a.files().len(), last_seq(&server)), (2, 2));
    }

    #[test]
    fn a_file_put_back_after_its_deletion_was_sent_stays() {
        for others in [false, true] {
            let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b"), ("c.md", "c")]);
            a.delete("a.md");
            // 削除を送る前に、ほかの端末の変更が入ることもある
            let other = server.clone();
            let change = move || drop(others.then(|| put(&other, "b.md", 2, "from b")));
            a.run(just_before(&server, Method::Delete, "a.md", change), None);
            assert!(server.rows().iter().any(|row| row.path == "a.md" && row.deleted));
            // 消した操作を取り消した。自分の削除が後から届いても、もう一度外さない
            a.write("a.md", "one");
            assert_eq!(a.sync_all(&server).removed, [] as [PathBuf; 0], "{others}");
            b.sync_all(&server);
            assert_eq!((a.files(), a.files().len()), (b.files(), 3));
        }
    }

    #[test]
    fn asks_before_sending_many_deletions() {
        let files: Vec<_> = (0..10).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let gone = || {
            let (server, a, b) = pair(&files);
            files.iter().for_each(|(path, _)| a.delete(path));
            let report = a.run(NeverSends, None);
            assert_eq!(report.stopped, Some(Stopped::ManyGone(10)));
            assert_eq!((a.files().len(), last_seq(&server)), (0, 10));
            (server, a, b)
        };

        let (server, a, b) = gone();
        assert_eq!(a.run(server.clone(), Some(Answer::DeleteEverywhere)).stopped, None);
        assert!(server.rows().iter().all(|row| row.deleted));
        // 同期が外したものを、なくなったとは数えない
        b.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((b.files().len(), b.removed().len()), (0, 10));

        let (server, a, _) = gone();
        assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
        assert_eq!((a.files(), last_seq(&server)), (map(&files), 10));
        a.sync_all(&server);

        // 選んだ後につながらなくても、次の回に戻る。消すことにはならない
        let (server, a, _) = gone();
        server.fail_next(1);
        let report = a.run(server.clone(), Some(Answer::RestoreFromServer));
        assert_eq!(report.stopped, Some(Stopped::Offline));
        a.sync_all(&server);
        assert_eq!((a.files(), last_seq(&server)), (map(&files), 10));
    }

    #[test]
    fn an_answer_does_not_cover_what_is_lost_later() {
        let files: Vec<_> = (0..12).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, _) = pair(&files);
        files[..10].iter().for_each(|(path, _)| a.delete(path));
        assert_eq!(a.run(NeverSends, None).stopped, Some(Stopped::ManyGone(10)));
        // 1 回目の途中で、残りもなくなり、サーバーも変わって、調べ直す
        let row = server.rows().into_iter().find(|row| row.path == "0.md").unwrap();
        let (folder, other) = (a.places.folder.clone(), server.clone());
        let change = move || {
            for path in ["10.md", "11.md"] {
                fs::remove_file(folder.join(path)).unwrap();
            }
            put(&other, "0.md", row.seq, "from b");
        };
        let transport = just_before(&server, Method::Delete, "0.md", change);
        let report = a.run(transport, Some(Answer::DeleteEverywhere));
        assert_eq!(report.stopped, Some(Stopped::ManyGone(2)));
        assert!(["0.md", "10.md", "11.md"].iter().all(|path| server.body(path).is_some()));
    }

    #[test]
    fn deletions_from_another_device_are_not_counted_as_lost() {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
        for path in ["a.md", "b.md"] {
            a.delete(path);
            a.run(server.clone(), Some(Answer::DeleteEverywhere));
        }
        // 移した後、記録を保存する前に、アプリが終わった
        let saved = fs::read(&b.places.record).unwrap();
        b.sync_all(&server);
        fs::write(&b.places.record, saved).unwrap();
        let mut record = b.record();
        record.waiting = server.rows();
        record.save(&b.places.record).unwrap();
        b.sync_all(&server);
        assert_eq!(b.record().files.len(), 0);
    }

    #[test]
    fn does_nothing_without_the_right_folder() {
        let (server, a, _) = pair(&[("a.md", "one")]);
        let moved = a.dir.path().join("moved");
        fs::rename(&a.places.folder, &moved).unwrap();
        assert_eq!(a.run(NeverSends, None).stopped, Some(Stopped::FolderMissing));
        assert!(!a.places.folder.exists());

        let places = Places { folder: moved, ..a.places };
        let report = sync(&places, &Remote::new(NeverSends), "競合", "daily", None, NOW, &|| false);
        assert_eq!(report.stopped, Some(Stopped::FolderChanged));
        assert_eq!(last_seq(&server), 1);
    }

    /// 調べた後にディスクが外れ、つなぐ場所だけの、空のフォルダが残った。
    /// Windows は作られた日時で見分け、作り直したフォルダに前の日時を付けることがあるので、試さない。
    #[cfg(unix)]
    #[test]
    fn does_not_write_into_an_empty_mount_point() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        a.write("new.md", "new");
        a.write("other.md", "other");
        a.sync_all(&server);
        let (folder, moved) = (b.places.folder.clone(), b.dir.path().join("moved"));
        let unmount = move || {
            fs::rename(&folder, &moved).unwrap();
            fs::create_dir(&folder).unwrap();
        };
        let report = b.run(just_before(&server, Method::Get, "new.md", unmount), None);
        assert_eq!((report.stopped, b.files()), (Some(Stopped::FolderMissing), map(&[])));
    }

    #[cfg(unix)]
    #[test]
    fn notes_in_an_unreadable_folder_are_not_deleted() {
        let (server, a, b) = pair(&[("shut/a.md", "a"), ("shut/深い/b.md", "b"), ("c.md", "c")]);
        a.write("shut/深い/b.md", "from a");
        a.write("c.md", "from a");
        a.sync_all(&server);
        set_mode(&b.at("shut"), 0);
        if fs::read_dir(b.at("shut")).is_ok() {
            return; // root なら、何でも読める
        }
        let report = b.sync(&server);
        set_mode(&b.at("shut"), 0o700);
        assert_eq!((report.stopped, report.removed), (None, vec![]));
        assert!(server.rows().iter().all(|row| !row.deleted));
        // 中が分からない行は待たせ、ほかは受け取る
        assert_eq!((b.read("c.md"), b.record().waiting.len()), (Some("from a".into()), 1));
        b.sync_all(&server);
        assert_eq!(b.files(), a.files());
    }

    #[test]
    fn a_new_server_gets_everything_again() {
        let (_, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
        a.write("a.md", "two");
        b.delete("b.md");
        let server = FakeServer::default();
        a.sync_all(&server);
        assert_eq!(a.files(), map(&[("a.md", "two"), ("b.md", "b")]));
        // 前のサーバーから消すつもりだったものも、戻る
        let report = b.sync_all(&server);
        assert_eq!(report.removed, [] as [PathBuf; 0]);
        assert_eq!(b.files(), map(&[("a.md", "two"), ("b.md", "b"), (COPY, "one")]));
        a.sync_all(&server);
        assert_eq!(a.files(), b.files());
    }

    #[test]
    fn an_old_device_does_not_bring_deleted_notes_back() {
        let (server, a, b) = pair(&[("a.md", "same"), ("b.md", "old"), ("c.md", "c")]);
        fs::remove_file(&b.places.record).unwrap();
        b.write("b.md", "edited");
        a.delete("a.md");
        a.delete("b.md");
        a.sync_all(&server);
        assert_eq!(b.sync_all(&server).removed, [b.at("a.md")]);
        assert_eq!(b.removed(), map(&[(REMOVED, "same")]));
        a.sync_all(&server);
        let all = map(&[("b.md", "edited"), ("c.md", "c")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
    }

    #[test]
    fn a_daily_note_that_was_only_opened_is_not_a_change() {
        const PATH: &str = "daily/2026-12-28.md";
        for (text, copies) in [
            ("# 2026-12-28\n\n", 0),
            ("# 2026-12-28\n", 1),
            ("# 2026-12-28\n\n書いた", 1),
            ("# 2026-12-27\n\n", 1),
        ] {
            let server = FakeServer::default();
            let a = Device::with(&[(PATH, "# 2026-12-28\n\n予定")]);
            let b = Device::with(&[(PATH, text)]);
            a.sync_all(&server);
            let report = b.sync_all(&server);
            assert_eq!(report.conflicts.len(), copies, "{text:?}");
            assert_eq!(b.read(PATH), a.read(PATH));
            assert_eq!(b.files().len(), 1 + copies);
        }
        // デイリーノートのフォルダの外なら、ふつうのメモ
        let server = FakeServer::default();
        let a = Device::with(&[("2026-12-28.md", "予定")]);
        let b = Device::with(&[("2026-12-28.md", "# 2026-12-28\n\n")]);
        a.sync_all(&server);
        assert_eq!(b.sync_all(&server).conflicts.len(), 1);
    }

    #[test]
    fn finds_the_folder_of_daily_notes() {
        for (daily, expected) in [("daily", "daily"), ("./日記//か\u{3099}/", "日記/が"), ("", ""), (".", "")]
        {
            assert_eq!(relative(daily), expected);
        }
    }

    #[test]
    fn cleans_only_old_files_it_put_there() {
        let (server, a, _) = pair(&[("a.md", "one")]);
        let removed = &a.places.removed;
        let write = |path: &str| {
            fs::create_dir_all(removed.join(path).parent().unwrap()).unwrap();
            fs::write(removed.join(path), path).unwrap();
        };
        let old = [
            "a (removed 2026-11-27 153045).md",
            "old/深い/b (removed 2026-11-27 153045-12).png",
            "mixed/c (競合 2026-11-01 000000) (removed 2026-11-27 153045).md",
        ];
        let kept = [
            "a (removed 2026-11-29 153045).md",
            // 30 日ちょうど
            "a (removed 2026-11-28 153045).md",
            "a (removed 2027-01-01 000000).md",
            "a (2026-11-01 000000).md",
            "a (removed 2026-11-01).md",
            "a (removed 2026-02-30 000000).md",
            "a (removed 2026-11-01 000000-).md",
            "a (removed 2026-11-01 000000-x).md",
            "a (removed 2026-11-01 000000) 2.md",
            "mixed/mine.md",
            "memo.txt",
        ];
        old.iter().chain(&kept).for_each(|path| write(path));
        // 更新日時は、決め手にしない
        make_old(&removed.join(kept[0]), 0);
        fs::create_dir(removed.join("empty")).unwrap();
        #[cfg(unix)]
        let outside = {
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join(old[0]), "x").unwrap();
            std::os::unix::fs::symlink(outside.path(), removed.join("link")).unwrap();
            let link = removed.join("link (removed 2026-11-01 000000).md");
            std::os::unix::fs::symlink(outside.path().join(old[0]), link).unwrap();
            outside
        };
        a.sync_all(&server);
        for path in old {
            assert!(!removed.join(path).exists(), "{path}");
        }
        for path in kept {
            assert!(removed.join(path).exists(), "{path}");
        }
        assert!(!removed.join("old").exists() && removed.join("empty").exists());
        #[cfg(unix)]
        assert!(outside.path().join(old[0]).exists());
    }

    #[test]
    fn puts_removed_files_away_without_writing_over_others() {
        let dir = tempfile::tempdir().unwrap();
        let put = |path: &str, text: &str| {
            let (file, to) = (dir.path().join("t.md"), removed_path(dir.path(), path, NOW).unwrap());
            fs::write(&file, text).unwrap();
            put_away(&file, text.as_bytes(), &to).unwrap();
            assert_eq!((file.exists(), fs::read_to_string(&to).unwrap()), (false, text.to_owned()));
            to.strip_prefix(dir.path()).unwrap().to_str().unwrap().to_owned()
        };
        assert_eq!(put("a.md", "1"), REMOVED);
        assert_eq!(put("a.md", "2"), "a (removed 2026-12-28 153045-2).md");
        assert_eq!(fs::read(dir.path().join(REMOVED)).unwrap(), b"1");
        // 長い名前でも、置けて、後で片付けられる
        let long = put(&format!("daily/{}.md", "長".repeat(84)), "3");
        assert_eq!(removed_at(file_name(&long)), Some(NOW.with().subsec_nanosecond(0).build().unwrap()));
        assert!(long.starts_with("daily/長長") && file_name(&long).len() <= MAX_NAME_BYTES, "{long}");
    }

    /// 別のディスクへは、写してから消す。リンクも同じ道を通る。
    #[cfg(unix)]
    #[test]
    fn puts_away_by_copying_when_it_cannot_move() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at("real.md"), "text").unwrap();
        std::os::unix::fs::symlink("real.md", at("link.md")).unwrap();
        put_away(&at("link.md"), b"text", &at("kept.md")).unwrap();
        assert!(fs::symlink_metadata(at("link.md")).is_err());
        assert!(fs::symlink_metadata(at("kept.md")).unwrap().is_file());
        assert_eq!(
            (fs::read(at("kept.md")).unwrap(), fs::read(at("real.md")).unwrap()),
            (b"text".to_vec(), b"text".to_vec())
        );
        // 先にあるファイルには書かない
        assert!(write_durably(&at("kept.md"), b"other").is_err());
        assert_eq!(fs::read(at("kept.md")).unwrap(), b"text");
    }

    #[test]
    fn a_full_server_still_gives_everything() {
        let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
        a.write("a.md", "two");
        a.write("p.png", "p");
        a.sync_all(&server);
        b.write("c.md", "c");
        b.write("b.md", "from b");
        let full = |path| answering(&server, Method::Put, path, 507, r#"{"error":"full"}"#);
        let report = b.run(full("b.md"), None);
        assert_eq!(report.stopped, Some(Stopped::Full));
        assert_eq!((b.read("a.md"), b.read("p.png")), (Some("two".into()), Some("p".into())));
        // 画像だけがいっぱいでも、メモは送る
        b.write("q.png", "q");
        assert_eq!(b.run(full("q.png"), None).stopped, Some(Stopped::Full));
        assert_eq!(server.body("b.md"), Some(b"from b".to_vec()));
    }

    #[test]
    fn names_that_cannot_be_used_here_are_neither_written_nor_deleted() {
        let server = FakeServer::default();
        let a = Device::with(&[("a.md", "a")]);
        let mut b = Device::new();
        b.places.windows = true;
        a.sync_all(&server);
        for path in ["C:a.md", "CON.md", "x./b.md"] {
            put(&server, path, 0, path);
        }
        let seq = last_seq(&server);
        for _ in 0..2 {
            let report = b.sync(&server);
            assert_eq!(
                (report.stopped, report.skipped),
                (None, vec!["C:a.md".into(), "CON.md".into(), "x./b.md".into()])
            );
            assert_eq!(b.files(), map(&[("a.md", "a")]));
        }
        // つながらない回にも、すべて知らせる
        server.fail_next(1);
        assert_eq!(b.sync(&server).skipped.len(), 3);
        assert_eq!(last_seq(&server), seq);

        // サーバーで消えたら、もう知らせない
        let remote = Remote::new(server.clone());
        remote.delete(&[("CON.md".into(), 3)]).remove(0).unwrap();
        assert_eq!(b.sync(&server).skipped, ["C:a.md", "x./b.md"]);
        // 使える OS では、そのまま受け取る
        b.places.windows = false;
        if cfg!(not(windows)) {
            b.sync_all(&server);
            assert_eq!(b.read("C:a.md"), Some("C:a.md".into()));
            // 記録にあって手元にない、使えない名前も、削除として送らない
            b.places.windows = true;
            b.delete("C:a.md");
            b.sync(&server);
            assert!(server.body("C:a.md").is_some());
            b.write("d:e.md", "x");
            assert!(b.sync(&server).skipped.contains(&"d:e.md".to_owned()));
            assert_eq!(server.body("d:e.md"), None);
        }
    }

    #[test]
    fn a_problem_with_one_file_does_not_stop_the_others() {
        let (server, a, b) = pair(&[("a.md", "one"), ("big.md", "small"), ("z.md", "z")]);
        a.write("big.md", "from a");
        a.sync_all(&server);
        fs::File::create(b.at("big.md")).unwrap().set_len(MAX_NOTE_BYTES + 1).unwrap();
        b.write("a.md", "two");
        b.write("z.md", "two");
        for (status, body) in [(400, r#"{"error":"bad-path"}"#), (413, r#"{"error":"too-large"}"#), (413, "")]
        {
            b.write("z.md", &format!("{status}{body}"));
            let report = b.run(answering(&server, Method::Put, "a.md", status, body), None);
            assert_eq!((report.stopped, report.skipped), (None, vec!["a.md".into(), "big.md".into()]));
            assert_eq!(server.body("z.md"), Some(format!("{status}{body}").into_bytes()));
        }
        // 大きすぎるファイルには書かず、行は待たせる
        assert_eq!(fs::metadata(b.at("big.md")).unwrap().len(), MAX_NOTE_BYTES + 1);
        assert_eq!(b.record().waiting.len(), 1);
        b.write("big.md", "from b");
        b.sync_all(&server);
        assert_eq!(b.files().len(), 4);
    }

    #[test]
    fn answers_it_does_not_understand_stop_the_round() {
        let good = |path: &str, body: &str, deleted: bool| {
            let hash = hash(body.as_bytes());
            format!(
                r#"{{"path":"{path}","seq":9,"hash":"{hash}","size":3,"kind":"note","deleted":{deleted}}}"#
            )
        };
        for (status, body, expected) in [
            (500, String::new(), 500),
            (200, "{}".into(), 200),
            // 別のファイルの行、違う中身、消した印
            (200, good("b.md", "two", false), 200),
            (200, good("a.md", "one", false), 200),
            (200, good("a.md", "two", true), 200),
        ] {
            let (server, a, _) = pair(&[("a.md", "one"), ("b.md", "b")]);
            a.write("a.md", "two");
            let before = a.record().files;
            let report = a.run(answering(&server, Method::Put, "a.md", status, &body), None);
            assert_eq!(report.stopped, Some(Stopped::Server(expected)), "{body}");
            assert_eq!(a.record().files, before, "{body}");
        }
        let (server, a, _) = pair(&[("a.md", "one"), ("b.md", "b")]);
        a.delete("a.md");
        for row in [good("b.md", "b", true), good("a.md", "one", false)] {
            let report = a.run(answering(&server, Method::Delete, "a.md", 200, &row), None);
            assert_eq!(report.stopped, Some(Stopped::Server(200)));
            assert_eq!(a.record().files.len(), 2);
        }
    }

    #[test]
    fn the_reason_for_stopping_reaches_the_screen() {
        let server = FakeServer::default();
        let a = Device::with(&[("a.md", "a")]);
        for (status, body, expected) in [
            (401, r#"{"error":"unauthorized"}"#, Stopped::Unauthorized),
            (500, r#"{"error":"misconfigured"}"#, Stopped::Misconfigured),
        ] {
            let report = a.run(answering(&server, Method::Get, "status", status, body), None);
            assert_eq!(report.stopped, Some(expected));
        }
        server.fail_next(1);
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Offline));
    }

    #[test]
    fn a_missing_body_waits_without_blocking_the_rest() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        for path in ["b.md", "c.md", "p.png"] {
            a.write(path, path);
        }
        a.sync_all(&server);
        let missing = r#"{"error":"not-found"}"#;
        for (status, body, stopped, skipped) in
            [(404, missing, None, vec!["b.md".to_owned()]), (200, "other", Some(Stopped::Offline), vec![])]
        {
            let report = b.run(answering(&server, Method::Get, "b.md", status, body), None);
            assert_eq!((report.stopped, report.skipped), (stopped, skipped));
            assert_eq!((b.read("b.md"), b.read("p.png")), (None, Some("p.png".into())));
            assert_eq!(b.record().waiting.len(), 1);
        }
        b.sync_all(&server);
        assert_eq!(b.files(), a.files());
    }

    #[test]
    fn a_newer_row_replaces_the_one_that_waits() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        put(&server, "a.md", 1, "two");
        // 行を読んだ後に、サーバーが変わった。同じ回のうちに、新しいほうを受け取る
        let other = server.clone();
        let change = move || drop(put(&other, "a.md", 2, "three"));
        let report = b.run(just_before(&server, Method::Get, "a.md", change), None);
        assert_eq!((report.stopped, b.read("a.md")), (None, Some("three".into())));
        assert_eq!(b.record().waiting, []);
        a.sync_all(&server);
        assert_eq!(a.files(), b.files());
    }

    #[test]
    fn a_change_on_the_server_while_sending_starts_over() {
        for edits in [1, 5] {
            let (server, a, b) = pair(&[("a.md", "one")]);
            a.write("a.md", "from a");
            // 送るたびに、ほかの端末が先に送る
            let (other, left) = (server.clone(), AtomicUsize::new(edits));
            let before = move |request: &Request| {
                let is_put = request.method == Method::Put && request.target.ends_with("/a.md");
                if is_put
                    && left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok()
                {
                    let seq = last_seq(&other);
                    put(&other, "a.md", seq, &format!("other {seq}"));
                }
                None
            };
            let report = a.run(Meddler { server: server.clone(), before }, None);
            assert_eq!(report.stopped, None);
            a.sync_all(&server);
            b.sync_all(&server);
            assert_eq!(a.files(), b.files());
            assert!(a.files().values().any(|text| text == "from a"));
        }
    }

    #[test]
    fn a_name_the_server_takes_for_another_is_skipped() {
        let (server, a, _) = pair(&[("a.md", "one")]);
        a.write("b.md", "b");
        a.write("c.md", "c");
        let report = a.run(answering(&server, Method::Put, "b.md", 409, r#"{"error":"name-taken"}"#), None);
        assert_eq!((report.stopped, report.skipped), (None, vec!["b.md".into()]));
        assert!(server.body("c.md").is_some());
    }

    #[test]
    fn a_lost_reply_does_no_harm() {
        for lost in 1..=4 {
            let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b"), ("c.md", "c")]);
            a.write("a.md", "two");
            a.delete("b.md");
            fs::rename(a.at("c.md"), a.at("C.md")).unwrap();
            // status と changes は届き、送った答えだけが届かない
            let (other, done) = (server.clone(), Mutex::new(false));
            let before = move |request: &Request| {
                let mut done = done.lock().unwrap();
                if request.method != Method::Get && !*done {
                    other.lose_next_reply(lost);
                    *done = true;
                }
                None
            };
            a.run(Meddler { server: server.clone(), before }, None);
            server.lose_next_reply(0);
            a.sync_all(&server);
            b.sync_all(&server);
            let all = map(&[("C.md", "c"), ("a.md", "two")]);
            assert_eq!((a.files(), b.files(), last_seq(&server)), (all.clone(), all, 6), "{lost}");
        }
    }

    #[test]
    fn what_was_done_before_stopping_is_remembered() {
        let server = FakeServer::default();
        let a = Device::with(&[("a.md", "a"), ("b.md", "b"), ("p.png", "p")]);
        a.sync_all(&server);
        // 何度目に止めても、続きから終わりまで進む
        for limit in 0..40 {
            // 消した中身と同じだと、消したメモが戻ってきたことになる
            let (mine, new) = (format!("mine {limit}"), format!("new {limit}"));
            let b = Device::with(&[("a.md", &mine), ("new.md", &new)]);
            let count = Cell::new(0);
            let stop = || {
                count.set(count.get() + 1);
                count.get() > limit
            };
            let seq = last_seq(&server);
            let report = sync(&b.places, &Remote::new(server.clone()), "競合", "daily", None, NOW, &stop);
            assert_eq!(report.stopped, None);
            if limit == 0 {
                assert_eq!(last_seq(&server), seq);
            }
            b.sync_all(&server);
            assert_eq!(b.read(COPY), Some(mine));
            // 控えは増えない
            assert_eq!(b.files().len(), 5, "{limit} {:?}", b.files());
            for path in [COPY, "new.md"] {
                b.delete(path);
            }
            b.sync_all(&server);
        }
    }

    #[test]
    fn a_name_that_is_a_folder_here_is_skipped() {
        let (server, _, b) = pair(&[("a.md", "one")]);
        fs::create_dir(b.at("folder.md")).unwrap();
        b.write("file.md", "");
        put(&server, "folder.md", 0, "x");
        put(&server, "file.md/b.md", 0, "y");
        put(&server, "z.md", 0, "z");
        for _ in 0..2 {
            let report = b.sync(&server);
            assert_eq!(
                (report.stopped, report.skipped),
                (None, vec!["file.md/b.md".into(), "folder.md".into()])
            );
        }
        assert_eq!(b.read("z.md"), Some("z".into()));
    }

    #[cfg(unix)]
    #[test]
    fn never_writes_through_a_link_out_of_the_folder() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("a.md"), "outside").unwrap();
        let (server, a, b) = pair(&[("sub/a.md", "one"), ("b.md", "outside"), ("c.md", "c")]);
        // 初めから、リンクされたフォルダがある
        symlink(outside.path(), b.at("link")).unwrap();
        put(&server, "link/a.md", 0, "bad");
        put(&server, "link/new.md", 0, "bad");
        // 受け取っている間に、フォルダとファイルがリンクに変わる
        a.write("sub/a.md", "bad");
        a.write("sub/new.md", "bad");
        a.write("b.md", "bad");
        a.sync(&server);
        let (sub, note, to) = (b.at("sub"), b.at("b.md"), outside.path().to_owned());
        let change = move || {
            fs::remove_dir_all(&sub).unwrap();
            symlink(&to, &sub).unwrap();
            fs::remove_file(&note).unwrap();
            symlink(to.join("a.md"), &note).unwrap();
        };
        b.run(just_before(&server, Method::Get, "b.md", change), None);
        b.sync(&server);
        assert_eq!(tree(outside.path()), map(&[("a.md", "outside")]));
        assert!(server.rows().iter().all(|row| !row.deleted));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_inside_the_folder_keeps_its_target() {
        let (server, a, b) = pair(&[("real.md", "one"), ("link.md", "one")]);
        b.delete("link.md");
        std::os::unix::fs::symlink("real.md", b.at("link.md")).unwrap();
        a.write("link.md", "two");
        a.sync_all(&server);
        b.sync_all(&server);
        assert!(fs::symlink_metadata(b.at("link.md")).unwrap().is_symlink());
        assert_eq!(b.read("real.md"), Some("two".into()));
        a.delete("link.md");
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("real.md", "two")]));
        assert_eq!(b.removed().into_values().collect::<Vec<_>>(), ["two"]);
    }

    #[test]
    fn deletions_go_first_and_notes_before_pictures() {
        let (server, a, _) = pair(&[("old.md", "x"), ("b.md", "b")]);
        a.delete("old.md");
        for path in ["a.png", "c.png", "z.md"] {
            a.write(path, path);
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = log.clone();
        let before = move |request: &Request| {
            seen.lock().unwrap().push(format!("{:?} {}", request.method, request.target));
            None
        };
        a.run(Meddler { server: server.clone(), before }, None);
        assert_eq!(
            *log.lock().unwrap(),
            [
                "Get /v1/status",
                "Get /v1/changes?since=2",
                "Delete /v1/files/old.md",
                "Put /v1/files/z.md",
                "Put /v1/files/a.png",
                "Put /v1/files/c.png"
            ]
        );
    }

    #[test]
    fn groups_are_small() {
        let len = |sizes: &[u64]| group_len(sizes.iter().copied());
        assert_eq!(len(&[1, 2, 3]), 3);
        assert_eq!(len(&[MAX_IMAGE_BYTES, MAX_IMAGE_BYTES]), 1);
        assert_eq!(len(&[GROUP_BYTES + 1, 1]), 1);
        assert_eq!(len(&[GROUP_BYTES - 1, 1, 1]), 2);
        assert_eq!(len(&[0; 1000]), GROUP_FILES);
    }

    /// 種から決まる、でたらめな数。
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let n = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let n = (n ^ n >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((n ^ n >> 31) % sides as u64) as usize
        }

        fn one_in(&mut self, sides: usize) -> bool {
            self.roll(sides) == 0
        }
    }

    /// 3 台を使う人。書く文章には、毎回違う目印（`<12>`）を入れる。
    struct Person {
        seed: u64,
        dice: Dice,
        written: usize,
        /// 書いた後、消しても上書きしてもいない目印。どこかに残っていなければならない。
        alive: BTreeSet<String>,
        steps: Vec<String>,
    }

    impl Drop for Person {
        fn drop(&mut self) {
            if std::thread::panicking() {
                eprintln!("種 {}\n{}", self.seed, self.steps.join("\n"));
            }
        }
    }

    impl Person {
        const PATHS: [&str; 6] = ["a.md", "が.md", "daily/a.md", "daily/2026-12-28.md", "深い/c.md", "p.png"];

        /// 端末 `name` のフォルダで、1 つのことをする。
        fn act(&mut self, name: usize, folder: &Path) {
            let files: Vec<String> = names(folder).into_iter().collect();
            let path = Self::PATHS[self.dice.roll(Self::PATHS.len())];
            let old = files.iter().find(|found| key(found) == key(path));
            // フォルダの名前は、もうあるほうに合わせる
            let beside = files.iter().find(|found| key(parent(found)) == key(parent(path)));
            let new = folder.join(join(beside.map_or(parent(path), |found| parent(found)), file_name(path)));
            let some = files.get(self.dice.roll(files.len().max(1)));
            let read = |path: &String| fs::read_to_string(folder.join(path)).unwrap();
            let step = match (self.dice.roll(20), some) {
                (0..=4, Some(path)) => {
                    let text = read(path);
                    self.alive.retain(|mark| !text.contains(mark));
                    fs::remove_file(folder.join(path)).unwrap();
                    format!("消す {path} {text:?}")
                }
                (5..=6, Some(from)) if old.is_none() => {
                    fs::create_dir_all(new.parent().unwrap()).unwrap();
                    fs::rename(folder.join(from), &new).unwrap();
                    format!("名前を変える {from} → {path}")
                }
                (7..=8, Some(path)) => {
                    let upper = file_name(path).to_uppercase();
                    let other = if file_name(path) == upper { upper.to_lowercase() } else { upper };
                    let file = folder.join(path);
                    fs::rename(&file, file.with_file_name(&other)).unwrap();
                    format!("大文字と小文字を変える {path} → {other}")
                }
                (9, _) => {
                    let (from, to) = [("daily", "Daily"), ("Daily", "daily")][self.dice.roll(2)];
                    // 区別するディスクで両方があれば、移せない
                    let moved = fs::rename(folder.join(from), folder.join(to)).is_ok();
                    format!("フォルダの名前を変える {from} → {to} {moved}")
                }
                (10, _) if !files.iter().any(|found| key(found) == "daily/2026-12-28.md") => {
                    let daily = files.iter().map(|found| parent(found)).find(|found| key(found) == "daily");
                    let folder = folder.join(daily.unwrap_or("daily"));
                    fs::create_dir_all(&folder).unwrap();
                    fs::write(folder.join("2026-12-28.md"), "# 2026-12-28\n\n").unwrap();
                    "今日のノートを開く".to_owned()
                }
                _ => {
                    self.written += 1;
                    let mark = format!("<{}>", self.written);
                    let before = old.map(read).unwrap_or_default();
                    let kept = if self.dice.one_in(2) { before.as_str() } else { "" };
                    let text = format!("{kept}{mark}");
                    self.alive.retain(|mark| !before.contains(mark) || kept.contains(mark));
                    self.alive.insert(mark);
                    let file = old.map_or(new, |old| folder.join(old));
                    fs::create_dir_all(file.parent().unwrap()).unwrap();
                    let mut opened = fs::File::create(&file).unwrap();
                    opened.write_all(text.as_bytes()).unwrap();
                    // 半分は、ずっと前に書いたことにして、次は読まずに済むようにする
                    if self.dice.one_in(2) {
                        let time = Duration::from_secs(1_000_000_000 + self.written as u64);
                        opened.set_modified(SystemTime::UNIX_EPOCH + time).unwrap();
                    }
                    format!("書く {path} {before:?} → {text:?}")
                }
            };
            self.steps.push(format!("  端末 {name}: {step}"));
        }
    }

    /// 要求が届かなかったり、答えだけがなくなったり、途中でフォルダが変わったりする。
    struct Chaos {
        server: FakeServer,
        person: Arc<Mutex<Person>>,
        name: usize,
        folder: PathBuf,
        /// 何回に 1 回、何かが起きるか。0 なら、何も起きない。
        odds: usize,
    }

    impl Transport for Chaos {
        fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
            let one = |request: &Request| {
                let mut person = self.person.lock().unwrap_or_else(PoisonError::into_inner);
                let event =
                    if self.odds > 0 && person.dice.one_in(self.odds) { person.dice.roll(4) } else { 4 };
                person.steps.push(format!("    {:?} {} {event}", request.method, request.target));
                match event {
                    0 => self.server.fail_next(1),
                    1 => self.server.lose_next_reply(1),
                    2 => person.act(self.name, &self.folder),
                    _ => {}
                }
                let answer = self.server.send(std::slice::from_ref(request)).remove(0);
                if event == 3 {
                    person.act(self.name, &self.folder);
                }
                answer
            };
            requests.iter().map(one).collect()
        }
    }

    /// 種 `seed` の手順を行い、すべての端末が同じになり、書いた文章が残っていることを確かめる。
    fn agree(seed: u64) {
        let person = Person { seed, dice: Dice(seed), written: 0, alive: BTreeSet::new(), steps: Vec::new() };
        let person = Arc::new(Mutex::new(person));
        let (server, devices) = (FakeServer::default(), [Device::new(), Device::new(), Device::new()]);
        let roll = |sides| person.lock().unwrap().dice.roll(sides);
        let log = |step: String| person.lock().unwrap().steps.push(step);
        let clock = Cell::new(NOW);
        let sync_one = |name: usize, odds: usize, limit: usize| {
            let device = &devices[name];
            let mut answer = None;
            loop {
                // たまに、同じ秒に 2 台で控えを作る
                if roll(4) > 0 {
                    clock.set(clock.get() + 1.second());
                }
                log(format!("端末 {name}: 同期 {answer:?} {odds} {limit}"));
                let (person, folder) = (person.clone(), device.places.folder.clone());
                let transport = Chaos { server: server.clone(), person, name, folder, odds };
                let left = Cell::new(limit);
                let stop = || left.replace(left.get().saturating_sub(1)) == 0;
                let remote = Remote::new(transport);
                let report = sync(&device.places, &remote, "競合", "daily", answer, clock.get(), &stop);
                log(format!("  → {report:?}"));
                match report.stopped {
                    Some(Stopped::ManyGone(_)) => {
                        answer = Some([Answer::DeleteEverywhere, Answer::RestoreFromServer][roll(2)]);
                    }
                    _ => return report,
                }
            }
        };
        for _ in 0..60 {
            let name = roll(devices.len());
            match roll(20) {
                0..=13 => person.lock().unwrap().act(name, &devices[name].places.folder),
                14..=15 => drop(sync_one(name, 0, usize::MAX)),
                16..=17 => drop(sync_one(name, 5, usize::MAX)),
                18 => drop(sync_one(name, 0, roll(30))),
                _ => {
                    let _ = fs::remove_file(&devices[name].places.record);
                    log(format!("端末 {name}: 記録をなくす"));
                }
            }
        }
        let mut seq = 0;
        for round in 0..3 {
            seq = last_seq(&server);
            for name in 0..devices.len() {
                let report = sync_one(name, 0, usize::MAX);
                assert_eq!((report.stopped, report.skipped), (None, vec![]), "{round} {name}");
            }
        }
        // 最後の回には、もう何も送らない。2 台が互いに直し続けていれば、終わらない
        assert_eq!(last_seq(&server), seq, "変えていないのに、送り続けている");
        let files = |name: usize| -> BTreeMap<String, (String, String)> {
            let files = devices[name].files().into_iter();
            // フォルダの名前の大文字と小文字は、端末ごとに違ってよい
            files.map(|(path, text)| (key(&path), (file_name(&path).to_owned(), text))).collect()
        };
        let live = server.rows().into_iter().filter(|row| !row.deleted).map(|row| {
            let body = String::from_utf8(server.body(&row.path).unwrap()).unwrap();
            (key(&row.path), (file_name(&row.path).to_owned(), body))
        });
        let live: BTreeMap<_, _> = live.collect();
        for (name, device) in devices.iter().enumerate() {
            assert_eq!(files(name), live, "端末 {name}");
            assert_eq!(device.files().len(), live.len(), "端末 {name}");
            assert_eq!(device.record().waiting, []);
        }
        let mut lost = std::mem::take(&mut person.lock().unwrap().alive);
        for (_, text) in live.values() {
            lost.retain(|mark| !text.contains(mark));
        }
        assert_eq!(lost, BTreeSet::new(), "書いた文章がなくなった");
    }

    fn agree_on_all(seeds: std::ops::Range<u64>) {
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get() as u64);
        std::thread::scope(|scope| {
            for first in 0..threads {
                let seeds = seeds.clone().skip(first as usize).step_by(threads as usize);
                scope.spawn(move || seeds.for_each(agree));
            }
        });
    }

    #[test]
    fn three_devices_always_agree() {
        agree_on_all(0..200);
    }

    /// 種を増やして、手元で確かめる。`MEMORIS_SYNC_SEEDS=1000..6000`。
    #[test]
    #[ignore = "時間がかかる"]
    fn three_devices_agree_on_more_seeds() {
        let range = std::env::var("MEMORIS_SYNC_SEEDS").unwrap_or("1000..6000".into());
        let (from, to) = range.split_once("..").unwrap();
        agree_on_all(from.parse().unwrap()..to.parse().unwrap());
    }
}
