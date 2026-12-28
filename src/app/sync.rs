//! アプリを開いている間の同期。
//! いつ同期するかは画面の側の `Timing` が決め、通信とファイルと鍵は、1 つのスレッドが頼まれた順に扱う。
//! スレッドがあるのは、つないでいる間だけ。
use super::state::{Notice, State, now};
use crate::store::{Config, WRITES, link_target};
use crate::sync::{
    self, Account, Answer, Cancel, Curl, Hooks, Kind, Places, Remote, Report, Stopped, Transport, Usage,
    start_over, stopped,
};
use jiff::civil::DateTime;
use rune::{QuitCleanup, Waker};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// 起動してから、初めて同期するまでの秒数。
const START: f64 = 2.0;
/// 保存してから送るまでの秒数。書き続けている間は、次の保存から数え直す。
const AFTER_SAVE: f64 = 3.0;
/// 窓が前にある間の間隔。
const EVERY: f64 = 60.0;
/// うまくいかなかった後に待つ秒数。失敗が続けば、倍にしていく。
const RETRY: f64 = 5.0;
const LONGEST_RETRY: f64 = 300.0;
/// 終了するときに、同期が済むのを待つ時間の全体。
pub(super) const LAST_CHANCE: Duration = Duration::from_secs(2);
/// そのうち、curl を終わらせて片付けるための時間。
const CLEAN_UP: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Phase {
    /// つないでいない。
    #[default]
    Off,
    Connecting,
    /// つなげなかった。前の接続があれば、そのまま使い、次の同期でこの表示は変わる。
    NotConnected(NotConnected),
    /// 次の同期を待っている。
    Ready,
    Syncing,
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
    fn save(&self, config_dir: &Path, key: &str) -> io::Result<()>;
    fn forget(&self, config_dir: &Path) -> io::Result<()>;
}

struct SystemKeys;

impl Keys for SystemKeys {
    fn load(&self, config_dir: &Path) -> io::Result<Option<String>> {
        sync::load_key(config_dir)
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
        let curl = |account: &Account, cancel: &Cancel| -> Box<dyn Transport> {
            Box::new(Curl::new(&account.url, &account.key).with_cancel(cancel.clone()))
        };
        Outside { transport: Arc::new(curl), keys: Arc::new(SystemKeys), time: Arc::new(SystemTime::now) }
    }
}

/// 同期の様子。
#[derive(Default)]
pub struct Syncing {
    pub phase: Phase,
    pub usage: Option<Usage>,
    /// 最後に、すべて同期し終えた時刻。
    pub last: Option<DateTime>,
    /// 名前か大きさのために、同期していないファイル。
    pub skipped: Vec<String>,
    /// `ManyGone` で尋ねているファイル。`Answer::DeleteEverywhere` に、そのまま入れて返す。
    pub gone: BTreeSet<String>,
    pub outside: Outside,
    /// 使っている接続先。鍵を読んだ後だけある。
    account: Option<Account>,
    link: Option<Link>,
    /// スレッドの答えを待っている。
    is_busy: bool,
    /// つなぐか、やめるたびに増やす。前に頼んだことの答えを見分ける。
    turn: u64,
    timing: Timing,
    /// 前の `tick` の後に、保存した。
    saved: bool,
    /// 次の 1 回にだけ使う。
    answer: Option<Answer>,
    fates: Fates,
    waker: Option<Waker>,
}

