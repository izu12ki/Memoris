//! アプリを開いている間の同期。
//! いつ同期するかは画面の側の `Timing` が決め、通信とファイルと鍵は、1 つのスレッドが頼まれた順に扱う。
//! スレッドがあるのは、つないでいる間だけ。
use super::settings_sync::{Failure, SyncPage};
use super::state::{Notice, State, now};
use crate::store::{Config, link_target, read_paths, write_paths, writing};
use crate::sync::{
    self, Account, Answer, Bases, Cancel, Chosen, Hooks, Kind, Moves, Places, Refused, Remote, Report, Skip,
    Stopped, Transport, Usage, is_inside, start_over, stopped,
};
#[cfg(not(target_os = "android"))]
use crate::sync::{Curl, clean_folders};
use jiff::civil::DateTime;
use rune::{QuitCleanup, Waker};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "android"))]
use std::sync::Once;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// 起動してから、初めて同期するまでの秒数。
const START: f64 = 2.0;
/// 保存してから送るまでの秒数。書き続けている間は、次の保存から数え直す。
const AFTER_SAVE: f64 = 3.0;
/// 窓が前にある間の間隔。
pub(super) const EVERY: f64 = 60.0;
/// うまくいかなかった後に待つ秒数。失敗が続けば、倍にしていく。
const RETRY: f64 = 5.0;
/// 窓に戻って同期した後、もう 1 度確かめるまで。直前にほかの端末で書いた分は、まだ届いていないことがある。
const AFTER_RETURN: f64 = 5.0;
const LONGEST_RETRY: f64 = 300.0;
/// 窓を離れてから、この時間のうちに別の窓に移れば、アプリから離れたとはみなさない。
const MOVING: Duration = Duration::from_secs(1);
/// 終了するときに、同期が済むのを待つ時間の全体。
pub(super) const LAST_CHANCE: Duration = Duration::from_secs(2);
/// そのうち、curl を終わらせて片付けるための時間。
const CLEAN_UP: Duration = Duration::from_millis(200);
/// 名前を変えたメモを覚える、設定フォルダのファイル。
const MOVES_FILE: &str = "renames.txt";
/// アプリの中で消したメモを覚える、設定フォルダのファイル。
const DELETIONS_FILE: &str = "deletions.txt";
/// 書き換える前の中身を取っておく、設定フォルダの中のフォルダ。
pub(super) const BASES: &str = "bases";

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Phase {
    /// つないでいない。
    #[default]
    Off,
    Connecting,
    /// 初めてつなごうとして、できなかった。前の接続があれば、その様子に戻す。
    NotConnected(NotConnected),
    /// 次の同期を待っている。
    Ready,
    Syncing,
    /// 同期のスレッドが、途中で終わってしまった。間をあけて、新しいスレッドで試す。
    Broken,
    /// 鍵を読めない。読むたびに OS が許可を求めることがあるので、`sync_now` まで試さない。
    NoKey(KeyProblem),
    Stopped(Stopped),
}

#[derive(Debug, Clone, PartialEq)]
pub enum NotConnected {
    /// サーバーに確かめられなかった。
    Server(Stopped),
    /// 鍵を保管できない。
    Key(KeyProblem),
    /// 設定フォルダに書けない。
    Settings(String),
    /// 設定フォルダが、メモのフォルダの中にある。
    SettingsInside,
    /// 確かめている途中で、同期のスレッドが終わってしまった。
    Broken,
}

#[derive(Debug, Clone, PartialEq)]
pub enum KeyProblem {
    /// 保管場所が使えない。
    Unavailable(String),
    /// 使う人か OS が断った。
    Denied,
    /// 鍵のファイルが壊れている。つなぎ直すか、同期をやめれば直る。
    Damaged,
    /// 接続先は設定にあるのに、鍵がない。
    Missing,
}

impl From<io::Error> for KeyProblem {
    fn from(e: io::Error) -> KeyProblem {
        match e.kind() {
            ErrorKind::PermissionDenied => KeyProblem::Denied,
            ErrorKind::InvalidData => KeyProblem::Damaged,
            _ => KeyProblem::Unavailable(e.to_string()),
        }
    }
}

/// 鍵の保管。どれも待たされることがあるので、同期のスレッドだけが呼ぶ。引数は設定フォルダ。
pub trait Keys: Send + Sync {
    fn load(&self, config_dir: &Path) -> io::Result<Option<String>>;
    /// 保管してある鍵。なければ、作って保管する。
    fn load_or_make(&self, config_dir: &Path) -> io::Result<String>;
    fn save(&self, config_dir: &Path, key: &str) -> io::Result<()>;
    fn forget(&self, config_dir: &Path) -> io::Result<()>;
}

struct SystemKeys;

impl Keys for SystemKeys {
    fn load(&self, config_dir: &Path) -> io::Result<Option<String>> {
        sync::load_key(config_dir)
    }
    fn load_or_make(&self, config_dir: &Path) -> io::Result<String> {
        sync::load_or_make_key(config_dir)
    }
    fn save(&self, config_dir: &Path, key: &str) -> io::Result<()> {
        sync::save_key(config_dir, key)
    }
    fn forget(&self, config_dir: &Path) -> io::Result<()> {
        sync::forget_key(config_dir)
    }
}

/// 接続先への通信を作る。`Cancel` で、待っている通信もやめられるもの。
pub type Line = dyn Fn(&Account, &Cancel) -> Box<dyn Transport> + Send + Sync;

/// アプリの外とのつながり。テストでは差し替える。
#[derive(Clone)]
pub struct Outside {
    pub transport: Arc<Line>,
    pub keys: Arc<dyn Keys>,
    /// 1 日の上限が戻る時刻を知るための時計。
    pub time: Arc<dyn Fn() -> SystemTime + Send + Sync>,
}

impl Default for Outside {
    fn default() -> Outside {
        #[cfg(target_os = "android")]
        let line = |account: &Account, cancel: &Cancel| -> Box<dyn Transport> {
            Box::new(sync::phone_line(&account.url, &account.key).with_cancel(cancel.clone()))
        };
        #[cfg(not(target_os = "android"))]
        let is_clean = Once::new();
        #[cfg(not(target_os = "android"))]
        let line = move |account: &Account, cancel: &Cancel| -> Box<dyn Transport> {
            // 同期のスレッドの、初めての通信の前
            is_clean.call_once(|| clean_folders(&std::env::temp_dir(), SystemTime::now()));
            Box::new(Curl::new(&account.url, &account.key).with_cancel(cancel.clone()))
        };
        Outside { transport: Arc::new(line), keys: Arc::new(SystemKeys), time: Arc::new(SystemTime::now) }
    }
}

/// 同期の様子。
#[derive(Default)]
pub struct Syncing {
    pub phase: Phase,
    pub usage: Option<Usage>,
    /// 最後に、すべて同期し終えた時刻。
    pub last: Option<DateTime>,
    /// 同期していないファイルと、その理由。
    pub skipped: BTreeMap<String, Skip>,
    /// `ManyGone` で尋ねているファイル。`Answer::DeleteEverywhere` に、そのまま入れて返す。
    pub gone: BTreeSet<String>,
    pub outside: Outside,
    /// 使っている接続先。鍵を読んだ後だけある。
    account: Option<Account>,
    link: Option<Link>,
    /// スレッドの答えを待っていること。
    doing: Option<Doing>,
    /// つなぐか、やめるたびに増やす。前に頼んだことの答えを見分ける。
    turn: u64,
    timing: Timing,
    /// 前の `tick` の後に、保存した。
    saved: bool,
    /// 次の 1 回にだけ使う。その回が調べ終える前に止まれば、その次に使う。
    answer: Option<Answer>,
    fates: Fates,
    arrived: Arrived,
    moved: Moved,
    last_saved: Saved,
    /// 今の回か、つなぐことを始める前の様子。
    before: Phase,
    /// 使う人に渡すよう頼まれた鍵。ほかのことが済んでから用意する。
    wanted: Option<Handing>,
    /// 用意できた鍵。渡すまでの間だけある。
    ready_key: Option<(Handing, String)>,
    /// `ManyGone` の問いを、画面に出しているか。
    asks: bool,
    /// まだ知らせていない控え。
    copies: Vec<PathBuf>,
    /// 最後の回が終わってから、書き換える前の中身を取っておいたメモ。
    based: HashSet<PathBuf>,
    waker: Option<Waker>,
}

/// 鍵の渡し方。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Handing {
    /// コピーするだけ。
    Copy,
    /// コピーして、Cloudflare に用意するページを開く。
    SetUp,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Doing {
    Sync,
    Prepare,
    Connect,
    Forget,
    /// アプリを終えるので、もう何も始めない。
    Quit,
}

impl Syncing {
    pub(super) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// 裏で、同期か、つなぐことか、鍵を消すことをしている。
    pub fn is_busy(&self) -> bool {
        self.doing.is_some()
    }

    /// たくさんなくなったことを尋ねているなら、その数。
    pub fn question(&self) -> Option<usize> {
        match self.phase {
            Phase::Stopped(Stopped::ManyGone(count)) if self.asks => Some(count),
            _ => None,
        }
    }

    /// 最後に分かった様子。やり直している間も、つなぎ直している間も、止まった理由を出しておく。
    pub(super) fn settled(&self) -> &Phase {
        if matches!(self.phase, Phase::Syncing | Phase::Connecting) { &self.before } else { &self.phase }
    }

    /// `Syncing` か `Connecting` に移る。
    fn begin(&mut self, phase: Phase) {
        let old = std::mem::replace(&mut self.phase, phase);
        // 答えを受け取らなかった回の後なら、その前のまま
        if old != Phase::Syncing {
            self.before = old;
        }
    }

    /// 同期のためのスレッドがあるか。
    pub fn has_thread(&self) -> bool {
        self.link.is_some()
    }

    /// 使っている接続先。まだ鍵を読んでいなければ None。
    pub fn account(&self) -> Option<&Account> {
        self.account.as_ref()
    }

    pub(super) fn saved(&mut self) {
        self.saved = true;
    }

    /// 同期がオンのとき、`path` を置き換える前に、今の中身を取っておくか。
    /// 裏で何かしている間は、どの中身がサーバーと合わせたものになるか分からないので、毎回取る。
    pub(super) fn wants_base(&self, path: &Path) -> bool {
        self.is_busy() || !self.based.contains(path)
    }

    /// 画面が、`folder` の `key` のメモを、`body` に書き終えた。
    pub(super) fn has_written(&self, folder: &Path, key: String, body: &[u8]) {
        *self.last_saved.lock() = Some(SavedNote { folder: folder.to_owned(), key, body: body.to_owned() });
    }

    /// 画面が最後に保存したものを忘れる。同期は、変わったばかりのメモをまとめる前に、少し待つようになるだけ。
    pub(super) fn forget_saved(&self) {
        self.last_saved.forget();
    }

    /// `path` の中身を取っておいた。
    pub(super) fn has_base(&mut self, path: &Path) {
        self.based.insert(path.to_owned());
    }

    /// 名前が変わった。前のメモで取っておいたからといって、同じ名前になった別のメモで省かない。
    pub(super) fn forget_bases_of(&mut self, moves: &[(PathBuf, PathBuf)]) {
        for (old, new) in moves {
            self.based.remove(old);
            self.based.remove(new);
            self.last_saved.forget_at(old);
            self.last_saved.forget_at(new);
        }
    }

