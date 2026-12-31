//! 1 回の同期。フォルダを調べ、受け取り、端末に書き、削除を送り、追加と変更を送る。
//! どこで止まっても、書いた文章が、フォルダか控えか `removed` かサーバーに残る順に行う。
mod doubts;
mod moves;
mod plan;
mod receive;
mod send;

use super::files::{clean_removed, flush, is_inside};
use super::remote::is_safe;
use super::scan::is_same_folder;
use super::{
    Bases, Chosen, CurlProblem, Entry, Failure, Kind, Local, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Moves, Record,
    Remote, Row, Scan, Transport, Usage, has_usable_name, key, scan,
};
use crate::store::writing_after_others;
use jiff::civil::{Date, DateTime};
use rune_sha::{hex_lower, sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

/// サーバーが先に変わっていたときに、調べるところからやり直す回数。
const ATTEMPTS: usize = 3;
/// 一度に送り受けする、中身の合計と数。終わるごとに記録を保存する。
const GROUP_BYTES: u64 = 32_000_000;
const GROUP_FILES: usize = 100;

pub struct Places {
    /// メモのフォルダ。
    pub folder: PathBuf,
    /// `sync.json`。
    pub record: PathBuf,
    /// 同期が端末から外したファイルを移す場所。メモのフォルダの外にする。
    pub removed: PathBuf,
    /// `renames.txt`。名前を変えたメモを、画面の側が書き足す。
    pub moves: PathBuf,
    /// `deletions.txt`。使う人がアプリの中で消したメモを、画面の側が書き足す。
    pub chosen: PathBuf,
    /// 書き換える前の中身を取っておくフォルダ。画面の側も書く。
    pub bases: PathBuf,
    /// Windows の名前の決まりを使うか。`cfg!(windows)` を渡す。
    pub windows: bool,
}

/// `ManyGone` で止まった後に、使う人が選んだこと。その 1 回だけに効く。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// 尋ねたときの `Report::gone`。ほかのものもなくなっていれば、もう一度尋ねる。
    DeleteEverywhere(BTreeSet<String>),
    RestoreFromServer,
}

/// そのファイルだけを同期しない理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    TooLarge,
    /// この OS か、サーバーでは使えない名前。
    BadName,
    /// 大文字と小文字か、濁点の書き方だけが違う名前のファイルが、ほかにある。
    SameName,
    /// サーバーに行だけがあり、中身がない。
    NoContent,
    /// 新しい Memoris が送った、この版が知らない種類のファイル。
    NewerKind,
}

#[derive(Debug, Default)]
pub struct Report {
    pub usage: Option<Usage>,
    /// 同期が端末から外したパス。画面は、これを作り直さない。
    pub removed: Vec<PathBuf>,
    pub conflicts: Vec<PathBuf>,
    /// ほかの端末の内容を書いたパス。
    pub written: Vec<PathBuf>,
    /// 同期していないファイルと、その理由。
    pub skipped: BTreeMap<String, Skip>,
    /// `ManyGone` で尋ねる、なくなったファイルの `key`。移したものは入れない。`Answer::DeleteEverywhere` に入れて返す。
    pub gone: BTreeSet<String>,
    /// 尋ねる前に止まったので、使わなかった答え。次の回に、もう一度渡す。
    pub answer: Option<Answer>,
    pub stopped: Option<Stopped>,
    /// 途中でやめたか、同期の間に変わったものがある。`stopped` が None でも、またすぐに同期する。
    pub work_left: bool,
}

/// サーバーがいっぱいで断られたファイル。アプリが動いている間だけ覚え、同じものを送り続けないために使う。
/// 使う人が「今すぐ同期」を押したら、新しいものに替える。
#[derive(Debug, Default)]
pub struct Refused {
    /// パスの `key` と、断られた中身の `hash`。
    files: BTreeMap<String, String>,
    /// 最後に聞いた使用量。
    usage: Option<Usage>,
}

impl Refused {
    /// 使用量が前より減っていれば、空きができたかもしれないので、すべて忘れて true。
    fn follow(&mut self, usage: Option<Usage>) -> bool {
        let Some(now) = usage else { return false };
        let before = self.usage.replace(now);
        let has_dropped = before.is_some_and(|old| now.notes < old.notes || now.images < old.images);
        if has_dropped {
            self.files.clear();
        }
        has_dropped
    }

