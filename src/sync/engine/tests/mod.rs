//! 同期のテストで使う、端末と、つながらなくなったりするサーバー。
mod doubts;
mod full;
mod many_gone;
mod merge;
mod moves;
mod random;
mod table;

use super::super::fake::FakeServer;
use super::super::files::join;
use super::super::{Bases, Chosen, Method, Moves, Offline, Request, Response, Upload};
use super::*;
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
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
        fs::create_dir(at("config")).unwrap();
        Device {
            places: Places {
                moves: moves_file(&folder),
                chosen: folder.with_file_name("config").join("deletions.txt"),
                bases: bases_folder(&folder),
                folder,
                record,
                removed,
                windows: false,
            },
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

    /// ほかのアプリが書いたのと同じ。前の中身を取っておかない。
    fn write(&self, path: &str, text: &str) {
        fs::create_dir_all(self.at(path).parent().unwrap()).unwrap();
        fs::write(self.at(path), text).unwrap();
    }

    /// 画面が保存したのと同じ。今の中身を取っておいてから書く。その後で、しばらくたったことにする。
    fn edit(&self, path: &str, text: &str) {
        if let Ok(before) = fs::read(self.at(path)) {
            Bases::new(self.places.bases.clone()).keep(&before).unwrap();
        }
        self.write(path, text);
        self.settle(path);
    }

    /// ほかのアプリが書いてから、しばらくたったことにする。変わったばかりのファイルは、まとめるのを待つため。
    fn settle(&self, path: &str) {
        date(&self.at(path), SystemTime::now() - Duration::from_secs(60));
    }

    /// 取っておいた、書き換える前の中身。
    fn bases(&self) -> BTreeSet<String> {
        tree(&self.places.bases).into_values().collect()
    }

    /// 取っておいた中身を、ずっと前に置いたことにする。`prune` は、新しいものを残すため。
    fn age_bases(&self) {
        files_in(&self.places.bases).values().for_each(|file| make_old(file, 0));
    }

    fn delete(&self, path: &str) {
        fs::remove_file(self.at(path)).unwrap();
    }

    /// 使う人が、アプリの中で消した。
    fn choose(&self, path: &str) {
        Chosen::add(&self.places.chosen, path).unwrap();
        self.delete(path);
    }

    /// 画面で題名を直したときと同じ。名前を変えて覚え、`text` を保存する。
    fn retitle(&self, old: &str, new: &str, text: &str) {
        fs::rename(self.at(old), self.at(new)).unwrap();
        Moves::add(&self.places.moves, &[(key(old), key(new))]).unwrap();
        self.write(new, text);
    }

    fn moves(&self) -> Moves {
        Moves::load(&self.places.moves)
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
        let run =
            || sync(&self.places, &remote, &mut refused, "競合", "daily", answer.clone(), NOW, &hooks(&stop));
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err()
    }

    fn sync(&self, server: &FakeServer) -> Report {
        self.run(server.clone(), None)
    }

    /// すべて済むまで同期し、`hooks.renamed` に届いた、前と今のパスを返す。
    fn sync_watching(&self, server: &FakeServer) -> Vec<(PathBuf, PathBuf)> {
        let renamed = RefCell::new(Vec::new());
        let watch = |old: &Path, new: &Path| renamed.borrow_mut().push((old.to_owned(), new.to_owned()));
        let hooks = Hooks { renamed: &watch, ..hooks(&|| false) };
        let remote = Remote::new(server.clone());
        let report = sync(&self.places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks);
        assert_eq!((report.stopped, report.work_left), (None, false));
        assert_eq!(self.record().waiting, []);
        renamed.into_inner()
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

/// メモのフォルダが `folder` の端末の、`renames.txt`。
fn moves_file(folder: &Path) -> PathBuf {
    folder.with_file_name("config").join("renames.txt")
}

/// メモのフォルダが `folder` の端末の、書き換える前の中身の置き場所。
fn bases_folder(folder: &Path) -> PathBuf {
    folder.with_file_name("config").join("bases")
}

/// 画面に伝えることは、捨てる。
fn hooks(stop: &dyn Fn() -> bool) -> Hooks<'_> {
    Hooks {
        stop,
        removing: &|_| {},
        renamed: &|_, _| {},
        copied: &|_| {},
        written: &|_| {},
        is_saved: &|_, _| false,
    }
}

fn tree(folder: &Path) -> BTreeMap<String, String> {
    let read = |(path, file): (String, PathBuf)| {
        (path, String::from_utf8_lossy(&fs::read(file).unwrap_or_default()).into_owned())
    };
    files_in(folder).into_iter().map(read).collect()
}

/// フォルダの中のすべてのファイル。
fn names(folder: &Path) -> BTreeSet<String> {
    files_in(folder).into_keys().collect()
}

/// フォルダの中のすべてのファイルの、NFC にした相対パスと、ディスクの上の名前のままのパス。
/// Linux と Windows では、濁点の書き方が違えば、開けない。
fn files_in(folder: &Path) -> BTreeMap<String, PathBuf> {
    let mut files = BTreeMap::new();
    let mut folders = vec![(folder.to_owned(), String::new())];
    while let Some((at, path)) = folders.pop() {
        for entry in fs::read_dir(at).into_iter().flatten().flatten() {
            let path = join(&path, &rune_unicode::to_nfc(entry.file_name().to_str().unwrap()));
            if entry.file_type().unwrap().is_dir() {
                folders.push((entry.path(), path));
            } else {
                // 濁点の書き方だけが違うファイルが並ぶと、片方が見えなくなる
                assert_eq!(files.insert(path, entry.path()), None);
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
    date(file, SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000 + secs));
}

fn date(file: &Path, time: SystemTime) {
    fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
}

fn set_readonly(file: &Path, readonly: bool) {
    let mut access = fs::metadata(file).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false, reason = "テストの一時ファイルなので、誰でも書けてよい")]
    access.set_readonly(readonly);
    fs::set_permissions(file, access).unwrap();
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

/// サーバーの、消していないファイル。
fn live(server: &FakeServer) -> BTreeMap<String, String> {
    let rows = server.rows().into_iter().filter(|row| !row.deleted);
    let text = |path: &str| String::from_utf8(server.body(path).unwrap()).unwrap();
    rows.map(|row| (row.path.clone(), text(&row.path))).collect()
}