    /// 前に頼んだことをやめ、新しく頼み直せるようにする。
    fn turn_over(&mut self, clock: f64) {
        if let Some(link) = &mut self.link {
            std::mem::take(&mut link.cancel).cancel();
        }
        self.turn += 1;
        self.wanted = None;
        self.timing.interrupted(clock);
    }

    /// 前のサーバーのことを忘れる。
    fn forget_server(&mut self) {
        self.forget_saved();
        (self.usage, self.last, self.account, self.answer) = (None, None, None, None);
        self.skipped.clear();
        self.gone.clear();
        self.timing =
            Timing { front: self.timing.front, left: self.timing.left, soon: None, ..Timing::default() };
    }

    fn order(&mut self, config_dir: &Path, job: Job) {
        self.doing = Some(match &job {
            Job::Sync(_) => Doing::Sync,
            Job::Prepare(_) => Doing::Prepare,
            Job::Connect { .. } => Doing::Connect,
            Job::Forget => Doing::Forget,
        });
        let new_link = || {
            let (fates, arrived, moved) = (&self.fates, &self.arrived, &self.moved);
            Link::new(config_dir, &self.outside, fates, arrived, moved, &self.last_saved, &self.waker)
        };
        let link = self.link.get_or_insert_with(new_link);
        let order = Order { turn: self.turn, cancel: link.cancel.clone(), job };
        let Err(order) = link.send(order) else { return };
        // スレッドが終わってしまっていた
        let link = new_link();
        let sent = link.send(Order { cancel: link.cancel.clone(), ..*order });
        debug_assert!(sent.is_ok(), "始めたばかりのスレッドは、頼みを待っている");
        self.link = Some(link);
    }
}

/// アプリの窓。どれかが前にあれば、使っている。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Window {
    Main,
    Settings,
}

/// いつ同期するか。時刻は `State::tick` の秒数。
struct Timing {
    /// 前にある窓。
    front: Option<Window>,
    /// どの窓も前になくなったときの、最後の窓と時刻。
    left: Option<(Window, SystemTime)>,
    /// 使う人が頼んだ。何があっても、すぐに試す。
    asked: bool,
    /// 窓に戻った。
    returned: bool,
    /// 今の回は、窓に戻ったので始めた。
    has_returned: bool,
    /// 起動の後か、残りがあるとき。裏にあっても行う。
    soon: Option<f64>,
    /// 最後の保存から決まる時刻。
    after_save: Option<f64>,
    regular: f64,
    hold: Hold,
    /// 続けて失敗した回数。
    failures: u32,
    /// 続けて残りがあった回数。
    leftovers: u32,
    /// まだ送っていない保存がある。
    unsent: bool,
    /// 今の回で送っている保存がある。
    sending: bool,
}

/// 決まった時刻になっても、同期しない理由。
#[derive(Debug, PartialEq)]
enum Hold {
    No,
    Until(f64),
    /// 1 日の上限が戻る時刻。窓に戻っても試さない。
    Midnight(SystemTime),
    /// 使う人が何かするまで。
    Person,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            front: Some(Window::Main),
            left: None,
            asked: false,
            returned: false,
            has_returned: false,
            soon: Some(START),
            after_save: None,
            regular: START,
            hold: Hold::No,
            failures: 0,
            leftovers: 0,
            unsent: false,
            sending: false,
        }
    }
}

impl Timing {
    /// 次に同期する時刻。過ぎていれば、すぐに行う。None なら、何かあるまで起きない。
    fn due(&self, clock: f64, time: SystemTime) -> Option<f64> {
        if self.asked || self.returned && matches!(self.hold, Hold::No | Hold::Until(_)) {
            return Some(clock);
        }
        let in_front = self.front.is_some();
        let is_wanted = in_front || self.unsent;
        match self.hold {
            Hold::No => {
                let regular = in_front.then_some(self.regular);
                [self.soon, self.after_save, regular].into_iter().flatten().reduce(f64::min)
            }
            Hold::Until(at) => is_wanted.then_some(at),
            Hold::Midnight(at) => {
                let left = at.duration_since(time).unwrap_or_default();
                is_wanted.then_some(clock + left.as_secs_f64())
            }
            Hold::Person => None,
        }
    }

    fn focused(&mut self, window: Window, in_front: bool, clock: f64, time: SystemTime) {
        if !in_front {
            // 先に別の窓が前に出ていれば、離れたのではない
            if self.front == Some(window) {
                (self.front, self.left) = (None, Some((window, time)));
                // ほかの端末ですぐに続きを書けるように、待たずに送る
                self.after_save = self.after_save.map(|at| at.min(clock));
            }
            return;
        }
        let is_moving = self.left.is_some_and(|(from, at)| {
            from != window && time.duration_since(at).is_ok_and(|away| away < MOVING)
        });
        // 起動したときに前に出たのは、戻ったのではない
        self.returned |= self.front.is_none() && !is_moving && clock >= START;
        self.front = Some(window);
    }

    fn saved(&mut self, clock: f64) {
        self.after_save = Some(if self.front.is_some() { clock + AFTER_SAVE } else { clock });
        self.unsent = true;
    }

    fn started(&mut self) {
        self.has_returned = self.returned;
        (self.asked, self.returned, self.soon, self.after_save) = (false, false, None, None);
        self.sending = std::mem::take(&mut self.unsent);
    }

    /// 始めた回の答えを、受け取らないことにした。
    fn interrupted(&mut self, clock: f64) {
        if std::mem::take(&mut self.sending) {
            // 裏にあると、ほかに起きるきっかけがない
            (self.unsent, self.soon) = (true, Some(clock));
        }
    }

    /// つなげなかった。理由を読む間は、前の接続に戻らない。
    /// `was_working` なら、止まっていた理由が今もあるかを、その後で 1 度確かめる。
    fn not_connected(&mut self, was_working: bool, clock: f64) {
        if was_working && self.hold == Hold::Person {
            self.hold = Hold::No;
        }
        self.regular = clock + EVERY;
        self.soon = self.soon.map(|at| at.max(clock + EVERY));
    }

    /// 待てば直るかもしれない失敗。続けば、待つ時間を延ばす。
    fn failed(&mut self, clock: f64) {
        self.hold = Hold::Until(clock + delay(self.failures, LONGEST_RETRY));
        self.failures += 1;
    }

    fn finished(&mut self, stopped: Option<&Stopped>, work_left: bool, clock: f64, time: SystemTime) {
        let was_sending = std::mem::take(&mut self.sending);
        let has_returned = std::mem::take(&mut self.has_returned);
        // いっぱいでも、入るものは送り終えている
        let is_sent = matches!(stopped, None | Some(Stopped::Full));
        self.unsent |= work_left || was_sending && !is_sent;
        self.regular = clock + EVERY;
        match stopped {
            None => {
                self.failures = 0;
                self.soon = if work_left {
                    Some(clock + delay(self.leftovers, EVERY))
                } else {
                    has_returned.then_some(clock + AFTER_RETURN)
                };
                self.leftovers = if work_left { self.leftovers + 1 } else { 0 };
                self.hold = Hold::No;
            }
            // 待てば直るかもしれないが、急いでも変わらない
            Some(Stopped::Full | Stopped::FolderMissing) => {
                self.failures = 0;
                self.hold = Hold::No;
            }
            Some(Stopped::Offline | Stopped::Curl(_) | Stopped::Disk(_) | Stopped::Server(_)) => {
                self.failed(clock)
            }
            Some(Stopped::DailyLimit) if since_midnight(time) < MIDNIGHT_DELAY => self.failed(clock),
            Some(Stopped::DailyLimit) => self.hold = Hold::Midnight(next_midnight(time)),
            Some(
                Stopped::Unauthorized
                | Stopped::Misconfigured
                | Stopped::NewerServer
                | Stopped::FolderChanged
                | Stopped::SettingsInside
                | Stopped::ManyGone(_),
            ) => self.hold = Hold::Person,
        }
    }

    fn without_key(&mut self, clock: f64) {
        self.interrupted(clock);
        self.hold = Hold::Person;
    }
}

/// 続けて `times` 回起きた後に待つ秒数。
fn delay(times: u32, longest: f64) -> f64 {
    (RETRY * f64::from(1 << times.min(10))).min(longest)
}

const DAY: u64 = 86_400;
/// 上限が戻るのが UTC 0 時より遅れても、次の日まで待たずに試し続ける長さ。
const MIDNIGHT_DELAY: Duration = Duration::from_secs(60 * 60);

/// UTC 0 時からの時間。
fn since_midnight(time: SystemTime) -> Duration {
    let since = time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    Duration::from_secs(since.as_secs() % DAY)
}

/// 次の UTC 0 時。
fn next_midnight(time: SystemTime) -> SystemTime {
    let since = time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    SystemTime::UNIX_EPOCH + Duration::from_secs((since / DAY + 1) * DAY)
}

/// 同期が、開いているかもしれないメモにしたこと。
enum Fate {
    /// ほかの端末で消されたので、外した。
    Removed,
    /// この名前に変えたか、ほかの端末で変わった。
    Renamed(PathBuf),
}

/// 同期のスレッドが書いた、ほかの端末の内容のパス。残りを送り終える前に終了しても、一覧に出せるようにする。
#[derive(Clone, Default)]
struct Arrived(Arc<Mutex<Vec<PathBuf>>>);

impl Arrived {
    fn lock(&self) -> MutexGuard<'_, Vec<PathBuf>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 相対パスを、`/` で区切った文字にする。
fn joined(path: &Path) -> String {
    let parts: Vec<_> = path.iter().map(|part| part.to_string_lossy()).collect();
    parts.join("/")
}

/// 画面が最後に保存したメモ。丸ごと置き換えているので、同期は、書いている途中かを疑わずに、すぐまとめられる。
/// 1 つしか覚えない。ほかのメモも、忘れたときも、変わったばかりなら少し待つだけ。
#[derive(Clone, Default)]
struct Saved(Arc<Mutex<Option<SavedNote>>>);

struct SavedNote {
    /// メモのフォルダ。
    folder: PathBuf,
    /// `folder` から見たパスの `sync::key`。
    key: String,
    body: Vec<u8>,
}

impl Saved {
    fn lock(&self) -> MutexGuard<'_, Option<SavedNote>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `folder` の `path` のメモを、画面が最後に `body` にしたか。同じ中身でも、ほかのメモなら違う。
    fn is(&self, folder: &Path, path: &str, body: &[u8]) -> bool {
        let is_it =
            |note: &SavedNote| note.body == body && note.folder == folder && note.key == sync::key(path);
        self.lock().as_ref().is_some_and(is_it)
    }

    fn forget(&self) {
        *self.lock() = None;
    }

