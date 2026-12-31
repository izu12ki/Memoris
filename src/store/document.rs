//! 1 つのメモの読み書き。開いただけでは書き込まず、外での変更を上書きしない。
use super::merge::{Base, Doubtful, is_cut, merge_note};
use super::search::{SETTLED, Stamp};
use jiff::civil::DateTime;
use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

/// ファイルが前に見たときのままかを確かめてから、書き終えるまで持つ。
/// 同期は別のスレッドで同じファイルを置き換えるので、間に入ると、どちらかの内容が消える。
/// 画面が待たされるので、同期は、持ったままディスクに届くのを待ったり、大きいファイルを読んだりしない。
/// 画面の保存は、確かめてから書き終えるまでを 1 つにするため、持ったまま 1 度だけディスクに届くのを待つ。
static WRITES: Mutex<()> = Mutex::new(());
/// Memoris が丸ごと書いたばかりのファイルの場所（`link_target` の形）と、書いた直後の様子。
/// 変わったばかりでも、続きを待たなくてよい。
/// 書く間は `WRITES` を持つので、同じ鍵を持って見れば、抜けはない。
static FINISHED: Mutex<VecDeque<(PathBuf, Stamp)>> = Mutex::new(VecDeque::new());
/// `FINISHED` に覚えておく数。あふれて忘れても、少し待つだけになる。
const MAX_FINISHED: usize = 256;
/// `writing` で待っている数。
static WAITING: AtomicUsize = AtomicUsize::new(0);

/// 書くための鍵を持っている間だけある。
pub(crate) struct Writing(#[expect(dead_code, reason = "捨てるときに鍵を返す")] MutexGuard<'static, ()>);

/// 画面の側が、書く前に取る。
pub(crate) fn writing() -> Writing {
    WAITING.fetch_add(1, Ordering::SeqCst);
    let writing = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
    WAITING.fetch_sub(1, Ordering::SeqCst);
    Writing(writing)
}

/// 同期の側が、書く前に取る。続けて何度も取るので、画面が待っていれば先に譲る。
pub(crate) fn writing_after_others() -> Writing {
    while WAITING.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(Duration::from_micros(50));
    }
    let writing = Writing(WRITES.lock().unwrap_or_else(PoisonError::into_inner));
    #[cfg(test)]
    held::set(true);
    writing
}

#[cfg(test)]
impl Drop for Writing {
    fn drop(&mut self) {
        held::set(false);
    }
}

/// テストで、同期が鍵を持ったままディスクを待っていないかを確かめる。
#[cfg(test)]
pub(crate) mod held {
    use std::cell::Cell;

    thread_local! {
        static BY_SYNC: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn set(is_held: bool) {
        BY_SYNC.set(is_held);
    }

    pub(crate) fn check() {
        assert!(!BY_SYNC.get(), "鍵を持ったまま、ディスクを待っている");
    }
}

/// 画面の側が、`writing` で待っているか。
#[cfg(test)]
pub(crate) fn is_waiting() -> bool {
    WAITING.load(Ordering::SeqCst) > 0
}

/// 今、誰かが書いているか。
#[cfg(test)]
pub(crate) fn is_writing() -> bool {
    WRITES.try_lock().is_err()
}

const BOM: &[u8] = b"\xef\xbb\xbf";

#[derive(Debug)]
pub struct Document {
    pub path: PathBuf,
    /// 編集中の本文。改行がすべて CRLF のファイルでは LF に直して持つ。
    pub text: String,
    /// 競合の控えのファイル名に入れる言葉。
    pub conflict_label: &'static str,
    /// 新しいメモに初めから入れておく本文。ここから変わるまで、ファイルを作らない。
    pub(super) starter: String,
    crlf: bool,
    bom: bool,
    /// 最後に見たディスクの中身。まだファイルがなければ None。
    disk: Option<Vec<u8>>,
    /// 書くのに失敗し、書きかけの中身がディスクにあるかもしれない。
    has_failed: bool,
    /// ファイルに保存できないので控えに残し、画面にもそのままある内容。ここから変わるまで、保存は要らない。
    kept: Option<Vec<u8>>,
    /// 開いている間に外で変わり、書き終わったか分からないまま読んだ。
    unfinished: Option<Unfinished>,
}

/// 書き終わったか分からないファイルを読んだときのこと。
#[derive(Debug)]
pub(crate) struct Unfinished {
    /// 書き始める前の中身。何度かに分けて書かれても、初めのもの。
    before: Vec<u8>,
    /// 読んだ時刻。
    at: SystemTime,
}

#[derive(Debug)]
pub enum OpenError {
    NotUtf8,
    Io(io::Error),
}

/// 外の変更とまとめるかを決めるのに、呼ぶ側しか知らないこと。
pub(crate) struct MergeOptions {
    /// デイリーノートか。名前を使い直さないので、中身がほとんど入れ替わっていても、同じメモとみなす。
    pub(crate) is_daily: bool,
    /// 外の変更が今あったばかりなら、何もせずに `Deferred` を返してよい。
    pub(crate) may_wait: bool,
    /// メモを離れるか、終了するところ。外のファイルが UTF-8 でなくても、手元の内容を控えに残す。
    /// 開いたままなら、画面にあるので残さない。
    pub(crate) is_leaving: bool,
    /// 今の時刻。ファイルの更新日時と比べる。
    pub(crate) time: SystemTime,
}

#[derive(Debug, PartialEq)]
pub enum SaveOutcome {
    Saved,
    Unchanged,
    /// 外でも変わっていたので、両方の変更を 1 つにまとめた。ファイルも `text` も、まとめたものになった。
    Merged,
    /// 外の変更がまだ書いている途中かもしれないので、何もしなかった。`text` はまだ保存していない。
    Deferred,
    /// 外でも変わっていた。手元の内容は `copy` に残し、`text` は外の内容になった。
    /// 外の内容が UTF-8 でなければ、`text` は手元のまま。
    Conflict {
        copy: PathBuf,
    },
    /// メモを離れるのに、ファイルを読めないか、書けなかった。手元の内容は `copy` に残した。`text` は手元のまま。
    Kept {
        copy: PathBuf,
    },
}

#[derive(Debug, PartialEq)]
pub enum DiskState {
    Same,
    Changed,
    Missing,
}

impl Document {
    pub fn open(path: &Path) -> Result<Document, OpenError> {
        let bytes = fs::read(path).map_err(OpenError::Io)?;
        let mut doc = Document::unsaved(path.to_owned(), String::new());
        if doc.adopt(bytes) { Ok(doc) } else { Err(OpenError::NotUtf8) }
    }

    /// まだファイルがないメモ。書かれて初めて `save` で作る。
    pub fn unsaved(path: PathBuf, text: String) -> Document {
        Document {
            path,
            starter: String::new(),
            text,
            conflict_label: "競合",
            crlf: false,
            bom: false,
            disk: None,
            has_failed: false,
            kept: None,
            unfinished: None,
        }
    }

    /// 手元に変更があるときだけ書く。外でも変わっていたら、1 つにまとめるか、両方を残す。
    pub fn save(&mut self, now: DateTime) -> io::Result<SaveOutcome> {
        let options =
            MergeOptions { is_daily: false, may_wait: false, is_leaving: false, time: SystemTime::now() };
        self.save_while(&writing(), now, &options, &mut |_| {})
    }