impl Syncing {
    pub(super) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// 裏で、同期か、つなぐことか、鍵を消すことをしている。
    pub fn is_busy(&self) -> bool {
        self.is_busy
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

    /// 前に頼んだことをやめ、新しく頼み直せるようにする。
    fn turn_over(&mut self) {
        if let Some(link) = &mut self.link {
            std::mem::take(&mut link.cancel).cancel();
        }
        self.turn += 1;
        self.timing.interrupted();
    }

    /// 前のサーバーのことを忘れる。
    fn forget_server(&mut self) {
        (self.usage, self.last, self.account, self.answer) = (None, None, None, None);
        self.skipped.clear();
        self.gone.clear();
        self.timing = Timing { in_front: self.timing.in_front, soon: None, ..Timing::default() };
    }

    fn order(&mut self, config_dir: &Path, job: Job) {
        let link = self.link.get_or_insert_with(|| {
            let worker = Worker {
                outside: self.outside.clone(),
                config_dir: config_dir.to_owned(),
                key: None,
                fates: self.fates.clone(),
            };
            Link::new(worker, self.waker.clone())
        });
        let order = Order { turn: self.turn, cancel: link.cancel.clone(), job };
        if let Some(orders) = &link.orders {
            // スレッドは、`link` を捨てるまで終わらない
            let _ = orders.send(order);
        }
        self.is_busy = true;
    }
}

/// いつ同期するか。時刻は `State::tick` の秒数。
struct Timing {
    in_front: bool,
    /// 使う人が頼んだ。何があっても、すぐに試す。
    asked: bool,
    /// 窓に戻った。
    returned: bool,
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
            in_front: true,
            asked: false,
            returned: false,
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
        let is_wanted = self.in_front || self.unsent;
        match self.hold {
            Hold::No => {
                let regular = self.in_front.then_some(self.regular);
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

    fn focused(&mut self, in_front: bool, clock: f64) {
        // 起動したときに前に出たのは、戻ったのではない
        self.returned |= in_front && !self.in_front && clock >= START;
        self.in_front = in_front;
    }

    fn saved(&mut self, clock: f64) {
        self.after_save = Some(clock + AFTER_SAVE);
        self.unsent = true;
    }

    fn started(&mut self) {
        (self.asked, self.returned, self.soon, self.after_save) = (false, false, None, None);
        self.sending = std::mem::take(&mut self.unsent);
    }

    /// 始めた回の答えを、受け取らないことにした。
    fn interrupted(&mut self) {
        self.unsent |= std::mem::take(&mut self.sending);
    }

    fn finished(&mut self, stopped: Option<&Stopped>, work_left: bool, clock: f64, time: SystemTime) {
        let was_sending = std::mem::take(&mut self.sending);
        self.unsent |= work_left || was_sending && stopped.is_some();
        self.regular = clock + EVERY;
        let delay = |times: u32, longest: f64| (RETRY * f64::from(1 << times.min(10))).min(longest);
        self.hold = match stopped {
            None => {
                self.failures = 0;
                self.soon = work_left.then(|| clock + delay(self.leftovers, EVERY));
                self.leftovers = if work_left { self.leftovers + 1 } else { 0 };
                Hold::No
            }
            // 待てば直るかもしれないが、急いでも変わらない
            Some(Stopped::Full | Stopped::FolderMissing) => {
                self.failures = 0;
                Hold::No
            }
            Some(Stopped::Offline | Stopped::Disk(_) | Stopped::Server(_)) => {
                self.failures += 1;
                Hold::Until(clock + delay(self.failures - 1, LONGEST_RETRY))
            }
            Some(Stopped::DailyLimit) => Hold::Midnight(next_midnight(time)),
            Some(
                Stopped::Unauthorized
                | Stopped::Misconfigured
                | Stopped::FolderChanged
                | Stopped::ManyGone(_),
            ) => Hold::Person,
        };
    }

    fn without_key(&mut self) {
        self.interrupted();
        self.hold = Hold::Person;
    }
}

/// 次の UTC 0 時。
fn next_midnight(time: SystemTime) -> SystemTime {
    const DAY: u64 = 86_400;
    let since = time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    SystemTime::UNIX_EPOCH + Duration::from_secs((since / DAY + 1) * DAY)
}

/// 同期が、開いているかもしれないメモにしたこと。
enum Fate {
    /// ほかの端末で消されたので、外した。
    Removed,
    /// 大文字と小文字だけが違う、この名前に変えた。
    Renamed(PathBuf),
}

/// 同期のスレッドが、画面に先に伝えておくこと。鍵は `place`。
#[derive(Clone, Default)]
struct Fates(Arc<Mutex<HashMap<String, Fate>>>);

impl Fates {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Fate>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn put(&self, file: &Path, fate: Fate) {
        self.lock().insert(place(file), fate);
    }

    /// ファイルがまたあれば、外したことは忘れる。
    fn forget_if_there(&self, file: &Path) {
        if self.lock().is_empty() {
            return;
        }
        // 外すと伝えてから外すまでの間に、忘れてはいけない
        let _writing = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
        let mut fates = self.lock();
        if file.exists() && matches!(fates.get(&place(file)), Some(Fate::Removed)) {
            fates.remove(&place(file));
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
    fn new(mut worker: Worker, waker: Option<Waker>) -> Link {
        let ((orders, next), (answers, replies)) = (mpsc::channel::<Order>(), mpsc::channel());
        thread::spawn(move || {
            for Order { turn, cancel, job } in next {
                let reply = worker.work(job, &cancel);
                if answers.send((turn, reply)).is_err() {
                    return;
                }
                if let Some(wake) = &waker {
                    wake();
                }
            }
        });
        Link { orders: Some(orders), replies, cancel: Cancel::default() }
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

struct Order {
    turn: u64,
    cancel: Cancel,
    job: Job,
}

enum Job {
    Sync(Round),
    /// `old_url` は、うまくいかなければ戻す、今の設定。
    Connect {
        account: Account,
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
}

enum Reply {
    Synced(Account, Report),
    NoKey(KeyProblem),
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
}

impl Worker {
    fn work(&mut self, job: Job, cancel: &Cancel) -> Reply {
        match job {
            Job::Sync(round) => self.sync(round, cancel).unwrap_or_else(Reply::NoKey),
            Job::Connect { account, folder, old_url } => {
                match self.connect(&account, folder.as_deref(), old_url.as_deref(), cancel) {
                    Ok(()) => Reply::Connected(account),
                    Err(why) => Reply::NotConnected(why),
                }
            }
            Job::Forget => {
                self.key = None;
                // 鍵を消すのは待たされることがある。先に設定を消せば、途中で終わっても、次に同期しない
                let url = Config::set_sync_url(&self.config_file(), None);
                Reply::Forgotten(url, self.outside.keys.forget(&self.config_dir))
            }
        }
    }

    fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    fn record_file(&self) -> PathBuf {
        self.config_dir.join("sync.json")
    }

    fn load_key(&self) -> Result<String, KeyProblem> {
        self.outside.keys.load(&self.config_dir)?.ok_or(KeyProblem::Missing)
    }

    fn sync(&mut self, round: Round, cancel: &Cancel) -> Result<Reply, KeyProblem> {
        let key = match self.key.clone() {
            Some(key) => key,
            None => self.load_key()?,
        };
        self.key = Some(key.clone());
        let account = Account { url: round.url, key };
        let remote = Remote::new((self.outside.transport)(&account, cancel));
        let places = Places {
            folder: round.folder,
            record: self.record_file(),
            removed: self.config_dir.join("removed"),
            windows: cfg!(windows),
        };
        let hooks = Hooks {
            stop: &|| cancel.is_cancelled(),
            removing: &|file| self.fates.put(file, Fate::Removed),
            renamed: &|old, new| self.fates.put(old, Fate::Renamed(new.to_owned())),
        };
        let report =
            sync::sync(&places, &remote, round.conflict_label, &round.daily, round.answer, now(), &hooks);
        Ok(Reply::Synced(account, report))
    }

    /// サーバーに確かめてから覚える。途中でできなければ、前の接続に戻す。
    fn connect(
        &mut self,
        account: &Account,
        folder: Option<&Path>,
        old_url: Option<&str>,
        cancel: &Cancel,
    ) -> Result<(), NotConnected> {
        let remote = Remote::new((self.outside.transport)(account, cancel));
        remote.status().map_err(|e| NotConnected::Server(stopped(e)))?;
        if cancel.is_cancelled() {
            return Err(NotConnected::Server(Stopped::Offline));
        }
        let (keys, dir) = (&self.outside.keys, &self.config_dir);
        let old_key = self.key.clone().or_else(|| keys.load(dir).ok().flatten());
        keys.save(dir, &account.key).map_err(|e| NotConnected::Key(e.into()))?;
        let file = self.config_file();
        let written = Config::set_sync_url(&file, Some(&account.url)).and_then(|()| {
            let over = folder.map_or(Ok(()), |to| start_over(&self.record_file(), to, SystemTime::now()));
            // 戻せなければ、これ以上できることはない
            over.inspect_err(|_| drop(Config::set_sync_url(&file, old_url)))
        });
        if let Err(e) = written {
            let _ = match old_key {
                Some(old) => keys.save(dir, &old),
                None => keys.forget(dir),
            };
            return Err(NotConnected::Settings(e.to_string()));
        }
        self.key = Some(account.key.clone());
        Ok(())
    }
}

impl State {
    /// すぐに同期する。止まっていても試す。
    pub fn sync_now(&mut self) {
        self.syncing.timing.asked = true;
    }

    /// サーバーに確かめ、鍵と接続先を覚えて、すぐに同期する。できなければ、前の接続のまま。
    pub fn connect(&mut self, account: Account) {
        if self.syncing.phase == Phase::Connecting {
            return;
        }
        self.syncing.turn_over();
        self.syncing.phase = Phase::Connecting;
        let (folder, old_url) = (self.config.folder.clone(), self.config.sync_url.clone());
        self.syncing.order(&self.config_dir, Job::Connect { account, folder, old_url });
    }

    /// 同期をやめ、鍵と接続先を忘れる。メモは、この端末にもサーバーにも残る。
    pub fn disconnect(&mut self) {
        if self.config.sync_url.is_none() && self.syncing.phase != Phase::Connecting {
            // つなげなかった知らせだけが残っている
            self.syncing.phase = Phase::Off;
            return;
        }
        self.config.sync_url = None;
        self.syncing.turn_over();
        self.syncing.forget_server();
        self.syncing.phase = Phase::Off;
        self.syncing.order(&self.config_dir, Job::Forget);
        self.end_many_gone();
    }

    /// `ManyGone` への答え。次の 1 回にだけ効く。
    pub fn answer_many_gone(&mut self, answer: Answer) {
        self.syncing.answer = Some(answer);
        self.end_many_gone();
        self.sync_now();
    }

    fn end_many_gone(&mut self) {
        if matches!(self.notice, Some(Notice::ManyGone(_))) {
            self.notice = None;
        }
    }

    pub(super) fn sync_focus(&mut self, in_front: bool) {
        self.syncing.timing.focused(in_front, self.clock);
    }

    /// 次に同期する時刻。同期していなければ、起きる理由を作らない。
    pub(super) fn sync_due(&self) -> Option<f64> {
        let s = &self.syncing;
        let can_sync = self.config.sync_url.is_some() && self.config.folder.is_some() && !s.is_busy;
        can_sync.then(|| s.timing.due(self.clock, (s.outside.time)())).flatten()
    }

    /// 届いた答えを画面に出し、時刻が来ていれば次の同期を始める。
    pub(super) fn take_synced(&mut self) -> bool {
        if self.config.sync_url.is_none() && self.syncing.link.is_none() {
            return false;
        }
        self.count_save();
        if self.is_composing() || self.field().is_some_and(|field| field.is_composing()) {
            return false;
        }
        let mut redraw = false;
        while let Some((turn, reply)) = self.syncing.link.as_ref().and_then(|l| l.replies.try_recv().ok()) {
            self.take_reply(turn == self.syncing.turn, reply);
            redraw = true;
        }
        // 取り込むときに保存することもある
        self.count_save();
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
        };
        self.syncing.phase = Phase::Syncing;
        self.syncing.timing.started();
        self.syncing.order(&self.config_dir, Job::Sync(round));
    }

    fn take_reply(&mut self, is_current: bool, reply: Reply) {
        if let Reply::Forgotten(url, key) = &reply {
            if let Err(e) = url {
                self.notice = Some(Notice::ConfigNotSaved(e.to_string()));
            } else if let Err(e) = key {
                self.notice = Some(Notice::KeyNotForgotten(e.to_string()));
            }
        }
        if !is_current {
            return;
        }
        self.syncing.is_busy = false;
        match reply {
            Reply::Synced(account, report) => {
                self.syncing.account = Some(account);
                self.take_report(report);
            }
            Reply::NoKey(problem) => {
                self.syncing.phase = Phase::NoKey(problem);
                self.syncing.timing.without_key();
            }
            Reply::Connected(account) => {
                self.config.sync_url = Some(account.url.clone());
                self.syncing.forget_server();
                self.syncing.account = Some(account);
                self.syncing.phase = Phase::Ready;
                // 裏にあっても、始めたことは済ませる
                (self.syncing.timing.asked, self.syncing.timing.unsent) = (true, true);
                self.end_many_gone();
            }
            Reply::NotConnected(why) => {
                self.syncing.phase = Phase::NotConnected(why);
                if self.config.sync_url.is_none() {
                    self.syncing.link = None;
                } else {
                    // 理由を読む間は、前の接続に戻らない
                    self.syncing.timing.regular = self.clock + EVERY;
                }
            }
            Reply::Forgotten(..) => self.syncing.link = None,
        }
    }

    fn take_report(&mut self, report: Report) {
        let time = (self.syncing.outside.time)();
        let Syncing { usage, last, skipped, gone, timing, phase, .. } = &mut self.syncing;
        timing.finished(report.stopped.as_ref(), report.work_left, self.clock, time);
        *usage = report.usage.or(*usage);
        *gone = report.gone;
        if report.stopped.is_none() {
            (*last, *skipped) = (Some(now()), report.skipped);
        }
        let many_gone = match report.stopped {
            Some(Stopped::ManyGone(count)) => Some(count),
            _ => None,
        };
        *phase = report.stopped.map_or(Phase::Ready, Phase::Stopped);

        // 監視しているのは、開いているメモのフォルダだけ
        if report.written.iter().any(|file| Kind::of(&file.to_string_lossy()) == Some(Kind::Image)) {
            self.images.forget();
        }
        self.check_disk();
        self.follow_rename();
        if let Some(copy) = report.conflicts.last() {
            // 知らせを見る前に終了しても、一覧から見つけられるようにする。
            let _ = self.recent.touch(copy);
            if self.doc.as_ref().is_some_and(|doc| doc.path.is_file()) {
                self.remember();
            }
        }
        if !report.written.is_empty() {
            self.read_titles();
        }
        self.prune_list();

        // ほかのメモは、開くときにはファイルがあるので、覚えておかなくてよい
        let open = self.doc.as_ref().map(|doc| (place(&doc.path), doc.path.exists()));
        self.syncing.fates.lock().retain(|file, _| open == Some((file.clone(), false)));

        self.end_many_gone();
        // 文章をなくすかもしれない知らせは、隠さない
        if !matches!(self.notice, Some(Notice::SaveFailed(_) | Notice::RemovedElsewhere)) {
            let copy = report.conflicts.into_iter().next_back().map(Notice::Conflict);
            self.notice = many_gone.map(Notice::ManyGone).or(copy).or(self.notice.take());
        }
    }

    /// 開いているメモのファイルがない。同期が外したか、名前を変えたのなら true。
    pub(super) fn sync_took_note(&mut self) -> bool {
        let Some(path) = self.doc.as_ref().map(|doc| doc.path.clone()) else { return false };
        if self.syncing.link.is_none() && self.syncing.fates.lock().is_empty() {
            return false;
        }
        let fate = {
            // 名前を変えている途中なら、終わるまで待つ
            let _writing = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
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
    /// 前の名前のまま保存すると、大文字と小文字を区別するディスクでは、2 つ目のファイルができる。
    pub(super) fn follow_rename(&mut self) {
        let Some(doc) = &self.doc else { return };
        let mut fates = self.syncing.fates.lock();
        if fates.is_empty() {
            return;
        }
        let place = place(&doc.path);
        if matches!(fates.get(&place), Some(Fate::Renamed(_)))
            && let Some(Fate::Renamed(to)) = fates.remove(&place)
        {
            drop(fates);
            self.rename_note(to);
        }
    }

    /// 終了する前に、まだ送っていないものを送る。`LAST_CHANCE` を過ぎたら、curl を終わらせる。
    pub(super) fn finish_sync(&mut self, cleanup: QuitCleanup) {
        self.count_save();
        let is_hopeless =
            matches!(self.syncing.phase, Phase::Stopped(Stopped::Full | Stopped::FolderMissing));
        let may_send = self.config.sync_url.is_some()
            && self.syncing.phase != Phase::Connecting
            && matches!(self.syncing.timing.hold, Hold::No | Hold::Until(_));
        if self.syncing.timing.unsent && may_send && !is_hopeless {
            self.start_round();
        }
        // この後の `tick` で、もう 1 度始めない
        let is_busy = std::mem::replace(&mut self.syncing.is_busy, true);
        let Some(mut link) = self.syncing.link.take().filter(|_| is_busy) else { return cleanup.finish() };
        link.orders = None;
        thread::spawn(move || {
            link.wait(LAST_CHANCE - CLEAN_UP);
            link.cancel.cancel();
            link.wait(CLEAN_UP / 2);
            cleanup.finish();
        });
    }

    /// 待たずに、すぐにやめる。
    pub(super) fn stop_sync(&mut self) {
        self.syncing.link = None;
        self.syncing.is_busy = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
    }

    fn next(timing: &Timing, clock: f64) -> Option<f64> {
        timing.due(clock, at(0))
    }

    /// `clock` に始めて、すぐに終わった回。
    fn round(timing: &mut Timing, stopped: Option<Stopped>, work_left: bool, clock: f64) {
        timing.started();
        timing.finished(stopped.as_ref(), work_left, clock, at(DAY + 100));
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

    /// 送り残しがあれば続けるが、いつまでも残るときに回り続けない。
    #[test]
    fn work_that_is_left_is_continued_soon_but_not_in_a_tight_loop() {
        let mut timing = Timing::default();
        timing.focused(false, 5.0);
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
        timing.focused(false, 10.0);
        assert_eq!(next(&timing, 10.0), None);
        timing.saved(10.0);
        assert_eq!(next(&timing, 10.0), Some(15.0));
        // 送っている途中でやめたら、まだ送っていない
        timing.started();
        timing.interrupted();
        assert!(timing.unsent);
        // 送っている間の保存は、この回では送っていないかもしれない
        timing.started();
        timing.saved(20.0);
        timing.finished(None, false, 21.0, at(0));
        assert_eq!(next(&timing, 21.0), Some(23.0));
    }

    #[test]
    fn the_daily_limit_ends_at_midnight_utc() {
        let mut timing = Timing::default();
        round(&mut timing, Some(Stopped::DailyLimit), false, 10.0);
        assert_eq!(timing.hold, Hold::Midnight(at(2 * DAY)));
        assert_eq!(timing.due(10.0, at(2 * DAY - 30)), Some(40.0));
        assert_eq!(timing.due(10.0, at(2 * DAY + 5)), Some(10.0));
        timing.focused(false, 10.0);
        timing.focused(true, 11.0);
        assert_eq!(timing.due(11.0, at(2 * DAY - 30)), Some(41.0), "窓に戻っても早くならない");
        timing.asked = true;
        assert_eq!(timing.due(11.0, at(2 * DAY - 30)), Some(11.0));
        assert_eq!(next_midnight(at(DAY)), at(2 * DAY), "ちょうど 0 時なら、次の日");
    }

    #[test]
    fn what_the_person_must_fix_is_not_retried() {
        for stopped in
            [Stopped::Unauthorized, Stopped::Misconfigured, Stopped::FolderChanged, Stopped::ManyGone(3)]
        {
            let mut timing = Timing::default();
            round(&mut timing, Some(stopped), true, 10.0);
            timing.saved(10.0);
            timing.focused(false, 10.0);
            timing.focused(true, 11.0);
            assert_eq!(next(&timing, 11.0), None);
            timing.asked = true;
            assert_eq!(next(&timing, 11.0), Some(11.0));
        }
    }
}
