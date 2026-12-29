//! OS に入っている curl での通信。通信の仕組みを常駐させない。
//! 鍵は curl の標準入力だけに渡し、引数、環境変数、ファイルには書かない。
use super::{CurlProblem, Method, Offline, Request, Response, Transport};
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::BuildHasher as _;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// 1 回の curl で送る数と、中身の合計。
const MAX_REQUESTS: usize = 32;
const MAX_BYTES: usize = 32_000_000;

/// 使える、いちばん古い curl。`%{exitcode}` がこの版からある。
pub const MIN_CURL: (u32, u32) = (7, 75);

/// 答えの大きさの上限。いちばん大きい画像（25,000,000 バイト）より少し大きい。
const MAX_ANSWER: u32 = 26_000_000;

/// あきらめるまでの秒数。
#[derive(Clone, Copy)]
struct Limits {
    /// 中身を運ばない要求の、全体。
    short: u32,
    /// ファイルの中身を運ぶ要求の、全体。
    file: u32,
    /// ファイルの中身が、ほとんど進まないまま待つ長さ。
    stall: u32,
    /// 版を調べる時間。
    version: u32,
}

const LIMITS: Limits = Limits { short: 120, file: 1800, stall: 60, version: 5 };

/// 1 つの要求が、いちばん長くかかる時間。アプリが終わっても、curl はここまで動いていることがある。
pub const LONGEST: Duration = Duration::from_secs(LIMITS.file as u64);

/// 通信をやめるための取っ手。`Clone` は同じ取っ手を指す。1 度やめたら、元には戻らない。
#[derive(Clone, Default)]
pub struct Cancel(Arc<Mutex<Running>>);

#[derive(Default)]
struct Running {
    is_cancelled: bool,
    /// 動いている curl。
    child: Option<Child>,
}