    /// もう `writing` を取っているときの `save`。ファイルを置き換える直前に、今のディスクの中身を `replacing` に渡す。
    /// 離れるときに失敗したら、手元の内容を控えに残す。控えも作れなければ、失敗を返す。
    pub(crate) fn save_while(
        &mut self,
        _: &Writing,
        now: DateTime,
        options: &MergeOptions,
        replacing: &mut dyn FnMut(&[u8]),
    ) -> io::Result<SaveOutcome> {
        let saved = self.try_save(now, options, replacing);
        let Err(e) = saved else { return saved };
        let ours = self.encode();
        if self.kept.as_ref() == Some(&ours) {
            return Ok(SaveOutcome::Unchanged);
        }
        if !options.is_leaving {
            return Err(e);
        }
        let Ok(copy) = self.keep_copy(&ours, now) else { return Err(e) };
        self.kept = Some(ours);
        Ok(SaveOutcome::Kept { copy })
    }

    fn try_save(
        &mut self,
        now: DateTime,
        options: &MergeOptions,
        replacing: &mut dyn FnMut(&[u8]),
    ) -> io::Result<SaveOutcome> {
        // 控えに残した後で、ファイルが前の中身に戻ったか、初めから変わっていない。手元の内容を、またファイルに書いてみる
        let is_back = self.kept.is_some() && self.read_disk().is_ok_and(|now| now == self.disk);
        if is_back && !self.differs() {
            self.kept = None;
        }
        if !self.is_dirty() && !(is_back && self.differs()) {
            return Ok(SaveOutcome::Unchanged);
        }
        let ours = self.encode();
        let theirs = self.read_disk()?;
        if theirs.as_ref() == Some(&ours) {
            (self.disk, self.has_failed, self.kept) = (Some(ours), false, None);
            return Ok(SaveOutcome::Unchanged);
        }
        match theirs {
            Some(theirs) if self.disk.as_ref() != Some(&theirs) => {
                let meta = fs::metadata(&self.path);
                let is_settled = meta.is_ok_and(|meta| Stamp::settled(&meta, options.time).is_some());
                // まだ書いている途中かもしれない。まとめられるかは、書き終わった中身で決める。比べるのにも時間がかかる
                if options.may_wait && !is_settled {
                    return Ok(SaveOutcome::Deferred);
                }
                if std::str::from_utf8(&theirs).is_err() {
                    if options.is_leaving {
                        let copy = self.keep_copy(&ours, now)?;
                        self.kept = Some(ours);
                        return Ok(SaveOutcome::Conflict { copy });
                    }
                    return Err(io::Error::new(
                        ErrorKind::InvalidData,
                        "the file on disk is no longer UTF-8",
                    ));
                }
                // 書いている途中のものとまとめて置き換えると、残りが、もう名前のないファイルに書かれて消える
                // 前の保存に失敗していれば、書けなかった行を、外で消したことになる
                let base = self.disk.as_ref().filter(|_| is_settled && !self.has_failed);
                let merged = base.and_then(|base| {
                    merge_note(Base::Known(base), &theirs, &ours, options.is_daily, Doubtful::First)
                });
                if let Some(text) = merged
                    && (text == theirs || self.put_at_once(&text, || replacing(&theirs)))
                {
                    self.adopt(text);
                    return Ok(SaveOutcome::Merged);
                }
                let copy = self.keep_copy(&ours, now)?;
                let before = self.text_before(options.time);
                self.adopt(theirs);
                self.doubt_after(before, options.time);
                return Ok(SaveOutcome::Conflict { copy });
            }
            Some(theirs) => {
                // 読んだときのままでも、書いている途中なら、置き換えると残りが消える
                let last = self.unfinished.take();
                if let Some(unfinished) = last.filter(|_| self.is_fresh(options.time)) {
                    if options.may_wait {
                        self.unfinished = Some(unfinished);
                        return Ok(SaveOutcome::Deferred);
                    }
                    if is_cut(&unfinished.before, &theirs) {
                        let copy = self.keep_copy(&ours, now)?;
                        self.adopt(theirs);
                        self.unfinished = Some(unfinished);
                        return Ok(SaveOutcome::Conflict { copy });
                    }
                }
                replacing(&theirs);
            }
            None => {}
        }
        // リンクはそのまま残し、リンク先を置き換える。
        let written = replace(&link_target(&self.path), &ours);
        self.has_failed = written.is_err();
        written?;
        (self.disk, self.kept, self.unfinished) = (Some(ours), None, None);
        Ok(SaveOutcome::Saved)
    }

    /// 外の変更を読む前の中身。少し前に書きかけを読んでいたなら、それより前のもの。
    pub(crate) fn text_before(&mut self, time: SystemTime) -> Option<Vec<u8>> {
        let is_recent = |last: &Unfinished| time.duration_since(last.at).is_ok_and(|age| age <= SETTLED);
        match self.unfinished.take().filter(is_recent) {
            Some(last) => Some(last.before),
            None => self.disk.clone(),
        }
    }

    /// 開いている間に、外で `before` から今の中身に変わったのを読んだ。変わったばかりなら、続きがあるかもしれない。
    pub(crate) fn doubt_after(&mut self, before: Option<Vec<u8>>, time: SystemTime) {
        self.unfinished =
            before.filter(|_| self.is_fresh(time)).map(|before| Unfinished { before, at: time });
    }

    /// ファイルが、ほかのアプリで変わったばかりか。
    fn is_fresh(&self, time: SystemTime) -> bool {
        fs::metadata(&self.path).is_ok_and(|meta| Stamp::settled(&meta, time).is_none())
            && !is_finished(&link_target(&self.path))
    }

    /// 手元の内容を控えに残す。
    fn keep_copy(&self, ours: &[u8], now: DateTime) -> io::Result<PathBuf> {
        let (copy, mut file) = loop {
            let copy = conflict_path(&self.path, self.conflict_label, now);
            match fs::File::create_new(&copy) {
                // 同期が、同じ秒に控えを作った。
                Err(e) if e.kind() == ErrorKind::AlreadyExists && copy.exists() => {}
                file => break (copy, file?),
            }
        };
        if let Err(e) = file.write_all(ours) {
            // 試し直すたびに、書きかけの控えを増やさない
            drop(file);
            let _ = fs::remove_file(&copy);
            return Err(e);
        }
        Ok(copy)
    }

    /// ファイルを `text` に置き換える。直前に `replacing` を呼ぶ。外の変更はほかに残っていないかもしれないので、
    /// 途中で終わるとなくなる書き方しかできなければ、何も変えずに false。
    fn put_at_once(&self, text: &[u8], replacing: impl FnOnce()) -> bool {
        let target = link_target(&self.path);
        let Some(new) = Replacement::prepare(&target, text).ok().and_then(Replacement::at_once) else {
            return false;
        };
        replacing();
        new.commit().is_ok()
    }

    /// 最後に読み書きしてから、ファイルが外で変わったか。
    pub fn disk_state(&self) -> io::Result<DiskState> {
        Ok(match (self.read_disk()?, &self.disk) {
            (None, None) => DiskState::Same,
            (None, Some(_)) => DiskState::Missing,
            (now, seen) if now == *seen => DiskState::Same,
            _ => DiskState::Changed,
        })
    }

    /// 最後に見たディスクの中身。
    pub(crate) fn on_disk(&self) -> Option<&[u8]> {
        self.disk.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        if self.kept.as_ref().is_some_and(|kept| *kept == self.encode()) {
            return false;
        }
        self.differs()
    }