    /// `path` のメモを覚えていれば、忘れる。`folder` の外で分からなければ、忘れておく。
    fn forget_at(&self, path: &Path) {
        let is_at = |note: &mut SavedNote| {
            path.strip_prefix(&note.folder).map_or(true, |inside| sync::key(&joined(inside)) == note.key)
        };
        let _ = self.lock().take_if(is_at);
    }
}

/// 同期で名前が変わったファイルの、前と今のパス。変わった順。一覧と戻る・進むを、開いていないメモにも付いていかせる。
#[derive(Clone, Default)]
struct Moved(Arc<Mutex<Vec<(PathBuf, PathBuf)>>>);

impl Moved {
    fn lock(&self) -> MutexGuard<'_, Vec<(PathBuf, PathBuf)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, old: &Path, new: &Path) {
        self.lock().push((old.to_owned(), new.to_owned()));
    }
}

/// 同期のスレッドが、画面に先に伝えておくこと。鍵は `place`。
#[derive(Clone, Default)]
struct Fates(Arc<Mutex<HashMap<String, Fate>>>);

impl Fates {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Fate>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, file: &Path, fate: Fate) {
        let place_of_file = place(file);
        let mut fates = self.lock();
        // 空いた名前に別のメモが来て、それもまた変わった。画面が知らないのは、初めのメモの行き先
        if let Some(Fate::Renamed(to)) = fates.get(&place_of_file)
            && place(to) != place_of_file
        {
            return;
        }
        fates.insert(place_of_file, fate);
    }

    /// ファイルがまたあれば、前にその名前だったファイルのことは忘れる。
    fn forget_if_there(&self, file: &Path) {
        if self.lock().is_empty() {
            return;
        }
        // 外すと伝えてから外すまでの間に、忘れてはいけない
        let _writing = writing();
        let mut fates = self.lock();
        let place_of_file = place(file);
        let is_past = match fates.get(&place_of_file) {
            Some(Fate::Removed) => true,
            // 大文字と小文字だけの変更なら、あるのは同じファイル
            Some(Fate::Renamed(to)) => place(to) != place_of_file,
            None => false,
        };
        if is_past && file.exists() {
            fates.remove(&place_of_file);
        }
    }
}

/// 同じファイルを指す、違う書き方のパスをそろえた名前。ファイルはなくてもよい。
fn place(file: &Path) -> String {
    let folder = file.parent().and_then(|folder| fs::canonicalize(folder).ok());
    let file = match (folder, file.file_name()) {
        (Some(folder), Some(name)) => folder.join(name),
        _ => file.to_owned(),
    };
    sync::key(&file.to_string_lossy())
}

/// 書き方が違っても、同じファイルのパスか。
pub(super) fn is_same_place(a: &Path, b: &Path) -> bool {
    // 名前が違えば、ディスクに聞かずに分かる
    let name = |path: &Path| path.file_name().map(|name| sync::key(&name.to_string_lossy()));
    a == b || name(a) == name(b) && place(a) == place(b)
}

/// まだ知らせていない控えのパスを書いておくファイル。知らせる前に終わっても、次の起動で知らせる。
const COPIES: &str = "copies.txt";
/// 画面と同期のスレッドの両方が `COPIES` を書く。
static KEEPING: Mutex<()> = Mutex::new(());

fn unseen_copies(config_dir: &Path) -> Vec<PathBuf> {
    read_paths(&config_dir.join(COPIES)).unwrap_or_default()
}

/// 控えを作ってすぐ、元のファイルを置き換える前に書く。書けなくても、終わる前なら `Report` で伝わる。
fn keep_copy(config_dir: &Path, copy: &Path) {
    let _keeping = KEEPING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut copies = unseen_copies(config_dir);
    copies.push(copy.to_owned());
    let _ = write_paths(&config_dir.join(COPIES), &copies);
}

fn forget_copies(config_dir: &Path, seen: &[PathBuf]) {
    let _keeping = KEEPING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut copies = unseen_copies(config_dir);
    copies.retain(|copy| !seen.contains(copy));
    let file = config_dir.join(COPIES);
    // 残っていても、次の起動でもう 1 度知らせるだけ
    let _ = if copies.is_empty() { fs::remove_file(file) } else { write_paths(&file, &copies) };
}

/// スレッドとのやり取り。捨てると、していることをやめて、スレッドは終わる。
struct Link {
    /// 終了するときだけ None。
    orders: Option<Sender<Order>>,
    replies: Receiver<(u64, Reply)>,
    cancel: Cancel,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Link {
    fn new(
        config_dir: &Path,
        outside: &Outside,
        fates: &Fates,
        arrived: &Arrived,
        moved: &Moved,
        saved: &Saved,
        waker: &Option<Waker>,
    ) -> Link {
        let mut worker = Worker {
            outside: outside.clone(),
            config_dir: config_dir.to_owned(),
            key: None,
            fates: fates.clone(),
            arrived: arrived.clone(),
            moved: moved.clone(),
            saved: saved.clone(),
            waker: waker.clone(),
            refused: Refused::default(),
        };
        let ((orders, next), (answers, replies)) = (mpsc::channel::<Order>(), mpsc::channel());
        let alarm = Alarm(waker.clone());
        thread::spawn(move || {
            // 途中で終わってしまったら、`answers` を捨ててから画面を起こす
            let (alarm, answers) = (alarm, answers);
            for Order { turn, cancel, job } in next {
                let reply = worker.work(job, &cancel);
                if answers.send((turn, reply)).is_err() {
                    return;
                }
                alarm.ring();
            }
        });
        Link { orders: Some(orders), replies, cancel: Cancel::default() }
    }

    /// スレッドが終わってしまっていたら、頼みを返す。
    fn send(&self, order: Order) -> Result<(), Box<Order>> {
        match &self.orders {
            Some(orders) => orders.send(order).map_err(|e| Box::new(e.0)),
            None => Err(Box::new(order)),
        }
    }

    /// 頼んだことがすべて済み、スレッドが終わるのを待つ。
    fn wait(&self, time: Duration) {
        let until = Instant::now() + time;
        while !matches!(
            self.replies.recv_timeout(until.saturating_duration_since(Instant::now())),
            Err(RecvTimeoutError::Disconnected | RecvTimeoutError::Timeout)
        ) {}
    }
}

/// 画面を起こして、答えを受け取らせる。
struct Alarm(Option<Waker>);

impl Alarm {
    fn ring(&self) {
        if let Some(wake) = &self.0 {
            wake();
        }
    }
}

impl Drop for Alarm {
    fn drop(&mut self) {
        if thread::panicking() {
            self.ring();
        }
    }
}

struct Order {
    turn: u64,
    cancel: Cancel,
    job: Job,
}

enum Job {
    Sync(Round),
    /// 使う人に渡す鍵を用意する。
    Prepare(Handing),
    /// `key` がなければ、保管してある鍵を使う。`old_url` は、うまくいかなければ戻す、今の設定。
    Connect {
        url: String,
        key: Option<String>,
        folder: Option<PathBuf>,
        old_url: Option<String>,
    },
    Forget,
}

struct Round {
    url: String,
    folder: PathBuf,
    conflict_label: &'static str,
    daily: String,
    answer: Option<Answer>,
    /// 使う人が頼んだ。サーバーがいっぱいで断られたものも、もう一度送ってみる。
    is_asked: bool,
}

enum Reply {
    Synced(Account, Box<Report>),
    NoKey(KeyProblem),
    Prepared(Handing, Result<String, KeyProblem>),
    Connected(Account),
    NotConnected(NotConnected),
    /// 設定から接続先を消した結果と、鍵を消した結果。
    Forgotten(io::Result<()>, io::Result<()>),
}

/// スレッドの側。
struct Worker {
    outside: Outside,
    config_dir: PathBuf,
    /// 保管場所から読んだもの。同期のたびには読まない。
    key: Option<String>,
    fates: Fates,
    arrived: Arrived,
    moved: Moved,
    saved: Saved,
    waker: Option<Waker>,
    refused: Refused,
}

impl Worker {
    fn work(&mut self, job: Job, cancel: &Cancel) -> Reply {
        match job {
            Job::Sync(round) => self.sync(round, cancel).unwrap_or_else(Reply::NoKey),
            Job::Prepare(handing) => Reply::Prepared(handing, self.key_to_hand()),
            Job::Connect { url, key, folder, old_url } => {
                let connected = self.any_key(key).map_err(NotConnected::Key).and_then(|key| {
                    let account = Account { url, key };
                    self.connect(&account, folder.as_deref(), old_url.as_deref(), cancel)?;
                    Ok(account)
                });
                connected.map_or_else(Reply::NotConnected, Reply::Connected)
            }
            Job::Forget => {
                self.key = None;
                // 鍵を消すのは待たされることがある。先に設定を消せば、途中で終わっても、次に同期しない
                let url = Config::set_sync_url(&self.config_file(), None);
                // 消せずに残っても、使われない
                let _ = self.bases().clear();
                Reply::Forgotten(url, self.outside.keys.forget(&self.config_dir))
            }
        }
    }

    fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    fn bases(&self) -> Bases {
        Bases::new(self.config_dir.join(BASES))
    }

    fn record_file(&self) -> PathBuf {
        self.config_dir.join("sync.json")
    }

    fn load_key(&self) -> Result<String, KeyProblem> {
        self.outside.keys.load(&self.config_dir)?.ok_or(KeyProblem::Missing)
    }

    /// `given` か、保管してある鍵。
    fn any_key(&mut self, given: Option<String>) -> Result<String, KeyProblem> {
        if let Some(key) = given {
            return Ok(key);
        }
        let key = self.key.clone().map_or_else(|| self.load_key(), Ok)?;
        self.key = Some(key.clone());
        Ok(key)
    }

    /// 使う人に渡す鍵。使えている鍵は替えず、壊れたか、なくしたときだけ作る。
    fn key_to_hand(&mut self) -> Result<String, KeyProblem> {
        let key = match self.key.clone() {
            Some(key) => key,
            None => self.outside.keys.load_or_make(&self.config_dir)?,
        };
        self.key = Some(key.clone());
        Ok(key)
    }

    fn sync(&mut self, round: Round, cancel: &Cancel) -> Result<Reply, KeyProblem> {
        let key = self.any_key(None)?;
        let account = Account { url: round.url, key };
        let remote = Remote::new((self.outside.transport)(&account, cancel));
        let places = Places {
            folder: round.folder,
            record: self.record_file(),
            removed: self.config_dir.join("removed"),
            moves: self.config_dir.join(MOVES_FILE),
            chosen: self.config_dir.join(DELETIONS_FILE),
            bases: self.config_dir.join(BASES),
            windows: cfg!(windows),
        };
        let hooks = Hooks {
            stop: &|| cancel.is_cancelled(),
            removing: &|file| self.fates.put(file, Fate::Removed),
            renamed: &|old, new| {
                self.moved.put(old, new);
                self.fates.put(old, Fate::Renamed(new.to_owned()));
            },
            copied: &|copy| keep_copy(&self.config_dir, copy),
            written: &|files| {
                self.arrived.lock().extend_from_slice(files);
                Alarm(self.waker.clone()).ring();
            },
            is_saved: &|path, body| self.saved.is(&places.folder, path, body),
        };
        if round.is_asked {
            self.refused = Refused::default();
        }
        let (label, daily) = (round.conflict_label, &round.daily);
        let report =
            sync::sync(&places, &remote, &mut self.refused, label, daily, round.answer, now(), &hooks);
        Ok(Reply::Synced(account, Box::new(report)))
    }