    fn has(&self, file: &Outgoing) -> bool {
        self.files.get(&file.key) == Some(&file.local.hash)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stopped {
    Offline,
    /// この端末の curl では、つなげない。
    Curl(CurlProblem),
    Unauthorized,
    Misconfigured,
    /// サーバーが、この版の知らない約束で話す。Memoris を更新すれば、また同期できる。
    NewerServer,
    DailyLimit,
    Full,
    FolderMissing,
    FolderChanged,
    /// 設定フォルダが、メモのフォルダの中にある。同期の記録や、外したファイルまで同期してしまう。
    SettingsInside,
    /// たくさんのファイルが一度になくなった。その削除は、まだ送っていない。
    ManyGone(usize),
    /// 端末に書けなかった。書けたものは、そのまま進めてある。
    Disk(String),
    /// 約束にない答え。
    Server(u16),
}

/// 途中でやめる理由。None は、`stop` に従ったとき。
type Halted = Option<Stopped>;

/// 同期の途中で、画面の側とやり取りすること。どれも、同期のスレッドで呼ぶ。
/// `removing` と `renamed` は書くための鍵（`store::writing`）を持ったまま呼ぶので、その中でファイルを保存してはいけない。
pub struct Hooks<'a> {
    /// true を返したら、きりのよいところでやめる。
    pub stop: &'a dyn Fn() -> bool,
    /// このファイルを、これから `removed` に移す。先に伝えないと、開いているメモが消えた理由が、画面に分からない。
    pub removing: &'a dyn Fn(&Path),
    /// 名前を変えた。または、ほかの端末で名前が変わったので、これから前のファイルを外す。
    /// 前のパスと、これから見るべき今のパス。今のパスには、この後に新しい内容が届くことがある。
    pub renamed: &'a dyn Fn(&Path, &Path),
    /// 手元の内容の控えを作った。この後、元のファイルを置き換える。置き換えられなければ、控えはなくなることがある。
    pub copied: &'a dyn Fn(&Path),
    /// ほかの端末の内容を書いた。まとまりごとに呼ぶ。この後に送るものが多いと、終わるまで長くかかる。
    pub written: &'a dyn Fn(&[PathBuf]),
    /// 画面が最後に保存したメモの、そのときの中身か。同じなら、変わったばかりでも、書き終わっている。
    /// メモのフォルダから見たパスと、今の中身を渡す。
    pub is_saved: &'a dyn Fn(&str, &[u8]) -> bool,
}

/// 1 回の同期を行う。画面とは別のスレッドで呼ぶ。`refused` は、次の回にも渡す。
#[expect(clippy::too_many_arguments, reason = "1 回ごとに決まるものは、まとめても意味が増えない")]
pub fn sync<T: Transport>(
    places: &Places,
    remote: &Remote<T>,
    refused: &mut Refused,
    conflict_label: &str,
    daily: &str,
    answer: Option<Answer>,
    now: DateTime,
    hooks: &Hooks,
) -> Report {
    if [&places.record, &places.removed].into_iter().any(|at| is_inside(at, &places.folder)) {
        return Report { stopped: Some(Stopped::SettingsInside), ..Report::default() };
    }
    // 調べ始めるより前。この後に取っておいた中身は、片付けない
    let started = SystemTime::now();
    let known = Record::load(&places.record);
    if known.as_ref().is_some_and(|record| record.folder != places.folder) {
        return Report { stopped: Some(Stopped::FolderChanged), ..Report::default() };
    }
    let Ok(root) = fs::metadata(&places.folder) else {
        return Report { stopped: Some(Stopped::FolderMissing), ..Report::default() };
    };
    let record = known.unwrap_or_else(|| Record::new(String::new(), &places.folder));
    let mut round = Round::new(places, remote, refused, conflict_label, daily, now, hooks, root, record);
    let finished = round.run(answer);
    let saved = round.save();
    if finished.is_ok() && saved.is_ok() {
        // 終えていない回では、行がまだ要るかが分からない。消せなくても、次の回にまた試す
        let _ = Moves::prune(&places.moves, &round.record);
        round.prune_chosen();
    }
    if saved.is_ok() {
        // 途中で止まった回でも、何が要るかは記録で分かる
        round.bases.prune(&round.needed_bases(), started);
    }
    if finished.is_ok() {
        clean_removed(&places.removed, now);
    }
    // 名前が使えずに待っている行も、毎回すべて知らせる
    let unusable = round.waiting.values().filter(|row| !row.deleted && !round.is_usable(&row.path));
    // 知らない種類の行も同じ。消した印でも、手元にあるファイルを同期していないなら知らせる
    let unknown = round.record.unknown.iter();
    let unknown = unknown.filter(|(key, row)| !row.deleted || round.scan.files.contains_key(*key));
    let skipped = unusable
        .map(|row| (row.path.clone(), Skip::BadName))
        .chain(unknown.map(|(_, row)| (row.path.clone(), Skip::NewerKind)))
        .chain(round.skipped.clone())
        .collect();
    let work_left = round.work_left || finished == Err(None);
    let stopped = finished.err().flatten().or(round.unfinished).or(saved.err().flatten());
    Report {
        usage: remote.usage(),
        skipped,
        work_left,
        stopped: stopped.map(|why| remote.explain(why)),
        ..round.report
    }
}

/// 受け取る 1 つのファイル。
struct Incoming {
    key: String,
    row: Row,
    /// 手元の内容も残す。`base` でまとめられなければ、控えにする。
    keeps_both: bool,
    /// まとめるための、元の中身。
    base: Option<Base>,
}

/// 2 台が書き換える前の中身。
enum Base {
    /// この `hash` の中身。取っておいたものがあれば使う。
    Known(String),
    /// 一度も同期していない、この日のデイリーノート。作ったときの中身とみなす。
    Daily(Date),
}

/// 送る 1 つのファイル。
struct Outgoing {
    key: String,
    local: Local,
    base: u64,
    /// ファイルの代わりに送る、移した印の文。
    text: Option<String>,
}

/// この回の後もフォルダに残る中身の `hash` ごとの、その `key`。
type Kept = BTreeMap<String, BTreeSet<String>>;

struct Round<'a, T: Transport> {
    places: &'a Places,
    remote: &'a Remote<T>,
    full: &'a mut Refused,
    /// 書き換える前の中身。
    bases: Bases,
    conflict_label: &'a str,
    /// デイリーノートのフォルダ。区切りは `/`。
    daily: String,
    now: DateTime,
    hooks: &'a Hooks<'a>,
    /// 調べたときのフォルダ。ディスクが外れて、同じ名前の別のフォルダになったら見分ける。
    root: fs::Metadata,
    record: Record,
    /// `record.waiting` の今の中身。鍵はパスの `key`。保存するときに写す。
    waiting: BTreeMap<String, Row>,
    /// 最後に変更を受け取り始めた時刻。
    received_at: SystemTime,
    /// 自分の要求でできた行の `seq` のうち、`since` より後のもの。
    sent: BTreeSet<u64>,
    /// サーバーが先に変わっていて断られた `key` ごとの、送った `hash` と、そのときのサーバーの行の `seq`。
    /// 次に変更を受け取ったとき、送ったものが 1 度も届いていないかを確かめる。
    stale: BTreeMap<String, (String, u64)>,
    /// 記録を、保存した後に変えた。
    is_dirty: bool,
    scan: Scan,
    /// 端末で名前を変えたメモ。`scan` より後に読む。
    moves: Moves,
    /// アプリの中で消したメモ。`scan` より後に読む。
    chosen: Chosen,
    /// `moves` の前の名前のうち、別のファイルがあったものと、そのファイルの `hash`。
    reused: BTreeMap<String, String>,
    /// 移した印だと分かった中身の `hash`。
    marked: BTreeSet<String>,
    /// 印を断られた `key`。
    unmarked: BTreeSet<String>,
    /// サーバーでのフォルダの名前から、ディスクの上のパスと、その名前。
    folders: BTreeMap<String, (PathBuf, String)>,
    /// 書く直前にディスクにあった、すべての名前の `key` と、フォルダか。
    there: BTreeMap<String, bool>,
    skipped: BTreeMap<String, Skip>,
    /// 一部だけできなかった理由。ほかのファイルは続ける。
    unfinished: Option<Stopped>,
    /// 同期の間に変わったので、次の回に回したものがある。
    work_left: bool,
    /// 名前の変更が、まだディスクに届いていないかもしれないフォルダ。
    unflushed: BTreeSet<PathBuf>,
    report: Report,
}