    /// 本文が、最後に見たファイルの中身と違うか。
    fn differs(&self) -> bool {
        match &self.disk {
            Some(disk) => self.encode() != *disk,
            None => self.text != self.starter && !self.encode().is_empty(),
        }
    }

    /// ファイルに保存できないので、手元の内容を控えに残したか。
    pub(crate) fn has_kept(&self) -> bool {
        self.kept.is_some()
    }

    /// まだファイルになっていない新しいメモに、初めから入れておいた本文。
    pub fn starter(&self) -> Option<&str> {
        (self.disk.is_none() && !self.starter.is_empty()).then_some(&self.starter)
    }

    /// 開いたか保存したファイルがあるか。その後で外で消えても、`restore` するまでは true。
    pub fn has_file(&self) -> bool {
        self.disk.is_some()
    }

    /// 外で消されたファイルを、次の `save` で作り直す。
    pub fn restore(&mut self) {
        (self.disk, self.kept) = (None, None);
    }

    fn read_disk(&self) -> io::Result<Option<Vec<u8>>> {
        match fs::read(&self.path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// ディスクの中身を今の内容にする。UTF-8 でなければ何も変えず false。
    fn adopt(&mut self, bytes: Vec<u8>) -> bool {
        let Some((text, crlf, bom)) = decode(&bytes) else { return false };
        self.text = text;
        (self.crlf, self.bom, self.disk) = (crlf, bom, Some(bytes));
        (self.has_failed, self.kept, self.unfinished) = (false, None, None);
        true
    }

    fn encode(&self) -> Vec<u8> {
        encode(&self.text, self.crlf, self.bom)
    }
}

/// 競合したときに、手元の内容を残す控えの、まだ使われていない名前。
pub(crate) fn conflict_path(note: &Path, label: &str, now: DateTime) -> PathBuf {
    let stem = note.file_stem().unwrap_or_default().to_string_lossy();
    let mark = format!(" ({label} {})", now.strftime("%Y-%m-%d %H%M%S"));
    free_path(note.parent().unwrap_or(Path::new("")), &stem, &mark, note.extension())
}

/// ファイルの中身を本文に直す。すべて CRLF だったか、BOM があったかも返す。UTF-8 でなければ None。
pub(super) fn decode(bytes: &[u8]) -> Option<(String, bool, bool)> {
    let bom = bytes.starts_with(BOM);
    let raw = std::str::from_utf8(&bytes[if bom { BOM.len() } else { 0 }..]).ok()?;
    // 混ざった改行は直さない。触っていない行まで変わってしまう。
    let pairs = raw.matches("\r\n").count();
    let crlf = pairs > 0 && pairs == raw.matches('\n').count() && pairs == raw.matches('\r').count();
    Some((if crlf { raw.replace("\r\n", "\n") } else { raw.to_owned() }, crlf, bom))
}

/// `decode` の逆。本文を、ファイルの中身に直す。
pub(super) fn encode(text: &str, crlf: bool, bom: bool) -> Vec<u8> {
    let mut out = if bom { BOM.to_vec() } else { Vec::new() };
    if crlf {
        out.extend(text.replace("\r\n", "\n").replace('\n', "\r\n").into_bytes());
    } else {
        out.extend_from_slice(text.as_bytes());
    }
    out
}

/// リンクをたどった先。先のファイルが消えていても、あるべき場所を返す。
pub fn link_target(path: &Path) -> PathBuf {
    if let Ok(found) = fs::canonicalize(path) {
        return found;
    }
    let mut at = path.to_owned();
    // 輪になったリンクで止まらなくならないよう、回数を限る。
    for _ in 0..40 {
        let Ok(next) = fs::read_link(&at) else { break };
        at = at.parent().unwrap_or(Path::new("")).join(next);
    }
    at
}

/// `folder` の中でまだ使われていない、`stem` に `mark` を付けた名前。使われていれば `-2` から順に探す。
/// 拡張子がなければ `.md`。
pub(super) fn free_path(folder: &Path, stem: &str, mark: &str, extension: Option<&OsStr>) -> PathBuf {
    let extension = extension.unwrap_or(OsStr::new("md")).to_string_lossy();
    let first = folder.join(fit_name(stem, &format!("{mark}.{extension}")));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| folder.join(fit_name(stem, &format!("{mark}-{n}.{extension}"))))
        .find(|path| !path.exists())
        .unwrap()
}

/// `stem` に `end` を付けた、ファイルの名前。長すぎるなら、`end` を残して `stem` を短くする。
pub(crate) fn fit_name(stem: &str, end: &str) -> String {
    const MAX: usize = 255;
    // macOS と Windows は UTF-16 で、Linux はバイトで数える
    let len = |text: &str| {
        if cfg!(any(target_os = "macos", windows)) { text.encode_utf16().count() } else { text.len() }
    };
    let mut stem = stem.to_owned();
    while len(&stem) + len(end) > MAX && stem.pop().is_some() {}
    stem + end
}

/// 別名で書いてから置き換え、書きかけで壊れないようにする。
pub(crate) fn replace(target: &Path, bytes: &[u8]) -> io::Result<()> {
    Replacement::prepare(target, bytes)?.commit()?.map_or(Ok(()), |file| wait_for_disk(&file))
}

/// アプリだけが使うファイルを置き換える。前のファイルの属性は引き継がない。
pub(crate) fn replace_own(target: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::rename(&Beside::write(target, bytes, false)?.0, target)
}

/// ディスクに届くところまで隣に書いてあり、名前を変えるだけになった、`target` の新しい中身。
/// `commit` しなければ、何も変わらない。
pub(crate) struct Replacement<'a> {
    target: &'a Path,
    bytes: &'a [u8],
    /// なければ、`target` に直接書く。
    beside: Option<Beside>,
    /// 名前を変えられなくても、直接は書かない。
    only_at_once: bool,
}

impl<'a> Replacement<'a> {
    pub(crate) fn prepare(target: &'a Path, bytes: &'a [u8]) -> io::Result<Replacement<'a>> {
        let there = is_there(target)?;
        // 置き換えると、ほかの名前（ハードリンク）とのつながりが切れる。
        if has_other_names(target) {
            return Ok(Replacement { target, bytes, beside: None, only_at_once: false });
        }
        // 写してから中身を入れ替え、Finder のタグ、作成日、権限を引き継ぐ。
        let beside = match Beside::write(target, bytes, there) {
            Ok(beside) => Some(beside),
            // フォルダに新しいファイルを作れないだけなら、直接書く。
            Err(e) if e.kind() == ErrorKind::PermissionDenied && there => None,
            Err(e) => return Err(e),
        };
        Ok(Replacement { target, bytes, beside, only_at_once: false })
    }

    /// 途中で終わっても、前か新しい中身のどちらかが、必ず残るものにする。直接書くしかなければ None。
    /// `commit` で名前を変えられなければ、何も変えずに失敗する。
    pub(crate) fn at_once(self) -> Option<Self> {
        self.beside.is_some().then_some(Replacement { only_at_once: true, ..self })
    }

    /// 更新日時を、置き換える前に付けておく。付けられないときと直接書くときは、書いた時刻のままになる。
    pub(crate) fn dated(self, time: SystemTime) -> Self {
        if let Some(beside) = &self.beside {
            let file = fs::File::options().write(true).open(&beside.0);
            let _ = file.and_then(|file| file.set_modified(time));
        }
        self
    }