    /// サーバーに確かめてから覚える。途中でできなければ、前の接続に戻す。
    fn connect(
        &mut self,
        account: &Account,
        folder: Option<&Path>,
        old_url: Option<&str>,
        cancel: &Cancel,
    ) -> Result<(), NotConnected> {
        if folder.is_some_and(|folder| is_inside(&self.config_dir, folder)) {
            return Err(NotConnected::SettingsInside);
        }
        let remote = Remote::new((self.outside.transport)(account, cancel));
        remote.status().map_err(|e| NotConnected::Server(remote.explain(stopped(e))))?;
        if cancel.is_cancelled() {
            return Err(NotConnected::Server(Stopped::Offline));
        }
        let (keys, dir) = (&self.outside.keys, &self.config_dir);
        let old_key = match self.key.clone().map_or_else(|| keys.load(dir), |key| Ok(Some(key))) {
            Ok(key) => key,
            // 前の鍵を読めないまま上書きすると、この後でうまくいかなかったときに、前の接続に戻せない
            Err(e) if old_url.is_some() && e.kind() != ErrorKind::InvalidData => {
                return Err(NotConnected::Key(e.into()));
            }
            Err(_) => None,
        };
        keys.save(dir, &account.key).map_err(|e| NotConnected::Key(e.into()))?;
        let file = self.config_file();
        let written = Config::set_sync_url(&file, Some(&account.url)).and_then(|()| {
            let over = folder.map_or(Ok(false), |to| start_over(&self.record_file(), to, SystemTime::now()));
            // 戻せなければ、これ以上できることはない
            over.inspect_err(|_| drop(Config::set_sync_url(&file, old_url)))
        });
        let is_base_stale = written.map_err(|e| {
            let _ = match old_key {
                Some(old) => keys.save(dir, &old),
                None => keys.forget(dir),
            };
            NotConnected::Settings(e.to_string())
        })?;
        if is_base_stale {
            let _ = self.bases().clear();
        }
        self.key = Some(account.key.clone());
        Ok(())
    }
}

impl State {
    /// すぐに同期する。止まっていても試す。
    pub fn sync_now(&mut self) {
        self.syncing.timing.asked = true;
        if self.config.sync_url.is_some() {
            self.wake();
        }
    }

    /// 設定の窓から頼むと、本体の窓は隠れているかもしれない。
    fn wake(&self) {
        if let Some(wake) = &self.syncing.waker {
            wake();
        }
    }

    /// 鍵を用意して渡す。使っている鍵がなければ、している同期が済むのを待つ。何度頼んでも、使える鍵がある間は同じ鍵になる。
    pub(super) fn ask_for_key(&mut self, handing: Handing) {
        if self.syncing.phase == Phase::Connecting || self.syncing.doing == Some(Doing::Prepare) {
            return;
        }
        self.sync_page.start_handing();
        // 使っている鍵があれば、している同期を待たない。読めなかった鍵は、もう一度読んでみる
        if let Some(account) = &self.syncing.account
            && !matches!(self.syncing.phase, Phase::NoKey(_))
        {
            self.syncing.ready_key = Some((handing, account.key.clone()));
            return;
        }
        self.syncing.wanted = Some(handing);
        self.wake();
    }

    /// 用意した鍵。1 度だけ渡す。
    pub(super) fn take_ready_key(&mut self) -> Option<(Handing, String)> {
        self.syncing.ready_key.take()
    }

    /// サーバーに確かめ、鍵と接続先を覚えて、すぐに同期する。できなければ、前の接続のまま。
    pub fn connect(&mut self, account: Account) {
        self.connect_with(account.url, Some(account.key));
    }

    /// 保管してある鍵でつなぐ。
    pub(super) fn connect_to(&mut self, url: String) {
        self.connect_with(url, None);
    }

    fn connect_with(&mut self, url: String, key: Option<String>) {
        if self.syncing.phase == Phase::Connecting {
            return;
        }
        self.syncing.turn_over(self.clock);
        self.syncing.begin(Phase::Connecting);
        self.sync_page.start_connecting();
        let (folder, old_url) = (self.config.folder.clone(), self.config.sync_url.clone());
        self.syncing.order(&self.config_dir, Job::Connect { url, key, folder, old_url });
    }

    /// 同期をやめ、鍵と接続先を忘れる。メモは、この端末にもサーバーにも残る。
    pub fn disconnect(&mut self) {
        if self.config.sync_url.is_none() && self.syncing.phase != Phase::Connecting {
            // つなげなかった知らせだけが残っている
            self.syncing.phase = Phase::Off;
            return;
        }
        self.config.sync_url = None;
        self.syncing.turn_over(self.clock);
        self.syncing.forget_server();
        self.syncing.phase = Phase::Off;
        self.sync_page = SyncPage::default();
        self.syncing.order(&self.config_dir, Job::Forget);
    }

    /// `ManyGone` への答え。次に、何がなくなったかを調べ終えた 1 回にだけ効く。
    pub fn answer_many_gone(&mut self, answer: Answer) {
        if let Answer::DeleteEverywhere(keys) = &answer {
            self.let_go_of(keys);
        }
        self.syncing.answer = Some(answer);
        self.syncing.asks = false;
        // 答えた後すぐに終了しても、送るまで待つ
        self.syncing.timing.unsent = true;
        self.sync_now();
    }

    /// 閉じた `ManyGone` の問いを、もう一度出す。
    pub fn ask_many_gone(&mut self) {
        self.syncing.asks = true;
    }

    /// 答えないまま、`ManyGone` の問いを閉じる。同期は止まったまま。
    pub(super) fn close_question(&mut self) {
        self.syncing.asks = false;
    }

    /// 前に出ている窓が変わった。
    pub(super) fn sync_focus(&mut self, window: Window, in_front: bool) {
        let time = (self.syncing.outside.time)();
        self.syncing.timing.focused(window, in_front, self.clock, time);
    }

    /// 次に同期する時刻。同期していなければ、起きる理由を作らない。
    pub(super) fn sync_due(&self) -> Option<f64> {
        let s = &self.syncing;
        let can_sync = self.config.sync_url.is_some() && self.config.folder.is_some() && s.doing.is_none();
        can_sync.then(|| s.timing.due(self.clock, (s.outside.time)())).flatten()
    }

    /// 届いた答えを画面に出し、時刻が来ていれば次の同期を始める。
    pub(super) fn take_synced(&mut self) -> bool {
        let s = &self.syncing;
        if self.config.sync_url.is_none() && s.link.is_none() && s.copies.is_empty() && s.wanted.is_none() {
            return false;
        }
        self.count_save();
        if self.is_composing_anywhere() {
            return false;
        }
        let mut redraw = self.take_arrived();
        while let Some(link) = &self.syncing.link {
            match link.replies.try_recv() {
                Ok((turn, reply)) => self.take_reply(turn == self.syncing.turn, reply),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.thread_died(),
            }
            redraw = true;
        }
        redraw |= self.show_copies();
        // 取り込むときに保存することもある
        self.count_save();
        if self.syncing.doing.is_none()
            && let Some(handing) = self.syncing.wanted.take()
        {
            self.syncing.order(&self.config_dir, Job::Prepare(handing));
        }
        if self.sync_due().is_some_and(|at| at <= self.clock) {
            self.start_round();
            redraw = true;
        }
        redraw
    }

    fn count_save(&mut self) {
        if std::mem::take(&mut self.syncing.saved) {
            self.syncing.timing.saved(self.clock);
        }
    }

    fn start_round(&mut self) {
        let (Some(url), Some(folder)) = (self.config.sync_url.clone(), self.config.folder.clone()) else {
            return;
        };
        let round = Round {
            url,
            folder,
            conflict_label: self.words().conflict_label,
            daily: self.config.daily.clone(),
            answer: self.syncing.answer.take(),
            is_asked: self.syncing.timing.asked,
        };
        self.syncing.begin(Phase::Syncing);
        self.syncing.timing.started();
        self.syncing.order(&self.config_dir, Job::Sync(round));
    }

    fn take_reply(&mut self, is_current: bool, reply: Reply) {
        // 頼み直す前の回でも、記録を進めたかもしれない
        self.syncing.based.clear();
        if !is_current {
            // 頼み直した後でも、したことは伝える
            match reply {
                Reply::Synced(_, report) => self.take_copies(report.conflicts),
                Reply::Forgotten(url, key) => self.say_forgotten(url, key),
                _ => {}
            }
            return;
        }
        self.syncing.doing = None;
        match reply {
            Reply::Synced(account, report) => {
                self.syncing.account = Some(account);
                self.take_report(*report);
            }
            Reply::NoKey(problem) => {
                self.syncing.phase = Phase::NoKey(problem);
                self.syncing.timing.without_key(self.clock);
            }
            Reply::Prepared(handing, key) => {
                if self.config.sync_url.is_none() {
                    self.syncing.link = None;
                }
                match key {
                    Ok(key) => {
                        self.syncing.ready_key = Some((handing, key));
                        // 鍵を使えるようになった。サーバーの鍵と違えば、そう分かる
                        self.syncing.timing.asked |= matches!(self.syncing.phase, Phase::NoKey(_));
                    }
                    Err(why) => self.sync_page.failure = Some(Failure::NotStarted(Some(why))),
                }
            }
            Reply::Connected(account) => {
                self.sync_page = SyncPage::default();
                self.config.sync_url = Some(account.url.clone());
                self.syncing.forget_server();
                self.syncing.account = Some(account);
                self.syncing.phase = Phase::Ready;
                // 裏にあっても、始めたことは済ませる
                (self.syncing.timing.asked, self.syncing.timing.unsent) = (true, true);
            }
            Reply::NotConnected(why) => self.not_connected(why),
            Reply::Forgotten(url, key) => {
                self.syncing.link = None;
                self.say_forgotten(url, key);
            }
        }
    }

    fn not_connected(&mut self, why: NotConnected) {
        self.syncing.phase = match self.config.sync_url {
            Some(_) => self.syncing.before.clone(),
            None => Phase::NotConnected(why.clone()),
        };
        self.sync_page.failure = Some(Failure::NotConnected(why));
        // 鍵を読めなかったのなら、読み直すと、また OS に許可を求められる
        let was_working = self.syncing.account.is_some();
        self.syncing.timing.not_connected(was_working, self.clock);
        if self.config.sync_url.is_none() {
            self.syncing.link = None;
        }
    }

    fn say_forgotten(&mut self, url: io::Result<()>, key: io::Result<()>) {
        let notice = match (url.err().map(|e| e.to_string()), key.err().map(|e| e.to_string())) {
            (None, None) => return,
            (Some(url), None) => Notice::ConfigNotSaved(url),
            (None, Some(key)) => Notice::KeyNotForgotten(key),
            (Some(url), Some(key)) => Notice::NotDisconnected { url, key },
        };
        self.notice = Some(notice);
    }