impl<'a, T: Transport> Round<'a, T> {
    #[expect(clippy::too_many_arguments, reason = "`sync` に渡されたものを、そのまま持つ")]
    fn new(
        places: &'a Places,
        remote: &'a Remote<T>,
        full: &'a mut Refused,
        conflict_label: &'a str,
        daily: &str,
        now: DateTime,
        hooks: &'a Hooks<'a>,
        root: fs::Metadata,
        record: Record,
    ) -> Self {
        Round {
            places,
            remote,
            full,
            bases: Bases::new(places.bases.clone()),
            conflict_label,
            daily: relative(daily),
            now,
            hooks,
            root,
            waiting: record.waiting.iter().map(|row| (key(&row.path), row.clone())).collect(),
            record,
            received_at: SystemTime::now(),
            sent: BTreeSet::new(),
            stale: BTreeMap::new(),
            is_dirty: false,
            scan: Scan::default(),
            moves: Moves::default(),
            chosen: Chosen::default(),
            reused: BTreeMap::new(),
            marked: BTreeSet::new(),
            unmarked: BTreeSet::new(),
            folders: BTreeMap::new(),
            there: BTreeMap::new(),
            skipped: BTreeMap::new(),
            unfinished: None,
            work_left: false,
            unflushed: BTreeSet::new(),
            report: Report::default(),
        }
    }
}