    /// `target` をこの中身にする。直接書いたなら、ディスクに届くまで待つためのファイルを返す。
    pub(crate) fn commit(self) -> io::Result<Option<fs::File>> {
        let there = is_there(self.target)?;
        if let Some(beside) = &self.beside {
            match fs::rename(&beside.0, self.target) {
                Err(e) if e.kind() == ErrorKind::PermissionDenied && there && !self.only_at_once => {}
                renamed => {
                    renamed?;
                    remember_finished(self.target);
                    return Ok(None);
                }
            }
        }
        let mut file = fs::File::create(self.target)?;
        file.write_all(self.bytes)?;
        remember_finished(self.target);
        Ok(Some(file))
    }
}

/// `target` を丸ごと書き終えた。
fn remember_finished(target: &Path) {
    let Ok(meta) = fs::metadata(target) else { return };
    let target = link_target(target);
    let mut finished = FINISHED.lock().unwrap_or_else(PoisonError::into_inner);
    finished.truncate(MAX_FINISHED - 1);
    finished.push_front((target, Stamp::new(&meta)));
}

/// `target`（`link_target` の形）は、Memoris が丸ごと書いたままか。
fn is_finished(target: &Path) -> bool {
    let Ok(meta) = fs::metadata(target) else { return false };
    let now = Stamp::new(&meta);
    let finished = FINISHED.lock().unwrap_or_else(PoisonError::into_inner);
    finished.iter().any(|(at, stamp)| at == target && *stamp == now)
}

/// ファイルがあるか。読み取り専用なら、置き換えてはいけないので失敗にする。
fn is_there(target: &Path) -> io::Result<bool> {
    let old = fs::metadata(target).ok().map(|m| m.permissions());
    if old.as_ref().is_some_and(fs::Permissions::readonly) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    Ok(old.is_some())
}

/// 隣に書いた、別名のファイル。名前を変えないまま捨てると、消える。
struct Beside(PathBuf);

impl Beside {
    /// `copies` なら、前のファイルの属性を引き継ぐ。
    fn write(target: &Path, bytes: &[u8], copies: bool) -> io::Result<Beside> {
        // 同期は別のスレッドで同じフォルダに書く。書きかけのファイルが混ざらないよう、名前を毎回変える。
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let beside = Beside(target.with_file_name(format!("{}{n}{BESIDE_END}", beside_start())));
        if copies {
            fs::copy(target, &beside.0)?;
        }
        write_synced(&beside.0, bytes)?;
        Ok(beside)
    }
}

const BESIDE_END: &str = ".memoris-tmp";

/// 動いているアプリごとに違う、`Beside` の名前の始まり。
fn beside_start() -> String {
    format!(".memoris-{}-", std::process::id())
}

/// このアプリの `Beside` の名前か。書いている間にフォルダの名前が変わると、消せずに残る。
/// メモのフォルダでは、使っている間は書くための鍵を持っているか、同期のスレッドの中なので、同期が鍵を取れば、
/// 残ったものだけになる。設定フォルダには鍵を持たずに書くが、それがメモのフォルダの中にあれば、同期は動かない。
pub(crate) fn is_beside(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| name.starts_with(&beside_start()) && name.ends_with(BESIDE_END))
}

impl Drop for Beside {
    fn drop(&mut self) {
        // 名前を変えた後なら、もうない
        let _ = fs::remove_file(&self.0);
    }
}

/// 停電しても空のファイルが残らないよう、ディスクに届くまで待つ。
fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    wait_for_disk(&file)
}

/// ディスクに届くまで待つ。単体テストでは待たない。停電は試せず、何万回も書くと遅いため。
pub(crate) fn wait_for_disk(file: &fs::File) -> io::Result<()> {
    #[cfg(test)]
    held::check();
    if cfg!(test) { Ok(()) } else { file.sync_all() }
}

#[cfg(unix)]
fn has_other_names(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(path).is_ok_and(|m| m.nlink() > 1)
}