impl Cancel {
    /// 動いている curl を終わらせる。この後の要求は、すぐに `Offline` になる。
    pub fn cancel(&self) {
        let mut running = self.lock();
        running.is_cancelled = true;
        if let Some(child) = &mut running.child {
            // もう終わっていれば、することはない
            let _ = child.kill();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.lock().is_cancelled
    }

    fn lock(&self) -> MutexGuard<'_, Running> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

// 鍵を表示してしまわないよう、Debug は付けない。
pub struct Curl {
    url: String,
    key: String,
    program: PathBuf,
    /// 作業用のフォルダを作る場所。
    temp: PathBuf,
    limits: Limits,
    cancel: Cancel,
}

impl Curl {
    pub fn new(url: &str, key: &str) -> Curl {
        Curl {
            url: url.trim_end_matches('/').to_owned(),
            key: key.to_owned(),
            program: "curl".into(),
            temp: std::env::temp_dir(),
            limits: LIMITS,
            cancel: Cancel::default(),
        }
    }

    /// `cancel` でやめられるようにする。
    pub fn with_cancel(self, cancel: Cancel) -> Curl {
        Curl { cancel, ..self }
    }

    fn bare_command(&self) -> Command {
        let mut curl = Command::new(&self.program);
        // --disable は、最初にあるときだけ .curlrc を読まない
        curl.arg("--disable").stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            curl.creation_flags(CREATE_NO_WINDOW);
        }
        curl
    }

    fn command(&self, folder: &Path) -> Command {
        let mut curl = self.bare_command();
        curl.args(["--silent", "--parallel", "--parallel-max", "6", "--config", "-"])
            // 設定にはファイル名だけを書く
            .current_dir(folder)
            .stdin(Stdio::piped());
        curl
    }

    /// 標準入力で渡す設定。`next` で全部の指定が戻るので、要求ごとに書く。
    fn config(&self, requests: &[Request]) -> String {
        // このパソコンの中のサーバーには、http で、プロキシを通さずに送る
        let place = match is_local(&self.url) {
            true => "proto = \"=http\"\nnoproxy = \"*\"\n",
            false => "proto = \"=https\"\n",
        };
        let section = |(i, request): (usize, &Request)| {
            let mut lines = format!("url = {}\n{place}", quoted(&format!("{}{}", self.url, request.target)));
            lines += &format!("globoff\nconnect-timeout = 15\nmax-filesize = {MAX_ANSWER}\n");
            lines += &self.patience(request);
            lines += &header("Authorization", &format!("Bearer {}", self.key));
            // 100-continue を待たずに、すぐ送る
            lines += &header("Expect", "");
            for (name, value) in &request.headers {
                lines += &header(name, value);
            }
            lines += &match request.method {
                Method::Get => String::new(),
                // ファイルから送ると、Content-Length が付く
                Method::Put => format!("upload-file = \"{i}.in\"\n"),
                Method::Delete => "request = \"DELETE\"\n".to_owned(),
            };
            lines += &format!("output = \"{i}.out\"\ndump-header = \"{i}.head\"\n");
            lines + &format!("write-out = \"{i} %{{http_code}} %{{exitcode}}\\n\"\n")
        };
        requests.iter().enumerate().map(section).collect::<Vec<_>>().join("next\n")
    }

    /// ファイルの中身は、遅くても進んでいる間は待つ。
    fn patience(&self, request: &Request) -> String {
        let Limits { short, file, stall, .. } = self.limits;
        let has_contents = match request.method {
            Method::Get => request.target.starts_with("/v1/files/"),
            Method::Put => true,
            Method::Delete => false,
        };
        if has_contents {
            format!("max-time = {file}\nspeed-limit = 1000\nspeed-time = {stall}\n")
        } else {
            format!("max-time = {short}\n")
        }
    }

    /// 終わった要求ごとに「番号 状態 curl の終了コード」の 1 行を返させる。順は決まらない。
    fn run(&self, folder: &Path, requests: &[Request]) -> io::Result<String> {
        for (i, request) in requests.iter().enumerate().filter(|(_, r)| r.method == Method::Put) {
            fs::write(folder.join(format!("{i}.in")), &request.body)?;
        }
        let mut running = self.cancel.lock();
        if running.is_cancelled {
            return Ok(String::new());
        }
        let mut child = self.command(folder).spawn()?;
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        // 待つ間も、`cancel` が終わらせられるようにする
        running.child = Some(child);
        drop(running);
        if let Some(mut stdin) = stdin {
            // curl が先に終わったら書けない。そのときは答えもない
            let _ = stdin.write_all(self.config(requests).as_bytes());
        }
        let mut done = Vec::new();
        let read = stdout.map_or(Ok(0), |mut stdout| stdout.read_to_end(&mut done));
        if let Some(mut child) = self.cancel.lock().child.take() {
            child.wait()?;
        }
        read?;
        Ok(String::from_utf8_lossy(&done).into_owned())
    }

    /// `curl --version` の答え。待っても終わらないか、やめたら空。
    fn shown_version(&self) -> io::Result<String> {
        let mut running = self.cancel.lock();
        if running.is_cancelled {
            return Ok(String::new());
        }
        let mut child = self.bare_command().arg("--version").stdin(Stdio::null()).spawn()?;
        let stdout = child.stdout.take();
        running.child = Some(child);
        drop(running);
        let end = Instant::now() + Duration::from_secs(self.limits.version.into());
        // 答えは短く、読まずに待っても、curl は書き終えられる
        let is_finished = loop {
            let mut running = self.cancel.lock();
            let Some(child) = &mut running.child else { break false };
            let has_ended = child.try_wait()?.is_some();
            if has_ended || Instant::now() >= end {
                if !has_ended {
                    let _ = child.kill();
                    child.wait()?;
                }
                running.child = None;
                break has_ended && !running.is_cancelled;
            }
            drop(running);
            thread::sleep(Duration::from_millis(10));
        };
        let mut shown = Vec::new();
        if let Some(mut stdout) = stdout.filter(|_| is_finished) {
            stdout.read_to_end(&mut shown)?;
        }
        Ok(String::from_utf8_lossy(&shown).into_owned())
    }

    fn send_batch(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        let mut answers: Vec<_> = requests.iter().map(|_| Err(Offline)).collect();
        if self.cancel.is_cancelled() {
            return answers;
        }
        let Ok(folder) = Folder::new(&self.temp) else { return answers };
        let done = self.run(&folder.0, requests).unwrap_or_default();
        for line in done.lines() {
            let fields: Vec<_> = line.split(' ').collect();
            let [i, status, "0"] = fields[..] else { continue };
            let (Ok(i), Ok(status)) = (i.parse::<usize>(), status.parse()) else { continue };
            if let Some(answer) = answers.get_mut(i) {
                *answer = read(&folder.0, i, status).map_err(|_| Offline);
            }
        }
        answers
    }
}

impl Transport for Curl {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        batches(requests).into_iter().flat_map(|batch| self.send_batch(batch)).collect()
    }

    fn curl_problem(&self) -> Option<CurlProblem> {
        if self.cancel.is_cancelled() {
            return None;
        }
        match self.shown_version() {
            Ok(shown) => {
                let found = version(&shown);
                found.is_some_and(|found| found < MIN_CURL).then_some(CurlProblem::TooOld)
            }
            Err(e) => (e.kind() == io::ErrorKind::NotFound).then_some(CurlProblem::Missing),
        }
    }
}

/// `curl --version` の 1 行目「curl 8.5.0 (…」にある版。
fn version(shown: &str) -> Option<(u32, u32)> {
    let mut numbers = shown.strip_prefix("curl ")?.split(['.', ' ']).map(str::parse);
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
}

/// 作業用のフォルダの名前の始まり。後には、16 桁の 16 進数が続く。
const FOLDER: &str = "memoris-sync-";
/// 残された作業用のフォルダを消すまでの時間。いちばん長い要求より、ずっと長い。
const FOLDER_LIFE: Duration = Duration::from_secs(24 * 3600);