impl<T: Transport> Round<'_, T> {
    fn run(&mut self, answer: Option<Answer>) -> Result<(), Halted> {
        self.report.answer = answer.clone();
        for attempt in 0..ATTEMPTS {
            self.check_stop()?;
            if attempt > 0 {
                self.root = fs::metadata(&self.places.folder).map_err(|_| Some(Stopped::FolderMissing))?;
            }
            self.look()?;
            if attempt == 0 && answer == Some(Answer::RestoreFromServer) {
                self.forget_to_restore()?;
                self.report.answer = None;
            }
            let (mut missing, mut known) = (self.gone(), self.record.files.len());
            // 使う人が選んで消したものは、初めからなかったものとして数える
            let chosen: BTreeSet<_> = missing.iter().filter(|key| self.is_chosen(key)).cloned().collect();
            known -= chosen.len();
            missing.retain(|key| !chosen.contains(key));
            if attempt == 0 {
                self.meet_server()?;
            }
            self.receive()?;
            let mut plan = self.settle()?;
            // 何がなくなるかは、受け取った変更で変わる。ここで 1 度だけ決め、尋ねるときも答えを使うときも同じものを見る。
            // これより前には、サーバーもフォルダも変えない
            let kept = self.kept(&plan);
            let deletions: BTreeSet<_> = plan.deletions.iter().map(|(key, ..)| key.clone()).collect();
            // ほかの端末でも消えたか、変わったもの。削除は送らないが、フォルダごとなくなったかを見るときには数える
            missing.retain(|key| !deletions.contains(key));
            let lost = self.lost(deletions, &kept);
            self.report.answer = None;
            let unexplained = lost.difference(&chosen).cloned().collect();
            self.refuse_many_gone(known, missing.len(), &unexplained, &answer)?;
            plan.ended.iter().for_each(|key| self.forget(key));
            self.accept(std::mem::take(&mut plan.same))?;
            self.remove(&mut plan)?;
            let mut again = self.download(&mut plan)?;
            again |= self.send(plan.deletions, plan.outgoing, &lost, kept)?;
            if !self.sent.is_empty() {
                // ほかの端末の行が間にある。それを受け取れば、自分の行も過ぎる
                again |= self.receive()?;
            }
            if !again {
                return Ok(());
            }
        }
        self.work_left = true;
        Ok(())
    }

    /// 最後に同じにしたときの中身。
    fn known_hash(&self, key: &str) -> Option<&String> {
        self.record.files.get(key).map(|entry| &entry.hash)
    }

    /// 次の回にも要る、書き換える前の中身の `hash`。送り終えていないメモと、答えの届いていない要求のもの。
    fn needed_bases(&self) -> BTreeSet<String> {
        let is_edited = |(key, entry): &(&String, &Entry)| {
            // 調べられていないものは、変わっているかもしれない
            self.scan.files.get(*key).is_none_or(|local| local.hash != entry.hash)
        };
        let edited = self.record.files.iter().filter(is_edited).map(|(_, entry)| &entry.hash);
        let doubts = self.record.doubts.values();
        let doubts = doubts.flat_map(|doubt| {
            doubt.sent.keys().chain(doubt.merging.as_ref().map(|merging| &merging.row.hash))
        });
        edited.chain(doubts).cloned().collect()
    }

    fn check_stop(&self) -> Result<(), Halted> {
        if (self.hooks.stop)() { Err(None) } else { Ok(()) }
    }

    /// フォルダが、調べたときのものか。外れたディスクの跡の、空のフォルダには書かない。
    fn check_root(&self) -> Result<(), Halted> {
        let same = fs::metadata(&self.places.folder).is_ok_and(|now| is_same_folder(&self.root, &now));
        if same { Ok(()) } else { Err(Some(Stopped::FolderMissing)) }
    }

    /// 記録を保存する。ファイルの変更が先にディスクに届いていなければ、保存しない。
    /// 記録だけが残ると、停電やディスクの取り外しの後に、戻ったファイルを新しい変更とみなす。
    fn save(&mut self) -> Result<(), Halted> {
        // 記録より先。逆にすると、間で終わった後に、使い直した名前のメモが、初めのメモの行き先へ導かれる
        self.forget_reused();
        if !self.is_dirty {
            return Ok(());
        }
        let failed = |e: io::Error| Some(Stopped::Disk(e.to_string()));
        self.unflushed.iter().try_for_each(|folder| flush(folder)).map_err(failed)?;
        self.unflushed.clear();
        self.record.drop_old_marks();
        self.record.waiting = self.waiting.values().cloned().collect();
        self.record.save(&self.places.record).map_err(failed)?;
        // `doubts` は、要求を送る前に残っていなければならない
        self.places.record.parent().map_or(Ok(()), flush).map_err(failed)?;
        self.is_dirty = false;
        Ok(())
    }

    /// `file` を作ったか、置き換えたか、外した。上のフォルダも、できたばかりかもしれない。
    fn touch(&mut self, file: &Path) {
        let root = &self.places.folder;
        let above = file.ancestors().skip(1);
        self.unflushed.extend(above.take_while(|at| at.starts_with(root)).map(Path::to_owned));
        self.unflushed.extend(file.parent().map(Path::to_owned));
    }

    fn is_usable(&self, path: &str) -> bool {
        has_usable_name(path, self.places.windows)
    }

    /// 一部だけできなかった。いっぱいなことを先に知らせ、ほかの理由は、残りがあることだけを伝える。
    fn leave(&mut self, why: Stopped) {
        if self.unfinished.is_none() {
            self.unfinished = Some(why);
        } else if (self.unfinished == Some(Stopped::Full)) != (why == Stopped::Full) {
            self.unfinished = Some(Stopped::Full);
            self.work_left = true;
        }
    }

    /// フォルダを調べる。前の回の「できなかったもの」は、ここで数え直す。
    fn look(&mut self) -> Result<(), Halted> {
        for _ in 0..2 {
            self.scan = scan(&self.places.folder, &self.record).map_err(|_| Some(Stopped::FolderMissing))?;
            self.load_moves();
            if !self.has_missed_move() {
                break;
            }
        }
        if !self.scan.left_over.is_empty() {
            let _writing = writing_after_others();
            // 消せなくても、次の回にまた試す
            self.scan.left_over.iter().for_each(|file| drop(fs::remove_file(file)));
        }
        self.folders.clear();
        self.unfinished = None;
        self.work_left = false;
        let refused = |path: &&String| !is_safe(path) || path.contains(char::REPLACEMENT_CHARACTER);
        let unusable = self.scan.files.values().map(|local| &local.path).filter(|path| !self.is_usable(path));
        let bad_names = self.scan.unknown.iter().filter(refused).chain(unusable);
        let skipped = bad_names.map(|path| (path, Skip::BadName));
        let skipped = skipped.chain(self.scan.clashing.iter().map(|path| (path, Skip::SameName)));
        let skipped = skipped.chain(self.scan.too_large.iter().map(|path| (path, Skip::TooLarge)));
        self.skipped = skipped.map(|(path, why)| (path.clone(), why)).collect();
        Ok(())
    }

    /// 1 つのファイルを端末に書けなかった。行は待たせておき、ほかのファイルを続ける。
    fn failed(&mut self, path: &str, error: &io::Error) {
        match error.kind() {
            // この端末では、その名前のファイルを作れない
            ErrorKind::NotADirectory
            | ErrorKind::IsADirectory
            | ErrorKind::InvalidFilename
            | ErrorKind::InvalidInput => drop(self.skipped.insert(path.to_owned(), Skip::BadName)),
            // 書く間に、手元が変わった
            ErrorKind::NotFound | ErrorKind::AlreadyExists => self.work_left = true,
            _ => self.leave(Stopped::Disk(format!("{path}: {error}"))),
        }
    }
}

