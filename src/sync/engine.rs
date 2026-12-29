//! 1 回の同期。フォルダを調べ、受け取り、端末に書き、削除を送り、追加と変更を送る。
//! どこで止まっても、書いた文章が、フォルダか控えか `removed` かサーバーに残る順に行う。
use super::files::{
    clean_removed, file_name, flush, is_inside, join, keys_in, name_on_disk, names_in, parent, removed_path,
    write_durably,
};
use super::remote::is_safe;
use super::scan::{is_gone, is_same_folder};
use super::{
    Action, Change, Changes, CurlProblem, Doubt, Entry, Failure, Kind, Local, MAX_IMAGE_BYTES,
    MAX_NOTE_BYTES, Record, Remote, Row, Scan, Sending, Transport, Unknown, Upload, Usage, decide,
    has_usable_name, key, scan, too_many,
};
use crate::store::{Replacement, Stamp, conflict_path, daily_start, wait_for_disk, writing_after_others};
use jiff::ToSpan as _;
use jiff::civil::{Date, DateTime};
use rune_sha::{hex_lower, sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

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
    /// 大文字と小文字だけが違う名前に変えた。前のパスと、今のパス。
    pub renamed: &'a dyn Fn(&Path, &Path),
    /// 手元の内容の控えを作った。この後、元のファイルを置き換える。置き換えられなければ、控えはなくなることがある。
    pub copied: &'a dyn Fn(&Path),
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

/// 1 つのファイルを書けなかった理由。
enum Failed {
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
struct Seen {
    /// リンクをたどった先。
    target: PathBuf,
    body: Vec<u8>,
    /// 同じなら中身も同じとみなせるときだけある。
    stamp: Option<Stamp>,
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

/// この回の後もフォルダに残る中身の `hash` ごとの、その `key`。
type Kept = BTreeMap<String, BTreeSet<String>>;

/// 調べた結果から決めた、ファイルかサーバーを変える仕事。始める前に、記録の `doubts` に入れて保存する。
#[derive(Default)]
struct Plan {
    /// 端末から外す `key` とファイル。
    removals: Vec<(String, Local)>,
    incoming: Vec<Incoming>,
    /// どちらにもなく、記録から消す `key`。
    ended: Vec<String>,
    /// 中身がもう同じで、記録と名前の書き方だけを合わせる `key` とファイル。
    same: Vec<(String, Local, Row)>,
    /// 削除を送る `key`、パス、`base`。
    deletions: Vec<(String, String, u64)>,
    outgoing: Vec<Outgoing>,
}

struct Round<'a, T: Transport> {
    places: &'a Places,
    remote: &'a Remote<T>,
    full: &'a mut Refused,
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
    /// 記録を、保存した後に変えた。
    is_dirty: bool,
    scan: Scan,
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
            conflict_label,
            daily: relative(daily),
            now,
            hooks,
            root,
            waiting: record.waiting.iter().map(|row| (key(&row.path), row.clone())).collect(),
            record,
            received_at: SystemTime::now(),
            sent: BTreeSet::new(),
            is_dirty: false,
            scan: Scan::default(),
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
            let (mut missing, known) = (self.gone(), self.record.files.len());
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
            self.refuse_many_gone(known, missing.len(), &lost, &answer)?;
            plan.ended.iter().for_each(|key| self.forget(key));
            self.accept(std::mem::take(&mut plan.same))?;
            self.remove(std::mem::take(&mut plan.removals))?;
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

    /// 削除と、追加や変更を送る。
    /// サーバーにある中身が、フォルダに別の名前で残っているなら、移したもの。それがサーバーに届くまで、
    /// 前の名前を消さず、上書きもしない。容量がいっぱいで送れないときも、ほかの端末には前の名前のまま残る。
    /// `lost` の削除は、待たずに送る。
    fn send(
        &mut self,
        deletions: Vec<(String, String, u64)>,
        outgoing: Vec<Outgoing>,
        lost: &BTreeSet<String>,
        mut kept: Kept,
    ) -> Result<bool, Halted> {
        // 受け取るときに作った控え
        for file in &outgoing {
            kept.entry(file.local.hash.clone()).or_default().insert(file.key.clone());
        }
        let (gone, mut moved): (Vec<_>, Vec<_>) =
            deletions.into_iter().partition(|(key, ..)| lost.contains(key));
        let mut again = self.delete(gone)?;
        // 前に断られたものは、今断られたのと同じ。それを待つものも、待ったままになる
        let (refused, mut waiting): (Vec<_>, Vec<_>) =
            outgoing.into_iter().partition(|file| self.full.has(file));
        if !refused.is_empty() {
            self.leave(Stopped::Full);
        }
        while !waiting.is_empty() {
            let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|file| {
                self.live_hash(&file.key) == Some(&file.local.hash) || self.may_replace(&file.key, &kept)
            });
            waiting = rest;
            if !ready.is_empty() {
                again |= self.upload(ready)?;
                continue;
            }
            let circle = self.circle(&waiting);
            if circle.is_empty() {
                // 送れなかったものを待っている
                break;
            }
            // ほかのファイルに空きを使われないように、1 つの輪だけを、終わりまで順に送る
            let mut files: Vec<_> = waiting.into_iter().map(Some).collect();
            for (step, at) in circle.into_iter().enumerate() {
                if step == 0 || files[at].as_ref().is_some_and(|file| self.may_replace(&file.key, &kept)) {
                    again |= self.upload(files[at].take().into_iter().collect())?;
                }
            }
            waiting = files.into_iter().flatten().collect();
        }
        moved.retain(|(key, ..)| self.may_replace(key, &kept));
        again |= self.delete(moved)?;
        Ok(again)
    }

    /// `key` のサーバーの中身を、なくしてよいか。フォルダに別の名前で残っているなら、それが届いた後だけ。
    fn may_replace(&self, key: &str, kept: &Kept) -> bool {
        let Some(hash) = self.live_hash(key) else { return true };
        kept.get(hash).is_none_or(|names| names.iter().any(|name| self.live_hash(name) == Some(hash)))
    }

    /// 名前の入れ替えのように、互いに待ち合うものの輪を 1 つ、送る順の番号で返す。なければ空。
    /// 続けて送ったときに、合計がいちばん大きくなるところから始める。それが入れば残りも入り、
    /// 入らなければ、どれも変えずに済む。輪がいくつもあれば、その大きさがいちばん小さいもの。
    fn circle(&self, waiting: &[Outgoing]) -> Vec<usize> {
        let by_hash: BTreeMap<_, _> =
            waiting.iter().enumerate().map(|(at, file)| (&file.local.hash, at)).collect();
        // 上書きする前の中身を、新しい名前で送るもの。もう送ってみたものは、入っていない
        let next = |at: usize| by_hash.get(self.live_hash(&waiting[at].key)?).copied();
        let growth = |at: usize| {
            let before = next(at).map_or(0, |next| waiting[next].local.size);
            waiting[at].local.size as i64 - before as i64
        };
        let (mut seen, mut circles) = (BTreeSet::new(), Vec::new());
        for first in 0..waiting.len() {
            let (mut path, mut at) = (Vec::new(), Some(first));
            while let Some(now) = at.filter(|now| seen.insert(*now)) {
                path.push(now);
                at = next(now);
            }
            // この道の途中に戻ったなら、そこからが輪
            let Some(start) = path.iter().position(|now| Some(*now) == at) else { continue };
            // 1 つ届くと、その中身を上書きするものを送れるので、たどったのとは逆の順になる
            let mut circle = path.split_off(start);
            circle.reverse();
            let totals = circle.iter().scan(0, |total, &at| {
                *total += growth(at);
                Some(*total)
            });
            let highest = totals.enumerate().max_by_key(|(_, total)| *total).map_or(0, |(at, _)| at);
            circle.rotate_left(highest);
            circles.push((growth(circle[0]), circle));
        }
        circles.into_iter().min().map(|(_, circle)| circle).unwrap_or_default()
    }

    /// 今サーバーにあるはずの中身。受け取って、まだ当てていない変更も含む。知らない種類の行は、変えないので数えない。
    fn live_hash(&self, key: &str) -> Option<&String> {
        if self.record.unknown.contains_key(key) {
            return None;
        }
        match self.waiting.get(key) {
            Some(row) => (!row.deleted).then_some(&row.hash),
            None => self.known_hash(key),
        }
    }

    /// 最後に同じにしたときの中身。
    fn known_hash(&self, key: &str) -> Option<&String> {
        self.record.files.get(key).map(|entry| &entry.hash)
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
        if !self.is_dirty {
            return Ok(());
        }
        let failed = |e: io::Error| Some(Stopped::Disk(e.to_string()));
        self.unflushed.iter().try_for_each(|folder| flush(folder)).map_err(failed)?;
        self.unflushed.clear();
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
        self.scan = scan(&self.places.folder, &self.record).map_err(|_| Some(Stopped::FolderMissing))?;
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

    /// ディスクにあるかもしれないが、中を知らない。消えたことにも、書き込むこともしない。
    fn is_hidden(&self, hidden: &BTreeSet<String>, key: &str) -> bool {
        !self.scan.files.contains_key(key)
            && (hidden.contains(key) || key.match_indices('/').any(|(at, _)| hidden.contains(&key[..at])))
    }

    fn hidden(&self) -> BTreeSet<String> {
        let lists = [&self.scan.unknown, &self.scan.too_large, &self.scan.clashing];
        lists.into_iter().flatten().map(|path| key(path)).collect()
    }

    /// 覚えているのに、端末にないもの。
    fn gone(&self) -> BTreeSet<String> {
        let hidden = self.hidden();
        let is_gone = |key: &&String| !self.scan.files.contains_key(*key) && !self.is_hidden(&hidden, key);
        self.record.files.keys().filter(is_gone).cloned().collect()
    }

    /// 端末に残る中身。`plan` で外すものと、サーバーの中身に置き換わるものは入れない。
    /// 控えを残して置き換わるものは入れる。
    fn kept(&self, plan: &Plan) -> Kept {
        let replaced = plan.incoming.iter().filter(|file| !file.keeps_both).map(|file| &file.key);
        let ends: BTreeSet<_> = plan.removals.iter().map(|(key, _)| key).chain(replaced).collect();
        let mut kept = Kept::new();
        for (key, local) in &self.scan.files {
            let is_synced = self.is_usable(&local.path) && !self.record.unknown.contains_key(key);
            if is_synced && !ends.contains(key) {
                kept.entry(local.hash.clone()).or_default().insert(key.clone());
            }
        }
        kept
    }

    /// 削除を送る `gone` から、中身が別の名前で残っているものを除く。残っている 1 件で除くのは、同じ中身の 1 件だけ。
    fn lost(&self, mut gone: BTreeSet<String>, kept: &Kept) -> BTreeSet<String> {
        let mut left: BTreeMap<_, _> = kept.iter().map(|(hash, names)| (hash, names.len())).collect();
        gone.retain(|key| match self.known_hash(key).and_then(|hash| left.get_mut(hash)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        });
        gone
    }

    /// `lost` を消してよいか尋ねる。尋ねたときより多くなくなっていたら、答えは使わない。
    /// `known` は受け取る前に覚えていた件数、`others` は `lost` のほかに、この端末からなくなった件数。
    fn refuse_many_gone(
        &mut self,
        known: usize,
        others: usize,
        lost: &BTreeSet<String>,
        answer: &Option<Answer>,
    ) -> Result<(), Halted> {
        let is_agreed = matches!(answer, Some(Answer::DeleteEverywhere(asked)) if lost.is_subset(asked));
        if lost.is_empty() || is_agreed || too_many(known, lost.len() + others).is_none() {
            return Ok(());
        }
        let count = lost.len();
        self.report.gone = lost.clone();
        Err(Some(Stopped::ManyGone(count)))
    }

    /// なくなったものを忘れて、サーバーの行を最初から受け取り直す。
    fn forget_to_restore(&mut self) -> Result<(), Halted> {
        for key in self.gone() {
            self.record.files.remove(&key);
            // 削除は届いていて、その行がまた来るのかもしれない。それまでに戻したファイルを外さない
            self.doubt(&key).is_edited = true;
        }
        self.record.since = 0;
        self.is_dirty = true;
        self.save()
    }

    /// 別のサーバーなら、覚えたことを捨てて、初めての同期にする。
    fn meet_server(&mut self) -> Result<(), Halted> {
        let server = self.remote.status().map_err(|e| Some(stopped(e)))?;
        if self.record.server != server {
            self.record = Record::new(server, &self.places.folder);
            self.waiting.clear();
            self.is_dirty = true;
            *self.full = Refused::default();
        }
        self.full.follow(self.remote.usage());
        // 覚えられないなら、何かを動かす前にやめる
        self.save()
    }

    /// サーバーの変更を `waiting` に入れる。前から待っているものより新しい行が来たら true。
    fn receive(&mut self) -> Result<bool, Halted> {
        self.received_at = SystemTime::now();
        let Changes { rows, unknown, next: since } =
            self.remote.changes(self.record.since).map_err(|e| Some(stopped(e)))?;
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
    fn remember(&mut self, key: &str, path: String, row: &Row, stamp: Option<Stamp>) {
        let entry = Entry { path, seq: row.seq, hash: row.hash.clone(), stamp };
        self.record.files.insert(key.to_owned(), entry);
        if self.waiting.get(key).is_some_and(|waiting| waiting.seq <= row.seq) {
            self.waiting.remove(key);
        }
        let now = self.received_at;
        self.undoubt(key, |doubt| doubt.answer(row.seq, now));
        self.is_dirty = true;
    }

    fn forget(&mut self, key: &str) {
        self.is_dirty |= self.record.files.remove(key).is_some()
            | self.waiting.remove(key).is_some()
            | self.record.doubts.remove(key).is_some();
    }

    /// これからすることを `doubts` に入れる。始める前に `save` する。
    fn doubt(&mut self, key: &str) -> &mut Doubt {
        self.is_dirty = true;
        self.record.doubts.entry(key.to_owned()).or_default()
    }

    /// していないと分かったことを、`doubts` から除く。
    fn undoubt(&mut self, key: &str, undo: impl FnOnce(&mut Doubt)) {
        let Some(doubt) = self.record.doubts.get_mut(key) else { return };
        undo(doubt);
        if *doubt == Doubt::default() {
            self.record.doubts.remove(key);
        }
        self.is_dirty = true;
    }

    /// 同期がファイルを変える前に覚えておく。
    fn doubt_change(&mut self, key: &str, hash: Option<String>) {
        let before = self.scan.files.get(key).and_then(stamp_now);
        self.doubt(key).change = Some(Change { hash, before });
    }

    /// 前に済んだか分からなかったことを、今のファイルと行から決め、記録を合わせる。
    /// 手元の中身を、記録と同じでも、人が変えたものとして扱うなら true。
    fn resolve(&mut self, key: &str, local: Option<&Local>) -> bool {
        let Some(old) = self.record.doubts.get(key) else { return false };
        let (old, mut doubt) = (old.clone(), old.clone());
        if let Some(change) = doubt.change.take() {
            match local.filter(|local| change.hash.as_ref() == Some(&local.hash)) {
                // 書き終えていた。手元は、その行のまま
                Some(local) => {
                    let known = self.record.files.get(key);
                    let entry = Entry {
                        path: known.map_or(&local.path, |entry| &entry.path).clone(),
                        seq: known.map_or(0, |entry| entry.seq),
                        hash: local.hash.clone(),
                        stamp: None,
                    };
                    self.record.files.insert(key.to_owned(), entry);
                    doubt.is_edited = false;
                }
                // 変えた後に人が戻したのかもしれない
                None => doubt.is_edited |= local.and_then(stamp_now) != change.before,
            }
        }
        doubt.follow_clock(self.received_at);
        let entry = self.record.files.get(key);
        let row = self.waiting.get(key).cloned();
        // この行の上にも、まだ届くことがある要求。サーバーから戻すと、前と同じ行をもう一度受け取る
        let mut late = doubt.split_late(row.as_ref().map_or(0, |row| row.seq));
        late.expire(self.received_at);
        match row {
            Some(row) if doubt.has_requests() => {
                let is_ours = doubt.sent.get(&row.hash).is_some_and(|sending| !sending.is_answered);
                let is_known = entry.is_some_and(|entry| entry.hash == row.hash);
                if is_ours && !row.deleted {
                    // 自分が送ったもの。手元の中身は、その後のもの
                    if local.is_some() || entry.is_some() {
                        let entry = Entry { path: row.path, seq: row.seq, hash: row.hash, stamp: None };
                        self.record.files.insert(key.to_owned(), entry);
                        self.waiting.remove(key);
                        doubt = Doubt::default();
                    }
                } else {
                    if is_ours && !(is_known && doubt.sent.len() > 1) {
                        // 送ったものは届き、その後に、ほかの端末が消した
                        if let Some(entry) = self.record.files.get_mut(key) {
                            (entry.hash, entry.stamp) = (row.hash, None);
                        }
                    } else {
                        // ほかの端末の行か、遅れて届いた、自分の要求の行か、その続き。どれかは分からないので、
                        // 手元の文章を残す。記録と同じ中身を、後からほかの端末が消したのなら、本当の削除
                        doubt.is_edited |= !(row.deleted && is_known) || doubt.is_unanswered();
                    }
                    // 新しい行があるので、前の要求がこの後に届くことはない
                    doubt.is_edited |= doubt.deletion.take().is_some();
                    doubt.sent.clear();
                }
            }
            _ => {}
        }
        doubt.sent.append(&mut late.sent);
        doubt.deletion = doubt.deletion.or(late.deletion);
        // 送ったままなら、もう一度送って、サーバーの答えを確かめる
        let is_edited = doubt.is_edited || doubt.is_unanswered();
        if doubt != old {
            self.is_dirty = true;
            if doubt == Doubt::default() {
                self.record.doubts.remove(key);
            } else {
                self.record.doubts.insert(key.to_owned(), doubt);
            }
        }
        is_edited
    }

    /// 1 件ずつ決める。記録だけを直すものは、ここで済ませる。ファイルは、まだ何も変えない。
    fn settle(&mut self) -> Result<Plan, Halted> {
        let mut plan = Plan::default();
        let hidden = self.hidden();
        let keys: BTreeSet<String> = self
            .scan
            .files
            .keys()
            .chain(self.record.files.keys())
            .chain(self.waiting.keys())
            .chain(self.record.doubts.keys())
            .cloned()
            .collect();
        for key in keys {
            self.check_stop()?;
            if self.is_hidden(&hidden, &key) || self.record.unknown.contains_key(&key) {
                continue;
            }
            let local = self.scan.files.get(&key).cloned();
            let paths = [
                local.as_ref().map(|local| &local.path),
                self.record.files.get(&key).map(|entry| &entry.path),
            ];
            let written = self.waiting.get(&key).filter(|row| !row.deleted).map(|row| &row.path);
            if !paths.into_iter().chain([written]).flatten().all(|path| self.is_usable(path)) {
                continue;
            }
            let is_edited = self.resolve(&key, local.as_ref()) && local.is_some();
            let entry = self.record.files.get(&key).cloned();
            let row = self.waiting.get(&key).cloned();
            let template = local.as_ref().is_some_and(|local| self.is_template(&local.path, &local.hash));
            // どの中身とも違う記録にして、変えたものとして決める
            let seq = entry.as_ref().map_or(0, |entry| entry.seq);
            let edited =
                is_edited.then(|| Entry { path: key.clone(), seq, hash: String::new(), stamp: None });
            let known = edited.as_ref().or(entry.as_ref());
            let action = match (&local, &row) {
                (Some(local), Some(row)) if self.is_only_opened(local, known, row) => {
                    Action::Upload { base: row.seq }
                }
                _ => decide(local.as_ref(), known, row.as_ref(), template),
            };
            match (action, local, entry, row) {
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
                (Action::Nothing | Action::Forget, ..) => plan.ended.push(key),
                (Action::Remember, Some(local), _, Some(row)) => plan.same.push((key, local, row)),
                (Action::RemoveLocal, Some(local), ..) => plan.removals.push((key, local)),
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
        Ok(plan)
    }

    /// 中身がサーバーと同じになっているものの、記録と、名前の書き方を合わせる。
    fn accept(&mut self, same: Vec<(String, Local, Row)>) -> Result<(), Halted> {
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

    /// 手元には書いた文章があり、サーバーにあるのは、ほかの端末で開いただけのデイリーノートか。
    /// 手元が記録のままなら、ほかの端末で、わざと消したもの。
    fn is_only_opened(&self, local: &Local, known: Option<&Entry>, row: &Row) -> bool {
        !row.deleted
            && self.is_template(&row.path, &row.hash)
            && local.size > 0
            && local.hash != row.hash
            && known.is_none_or(|entry| entry.hash != local.hash)
    }

    /// 開いただけのデイリーノートか。
    fn is_template(&self, path: &str, hash_now: &str) -> bool {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let date = name.strip_suffix(".md").and_then(|stem| stem.parse::<Date>().ok());
        date.is_some_and(|date| {
            name == format!("{date}.md")
                && key(folder) == key(&self.daily)
                && hash_now == hash(daily_start(date).as_bytes())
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
            self.check_root()?;
            for (file, _) in group.iter().zip(&bodies).filter(|(_, body)| body.is_ok()) {
                self.doubt_change(&file.key, Some(file.row.hash.clone()));
            }
            self.save()?;
            for (file, body) in group.iter().zip(bodies) {
                match body {
                    Ok(body) => {
                        self.check_stop()?;
                        plan.outgoing.extend(self.take(file, &body)?);
                    }
                    // 行を読んだ後に消えたか、中身だけがなくなった。行は待たせておく
                    Err(Failure::NotFound) => {
                        self.skipped.insert(file.row.path.clone(), Skip::NoContent);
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
        self.check_root()?;
        let mut copy = None;
        let written = match &local {
            Some(local) => self.write_over(local, file, body, &mut copy),
            None => self.write_new_file(&file.row, body),
        };
        match written {
            Ok(Some(path)) => {
                self.report.written.push(self.places.folder.join(&path));
                self.remember(&file.key, path, &file.row, None);
            }
            Ok(None) => self.undoubt(&file.key, |doubt| doubt.change = None),
            Err(Failed::One(e)) => self.failed(&file.row.path, &e),
            Err(Failed::All(why)) => return Err(why),
        }
        Ok(copy)
    }

    /// 書いた後の、ディスクの上の名前を返す。書かなかったら None。
    /// 時間のかかることは鍵を取る前に済ませ、鍵を持つ間は、中身がそのままかを確かめて名前を変えるだけにする。
    fn write_over(
        &mut self,
        local: &Local,
        file: &Incoming,
        body: &[u8],
        copy: &mut Option<Outgoing>,
    ) -> Result<Option<String>, Failed> {
        let Some(seen) = self.read_unchanged(local)? else {
            self.work_left = true;
            return Ok(None);
        };
        let new = Replacement::prepare(&seen.target, body)?.dated(modified(&file.row));
        if file.keeps_both {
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
            });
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
                    self.take_back(copy, &seen.body);
                }
                Err(e)
            }
        }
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

    /// 要らなくなった控えを消す。消せないか、もう書き足されていれば、ほかの控えと同じように知らせて、送る。
    fn take_back(&mut self, copy: &mut Option<Outgoing>, ours: &[u8]) {
        let _writing = writing_after_others();
        let is_removed =
            |file: &Path| fs::read(file).is_ok_and(|now| now == ours) && fs::remove_file(file).is_ok();
        if copy.as_ref().is_some_and(|copy| is_removed(&copy.local.file)) {
            self.report.conflicts.pop();
            *copy = None;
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
    fn is_free(&mut self, folder: &Path, name: &str) -> io::Result<bool> {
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
    fn read_unchanged(&self, local: &Local) -> io::Result<Option<Seen>> {
        // 読んでいる間に変わっても分かるよう、先に見ておく
        let now = SystemTime::now();
        let stamp = fs::metadata(&local.file).ok().and_then(|meta| Stamp::settled(&meta, now));
        let Some((target, body)) = self.read(local)? else { return Ok(None) };
        Ok((hash(&body) == local.hash).then_some(Seen { target, body, stamp }))
    }

    /// ファイルが、`seen` を読んだときのままか。鍵を持って呼ぶ。
    /// 画像は 25 MB にもなるので、様子が同じなら読まない。変わったばかりの画像では様子に頼れないので、
    /// そのときだけ読むが、直前にも読んでいるので、ディスクは待たない。
    fn is_still(&self, local: &Local, seen: &Seen) -> io::Result<bool> {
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

    /// ほかの端末で消したファイルを、端末から外す。
    fn remove(&mut self, removals: Vec<(String, Local)>) -> Result<(), Halted> {
        if removals.is_empty() {
            return Ok(());
        }
        self.check_root()?;
        for (key, _) in &removals {
            self.doubt_change(key, None);
        }
        self.save()?;
        for (key, local) in removals {
            self.check_stop()?;
            self.remove_local(&key, &local)?;
        }
        Ok(())
    }

    /// `removed` に移す。
    fn remove_local(&mut self, key: &str, local: &Local) -> Result<(), Halted> {
        self.check_root()?;
        match self.put_away(local) {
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
    fn put_away(&mut self, local: &Local) -> Result<bool, Failed> {
        let Some(seen) = self.read_unchanged(local)? else { return Ok(false) };
        let to = removed_path(&self.places.removed, &local.path, self.now)?;
        if !fs::symlink_metadata(&local.file)?.is_symlink() {
            between();
            let _writing = writing_after_others();
            self.check_root().map_err(Failed::All)?;
            if !self.is_still(local, &seen)? {
                return Ok(false);
            }
            (self.hooks.removing)(&local.file);
            if fs::rename(&local.file, &to).is_ok() {
                self.touch(&local.file);
                self.touch(&to);
                return Ok(true);
            }
        }
        write_durably(&to, &seen.body)?;
        let removed = self.remove_copied(local, &seen);
        if !matches!(removed, Ok(true)) {
            // 元のファイルが残っているので、写しは要らない
            let _ = fs::remove_file(&to);
        }
        removed
    }

    /// `removed` に写した後の、元のファイルを消す。写した後に変わっていれば false。
    fn remove_copied(&mut self, local: &Local, seen: &Seen) -> Result<bool, Failed> {
        between();
        let _writing = writing_after_others();
        self.check_root().map_err(Failed::All)?;
        if !self.is_still(local, seen)? {
            return Ok(false);
        }
        (self.hooks.removing)(&local.file);
        fs::remove_file(&local.file)?;
        self.touch(&local.file);
        Ok(true)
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

    fn delete(&mut self, deletions: Vec<(String, String, u64)>) -> Result<bool, Halted> {
        let mut again = false;
        for group in deletions.chunks(GROUP_FILES) {
            self.check_stop()?;
            // 調べた後に戻したファイルの削除を送らない
            let is_gone = |path: &str| is_gone(&self.places.folder.join(path));
            let count = group.len();
            let group: Vec<_> = group.iter().filter(|(_, path, _)| is_gone(path)).collect();
            self.work_left |= group.len() < count;
            self.check_root()?;
            let files: Vec<_> = group.iter().map(|(_, path, base)| (path.clone(), *base)).collect();
            let mut answers = Answers::default();
            let mark =
                |(key, _, base): &&(String, _, _)| self.doubt(key).deletion.replace(Sending::now(*base));
            let before: Vec<_> = group.iter().map(mark).collect();
            self.save()?;
            let answers_now = self.remote.delete(&files);
            for (((key, path, _), before), answer) in group.into_iter().zip(before).zip(answers_now) {
                match answer {
                    Ok(row) if row.deleted && super::key(&row.path) == *key => {
                        self.record.files.remove(key);
                        self.is_dirty = true;
                        self.pass(row.seq);
                        // この行がまた届くなら、それまでに戻したファイルを外さないよう、印を残す
                        if row.seq <= self.record.since {
                            self.record.doubts.remove(key);
                        }
                    }
                    Ok(_) => answers.stop(Stopped::Server(200)),
                    Err(failure) => {
                        if failure.is_refusal() {
                            self.undoubt(key, |doubt| doubt.deletion = before);
                        }
                        self.refused(key, path, failure, &mut answers);
                    }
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
                    Ok(Some((target, body))) => {
                        self.touch(&target);
                        self.touch(&file.local.file);
                        body
                    }
                    Ok(None) => {
                        self.work_left = true;
                        continue;
                    }
                    Err(e) => {
                        self.failed(path, &e);
                        continue;
                    }
                };
                if body.len() as u64 > max_bytes(file.local.kind) {
                    self.skipped.insert(path.clone(), Skip::TooLarge);
                    continue;
                }
                let hash = hash(&body);
                let before = self.doubt(&file.key).sent.insert(hash.clone(), Sending::now(file.base));
                sent.push((file, hash.clone(), before));
                uploads.push(Upload {
                    path: path.clone(),
                    base: file.base,
                    hash,
                    modified: modified_now(&file.local),
                    body,
                });
            }
            self.save()?;
            let mut answers = Answers::default();
            let answers_now = self.remote.put(uploads);
            let has_room = self.full.follow(self.remote.usage());
            for ((file, hash, before), answer) in sent.into_iter().zip(answers_now) {
                let Outgoing { key, local, .. } = file;
                match answer {
                    Ok(row) if !row.deleted && row.hash == hash && super::key(&row.path) == *key => {
                        // 調べた後に変わった中身を送ったなら、次も必ず読む
                        let stamp = local.stamp.clone().filter(|_| hash == local.hash);
                        self.undoubt(key, |doubt| doubt.sent.retain(|sent, _| *sent != hash));
                        self.remember(key, local.path.clone(), &row, stamp);
                        self.pass(row.seq);
                    }
                    Ok(_) => answers.stop(Stopped::Server(200)),
                    Err(failure) => {
                        if failure.is_refusal() {
                            self.undoubt(key, |doubt| {
                                doubt.sent.remove(&hash);
                                doubt.sent.extend(before.map(|before| (hash.clone(), before)));
                            });
                        }
                        if failure == Failure::Full {
                            self.leave(Stopped::Full);
                            // 同じまとまりの、ほかのファイルが空きを作ったのなら、次の回に送ってみる
                            if !has_room {
                                self.full.files.insert(key.clone(), hash);
                            }
                        } else {
                            self.refused(key, &local.path, failure, &mut answers);
                        }
                    }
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
                self.leave(Stopped::Offline);
            }
            Failure::Stale(row) if super::key(&row.path) == key => {
                self.wait_for(row);
                answers.again = true;
            }
            // もう一度受け取れば、知らない種類と分かる
            Failure::StaleUnknown => answers.again = true,
            // サーバーにその行がない。新しいファイルとして送り直す
            Failure::NotFound => {
                self.is_dirty |= self.record.files.remove(key).is_some();
                answers.again = true;
            }
            // やり直しても残るなら、サーバーがほかのファイルと同じ名前とみなしている
            Failure::NameTaken | Failure::Stale(_) => {
                self.skipped.insert(path.to_owned(), Skip::SameName);
                answers.again = true;
            }
            Failure::TooLarge | Failure::Unexpected(413) => {
                self.skipped.insert(path.to_owned(), Skip::TooLarge);
            }
            Failure::Unexpected(400) => drop(self.skipped.insert(path.to_owned(), Skip::BadName)),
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

/// 今作った控えが、まだあるか。画像は大きいので、大きさだけを見る。
fn has_same(kept: &Path, body: &[u8], kind: Kind) -> bool {
    fs::metadata(kept).is_ok_and(|meta| meta.len() == body.len() as u64)
        && (kind == Kind::Image || fs::read(kept).is_ok_and(|now| now == body))
}

/// 今のファイルの様子。リンクなら、その先のもの。
fn stamp_now(local: &Local) -> Option<Stamp> {
    fs::metadata(&local.file).ok().map(|meta| Stamp::new(&meta))
}

/// 送るファイルの更新日時。読めないか、1970 年より前なら None。
fn modified_now(local: &Local) -> Option<u64> {
    let time = fs::metadata(&local.file).ok()?.modified().ok()?;
    time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis().try_into().ok()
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

/// 設定に書いたフォルダを、`/` で区切った相対パスにする。
fn relative(folder: &str) -> String {
    let parts = Path::new(folder).components().filter_map(|part| match part {
        Component::Normal(part) => part.to_str(),
        _ => None,
    });
    rune_unicode::to_nfc(&parts.collect::<Vec<_>>().join("/")).into_owned()
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeServer, file_path};
    use super::super::files::flushed;
    use super::super::{Method, Offline, Request, Response, start_over};
    use super::*;
    use crate::store::is_writing;
    use std::cell::{Cell, RefCell};
    use std::io::Write as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use tempfile::TempDir;

    const NOW: DateTime = DateTime::constant(2026, 12, 28, 15, 30, 45, 0);
    const COPY: &str = "a (競合 2026-12-28 153045).md";
    const REMOVED: &str = "a (removed 2026-12-28 153045).md";

    /// 1 台の端末。メモのフォルダと設定フォルダを、1 つの一時フォルダの中に作る。
    struct Device {
        dir: TempDir,
        places: Places,
        /// アプリを起動し直すと、忘れる。
        refused: RefCell<Refused>,
    }

    impl Device {
        fn new() -> Device {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            fs::create_dir(at("notes")).unwrap();
            let (folder, record, removed) = (at("notes"), at("config/sync.json"), at("config/removed"));
            Device {
                places: Places { folder, record, removed, windows: false },
                dir,
                refused: RefCell::default(),
            }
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
            let (remote, mut refused) = (Remote::new(transport), self.refused.borrow_mut());
            sync(&self.places, &remote, &mut refused, "競合", "daily", answer, NOW, &hooks(&|| false))
        }

        /// `stop` が true を返すところか、`Killed` の要求で、記録を保存せずに終わる。終わったら true。
        fn run_until_killed<T: Transport>(&self, transport: T, kill: &dyn Fn() -> bool) -> bool {
            self.answer_until_killed(transport, None, kill)
        }

        fn answer_until_killed<T: Transport>(
            &self,
            transport: T,
            answer: Option<Answer>,
            kill: &dyn Fn() -> bool,
        ) -> bool {
            let stop = || if kill() { std::panic::resume_unwind(Box::new("killed")) } else { false };
            let remote = Remote::new(transport);
            let mut refused = self.refused.take();
            let run = || {
                sync(&self.places, &remote, &mut refused, "競合", "daily", answer.clone(), NOW, &hooks(&stop))
            };
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err()
        }

        fn sync(&self, server: &FakeServer) -> Report {
            self.run(server.clone(), None)
        }

        /// 使う人が「今すぐ同期」を押した。
        fn sync_now(&self, server: &FakeServer) -> Report {
            self.refused.take();
            self.sync(server)
        }

        /// 送ってから `minutes` 分が過ぎたことにする。負の数なら、時計が戻ったことにする。
        fn wait(&self, minutes: i64) {
            let Some(mut record) = Record::load(&self.places.record) else { return };
            for doubt in record.doubts.values_mut() {
                for sending in doubt.sent.values_mut().chain(&mut doubt.deletion) {
                    let time = Duration::from_secs(minutes.unsigned_abs() * 60);
                    sending.at = if minutes < 0 { sending.at + time } else { sending.at - time };
                }
            }
            record.save(&self.places.record).unwrap();
        }

        /// すべて済み、飛ばしたものもない。
        fn sync_all(&self, server: &FakeServer) -> Report {
            let report = self.sync_now(server);
            assert_eq!((&report.stopped, &report.skipped), (&None, &BTreeMap::new()));
            assert_eq!(self.record().waiting, []);
            report
        }
    }

    /// 画面に伝えることは、捨てる。
    fn hooks(stop: &dyn Fn() -> bool) -> Hooks<'_> {
        Hooks { stop, removing: &|_| {}, renamed: &|_, _| {}, copied: &|_| {} }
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

    fn skips(files: &[(&str, Skip)]) -> BTreeMap<String, Skip> {
        files.iter().map(|(path, why)| (path.to_string(), *why)).collect()
    }

    fn bad_names(files: &[&str]) -> BTreeMap<String, Skip> {
        files.iter().map(|path| (path.to_string(), Skip::BadName)).collect()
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

    /// サーバーが `method` の要求を行った後、答えが届く前に、つながらなくなるか、アプリが終わる。
    /// `arrives` が false なら、要求も届かない。
    fn lose(server: &FakeServer, device: &Device, method: Method, arrives: bool, kill: bool) {
        let other = server.clone();
        let before = move |request: &Request| {
            if request.method == method {
                if arrives {
                    let _ = other.send(std::slice::from_ref(request));
                }
                if kill {
                    std::panic::resume_unwind(Box::new("killed"));
                }
                other.fail_next(1000);
            }
            None
        };
        let killed = device.run_until_killed(Meddler { server: server.clone(), before }, &|| false);
        assert_eq!(killed, kill);
        server.fail_next(0);
    }

    /// `method` の要求がまだ途中にある間に、つながらなくなるか、アプリが終わる。`deliver_late` で届く。
    fn hold(server: &FakeServer, device: &Device, method: Method, kill: bool) {
        let other = server.clone();
        let before = move |request: &Request| {
            if request.method == method {
                other.hold_next(1, 0);
                if kill {
                    let _ = other.send(std::slice::from_ref(request));
                    std::panic::resume_unwind(Box::new("killed"));
                }
            }
            None
        };
        let killed = device.run_until_killed(Meddler { server: server.clone(), before }, &|| false);
        assert_eq!(killed, kill);
        server.hold_next(0, 0);
    }

    /// 受け取った中身を `written` 件書いたところで、アプリが終わる。
    fn kill_while_writing(server: &FakeServer, device: &Device, written: usize) {
        kill_while_answering(server, device, None, written);
    }

    fn kill_while_answering(server: &FakeServer, device: &Device, answer: Option<Answer>, written: usize) {
        let (got, seen) = (Arc::new(AtomicUsize::new(0)), AtomicUsize::new(0));
        let count = got.clone();
        let before = move |request: &Request| {
            if request.method == Method::Get && request.target.contains("/files/") {
                count.fetch_add(1, Ordering::Relaxed);
            }
            None
        };
        // 中身が届いた後は、1 件書く前に 1 度ずつ聞かれる
        let kill = || got.load(Ordering::Relaxed) > 0 && seen.fetch_add(1, Ordering::Relaxed) == written;
        assert!(device.answer_until_killed(Meddler { server: server.clone(), before }, answer, &kill));
    }

    /// 1 度でも送れば失敗する。
    struct NeverSends;

    impl Transport for NeverSends {
        fn send(&self, _: &[Request]) -> Vec<Result<Response, Offline>> {
            panic!("通信した")
        }
    }

    /// 変更の一覧までしか受け取らず、何も送らない。
    fn only_looks(server: &FakeServer) -> impl Transport {
        let before = |request: &Request| {
            let looks = request.method == Method::Get && !request.target.starts_with("/v1/files/");
            assert!(looks, "答える前に送り受けした: {:?} {}", request.method, request.target);
            None
        };
        Meddler { server: server.clone(), before }
    }

    /// 端末を使わずに、サーバーを変える。
    fn put(server: &FakeServer, path: &str, base: u64, body: &str) -> Row {
        let hash = hash(body.as_bytes());
        let upload = Upload { path: path.into(), base, hash, modified: None, body: body.into() };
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
    /// 元のファイルも控えも消せないフォルダでは、残った控えを知らせて、送る。
    #[cfg(target_os = "macos")]
    #[test]
    fn a_copy_that_cannot_be_removed_is_reported() {
        let chmod = |rule: &[&str], at: &Path| {
            assert!(std::process::Command::new("chmod").args(rule).arg(at).status().unwrap().success());
        };
        let (server, a, b) = pair(&[("x/a.md", "a")]);
        a.write("x/a.md", "from a");
        b.write("x/a.md", "from b");
        b.sync_all(&server);
        chmod(&["+a", "everyone deny delete_child"], &a.at("x"));
        let note = a.at("x/a.md");
        let set_readonly = move |readonly| {
            let mut access = fs::metadata(&note).unwrap().permissions();
            access.set_readonly(readonly);
            fs::set_permissions(&note, access).unwrap();
        };
        let lock = set_readonly.clone();
        // 控えを作った後で、置き換えられなくなった
        gap::set(Some(Box::new(move || lock(true))));
        let report = a.sync(&server);
        gap::set(None);
        chmod(&["-N"], &a.at("x"));
        set_readonly(false);
        assert!(matches!(report.stopped, Some(Stopped::Disk(_))), "{report:?}");
        let copy = format!("x/{COPY}");
        assert_eq!((a.read("x/a.md"), a.read(&copy)), (Some("from a".into()), Some("from a".into())));
        assert_eq!((report.conflicts, server.body(&copy)), (vec![a.at(&copy)], Some(b"from a".to_vec())));
    }

    #[test]
    fn a_long_name_still_gets_a_copy() {
        let path = format!("{}.md", "a".repeat(255 - ".md".len()));
        let (server, a, b) = pair(&[(&path, "a")]);
        for (device, text) in [(&a, "from a"), (&b, "from b")] {
            device.write(&path, text);
        }
        a.sync_all(&server);
        assert_eq!(b.sync_all(&server).conflicts.len(), 1);
        assert_eq!(
            b.files().into_values().collect::<BTreeSet<_>>(),
            ["from a", "from b"].map(String::from).into()
        );
    }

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
        assert_eq!((report.stopped, report.skipped), (None, BTreeMap::new()));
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

    const LONG: &str = "long important text";

    #[test]
    fn an_edit_undone_after_its_reply_was_lost_stays_undone() {
        for (arrives, kill) in [(true, true), (true, false), (false, true), (false, false)] {
            let (server, a, b) = pair(&[("a.md", LONG)]);
            a.write("a.md", "oops");
            lose(&server, &a, Method::Put, arrives, kill);
            a.write("a.md", LONG);
            for device in [&a, &b, &a] {
                assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
            }
            let all = map(&[("a.md", LONG)]);
            assert_eq!((a.files(), b.files()), (all.clone(), all), "{arrives} {kill}");
        }
    }

    /// サーバーは、書き終えてから 1 日の上限に達することもある。
    #[test]
    fn an_edit_undone_after_the_daily_limit_stays_undone() {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        a.write("a.md", "oops");
        let limited = Mutex::new(false);
        let other = server.clone();
        let before = move |request: &Request| {
            if request.method == Method::Put && !std::mem::replace(&mut *limited.lock().unwrap(), true) {
                other.limit_next_reply(1);
            }
            None
        };
        let report = a.run(Meddler { server: server.clone(), before }, None);
        assert_eq!(report.stopped, Some(Stopped::DailyLimit));
        assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
        a.write("a.md", LONG);
        for device in [&a, &b, &a] {
            assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
        }
        let all = map(&[("a.md", LONG)]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
    }

    #[test]
    fn every_unanswered_upload_is_remembered() {
        // 1 つ目だけが届いていることも、2 つ目だけが届いていることもある
        for arrived in [0, 1] {
            let (server, a, b) = pair(&[("a.md", LONG)]);
            let row = server.rows().remove(0);
            for (n, text) in ["oops", "oops again"].into_iter().enumerate() {
                a.write("a.md", text);
                lose(&server, &a, Method::Put, false, n == 0);
            }
            // 答えをあきらめた後で、サーバーに届いた
            put(&server, "a.md", row.seq, ["oops", "oops again"][arrived]);
            a.write("a.md", LONG);
            a.sync_all(&server);
            b.sync_all(&server);
            let all = map(&[("a.md", LONG)]);
            assert_eq!((a.files(), b.files()), (all.clone(), all), "{arrived}");
        }
    }

    #[test]
    fn text_typed_after_a_lost_reply_is_no_conflict() {
        for files in [&[("a.md", LONG), ("b.md", "b")][..], &[("b.md", "b")]] {
            let (server, a, b) = pair(files);
            a.write("a.md", "two");
            lose(&server, &a, Method::Put, true, true);
            a.write("a.md", "two three");
            for device in [&a, &b] {
                assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
            }
            let all = map(&[("a.md", "two three"), ("b.md", "b")]);
            assert_eq!((a.files(), b.files()), (all.clone(), all));
        }
    }

    #[test]
    fn a_file_gone_after_a_lost_reply() {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
        a.write("a.md", "two");
        lose(&server, &a, Method::Put, true, true);
        a.delete("a.md");
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("b.md", "b")]));

        // 記録のない新しいメモは、消えた数を確かめられないので、消さずに戻す
        a.write("new.md", "new");
        lose(&server, &a, Method::Put, true, true);
        a.delete("new.md");
        a.sync_all(&server);
        assert_eq!(a.read("new.md"), Some("new".into()));
    }

    /// 取り消した文章を同期し終えたが、送ったものは、まだ途中にある。
    fn undone() -> (FakeServer, Device, Device) {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        a.write("a.md", "oops");
        hold(&server, &a, Method::Put, true);
        a.write("a.md", LONG);
        a.sync_all(&server);
        (server, a, b)
    }

    #[test]
    fn a_mark_that_was_answered_waits_without_sending() {
        let (server, a, _) = undone();
        let before = move |request: &Request| {
            assert_eq!(request.method, Method::Get, "{}", request.target);
            None
        };
        let saved = fs::read(&a.places.record).unwrap();
        for minutes in [0, 29] {
            a.wait(minutes);
            a.run(Meddler { server: server.clone(), before }, None);
            assert_eq!(a.record().doubts.len(), 1);
        }
        assert_ne!(fs::read(&a.places.record).unwrap(), saved);
        a.wait(2);
        a.run(Meddler { server: server.clone(), before }, None);
        assert_eq!(a.record().doubts, BTreeMap::new());
    }

    /// 送ってすぐアプリを閉じ、次の日に開いた。待っている間に届いていたものは、時間が過ぎていても見分ける。
    #[test]
    fn what_arrived_while_the_app_was_closed_is_recognised() {
        let (server, a, _) = undone();
        server.deliver_late();
        a.wait(24 * 60);
        a.sync_all(&server);
        assert_eq!(a.files(), map(&[("a.md", "oops"), (COPY, LONG)]));

        // 答えがなくなっただけなら、控えは作らない
        let (server, a, _) = pair(&[("a.md", LONG)]);
        a.write("a.md", "oops");
        lose(&server, &a, Method::Put, true, true);
        a.write("a.md", LONG);
        a.wait(24 * 60);
        assert_eq!(a.sync_all(&server).conflicts, [] as [PathBuf; 0]);
        assert_eq!((a.files(), server.body("a.md")), (map(&[("a.md", LONG)]), Some(LONG.into())));
    }

    #[test]
    fn a_clock_that_went_back_does_not_keep_a_mark_forever() {
        let (server, a, _) = undone();
        a.wait(-60 * 24 * 365);
        a.sync_all(&server);
        assert_eq!(a.record().doubts.len(), 1);
        a.wait(31);
        a.sync_all(&server);
        assert_eq!(a.record().doubts, BTreeMap::new());
    }

    /// ほかの端末が、送ったものと同じ文章を、わざと書いた。遅れて届いたものと見分けられないので、両方を残す。
    #[test]
    fn the_same_text_from_another_device_is_not_replaced() {
        for (minutes, copies) in [(0, 1), (31, 0)] {
            let (server, a, b) = undone();
            server.drop_held(|_| true);
            a.wait(minutes);
            a.sync_all(&server);
            b.write("a.md", "oops");
            b.sync_all(&server);
            assert_eq!(a.sync_all(&server).conflicts.len(), copies, "{minutes}");
            assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
            assert_eq!((a.read("a.md"), a.files().len()), (Some("oops".into()), 1 + copies));
        }
    }

    /// 途中にあった要求が、取り消した文章を同期し終えた後で届く。
    #[test]
    fn an_upload_that_arrives_late_does_not_replace_the_undone_text() {
        for kill in [true, false] {
            for order in [[0, 1, 0, 1], [1, 0, 1, 0]] {
                let (server, a, b) = pair(&[("a.md", LONG)]);
                a.write("a.md", "oops");
                hold(&server, &a, Method::Put, kill);
                a.write("a.md", LONG);
                a.sync_all(&server);
                server.deliver_late();
                assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
                order.into_iter().for_each(|n| drop([&a, &b][n].sync_all(&server)));
                let all = map(&[("a.md", "oops"), (COPY, LONG)]);
                assert_eq!((a.files(), b.files()), (all.clone(), all), "{kill} {order:?}");
            }
        }
    }

    /// 遅れて届いた文章を、ほかの端末がさらに書き換えた。
    #[test]
    fn an_undone_text_survives_an_edit_on_top_of_a_late_upload() {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        a.write("a.md", "oops");
        hold(&server, &a, Method::Put, true);
        a.write("a.md", LONG);
        a.sync_all(&server);
        server.deliver_late();
        b.sync_all(&server);
        b.write("a.md", "from b");
        b.sync_all(&server);
        a.sync_all(&server);
        assert_eq!(a.files(), map(&[("a.md", "from b"), (COPY, LONG)]));
    }

    #[test]
    fn a_deletion_that_arrives_late_does_not_remove_the_restored_file() {
        for kill in [true, false] {
            for order in [[0, 1, 0, 1], [1, 0, 1, 0]] {
                let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
                a.delete("a.md");
                hold(&server, &a, Method::Delete, kill);
                a.write("a.md", LONG);
                a.sync_all(&server);
                server.deliver_late();
                assert_eq!(server.body("a.md"), None);
                order.into_iter().for_each(|n| drop([&a, &b][n].sync_all(&server)));
                let all = map(&[("a.md", LONG), ("b.md", "b")]);
                assert_eq!((a.files(), b.files()), (all.clone(), all), "{kill} {order:?}");
                assert_eq!(a.removed(), map(&[]));
            }
        }
    }

    /// 削除は届いていた。戻すと答えた回が途中で止まり、その間に自分でファイルを戻した。
    #[test]
    fn a_file_put_back_during_a_restore_stays() {
        let (server, a, _) = pair(&[("a.md", LONG), ("b.md", "b")]);
        a.delete("a.md");
        lose(&server, &a, Method::Delete, true, true);
        a.delete("b.md");
        // a.md は、もう消えていると分かる。残りの 1 件だけを尋ねる
        assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(1)));
        server.fail_next(1);
        let report = a.run(server.clone(), Some(Answer::RestoreFromServer));
        assert_eq!(report.stopped, Some(Stopped::Offline));
        a.write("a.md", LONG);
        assert_eq!(a.sync_all(&server).removed, [] as [PathBuf; 0]);
        assert_eq!(a.files(), map(&[("a.md", LONG), ("b.md", "b")]));
    }

    /// すべて消すと答えて送った削除が、まだ途中にある間にアプリが終わり、今度は戻すと答えた。
    /// 戻す回が、`killed` 件を書いたところで終わることもある。
    #[test]
    fn deletions_that_arrive_after_a_restore_do_not_remove_the_notes() {
        for killed in [None, Some(0), Some(1)] {
            for order in [[0, 1, 0, 1], [1, 0, 1, 0]] {
                let all = [("a.md", LONG), ("b.md", "b")];
                let (server, a, b) = pair(&all);
                all.iter().for_each(|(path, _)| a.delete(path));
                let gone = a.run(only_looks(&server), None).gone;
                let (other, count) = (server.clone(), AtomicUsize::new(0));
                let before = move |request: &Request| {
                    if request.method == Method::Delete {
                        other.hold_next(1, 0);
                        if count.fetch_add(1, Ordering::Relaxed) == 1 {
                            let _ = other.send(std::slice::from_ref(request));
                            std::panic::resume_unwind(Box::new("killed"));
                        }
                    }
                    None
                };
                let transport = Meddler { server: server.clone(), before };
                assert!(a.answer_until_killed(transport, Some(Answer::DeleteEverywhere(gone)), &|| false));
                assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(2)));
                if let Some(written) = killed {
                    kill_while_answering(&server, &a, Some(Answer::RestoreFromServer), written);
                    assert_eq!(a.files().len(), written);
                    a.sync_all(&server);
                } else {
                    assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
                }
                assert_eq!(a.files(), map(&all));
                server.deliver_late();
                assert!(server.rows().iter().all(|row| row.deleted));
                order.into_iter().for_each(|n| drop([&a, &b][n].sync_all(&server)));
                assert_eq!((a.files(), b.files()), (map(&all), map(&all)), "{killed:?} {order:?}");
                assert_eq!(a.removed(), map(&[]));
            }
        }
    }

    /// 送った文章が途中にある間に、メモがなくなって、サーバーから戻した。
    #[test]
    fn an_upload_that_arrives_after_a_restore_keeps_both() {
        for killed in [false, true] {
            let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
            a.write("a.md", "oops");
            hold(&server, &a, Method::Put, true);
            ["a.md", "b.md"].into_iter().for_each(|path| a.delete(path));
            assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(2)));
            if killed {
                kill_while_answering(&server, &a, Some(Answer::RestoreFromServer), 1);
                a.sync_all(&server);
            } else {
                assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
            }
            assert_eq!(a.read("a.md"), Some(LONG.into()));
            server.deliver_late();
            [&b, &a, &b].into_iter().for_each(|device| drop(device.sync_all(&server)));
            let all = map(&[("a.md", "oops"), (COPY, LONG), ("b.md", "b")]);
            assert_eq!((a.files(), b.files()), (all.clone(), all), "{killed}");
        }
    }

    /// `base` が 0 の、新しいファイル。遅れて届くのは、サーバーに、消していない行がない間だけ。
    #[test]
    fn a_new_note_that_arrives_late_does_not_replace_anything() {
        // 続きを書いて同期した
        let (server, a, b) = pair(&[("b.md", "b")]);
        a.write("a.md", "oops");
        hold(&server, &a, Method::Put, true);
        a.write("a.md", LONG);
        a.sync_all(&server);
        assert_eq!(a.record().doubts, BTreeMap::new());
        server.deliver_late();
        [&b, &a].into_iter().for_each(|device| drop(device.sync_all(&server)));
        let all = map(&[("a.md", LONG), ("b.md", "b")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));

        // 続きを書いてから、別の端末が消した。消した行の上には届く。その間に書いた文章は残る
        let (server, a, b) = pair(&[("b.md", "b")]);
        a.write("a.md", "oops");
        hold(&server, &a, Method::Put, true);
        a.write("a.md", LONG);
        a.sync_all(&server);
        b.sync_all(&server);
        b.delete("a.md");
        b.sync_all(&server);
        server.deliver_late();
        assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
        a.write("a.md", "typed");
        [&a, &b].into_iter().for_each(|device| drop(device.sync_all(&server)));
        let all = map(&[("a.md", "oops"), (COPY, "typed"), ("b.md", "b")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
    }

    #[test]
    fn text_typed_after_a_lost_change_of_case_is_no_conflict() {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
        lose(&server, &a, Method::Put, true, true);
        a.write("A.md", "typed");
        for device in [&a, &b] {
            assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
        }
        let all = map(&[("A.md", "typed")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
    }

    /// 受け取る間に、変えた大文字と小文字を元に戻した。違う書き方を覚えると、次に変えたときに送れない。
    #[test]
    fn a_change_of_case_undone_while_receiving_can_be_made_again() {
        let (server, a, b) = pair(&[("a.md", "a")]);
        b.write("a.md", "from b");
        b.sync_all(&server);
        fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
        let (from, to) = (a.at("A.md"), a.at("a.md"));
        a.run(just_before(&server, Method::Get, "a.md", move || fs::rename(&from, &to).unwrap()), None);
        if !a.at("A.md").exists() {
            // 区別するディスクでは、調べたファイルがなくなったことになり、次の回を待つ
            assert_eq!(a.files(), map(&[("a.md", "a")]));
            return;
        }
        assert_eq!(a.files(), map(&[("a.md", "from b")]));
        fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("A.md", "from b")]));
    }

    /// 送った中身の上に、ほかの端末が続きを書いた。取り消した前の文章は、控えに残す。
    #[test]
    fn an_undone_edit_is_kept_beside_a_newer_edit() {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        a.write("a.md", "oops");
        lose(&server, &a, Method::Put, true, true);
        b.sync_all(&server);
        b.write("a.md", "oops, more");
        b.sync_all(&server);
        a.write("a.md", LONG);
        a.sync_all(&server);
        b.sync_all(&server);
        let all = map(&[("a.md", "oops, more"), (COPY, LONG)]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
    }

    #[test]
    fn a_file_put_back_after_a_lost_deletion_stays() {
        for (arrives, kill) in [(true, true), (true, false), (false, true), (false, false)] {
            let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
            a.delete("a.md");
            lose(&server, &a, Method::Delete, arrives, kill);
            a.write("a.md", LONG);
            for device in [&a, &b, &a] {
                assert_eq!(device.sync_all(&server).removed, [] as [PathBuf; 0], "{arrives} {kill}");
            }
            assert_eq!((a.files().len(), b.files().len()), (2, 2));
            assert_eq!(b.read("a.md"), Some(LONG.into()));
        }
    }

    /// 削除の答えは届いたが、自分の削除の行を受け取り終える前に止まった。
    #[test]
    fn a_file_put_back_before_its_own_deletion_comes_back_stays() {
        for kill in [true, false] {
            let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
            // 間にほかの行があると、自分の行もまた届く
            b.write("b.md", "from b");
            let is_deleted = AtomicUsize::new(0);
            let (folder, other) = (b.places.folder.clone(), server.clone());
            let row = server.rows().into_iter().find(|row| row.path == "b.md").unwrap();
            let before = move |request: &Request| {
                if request.method == Method::Delete {
                    let text = fs::read_to_string(folder.join("b.md")).unwrap();
                    put(&other, "b.md", row.seq, &text);
                    is_deleted.store(1, Ordering::Relaxed);
                } else if is_deleted.load(Ordering::Relaxed) == 1 {
                    if kill {
                        std::panic::resume_unwind(Box::new("killed"));
                    }
                    other.fail_next(1);
                }
                None
            };
            a.delete("a.md");
            let transport = Meddler { server: server.clone(), before };
            assert_eq!(a.run_until_killed(transport, &|| false), kill);
            a.write("a.md", LONG);
            for device in [&a, &b, &a] {
                assert_eq!(device.sync_all(&server).removed, [] as [PathBuf; 0], "{kill}");
            }
            assert_eq!((a.read("a.md"), b.read("a.md")), (Some(LONG.into()), Some(LONG.into())));
            assert_eq!(a.record().doubts, BTreeMap::new());
        }
    }

    /// 済んだ後の印が残っていると、ほかの端末が後で同じことをしたときに、間違える。
    #[test]
    fn a_doubt_ends_when_the_file_is_settled() {
        let settled = |method, arrives| {
            let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
            if method == Method::Put {
                a.write("a.md", "oops")
            } else {
                a.delete("a.md")
            }
            lose(&server, &a, method, arrives, true);
            a.write("a.md", LONG);
            a.sync_all(&server);
            if !arrives {
                // まだ届くかもしれない
                assert_eq!(a.record().doubts.len(), 1);
                a.wait(31);
                a.sync_all(&server);
            }
            assert_eq!(a.record().doubts, BTreeMap::new());
            b.sync_all(&server);
            (server, a, b)
        };
        for arrives in [true, false] {
            // 同じ中身を、今度は別の端末が書いた
            let (server, a, b) = settled(Method::Put, arrives);
            b.write("a.md", "oops");
            b.sync_all(&server);
            a.sync_all(&server);
            assert_eq!((a.read("a.md"), server.body("a.md")), (Some("oops".into()), Some(b"oops".to_vec())));

            // 今度は、本当に消した
            let (server, a, b) = settled(Method::Delete, arrives);
            b.delete("a.md");
            b.sync_all(&server);
            assert_eq!(a.sync_all(&server).removed, [a.at("a.md")]);
        }
    }

    /// 断られた要求は、サーバーを変えていない。
    #[test]
    fn a_refused_upload_leaves_no_doubt() {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        a.write("a.md", "two");
        for (status, body) in [(413, r#"{"error":"too-large"}"#), (507, r#"{"error":"full"}"#)] {
            a.run(answering(&server, Method::Put, "a.md", status, body), None);
            assert_eq!(a.record().doubts, BTreeMap::new(), "{status}");
        }
        a.refused.take();
        // 約束にない答えでは、分からない
        a.run(answering(&server, Method::Put, "a.md", 500, ""), None);
        assert_eq!(a.record().doubts.len(), 1);
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((b.read("a.md"), a.record().doubts.len()), (Some("two".into()), 0));
    }

    #[test]
    fn a_download_undone_after_a_kill_is_not_lost() {
        for before in [LONG, "edited"] {
            let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
            b.write("a.md", "oops");
            b.write("b.md", "oops");
            b.sync_all(&server);
            a.write("a.md", before);
            kill_while_writing(&server, &a, 1);
            assert_eq!((a.read("a.md"), a.read("b.md")), (Some("oops".into()), Some("b".into())));
            a.write("a.md", LONG);
            for device in [&a, &b, &a] {
                device.sync_all(&server);
            }
            for device in [&a, &b] {
                let texts: Vec<String> = device.files().into_values().collect();
                assert!(texts.contains(&LONG.into()) && texts.contains(&"oops".into()), "{texts:?}");
                assert!(before == LONG || texts.contains(&before.into()), "{texts:?}");
            }
        }
    }

    /// 書く前に終わったなら、手元の文章は、ほかの端末の変更を見ていない。
    #[test]
    fn a_kill_before_writing_does_not_lose_the_other_edit() {
        for (typed, copies) in [(None, 0), (Some("typed"), 1)] {
            let (server, a, b) = pair(&[("a.md", LONG)]);
            b.write("a.md", "from b");
            b.sync_all(&server);
            kill_while_writing(&server, &a, 0);
            assert_eq!(a.read("a.md"), Some(LONG.into()));
            typed.into_iter().for_each(|text| a.write("a.md", text));
            assert_eq!(a.sync_all(&server).conflicts.len(), copies);
            b.sync_all(&server);
            assert_eq!((a.read("a.md"), b.files()), (Some("from b".into()), a.files()));
        }
        // 新しいファイルを書く前なら、消えたことにもならない
        let (server, a, b) = pair(&[("a.md", LONG)]);
        b.write("new.md", "new");
        b.sync_all(&server);
        kill_while_writing(&server, &a, 0);
        a.sync_all(&server);
        assert_eq!(a.read("new.md"), Some("new".into()));
    }

    /// 書いた後で終わり、ほかの端末がその続きを書いた。手元は変えていないので、控えは要らない。
    #[test]
    fn a_written_download_is_not_an_edit() {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
        for text in ["two", "three"] {
            b.write("a.md", text);
            b.write("b.md", text);
            b.sync_all(&server);
            if text == "two" {
                kill_while_writing(&server, &a, 1);
            }
        }
        assert_eq!(a.sync_all(&server).conflicts, [] as [PathBuf; 0]);
        assert_eq!(a.files(), b.files());
    }

    #[test]
    fn a_removal_undone_after_a_kill_stays_undone() {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b"), ("c.md", "c")]);
        for path in ["a.md", "b.md"] {
            b.delete(path);
        }
        b.sync_all(&server);
        // 1 つ目を移した後に終わる
        assert!(a.run_until_killed(server.clone(), &|| !a.at("a.md").exists()));
        a.write("a.md", LONG);
        assert_eq!(a.sync_all(&server).removed, [a.at("b.md")]);
        b.sync_all(&server);
        assert_eq!((a.read("a.md"), a.files()), (Some(LONG.into()), b.files()));
    }

    fn keys(numbers: std::ops::Range<usize>) -> BTreeSet<String> {
        numbers.map(|n| format!("{n}.md")).collect()
    }

    /// 尋ねてから答えるまでに、もっとなくなった。
    #[test]
    fn an_answer_covers_only_what_was_asked() {
        let files: Vec<_> = (0..14).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, _) = pair(&files);
        files[..10].iter().for_each(|(path, _)| a.delete(path));
        let gone = a.run(only_looks(&server), None).gone;
        a.delete("10.md");
        let report = a.run(only_looks(&server), Some(Answer::DeleteEverywhere(gone)));
        assert_eq!((report.stopped, &report.gone), (Some(Stopped::ManyGone(11)), &keys(0..11)));
        // 戻したものは、消さない
        a.write("0.md", "text 0");
        let report = a.run(server.clone(), Some(Answer::DeleteEverywhere(report.gone)));
        assert_eq!((report.stopped, report.gone), (None, keys(0..0)));
        assert_eq!(server.rows().iter().filter(|row| row.deleted).count(), 10);
    }

    #[test]
    fn asks_before_sending_many_deletions() {
        let files: Vec<_> = (0..10).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let gone = || {
            let (server, a, b) = pair(&files);
            files.iter().for_each(|(path, _)| a.delete(path));
            let report = a.run(only_looks(&server), None);
            assert_eq!((report.stopped, report.gone), (Some(Stopped::ManyGone(10)), keys(0..10)));
            assert_eq!((a.files().len(), last_seq(&server)), (0, 10));
            (server, a, b)
        };

        let (server, a, b) = gone();
        assert_eq!(a.run(server.clone(), Some(Answer::DeleteEverywhere(keys(0..10)))).stopped, None);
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
        assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(10)));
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
        let report = a.run(transport, Some(Answer::DeleteEverywhere(keys(0..10))));
        // 0.md は、受け取るので消さない
        assert_eq!(report.stopped, Some(Stopped::ManyGone(2)));
        assert_eq!(report.gone, ["10.md", "11.md"].map(String::from).into());
        assert!(["0.md", "10.md", "11.md"].iter().all(|path| server.body(path).is_some()));
    }

    #[test]
    fn deletions_from_another_device_are_not_counted_as_lost() {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
        for path in ["a.md", "b.md"] {
            a.delete(path);
            a.run(server.clone(), Some(Answer::DeleteEverywhere([path.into()].into())));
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

    /// `removed` と `sync.json` を、メモとして同期しない。
    #[test]
    fn does_nothing_when_its_own_files_would_be_synced() {
        let server = FakeServer::default();
        let device = Device::with(&[("a.md", "a")]);
        let folder = device.places.folder.clone();
        let mut inside = vec![folder.clone(), folder.join("config"), folder.join("not/yet")];
        #[cfg(unix)]
        {
            let link = device.dir.path().join("link");
            std::os::unix::fs::symlink(&folder, &link).unwrap();
            inside.push(link.join("config"));
        }
        for config in inside {
            let (record, removed) = (config.join("sync.json"), config.join("removed"));
            let places = Places { folder: folder.clone(), record, removed, windows: false };
            let remote = Remote::new(server.clone());
            let report = sync(
                &places,
                &remote,
                &mut Refused::default(),
                "競合",
                "daily",
                None,
                NOW,
                &hooks(&|| false),
            );
            assert_eq!(report.stopped, Some(Stopped::SettingsInside), "{config:?}");
        }
        assert_eq!((server.rows().len(), device.files()), (0, map(&[("a.md", "a")])));
    }

    #[test]
    fn does_nothing_without_the_right_folder() {
        let (server, a, _) = pair(&[("a.md", "one")]);
        let moved = a.dir.path().join("moved");
        fs::rename(&a.places.folder, &moved).unwrap();
        assert_eq!(a.run(NeverSends, None).stopped, Some(Stopped::FolderMissing));
        assert!(!a.places.folder.exists());

        let places = Places { folder: moved, ..a.places };
        let report = sync(
            &places,
            &Remote::new(NeverSends),
            &mut Refused::default(),
            "競合",
            "daily",
            None,
            NOW,
            &hooks(&|| false),
        );
        assert_eq!(report.stopped, Some(Stopped::FolderChanged));
        assert_eq!(last_seq(&server), 1);
    }

    /// 調べた後にディスクが外れ、つなぐ場所だけの、空のフォルダが残った。
    /// Windows は作られた日時で見分け、作り直したフォルダに前の日時を付けることがあるので、試さない。
    #[cfg(unix)]
    #[test]
    fn does_not_write_into_an_empty_mount_point() {
        for (is_late, is_deleted) in [(false, false), (true, false), (true, true)] {
            let (server, a, b) = pair(&[("a.md", "one")]);
            if is_deleted {
                a.delete("a.md");
            } else {
                a.write("a.md", "two");
            }
            a.write("new.md", "new");
            a.write("other.md", "other");
            a.sync_all(&server);
            let (folder, moved) = (b.places.folder.clone(), b.dir.path().join("moved"));
            let unmount = move || {
                if !moved.exists() {
                    fs::rename(&folder, &moved).unwrap();
                    fs::create_dir(&folder).unwrap();
                    // 同じ中身のファイルがあっても、別のフォルダ
                    fs::write(folder.join("a.md"), "one").unwrap();
                }
            };
            let report = if is_late {
                gap::set(Some(Box::new(unmount)));
                b.run(server.clone(), None)
            } else {
                b.run(just_before(&server, Method::Get, "new.md", unmount), None)
            };
            gap::set(None);
            assert_eq!(report.stopped, Some(Stopped::FolderMissing));
            assert_eq!(b.files(), map(&[("a.md", "one")]), "{is_late} {is_deleted}");
            assert_eq!(b.removed().len(), 0);
        }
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
        assert_eq!(server.body("c.md"), Some("c".into()));
        // 画像だけがいっぱいでも、メモは送る
        b.refused.take();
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
            assert_eq!((report.stopped, report.skipped), (None, bad_names(&["C:a.md", "CON.md", "x./b.md"])));
            assert_eq!(b.files(), map(&[("a.md", "a")]));
        }
        // つながらない回にも、すべて知らせる
        server.fail_next(1);
        assert_eq!(b.sync(&server).skipped.len(), 3);
        assert_eq!(last_seq(&server), seq);

        // サーバーで消えたら、もう知らせない
        let remote = Remote::new(server.clone());
        remote.delete(&[("CON.md".into(), 3)]).remove(0).unwrap();
        assert_eq!(b.sync(&server).skipped, bad_names(&["C:a.md", "x./b.md"]));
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
            assert!(b.sync(&server).skipped.contains_key("d:e.md"));
            assert_eq!(server.body("d:e.md"), None);
        }
    }

    /// 知らない種類の行は、消えたことにも、送ることも、上書きすることもしない。同じ名前のファイルが手元にあっても同じ。
    #[test]
    fn rows_of_an_unknown_kind_are_left_alone() {
        let files = [("a.md", "a"), ("edited.md", "e"), ("gone.md", "g"), ("z.md", "z")];
        let (server, a, b) = pair(&files);
        // 拡張子も知らないもの
        let hash = hash(b"text");
        let upload = Upload { path: "new.txt".into(), base: 0, hash, modified: None, body: b"text".into() };
        assert_eq!(Remote::new(server.clone()).put(vec![upload]), [Err(Failure::Unexpected(200))]);
        ["a.md", "edited.md", "gone.md"].iter().for_each(|path| server.make_strange(path, true));
        put(&server, "other.md", 0, "new here");
        server.make_strange("other.md", true);
        b.write("other.md", "mine");
        b.write("edited.md", "edited here");
        b.write("z.md", "z2");
        b.delete("gone.md");
        let want =
            ["a.md", "edited.md", "gone.md", "new.txt", "other.md"].map(|path| (path, Skip::NewerKind));
        let before = server.rows();
        for _ in 0..2 {
            let report = b.sync(&server);
            assert_eq!((report.stopped, report.skipped, report.work_left), (None, skips(&want), false));
        }
        let mine = [("a.md", "a"), ("edited.md", "edited here"), ("other.md", "mine"), ("z.md", "z2")];
        assert_eq!((b.files(), b.removed()), (map(&mine), BTreeMap::new()));
        let others = |rows: Vec<Row>| rows.into_iter().filter(|row| row.path != "z.md").collect::<Vec<_>>();
        assert_eq!(others(server.rows()), others(before));
        assert_eq!(server.body("z.md"), Some("z2".into()));
        // つながらない回にも、知らせる
        server.fail_next(1);
        assert_eq!(b.sync(&server).skipped.len(), want.len());

        // 読めるようになれば、ふつうの変更として合わせ、どの文章も残る
        for path in ["a.md", "edited.md", "gone.md", "other.md"] {
            server.make_strange(path, false);
        }
        let report = b.sync(&server);
        assert_eq!((report.stopped, report.skipped), (None, skips(&[("new.txt", Skip::NewerKind)])));
        assert_eq!(b.read("other.md"), Some("new here".into()));
        for text in ["mine", "edited here"] {
            assert!(b.files().values().any(|now| now == text), "{text}");
        }
        assert!(a.sync(&server).stopped.is_none());
        assert_eq!(a.files(), b.files());
    }

    /// 消した印も、知らない種類なら、手元のファイルを外さない。
    #[test]
    fn a_deletion_of_an_unknown_kind_removes_nothing() {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
        a.delete("a.md");
        a.sync_all(&server);
        server.make_strange("a.md", true);
        assert_eq!(b.sync(&server).skipped, skips(&[("a.md", Skip::NewerKind)]));
        assert_eq!(b.read("a.md"), Some("a".into()));
        // 手元にもなければ、知らせることはない
        assert_eq!(a.sync(&server).skipped, BTreeMap::new());
    }

    /// 受け取るときには知っていた行が、送る間に、知らない種類に変わった。
    #[test]
    fn a_file_that_becomes_an_unknown_kind_while_sending_is_left_alone() {
        let (server, a, _) = pair(&[("a.md", "a"), ("b.md", "b")]);
        for (path, text) in [("a.md", Some("a2")), ("b.md", None)] {
            text.map_or_else(|| a.delete(path), |text| a.write(path, text));
            let method = if text.is_some() { Method::Put } else { Method::Delete };
            let turn = || server.make_strange(path, true);
            let report = a.run(just_before(&server, method, path, turn), None);
            assert_eq!((report.stopped, report.skipped.get(path)), (None, Some(&Skip::NewerKind)));
            assert_eq!(server.rows().iter().filter(|row| !row.deleted).count(), 2);
        }
    }

    /// 知らない種類になったファイルを、手元で移すか、同じ中身のファイルを消しても、ほかの同期は止まらない。
    #[test]
    fn contents_of_an_unknown_kind_do_not_hold_up_the_others() {
        let (server, a, _) = pair(&[("a.md", "same"), ("b.md", "same"), ("c.md", "c")]);
        server.make_strange("a.md", true);
        server.make_strange("c.md", true);
        a.delete("b.md");
        fs::rename(a.at("c.md"), a.at("d.md")).unwrap();
        a.sync(&server);
        let live: Vec<_> = server.rows().into_iter().filter(|row| !row.deleted).map(|row| row.path).collect();
        assert_eq!(live, ["a.md", "c.md", "d.md"]);
    }

    /// 前の種類で待っていた行より、後から来た、知らない種類の行を信じる。逆も同じ。
    #[test]
    fn the_newest_row_wins_whether_its_kind_is_known_or_not() {
        let (server, a, b) = pair(&[("a.md", "one")]);
        a.write("a.md", "two");
        a.sync_all(&server);
        b.run(answering(&server, Method::Get, "a.md", 404, r#"{"error":"not-found"}"#), None);
        assert_eq!(b.record().waiting.len(), 1);
        server.make_strange("a.md", true);
        b.sync(&server);
        assert_eq!((b.record().waiting.len(), b.record().unknown.len()), (0, 1));
        assert_eq!(b.read("a.md"), Some("one".into()));
        server.make_strange("a.md", false);
        b.sync_all(&server);
        assert_eq!((b.read("a.md"), b.record().unknown.len()), (Some("two".into()), 0));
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
            let why = if status == 400 { Skip::BadName } else { Skip::TooLarge };
            let want = skips(&[("a.md", why), ("big.md", Skip::TooLarge)]);
            assert_eq!((report.stopped, report.skipped), (None, want));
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
        for (status, body, stopped, skipped) in [
            (404, missing, None, skips(&[("b.md", Skip::NoContent)])),
            (200, "other", Some(Stopped::Offline), BTreeMap::new()),
        ] {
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
        assert_eq!((report.stopped, report.skipped), (None, skips(&[("b.md", Skip::SameName)])));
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
            let report = sync(
                &b.places,
                &Remote::new(server.clone()),
                &mut Refused::default(),
                "競合",
                "daily",
                None,
                NOW,
                &hooks(&stop),
            );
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

    /// 開いただけのノートは、書いた文章に勝たない。
    #[test]
    fn text_in_a_daily_note_wins_over_a_note_only_opened() {
        const PATH: &str = "daily/2026-12-28.md";
        const OPENED: &str = "# 2026-12-28\n\n";
        let text = format!("{OPENED}text");
        let agree = |server: &FakeServer, a: &Device, b: &Device, text: &str| {
            assert_eq!(a.sync_all(server).conflicts, [] as [PathBuf; 0]);
            assert_eq!(b.sync_all(server).conflicts, [] as [PathBuf; 0]);
            assert_eq!((a.files(), b.files()), (map(&[(PATH, text)]), map(&[(PATH, text)])));
        };
        // 書いたことを知らずに、ほかの端末で開いた
        let (server, a, b) = pair(&[]);
        b.write(PATH, OPENED);
        b.sync_all(&server);
        a.write(PATH, &text);
        agree(&server, &a, &b, &text);
        // 手元が変わっていなければ、わざと消したもの
        b.write(PATH, OPENED);
        b.sync_all(&server);
        agree(&server, &a, &b, OPENED);
        // 消したことを知らずに、続きを書いた
        a.write(PATH, &text);
        agree(&server, &a, &b, &text);
        b.write(PATH, OPENED);
        b.sync_all(&server);
        a.write(PATH, &format!("{text} more"));
        agree(&server, &a, &b, &format!("{text} more"));
        // 別の日の見出しは、書いた文章
        b.write(PATH, "# 2026-12-27\n\n");
        b.sync_all(&server);
        a.write(PATH, &text);
        assert_eq!(a.sync_all(&server).conflicts.len(), 1);
    }

    #[test]
    fn says_when_work_is_left() {
        let (server, a, _) = pair(&[("a.md", "a"), ("b.md", "b")]);
        assert!(!a.sync(&server).work_left);
        // やめるように言われた
        a.write("a.md", "2");
        let remote = Remote::new(server.clone());
        let report =
            sync(&a.places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks(&|| true));
        assert_eq!((report.stopped, report.work_left), (None, true));
        assert!(!a.sync(&server).work_left);

        // 受け取る間に、手元が変わった
        let row = server.rows().into_iter().find(|row| row.path == "a.md").unwrap();
        let row = put(&server, "a.md", row.seq, "3");
        let file = a.at("a.md");
        let report =
            a.run(just_before(&server, Method::Get, "a.md", move || fs::write(&file, "4").unwrap()), None);
        assert_eq!((report.stopped, report.work_left), (None, true));
        assert!(!a.sync(&server).work_left);
        assert_eq!((a.read("a.md"), row.deleted), (Some("3".into()), false));

        // 送ろうとするたびに、ほかの端末が先に変える
        a.write("b.md", "2");
        let other = server.clone();
        let before = move |request: &Request| {
            if request.method == Method::Put && request.target.ends_with("b.md") {
                let row = other.rows().into_iter().find(|row| row.path == "b.md").unwrap();
                let row = if row.deleted { put(&other, "b.md", row.seq, "from b") } else { row };
                Remote::new(other.clone()).delete(&[("b.md".into(), row.seq)]).remove(0).unwrap();
            }
            None
        };
        let report = a.run(Meddler { server: server.clone(), before }, None);
        assert_eq!((report.stopped, report.work_left), (None, true));
        assert!(!a.sync(&server).work_left);
        assert_eq!(server.body("b.md"), Some(b"2".to_vec()));
    }

    /// 記録だけが残ると、次の回に、戻ったファイルを新しい変更として送るか、削除を送ってしまう。
    #[cfg(unix)]
    #[test]
    fn a_change_that_may_not_last_is_not_recorded() {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
        let before = a.record().files;
        b.write("a.md", "from b");
        b.write("new.md", "new");
        b.sync_all(&server);
        flushed::fail_at(Some(a.places.folder.clone()));
        assert!(matches!(a.sync(&server).stopped, Some(Stopped::Disk(_))));
        assert_eq!(a.record().files, before);
        a.write("b.md", "from a");
        a.write("mine.md", "mine");
        assert!(matches!(a.sync(&server).stopped, Some(Stopped::Disk(_))));
        assert_eq!(a.record().files, before);
        flushed::fail_at(None);
        a.sync_all(&server);
        b.sync_all(&server);
        let all = [("a.md", "from b"), ("b.md", "from a"), ("mine.md", "mine"), ("new.md", "new")];
        assert_eq!((a.files(), b.files()), (map(&all), map(&all)));

        // 送る前の印が残らないかもしれないなら、送らない
        flushed::fail_at(a.places.record.parent().map(Path::to_owned));
        a.write("a.md", "2");
        a.delete("b.md");
        assert!(matches!(a.sync(&server).stopped, Some(Stopped::Disk(_))));
        flushed::fail_at(None);
        assert_eq!((server.body("a.md"), server.body("b.md").is_some()), (Some(b"from b".to_vec()), true));
    }

    #[cfg(unix)]
    #[test]
    fn waits_for_every_folder_it_touched() {
        let (server, a, b) = pair(&[("a.md", "a"), ("old/b.md", "b"), ("c.md", "c")]);
        let of = |device: &Device, paths: &[&str]| {
            let folders = flushed::take();
            for path in paths {
                assert!(folders.contains(&device.at(path)), "{path} {folders:?}");
            }
            folders
        };
        flushed::take();
        // 人が作ったフォルダも、送った後の記録が頼る
        b.write("x/y/new.md", "new");
        b.delete("old/b.md");
        b.sync_all(&server);
        of(&b, &["", "x", "x/y"]);
        a.sync_all(&server);
        let folders = of(&a, &["", "x", "x/y", "old"]);
        assert!(folders.contains(&a.places.removed.join("old")), "{folders:?}");
        assert!(folders.contains(&a.places.removed), "{folders:?}");
    }

    #[test]
    fn a_name_that_is_a_folder_here_is_skipped() {
        let (server, _, b) = pair(&[("a.md", "one")]);
        // 大文字と小文字を区別するディスクでも、同じ名前とみなす
        fs::create_dir(b.at("Folder.md")).unwrap();
        b.write("file.md", "");
        put(&server, "folder.md", 0, "x");
        put(&server, "file.md/b.md", 0, "y");
        put(&server, "z.md", 0, "z");
        for _ in 0..2 {
            let report = b.sync(&server);
            assert_eq!((report.stopped, report.skipped), (None, bad_names(&["file.md/b.md", "folder.md"])));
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

    /// 送った要求を `log` に入れる。
    fn logging(server: &FakeServer, method: Method, log: &Arc<Mutex<Vec<String>>>) -> impl Transport {
        let seen = log.clone();
        let before = move |request: &Request| {
            if request.method == method {
                seen.lock().unwrap().push(request.target.replace("/v1/files/", ""));
            }
            None
        };
        Meddler { server: server.clone(), before }
    }

    /// いっぱいで断られても、入るものは送る。断られたものは、中身か使用量か、使う人が変えるまで、送り直さない。
    #[test]
    fn what_a_full_server_refused_is_not_sent_again_and_again() {
        let (server, a, _) = pair(&[("a.md", "0123456789"), ("b.md", "b")]);
        server.leave_room(Some(3));
        // 1 つ目のまとまりは、すべて入らない
        let large: Vec<_> = (0..GROUP_FILES).map(|n| format!("large{n}.md")).collect();
        large.iter().for_each(|path| a.write(path, &format!("a large note {path}")));
        a.write("z.md", "z");
        let log = Arc::new(Mutex::new(Vec::new()));
        let sent = || {
            let report = a.run(logging(&server, Method::Put, &log), None);
            assert_eq!(report.stopped, Some(Stopped::Full));
            std::mem::take(&mut *log.lock().unwrap())
        };
        assert_eq!(sent().len(), large.len() + 1);
        assert_eq!(server.body("z.md"), Some("z".into()));
        for _ in 0..2 {
            assert_eq!(sent(), [""; 0]);
        }
        // 中身を変えたものだけ、また送ってみる
        a.write("large0.md", "another large note");
        assert_eq!(sent(), ["large0.md"]);
        // 使用量が増えても送らない。減れば、次の回に、すべて送ってみる
        a.write("b.md", "bb");
        assert_eq!(sent(), ["b.md"]);
        a.write("a.md", "");
        assert_eq!(sent(), ["a.md"]);
        assert_eq!(sent().len(), large.len());
        assert_eq!(sent(), [""; 0]);
        assert_eq!(a.read("large0.md"), Some("another large note".into()));
        // 使う人が頼めば、送ってみる
        a.refused.take();
        assert_eq!(sent().len(), large.len());
        server.leave_room(None);
        a.sync_all(&server);
        assert_eq!(live(&server), a.files());
    }

    /// 答えのないものもあれば、いっぱいなだけではなく、まだ送るものがある。
    #[test]
    fn a_full_server_does_not_hide_that_work_is_left() {
        for fails in [false, true] {
            let (server, a, _) = pair(&[("c.md", "c")]);
            server.leave_room(Some(3));
            for path in ["a.md", "y.md"] {
                a.write(path, "a large note");
            }
            a.write("b.md", "b");
            let other = server.clone();
            let fail = move || other.fail_next(usize::from(fails));
            let report = a.run(just_before(&server, Method::Put, "b.md", fail), None);
            assert_eq!((report.stopped, report.work_left), (Some(Stopped::Full), fails));
        }
    }

    /// 断られたものがあっても、中身が届いた移動は終える。届いていないものの前の名前は、残す。
    #[test]
    fn moves_that_arrived_are_finished_on_a_full_server() {
        let (server, a, b) = pair(&[("small.md", "s"), ("large.md", OLD_TEXT), ("c.md", "c")]);
        server.leave_room(Some(3));
        fs::rename(a.at("small.md"), a.at("moved small.md")).unwrap();
        fs::rename(a.at("large.md"), a.at("moved large.md")).unwrap();
        for _ in 0..2 {
            assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
            let want = [("moved small.md", "s"), ("large.md", OLD_TEXT), ("c.md", "c")];
            assert_eq!(live(&server), map(&want));
        }
        a.sync_now(&server);
        server.leave_room(None);
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((live(&server), b.files()), (a.files(), a.files()));
    }

    /// 移したファイルを新しい名前で送れなければ、ほかの端末には、前の名前のまま残す。
    #[test]
    fn a_folder_moved_while_the_server_is_full_stays_on_the_other_devices() {
        let files = [("in/a.md", "a"), ("in/p.png", "p"), ("old.md", "old"), ("c.md", "c"), ("d.md", "d")];
        let (server, a, b) = pair(&files);
        server.leave_room(Some(0));
        fs::rename(a.at("in"), a.at("out")).unwrap();
        a.delete("old.md");
        for _ in 0..2 {
            assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
            b.sync_all(&server);
            assert_eq!(b.read("in/a.md"), Some("a".into()));
            // 移していないものは、いっぱいでも消せる
            assert_eq!(b.read("old.md"), None);
            // 本文の増えない画像は、上限を超えるまでは入る
            assert_eq!(b.read("out/p.png"), Some("p".into()));
        }
        server.leave_room(None);
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), a.files());
        assert_eq!(b.files(), map(&[("out/a.md", "a"), ("out/p.png", "p"), ("c.md", "c"), ("d.md", "d")]));
    }

    /// 送れたかが分からないうちも、前の名前を消さない。
    #[test]
    fn the_old_name_is_deleted_only_after_the_new_one_has_arrived() {
        for arrives in [false, true] {
            for kill in [false, true] {
                let (server, a, b) = pair(&[("a.md", "text"), ("b.md", "b"), ("c.md", "c")]);
                fs::rename(a.at("a.md"), a.at("new.md")).unwrap();
                lose(&server, &a, Method::Put, arrives, kill);
                b.sync_all(&server);
                assert_eq!(b.read("a.md"), Some("text".into()), "{arrives} {kill}");
                a.sync_all(&server);
                b.sync_all(&server);
                assert_eq!(b.files(), map(&[("new.md", "text"), ("b.md", "b"), ("c.md", "c")]));
                assert_eq!(a.files(), b.files());
            }
        }
    }

    /// サーバーの、消していないファイル。
    fn live(server: &FakeServer) -> BTreeMap<String, String> {
        let rows = server.rows().into_iter().filter(|row| !row.deleted);
        let text = |path: &str| String::from_utf8(server.body(path).unwrap()).unwrap();
        rows.map(|row| (row.path.clone(), text(&row.path))).collect()
    }

    const OLD_TEXT: &str = "a long old text";

    /// 前の文章を新しい名前で送れなければ、前の名前を使い直したファイルでも、上書きしない。
    #[test]
    fn a_reused_name_waits_until_its_old_text_has_arrived() {
        for full in [true, false] {
            let before = map(&[("todo.md", OLD_TEXT), ("c.md", "c")]);
            let (server, a, b) = pair(&[("todo.md", OLD_TEXT), ("c.md", "c")]);
            fs::rename(a.at("todo.md"), a.at("todo-old.md")).unwrap();
            a.write("todo.md", "new");
            if full {
                server.leave_room(Some(0));
                for _ in 0..3 {
                    assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
                    b.sync_all(&server);
                    assert_eq!(
                        (live(&server), b.files(), b.removed()),
                        (before.clone(), before.clone(), map(&[]))
                    );
                }
                server.leave_room(None);
            }
            // 1 回で、すべて届く
            a.sync_all(&server);
            b.sync_all(&server);
            assert_eq!(b.files(), map(&[("todo.md", "new"), ("todo-old.md", OLD_TEXT), ("c.md", "c")]));
            assert_eq!((live(&server), b.removed()), (b.files(), map(&[])));
        }
    }

    #[test]
    fn a_chain_of_new_names_is_sent_from_its_end() {
        for full in [true, false] {
            let files = [("a.md", "a"), ("b.md", OLD_TEXT), ("d.md", "d")];
            let (server, a, b) = pair(&files);
            fs::rename(a.at("b.md"), a.at("c.md")).unwrap();
            fs::rename(a.at("a.md"), a.at("b.md")).unwrap();
            if full {
                server.leave_room(Some(0));
                for _ in 0..3 {
                    assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
                    b.sync_all(&server);
                    assert_eq!((live(&server), b.files(), b.removed()), (map(&files), map(&files), map(&[])));
                }
                server.leave_room(None);
            }
            a.sync_all(&server);
            b.sync_all(&server);
            assert_eq!(b.files(), map(&[("b.md", "a"), ("c.md", OLD_TEXT), ("d.md", "d")]));
            assert_eq!(live(&server), b.files());
            assert_eq!(b.removed().into_values().collect::<Vec<_>>(), ["a"]);
        }
    }

    /// 互いに待ち合うものは、大きくなるほうから送る。入らなければ、どれも変えない。
    #[test]
    fn swapped_names_do_not_wait_for_each_other_forever() {
        let swapped = [("a.md", "b"), ("b.md", OLD_TEXT), ("c.md", "33"), ("d.md", "1"), ("e.md", "22")];
        for full in [true, false] {
            let files = [("a.md", OLD_TEXT), ("b.md", "b"), ("c.md", "1"), ("d.md", "22"), ("e.md", "33")];
            let (server, a, b) = pair(&files);
            // 2 つの入れ替えと、3 つの輪
            swapped.iter().for_each(|(path, text)| a.write(path, text));
            if full {
                server.leave_room(Some(0));
                for _ in 0..3 {
                    assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
                    b.sync_all(&server);
                    let texts = |files: BTreeMap<_, _>| files.into_values().collect::<BTreeSet<String>>();
                    assert_eq!(texts(live(&server)), texts(map(&files)));
                    assert_eq!((texts(b.files()), b.removed()), (texts(map(&files)), map(&[])));
                }
                server.leave_room(None);
            }
            a.sync_all(&server);
            b.sync_all(&server);
            assert_eq!((live(&server), b.files()), (map(&swapped), map(&swapped)));
            assert_eq!(b.removed(), map(&[]));
        }
    }

    /// 途中まで入って、残りが入らないと、上書きした文章がなくなる。どれだけ空いていても、そうしない。
    #[test]
    fn a_circle_of_names_loses_nothing_for_any_room() {
        let texts = ["1", "4444", "7777777"];
        for (step, room) in (1..3).flat_map(|step| (0..8).map(move |room| (step, room))) {
            let names = ["a.md", "b.md", "c.md"];
            let (server, a, b) = pair(&[(names[0], texts[0]), (names[1], texts[1]), (names[2], texts[2])]);
            (0..3).for_each(|n| a.write(names[n], texts[(n + step) % 3]));
            server.leave_room(Some(room));
            a.sync(&server);
            b.sync_all(&server);
            let on_b: BTreeSet<_> = b.files().into_values().collect();
            assert!(texts.iter().all(|text| on_b.contains(*text)), "{step} {room} {on_b:?}");
        }
    }

    /// ほかの端末が消した名前には、なくなる中身がない。そこへ先に送り、入れ替えとはみなさない。
    #[test]
    fn a_name_deleted_elsewhere_is_not_part_of_a_circle() {
        let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "two"), ("c.md", "c")]);
        b.delete("a.md");
        b.sync_all(&server);
        server.leave_room(Some(0));
        a.write("a.md", "two");
        a.write("b.md", "one");
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
        assert_eq!(live(&server), map(&[("b.md", "two"), ("c.md", "c")]));
        server.leave_room(None);
        a.sync_all(&server);
        assert_eq!(live(&server), a.files());
    }

    /// 受け取っただけで、手元の文章に置き換えると決めた中身も、別の名前で届くまでは残す。
    #[test]
    fn a_heading_kept_under_another_name_waits_before_it_is_replaced() {
        const DAILY: &str = "daily/2026-12-28.md";
        const OPENED: &str = "# 2026-12-28\n\n";
        let (server, a, b) = pair(&[]);
        b.write(DAILY, OPENED);
        b.sync_all(&server);
        a.write("copy.md", OPENED);
        a.write(DAILY, "short");
        server.leave_room(Some(0));
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
        assert_eq!(live(&server), map(&[(DAILY, OPENED)]));
        server.leave_room(None);
        a.sync_all(&server);
        assert_eq!(live(&server), a.files());
    }

    /// 送れなかったものを待つのは、待ち合っているのとは違う。いっぱいでなくても、上書きしない。
    #[test]
    fn a_refused_new_name_is_not_a_circle() {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", OLD_TEXT)]);
        fs::rename(a.at("b.md"), a.at("c.md")).unwrap();
        fs::rename(a.at("a.md"), a.at("b.md")).unwrap();
        a.run(answering(&server, Method::Put, "c.md", 400, r#"{"error":"bad-path"}"#), None);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("a.md", "a"), ("b.md", OLD_TEXT)]));
    }

    /// `method` の、`after` 件より後の要求から、つながらない。
    fn cut_after(server: &FakeServer, method: Method, after: usize) -> impl Transport {
        let (other, count) = (server.clone(), AtomicUsize::new(0));
        let before = move |request: &Request| {
            if request.method == method && count.fetch_add(1, Ordering::Relaxed) == after {
                other.fail_next(usize::MAX);
            }
            None
        };
        Meddler { server: server.clone(), before }
    }

    fn numbered(count: usize) -> Vec<(String, String)> {
        (0..count).map(|n| (format!("{n}.md"), format!("text {n}"))).collect()
    }

    fn move_all(device: &Device, files: &[(&str, &str)], folder: &str) {
        fs::create_dir(device.at(folder)).unwrap();
        for (path, _) in files {
            fs::rename(device.at(path), device.at(folder).join(path)).unwrap();
        }
    }

    /// 移しただけなら、文章は手元にある。尋ねず、途中で切れても、自分で続ける。
    #[test]
    fn moving_every_note_is_not_losing_them() {
        for (count, cut) in [(2, None), (12, None), (12, Some(0)), (12, Some(5)), (150, Some(120))] {
            let files = numbered(count);
            let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
            let (server, a, b) = pair(&files);
            move_all(&a, &files, "sub");
            if let Some(after) = cut {
                let report = a.run(cut_after(&server, Method::Put, after), None);
                server.fail_next(0);
                assert_eq!(report.stopped, Some(Stopped::Offline), "{count} {cut:?}");
                b.write("from-b.md", "b");
                b.sync_all(&server);
                assert!(files.iter().all(|(_, text)| b.files().values().any(|found| found == text)));
            }
            a.sync_all(&server);
            b.sync_all(&server);
            assert_eq!(a.read("from-b.md"), cut.map(|_| "b".into()));
            assert_eq!(a.files().len(), count + usize::from(cut.is_some()));
            assert_eq!((b.files(), live(&server)), (a.files(), a.files()));
        }
    }

    #[test]
    fn moving_every_note_while_the_server_is_full_does_not_stop_receiving() {
        let files = numbered(12);
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, b) = pair(&files);
        move_all(&a, &files, "sub");
        b.write("from-b.md", "b");
        b.sync_all(&server);
        server.leave_room(Some(0));
        for _ in 0..2 {
            assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
            assert_eq!(a.read("from-b.md"), Some("b".into()));
            b.sync_all(&server);
            assert_eq!((b.files().len(), b.removed().len()), (13, 0));
        }
        server.leave_room(None);
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), a.files());
    }

    /// 移したものは尋ねない。答えた後に移しても、答えは使える。
    #[test]
    fn asks_only_about_notes_that_were_not_moved() {
        let files = numbered(16);
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, _) = pair(&files);
        files[..10].iter().for_each(|(path, _)| a.delete(path));
        move_all(&a, &files[10..13], "sub");
        let report = a.run(only_looks(&server), None);
        assert_eq!((report.stopped, &report.gone), (Some(Stopped::ManyGone(10)), &keys(0..10)));
        fs::rename(a.at("13.md"), a.at("sub/13.md")).unwrap();
        a.run(server.clone(), Some(Answer::DeleteEverywhere(report.gone)));
        assert_eq!((live(&server), a.files().len()), (a.files(), 6));

        // 半分に届くかも、移したものを除いて数える
        let (server, a, _) = pair(&files);
        files[..9].iter().for_each(|(path, _)| a.delete(path));
        move_all(&a, &files[9..], "sub");
        a.sync_all(&server);
        assert_eq!(live(&server), a.files());
    }

    /// 同期しない場所に移したものは、ほかの端末からは消えてしまう。
    #[test]
    fn notes_moved_where_sync_does_not_look_count_as_gone() {
        let files = numbered(12);
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        for (folder, windows) in [(".old", false), ("a:b", true)] {
            let (server, mut a, _) = pair(&files);
            a.places.windows = windows;
            move_all(&a, &files, folder);
            let report = a.run(only_looks(&server), None);
            assert_eq!((report.stopped, report.gone), (Some(Stopped::ManyGone(12)), keys(0..12)));
        }
    }

    /// 残った 1 件で、同じ中身のすべてを、移したことにはしない。
    #[test]
    fn one_file_left_accounts_for_only_one_that_is_gone() {
        for text in ["", "same"] {
            let files = numbered(21);
            let files: Vec<_> = files.iter().map(|(path, _)| (&**path, text)).collect();
            let (server, a, b) = pair(&files);
            files[..20].iter().for_each(|(path, _)| a.delete(path));
            let report = a.run(only_looks(&server), None);
            assert_eq!((report.stopped, report.gone.len()), (Some(Stopped::ManyGone(19)), 19));

            let agreed = a.run(server.clone(), Some(Answer::DeleteEverywhere(report.gone)));
            assert_eq!(agreed.stopped, None);
            b.sync_all(&server);
            assert_eq!(b.files(), map(&[("20.md", text)]));
        }
        // サーバーから戻すと答えたら、移したとみなしたものも、消さずに戻す
        let files = numbered(21);
        let files: Vec<_> = files.iter().map(|(path, _)| (&**path, "same")).collect();
        let (server, a, _) = pair(&files);
        files[..20].iter().for_each(|(path, _)| a.delete(path));
        assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
        assert_eq!((a.files(), live(&server)), (map(&files), map(&files)));
    }

    /// `folder` の 12 件の、パスと文章。
    fn twelve(folder: &str) -> BTreeMap<String, String> {
        (0..12).map(|n| (format!("{folder}/{n}.md"), format!("text {n}"))).collect()
    }

    /// `folders` のそれぞれに、同じ 12 件がある 2 台。
    fn pair_of_folders(folders: &[&str]) -> (FakeServer, Device, Device) {
        let files: Vec<_> = folders.iter().flat_map(|folder| twelve(folder)).collect();
        pair(&files.iter().map(|(path, text)| (&**path, &**text)).collect::<Vec<_>>())
    }

    /// 移した先のファイルを、ほかの端末が消していれば、移した文章も残らない。消す前に尋ねる。
    #[test]
    fn a_folder_moved_onto_one_deleted_elsewhere_is_asked_about() {
        for deletes in [true, false] {
            let (server, a, b) = pair_of_folders(&["in"]);
            twelve("out").iter().for_each(|(path, text)| b.write(path, text));
            b.sync_all(&server);
            fs::remove_dir_all(b.at("out")).unwrap();
            assert_eq!(b.sync_all(&server).stopped, None);
            fs::rename(a.at("in"), a.at("out")).unwrap();
            let gone: BTreeSet<String> = twelve("in").into_keys().collect();
            for _ in 0..2 {
                let report = a.sync(&server);
                assert_eq!((report.stopped, &report.gone), (Some(Stopped::ManyGone(12)), &gone));
                assert_eq!((a.files(), a.removed(), live(&server)), (twelve("out"), map(&[]), twelve("in")));
            }
            let answer = if deletes { Answer::DeleteEverywhere(gone) } else { Answer::RestoreFromServer };
            assert_eq!(a.run(server.clone(), Some(answer)).stopped, None);
            a.sync_all(&server);
            b.sync_all(&server);
            let left = if deletes { map(&[]) } else { twelve("in") };
            assert_eq!((a.files(), b.files(), live(&server)), (left.clone(), left.clone(), left));
            assert_eq!((a.removed().len(), b.removed().len()), (12, if deletes { 12 } else { 0 }));
        }
    }

    /// 2 台が、同じ中身の別々のほうを消した。
    #[test]
    fn two_copies_deleted_on_two_devices_are_asked_about() {
        let (server, a, b) = pair_of_folders(&["in", "bak"]);
        fs::remove_dir_all(a.at("in")).unwrap();
        fs::remove_dir_all(b.at("bak")).unwrap();
        // 同じ中身が残っていて、サーバーにもある
        assert_eq!(b.sync(&server).stopped, None);
        assert_eq!(live(&server), twelve("in"));
        assert_eq!(a.sync(&server).stopped, Some(Stopped::ManyGone(12)));
        assert_eq!((a.files(), a.removed(), live(&server)), (twelve("bak"), map(&[]), twelve("in")));
    }

    /// 残っているファイルが、ほかの端末の新しい中身に置き換わるなら、消したものは残らない。
    #[test]
    fn a_copy_about_to_be_replaced_does_not_account_for_one_that_is_gone() {
        let (server, a, b) = pair_of_folders(&["in", "bak"]);
        twelve("bak").iter().for_each(|(path, text)| b.write(path, &format!("{text} more")));
        b.sync_all(&server);
        let before = live(&server);
        fs::remove_dir_all(a.at("in")).unwrap();
        assert_eq!(a.sync(&server).stopped, Some(Stopped::ManyGone(12)));
        assert_eq!((a.files(), live(&server)), (twelve("bak"), before));

        // 少なければ、いつもの削除と同じように、待たずに送る
        let (server, a, b) = pair(&[("x.md", "x"), ("copy.md", "x"), ("c.md", "c")]);
        b.write("copy.md", "new");
        b.sync_all(&server);
        a.delete("x.md");
        assert_eq!(a.sync(&server).stopped, None);
        assert_eq!(live(&server), map(&[("copy.md", "new"), ("c.md", "c")]));
    }

    /// 移した先の名前を、ほかの端末が使っていた。その中身を受け取れず、控えを送れない間は、
    /// 前の名前を消さず、上書きもしない。
    #[test]
    fn old_names_stay_until_a_conflict_has_been_downloaded() {
        let (server, a, b) = pair_of_folders(&["in"]);
        twelve("out").iter().for_each(|(path, text)| b.write(path, &format!("{text} from b")));
        b.sync_all(&server);
        let before = live(&server);
        fs::rename(a.at("in"), a.at("out")).unwrap();
        a.write("in/0.md", "new");
        let other = server.clone();
        let before_each = move |request: &Request| {
            if request.method == Method::Get && request.target.starts_with("/v1/files/") {
                other.fail_next(1);
            }
            None
        };
        let report = a.run(Meddler { server: server.clone(), before: before_each }, None);
        assert_eq!(report.stopped, Some(Stopped::Offline));
        b.sync_all(&server);
        assert_eq!((live(&server), b.files(), b.removed()), (before.clone(), before, map(&[])));

        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((a.files().len(), b.files(), live(&server)), (25, a.files(), a.files()));
        let texts: BTreeSet<_> = b.files().into_values().collect();
        assert!(twelve("in").values().all(|text| texts.contains(text)));
    }

    /// 尋ねたとおりに答えれば、終わる。ほかの端末の変更で、尋ねるものが入れ替わり続けない。
    #[test]
    fn one_answer_ends_the_question() {
        let note = |folder: &str, n: usize| (format!("{folder}/{n:04}.md"), format!("text {n}"));
        let files: Vec<_> = (1..=40).map(|n| note("in", n)).chain((1..=10).map(|n| note("bak", n))).collect();
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, b) = pair(&files);
        b.delete("bak/0001.md");
        b.write("in/0040.md", "edited");
        b.write("news.md", "news");
        b.sync_all(&server);
        fs::remove_dir_all(a.at("in")).unwrap();
        let (before, there) = (a.files(), live(&server));
        let asked = a.run(only_looks(&server), None);
        assert_eq!((asked.stopped, asked.gone.len()), (Some(Stopped::ManyGone(30)), 30));
        assert_eq!((a.files(), a.removed(), live(&server)), (before, map(&[]), there));

        let report = a.run(server.clone(), Some(Answer::DeleteEverywhere(asked.gone)));
        assert_eq!(report.stopped, None);
        let mut left: BTreeMap<_, _> = (2..=10).map(|n| note("bak", n)).collect();
        left.extend(map(&[("in/0040.md", "edited"), ("news.md", "news")]));
        b.sync_all(&server);
        assert_eq!((a.files(), b.files(), live(&server)), (left.clone(), left.clone(), left));
    }

    /// フォルダごとなくなったのに、1 件をほかの端末が変えていただけで、残りを尋ねずに消さない。
    #[test]
    fn a_note_changed_or_deleted_elsewhere_still_counts_as_missing_here() {
        for deleted in [false, true] {
            let files = [("a.md", "a"), ("b.md", "b"), ("c.md", "c")];
            let (server, a, b) = pair(&files);
            if deleted {
                b.delete("a.md")
            } else {
                b.write("a.md", "new")
            }
            b.sync_all(&server);
            files.iter().for_each(|(path, _)| a.delete(path));
            let asked = a.run(only_looks(&server), None);
            assert_eq!(asked.stopped, Some(Stopped::ManyGone(2)));
            assert_eq!(asked.gone, ["b.md", "c.md"].map(String::from).into());
            assert_eq!(a.run(server.clone(), Some(Answer::DeleteEverywhere(asked.gone))).stopped, None);
            assert_eq!(live(&server), if deleted { map(&[]) } else { map(&[("a.md", "new")]) });
        }
    }

    /// 答えないまま何度調べても、尋ねるものは変わらない。
    #[test]
    fn asks_the_same_until_it_is_answered() {
        for deleted in [false, true] {
            let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
            if deleted {
                b.delete("a.md")
            } else {
                b.write("a.md", "new")
            }
            b.sync_all(&server);
            ["a.md", "b.md"].into_iter().for_each(|path| a.delete(path));
            for _ in 0..3 {
                let asked = a.run(only_looks(&server), None);
                assert_eq!((asked.stopped, asked.gone), (Some(Stopped::ManyGone(1)), ["b.md".into()].into()));
            }
        }
    }

    /// つながらない間は、何がなくなるか分からないので、尋ねず、答えも使わずに返す。
    #[test]
    fn asks_about_missing_notes_once_it_is_online() {
        let files = numbered(12);
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        for restores in [false, true] {
            let (server, a, _) = pair(&files);
            files.iter().for_each(|(path, _)| a.delete(path));
            let offline = |answer: Option<Answer>, requests: usize| {
                let report = a.run(cut_after(&server, Method::Get, requests), answer);
                server.fail_next(0);
                assert_eq!(report.stopped, Some(Stopped::Offline));
                assert_eq!((report.gone, live(&server), a.files()), (keys(0..0), map(&files), map(&[])));
                report.answer
            };
            // サーバーの ID も、変更の一覧も受け取れない
            assert_eq!((offline(None, 0), offline(None, 1)), (None, None));
            let asked = a.sync(&server);
            assert_eq!((asked.stopped, &asked.gone), (Some(Stopped::ManyGone(12)), &keys(0..12)));
            let answer =
                if restores { Answer::RestoreFromServer } else { Answer::DeleteEverywhere(asked.gone) };
            for requests in [0, 1] {
                let unused = offline(Some(answer.clone()), requests);
                // 戻すと答えたことは、記録に入っている
                assert_eq!(unused, (!restores).then(|| answer.clone()));
            }
            let next = if restores { None } else { Some(answer) };
            let report = a.run(server.clone(), next);
            assert_eq!((report.stopped, report.answer), (None, None));
            let left = if restores { map(&files) } else { map(&[]) };
            assert_eq!((a.files(), live(&server)), (left.clone(), left));
        }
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

    /// 1970 年からの秒。
    fn at_second(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    impl Device {
        fn write_at(&self, path: &str, text: &str, time: SystemTime) {
            self.write(path, text);
            self.set_time(path, time);
        }

        fn set_time(&self, path: &str, time: SystemTime) {
            fs::File::options().write(true).open(self.at(path)).unwrap().set_modified(time).unwrap();
        }

        fn time(&self, path: &str) -> SystemTime {
            fs::metadata(self.at(path)).unwrap().modified().unwrap()
        }

        /// 一覧に並ぶ順のパス。
        fn listed(&self) -> Vec<String> {
            let notes = crate::store::list_notes(&self.places.folder).into_iter();
            let shown = |path: PathBuf| path.strip_prefix(&self.places.folder).unwrap().to_owned();
            notes.map(|(path, _)| shown(path).to_str().unwrap().to_owned()).collect()
        }
    }

    #[test]
    fn a_downloaded_file_keeps_its_time_of_change() {
        let (server, a, b) = (FakeServer::default(), Device::new(), Device::new());
        // ミリ秒までを送る
        let times = [3_000, 1_000, 2_000].map(|n| at_second(1_600_000_000 + n) + Duration::from_millis(123));
        for (path, time) in ["b.md", "daily/a.md", "c.png"].into_iter().zip(times) {
            a.write_at(path, path, time);
        }
        a.write_at("d.md", "d", at_second(1_600_002_500));
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(["b.md", "daily/a.md", "c.png"].map(|path| b.time(path)), times);
        assert_eq!(b.listed(), ["b.md", "d.md", "daily/a.md"]);

        // ある物を書き換えるときも、控えを残すときも
        a.write_at("daily/a.md", "edited", at_second(1_600_009_000));
        a.write_at("d.md", "from a", at_second(1_600_008_000));
        b.write("d.md", "from b");
        a.sync_all(&server);
        assert_eq!(b.sync_all(&server).conflicts.len(), 1);
        assert_eq!(
            (b.time("daily/a.md"), b.time("d.md")),
            (at_second(1_600_009_000), at_second(1_600_008_000))
        );
        // 日時が変わっただけでは、送らない
        let seq = last_seq(&server);
        b.sync_all(&server);
        assert_eq!(last_seq(&server), seq);
    }

    /// 日時がないか、未来なら、書いた時刻のままにする。
    #[test]
    fn a_strange_time_of_change_becomes_now() {
        let server = FakeServer::default();
        let now = SystemTime::now();
        let tomorrow = (now + Duration::from_secs(86_400)).duration_since(SystemTime::UNIX_EPOCH).unwrap();
        for (path, modified) in [
            ("old.md", 1_600_000_000_000),
            ("future.md", tomorrow.as_millis() as u64),
            ("far.md", (1 << 53) - 1),
        ] {
            let (hash, body) = (hash(path.as_bytes()), path.into());
            let upload = Upload { path: path.into(), base: 0, hash, modified: Some(modified), body };
            Remote::new(server.clone()).put(vec![upload]).remove(0).unwrap();
        }
        let is_now = |device: &Device, path: &str| {
            let time = device.time(path);
            time > now - Duration::from_secs(5) && time <= SystemTime::now()
        };
        let device = Device::new();
        device.sync_all(&server);
        assert_eq!(["old.md", "future.md", "far.md"].map(|path| is_now(&device, path)), [false, true, true]);
        // サーバーの行に、日時がないとき
        let device = Device::new();
        let edit = |text: String| text.replace("\"modified\"", "\"other\"");
        assert_eq!(device.run(Edited { server, edit }, None).stopped, None);
        assert_eq!(["old.md", "future.md", "far.md"].map(|path| is_now(&device, path)), [true, true, true]);
    }

    /// 1970 年より前の日時は送らず、サーバーが受け取った時刻になる。
    #[test]
    fn a_time_before_1970_is_not_sent() {
        let device = Device::new();
        device.write_at("a.md", "a", SystemTime::UNIX_EPOCH - Duration::from_secs(1_000));
        let server = FakeServer::default();
        device.sync_all(&server);
        assert!(server.rows()[0].modified.unwrap() > 1_767_225_600_000);
    }

    /// 受け取ったファイルは、書いたばかりでも古い日時を持つ。それでも、その後の変更を見落とさない。
    #[test]
    fn a_change_to_a_file_with_an_old_time_is_seen() {
        let old = at_second(1_600_000_000);
        let (server, a, b) = (FakeServer::default(), Device::new(), Device::new());
        a.write_at("a.md", "one", old);
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.time("a.md"), old);
        // すぐに、同じ長さの文章に変える。ほかの端末の、同じ日時で同じ長さのものも受け取る
        for (from, to, text) in [(&b, &a, "two"), (&a, &b, "six"), (&b, &a, "ten")] {
            from.write("a.md", text);
            from.sync_all(&server);
            assert_eq!(server.body("a.md"), Some(text.into()));
            to.sync_all(&server);
            assert_eq!(to.read("a.md").as_deref(), Some(text));
        }
        // 日時を元に戻す道具で変えても、分かる。Windows には、中身のほかに変わったことを知る方法がない
        #[cfg(unix)]
        for text in ["red", "sun"] {
            a.write_at("a.md", text, old);
            a.sync_all(&server);
            b.sync_all(&server);
            assert_eq!((server.body("a.md"), b.read("a.md").as_deref()), (Some(text.into()), Some(text)));
            assert_eq!(b.time("a.md"), old);
            b.sync_all(&server);
        }
    }

    /// 答えの中身を書き換えるサーバー。
    struct Edited<F> {
        server: FakeServer,
        edit: F,
    }

    impl<F: Fn(String) -> String + Send> Transport for Edited<F> {
        fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
            let edit = |request: &Request, reply: Response| match request.target.starts_with("/v1/changes") {
                true => {
                    let body = (self.edit)(String::from_utf8(reply.body).unwrap()).into_bytes();
                    Response { body, ..reply }
                }
                false => reply,
            };
            let answers = self.server.send(requests).into_iter().zip(requests);
            answers.map(|(answer, request)| answer.map(|reply| edit(request, reply))).collect()
        }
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
        /// 書いた後、消しても上書きしてもいない目印と、最後に書いた端末。どこかに残っていなければならない。
        alive: BTreeMap<String, usize>,
        /// 目印を消した端末ごとの、時刻（`steps` の数）、その端末のほかのファイルに残っていたか、消した後の、初めての文章。
        dropped: BTreeMap<String, BTreeMap<usize, (usize, bool, String)>>,
        /// 端末と目印ごとの、消した場所の `key`。
        dropped_from: BTreeMap<(usize, String), BTreeSet<String>>,
        /// どこかの端末で、1 度でも消した目印。
        ever_dropped: BTreeSet<String>,
        /// 端末ごとの、最後に終えた同期を始めた時刻。
        synced: [usize; 3],
        /// `seen[a][b]` より前に端末 b でしたことは、端末 a に届いている。
        seen: [[usize; 3]; 3],
        /// 今の同期が送り受けしたパス。
        touched: Vec<String>,
        /// 記録をなくしてから、まだ同期を終えていない端末。
        forgetful: BTreeSet<usize>,
        /// 端末が、サーバーから戻すと答えた `key`。その端末が同期を終えるまで。
        restoring: BTreeMap<usize, BTreeSet<String>>,
        /// フォルダになくても、`removed` にあればよい目印。
        put_away: BTreeSet<String>,
        /// 端末とパスの `key` ごとの、最後に人が書いた文章。今の文章と違えば、同期が書いたもの。
        typed: BTreeMap<(usize, String), String>,
        /// パスの `key` ごとの、今までに書いた文章。
        history: BTreeMap<String, Vec<String>>,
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
        fn new(seed: u64) -> Self {
            Self {
                seed,
                dice: Dice(seed),
                written: 0,
                alive: BTreeMap::new(),
                dropped: BTreeMap::new(),
                dropped_from: BTreeMap::new(),
                ever_dropped: BTreeSet::new(),
                synced: [0; 3],
                seen: [[0; 3]; 3],
                touched: Vec::new(),
                forgetful: BTreeSet::new(),
                restoring: BTreeMap::new(),
                put_away: BTreeSet::new(),
                typed: BTreeMap::new(),
                history: BTreeMap::new(),
                steps: Vec::new(),
            }
        }

        const PATHS: [&str; 6] = ["a.md", "が.md", "daily/a.md", "daily/2026-12-28.md", "深い/c.md", "p.png"];

        /// 端末 `name` で、`file` の文章を `text` にする前に呼ぶ。消すなら `text` は空。
        fn replace(&mut self, name: usize, folder: &Path, file: &str, text: &str) {
            let mut others = tree(folder);
            let before = others.remove(file).unwrap_or_default();
            let typed = self.typed.insert((name, key(file)), text.to_owned());
            // 前にもあった文章では、どちらのときのものを見たのか分からない
            let is_fresh = !self.history.get(&key(file)).is_some_and(|texts| texts.iter().any(|t| t == text));
            let after = if is_fresh { text } else { "" };
            let is_synced = !before.is_empty() && typed.as_ref() != Some(&before);
            for mark in marks(text).filter(|mark| !before.contains(mark)) {
                // 消えたのを見た後で戻したなら、残らなければならない
                if let Some(devices) = self.dropped.get_mut(mark) {
                    let is_unseen = |other: usize, time: usize, after: &str| {
                        time >= self.seen[name][other] && !(is_synced && after == before)
                    };
                    devices
                        .retain(|other, (time, _, after)| *other == name || is_unseen(*other, *time, after));
                }
            }
            for mark in marks(&before).filter(|mark| !text.contains(mark)) {
                // 控えにも残っているなら、なくしたことにはならない
                let has_other = others.values().any(|text| text.contains(mark));
                if !has_other {
                    self.alive.remove(mark);
                }
                let dropped =
                    self.dropped.entry(mark.into()).or_default().entry(name).or_insert((0, true, "".into()));
                self.ever_dropped.insert(mark.into());
                self.dropped_from.entry((name, mark.into())).or_default().insert(key(file));
                *dropped = (self.steps.len(), dropped.1 && has_other, after.to_owned());
            }
            for mark in marks(text) {
                self.alive.insert(mark.into(), name);
                self.put_away.remove(mark);
            }
            self.excuse_forgetful(name);
            let history = self.history.entry(key(file)).or_default();
            history.extend([before, text.to_owned()].into_iter().filter(|text| marks(text).next().is_some()));
            history.dedup();
        }

        /// 記録がなければ、消した後に戻したファイルと、ほかの端末で消えたファイルは、見分けられない。
        /// 同じ中身の削除が届けば `removed` に移すと決めてあるので、そこにあればよい。
        fn excuse_forgetful(&mut self, name: usize) {
            if self.forgetful.contains(&name) {
                let back = self.alive.iter().filter(|(_, owner)| **owner == name).map(|(mark, _)| mark);
                self.put_away.extend(back.filter(|mark| self.ever_dropped.contains(*mark)).cloned());
            }
        }

        /// 端末 `name` が、`from` の文章 `text` を、同じフォルダの中のほかの場所へ移した。元の場所からは消したことになる。
        fn move_out(&mut self, name: usize, from: &str, text: &str) {
            for mark in marks(text) {
                self.ever_dropped.insert(mark.into());
                self.dropped_from.entry((name, mark.into())).or_default().insert(key(from));
                let devices = self.dropped.entry(mark.into()).or_default();
                devices.entry(name).or_insert((0, true, "".into())).0 = self.steps.len();
            }
        }

        /// 端末 `name` が、`start` に始めた同期を終えた。
        fn finish(&mut self, name: usize, folder: &Path, start: usize) {
            self.forgetful.remove(&name);
            self.synced[name] = start;
            self.seen[name] = self.synced;
            let Some(restored) = self.restoring.remove(&name) else { return };
            let files: BTreeMap<_, _> =
                tree(folder).into_iter().map(|(path, text)| (key(&path), text)).collect();
            // 戻した文章は、この後に誰かが消すまで、残らなければならない
            for mark in
                files.iter().filter(|(key, _)| restored.contains(*key)).flat_map(|(_, text)| marks(text))
            {
                self.alive.insert(mark.into(), name);
                self.put_away.remove(mark);
                let Some(devices) = self.dropped.get_mut(mark) else { continue };
                // 消した場所のすべてに戻ったなら、この端末は消していない
                let from = self.dropped_from.entry((name, mark.into())).or_default();
                from.retain(|key| !files.get(key).is_some_and(|text| text.contains(mark)));
                if from.is_empty() {
                    devices.remove(&name);
                }
                // 前に消えたのは、控えなど、もう 1 つの場所のほう。それだけでは、なくなってよいことにならない
                for (other, (time, has_other, _)) in devices {
                    *has_other |= *other == name || *time < self.seen[name][*other];
                }
            }
        }

        /// ディスクが外れたときのように、すべてのファイルがなくなる。
        fn lose_all(&mut self, name: usize, folder: &Path) {
            for path in names(folder) {
                self.replace(name, folder, &path, "");
                fs::remove_file(folder.join(path)).unwrap();
            }
            self.steps.push(format!("  端末 {name}: すべてなくなる"));
        }

        /// なくなってもよいか。ほかの端末が消したか、2 台が、互いの残したほうを消したとき。
        fn may_be_lost(&self, mark: &str) -> bool {
            let owner = self.alive.get(mark);
            self.dropped.get(mark).is_some_and(|devices| {
                let from = |name: &usize| self.dropped_from.get(&(*name, mark.into())).into_iter().flatten();
                let places: BTreeSet<_> = devices.keys().flat_map(from).collect();
                devices.len() > 1 && places.len() > 1
                    || devices.iter().any(|(name, (_, has_other, _))| Some(name) != owner && !has_other)
            })
        }

        /// `path` を、前に書いた文章に戻す。
        fn put_back(&mut self, name: usize, folder: &Path, path: &str) {
            let files = names(folder);
            let old = files.iter().find(|found| key(found) == key(path));
            let file = folder.join(old.map_or(path, |old| old));
            let now = fs::read_to_string(&file).unwrap_or_default();
            let texts = self.history.get(&key(path)).into_iter().flatten().rev();
            let texts: Vec<String> = texts.filter(|text| **text != now).take(2).cloned().collect();
            let Some(text) = texts.get(self.dice.roll(texts.len().max(1))) else { return };
            self.replace(name, folder, old.map_or(path, |old| old), text);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
            self.steps.push(format!("  端末 {name}: 前の文章に戻す {path} {now:?} → {text:?}"));
        }

        /// 端末 `name` のフォルダで、1 つのことをする。
        fn act(&mut self, name: usize, folder: &Path) {
            let path = Self::PATHS[self.dice.roll(Self::PATHS.len())];
            self.act_on(name, folder, path);
        }

        /// 2 つか 3 つのファイルの中身を、順に送るか、入れ替える。空いた名前には、短い文章を書くことがある。
        fn shuffle(&mut self, name: usize, folder: &Path, files: &[String]) {
            let mut chosen: Vec<&String> = files.iter().filter(|path| path.ends_with(".md")).collect();
            while chosen.len() > 2 + usize::from(self.dice.one_in(3)) {
                chosen.remove(self.dice.roll(chosen.len()));
            }
            if chosen.len() < 2 {
                return;
            }
            let texts: Vec<String> =
                chosen.iter().map(|path| fs::read_to_string(folder.join(path)).unwrap()).collect();
            // 名前を変えたのと同じ
            for (path, text) in chosen.iter().zip(&texts) {
                self.move_out(name, path, text);
            }
            let way = self.dice.roll(3);
            let last = chosen.len() - 1;
            for (i, path) in chosen.iter().enumerate().skip(1) {
                fs::write(folder.join(path), &texts[i - 1]).unwrap();
            }
            if way == 0 {
                fs::write(folder.join(chosen[0]), &texts[last]).unwrap();
            } else {
                fs::write(folder.join(format!("{}.md", self.steps.len())), &texts[last]).unwrap();
                fs::remove_file(folder.join(chosen[0])).unwrap();
                if way == 1 {
                    self.written += 1;
                    let text = format!("<{}>", self.written);
                    self.replace(name, folder, chosen[0], &text);
                    fs::write(folder.join(chosen[0]), text).unwrap();
                }
            }
            self.steps.push(format!("  端末 {name}: 順に送る {way} {chosen:?} {texts:?}"));
        }

        /// どの端末でも同じ 1 つのフォルダを消すか、そこへほかのすべてを移すか写す。またはほかのすべてを消す。
        fn gather(&mut self, name: usize, folder: &Path, way: usize) {
            const TO: &str = "移動";
            let files: Vec<String> = names(folder).into_iter().collect();
            // 同期が書いている途中のファイルには触らない
            let files: Vec<&String> = files.iter().filter(|path| !path.ends_with("-tmp")).collect();
            let (inside, outside): (Vec<&String>, Vec<_>) = files.iter().partition(|path| parent(path) == TO);
            let drop_file = |person: &mut Person, path: &str| {
                person.replace(name, folder, path, "");
                fs::remove_file(folder.join(path)).unwrap();
            };
            if way == 0 {
                inside.iter().for_each(|path| drop_file(self, path));
            } else if way == 3 {
                outside.iter().for_each(|path| drop_file(self, path));
            } else {
                fs::create_dir_all(folder.join(TO)).unwrap();
                for path in outside {
                    let to = join(TO, file_name(path));
                    if names(folder).iter().any(|found| key(found) == key(&to)) {
                        continue;
                    }
                    let text = fs::read_to_string(folder.join(path)).unwrap();
                    self.replace(name, folder, &to, &text);
                    fs::write(folder.join(&to), text).unwrap();
                    if way == 1 {
                        drop_file(self, path);
                    }
                }
            }
            self.steps.push(format!(
                "  端末 {name}: {} {files:?}",
                ["移した先を消す", "移す", "写す", "元を消す"][way]
            ));
        }

        fn act_on(&mut self, name: usize, folder: &Path, path: &str) {
            let files: Vec<String> = names(folder).into_iter().collect();
            let old = files.iter().find(|found| key(found) == key(path));
            // フォルダの名前は、もうあるほうに合わせる
            let beside = files.iter().find(|found| key(parent(found)) == key(parent(path)));
            let new = folder.join(join(beside.map_or(parent(path), |found| parent(found)), file_name(path)));
            let some = files.get(self.dice.roll(files.len().max(1)));
            let read = |path: &String| fs::read_to_string(folder.join(path)).unwrap();
            if self.seed >= FULL && files.len() > 1 && self.dice.one_in(4) {
                return self.shuffle(name, folder, &files);
            }
            if self.seed >= FULL && self.dice.one_in(8) {
                let way = self.dice.roll(3);
                return self.gather(name, folder, way);
            }
            let step = match (self.dice.roll(22), some) {
                (20..=21, _) => {
                    let path = join(beside.map_or(parent(path), |found| parent(found)), file_name(path));
                    return self.put_back(name, folder, &path);
                }
                (0..=4, Some(path)) => {
                    let text = read(path);
                    self.replace(name, folder, path, "");
                    fs::remove_file(folder.join(path)).unwrap();
                    format!("消す {path} {text:?}")
                }
                (5..=6, Some(from)) if old.is_none() => {
                    fs::create_dir_all(new.parent().unwrap()).unwrap();
                    // 新しい場所のほうを、ほかの端末が消すこともある
                    self.move_out(name, from, &read(from));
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
                    let kept = if self.dice.one_in(3) { before.as_str() } else { "" };
                    let text = format!("{kept}{mark}");
                    self.replace(name, folder, old.map_or(path, |old| old), &text);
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

    /// 文章の中の目印。
    fn marks(text: &str) -> impl Iterator<Item = &str> {
        text.split_inclusive('>').filter_map(|part| part.find('<').map(|at| &part[at..]))
    }

    /// 要求が届かなかったり、答えだけがなくなったり、途中でフォルダが変わったり、アプリが終わったりする。
    /// 届かなかった要求が、後で届くこともある。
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
                    if self.odds > 0 && person.dice.one_in(self.odds) { person.dice.roll(8) } else { 8 };
                person.steps.push(format!("    {:?} {} {event}", request.method, request.target));
                let path = request.target.strip_prefix("/v1/files/").and_then(file_path);
                person.touched.extend(path.clone());
                let act = |person: &mut Person| match &path {
                    Some(path) => person.act_on(self.name, &self.folder, path),
                    None => person.act(self.name, &self.folder),
                };
                match event {
                    0 => self.server.fail_next(1),
                    1 => self.server.lose_next_reply(1),
                    2 => act(&mut person),
                    4 => std::panic::resume_unwind(Box::new("届く前に終わる")),
                    6 | 7 if request.method != Method::Get => self.server.hold_next(1, self.name),
                    _ => {}
                }
                let answer = self.server.send(std::slice::from_ref(request)).remove(0);
                match event {
                    3 => act(&mut person),
                    5 => std::panic::resume_unwind(Box::new("届いた後に終わる")),
                    7 => std::panic::resume_unwind(Box::new("途中にあるまま終わる")),
                    _ => {}
                }
                answer
            };
            requests.iter().map(one).collect()
        }
    }

    /// ここからの種では、読んで確かめてから書くまでの間にも、人がファイルを変える。
    const GAPS: u64 = 1_000_000;
    /// ここからの種では、サーバーの容量も、いっぱいになったり空いたりする。
    const FULL: u64 = 2_000_000;
    /// ここからの種では、たくさんなくなったことに、いつも「削除を反映する」と答える。
    const DELETES: u64 = 3_000_000;

    /// 端末が覚えている `key`。
    fn known_to(device: &Device) -> BTreeSet<String> {
        Record::load(&device.places.record)
            .map(|record| record.files.into_keys().collect())
            .unwrap_or_default()
    }

    /// 種 `seed` の手順を行い、すべての端末が同じになり、書いた文章が残っていることを確かめる。
    fn agree(seed: u64) {
        let person = Arc::new(Mutex::new(Person::new(seed)));
        let (server, devices) = (FakeServer::default(), [Device::new(), Device::new(), Device::new()]);
        // 要求の途中で終わらせると、鍵は、壊れた印が付いたままになる
        let person_now = || person.lock().unwrap_or_else(PoisonError::into_inner);
        let roll = |sides| person_now().dice.roll(sides);
        let log = |step: String| person_now().steps.push(step);
        let clock = Cell::new(NOW);
        let person_for_gap = person.clone();
        // `limit` 回聞かれたところでやめる。`kills` なら、アプリが終わる。終わったら None
        let sync_one = |name: usize, odds: usize, limit: usize, kills: bool| {
            let device = &devices[name];
            let (mut answer, mut answers) = (None, 0);
            let start = person_now().steps.len();
            person_now().touched.clear();
            let on_server = || -> BTreeSet<String> {
                let rows = server.rows().into_iter().filter(|row| !row.deleted);
                rows.map(|row| String::from_utf8(server.body(&row.path).unwrap()).unwrap()).collect()
            };
            let here = || -> BTreeSet<String> { device.files().into_values().collect() };
            let (texts_before, here_before) = (on_server(), here());
            loop {
                // たまに、同じ秒に 2 台で控えを作る
                if roll(4) > 0 {
                    clock.set(clock.get() + 1.second());
                }
                log(format!("端末 {name}: 同期 {answer:?} {odds} {limit} {kills}"));
                let asked = answer.is_some();
                let (live_before, known) = (live(&server), known_to(device));
                let files_before: BTreeSet<_> = device.files().keys().map(|path| key(path)).collect();
                let (person, folder) = (person.clone(), device.places.folder.clone());
                let transport = Chaos { server: server.clone(), person, name, folder, odds };
                let left = Cell::new(limit);
                let stop = || {
                    let is_over = left.replace(left.get().saturating_sub(1)) == 0;
                    if is_over && kills {
                        std::panic::resume_unwind(Box::new("書く間に終わる"))
                    }
                    is_over
                };
                let remote = Remote::new(transport);
                // 途中で終われば、断られたことも忘れる
                let mut refused = device.refused.take();
                let run = || {
                    let (answer, now) = (answer.clone(), clock.get());
                    sync(&device.places, &remote, &mut refused, "競合", "daily", answer, now, &hooks(&stop))
                };
                if seed >= GAPS && odds > 0 {
                    let (person, folder) = (person_for_gap.clone(), device.places.folder.clone());
                    gap::set(Some(Box::new(move || {
                        let mut person = person.lock().unwrap_or_else(PoisonError::into_inner);
                        if person.dice.one_in(3) {
                            let count = person.touched.len().max(1);
                            let which = person.dice.roll(count);
                            let path = person.touched.get(which).cloned().unwrap_or("a.md".into());
                            person.steps.push(format!("    書く直前 {path}"));
                            person.act_on(name, &folder, &path);
                        }
                    })));
                }
                let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
                gap::set(None);
                let report = match finished {
                    Ok(report) => report,
                    Err(cause) => match cause.downcast_ref::<&str>() {
                        Some(end) if end.ends_with("終わる") => {
                            log(format!("  → {end}"));
                            return None;
                        }
                        _ => std::panic::resume_unwind(cause),
                    },
                };
                log(format!("  → {report:?}"));
                device.refused.replace(refused);
                match report.stopped.clone() {
                    Some(Stopped::ManyGone(_)) => {
                        let gone = report.gone.clone();
                        let delete = Answer::DeleteEverywhere(report.gone);
                        // 何も変わらないなら、尋ねたとおりの 1 回の答えで終わる
                        answers += 1;
                        assert!(odds > 0 || answers == 1, "答えたのに、また尋ねた");
                        answer = Some(if seed >= DELETES || roll(2) == 0 {
                            delete
                        } else {
                            Answer::RestoreFromServer
                        });
                        if answer == Some(Answer::RestoreFromServer) {
                            // 前の削除も、もう一度受け取る
                            person_now().forgetful.insert(name);
                            person_now().restoring.entry(name).or_default().extend(gone);
                            person_now().excuse_forgetful(name);
                        }
                    }
                    stopped => {
                        if stopped.is_none() && !report.work_left {
                            person_now().finish(name, &device.places.folder, start);
                        }
                        // 尋ねない回に、この端末の削除で、サーバーからもこの端末からもなくなる文章は、尋ねる件数より少ない。
                        // ほかの端末に残る写しは、次の同期で外れるので、数に入れない
                        if seed >= FULL && odds == 0 && !asked {
                            let live_now = live(&server);
                            let mut texts: BTreeSet<_> = live_now.values().cloned().collect();
                            texts.extend(here());
                            let keys: BTreeSet<_> = live_now.keys().map(|path| key(path)).collect();
                            let lost = live_before.iter().map(|(path, text)| (key(path), text));
                            let lost: Vec<_> = lost
                                .filter(|(key, text)| !keys.contains(key) && !texts.contains(*text))
                                .collect();
                            assert!(lost.iter().all(|(key, _)| !files_before.contains(key)), "{lost:?}");
                            let count = lost.iter().filter(|(key, _)| known.contains(key)).count();
                            assert_eq!(too_many(known.len(), count), None, "尋ねずに消えた {lost:?}");
                        }
                        // 何も起きない回では、手元に残した文章が、サーバーからなくなることはない
                        if seed >= FULL && odds == 0 && limit == usize::MAX {
                            let (texts_after, here_after) = (on_server(), here());
                            let is_kept = |text: &&String| {
                                texts_after.contains(*text)
                                    || !here_before.contains(*text)
                                    || !here_after.contains(*text)
                            };
                            assert_eq!(
                                texts_before.iter().find(|text| !is_kept(text)),
                                None,
                                "サーバーから消えた"
                            );
                        }
                        return Some(report);
                    }
                }
            }
        };
        // 空きができたと知って、どの端末でも「今すぐ同期」を押す
        let make_room = || {
            server.leave_room(None);
            devices.iter().for_each(|device| drop(device.refused.take()));
        };
        for _ in 0..60 {
            if roll(8) == 0 {
                log("途中にあった要求が届く".into());
                server.deliver_late();
            }
            if roll(30) == 0 {
                log("31 分が過ぎる".into());
                server.drop_held(|_| true);
                devices.iter().for_each(|device| device.wait(31));
            }
            if seed >= FULL && roll(5) == 0 {
                let room = (roll(3) > 0).then(|| roll(10) as u64);
                log(format!("容量の残り {room:?}"));
                server.leave_room(room);
            }
            let name = roll(devices.len());
            let folder = &devices[name].places.folder;
            if roll(30) == 0 {
                person_now().lose_all(name, folder);
                // 消すと答えて送った後に、つながらなくなるか終わって、もう一度尋ねることがある
                sync_one(name, 2, usize::MAX, false);
                sync_one(name, 0, usize::MAX, false);
                continue;
            }
            // たくさんのメモと、その一部の写しを、2 台が別々に片付ける
            if seed >= DELETES && roll(20) == 0 {
                let other = (name + 1) % devices.len();
                let set = |name: usize, path: &str, text: &str| {
                    let (mut person, folder) = (person_now(), &devices[name].places.folder);
                    // 大文字と小文字だけが違う名前になっていることもある
                    let old = names(folder).into_iter().find(|found| key(found) == key(path));
                    if text.is_empty() && old.is_none() {
                        return;
                    }
                    let path = old.as_deref().unwrap_or(path);
                    let file = folder.join(path);
                    person.replace(name, folder, path, text);
                    person.steps.push(format!("  端末 {name}: {path} → {text:?}"));
                    if text.is_empty() {
                        fs::remove_file(file).unwrap();
                    } else {
                        fs::create_dir_all(file.parent().unwrap()).unwrap();
                        fs::write(file, text).unwrap();
                    }
                };
                let mark = || {
                    let mut person = person_now();
                    person.written += 1;
                    format!("<{}>", person.written)
                };
                make_room();
                sync_one(other, 0, usize::MAX, false);
                let copies = 1 + roll(8);
                for n in 0..24 {
                    let text = mark();
                    set(other, &format!("多い/{n}.md"), &text);
                    if n < copies {
                        set(other, &format!("写し/{n}.md"), &text);
                    }
                }
                sync_one(other, 0, usize::MAX, false);
                sync_one(name, 0, usize::MAX, false);
                for _ in 0..=roll(3) {
                    set(other, &format!("写し/{}.md", roll(copies)), "");
                    set(other, &format!("多い/{}.md", roll(24)), &mark());
                }
                sync_one(other, 0, usize::MAX, false);
                (0..24).for_each(|n| set(name, &format!("多い/{n}.md"), ""));
                sync_one(name, [0, 0, 4][roll(3)], usize::MAX, false);
                continue;
            }
            // 2 台が、同じファイルを別々に片付ける
            if seed >= FULL && roll(12) == 0 {
                let other = (name + 1) % devices.len();
                let gather = |name: usize, way| person_now().gather(name, &devices[name].places.folder, way);
                sync_one(other, 0, usize::MAX, false);
                sync_one(name, 0, usize::MAX, false);
                gather(other, 2);
                sync_one(other, 0, usize::MAX, false);
                if roll(2) == 0 {
                    sync_one(name, 0, usize::MAX, false);
                }
                gather(other, [0, 0, 3, 1][roll(4)]);
                sync_one(other, 0, usize::MAX, false);
                gather(name, [1, 1, 3, 0][roll(4)]);
                sync_one(name, [0, 0, 4][roll(3)], usize::MAX, false);
                continue;
            }
            // 途中で終わった後は、送り受けしていたファイルを、すぐに戻すことが多い
            let undo = |report: Option<Report>| {
                let mut person = person_now();
                if report.is_some_and(|report| report.stopped.is_none()) || person.dice.one_in(4) {
                    return;
                }
                // 怪しいのは、最後のものと、途中まで書いたうちの 1 つ
                let written = |path: &&String| {
                    let text = fs::read_to_string(folder.join(path)).ok();
                    text.is_some() && person.typed.get(&(name, key(path))) != text.as_ref()
                };
                let written: Vec<String> = person.touched.iter().filter(written).cloned().collect();
                let one = person.dice.roll(written.len().max(1));
                let last = person.touched.last().cloned();
                if let Some(path) = written.get(one).filter(|_| person.dice.one_in(2)).cloned().or(last) {
                    person.put_back(name, folder, &path);
                }
            };
            match roll(20) {
                0..=9 => person_now().act(name, folder),
                10..=12 => drop(sync_one(name, 0, usize::MAX, false)),
                13..=16 => {
                    person_now().act(name, folder);
                    undo(sync_one(name, 4, usize::MAX, false));
                }
                17..=18 => undo(sync_one(name, 0, roll(30), roll(2) == 0)),
                _ => {
                    let _ = fs::remove_file(&devices[name].places.record);
                    log(format!("端末 {name}: 記録をなくす"));
                    // 送ったことも忘れるので、その後に遅れて届いたものは見分けられない
                    server.drop_held(|from| from == name);
                    let mut person = person_now();
                    person.forgetful.insert(name);
                    person.excuse_forgetful(name);
                }
            }
        }
        make_room();
        server.deliver_late();
        let mut seq = 0;
        for round in 0..3 {
            seq = last_seq(&server);
            for name in 0..devices.len() {
                let report = sync_one(name, 0, usize::MAX, false).unwrap();
                let left = (report.stopped, report.skipped, report.work_left);
                assert_eq!(left, (None, BTreeMap::new(), false), "{round} {name}");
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
        let person = person_now();
        let removed: Vec<_> = devices.iter().flat_map(|device| device.removed().into_values()).collect();
        let is_lost = |mark: &&String| {
            let is_put_away =
                person.put_away.contains(*mark) && removed.iter().any(|text| text.contains(*mark));
            !live.values().any(|(_, text)| text.contains(*mark)) && !person.may_be_lost(mark) && !is_put_away
        };
        assert_eq!(person.alive.keys().find(is_lost), None, "書いた文章がなくなった");
    }

    /// 乱数のテストの言い訳が、広すぎない。
    #[test]
    fn one_place_cleared_on_two_devices_is_no_excuse() {
        let lost = |second: &str| {
            let (mut person, folders) = (Person::new(0), [Device::new(), Device::new()]);
            for (name, device) in folders.iter().enumerate() {
                let folder = &device.places.folder;
                for path in ["a.md", "b.md"] {
                    person.replace(name, folder, path, "<1>");
                    fs::write(folder.join(path), "<1>").unwrap();
                }
            }
            for (name, path) in ["a.md", second].into_iter().enumerate() {
                person.replace(name, &folders[name].places.folder, path, "");
            }
            person.may_be_lost("<1>")
        };
        assert_eq!((lost("a.md"), lost("b.md")), (false, true));
    }

    fn agree_on_all(seeds: impl Iterator<Item = u64> + Clone + Send) {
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
        // 70 からは、めったに見つからない間違いを見つけた種。順に、戻したメモを遅れて届いた削除で消す（99、607、1277）、
        // `removed` へ移さずに消す、印を付ける前に送る、遅れて届いた文章で置き換える、
        // 調べたときの中身を覚える、途中まで書いたものを忘れる、
        // 済んだ印を消さない
        agree_on_all(
            (0..70)
                .chain([99, 607, 1277, 112, 369, 760, 2439, 6267, 343])
                .chain(GAPS..GAPS + 30)
                .chain(FULL..FULL + 30)
                // 移した先が消えたのに尋ねない
                .chain([FULL + 105])
                .chain(DELETES..DELETES + 12),
        );
    }

    /// 種を増やして、手元で確かめる。`MEMORIS_SYNC_SEEDS=1000..6000`。
    #[test]
    #[ignore = "時間がかかる"]
    fn three_devices_agree_on_more_seeds() {
        let range = std::env::var("MEMORIS_SYNC_SEEDS").unwrap_or("1000..6000".into());
        let (from, to) = range.split_once("..").unwrap();
        agree_on_all(from.parse().unwrap()..to.parse().unwrap());
    }

    /// 読んで確かめてから、名前を変えるまでの間の変更も、上書きしたり外したりしない。
    #[test]
    fn a_change_just_before_writing_is_kept() {
        // 前の中身、手元の中身、ほかの端末の中身。空ならファイルがない
        let ways = [("a", "a", "b"), ("a", "mine", "b"), ("a", "a", ""), ("", "", "b"), ("a", "mine!", "b")];
        for kind in ["a.md", "a.png"] {
            for (before, ours, theirs) in ways {
                let (server, a, b) = pair(&[("x.md", "x")]);
                let set = |device: &Device, text: &str| match text {
                    "" => drop(fs::remove_file(device.at(kind))),
                    text => {
                        device.write(kind, text);
                        make_old(&device.at(kind), 0);
                    }
                };
                for device in [&a, &b] {
                    set(device, before);
                    device.sync_all(&server);
                }
                set(&a, theirs);
                a.sync_all(&server);
                set(&b, ours);
                // 長さは同じで、更新日時も前のまま
                let edited = "E".repeat(ours.len().max(1));
                let (file, text) = (b.at(kind), edited.clone());
                let mut is_first = true;
                gap::set(Some(Box::new(move || {
                    if std::mem::take(&mut is_first) {
                        fs::write(&file, &text).unwrap();
                        make_old(&file, 0);
                    }
                })));
                let report = b.sync(&server);
                gap::set(None);
                let what = format!("{kind} {before} {ours} {theirs}");
                assert_eq!((report.stopped, report.work_left), (None, true), "{what}");
                let mut files = b.files();
                assert_eq!(files.remove(kind), Some(edited.clone()), "{what}");
                // 控えは、変える前の中身の最後の 1 つなので残る
                let copies = if ours.starts_with("mine") { vec![ours.to_owned()] } else { vec![] };
                assert_eq!(files.remove("x.md").as_deref(), Some("x"));
                assert_eq!(files.into_values().collect::<Vec<_>>(), copies, "{what}");
                assert_eq!((report.conflicts.len(), b.removed().len()), (copies.len(), 0), "{what}");
                b.sync_all(&server);
                assert!(b.files().values().any(|text| *text == edited), "{what}");
                assert!(b.files().values().any(|text| text == theirs) || theirs.is_empty(), "{what}");
            }
        }
    }

    /// 更新日時の刻みが粗いディスクでは、変わったばかりの画像がまた変わっても、様子が同じことがある。
    #[test]
    fn a_picture_that_just_changed_is_read_again() {
        let device = Device::with(&[("new.png", "p"), ("old.png", "p")]);
        make_old(&device.at("old.png"), 0);
        let (remote, never) = (Remote::new(FakeServer::default()), || false);
        let (hooks, root) = (hooks(&never), fs::metadata(&device.places.folder).unwrap());
        let record = Record::new(String::new(), &device.places.folder);
        let mut full = Refused::default();
        let mut round =
            Round::new(&device.places, &remote, &mut full, "競合", "daily", NOW, &hooks, root, record);
        assert!(round.look().is_ok());
        for (path, trusts) in [("new.png", false), ("old.png", true)] {
            let Ok(Some(mut seen)) = round.read_unchanged(&round.scan.files[path]) else { panic!("{path}") };
            assert_eq!(seen.stamp.is_some(), trusts, "{path}");
            // 様子が同じで、中身だけが違う
            seen.body = b"q".to_vec();
            assert_eq!(round.is_still(&round.scan.files[path], &seen).unwrap(), trusts, "{path}");
        }
    }

    /// 別のディスクへ写す間の変更も、消さない。リンクは、いつも写してから消す。
    #[cfg(unix)]
    #[test]
    fn a_change_while_copying_to_removed_is_kept() {
        let (server, a, b) = pair(&[("real.md", "one"), ("link.md", "one")]);
        b.delete("link.md");
        std::os::unix::fs::symlink("real.md", b.at("link.md")).unwrap();
        a.delete("link.md");
        a.sync_all(&server);
        let file = b.at("real.md");
        gap::set(Some(Box::new(move || fs::write(&file, "two").unwrap())));
        let report = b.sync(&server);
        gap::set(None);
        assert!(report.work_left && report.removed.is_empty());
        assert_eq!((b.read("link.md"), b.removed().len()), (Some("two".into()), 0));
    }

    /// 置き換える直前に控えを消されたら、置き換えない。手元の内容の、最後の 1 つになっている。
    #[test]
    fn a_copy_that_is_gone_stops_the_replacement() {
        for text in ["", "copy"] {
            let (server, a, b) = pair(&[("a.md", "one")]);
            a.write("a.md", "from a");
            a.sync_all(&server);
            b.write("a.md", "from b");
            let copy = b.at(COPY);
            gap::set(Some(Box::new(move || match text {
                "" => fs::remove_file(&copy).unwrap(),
                text => fs::write(&copy, text).unwrap(),
            })));
            let report = b.sync(&server);
            gap::set(None);
            assert_eq!((report.work_left, b.read("a.md")), (true, Some("from b".into())));
            b.sync_all(&server);
            assert!(b.files().values().any(|text| text == "from b"));
            assert_eq!(b.read("a.md"), Some("from a".into()));
        }
    }

    /// 画面は、消えたと気づく前に、同期が外すと知っていなければならない。
    #[test]
    fn says_what_it_removes_before_it_does() {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
        a.delete("a.md");
        a.sync_all(&server);
        let told = Mutex::new(Vec::new());
        let removing = |file: &Path| {
            let is_locked = is_writing();
            told.lock().unwrap().push((file.to_owned(), file.exists(), is_locked));
        };
        let hooks = Hooks { removing: &removing, ..hooks(&|| false) };
        let report = sync(
            &b.places,
            &Remote::new(server),
            &mut Refused::default(),
            "競合",
            "daily",
            None,
            NOW,
            &hooks,
        );
        assert_eq!(*told.lock().unwrap(), [(b.at("a.md"), true, true)]);
        assert_eq!(report.removed, [b.at("a.md")]);
        assert!(!b.at("a.md").exists());
    }

    /// 書き方だけが変わった名前は、ディスクの上の、今の名前まで伝える。
    #[test]
    fn says_which_name_it_changed_and_what_it_wrote() {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
        fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
        a.write("b.md", "b2");
        a.sync_all(&server);
        let told = Mutex::new(Vec::new());
        let renamed = |old: &Path, new: &Path| told.lock().unwrap().push((old.to_owned(), new.to_owned()));
        let hooks = Hooks { renamed: &renamed, ..hooks(&|| false) };
        let report = sync(
            &b.places,
            &Remote::new(server),
            &mut Refused::default(),
            "競合",
            "daily",
            None,
            NOW,
            &hooks,
        );
        assert_eq!(*told.lock().unwrap(), [(b.at("a.md"), b.at("A.md"))]);
        assert_eq!(b.files(), map(&[("A.md", "a"), ("b.md", "b2")]));
        assert!(report.written.contains(&b.at("b.md")), "{:?}", report.written);
    }

    /// 前のフォルダから送った削除が、つなぎ直した後に届いても、新しいフォルダのメモは消えない。
    #[test]
    fn a_new_folder_is_safe_from_requests_of_the_old_one() {
        let (server, a, _) = pair(&[("a.md", "a")]);
        a.delete("a.md");
        let hold = server.clone();
        a.run(just_before(&server, Method::Delete, "a.md", move || hold.hold_next(1, 0)), None);
        assert_eq!(server.body("a.md").as_deref(), Some(&b"a"[..]), "まだ届いていない");

        let new = Device::with(&[("a.md", "a"), ("c.md", "c")]);
        let places =
            Places { folder: new.places.folder.clone(), record: a.places.record.clone(), ..new.places };
        let new = Device { places, ..new };
        assert_eq!(new.sync(&server).stopped, Some(Stopped::FolderChanged));
        start_over(&new.places.record, &new.places.folder, SystemTime::now()).unwrap();
        new.sync_all(&server);
        assert_eq!(new.files(), map(&[("a.md", "a"), ("c.md", "c")]));
        server.deliver_late();
        assert!(server.body("a.md").is_none());
        new.sync_all(&server);
        assert_eq!(new.files(), map(&[("a.md", "a"), ("c.md", "c")]));
        assert_eq!(server.body("a.md").as_deref(), Some(&b"a"[..]));
    }
}