#[cfg(not(unix))]
fn has_other_names(_: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// 同期は続けて何度も鍵を取る。待っている保存を、いつまでも後回しにしない。
    #[test]
    fn a_waiting_save_goes_before_the_next_file_of_sync() {
        let (count, is_over) = (AtomicUsize::new(0), std::sync::atomic::AtomicBool::new(false));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !is_over.load(Ordering::SeqCst) {
                    let _writing = writing_after_others();
                    count.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            let mut most = 0;
            for _ in 0..50 {
                while count.load(Ordering::SeqCst) == 0 {
                    std::thread::yield_now();
                }
                let before = count.load(Ordering::SeqCst);
                let writing = writing();
                most = most.max(count.load(Ordering::SeqCst) - before);
                drop(writing);
                std::thread::sleep(Duration::from_millis(1));
            }
            is_over.store(true, Ordering::SeqCst);
            // 待ち始める直前に取られた 1 つは、待つしかない
            assert!(most <= 2, "{most}");
        });
    }

    fn now() -> DateTime {
        DateTime::constant(2026, 12, 22, 15, 30, 45, 0)
    }

    fn file(bytes: impl AsRef<[u8]>) -> (TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.md");
        fs::write(&path, bytes).unwrap();
        (dir, path)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<_> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn opening_does_not_touch_the_file() {
        let (_dir, path) = file("a\n");
        let before = fs::metadata(&path).unwrap().modified().unwrap();
        let mut doc = Document::open(&path).unwrap();
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Unchanged);
        assert_eq!(fs::read(&path).unwrap(), b"a\n");
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn keeps_crlf_and_missing_final_newline() {
        let (_dir, path) = file("a\r\nb");
        let mut doc = Document::open(&path).unwrap();
        assert_eq!(doc.text, "a\nb");
        doc.text = "a\nc".into();
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Saved);
        assert_eq!(fs::read(&path).unwrap(), b"a\r\nc");
    }

    #[test]
    fn mixed_newlines_are_left_alone() {
        let (_dir, path) = file("a\r\nb\nc");
        let mut doc = Document::open(&path).unwrap();
        assert_eq!(doc.text, "a\r\nb\nc");
        doc.text = "a\r\nb\nd".into();
        doc.save(now()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"a\r\nb\nd");
    }

    #[test]
    fn keeps_a_utf8_bom() {
        let (_dir, path) = file(b"\xef\xbb\xbfa");
        let mut doc = Document::open(&path).unwrap();
        assert_eq!(doc.text, "a");
        doc.text = "b".into();
        doc.save(now()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"\xef\xbb\xbfb");
    }

    #[test]
    fn rejects_non_utf8() {
        let (_dir, path) = file([0x93, 0xfa]);
        assert!(matches!(Document::open(&path), Err(OpenError::NotUtf8)));
        assert_eq!(fs::read(&path).unwrap(), [0x93, 0xfa]);
    }

    #[cfg(unix)]
    #[test]
    fn saves_through_a_symlink() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let (dir, path) = file("a");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("link.md");
        symlink(&path, &link).unwrap();
        let mut doc = Document::open(&link).unwrap();
        doc.text = "b".into();
        doc.save(now()).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"b");
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_read_only_file_is_not_replaced() {
        let (_dir, path) = file("a");
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();
        let mut doc = Document::open(&path).unwrap();
        doc.text = "b".into();
        assert_eq!(doc.save(now()).unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"a");
        #[cfg(windows)]
        {
            let mut perms = fs::metadata(&path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(&path, perms).unwrap();
        }
    }

    #[test]
    fn conflict_keeps_both() {
        let (dir, path) = file("元");
        let mut doc = Document::open(&path).unwrap();
        fs::write(&path, "外").unwrap();
        doc.text = "内".into();
        let copy = dir.path().join("t (競合 2026-12-22 153045).md");
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Conflict { copy: copy.clone() });
        assert_eq!(fs::read_to_string(&path).unwrap(), "外");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "内");
        assert_eq!(doc.text, "外");
        assert_eq!(doc.disk_state().unwrap(), DiskState::Same);
        assert!(!doc.is_dirty());
    }

    /// ずっと前に変わったことにする。
    fn age(path: &Path) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
    }

    fn save_with(doc: &mut Document, is_daily: bool, may_wait: bool) -> SaveOutcome {
        let options = MergeOptions { is_daily, may_wait, is_leaving: !may_wait, time: SystemTime::now() };
        doc.save_while(&writing(), now(), &options, &mut |_| {}).unwrap()
    }

    /// `base` を開いて `ours` に書き換え、外では `theirs` になった。
    fn changed_on_both_sides(base: &str, theirs: &str, ours: &str) -> (TempDir, PathBuf, Document) {
        let (dir, path) = file(base);
        let mut doc = Document::open(&path).unwrap();
        fs::write(&path, theirs).unwrap();
        age(&path);
        doc.text = ours.into();
        (dir, path, doc)
    }

    #[test]
    fn an_outside_change_elsewhere_is_merged() {
        for newline in ["\n", "\r\n"] {
            let on_disk = |text: &str| text.replace('\n', newline);
            let (dir, path, mut doc) =
                changed_on_both_sides(&on_disk("a\nb\n"), &on_disk("A\nb\n"), "a\nB\n");
            assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Merged);
            assert_eq!(doc.text, "A\nB\n");
            assert_eq!(fs::read_to_string(&path).unwrap(), on_disk("A\nB\n"));
            assert_eq!(names(dir.path()), ["t.md"], "控えを作らない");
            assert!(!doc.is_dirty());
            assert_eq!(doc.disk_state().unwrap(), DiskState::Same);
            // まとめた中身を元に、次もまとめられる
            fs::write(&path, on_disk("A\nB\nc\n")).unwrap();
            age(&path);
            doc.text = "0\nA\nB\n".into();
            assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Merged);
            assert_eq!(fs::read_to_string(&path).unwrap(), on_disk("0\nA\nB\nc\n"));
        }
    }

    /// 同じ場所に足したら、ディスクにあったほうを上に置く。
    #[test]
    fn lines_added_outside_go_above_ours() {
        let (_dir, path, mut doc) = changed_on_both_sides("a\n", "a\n外\n", "a\n内\n");
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Merged);
        assert_eq!(fs::read_to_string(&path).unwrap(), "a\n外\n内\n");
    }

    #[test]
    fn an_outside_change_of_the_same_line_is_a_conflict() {
        let (dir, path, mut doc) = changed_on_both_sides("a\nb\n", "a\n外\n", "a\n内\n");
        let copy = dir.path().join("t (競合 2026-12-22 153045).md");
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Conflict { copy: copy.clone() });
        assert_eq!((fs::read_to_string(&path).unwrap(), &*doc.text), ("a\n外\n".into(), "a\n外\n"));
        assert_eq!(fs::read_to_string(&copy).unwrap(), "a\n内\n");
    }

    /// 同じ名前を使い直した別のメモとは、行が重ならなくてもまとめない。デイリーノートの名前は使い直さない。
    #[test]
    fn another_note_under_the_same_name_is_a_conflict() {
        let (base, more, other) =
            ("# 無題 1\n牛乳\n卵\n", "# 無題 1\n牛乳\n卵\nパン\n", "# 無題 1\n会議\n資料\n");
        for (theirs, ours) in [(other, more), (more, other)] {
            let (_dir, path, mut doc) = changed_on_both_sides(base, theirs, ours);
            let SaveOutcome::Conflict { copy } = doc.save(now()).unwrap() else { panic!("控えがない") };
            assert_eq!(fs::read_to_string(&path).unwrap(), theirs);
            assert_eq!(fs::read_to_string(copy).unwrap(), ours);

            let (dir, path, mut doc) = changed_on_both_sides(base, theirs, ours);
            assert_eq!(save_with(&mut doc, true, false), SaveOutcome::Merged);
            assert_eq!(fs::read_to_string(&path).unwrap(), "# 無題 1\n会議\n資料\nパン\n");
            assert_eq!(names(dir.path()), ["t.md"]);
        }
    }

    /// サーバーが受け取れない大きさにはしない。
    #[test]
    fn a_merged_text_over_the_limit_is_a_conflict() {
        for over in [0, 1] {
            let (above, below) = ("x".repeat(2_000_000), "y".repeat(2_000_000 - "\na\n\n".len() + over));
            let (theirs, ours) = (format!("{above}\na\n"), format!("a\n{below}\n"));
            let (dir, path, mut doc) = changed_on_both_sides("a\n", &theirs, &ours);
            let saved = doc.save(now()).unwrap();
            assert_eq!(saved == SaveOutcome::Merged, over == 0);
            assert_eq!(names(dir.path()).len(), 1 + over);
            let size = if over == 0 { 4_000_000 } else { theirs.len() };
            assert_eq!(fs::read(&path).unwrap().len(), size);
        }
    }

    /// 同期が元の中身として使えるよう、まとめる前にディスクにあったものを、置き換える前に渡す。
    #[test]
    fn the_text_replaced_by_a_merge_is_handed_over_first() {
        let (_dir, path, mut doc) = changed_on_both_sides("a\nb\n", "A\nb\n", "a\nB\n");
        let mut handed = vec![];
        let options =
            MergeOptions { is_daily: false, may_wait: true, is_leaving: false, time: SystemTime::now() };
        let mut replacing = |body: &[u8]| {
            assert_eq!(fs::read(&path).unwrap(), body, "まだ置き換えていない");
            handed.push(body.to_owned());
        };
        assert_eq!(doc.save_while(&writing(), now(), &options, &mut replacing).unwrap(), SaveOutcome::Merged);
        assert_eq!(handed, [b"A\nb\n"]);
    }

    /// 手元の変更がもう入っているなら、ファイルには書かない。
    #[test]
    fn a_change_already_in_the_file_is_only_read() {
        let (_dir, path, mut doc) = changed_on_both_sides("a\nb\nc\nd\n", "A\nb\nC\nd\n", "a\nb\nC\nd\n");
        let options =
            MergeOptions { is_daily: false, may_wait: true, is_leaving: false, time: SystemTime::now() };
        let mut replacing = |_: &[u8]| panic!("置き換えない");
        assert_eq!(doc.save_while(&writing(), now(), &options, &mut replacing).unwrap(), SaveOutcome::Merged);
        assert_eq!((&*doc.text, fs::read_to_string(&path).unwrap()), ("A\nb\nC\nd\n", "A\nb\nC\nd\n".into()));
        assert!(!doc.is_dirty());
    }

    /// ほかのアプリの書きかけ。デイリーノートか、元の中身、書いてあるところ、残り。手元では「- 手元」を足す。
    const HALF: [(bool, &str, &str, &str); 4] = [
        (true, DAY, "", "# 2026-12-30\n\n- A\n- B\n- C\n- D\n- 外\n"),
        (true, DAY, "# 2026-12-30\n\n- A\n", "- B\n- C\n- D\n- 外\n"),
        (false, DAY, "# 2026-12-30\n\n- A\n- B\n", "- C\n- D\n- 外\n"),
        (false, DAY, "# 2026-12-30\n\n- A\n- B\n- C\n- D\n- the", "irs\n"),
    ];
    const DAY: &str = "# 2026-12-30\n\n- A\n- B\n- C\n- D\n";

    /// `HALF` の 1 つを、書いている途中で止める。
    fn half_written(base: &str, written: &str) -> (TempDir, PathBuf, Document, fs::File) {
        let (dir, path) = file(base);
        let mut doc = Document::open(&path).unwrap();
        doc.text = format!("{base}- 手元\n");
        let mut writer = fs::File::create(&path).unwrap();
        writer.write_all(written.as_bytes()).unwrap();
        (dir, path, doc, writer)
    }

    /// ほかのアプリが書き終えるまで待ってから、まとめる。
    #[test]
    fn a_file_being_written_is_merged_after_it_is_finished() {
        for (is_daily, base, written, rest) in HALF {
            let (dir, path, mut doc, mut writer) = half_written(base, written);
            // 今と同じか、未来の日時なら、まだ途中とみなす
            for time in [SystemTime::now(), SystemTime::now() + Duration::from_secs(3600)] {
                writer.set_modified(time).unwrap();
                assert_eq!(save_with(&mut doc, is_daily, true), SaveOutcome::Deferred, "{written:?}");
                assert_eq!(fs::read_to_string(&path).unwrap(), written, "触らない");
                assert_eq!(doc.text, format!("{base}- 手元\n"));
                assert!(doc.is_dirty());
            }
            writer.write_all(rest.as_bytes()).unwrap();
            drop(writer);
            age(&path);
            assert_eq!(save_with(&mut doc, is_daily, true), SaveOutcome::Merged);
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{written}{rest}- 手元\n"));
            assert_eq!(names(dir.path()), ["t.md"]);
        }
    }

    /// まとめられないように見えても、変わったばかりなら待つ。書き終われば、まとめられることもある。
    #[test]
    fn a_change_that_cannot_be_merged_yet_waits_too() {
        let (dir, path, mut doc) = changed_on_both_sides("a\nb\nc\n", "a\nx", "a\nb\nC\n");
        fs::write(&path, "a\nx").unwrap();
        assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Deferred);
        assert_eq!((names(dir.path()), doc.is_dirty()), (vec!["t.md".into()], true));
        // 待てないなら、すぐ控えに残す
        assert!(matches!(save_with(&mut doc, false, false), SaveOutcome::Conflict { .. }));
        let (dir, path, mut doc) = changed_on_both_sides("a\nb\nc\n", "a\nx", "a\nb\nC\n");
        fs::write(&path, "a\nx\nb\nc\n").unwrap();
        assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Deferred);
        age(&path);
        assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Merged);
        assert_eq!(fs::read_to_string(&path).unwrap(), "a\nx\nb\nC\n");
        assert_eq!(names(dir.path()), ["t.md"]);
    }

    /// 待てないときは、手元の内容を控えに残し、ほかのアプリに最後まで書かせる。
    #[test]
    fn a_file_being_written_is_never_replaced() {
        for (is_daily, base, written, rest) in HALF {
            let (_dir, path, mut doc, mut writer) = half_written(base, written);
            let saved = save_with(&mut doc, is_daily, false);
            let SaveOutcome::Conflict { copy } = saved else { panic!("{written:?} {saved:?}") };
            writer.write_all(rest.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{written}{rest}"));
            assert_eq!(fs::read_to_string(copy).unwrap(), format!("{base}- 手元\n"));
        }
    }

    /// 日本語のどのバイトで切れていても、書き終わるまで待ってまとめるか、手元の内容を 1 つだけ控えに残す。
    #[test]
    fn a_text_cut_inside_a_character_loses_nothing() {
        let (base, theirs) = ("一\n二\n三\n", "一\n二つ\n三\n外\n");
        for end in 0..theirs.len() {
            let (written, rest) = theirs.as_bytes().split_at(end);
            for is_leaving in [false, true] {
                let (dir, path, mut doc, mut writer) = half_written(base, "");
                writer.write_all(written).unwrap();
                let saved = save_with(&mut doc, false, !is_leaving);
                assert_eq!(fs::read(&path).unwrap(), written, "触らない");
                if is_leaving {
                    let SaveOutcome::Conflict { copy } = saved else { panic!("{end} {saved:?}") };
                    assert_eq!(fs::read_to_string(copy).unwrap(), format!("{base}- 手元\n"));
                    assert!(!doc.is_dirty());
                    assert_eq!(save_with(&mut doc, false, false), SaveOutcome::Unchanged);
                    assert_eq!(names(dir.path()).len(), 2, "控えは 1 つ");
                } else {
                    assert_eq!(saved, SaveOutcome::Deferred, "{end}");
                    assert!(doc.is_dirty());
                }
                writer.write_all(rest).unwrap();
                drop(writer);
                age(&path);
                if !is_leaving {
                    assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Merged);
                    assert_eq!(names(dir.path()), ["t.md"]);
                }
                let mine = if is_leaving { "" } else { "- 手元\n" };
                assert_eq!(fs::read_to_string(&path).unwrap(), format!("{theirs}{mine}"));
            }
        }
    }

    /// 本当に UTF-8 でなくなったら、離れるまでは控えを作らずに失敗し、画面の内容を持ち続ける。
    #[test]
    fn a_file_that_is_no_longer_utf8_is_copied_only_when_leaving() {
        let (dir, path, mut doc) = changed_on_both_sides("a\n", "", "a\nb\n");
        fs::write(&path, [0x93, 0xfa]).unwrap();
        age(&path);
        let options =
            MergeOptions { is_daily: false, may_wait: true, is_leaving: false, time: SystemTime::now() };
        for _ in 0..2 {
            let failed = doc.save_while(&writing(), now(), &options, &mut |_| {}).unwrap_err();
            assert_eq!(failed.kind(), ErrorKind::InvalidData);
            assert!(doc.is_dirty() && doc.text == "a\nb\n");
            assert_eq!(names(dir.path()), ["t.md"]);
        }
        let mut copies = 1;
        for text in ["a\nb\n", "a\nb\nc\n"] {
            // 同じ内容は 1 つだけ。打ち足したら、それも残す
            doc.text = text.into();
            let SaveOutcome::Conflict { copy } = save_with(&mut doc, false, false) else {
                panic!("控えがない")
            };
            assert_eq!(fs::read_to_string(copy).unwrap(), text);
            assert_eq!(save_with(&mut doc, false, false), SaveOutcome::Unchanged);
            copies += 1;
            assert_eq!(names(dir.path()).len(), copies);
        }
        assert_eq!(fs::read(&path).unwrap(), [0x93, 0xfa]);
        // 控えがあっても、ファイルが消えていれば書き直す
        fs::remove_file(&path).unwrap();
        doc.restore();
        assert_eq!(save_with(&mut doc, false, false), SaveOutcome::Saved);
        assert_eq!(fs::read_to_string(&path).unwrap(), "a\nb\nc\n");
    }

    /// 控えに残した後で、ファイルが最後に見た中身に戻ったら、手元の内容を書く。ほかの中身なら、控えだけでよい。
    #[test]
    fn a_text_kept_in_a_copy_is_saved_once_the_file_is_back() {
        let (dir, path, mut doc) = changed_on_both_sides("a\n", "", "a\nb\n");
        fs::write(&path, [0x93, 0xfa]).unwrap();
        assert!(matches!(save_with(&mut doc, false, false), SaveOutcome::Conflict { .. }));
        for other in [&b"\x93"[..], b"c\n"] {
            fs::write(&path, other).unwrap();
            assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Unchanged);
            assert_eq!(fs::read(&path).unwrap(), other);
        }
        fs::write(&path, "a\n").unwrap();
        assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Saved);
        assert_eq!(fs::read_to_string(&path).unwrap(), "a\nb\n");
        assert!(!doc.is_dirty());
        assert_eq!(names(dir.path()).len(), 2);
    }

    /// 長く止まっていても、終わりがまだないと分かれば、まとめない。足した行の途中で止まったものは、見分けられない。
    #[test]
    fn a_stalled_writer_is_not_merged() {
        let in_a_line = (true, DAY, "# 2026-12-30\n\n- A\n- B\n- C\n- ", "D\n- 外\n");
        for (is_daily, base, written, rest) in HALF[..3].iter().copied().chain([in_a_line]) {
            let (_dir, path, mut doc, mut writer) = half_written(base, written);
            age(&path);
            let saved = save_with(&mut doc, is_daily, true);
            let SaveOutcome::Conflict { copy } = saved else { panic!("{written:?} {saved:?}") };
            writer.write_all(rest.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), format!("{written}{rest}"));
            assert_eq!(fs::read_to_string(copy).unwrap(), format!("{base}- 手元\n"));
        }
    }

    /// 最後の行を直しただけなら、書きかけとはみなさない。
    #[test]
    fn ticking_the_last_item_is_merged_with_a_line_below_it() {
        let (base, ticked, added) = ("- [ ] a\n- [ ] b\n", "- [ ] a\n- [x] b\n", "- [ ] a\n- [ ] b\n- c\n");
        for (theirs, ours) in [(ticked, added), (added, ticked)] {
            let (_dir, path, mut doc) = changed_on_both_sides(base, theirs, ours);
            assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Merged);
            assert_eq!(fs::read_to_string(&path).unwrap(), "- [ ] a\n- [x] b\n- c\n");
        }
    }

    /// 直接書くと、途中で終わったときに外の変更が消える。まとめずに、手元の内容を控えに残す。
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_swapped_is_not_merged() {
        let (dir, path, mut doc) = changed_on_both_sides("a\nb\n", "A\nb\n", "a\nB\n");
        fs::hard_link(&path, dir.path().join("other.md")).unwrap();
        let SaveOutcome::Conflict { copy } = doc.save(now()).unwrap() else { panic!("控えがない") };
        assert_eq!(fs::read_to_string(&path).unwrap(), "A\nb\n");
        assert_eq!(fs::read_to_string(copy).unwrap(), "a\nB\n");
    }

    /// 書きかけで終わったファイルは、外で行を消したように見える。まとめると、その行が消える。
    #[test]
    fn nothing_is_merged_after_a_failed_save() {
        let dir = tempfile::tempdir().unwrap();
        let (sub, away) = (dir.path().join("sub"), dir.path().join("away"));
        fs::create_dir(&sub).unwrap();
        let path = sub.join("t.md");
        fs::write(&path, "a\nb\nc\n").unwrap();
        let mut doc = Document::open(&path).unwrap();
        doc.text = "a\nb\nc\nd\n".into();
        fs::rename(&sub, &away).unwrap();
        assert!(doc.save(now()).is_err());
        fs::rename(&away, &sub).unwrap();
        fs::write(&path, "a\nb\n").unwrap();
        let SaveOutcome::Conflict { copy } = doc.save(now()).unwrap() else { panic!("控えがない") };
        assert_eq!(fs::read_to_string(copy).unwrap(), "a\nb\nc\nd\n");
        // 読み直した後は、またまとめる
        fs::write(&path, "A\nb\n").unwrap();
        age(&path);
        doc.text = "a\nB\n".into();
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Merged);
    }

    #[test]
    fn recreates_a_deleted_file() {
        let (_dir, path) = file("a");
        let mut doc = Document::open(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(doc.disk_state().unwrap(), DiskState::Missing);
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Unchanged, "入力がなければ作り直さない");
        assert!(!path.exists());
        doc.text = "ab".into();
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Saved);
        assert_eq!(fs::read(&path).unwrap(), b"ab");
    }

    #[test]
    fn failed_save_keeps_text_and_leaves_no_temp_file() {
        let (dir, _) = file("a");
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        let mut doc = Document::unsaved(sub.join("n.md"), "本文".into());
        fs::remove_dir(&sub).unwrap();
        assert!(doc.save(now()).is_err());
        assert_eq!(doc.text, "本文");
        assert!(doc.is_dirty());
        fs::create_dir(&sub).unwrap();
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Saved);
        assert_eq!(names(&sub), ["n.md"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn saving_keeps_tags_and_the_creation_date() {
        use std::process::Command;
        let (_dir, path) = file("a");
        let xattr = |args: &[&str]| Command::new("/usr/bin/xattr").args(args).arg(&path).output().unwrap();
        // xattr -w は「名前 値 ファイル」の順。
        assert!(xattr(&["-w", "com.apple.metadata:_kMDItemUserTags", "red"]).status.success());
        let created = fs::metadata(&path).unwrap().created().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut doc = Document::open(&path).unwrap();
        doc.text = "ab".into();
        doc.save(now()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"ab");
        assert_eq!(xattr(&["-p", "com.apple.metadata:_kMDItemUserTags"]).stdout.trim_ascii(), b"red");
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.created().unwrap(), created);
        assert!(meta.modified().unwrap() > created, "更新日時は新しくなる");
    }

    #[cfg(unix)]
    #[test]
    fn hard_links_and_locked_folders_are_saved_in_place() {
        use std::os::unix::fs::PermissionsExt as _;
        let (dir, path) = file("a");
        let other = dir.path().join("other.md");
        fs::hard_link(&path, &other).unwrap();
        let mut doc = Document::open(&path).unwrap();
        doc.text = "b".into();
        doc.save(now()).unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"b");

        fs::remove_file(&other).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        doc.text = "c".into();
        let saved = doc.save(now());
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(saved.unwrap(), SaveOutcome::Saved);
        assert_eq!(fs::read(&path).unwrap(), b"c");
        assert_eq!(names(dir.path()), ["t.md"]);
    }

    /// 長い名前は、前の部分を短くする。収まる名前は変えない。
    #[test]
    fn a_conflict_copy_fits_in_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let mark = " (競合 2026-12-22 153045)";
        for letter in ["a", "長", "𠮷", "が"] {
            // どの OS でも使える、いちばん長い名前
            let stem = letter.repeat((255 - ".md".len()) / letter.len());
            let note = dir.path().join(format!("{stem}.md"));
            fs::write(&note, "").unwrap();
            let copies = [(); 2].map(|()| {
                let copy = conflict_path(&note, "競合", now());
                fs::File::create_new(&copy).unwrap();
                copy.file_name().unwrap().to_str().unwrap().to_owned()
            });
            assert!(copies[0].ends_with(&format!("{mark}.md")), "{copies:?}");
            assert!(copies[1].ends_with(&format!("{mark}-2.md")), "{copies:?}");
            for copy in copies {
                let kept = copy.split_once(mark).unwrap().0;
                assert!(stem.starts_with(kept) && kept.len() > 100, "{copy}");
            }
        }
        // Linux では、上で "a" を短くした控えと同じ長さになるので、違う文字を使う
        let fits = "b".repeat(255 - mark.len() - ".md".len());
        let copy = conflict_path(&dir.path().join(format!("{fits}.md")), "競合", now());
        assert_eq!(copy, dir.path().join(format!("{fits}{mark}.md")));
    }

    #[test]
    fn a_conflict_copy_keeps_the_extension() {
        let dir = tempfile::tempdir().unwrap();
        for (name, want) in
            [("a.txt", "a (競合 2026-12-22 153045).txt"), ("b", "b (競合 2026-12-22 153045).md")]
        {
            let path = dir.path().join(name);
            fs::write(&path, "元").unwrap();
            let mut doc = Document::open(&path).unwrap();
            doc.text = "手元".into();
            fs::write(&path, "外").unwrap();
            assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Conflict { copy: dir.path().join(want) });
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_whose_target_was_deleted_stays_a_link() {
        let (dir, path) = file("a");
        let (first, second) = (dir.path().join("first.md"), dir.path().join("second.md"));
        // 相対パスのリンクが 2 段になっていてもたどる。
        std::os::unix::fs::symlink("t.md", &second).unwrap();
        std::os::unix::fs::symlink("second.md", &first).unwrap();
        let mut doc = Document::open(&first).unwrap();
        fs::remove_file(&path).unwrap();
        doc.text = "b".into();
        assert_eq!(doc.save(now()).unwrap(), SaveOutcome::Saved);
        assert!(first.is_symlink() && second.is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"b");
    }

    /// ほかのアプリの書きかけを読み込んだ後でも、書き終わるまでは置き換えない。残りが、名前のないファイルに書かれて消える。
    #[test]
    fn a_half_written_file_that_was_read_is_not_replaced() {
        // 読み込んだところまでは、開いたときと同じ中身なので、外の変更には見えない
        for by_copy in [false, true] {
            let (dir, path) = file("a\nb\n");
            let mut doc = Document::open(&path).unwrap();
            let mut writer = fs::File::create(&path).unwrap();
            writer.write_all(b"a\n").unwrap();
            if by_copy {
                doc.text = "a\nb\n前\n".into();
                assert!(matches!(save_with(&mut doc, false, false), SaveOutcome::Conflict { .. }));
            } else {
                doc = read_again(doc);
            }
            doc.text = "a\n手元\n".into();
            let first = save_with(&mut doc, false, true);
            writer.write_all(b"b\nc\n").unwrap();
            drop(writer);
            age(&path);
            let second = save_with(&mut doc, false, true);
            assert_eq!((first, second), (SaveOutcome::Deferred, SaveOutcome::Merged), "{by_copy}");
            assert_eq!(fs::read_to_string(&path).unwrap(), "a\nb\nc\n手元\n");
            assert_eq!(names(dir.path()).len(), 1 + usize::from(by_copy));
        }
    }

    /// 画面が、外で変わったファイルを読み直したのと同じ。
    fn read_again(mut old: Document) -> Document {
        let mut doc = Document::open(&old.path).unwrap();
        doc.doubt_after(old.text_before(SystemTime::now()), SystemTime::now());
        doc
    }

    /// 待てないなら、終わりが切れて見えるときだけ控えに残す。何度かに分けて書かれても、書き始める前と比べる。
    #[test]
    fn leaving_a_half_written_file_that_was_read_leaves_a_copy() {
        for (parts, is_whole) in [(&["a\n", "a\nb\n"][..], false), (&["a\n", "a\nb\nc\nd\n"], true)] {
            let (dir, path) = file("a\nb\nc\n");
            let mut doc = Document::open(&path).unwrap();
            for part in parts {
                fs::write(&path, part).unwrap();
                doc = read_again(doc);
            }
            let theirs = doc.text.clone();
            doc.text += "手元\n";
            let ours = doc.text.clone();
            let saved = save_with(&mut doc, false, false);
            if is_whole {
                assert_eq!((saved, names(dir.path()).len()), (SaveOutcome::Saved, 1));
                assert_eq!(fs::read_to_string(&path).unwrap(), ours);
                continue;
            }
            let SaveOutcome::Conflict { copy } = saved else { panic!("{saved:?}") };
            assert_eq!(fs::read_to_string(copy).unwrap(), ours);
            assert_eq!((fs::read_to_string(&path).unwrap(), doc.text), (theirs.clone(), theirs));
        }
    }

    /// 書き終えたファイルと、名前も様子も同じファイルが別のフォルダにあっても、取り違えない。
    /// Windows の様子にはファイルの番号がなく、同じころに書いた同じ大きさのファイルは区別できない。
    #[test]
    fn a_finished_file_is_told_apart_by_its_folder() {
        let (_dir, path) = file("a\n");
        let other = tempfile::tempdir().unwrap();
        let same = other.path().join(path.file_name().unwrap());
        fs::hard_link(&path, &same).unwrap();
        remember_finished(&path);
        assert!(is_finished(&link_target(&path)));
        assert!(!is_finished(&link_target(&same)));
    }

    /// 同期が書いたものは、書き終わっている。待たずに保存する。
    #[test]
    fn a_file_written_by_sync_is_not_waited_for() {
        let (dir, path) = file("a\nb\n");
        let doc = Document::open(&path).unwrap();
        {
            let _writing = writing();
            replace(&path, b"a\n").unwrap();
        }
        let mut doc = read_again(doc);
        doc.text = "a\n手元\n".into();
        assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Saved);
        // その後でほかのアプリが書いたら、また待つ
        fs::write(&path, "a\n").unwrap();
        let mut doc = read_again(doc);
        doc.text = "a\n手元\n".into();
        assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Deferred);
        assert_eq!(names(dir.path()), ["t.md"]);
    }

    /// ファイルを読めないか書けなくても、離れるときは手元の内容を控えに 1 つ残し、保存できるようになったら保存する。
    #[cfg(unix)]
    #[test]
    fn a_locked_file_is_copied_when_leaving() {
        let set_mode = |path: &Path, mode| {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        for mode in [0o000, 0o200, 0o444] {
            let (dir, path) = file("a\n");
            let mut doc = Document::open(&path).unwrap();
            doc.text = "a\nb\n".into();
            set_mode(&path, mode);
            if mode != 0o444 && fs::read(&path).is_ok() {
                return; // root
            }
            let options =
                MergeOptions { is_daily: false, may_wait: true, is_leaving: false, time: SystemTime::now() };
            assert!(
                doc.save_while(&writing(), now(), &options, &mut |_| {}).is_err(),
                "開いている間は残さない"
            );
            assert_eq!(names(dir.path()), ["t.md"]);
            let saved = save_with(&mut doc, false, false);
            let SaveOutcome::Kept { copy } = saved else { panic!("{mode:o} {saved:?}") };
            assert_eq!(fs::read_to_string(copy).unwrap(), "a\nb\n");
            for may_wait in [false, true] {
                assert_eq!(save_with(&mut doc, false, may_wait), SaveOutcome::Unchanged);
            }
            assert_eq!((names(dir.path()).len(), doc.is_dirty()), (2, false), "控えは 1 つ");
            set_mode(&path, 0o644);
            assert_eq!(fs::read(&path).unwrap(), b"a\n");
            assert_eq!(save_with(&mut doc, false, true), SaveOutcome::Saved);
            assert_eq!((fs::read(&path).unwrap(), doc.has_kept()), (b"a\nb\n".to_vec(), false));
        }
    }
}