pub(crate) fn stopped(failure: Failure) -> Stopped {
    match failure {
        Failure::Offline => Stopped::Offline,
        Failure::Unauthorized => Stopped::Unauthorized,
        Failure::Misconfigured => Stopped::Misconfigured,
        Failure::NewerServer => Stopped::NewerServer,
        Failure::DailyLimit => Stopped::DailyLimit,
        Failure::Full => Stopped::Full,
        Failure::NotFound => Stopped::Server(404),
        Failure::Stale(_) | Failure::StaleUnknown | Failure::NameTaken => Stopped::Server(409),
        Failure::TooLarge => Stopped::Server(413),
        Failure::Unexpected(status) => Stopped::Server(status),
    }
}

/// 読んだ後、鍵を取る前。テストでは、ここで人がファイルを変える。
fn between() {
    #[cfg(test)]
    gap::pass();
}

#[cfg(test)]
mod gap {
    use std::cell::RefCell;

    type Act = Box<dyn FnMut()>;
    thread_local! {
        static ACT: RefCell<Option<Act>> = const { RefCell::new(None) };
    }

    /// このスレッドで `between` を通るたびに、`act` を呼ぶ。
    pub fn set(act: Option<Act>) {
        ACT.replace(act);
    }

    pub fn pass() {
        let Some(mut act) = ACT.take() else { return };
        act();
        ACT.replace(Some(act));
    }
}