/// 途中で終わったアプリが `parent` に残した、作業用のフォルダを消す。消せなくても、次に試す。
pub fn clean_folders(parent: &Path, now: SystemTime) {
    // 自分が作ったものと、持ち主を比べる
    let Ok(own) = Folder::new(parent) else { return };
    let (Ok(own), Ok(entries)) = (fs::metadata(&own.0), fs::read_dir(parent)) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let number = name.to_str().and_then(|name| name.strip_prefix(FOLDER));
        let is_named = number.is_some_and(|number| {
            number.len() == 16 && number.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        // リンクは、たどらずに見る
        let Ok(meta) = entry.path().symlink_metadata() else { continue };
        let age = meta.modified().ok().and_then(|time| now.duration_since(time).ok());
        if is_named && is_like(&own, &meta) && age.is_some_and(|age| age > FOLDER_LIFE) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// 自分の作ったフォルダと、種類、持ち主、権限が同じか。
fn is_like(own: &fs::Metadata, other: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        (own.mode(), own.uid()) == (other.mode(), other.uid())
    }
    #[cfg(not(unix))]
    {
        own.file_type() == other.file_type()
    }
}

/// 送る中身と答えを置く、本人だけが読めるフォルダ。使い終わると消える。
struct Folder(PathBuf);

impl Folder {
    fn new(parent: &Path) -> io::Result<Folder> {
        // 毎回変わる鍵で作った数なので、ほかから名前を当てられない。先に同じ名前があれば、作らずに失敗する
        let name = format!("{FOLDER}{:016x}", RandomState::new().hash_one(0));
        let folder = parent.join(name);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            fs::DirBuilder::new().mode(0o700).create(&folder)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&folder)?;
        Ok(Folder(folder))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 一緒に送る分に分ける。大きい 1 件は、それだけで送る。
fn batches(requests: &[Request]) -> Vec<&[Request]> {
    let (mut all, mut start, mut bytes) = (Vec::new(), 0, 0);
    for (i, request) in requests.iter().enumerate() {
        if i > start && (i - start == MAX_REQUESTS || bytes + request.body.len() > MAX_BYTES) {
            all.push(&requests[start..i]);
            (start, bytes) = (i, 0);
        }
        bytes += request.body.len();
    }
    if start < requests.len() {
        all.push(&requests[start..]);
    }
    all
}

/// `http://localhost:80@example.com` のように、行き先が違うものは含めない。
pub(super) fn is_local(url: &str) -> bool {
    ["http://localhost:", "http://127.0.0.1:"].iter().filter_map(|start| url.strip_prefix(start)).any(
        |rest| {
            let port = rest.split('/').next().unwrap_or_default();
            !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
        },
    )
}

/// 改行などは HTTP のヘッダーに入れられないので、空白にする。
fn header(name: &str, value: &str) -> String {
    format!("header = {}\n", quoted(&format!("{name}: {value}").replace(char::is_control, " ")))
}

/// 設定の 1 つの値。何が入っていても、行の外に出ない。
fn quoted(value: &str) -> String {
    let mut out = "\"".to_owned();
    for c in value.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            // curl は、ここで行が終わったとみなす
            '\0' => {}
            _ => out.push(c),
        }
    }
    out + "\""
}

fn read(folder: &Path, i: usize, status: u16) -> io::Result<Response> {
    let head = fs::read(folder.join(format!("{i}.head")))?;
    let body = match fs::read(folder.join(format!("{i}.out"))) {
        // 中身が空だと、ファイルを作らない curl がある
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        other => other?,
    };
    Ok(Response { status, headers: headers(&String::from_utf8_lossy(&head)), body })
}

/// 最後の答えのヘッダー。前に届いた 1xx の答えと、本体の後のヘッダーは除く。
fn headers(head: &str) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    let mut ended = false;
    for line in head.lines() {
        if line.starts_with("HTTP/") {
            headers.clear();
            ended = false;
        } else if line.is_empty() {
            ended = true;
        } else if let Some((name, value)) = line.split_once(':').filter(|_| !ended) {
            headers.push((name.to_owned(), value.trim().to_owned()));
        }
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::super::fake::PAGE_ROWS;
    use super::super::{Remote, Stopped};
    use super::*;
    use std::io::{BufRead as _, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    const KEY: &str = "test-key-0123456789abcdef0123456789";

    /// 届いた要求。
    #[derive(Clone)]
    struct Seen {
        line: String,
        headers: Vec<String>,
        body: Vec<u8>,
    }

    impl Seen {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers.iter().find_map(|h| {
                let (n, value) = h.split_once(':')?;
                n.eq_ignore_ascii_case(name).then(|| value.trim())
            })
        }
    }

    /// 手元のサーバー。`answer` が空なら答えずに、`Connection: close` があれば答えてから切る。
    fn serve(answer: impl Fn(&Seen) -> Vec<u8> + Send + Sync + 'static) -> (String, Arc<Mutex<Vec<Seen>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (seen, answer) = (Arc::new(Mutex::new(Vec::new())), Arc::new(answer));
        let all = seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (seen, answer) = (seen.clone(), answer.clone());
                thread::spawn(move || talk(stream.unwrap(), &seen, &*answer));
            }
        });
        (url, all)
    }

    fn talk(mut stream: TcpStream, all: &Mutex<Vec<Seen>>, answer: &dyn Fn(&Seen) -> Vec<u8>) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        loop {
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                match line.trim_end_matches(['\r', '\n']) {
                    "" => break,
                    line => lines.push(line.to_owned()),
                }
            }
            let mut seen = Seen { line: lines.remove(0), headers: lines, body: Vec::new() };
            let length = seen.header("Content-Length").map_or(0, |n| n.parse().unwrap());
            seen.body = vec![0; length];
            reader.read_exact(&mut seen.body).unwrap();
            all.lock().unwrap().push(seen.clone());
            let bytes = answer(&seen);
            let close = bytes.windows(17).any(|part| part == b"Connection: close");
            if bytes.is_empty() || stream.write_all(&bytes).is_err() || close {
                return;
            }
        }
    }

    fn reply(status: &str, body: &[u8]) -> Vec<u8> {
        let head = format!("HTTP/1.1 {status}\r\nMemoris-Api: 1\r\nContent-Length: {}\r\n\r\n", body.len());
        [head.as_bytes(), body].concat()
    }

    fn get(target: &str) -> Request {
        Request { method: Method::Get, target: target.into(), headers: Vec::new(), body: Vec::new() }
    }

    fn put(target: &str, body: Vec<u8>) -> Request {
        Request {
            method: Method::Put,
            target: target.into(),
            headers: vec![("Memoris-Base", "7".into())],
            body,
        }
    }

    fn bodies(answers: Vec<Result<Response, Offline>>) -> Vec<Option<Vec<u8>>> {
        answers.into_iter().map(|a| a.ok().map(|r| r.body)).collect()
    }

    /// 作業用のフォルダを、テストだけの場所に作らせる。
    fn curl(url: &str, key: &str) -> (Curl, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        (Curl { temp: temp.path().into(), ..Curl::new(url, key) }, temp)
    }

    fn is_empty(dir: &tempfile::TempDir) -> bool {
        fs::read_dir(dir.path()).unwrap().next().is_none()
    }

    #[test]
    fn the_key_is_not_in_the_arguments_or_the_environment() {
        let command = Curl::new("https://example.com", KEY).command(Path::new("/tmp"));
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args[0], "--disable", "利用者の .curlrc を読まない");
        assert!(args.windows(2).any(|a| a == ["--config", "-"]));
        assert!(!args.iter().any(|a| a.contains(KEY) || a.contains("location")));
        assert_eq!(command.get_envs().count(), 0);
    }

    #[test]
    fn allows_plain_http_only_on_this_computer() {
        let lines = |url: &str| Curl::new(url, KEY).config(&[get("/v1/status"), get("/v1/status")]);
        for url in ["http://localhost:8791", "http://127.0.0.1:8791/", "http://localhost:1/x"] {
            assert_eq!(lines(url).matches("proto = \"=http\"\n").count(), 2, "{url}");
        }
        for url in [
            "https://example.com",
            "http://example.com",
            "http://localhost",
            "http://localhost.example.com:80",
            // localhost は名前で、行き先は example.com
            "http://localhost:80@example.com",
            "http://127.0.0.1:x@example.com/",
            "http://localhost:/",
            "ftp://localhost:21",
        ] {
            let config = lines(url);
            assert_eq!(config.matches("proto = \"=https\"\n").count(), 2, "要求ごとに要る: {url}");
            assert!(!config.contains("=http\"") && !config.contains("location"), "{url}");
        }
    }

    #[test]
    fn hostile_values_stay_inside_their_line() {
        let names = |config: &str| -> Vec<String> {
            config.lines().map(|l| l.split(" = ").next().unwrap().to_owned()).collect()
        };
        let request =
            |value: &str| Request { headers: vec![("Memoris-Hash", value.into())], ..get("/v1/status") };
        let want = names(&Curl::new("https://example.com", KEY).config(&[request("x")]));
        for bad in
            ["a\"\nurl = \"https://evil.example", "a\\", "a\\\"\r\noutput = x", "a\r", "a\0b", "\u{b}\t\n\n"]
        {
            let config = Curl::new(&format!("https://example.com/{bad}"), bad).config(&[request(bad)]);
            assert_eq!(names(&config), want, "{bad:?}");
            assert!(!config.contains(['\r', '\0']));
            for line in config.lines().filter(|l| l.contains('"')) {
                // 値を閉じる " は、行の終わりにだけある
                let value = line.split_once(" = \"").unwrap().1;
                let mut chars = value.chars();
                let mut left = None;
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => drop(chars.next()),
                        '"' => left = left.or(Some(chars.as_str().to_owned())),
                        _ => {}
                    }
                }
                assert_eq!(left.as_deref(), Some(""), "{line}");
            }
        }
    }

    #[test]
    fn a_hostile_key_arrives_as_one_header() {
        let (url, seen) = serve(|_| reply("200 OK", b""));
        let (curl, _temp) = curl(&url, "k\"\\e\r\ny: 1\r\n\r\nGET /evil HTTP/1.1");
        assert!(curl.send(&[get("/v1/status")])[0].is_ok());
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].header("Authorization"), Some("Bearer k\"\\e  y: 1    GET /evil HTTP/1.1"));
        assert_eq!(seen[0].header("y"), None);
    }

    #[test]
    fn splits_by_count_and_size() {
        let sizes = |sizes: &[usize]| -> Vec<usize> {
            let requests: Vec<_> = sizes.iter().map(|&n| put("/", vec![0; n])).collect();
            batches(&requests).iter().map(|b| b.len()).collect()
        };
        assert_eq!(sizes(&[]), [0; 0]);
        assert_eq!(sizes(&[0; 70]), [32, 32, 6]);
        const MB: usize = 1_000_000;
        assert_eq!(sizes(&[16 * MB, 16 * MB, 1]), [2, 1]);
        assert_eq!(sizes(&[1, 40 * MB, 1]), [1, 1, 1], "1 件で超えても送る");
    }

    #[test]
    fn answers_come_back_in_order() {
        // 早い番号ほど遅く答える
        let (url, seen) = serve(|seen| {
            let n: u64 = seen.line.split(['/', ' ']).nth(2).unwrap().parse().unwrap();
            thread::sleep(Duration::from_millis(40 - n % 40));
            reply("200 OK", format!("answer {n}").as_bytes())
        });
        let (curl, temp) = curl(&url, KEY);
        let requests: Vec<_> = (0..70).map(|n| get(&format!("/{n}"))).collect();
        let want: Vec<_> = (0..70).map(|n| Some(format!("answer {n}").into_bytes())).collect();
        assert_eq!(bodies(curl.send(&requests)), want);
        assert!(
            seen.lock().unwrap().iter().all(|s| s.header("Authorization") == Some(&format!("Bearer {KEY}")))
        );
        assert!(is_empty(&temp));
        assert!(curl.send(&[]).is_empty());
    }

    #[test]
    fn sends_and_receives_bytes_as_they_are() {
        let (url, seen) = serve(|seen| reply("200 OK", &seen.body));
        let (curl, _temp) = curl(&url, KEY);
        let binary: Vec<u8> = (0..=255).cycle().take(2_500_000).collect();
        let delete = Request { method: Method::Delete, ..put("/d", Vec::new()) };
        let answers = curl.send(&[put("/a", binary.clone()), put("/b", Vec::new()), delete]);
        assert!(bodies(answers) == [Some(binary), Some(Vec::new()), Some(Vec::new())]);

        let mut seen = seen.lock().unwrap().clone();
        seen.sort_by(|a, b| a.line.cmp(&b.line));
        let lines: Vec<_> = seen.iter().map(|s| s.line.as_str()).collect();
        assert_eq!(lines, ["DELETE /d HTTP/1.1", "PUT /a HTTP/1.1", "PUT /b HTTP/1.1"]);
        assert_eq!(seen[1].header("Content-Length"), Some("2500000"));
        assert_eq!(seen[2].header("Content-Length"), Some("0"));
        for s in &seen {
            assert_eq!(s.header("Memoris-Base"), Some("7"));
            assert_eq!((s.header("Expect"), s.header("Transfer-Encoding")), (None, None));
        }
    }

    /// 要求の先頭だけを読み、残りの読み書きを `rest` に任せるサーバー。
    fn raw(rest: impl Fn(&mut BufReader<TcpStream>) + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let rest = Arc::new(rest);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let rest = rest.clone();
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.unwrap());
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 2 {
                        line.clear();
                    }
                    rest(&mut reader);
                });
            }
        });
        url
    }

    /// 16 KB を、3 秒あまりかけて返す。
    fn trickle(reader: &mut BufReader<TcpStream>) {
        let stream = reader.get_mut();
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16000\r\n\r\n");
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(400));
            let _ = stream.write_all(&[b'x'; 2000]);
        }
    }

    fn limited(url: &str, limits: Limits) -> (Curl, tempfile::TempDir) {
        let (curl, temp) = curl(url, KEY);
        (Curl { limits, ..curl }, temp)
    }

    #[test]
    fn a_slow_download_gets_through() {
        let (curl, _temp) = limited(&raw(trickle), Limits { short: 1, file: 30, stall: 2, ..LIMITS });
        assert!(bodies(curl.send(&[get("/v1/files/a.png")])) == [Some(vec![b'x'; 16_000])]);
    }

    #[test]
    fn a_slow_upload_gets_through() {
        const SIZE: usize = 8_000_000;
        let url = raw(|reader| {
            let mut part = vec![0; SIZE / 8];
            for _ in 0..8 {
                thread::sleep(Duration::from_millis(400));
                reader.read_exact(&mut part).unwrap();
            }
            reader.get_mut().write_all(&reply("200 OK", b"stored")).unwrap();
        });
        let (curl, _temp) = limited(&url, Limits { short: 1, file: 30, stall: 2, ..LIMITS });
        assert_eq!(bodies(curl.send(&[put("/v1/files/a.png", vec![0; SIZE])])), [Some(b"stored".to_vec())]);
    }

    #[test]
    fn a_stalled_file_is_given_up() {
        let url = raw(|reader| {
            let _ = reader.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16000\r\n\r\nxx");
            thread::sleep(Duration::from_secs(20));
        });
        let (curl, _temp) = limited(&url, Limits { short: 30, file: 30, stall: 1, ..LIMITS });
        let start = Instant::now();
        let files = [get("/v1/files/a.png"), put("/v1/files/b.png", b"b".to_vec())];
        assert_eq!(bodies(curl.send(&files)), [None, None]);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn every_request_has_a_total_limit() {
        let delete = Request { method: Method::Delete, ..get("/v1/files/a.png") };
        let requests = [get("/v1/status"), get("/v1/changes?since=0"), delete];
        let (curl, _temp) = limited(&raw(trickle), Limits { short: 1, file: 30, stall: 30, ..LIMITS });
        assert_eq!(bodies(curl.send(&requests)), [None, None, None]);
        let (curl, _temp) = limited(&raw(trickle), Limits { short: 30, file: 1, stall: 30, ..LIMITS });
        assert_eq!(bodies(curl.send(&[get("/v1/files/a.png")])), [None]);
    }

    #[test]
    fn only_files_may_take_long() {
        let curl = Curl::new("https://example.com", KEY);
        let long = "max-time = 1800\nspeed-limit = 1000\nspeed-time = 60\n";
        let delete = Request { method: Method::Delete, ..get("/v1/files/a.md") };
        for (request, is_long) in [
            (get("/v1/files/a.md"), true),
            (put("/v1/files/a.md", Vec::new()), true),
            (delete, false),
            (get("/v1/status"), false),
            (get("/v1/changes?since=1"), false),
        ] {
            let config = curl.config(&[request]);
            assert!(config.contains("connect-timeout = 15\n"));
            assert_eq!(config.contains(long), is_long, "{config}");
            assert_eq!(
                config.contains("max-time = 120\n") && !config.contains("speed"),
                !is_long,
                "{config}"
            );
        }
    }

    #[test]
    fn stops_an_answer_larger_than_anything_we_store() {
        let (url, _) = serve(|seen| match seen.line.split(' ').nth(1).unwrap() {
            "/largest" => reply("200 OK", &vec![0; 25_000_000]),
            "/over" => reply("200 OK", &vec![0; 27_000_000]),
            // 長さを先に言わない
            _ => {
                let size = 27_000_000;
                let head = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size:x}\r\n");
                [head.as_bytes(), &vec![0; size], b"\r\n0\r\n\r\n"].concat()
            }
        });
        let (curl, _temp) = curl(&url, KEY);
        let sizes: Vec<_> = bodies(curl.send(&["/largest", "/over", "/chunked"].map(get)))
            .into_iter()
            .map(|body| body.map(|b| b.len()))
            .collect();
        assert_eq!(sizes, [Some(25_000_000), None, None]);
    }

    #[test]
    fn a_full_page_of_long_paths_fits() {
        // URL に入る、いちばん長いくらいのパス
        let rows: Vec<_> = (1..=PAGE_ROWS)
            .map(|seq| {
                let (path, hash) = (format!("{seq:016000}.md"), "0".repeat(64));
                format!(
                    r#"{{"path":"{path}","seq":{seq},"hash":"{hash}","size":1,"kind":"note","deleted":false}}"#
                )
            })
            .collect();
        let page = format!(r#"{{"rows":[{}],"next":{PAGE_ROWS},"more":false}}"#, rows.join(","));
        let (url, _) = serve(move |_| reply("200 OK", page.as_bytes()));
        let (curl, _temp) = curl(&url, KEY);
        assert_eq!(Remote::new(curl).changes(0).unwrap().rows.len(), PAGE_ROWS);
    }

    #[test]
    fn one_failure_does_not_move_the_other_answers() {
        let (url, _) = serve(|seen| match seen.line.split(' ').nth(1).unwrap() {
            "/cut" => b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 100\r\n\r\nshort".to_vec(),
            "/closed" => Vec::new(),
            "/missing" => reply("404 Not Found", b"no"),
            target => reply("200 OK", target.as_bytes()),
        });
        let (curl, temp) = curl(&url, KEY);
        let answers = curl.send(&["/1", "/cut", "/2", "/closed", "/missing", "/3"].map(get));
        assert_eq!(answers[4].as_ref().ok().unwrap().status, 404);
        let body = |s: &str| Some(s.as_bytes().to_vec());
        assert_eq!(bodies(answers), [body("/1"), None, body("/2"), None, body("no"), body("/3")]);
        assert!(is_empty(&temp));
    }

    #[test]
    fn does_not_follow_redirects() {
        let (other, reached) = serve(|_| reply("200 OK", b"other"));
        let (url, _) = serve(move |_| {
            format!("HTTP/1.1 302 Found\r\nLocation: {other}/\r\nContent-Length: 0\r\n\r\n").into_bytes()
        });
        let (curl, _temp) = curl(&url, KEY);
        assert_eq!(curl.send(&[get("/")])[0].as_ref().ok().unwrap().status, 302);
        assert!(reached.lock().unwrap().is_empty());
    }

    #[test]
    fn keeps_only_the_headers_of_the_final_answer() {
        let (url, _) = serve(|_| {
            let early = b"HTTP/1.1 103 Early Hints\r\nMemoris-Api: early\r\n\r\n".to_vec();
            let last = b"HTTP/1.1 200 OK\r\nmemoris-usage:  1 2 \r\nTransfer-Encoding: chunked\r\n\r\n\
                2\r\nok\r\n0\r\nMemoris-Api: trailer\r\n\r\n";
            [early, last.to_vec()].concat()
        });
        let (curl, _temp) = curl(&url, KEY);
        let answer = curl.send(&[get("/")]).remove(0).ok().unwrap();
        assert_eq!((answer.status, answer.body.as_slice()), (200, b"ok".as_slice()));
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(answer.headers, [pair("memoris-usage", "1 2"), pair("Transfer-Encoding", "chunked")]);
    }

    #[test]
    fn a_missing_curl_is_told_from_being_offline() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (mut curl, temp) = curl(&format!("http://127.0.0.1:{port}"), KEY);
        let stopped = |curl: Curl| Remote::new(curl).explain(Stopped::Offline);
        assert_eq!(curl.curl_problem(), None);
        curl.program = "memoris-no-such-curl".into();
        assert_eq!(curl.curl_problem(), Some(CurlProblem::Missing));
        // 作業用のフォルダを作れないのは、curl のせいではない
        let no_folder = Curl { program: "curl".into(), temp: temp.path().join("missing"), ..curl };
        assert_eq!(stopped(no_folder), Stopped::Offline);
    }

    #[test]
    fn reads_the_version_of_curl() {
        for (shown, want) in [
            ("curl 7.74.0 (x86_64-pc-linux-gnu) libcurl/7.88.1 OpenSSL/3\nRelease-Date: 2020", Some((7, 74))),
            ("curl 7.9 (x86)", Some((7, 9))),
            ("curl 8.5.0-DEV (aarch64)", Some((8, 5))),
            ("curl: option --version: is unknown", None),
            ("", None),
        ] {
            assert_eq!(version(shown), want, "{shown}");
        }
    }

    #[test]
    fn is_offline_without_a_server_or_curl() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (mut curl, temp) = curl(&format!("http://127.0.0.1:{port}"), KEY);
        let requests = [get("/1"), put("/2", b"x".to_vec())];
        assert_eq!(bodies(curl.send(&requests)), [None, None]);
        assert!(is_empty(&temp));
        curl.program = "memoris-no-such-curl".into();
        assert_eq!(bodies(curl.send(&requests)), [None, None]);
        assert!(is_empty(&temp));
        curl.temp = temp.path().join("missing");
        assert_eq!(bodies(curl.send(&requests)), [None, None]);
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::PermissionsExt as _;

        fn script(dir: &tempfile::TempDir, text: &str) -> PathBuf {
            let path = dir.path().join("curl.sh");
            fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }

        #[test]
        fn the_folder_is_private_and_does_not_hold_the_key() {
            let temp = tempfile::tempdir().unwrap();
            let (parent, found) = (temp.path().to_owned(), Arc::new(Mutex::new(Vec::new())));
            let look = found.clone();
            let (url, _) = serve(move |_| {
                for folder in fs::read_dir(&parent).unwrap().map(|e| e.unwrap()) {
                    let mode = folder.metadata().unwrap().permissions().mode() & 0o777;
                    let files =
                        fs::read_dir(folder.path()).unwrap().map(|f| fs::read(f.unwrap().path()).unwrap());
                    look.lock().unwrap().push((folder.file_name(), mode, files.collect::<Vec<_>>().concat()));
                }
                reply("200 OK", b"")
            });
            let curl = Curl { temp: temp.path().into(), ..Curl::new(&url, KEY) };
            for _ in 0..2 {
                assert!(curl.send(&[put("/", b"private".to_vec())])[0].is_ok());
            }
            let found = found.lock().unwrap();
            assert_eq!(found.len(), 2);
            for (_, mode, contents) in found.iter() {
                assert_eq!(*mode, 0o700);
                let contents = String::from_utf8_lossy(contents);
                assert!(contents.contains("private") && !contents.contains(KEY));
            }
            assert_ne!(found[0].0, found[1].0, "名前は毎回変わる");
            assert!(is_empty(&temp));
        }

        #[test]
        fn missing_answers_are_offline() {
            let dir = tempfile::tempdir().unwrap();
            // 2 番目だけに答えて落ちる。知らない番号と、途中で切れた行もある
            let text = "cat > /dev/null; printf two > 1.out; printf 'HTTP/1.1 200\\r\\n\\r\\n' > 1.head\n\
                printf '9 200 0\\n1 200 0\\nx\\n2 200'; exit 7";
            let (curl, temp) = curl("https://example.com", KEY);
            let curl = Curl { program: script(&dir, text), ..curl };
            assert_eq!(bodies(curl.send(&["/0", "/1", "/2"].map(get))), [None, Some(b"two".to_vec()), None]);
            assert!(is_empty(&temp));
        }

        /// 版は、つながらなかった後にだけ調べる。
        #[test]
        fn an_old_curl_is_told_from_being_offline() {
            for (shown, want) in [("7.74.0", Some(CurlProblem::TooOld)), ("7.75.0", None), ("10.0.0", None)] {
                let dir = tempfile::tempdir().unwrap();
                let calls = dir.path().join("calls");
                let text = format!(
                    "echo \"$*\" >> '{}'\ncase \"$*\" in *--version) echo 'curl {shown} (x)'; exit;; esac\n\
                    cat > /dev/null; exit 2",
                    calls.display()
                );
                let (curl, _temp) = curl("https://example.com", KEY);
                let curl = Curl { program: script(&dir, &text), ..curl };
                assert_eq!(bodies(curl.send(&[get("/")])), [None]);
                let count = || fs::read_to_string(&calls).unwrap().matches("--version").count();
                assert_eq!((count(), curl.curl_problem(), count()), (0, want, 1), "{shown}");
                // やめたのなら、もう何も起動しない
                curl.cancel.cancel();
                assert_eq!((curl.curl_problem(), count()), (None, 1));
            }
        }

        /// 答えない curl の版を調べるときも、いつまでも待たず、やめろと言われたらすぐにやめる。
        #[test]
        fn a_curl_that_does_not_answer_is_not_waited_for() {
            let dir = tempfile::tempdir().unwrap();
            let program = script(&dir, "touch \"$0.started\"\nexec sleep 20");
            for is_cancelled in [false, true] {
                let limits = Limits { version: if is_cancelled { 20 } else { 1 }, ..LIMITS };
                let (curl, _temp) = limited("https://example.com", limits);
                let curl = Curl { program: program.clone(), ..curl };
                let _ = fs::remove_file(dir.path().join("curl.sh.started"));
                let start = Instant::now();
                thread::scope(|scope| {
                    let waiting = scope.spawn(|| curl.curl_problem());
                    while is_cancelled && !dir.path().join("curl.sh.started").exists() {
                        assert!(start.elapsed() < Duration::from_secs(10), "始まらない");
                        thread::sleep(Duration::from_millis(5));
                    }
                    if is_cancelled {
                        curl.cancel.cancel();
                    }
                    assert_eq!(waiting.join().unwrap(), None);
                });
                assert!(start.elapsed() < Duration::from_secs(10));
                assert!(curl.cancel.lock().child.is_none());
            }
        }

        /// 前に途中で終わったアプリの、送りかけの中身が残ったフォルダだけを消す。
        #[test]
        fn removes_only_its_own_old_folders() {
            let temp = tempfile::tempdir().unwrap();
            let make = |name: &str, mode: u32| {
                let folder = temp.path().join(name);
                fs::create_dir(&folder).unwrap();
                fs::write(folder.join("0.in"), "a note").unwrap();
                fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
            };
            let kept = [
                "memoris-sync-0123",
                "memoris-sync-FEDCBA9876543210",
                "memoris-sync-0123456789abcdef.md",
                "memoris-sync-0123456789abcdeg",
                "other-sync-0123456789abcdef",
            ];
            kept.iter().for_each(|name| make(name, 0o700));
            make("memoris-sync-0123456789abcdef", 0o700);
            make("memoris-sync-0000000000000001", 0o755);
            fs::write(temp.path().join("memoris-sync-0000000000000002"), "file").unwrap();
            let link = temp.path().join("memoris-sync-0000000000000003");
            std::os::unix::fs::symlink(temp.path().join(kept[4]), link).unwrap();
            let names = || {
                let names = fs::read_dir(temp.path()).unwrap().map(|e| e.unwrap().file_name());
                names.collect::<std::collections::BTreeSet<_>>()
            };
            let (all, now) = (names(), SystemTime::now());
            for hours in [0, 23] {
                clean_folders(temp.path(), now + Duration::from_secs(hours * 3600));
                assert_eq!(names(), all, "まだ使っているかもしれない");
            }
            clean_folders(temp.path(), now + Duration::from_secs(25 * 3600));
            let gone: Vec<_> = all.difference(&names()).cloned().collect();
            assert_eq!(gone, ["memoris-sync-0123456789abcdef"]);
        }

        #[test]
        fn a_personal_curlrc_or_proxy_does_not_matter() {
            let (url, seen) = serve(|_| reply("200 OK", b""));
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(".curlrc"), "header = \"X-Mine: 1\"\n").unwrap();
            let home = dir.path().display();
            let text = format!(
                "export HOME='{home}' CURL_HOME='{home}' http_proxy=http://127.0.0.1:1\nexec curl \"$@\""
            );
            let (curl, _temp) = curl(&url, KEY);
            let curl = Curl { program: script(&dir, &text), ..curl };
            assert!(curl.send(&[get("/")])[0].is_ok());
            assert_eq!(seen.lock().unwrap()[0].header("X-Mine"), None);
        }
    }

    /// 答えないサーバーを待っていても、すぐに終わる。curl も、送りかけの中身も残さない。
    #[test]
    fn a_cancelled_request_ends_at_once() {
        let (url, seen) = serve(|_| {
            loop {
                thread::park();
            }
        });
        let cancel = Cancel::default();
        let (curl, temp) = curl(&url, KEY);
        let curl = curl.with_cancel(cancel.clone());
        // 2 つ目のまとまりは、始めない
        let all: Vec<_> =
            (0..=MAX_REQUESTS).map(|i| put(&format!("/v1/files/{i}.md"), b"a".to_vec())).collect();
        let start = Instant::now();
        thread::scope(|scope| {
            let waiting = scope.spawn(|| curl.send(&all));
            while seen.lock().unwrap().is_empty() {
                assert!(start.elapsed() < Duration::from_secs(20), "要求が届かない");
                thread::sleep(Duration::from_millis(5));
            }
            assert!(!cancel.is_cancelled());
            cancel.cancel();
            assert!(waiting.join().unwrap().iter().all(Result::is_err));
        });
        assert!(start.elapsed() < Duration::from_secs(30));
        assert!(cancel.is_cancelled() && cancel.lock().child.is_none() && is_empty(&temp));
        let count = seen.lock().unwrap().len();
        assert!(curl.send(&[get("/v1/status")])[0].is_err());
        assert_eq!(seen.lock().unwrap().len(), count, "やめた後は、送らない");
    }
}