    /// スレッドが、頼んだことの途中で終わってしまった。次に頼むときは、新しいスレッドで行う。
    fn thread_died(&mut self) {
        self.syncing.link = None;
        // 終わる前に、記録を進めたかもしれない
        self.syncing.based.clear();
        self.take_copies(unseen_copies(&self.config_dir));
        let timing = &mut self.syncing.timing;
        timing.interrupted(self.clock);
        match self.syncing.doing.take() {
            Some(Doing::Connect) => {
                // どこまで進んだか分からないので、設定を今の接続に戻す
                let _ = Config::set_sync_url(&self.config_file(), self.config.sync_url.as_deref());
                self.not_connected(NotConnected::Broken);
            }
            Some(Doing::Prepare) => self.sync_page.failure = Some(Failure::NotStarted(None)),
            Some(Doing::Forget) => {
                let url = Config::set_sync_url(&self.config_file(), None);
                let _ = Bases::new(self.config_dir.join(BASES)).clear();
                self.say_forgotten(url, Err(io::Error::other("the sync thread stopped")));
            }
            _ => {
                timing.failed(self.clock);
                self.syncing.phase = Phase::Broken;
            }
        }
    }

    /// 同期が作った控えを、知らせるまで覚えておく。
    pub(super) fn take_copies(&mut self, copies: Vec<PathBuf>) {
        let (copies, mut gone): (Vec<_>, Vec<_>) = copies.into_iter().partition(|copy| copy.is_file());
        // メモのフォルダごとなければ、戻るのを待つ。待つ間は同期できないので、増えない
        let away = self.config.folder.as_ref().filter(|folder| !folder.is_dir());
        gone.retain(|copy| away.is_none_or(|folder| !copy.starts_with(folder)));
        if !gone.is_empty() {
            forget_copies(&self.config_dir, &gone);
        }
        if copies.is_empty() {
            return;
        }
        for copy in copies {
            // 知らせを見た後でも、一覧から見つけられるようにする
            let _ = self.recent.touch(&copy);
            if !self.syncing.copies.contains(&copy) {
                self.syncing.copies.push(copy);
            }
        }
        if self.doc.as_ref().is_some_and(|doc| doc.path.is_file()) {
            self.remember();
        }
        self.prune_list();
    }

    /// 前の起動で知らせられなかった控え。
    pub(super) fn take_unseen_copies(&mut self) {
        if self.config.sync_url.is_some() {
            let mut copies = unseen_copies(&self.config_dir);
            copies.retain(|copy| !self.syncing.copies.contains(copy));
            self.take_copies(copies);
        }
    }

    /// 控えを作ったことを知らせる。ほかの知らせは隠さずに、閉じるのを待つ。
    fn show_copies(&mut self) -> bool {
        if !matches!(
            self.notice,
            None | Some(Notice::Conflict(_) | Notice::Kept(_) | Notice::SyncConflict(_))
        ) {
            return false;
        }
        let Some(last) = self.syncing.copies.last().cloned() else { return false };
        self.notice = Some(Notice::SyncConflict(last));
        forget_copies(&self.config_dir, &std::mem::take(&mut self.syncing.copies));
        true
    }

    /// 使う人が、すべての端末から消すと答えた。開いているメモも入っていて、書きかけがなければ、作り直さない。
    fn let_go_of(&mut self, keys: &BTreeSet<String>) {
        let is_asked = self.note_key().is_some_and(|key| keys.contains(&key));
        if is_asked && self.is_missing() && !self.has_unsaved_text() {
            self.let_go = true;
            if self.notice == Some(Notice::Deleted) {
                self.notice = None;
            }
        }
    }

    /// 開いているメモの、同期での `key`。メモのフォルダの外なら None。
    fn note_key(&self) -> Option<String> {
        self.key_of(&self.doc.as_ref()?.path)
    }

    /// `path` の、同期での `key`。メモのフォルダの外なら None。
    pub(super) fn key_of(&self, path: &Path) -> Option<String> {
        self.path_in_folder(path).map(|path| sync::key(&path))
    }

    /// メモのフォルダから見た、`/` で区切った `path`。外なら None。
    pub(super) fn path_in_folder(&self, path: &Path) -> Option<String> {
        let folder = self.config.folder.as_ref()?;
        let path = match path.strip_prefix(folder) {
            Ok(path) => path.to_owned(),
            Err(_) => {
                let above = fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?);
                above.strip_prefix(fs::canonicalize(folder).ok()?).ok()?.to_owned()
            }
        };
        Some(joined(&path))
    }

    /// 名前を変えたら覚える。同期が、新しいファイルと削除ではなく、移動として伝えるため。
    pub(super) fn remember_move(&self, old: &Path, new: &Path) {
        self.remember_moves(&[(old.to_owned(), new.to_owned())]);
    }

    /// `(前, 今)` を、1 度に書いて覚える。
    pub(super) fn remember_moves(&self, moves: &[(PathBuf, PathBuf)]) {
        if self.config.sync_url.is_none() {
            return;
        }
        let keys = |(old, new): &(PathBuf, PathBuf)| self.key_of(old).zip(self.key_of(new));
        let moves: Vec<_> = moves.iter().filter_map(keys).collect();
        if !moves.is_empty() {
            // 覚えられなくても名前は変える。同期では、新しいファイルと削除になる。
            let _ = Moves::add(&self.config_dir.join(MOVES_FILE), &moves);
        }
    }

    /// アプリの中で消したことを覚える。同期が、消してよいか尋ねないため。`path` は、メモのフォルダから見たもの。
    pub(super) fn remember_deletion(&self, path: &str) {
        if self.config.sync_url.is_some() {
            // 覚えられなくても消す。たくさん消したときに、尋ねるようになるだけ。
            let _ = Chosen::add(&self.config_dir.join(DELETIONS_FILE), path);
        }
    }

    /// 消したメモを戻した。
    pub(super) fn forget_deletion(&self, path: &str) {
        let _ = Chosen::forget(&self.config_dir.join(DELETIONS_FILE), path);
    }

    /// 同期で名前が変わったメモを、一覧と戻る・進むの中でも、新しい名前にする。変わったものがあれば true。
    pub(super) fn follow_moves(&mut self) -> bool {
        let moved = std::mem::take(&mut *self.syncing.moved.lock());
        if !moved.is_empty() {
            self.follow_paths(&moved);
            // 前からあるファイルに付いていったなら、題名も違う
            self.read_titles();
        }
        !moved.is_empty()
    }

    /// ほかの端末の内容が届いていれば、一覧と画像に出す。
    fn take_arrived(&mut self) -> bool {
        let files = std::mem::take(&mut *self.syncing.arrived.lock());
        // 前の名前に別のメモが届いていることもあるので、足す前に付いていく
        let has_moved = self.follow_moves();
        if files.is_empty() {
            if has_moved {
                self.prune_list();
            }
            return has_moved;
        }
        self.follow_rename();
        let (images, notes): (Vec<_>, Vec<_>) =
            files.into_iter().partition(|file| Kind::of(&file.to_string_lossy()) == Some(Kind::Image));
        // 監視しているのは、開いているメモのフォルダだけ
        if !images.is_empty() {
            self.images.forget();
        }
        // 覚えられなくても、今の一覧には出る
        let _ = self.recent.arrive(&notes, self.doc.as_ref().map(|doc| doc.path.as_path()));
        self.read_titles();
        self.prune_list();
        true
    }

    fn take_report(&mut self, report: Report) {
        let time = (self.syncing.outside.time)();
        let Syncing { usage, last, skipped, gone, timing, answer, .. } = &mut self.syncing;
        timing.finished(report.stopped.as_ref(), report.work_left, self.clock, time);
        *usage = report.usage.or(*usage);
        *gone = report.gone;
        // つながらずに使わなかった答えは、次の回に使う
        *answer = answer.take().or(report.answer);
        // いっぱいで止まっても、最後まで調べてある
        if matches!(report.stopped, None | Some(Stopped::Full)) {
            *skipped = report.skipped;
        }
        if report.stopped.is_none() {
            *last = Some(now());
        }
        self.syncing.asks = matches!(report.stopped, Some(Stopped::ManyGone(_)));
        self.syncing.phase = report.stopped.map_or(Phase::Ready, Phase::Stopped);

        self.check_disk();
        self.follow_rename();
        self.take_arrived();
        self.prune_list();
        self.take_copies(report.conflicts);
        // なくなっていたメモのフォルダが、戻ったのかもしれない
        self.take_unseen_copies();

        // ほかのメモは、開くときにはファイルがあるので、覚えておかなくてよい
        let open = self.doc.as_ref().map(|doc| (place(&doc.path), doc.path.exists()));
        self.syncing.fates.lock().retain(|file, _| open == Some((file.clone(), false)));
    }

    /// 開いているメモのファイルがない。同期が外したか、名前を変えたのなら true。
    pub(super) fn sync_took_note(&mut self) -> bool {
        let Some(path) = self.doc.as_ref().map(|doc| doc.path.clone()) else { return false };
        if self.syncing.link.is_none() && self.syncing.fates.lock().is_empty() {
            return false;
        }
        let fate = {
            // 名前を変えている途中なら、終わるまで待つ
            let _writing = writing();
            let mut fates = self.syncing.fates.lock();
            fates.remove(&place(&path)).or_else(|| fates.remove(&place(&link_target(&path))))
        };
        match fate {
            None => return false,
            Some(Fate::Renamed(to)) => {
                self.rename_note(to);
                self.check_disk();
            }
            Some(Fate::Removed) => self.note_removed_elsewhere(),
        }
        true
    }

    /// ファイルがまたあれば、同期が外したことは忘れる。
    pub(super) fn note_is_there(&mut self) {
        if let Some(doc) = &self.doc {
            self.syncing.fates.forget_if_there(&doc.path);
        }
    }

    /// 同期が、開いているメモの名前を変えていたら、それに合わせる。
    /// 前の名前のまま保存すると、2 つ目のファイルができる。
    /// 変えていたら true。
    pub(super) fn follow_rename(&mut self) -> bool {
        let Some(doc) = &self.doc else { return false };
        let mut fates = self.syncing.fates.lock();
        if fates.is_empty() {
            return false;
        }
        let place = place(&doc.path);
        if matches!(fates.get(&place), Some(Fate::Renamed(_)))
            && let Some(Fate::Renamed(to)) = fates.remove(&place)
        {
            drop(fates);
            self.rename_note(to);
            return true;
        }
        false
    }

    /// 終了する前に、まだ送っていないものを送る。`LAST_CHANCE` を過ぎたら、curl を終わらせる。
    pub(super) fn finish_sync(&mut self, cleanup: QuitCleanup) {
        self.take_arrived();
        self.count_save();
        let is_hopeless = self.syncing.phase == Phase::Stopped(Stopped::FolderMissing);
        let may_send = self.config.sync_url.is_some()
            && self.syncing.phase != Phase::Connecting
            && matches!(self.syncing.timing.hold, Hold::No | Hold::Until(_));
        if self.syncing.timing.unsent && may_send && !is_hopeless {
            self.start_round();
        }
        // この後の `tick` で、もう 1 度始めない
        let doing = self.syncing.doing.replace(Doing::Quit);
        let Some(mut link) = self.syncing.link.take().filter(|_| doing.is_some()) else {
            return cleanup.finish();
        };
        if doing == Some(Doing::Sync) && !self.syncing.timing.sending {
            // 受け取っているだけなら、次の起動の後でよい
            link.cancel.cancel();
        }
        link.orders = None;
        // この後に届いた名前の変更は、画面に出ない。記録には、画面でなくスレッドが、最後まで付いていかせる
        let moved = std::mem::take(&mut self.syncing.moved);
        let (mut recent, mut pins) = (self.recent.hand_over(), self.pins.hand_over());
        thread::spawn(move || {
            let mut follow = || {
                for (old, new) in std::mem::take(&mut *moved.lock()) {
                    // 覚えられなくても、メモは残っている
                    let _ = recent.rename(&old, &new);
                    let _ = pins.rename(&old, &new);
                }
            };
            link.wait(LAST_CHANCE - CLEAN_UP);
            link.cancel.cancel();
            // 答えない相手を待っていたなら、残りの時間は短いので、分かっている分を先に書く
            follow();
            link.wait(CLEAN_UP / 2);
            follow();
            cleanup.finish();
        });
    }