/// テストで、まとめた中身を覚える。
#[cfg(test)]
mod merges {
    use std::cell::{Cell, RefCell};

    pub struct Merge {
        pub path: String,
        pub ours: String,
        pub theirs: String,
        pub text: String,
        /// 元の中身を推し量った。
        pub is_guessed: bool,
    }

    thread_local! {
        static DONE: RefCell<Vec<Merge>> = RefCell::default();
        static ENDS: Cell<bool> = const { Cell::new(false) };
    }

    /// 次にまとめて書いた直後、記録を保存する前に、アプリを終わらせる。
    pub fn end_after_next(ends: bool) {
        ENDS.set(ends);
    }

    pub fn add(path: &str, sides: [&[u8]; 2], text: &[u8], is_guessed: bool) {
        let string = |text: &[u8]| String::from_utf8_lossy(text).into_owned();
        let [ours, theirs] = sides.map(string);
        let (path, text) = (path.to_owned(), string(text));
        DONE.with_borrow_mut(|done| done.push(Merge { path, ours, theirs, text, is_guessed }));
        if ENDS.take() {
            std::panic::resume_unwind(Box::new("まとめて書いた直後に終わる"));
        }
    }

    pub fn take() -> Vec<Merge> {
        DONE.take()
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

/// `path` が、設定に `daily` と書いたフォルダのデイリーノートなら、その日付。`path` は、メモのフォルダから見たもの。
pub(crate) fn daily_date(path: &str, daily: &str) -> Option<Date> {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let date = name.strip_suffix(".md")?.parse::<Date>().ok()?;
    (name == format!("{date}.md") && key(folder) == key(&relative(daily))).then_some(date)
}

/// 設定に書いたフォルダを、`/` で区切った相対パスにする。
fn relative(folder: &str) -> String {
    let parts = Path::new(folder).components().filter_map(|part| match part {
        Component::Normal(part) => part.to_str(),
        _ => None,
    });
    rune_unicode::to_nfc(&parts.collect::<Vec<_>>().join("/")).into_owned()
}

#[cfg(test)]
mod tests;