    /// 待たずに、すぐにやめる。
    pub(super) fn stop_sync(&mut self) {
        self.syncing.link = None;
        self.syncing.doing = Some(Doing::Quit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn next(timing: &Timing, clock: f64) -> Option<f64> {
        timing.due(clock, at(0))
    }

    fn leave(timing: &mut Timing, clock: f64) {
        timing.focused(Window::Main, false, clock, at(0));
    }

    /// `clock` に始めて、すぐに終わった回。
    fn round(timing: &mut Timing, stopped: Option<Stopped>, work_left: bool, clock: f64) {
        timing.started();
        timing.finished(stopped.as_ref(), work_left, clock, at(DAY + 40_000));
    }

    #[test]
    fn a_folder_or_a_plan_that_is_full_is_tried_every_minute() {
        for stopped in [Stopped::Full, Stopped::FolderMissing] {
            let mut timing = Timing::default();
            for _ in 0..3 {
                round(&mut timing, Some(stopped.clone()), true, 10.0);
                assert_eq!(next(&timing, 10.0), Some(70.0));
            }
        }
    }

    /// 更新するまで、何度聞いても同じ。
    #[test]
    fn a_server_that_needs_a_newer_app_waits_for_the_person() {
        let mut timing = Timing::default();
        round(&mut timing, Some(Stopped::NewerServer), true, 10.0);
        timing.returned = true;
        assert_eq!(next(&timing, 10.0), None);
        timing.asked = true;
        assert_eq!(next(&timing, 10.0), Some(10.0));
    }

    /// 送り残しがあれば続けるが、いつまでも残るときに回り続けない。
    #[test]
    fn work_that_is_left_is_continued_soon_but_not_in_a_tight_loop() {
        let mut timing = Timing::default();
        leave(&mut timing, 5.0);
        for delay in [5.0, 10.0, 20.0, 40.0, 60.0, 60.0] {
            round(&mut timing, None, true, 100.0);
            assert_eq!(next(&timing, 100.0), Some(100.0 + delay));
        }
        round(&mut timing, None, false, 100.0);
        assert_eq!(next(&timing, 100.0), None);
        round(&mut timing, None, true, 100.0);
        assert_eq!(next(&timing, 100.0), Some(105.0));
    }

    /// 裏では、送っていないものがある間だけ試す。
    #[test]
    fn a_failure_in_the_background_is_retried_only_to_send() {
        let mut timing = Timing::default();
        round(&mut timing, Some(Stopped::Offline), false, 10.0);
        assert_eq!(next(&timing, 10.0), Some(15.0));
        leave(&mut timing, 10.0);
        assert_eq!(next(&timing, 10.0), None);
        timing.saved(10.0);
        assert_eq!(next(&timing, 10.0), Some(15.0));
        // 送っている途中でやめたら、まだ送っていない
        timing.started();
        timing.interrupted(10.0);
        assert!(timing.unsent);
        // 送っている間の保存は、この回では送っていないかもしれない
        timing.started();
        timing.saved(20.0);
        timing.finished(None, false, 21.0, at(0));
        assert_eq!(next(&timing, 21.0), Some(20.0));
    }

    /// 書いてすぐに離れたら、待たずに送る。
    #[test]
    fn leaving_the_window_sends_at_once() {
        let mut timing = Timing::default();
        round(&mut timing, None, false, 10.0);
        timing.saved(20.0);
        assert_eq!(next(&timing, 20.0), Some(23.0));
        leave(&mut timing, 21.0);
        assert_eq!(next(&timing, 21.0), Some(21.0));
        // 離れるときの保存も、同じ
        round(&mut timing, None, false, 21.0);
        assert_eq!(next(&timing, 21.0), None);
        timing.saved(22.0);
        assert_eq!(next(&timing, 22.0), Some(22.0));
    }

    /// 窓に戻ったら、少し後にもう 1 度だけ確かめる。
    #[test]
    fn a_return_is_checked_once_more() {
        let mut timing = Timing::default();
        round(&mut timing, None, false, 10.0);
        leave(&mut timing, 20.0);
        timing.focused(Window::Main, true, 30.0, at(100));
        assert_eq!(next(&timing, 30.0), Some(30.0));
        round(&mut timing, None, false, 30.0);
        assert_eq!(next(&timing, 30.0), Some(35.0));
        round(&mut timing, None, false, 35.0);
        assert_eq!(next(&timing, 35.0), Some(95.0));
    }

    /// curl を入れれば直るので、つながらないときと同じように、間を延ばしながら試す。
    #[test]
    fn a_problem_with_curl_is_retried_like_being_offline() {
        let mut timing = Timing::default();
        for delay in [5.0, 10.0, 20.0, 40.0, 80.0, 160.0, 300.0, 300.0] {
            round(&mut timing, Some(Stopped::Curl(sync::CurlProblem::Missing)), false, 100.0);
            assert_eq!(next(&timing, 100.0), Some(100.0 + delay));
        }
    }

    #[test]
    fn the_daily_limit_ends_at_midnight_utc() {
        let mut timing = Timing::default();
        round(&mut timing, Some(Stopped::DailyLimit), false, 10.0);
        assert_eq!(timing.hold, Hold::Midnight(at(2 * DAY)));
        assert_eq!(timing.due(10.0, at(2 * DAY - 30)), Some(40.0));
        assert_eq!(timing.due(10.0, at(2 * DAY + 5)), Some(10.0));
        leave(&mut timing, 10.0);
        timing.focused(Window::Main, true, 11.0, at(0));
        assert_eq!(timing.due(11.0, at(2 * DAY - 30)), Some(41.0), "窓に戻っても早くならない");
        timing.asked = true;
        assert_eq!(timing.due(11.0, at(2 * DAY - 30)), Some(11.0));
        assert_eq!(next_midnight(at(DAY)), at(2 * DAY), "ちょうど 0 時なら、次の日");

        // Cloudflare で上限が戻るのは、0 時より少し遅れることがある。次の日までは待たない
        let mut timing = Timing::default();
        for (since, want) in [(1, 15.0), (3_599, 20.0)] {
            timing.started();
            timing.finished(Some(&Stopped::DailyLimit), false, 10.0, at(DAY + since));
            assert_eq!(timing.due(10.0, at(DAY + since)), Some(want));
        }
        timing.started();
        timing.finished(Some(&Stopped::DailyLimit), false, 10.0, at(DAY + 3_600));
        assert_eq!(timing.hold, Hold::Midnight(at(2 * DAY)));
    }

    #[test]
    fn what_the_person_must_fix_is_not_retried() {
        for stopped in
            [Stopped::Unauthorized, Stopped::Misconfigured, Stopped::FolderChanged, Stopped::ManyGone(3)]
        {
            let mut timing = Timing::default();
            round(&mut timing, Some(stopped), true, 10.0);
            timing.saved(10.0);
            leave(&mut timing, 10.0);
            timing.focused(Window::Main, true, 11.0, at(0));
            assert_eq!(next(&timing, 11.0), None);
            timing.asked = true;
            assert_eq!(next(&timing, 11.0), Some(11.0));
        }
    }

    /// 設定の窓との間を移っても、戻ったことにはならない。
    #[test]
    fn moving_between_windows_is_not_a_return() {
        let mut timing = Timing::default();
        round(&mut timing, None, false, 10.0);
        // 先に離れる OS と、先に次の窓が前に出る OS がある
        timing.focused(Window::Main, false, 11.0, at(100));
        timing.focused(Window::Settings, true, 11.0, at(100));
        assert_eq!(next(&timing, 11.0), Some(70.0));
        timing.focused(Window::Main, true, 12.0, at(101));
        timing.focused(Window::Settings, false, 12.0, at(101));
        assert_eq!(next(&timing, 12.0), Some(70.0));
        // ほかのアプリに移り、しばらくして、別の窓に戻った
        timing.focused(Window::Main, false, 13.0, at(102));
        assert_eq!(next(&timing, 13.0), None);
        timing.focused(Window::Settings, true, 13.0, at(110));
        assert_eq!(next(&timing, 13.0), Some(13.0));
    }

    /// 保存する直前に同期が名前を変えても、前の名前のファイルを作らない。
    #[test]
    fn a_rename_just_before_saving_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (notes, config) = (dir.path().join("notes"), dir.path().join("cfg"));
        fs::create_dir_all(&notes).unwrap();
        Config::set_folder(&config.join("config.toml"), &notes).unwrap();
        fs::write(notes.join("t.md"), "a").unwrap();
        let mut state = State::start(config, &["ja".to_owned()]);
        state.open_path(&notes.join("t.md"));
        let (old, new) = (notes.join("t.md"), notes.join("T.md"));
        let (fates, renamed) = (state.syncing.fates.clone(), new.clone());
        let (started, start) = mpsc::channel();
        let sync = thread::spawn(move || {
            let _writing = crate::store::writing_after_others();
            started.send(()).unwrap();
            while !crate::store::is_waiting() {
                thread::yield_now();
            }
            fs::rename(&old, &renamed).unwrap();
            fates.put(&old, Fate::Renamed(renamed));
        });
        start.recv().unwrap();
        state.edit = rune::TextEdit::new("ab");
        state.flush();
        sync.join().unwrap();
        assert_eq!(state.doc.as_ref().unwrap().path, new);
        assert_eq!(fs::read_to_string(&new).unwrap(), "ab");
        assert_eq!(fs::read_dir(&notes).unwrap().count(), 1);
    }

    /// 題名に合わせる直前の保存で、外の変更とまとまって題名が変わったら、前の題名の名前にしない。
    #[test]
    fn a_title_merged_just_before_renaming_does_not_rename() {
        let dir = tempfile::tempdir().unwrap();
        let (notes, config) = (dir.path().join("notes"), dir.path().join("cfg"));
        fs::create_dir_all(&notes).unwrap();
        Config::set_folder(&config.join("config.toml"), &notes).unwrap();
        let note = notes.join("題.md");
        fs::write(&note, "# 題\n卵\n牛乳\n").unwrap();
        let mut state = State::start(config, &["ja".to_owned()]);
        state.open_path(&note);
        let (started, start) = mpsc::channel();
        let file = note.clone();
        let outside = thread::spawn(move || {
            let _writing = crate::store::writing_after_others();
            started.send(()).unwrap();
            while !crate::store::is_waiting() {
                thread::yield_now();
            }
            fs::write(&file, "# 外の題\n# 題\n卵\n牛乳\n").unwrap();
            let file = fs::File::options().write(true).open(file).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
        });
        start.recv().unwrap();
        state.edit = rune::TextEdit::new("# 買い物\n卵\n牛乳\n");
        state.flush();
        outside.join().unwrap();
        assert_eq!(state.doc.as_ref().unwrap().path, note);
        assert_eq!(fs::read_to_string(&note).unwrap(), "# 外の題\n# 買い物\n卵\n牛乳\n");
        assert_eq!(fs::read_dir(&notes).unwrap().count(), 1);
    }

    /// `names` のメモを順に開き、すべてピン留めした画面。
    fn opened(names: &[&str]) -> (tempfile::TempDir, PathBuf, State) {
        let dir = tempfile::tempdir().unwrap();
        let (notes, config) = (dir.path().join("notes"), dir.path().join("cfg"));
        fs::create_dir_all(&notes).unwrap();
        Config::set_folder(&config.join("config.toml"), &notes).unwrap();
        let mut state = State::start(config, &["ja".to_owned()]);
        for name in names {
            let note = notes.join(name);
            fs::write(&note, format!("# {}\n", name.trim_end_matches(".md"))).unwrap();
            state.open_path(&note);
            state.toggle_pin(&note);
        }
        (dir, notes, state)
    }

    /// 同期のスレッドがするように、名前を変えて伝える。
    fn sync_renames(state: &State, old: &Path, new: &Path) {
        fs::rename(old, new).unwrap();
        state.syncing.moved.put(old, new);
        state.syncing.fates.put(old, Fate::Renamed(new.to_owned()));
    }

    /// 同期のスレッドがするように、届いたメモを書いて伝える。
    fn sync_writes(state: &State, file: &Path, text: &str) {
        fs::write(file, text).unwrap();
        state.syncing.arrived.lock().push(file.to_owned());
    }

    /// 1 回のうちに `a→b→c` と変わり、空いた `a` に別のメモが届いても、初めのメモに付いていく。
    #[test]
    fn a_new_note_at_an_old_name_is_not_mistaken_for_the_renamed_one() {
        for is_open in [true, false] {
            for typed in [false, true] {
                let (_dir, notes, mut state) =
                    opened(if is_open { &["d.md", "a.md"] } else { &["a.md", "d.md"] });
                let [a, b, c, d] = ["a.md", "b.md", "c.md", "d.md"].map(|name| notes.join(name));
                let shown = state.edit.text.clone();
                if typed {
                    state.edit = rune::TextEdit::new(format!("{shown}打った"));
                }
                sync_renames(&state, &a, &b);
                sync_renames(&state, &b, &c);
                sync_writes(&state, &a, "# 別\n");
                state.check_disk();
                state.take_arrived();
                let open = state.doc.as_ref().unwrap().path.clone();
                assert_eq!(open, if is_open { c.clone() } else { d.clone() });
                assert!(state.edit.text.starts_with(&shown), "{}", state.edit.text);
                let pins = if is_open { [d, c.clone()] } else { [c.clone(), d] };
                assert_eq!(state.pins.entries(), pins);
                assert!(state.recent.entries().contains(&a) && state.recent.entries().contains(&c));
                assert!(state.titles.contains(&(a.clone(), "別".into())), "{:?}", state.titles);
                state.flush();
                assert_eq!(fs::read_to_string(&a).unwrap(), "# 別\n");
                assert_eq!(fs::read_to_string(open).unwrap(), state.edit.text);
                assert_eq!(state.notice, None);
            }
        }
    }

    /// 届いた別のメモも、同じ名前からまた変わったときは、それぞれの行き先に付いていく。
    #[test]
    fn two_notes_that_leave_the_same_name_are_told_apart() {
        let (_dir, notes, mut state) = opened(&["a.md"]);
        let [a, b, c] = ["a.md", "b.md", "c.md"].map(|name| notes.join(name));
        sync_renames(&state, &a, &b);
        fs::write(&a, "# 別\n").unwrap();
        sync_renames(&state, &a, &c);
        state.check_disk();
        assert_eq!(state.doc.as_ref().unwrap().path, b);
        assert_eq!((state.pins.entries(), state.notice), (&[b][..], None));
    }

    /// 空いた名前を使った新しいメモは、前にその名前だったメモの行き先に付いていかない。
    #[test]
    fn a_note_begun_at_an_old_name_stays_there() {
        for tells_late in [false, true] {
            let (_dir, notes, mut state) = opened(&["買い物.md"]);
            let [old, new] = ["買い物.md", "晩ごはん.md"].map(|name| notes.join(name));
            state.new_note();
            state.edit = rune::TextEdit::new("# 買い物\n別");
            sync_renames(&state, &old, &new);
            if !tells_late {
                state.take_arrived();
            }
            state.flush();
            assert_eq!(state.doc.as_ref().unwrap().path, old);
            assert_eq!(state.recent.entries(), [old.clone(), new.clone()]);
            assert_eq!(state.pins.entries(), std::slice::from_ref(&new));
            state.edit = rune::TextEdit::new("# 買い物\n別の");
            state.flush();
            state.check_disk();
            assert_eq!(state.doc.as_ref().unwrap().path, old);
            assert_eq!(fs::read_to_string(&old).unwrap(), "# 買い物\n別の");
            assert_eq!(fs::read_to_string(&new).unwrap(), "# 買い物\n");
        }
    }

    /// 題名を直して空いた名前になったメモも、前にその名前だったメモの行き先に付いていかない。
    #[test]
    fn a_note_retitled_to_an_old_name_stays_there() {
        let (_dir, notes, mut state) = opened(&["買い物.md", "x.md"]);
        let [old, new] = ["買い物.md", "晩ごはん.md"].map(|name| notes.join(name));
        // 本文は、題名の行にいる間に保存してある
        state.edit = rune::TextEdit::new("# 買い物\n別");
        state.save();
        sync_renames(&state, &old, &new);
        state.flush();
        state.check_disk();
        assert_eq!(state.doc.as_ref().unwrap().path, old);
        assert_eq!(state.pins.entries(), [new.clone(), old.clone()]);
        assert_eq!(state.recent.entries(), [old.clone(), new.clone()]);
        assert_eq!(fs::read_to_string(&old).unwrap(), "# 買い物\n別");
        assert_eq!(fs::read_to_string(&new).unwrap(), "# 買い物\n");
    }

    /// 開いていないメモが、手元に前からあるファイルに変わったら、そのファイルの題名を出す。
    #[test]
    fn a_row_that_moves_to_another_file_shows_its_title() {
        let (_dir, notes, mut state) = opened(&["a.md", "b.md", "d.md"]);
        let [a, b, d] = ["a.md", "b.md", "d.md"].map(|name| notes.join(name));
        state.syncing.moved.put(&a, &b);
        fs::remove_file(&a).unwrap();
        state.take_arrived();
        assert_eq!(state.pinned, [(b, "b".to_owned()), (d, "d".to_owned())]);
    }

    /// 開いているメモの名前が変わっても、同時に届いたメモは、その下に入る。
    #[test]
    fn notes_that_arrive_stay_below_the_renamed_open_note() {
        let (_dir, notes, mut state) = opened(&["a.md"]);
        let [a, b, c] = ["a.md", "b.md", "c.md"].map(|name| notes.join(name));
        sync_renames(&state, &a, &b);
        sync_writes(&state, &c, "# c\n");
        let later = SystemTime::now() + Duration::from_secs(60);
        fs::File::options().write(true).open(&c).unwrap().set_modified(later).unwrap();
        state.take_arrived();
        assert_eq!(state.recent.entries(), [b, c]);
    }

    /// 名前が変わったファイルがもうなくても、一覧から外さずに付いていく。
    #[test]
    fn a_renamed_note_is_not_pruned() {
        let (_dir, notes, mut state) = opened(&["a.md", "d.md"]);
        let [a, b, d] = ["a.md", "b.md", "d.md"].map(|name| notes.join(name));
        sync_renames(&state, &a, &b);
        state.prune_list();
        assert_eq!(state.recent.entries(), [d.clone(), b.clone()]);
        assert_eq!(state.pinned, [(b, "a".to_owned()), (d, "d".to_owned())]);
    }

    /// 取っておいた中身。
    fn bases(state: &State) -> BTreeSet<String> {
        let files = fs::read_dir(state.config_dir.join(BASES)).unwrap();
        files.map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect()
    }

    /// 打って保存する。前の中身を取っておいたら true。
    fn save_keeps(state: &mut State) -> bool {
        let before = state.edit.text.clone();
        state.edit = rune::TextEdit::new(format!("{before}字"));
        assert!(state.save());
        bases(state).contains(&before)
    }

    /// 記録を進めたかもしれない回の後は、答えを使わなくても、届かなくても、初めの保存でまた取る。
    #[test]
    fn a_base_is_kept_again_after_any_round() {
        let (_dir, _, mut state) = opened(&["a.md"]);
        state.config.sync_url = Some("https://example.com".to_owned());
        let stale = |state: &mut State| {
            let report = Box::new(Report::default());
            let account = Account { url: String::new(), key: String::new() };
            state.take_reply(false, Reply::Synced(account, report));
        };
        for end in [stale, State::thread_died] {
            assert!(save_keeps(&mut state));
            assert!(!save_keeps(&mut state));
            end(&mut state);
        }
        assert!(save_keeps(&mut state));
    }

    /// 鍵を持たずに、保管するだけ。
    struct NoKeys;

    impl Keys for NoKeys {
        fn load(&self, _: &Path) -> io::Result<Option<String>> {
            Ok(None)
        }
        fn load_or_make(&self, _: &Path) -> io::Result<String> {
            Ok(String::new())
        }
        fn save(&self, _: &Path, _: &str) -> io::Result<()> {
            Ok(())
        }
        fn forget(&self, _: &Path) -> io::Result<()> {
            Ok(())
        }
    }

    /// 記録がないか、壊れていれば、取っておいた中身を元にするものはない。同じフォルダの記録があれば残す。
    #[test]
    fn connecting_without_a_record_removes_the_bases() {
        for (record, is_kept) in [(None, false), (Some("{"), false), (Some(""), true)] {
            let dir = tempfile::tempdir().unwrap();
            let (folder, config_dir) = (dir.path().join("notes"), dir.path().join("config"));
            fs::create_dir_all(&folder).unwrap();
            fs::create_dir_all(&config_dir).unwrap();
            let file = config_dir.join("sync.json");
            match record {
                Some("") => sync::Record::new("id".into(), &folder).save(&file).unwrap(),
                Some(text) => fs::write(&file, text).unwrap(),
                None => {}
            }
            let server = sync::fake::FakeServer::default();
            let transport = move |_: &Account, _: &Cancel| -> Box<dyn Transport> { Box::new(server.clone()) };
            let outside =
                Outside { transport: Arc::new(transport), keys: Arc::new(NoKeys), ..Outside::default() };
            let mut worker = Worker {
                outside,
                config_dir,
                key: None,
                fates: Fates::default(),
                arrived: Arrived::default(),
                moved: Moved::default(),
                saved: Saved::default(),
                waker: None,
                refused: Refused::default(),
            };
            worker.bases().keep(b"a").unwrap();
            let account = Account { url: "https://example.com".into(), key: "a".repeat(64) };
            assert_eq!(worker.connect(&account, Some(&folder), None, &Cancel::default()), Ok(()));
            assert_eq!(worker.config_dir.join(BASES).exists(), is_kept, "{record:?}");
        }
    }

    /// しばらく前に変わったことにする。
    fn age(file: &Path) {
        let time = SystemTime::now() - Duration::from_secs(60);
        fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
    }

    /// `state` の同期のスレッドがするのと同じことを、`server` に対して、このスレッドでする。
    fn worker_of(state: &State, server: &sync::fake::FakeServer) -> Worker {
        let server = server.clone();
        let transport = move |_: &Account, _: &Cancel| -> Box<dyn Transport> { Box::new(server.clone()) };
        Worker {
            outside: Outside { transport: Arc::new(transport), keys: Arc::new(NoKeys), ..Outside::default() },
            config_dir: state.config_dir.clone(),
            key: Some("a".repeat(64)),
            fates: state.syncing.fates.clone(),
            arrived: state.syncing.arrived.clone(),
            moved: state.syncing.moved.clone(),
            saved: state.syncing.last_saved.clone(),
            waker: None,
            refused: Refused::default(),
        }
    }

    fn sync_with(worker: &mut Worker, notes: &Path) -> Report {
        let round = Round {
            url: "https://example.com".into(),
            folder: notes.to_owned(),
            conflict_label: "競合",
            daily: "daily".into(),
            answer: None,
            is_asked: false,
        };
        let Ok(Reply::Synced(_, report)) = worker.sync(round, &Cancel::default()) else { panic!() };
        *report
    }

    /// ほかの端末が `path` を `text` にした。
    fn put_elsewhere(server: &sync::fake::FakeServer, path: &str, text: &str) {
        let body = text.as_bytes().to_vec();
        let base = server.rows().iter().find(|row| row.path == path).unwrap().seq;
        let hash = rune_sha::hex_lower(&rune_sha::sha256(&body));
        let upload = sync::Upload { path: path.into(), base, hash, modified: None, body };
        Remote::new(server.clone()).put(vec![upload]).remove(0).unwrap();
    }

    /// 画面が最後に保存したのが、同じ中身のほかのメモでも、ほかのアプリが空にするか、途中で切ったメモはまとめない。
    #[test]
    fn a_note_cut_by_another_app_is_not_mistaken_for_another_saved_one() {
        const DAY: &str = "# 2026-12-28\n\n- one\n- two\n- three\n";
        for cut in ["", "\n", "# 2026-12-28\n\n- one\n- t"] {
            for settled in [false, true] {
                let (_dir, notes, mut state) = opened(&["a.md"]);
                let (a, day) = (notes.join("a.md"), notes.join("daily/2026-12-28.md"));
                fs::create_dir(notes.join("daily")).unwrap();
                fs::write(&day, DAY).unwrap();
                state.config.sync_url = Some("https://example.com".to_owned());
                let server = sync::fake::FakeServer::default();
                let mut worker = worker_of(&state, &server);
                assert_eq!(sync_with(&mut worker, &notes).stopped, None);
                state.open_path(&day);
                state.edit = rune::TextEdit::new(format!("{DAY}- four\n"));
                assert!(state.save());
                state.open_path(&a);
                state.edit = rune::TextEdit::new(cut);
                assert!(state.save());
                assert!(state.syncing.last_saved.is(&notes, "a.md", cut.as_bytes()));
                put_elsewhere(&server, "daily/2026-12-28.md", &format!("{DAY}- phone\n"));
                fs::write(&day, cut).unwrap();
                if settled {
                    age(&day);
                }
                let report = sync_with(&mut worker, &notes);
                let case = format!("{cut:?} {settled}");
                assert_eq!((report.stopped, report.work_left), (None, !settled), "{case}");
                let theirs = format!("{DAY}- phone\n");
                assert_eq!(server.body("daily/2026-12-28.md"), Some(theirs.clone().into_bytes()), "{case}");
                if settled {
                    let [copy] = &report.conflicts[..] else { panic!("{case}") };
                    assert_eq!(fs::read_to_string(copy).unwrap(), cut);
                    assert_eq!(fs::read_to_string(&day).unwrap(), theirs);
                } else {
                    assert_eq!((report.conflicts.len(), fs::read_to_string(&day).unwrap()), (0, cut.into()));
                }
            }
        }
    }

    /// 同期に、書き終わっていると伝えるのは、画面がファイルに書いたものだけ。
    #[test]
    fn only_a_text_the_screen_has_written_counts_as_saved() {
        let (_dir, notes, mut state) = opened(&["a.md"]);
        let (note, saved) = (notes.join("a.md"), state.syncing.last_saved.clone());
        let is_written = || saved.is(&notes, "a.md", &fs::read(&note).unwrap());
        let edit = |state: &mut State, text: &str| {
            state.edit = rune::TextEdit::new(text);
            state.save()
        };
        assert!(edit(&mut state, "# a\n1\n2\n3\n"));
        assert!(!is_written(), "同期がオフなら覚えない");
        state.config.sync_url = Some("https://example.com".to_owned());
        assert!(edit(&mut state, "# a\n1\n2\n3\n4\n"));
        assert!(is_written());
        // ほかのアプリが書いたもの。手元の変更がもう入っていれば、読むだけ
        fs::write(&note, "# a\n1\nB\n3\nD\n").unwrap();
        age(&note);
        assert!(!is_written());
        assert!(edit(&mut state, "# a\n1\n2\n3\nD\n"));
        assert_eq!(state.edit.text, "# a\n1\nB\n3\nD\n");
        assert!(!is_written());
        // まとめて書いた
        fs::write(&note, "# a\nA\nB\n3\nD\n").unwrap();
        age(&note);
        assert!(edit(&mut state, "# a\n1\nB\n3\nD\nE\n"));
        let all = "# a\nA\nB\n3\nD\nE\n";
        assert_eq!(fs::read_to_string(&note).unwrap(), all);
        assert!(is_written());
        // 同じ中身でも、ほかのメモか、ほかのフォルダなら違う。同じ場所を指す、別の書き方なら同じ
        let is = |folder: &Path, path: &str| saved.is(folder, path, all.as_bytes());
        assert!(is(&notes, "A.md"));
        assert!(!is(&notes, "b.md") && !is(&notes, "daily/a.md") && !is(&notes.join("daily"), "a.md"));

        // 名前が変わったか、つなぎ直したか、やめたか、フォルダを替えたら、忘れる。ほかのメモの名前なら、覚えている
        state.follow_path(&notes.join("b.md"), &notes.join("c.md"));
        assert!(is_written());
        for (old, new) in [("a.md", "b.md"), ("b.md", "A.md")] {
            state.follow_path(&notes.join(old), &notes.join(new));
            assert!(saved.lock().is_none(), "{old}");
            state.follow_path(&notes.join(new), &note);
            assert!(edit(&mut state, &format!("{all}{old}\n")));
            assert!(is_written());
        }
        let account = || Account { url: "https://example.com".into(), key: String::new() };
        let ends: [&dyn Fn(&mut State); 3] = [
            &|state| state.take_reply(true, Reply::Connected(account())),
            &|state| state.syncing.forget_server(),
            &|state| state.use_folder(&notes.join("other")),
        ];
        for (at, end) in ends.into_iter().enumerate() {
            assert!(edit(&mut state, &format!("{all}{at}\n")));
            assert!(is_written(), "{at}");
            end(&mut state);
            assert!(saved.lock().is_none(), "{at}");
        }
    }

    /// 打っている間に、同期が、保存したばかりの中身とほかの端末の変更をまとめて書いた。打った文字も、次の保存で入る。
    #[test]
    fn a_merge_that_lands_under_unsaved_typing_is_combined_with_it() {
        const TEXT: &str = "# a\n1\n2\n3\n4\n";
        let (_dir, notes, mut state) = opened(&["a.md"]);
        let note = notes.join("a.md");
        state.config.sync_url = Some("https://example.com".to_owned());
        state.edit = rune::TextEdit::new(TEXT);
        assert!(state.save());
        let server = sync::fake::FakeServer::default();
        let mut worker = worker_of(&state, &server);
        let mut sync = || {
            let report = sync_with(&mut worker, &notes);
            assert_eq!((report.stopped, report.work_left, report.conflicts), (None, false, vec![]));
        };
        sync();
        // 画面が答えを受け取ったのと同じ。次の保存で、また取っておく
        state.syncing.based.clear();
        put_elsewhere(&server, "a.md", &TEXT.replace('1', "一"));

        state.edit = rune::TextEdit::new(TEXT.replace('3', "三"));
        assert!(state.save());
        // まだ保存していない
        state.edit = rune::TextEdit::new(TEXT.replace('3', "三") + "5\n");
        sync();
        assert_eq!(fs::read_to_string(&note).unwrap(), "# a\n一\n2\n三\n4\n");
        age(&note);
        state.check_disk();
        state.flush();
        let all = "# a\n一\n2\n三\n4\n5\n";
        assert_eq!((&*state.edit.text, &*fs::read_to_string(&note).unwrap()), (all, all));
        assert_eq!((fs::read_dir(&notes).unwrap().count(), &state.notice), (1, &None));
        sync();
        assert_eq!(fs::read_to_string(&note).unwrap(), all);
    }

    /// 同期と同じ決まりで、デイリーノートを見分ける。
    #[test]
    fn daily_notes_are_told_the_same_way_as_in_sync() {
        let (_dir, notes, mut state) = opened(&["a.md"]);
        for daily in ["daily", "./Daily/", "DAILY"] {
            state.config.daily = daily.to_owned();
            assert!(state.is_daily(&notes.join("daily/2026-12-28.md")), "{daily}");
            for other in ["2026-12-28.md", "daily/a.md", "daily/2026-12-28.txt", "daily/x/2026-12-28.md"] {
                assert!(!state.is_daily(&notes.join(other)), "{daily} {other}");
            }
        }
    }

    /// 同期をやめている途中でスレッドが終わっても、取っておいた中身を残さない。
    #[test]
    fn bases_are_removed_even_if_the_thread_dies_while_stopping() {
        let (_dir, _, mut state) = opened(&["a.md"]);
        state.config.sync_url = Some("https://example.com".to_owned());
        assert!(save_keeps(&mut state));
        state.config.sync_url = None;
        state.syncing.doing = Some(Doing::Forget);
        state.thread_died();
        assert!(!state.config_dir.join(BASES).exists());
    }

    /// 前の名前に届いた別のメモを開いたら、そのメモを出す。
    #[test]
    fn a_new_note_at_an_old_name_can_be_opened() {
        let (_dir, notes, mut state) = opened(&["a.md", "d.md"]);
        let [a, b, d] = ["a.md", "b.md", "d.md"].map(|name| notes.join(name));
        sync_renames(&state, &a, &b);
        sync_writes(&state, &a, "# 別\n");
        // 届いたことに、画面が気づく前
        state.open_path(&a);
        state.check_disk();
        assert_eq!((&state.doc.as_ref().unwrap().path, &*state.edit.text), (&a, "# 別\n"));
        assert_eq!(state.recent.entries(), [a, d, b.clone()]);
        // 名前が変わったことに画面が気づく前でも、戻れる
        sync_renames(&state, &b, &notes.join("c.md"));
        state.trail.0.push(b);
        state.travel(false);
        assert_eq!(state.doc.as_ref().unwrap().path, notes.join("c.md"));
    }
}
