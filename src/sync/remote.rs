//! サーバーへの頼みごとと、その答えの読み取り。
//! 答えは信用しない。届いた行のパスは `row` で確かめ、使えないものは外へ出さない。
use super::{Method, Offline, Request, Response, Stopped, Transport};
use crate::store::IMAGE_EXTENSIONS;
use rune_json::Value;
use rune_sha::{hex_lower, sha256};
use std::cell::Cell;

/// サーバーが受け取る、1 つのメモの大きさ。
pub const MAX_NOTE_BYTES: u64 = 4_000_000;
/// サーバーが受け取る、1 つの画像の大きさ。
pub const MAX_IMAGE_BYTES: u64 = 25_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Note,
    Image,
}

impl Kind {
    /// 拡張子で分ける。同期しないファイルなら None。
    pub fn of(path: &str) -> Option<Kind> {
        let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
        match extension.as_str() {
            "md" => Some(Kind::Note),
            other => IMAGE_EXTENSIONS.contains(&other).then_some(Kind::Image),
        }
    }
}

/// サーバーにある 1 つのファイル。`deleted` なら、消した印だけが残っている。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub path: String,
    pub seq: u64,
    pub hash: String,
    pub size: u64,
    pub kind: Kind,
    /// 中身の更新日時。1970 年からのミリ秒で、ほかの端末が決めた値なので、未来のこともある。
    pub modified: Option<u64>,
    pub deleted: bool,
}

/// この版が知らない拡張子か種類の行。新しい Memoris が送ったもので、読めるようになる版まで、触らずに取っておく。
#[derive(Debug, Clone, PartialEq)]
pub struct Unknown {
    pub path: String,
    pub seq: u64,
    pub deleted: bool,
    /// 届いたままの JSON。
    pub value: Value,
}

/// 一覧の 1 行。
#[derive(Debug, Clone, PartialEq)]
pub enum Listed {
    Known(Row),
    Unknown(Unknown),
}

/// `changes` の答え。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    pub rows: Vec<Row>,
    pub unknown: Vec<Unknown>,
    /// 次に渡す `since`。
    pub next: u64,
}

/// サーバーが使っているバイト数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub notes: u64,
    pub images: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// つながらない、または Memoris のサーバーの答えではない。後でやり直す。
    Offline,
    Unauthorized,
    /// サーバーの鍵が設定されていないか、短すぎる。
    Misconfigured,
    /// `Memoris-Api` が 1 ではない。答えの形も分からない。
    NewerServer,
    /// Cloudflare の無料プランの、1 日の上限。Worker が動かないことも、その先の Durable Object が動かないこともある。
    DailyLimit,
    /// `base` が古い。サーバーの今の行が付く。
    Stale(Row),
    /// `base` が古く、サーバーの今の行は、この版が知らない種類のもの。
    StaleUnknown,
    /// 大文字と小文字だけが違う名前があり、`base` がその行のものではない。
    NameTaken,
    TooLarge,
    Full,
    NotFound,
    /// 約束にない答えか、サーバーが受け付けない頼みごと。やり直しても変わらない。
    Unexpected(u16),
}

impl Failure {
    /// サーバーを変えていないと分かる失敗か。`Stale` は、前の要求が届いた後のこともあるので入れない。
    /// 1 日の上限には、書き終えた後に達することもある。
    pub fn is_refusal(&self) -> bool {
        match self {
            Failure::Offline | Failure::NewerServer | Failure::DailyLimit => false,
            Failure::Stale(_) | Failure::StaleUnknown => false,
            Failure::Unexpected(status) => (400..500).contains(status),
            _ => true,
        }
    }
}

pub struct Upload {
    pub path: String,
    /// 書き換える前の行の `seq`。新しいファイルなら 0。
    pub base: u64,
    pub hash: String,
    /// `Row` の `modified`。None なら、サーバーが受け取った時刻になる。
    pub modified: Option<u64>,
    pub body: Vec<u8>,
}

pub struct Remote<T: Transport> {
    transport: T,
    usage: Cell<Option<Usage>>,
}

impl<T: Transport> Remote<T> {
    pub fn new(transport: T) -> Self {
        Self { transport, usage: Cell::new(None) }
    }

    /// サーバーの ID。
    pub fn status(&self) -> Result<String, Failure> {
        let reply = self.ask("/v1/status".to_owned())?;
        let id = json(&reply.body).and_then(|v| v.get("server")?.as_str().map(str::to_owned));
        id.ok_or(Failure::Unexpected(reply.status))
    }

    /// `since` より後に変わった行。フォルダの外に出るパス（`is_safe`）の行は入れない。
    pub fn changes(&self, mut since: u64) -> Result<Changes, Failure> {
        let mut changes = Changes::default();
        loop {
            let reply = self.ask(format!("/v1/changes?since={since}"))?;
            let (page, next, more) = page(&reply.body).ok_or(Failure::Unexpected(reply.status))?;
            // 続きがあるなら、次の位置は最後の行の seq。進まない答えを、いつまでも読み続けない
            let goes_on = next > since && page.last().is_some_and(|listed| listed.place().1 == next);
            if next < since || (more && !goes_on) {
                return Err(Failure::Unexpected(reply.status));
            }
            for listed in page.into_iter().filter(|listed| is_safe(listed.place().0)) {
                match listed {
                    Listed::Known(row) => changes.rows.push(row),
                    Listed::Unknown(row) => changes.unknown.push(row),
                }
            }
            since = next;
            if !more {
                return Ok(Changes { next, ..changes });
            }
        }
    }

    /// 中身。`rows` と同じ順。
    pub fn get(&self, rows: &[Row]) -> Vec<Result<Vec<u8>, Failure>> {
        let requests = rows.iter().map(|row| request(Method::Get, target(&row.path)?)).collect();
        let answers = self.send(requests).into_iter().zip(rows);
        answers
            .map(|(answer, row)| {
                let body = answer?.body;
                // 途中で切れたか、行を読んだ後に書き換わった
                if hex_lower(&sha256(&body)) == row.hash { Ok(body) } else { Err(Failure::Offline) }
            })
            .collect()
    }

    /// 書いた後の行。`files` と同じ順。
    pub fn put(&self, files: Vec<Upload>) -> Vec<Result<Row, Failure>> {
        let requests = files.into_iter().map(|file| {
            let mut headers = vec![("Memoris-Base", file.base.to_string()), ("Memoris-Hash", file.hash)];
            headers.extend(file.modified.map(|time| ("Memoris-Modified", time.to_string())));
            Some(Request { method: Method::Put, target: target(&file.path)?, headers, body: file.body })
        });
        self.write(requests.collect())
    }

    /// パスと `base` を渡して消す。答えは消した印の行で、`files` と同じ順。
    pub fn delete(&self, files: &[(String, u64)]) -> Vec<Result<Row, Failure>> {
        let requests = files.iter().map(|(path, base)| {
            let headers = vec![("Memoris-Base", base.to_string())];
            Some(Request { headers, ..request(Method::Delete, target(path)?)? })
        });
        self.write(requests.collect())
    }

    /// 最後に聞いた使用量。
    pub fn usage(&self) -> Option<Usage> {
        self.usage.get()
    }

    /// つながらずに止まったのなら、curl のせいかを調べて、理由を詳しくする。
    pub fn explain(&self, stopped: Stopped) -> Stopped {
        match stopped {
            Stopped::Offline => self.transport.curl_problem().map_or(Stopped::Offline, Stopped::Curl),
            other => other,
        }
    }

    fn ask(&self, target: String) -> Result<Response, Failure> {
        self.send(vec![request(Method::Get, target)]).pop().unwrap_or(Err(Failure::Offline))
    }

    fn write(&self, requests: Vec<Option<Request>>) -> Vec<Result<Row, Failure>> {
        let read = |reply: Response| {
            let row = json(&reply.body).and_then(|value| safe_row(&value));
            row.ok_or(Failure::Unexpected(reply.status))
        };
        self.send(requests).into_iter().map(|answer| answer.and_then(read)).collect()
    }

    /// 送れない要求（None）は、サーバーの bad-path と同じ失敗にして、ほかだけを送る。
    fn send(&self, requests: Vec<Option<Request>>) -> Vec<Result<Response, Failure>> {
        let sendable: Vec<bool> = requests.iter().map(Option::is_some).collect();
        let requests: Vec<Request> = requests.into_iter().flatten().collect();
        let mut answers = self.transport.send(&requests).into_iter();
        let answer = |sent| if sent { self.check(answers.next()) } else { Err(Failure::Unexpected(400)) };
        sendable.into_iter().map(answer).collect()
    }

    /// Memoris のサーバーの、うまくいった答えだけを通す。
    fn check(&self, answer: Option<Result<Response, Offline>>) -> Result<Response, Failure> {
        let Some(Ok(reply)) = answer else { return Err(Failure::Offline) };
        let header = |name: &str| {
            reply.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
        };
        if header("Memoris-Api").is_some_and(|version| version != "1") {
            return Err(Failure::NewerServer);
        }
        if header("Memoris-Api").is_none() {
            // Cloudflare が Worker を動かさずに返す答え
            let limit = b"error code: 1027";
            let limited = reply.status == 429 || reply.body.windows(limit.len()).any(|part| part == limit);
            return Err(if limited { Failure::DailyLimit } else { Failure::Offline });
        }
        let usage = header("Memoris-Usage").and_then(|value| {
            let (notes, images) = value.split_once(' ')?;
            Some(Usage { notes: notes.parse().ok()?, images: images.parse().ok()? })
        });
        if usage.is_some() {
            self.usage.set(usage);
        }
        if reply.status == 200 { Ok(reply) } else { Err(failure(reply.status, &reply.body)) }
    }
}

fn request(method: Method, target: String) -> Option<Request> {
    Some(Request { method, target, headers: Vec::new(), body: Vec::new() })
}

/// 要求の行き先。空、`.`、`..` の区切りは、サーバーに届く前にたたまれて別のファイルを指すので、送らない。
fn target(path: &str) -> Option<String> {
    let mut target = "/v1/files".to_owned();
    for part in path.split('/') {
        if matches!(part, "" | "." | "..") {
            return None;
        }
        target.push('/');
        for byte in part.bytes() {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    target.push(byte.into())
                }
                _ => target.push_str(&format!("%{byte:02X}")),
            }
        }
    }
    Some(target)
}

/// サーバーから届いたパスを、メモのフォルダの中に書いてよいか。どの OS でも、サーバーの `normalizePath` と同じ決まり。
pub(super) fn is_safe(path: &str) -> bool {
    !path.contains(|c: char| c.is_control() || c == '\\')
        && path.split('/').all(|part| !part.is_empty() && !part.starts_with('.'))
}

/// この OS のファイルに使える名前か。`windows` には `cfg!(windows)` を渡す。
/// Windows の決まりは、使えない文字のほかに、機器を指す名前（NUL など）と、終わりの `.` と空白（消える）がある。
/// `:` はドライブや別の中身を指す。Remote は確かめないので、読み書きや送信の前に呼ぶ。
pub fn has_usable_name(path: &str, windows: bool) -> bool {
    let is_device = |part: &str| {
        let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let number = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
        matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || matches!(number, Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
    };
    !windows
        || path.split('/').all(|part| {
            !part.contains(['<', '>', ':', '"', '|', '?', '*'])
                && !part.ends_with(['.', ' '])
                && !is_device(part)
        })
}

fn json(body: &[u8]) -> Option<Value> {
    rune_json::parse_owned(std::str::from_utf8(body).ok()?).ok()
}

/// 1 ページの行と、次の位置と、続きがあるか。
fn page(body: &[u8]) -> Option<(Vec<Listed>, u64, bool)> {
    let page = json(body)?;
    let rows = page.get("rows")?.as_array()?.iter().map(listed).collect::<Option<_>>()?;
    Some((rows, page.get("next")?.as_u64()?, page.get("more")?.as_bool()?))
}

impl Listed {
    /// パスと `seq`。
    fn place(&self) -> (&str, u64) {
        match self {
            Listed::Known(row) => (&row.path, row.seq),
            Listed::Unknown(row) => (&row.path, row.seq),
        }
    }
}

/// 約束どおりの形の行だけを読む。拡張子と種類の組だけは、知らないものも許す。
/// パスが安全かは、`is_safe` で別に確かめる。
pub(super) fn listed(value: &Value) -> Option<Listed> {
    let path = value.get("path")?.as_str()?.to_owned();
    let hash = value.get("hash")?.as_str().filter(|hash| is_hash(hash))?.to_owned();
    let (seq, size) = (value.get("seq")?.as_u64()?, value.get("size")?.as_u64()?);
    let deleted = value.get("deleted")?.as_bool()?;
    let name = value.get("kind")?.as_str()?;
    let kind = Kind::of(&path).filter(|kind| {
        name == match kind {
            Kind::Note => "note",
            Kind::Image => "image",
        }
    });
    let Some(kind) = kind else {
        return Some(Listed::Unknown(Unknown { path, seq, deleted, value: value.clone() }));
    };
    // 並べる順にしか使わないので、おかしくても、ないことにする
    let modified = value.get("modified").and_then(Value::as_u64);
    Some(Listed::Known(Row { path, seq, hash, size, kind, modified, deleted }))
}

pub(super) fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn safe_row(value: &Value) -> Option<Row> {
    match listed(value)? {
        Listed::Known(row) => is_safe(&row.path).then_some(row),
        Listed::Unknown(_) => None,
    }
}

fn failure(status: u16, body: &[u8]) -> Failure {
    let named = || {
        let reply = json(body)?;
        Some(match reply.get("error")?.as_str()? {
            "unauthorized" => Failure::Unauthorized,
            "misconfigured" => Failure::Misconfigured,
            "stale" => match listed(reply.get("row")?).filter(|listed| is_safe(listed.place().0))? {
                Listed::Known(row) => Failure::Stale(row),
                Listed::Unknown(_) => Failure::StaleUnknown,
            },
            "name-taken" => Failure::NameTaken,
            "too-large" => Failure::TooLarge,
            "full" => Failure::Full,
            "not-found" => Failure::NotFound,
            "daily-limit" => Failure::DailyLimit,
            _ => return None,
        })
    };
    named().unwrap_or(Failure::Unexpected(status))
}

#[cfg(test)]
mod tests {
    use super::super::fake::{FakeServer, PAGE_ROWS};
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// 決まった答えを順に返し、届いた要求の行き先を覚える。
    #[derive(Clone, Default)]
    struct Canned {
        answers: Arc<Mutex<VecDeque<Result<Response, Offline>>>>,
        targets: Arc<Mutex<Vec<String>>>,
    }

    impl Transport for Canned {
        fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
            self.targets.lock().unwrap().extend(requests.iter().map(|r| r.target.clone()));
            let mut answers = self.answers.lock().unwrap();
            requests.iter().map(|_| answers.pop_front().expect("答えが足りない")).collect()
        }
    }

    fn canned(answers: Vec<Response>) -> (Remote<Canned>, Canned) {
        let transport = Canned::default();
        transport.answers.lock().unwrap().extend(answers.into_iter().map(Ok));
        (Remote::new(transport.clone()), transport)
    }

    fn page(status: u16, body: &str) -> Response {
        Response { status, headers: Vec::new(), body: body.into() }
    }

    fn api(status: u16, body: &str) -> Response {
        Response { headers: vec![("memoris-api".into(), "1".into())], ..page(status, body) }
    }

    fn json_row(path: &str, seq: u64) -> String {
        let (hash, kind) = ("0".repeat(64), if path.ends_with(".png") { "image" } else { "note" });
        format!(r#"{{"path":{path:?},"seq":{seq},"hash":"{hash}","size":3,"kind":"{kind}","deleted":false}}"#)
    }

    fn upload(path: &str, base: u64, body: &str) -> Upload {
        let hash = hex_lower(&sha256(body.as_bytes()));
        Upload { path: path.into(), base, hash, modified: None, body: body.into() }
    }

    fn row(path: &str, body: &str) -> Row {
        let (hash, size) = (hex_lower(&sha256(body.as_bytes())), body.len() as u64);
        Row { path: path.into(), seq: 1, hash, size, kind: Kind::Note, modified: None, deleted: false }
    }

    #[test]
    fn the_server_can_tell_the_daily_limit_itself() {
        let answers = canned(vec![api(429, r#"{"error":"daily-limit"}"#)]).0.put(vec![upload("a.md", 0, "")]);
        assert_eq!(answers, [Err(Failure::DailyLimit)]);
    }

    #[test]
    fn a_reply_without_the_api_header_is_offline() {
        // ログイン画面の HTML と、ただの 500
        let good = r#"{"server":"s","api":1}"#;
        for reply in [page(200, "<html>Sign in</html>"), page(200, good), page(500, ""), page(302, "")] {
            let (remote, _) = canned(vec![reply]);
            assert_eq!(remote.status(), Err(Failure::Offline));
            assert_eq!(remote.usage(), None);
        }
    }

    /// 答えがうまくいったと言っていても、中は読まない。書いた後の答えかもしれないので、断られたとはみなさない。
    #[test]
    fn a_reply_in_another_version_needs_a_newer_app() {
        for (status, body) in [(200, r#"{"server":"s","api":2}"#), (409, r#"{"error":"stale"}"#), (429, "")] {
            let headers = vec![("Memoris-Api".into(), "2".into()), ("Memoris-Usage".into(), "1 2".into())];
            let (remote, _) = canned(vec![Response { headers, ..page(status, body) }]);
            assert_eq!(remote.status(), Err(Failure::NewerServer));
            assert_eq!(remote.usage(), None);
        }
        assert!(!Failure::NewerServer.is_refusal());
    }

    #[test]
    fn cloudflare_limits_are_the_daily_limit() {
        for reply in [page(429, ""), page(503, "error code: 1027"), page(200, "<p>error code: 1027</p>")] {
            assert_eq!(canned(vec![reply]).0.status(), Err(Failure::DailyLimit));
        }
        // メモに同じ言葉があっても、上限とは間違えない
        let text = "error code: 1027";
        let (remote, _) = canned(vec![api(200, text)]);
        assert_eq!(remote.get(&[row("a.md", text)]), [Ok(text.into())]);
    }

    #[test]
    fn cut_off_contents_are_offline() {
        let (remote, _) = canned(vec![api(200, "hel"), api(200, "hello")]);
        assert_eq!(
            remote.get(&[row("a.md", "hello"), row("b.md", "hello")]),
            [Err(Failure::Offline), Ok(b"hello".to_vec())]
        );
    }

    #[test]
    fn escapes_every_part_of_a_path() {
        for (path, want) in [
            ("daily/a b#?%が.md", Some("/v1/files/daily/a%20b%23%3F%25%E3%81%8C.md")),
            ("a\\b\n\"{x}[1].md", Some("/v1/files/a%5Cb%0A%22%7Bx%7D%5B1%5D.md")),
            ("a..b/...md", Some("/v1/files/a..b/...md")),
            // % で書いた . は、ただの文字として送る
            ("%2e%2e/a.md", Some("/v1/files/%252e%252e/a.md")),
            ("", None),
            ("/a.md", None),
            ("a//b.md", None),
            ("a/", None),
            ("./a.md", None),
            ("a/../b.md", None),
            ("..", None),
        ] {
            assert_eq!(target(path).as_deref(), want, "{path}");
        }
    }

    #[test]
    fn a_refused_path_does_not_disturb_the_others() {
        let (remote, transport) =
            canned(vec![api(200, &json_row("a.md", 1)), api(200, &json_row("b.md", 2))]);
        let answers =
            remote.put(vec![upload("a.md", 0, "a"), upload("../x.md", 0, "x"), upload("b.md", 0, "b")]);
        let paths: Vec<_> = answers.iter().map(|a| a.as_ref().map(|r| r.path.as_str())).collect();
        assert_eq!(paths, [Ok("a.md"), Err(&Failure::Unexpected(400)), Ok("b.md")]);
        assert_eq!(*transport.targets.lock().unwrap(), ["/v1/files/a.md", "/v1/files/b.md"]);

        let (remote, transport) = canned(Vec::new());
        assert_eq!(remote.delete(&[("a/./b.md".into(), 1)]), [Err(Failure::Unexpected(400))]);
        assert_eq!(remote.get(&[row("", "x")]), [Err(Failure::Unexpected(400))]);
        assert!(transport.targets.lock().unwrap().is_empty());
    }

    #[test]
    fn joins_every_page_of_changes() {
        let first = format!(r#"{{"rows":[{}],"next":4,"more":true}}"#, json_row("a.md", 4));
        let second = format!(r#"{{"rows":[{}],"next":9,"more":false}}"#, json_row("b.png", 9));
        let (remote, transport) = canned(vec![api(200, &first), api(200, &second)]);
        let Changes { rows, next, .. } = remote.changes(3).unwrap();
        assert_eq!(rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["a.md", "b.png"]);
        assert_eq!((rows[1].kind, next), (Kind::Image, 9));
        assert_eq!(*transport.targets.lock().unwrap(), ["/v1/changes?since=3", "/v1/changes?since=4"]);

        // 途中のページが届かなければ、全部やり直す
        let (remote, _) = canned(vec![api(200, &first), page(500, "")]);
        assert_eq!(remote.changes(3), Err(Failure::Offline));
    }

    #[test]
    fn reads_more_rows_than_one_page_from_the_server() {
        let remote = Remote::new(FakeServer::default());
        let count = PAGE_ROWS + 1;
        remote.put((0..count).map(|i| upload(&format!("{i}.md"), 0, "")).collect());
        let Changes { rows, next, .. } = remote.changes(0).unwrap();
        assert_eq!((rows.len(), next), (count, count as u64));
        assert_eq!(remote.changes(next), Ok(Changes { next, ..Changes::default() }));
    }

    #[test]
    fn broken_replies_neither_panic_nor_loop() {
        let good = json_row("a.md", 4);
        let with = |from: &str, to: &str| {
            format!(r#"{{"rows":[{}],"next":4,"more":false}}"#, good.replace(from, to))
        };
        assert!(canned(vec![api(200, &with("", ""))]).0.changes(0).is_ok());
        for body in [
            String::new(),
            "null".into(),
            "[]".into(),
            "{".into(),
            "[".repeat(100_000),
            r#"{"rows":[],"next":4}"#.into(),
            r#"{"rows":{},"next":4,"more":false}"#.into(),
            r#"{"rows":[null],"next":4,"more":false}"#.into(),
            r#"{"rows":[],"next":-1,"more":false}"#.into(),
            r#"{"rows":[],"next":1e99,"more":false}"#.into(),
            with(r#""seq":4"#, r#""seq":"4""#),
            with(r#""seq":4,"#, ""),
            with(r#""kind":"note""#, r#""kind":1"#),
            with(r#","kind":"note""#, ""),
            // 知らない種類の行も、形は確かめる
            with(r#""seq":4"#, r#""seq":"4""#).replace("note", "folder"),
            with(&"0".repeat(64), "../../x").replace("note", "folder"),
            with(r#""deleted":false"#, r#""deleted":0"#),
            with(&"0".repeat(64), "../../x"),
            // 続きがあると言いながら、進まないか戻る
            r#"{"rows":[],"next":3,"more":true}"#.into(),
            r#"{"rows":[],"next":2,"more":true}"#.into(),
            r#"{"rows":[],"next":2,"more":false}"#.into(),
            // 続きがあるなら、次の位置は最後の行の seq
            r#"{"rows":[],"next":9,"more":true}"#.into(),
            format!(r#"{{"rows":[{good}],"next":9,"more":true}}"#),
            format!(r#"{{"rows":[{good},{}],"next":4,"more":true}}"#, json_row("b.md", 5)),
        ] {
            let (remote, transport) = canned(vec![api(200, &body)]);
            assert_eq!(remote.changes(3), Err(Failure::Unexpected(200)), "{body:.80}");
            assert_eq!(transport.targets.lock().unwrap().len(), 1);
        }
        let invalid = Response { body: vec![b'"', 0xff, b'"'], ..api(200, "") };
        for reply in [api(200, "{}"), api(200, r#"{"server":1}"#), invalid] {
            assert_eq!(canned(vec![reply]).0.status(), Err(Failure::Unexpected(200)));
        }
        assert_eq!(
            canned(vec![api(200, "{}")]).0.put(vec![upload("a.md", 0, "")]),
            [Err(Failure::Unexpected(200))]
        );
    }

    /// 新しい Memoris が送ったもの。ほかの行は止めない。
    #[test]
    fn rows_of_an_unknown_kind_are_set_apart() {
        let row = |path: &str, seq, kind: &str| {
            let row = json_row(path, seq);
            let (start, _) = row.split_once(r#""kind":"#).unwrap();
            format!(r#"{start}"kind":{kind:?},"deleted":false}}"#)
        };
        let rows = [
            json_row("a.md", 1),
            row("b.txt", 2, "text"),
            row("c.md", 3, "page"),
            row("d.png", 4, "note"),
            row("e.pdf", 5, "image"),
            row(".git/f.txt", 6, "text"),
        ];
        let first = format!(r#"{{"rows":[{}],"next":6,"more":true}}"#, rows.join(","));
        let second = r#"{"rows":[],"next":6,"more":false}"#;
        let changes = canned(vec![api(200, &first), api(200, second)]).0.changes(0).unwrap();
        assert_eq!(changes.rows.iter().map(|row| row.path.as_str()).collect::<Vec<_>>(), ["a.md"]);
        let unknown: Vec<_> = changes.unknown.iter().map(|row| (row.path.as_str(), row.seq)).collect();
        assert_eq!(unknown, [("b.txt", 2), ("c.md", 3), ("d.png", 4), ("e.pdf", 5)]);

        let stale = format!(r#"{{"error":"stale","row":{}}}"#, rows[2]);
        let (remote, _) = canned(vec![api(409, &stale), api(200, &rows[2])]);
        let answers = remote.put(vec![upload("c.md", 0, ""), upload("c.md", 0, "")]);
        assert_eq!(answers, [Err(Failure::StaleUnknown), Err(Failure::Unexpected(200))]);
    }

    /// 更新日時がないか、おかしい行も、ほかは使う。
    #[test]
    fn a_strange_time_of_change_does_not_stop_a_row() {
        for (time, want) in [
            ("", None),
            (r#","modified":null"#, None),
            (r#","modified":"1""#, None),
            (r#","modified":-1"#, None),
            (r#","modified":1.5"#, None),
            (r#","modified":1600000000123"#, Some(1_600_000_000_123)),
        ] {
            let row = json_row("a.md", 4).replace('}', &format!("{time}}}"));
            let (remote, _) = canned(vec![api(200, &format!(r#"{{"rows":[{row}],"next":4,"more":false}}"#))]);
            assert_eq!(remote.changes(0).unwrap().rows[0].modified, want, "{time}");
        }
    }

    #[test]
    fn leaves_out_rows_that_must_not_be_written_here() {
        let bad = [
            "../a.md",
            "/etc/a.md",
            "a/../../b.md",
            ".git/a.md",
            "a/.b.md",
            "a\\..\\b.md",
            "a\tb.md",
            "a//b.md",
        ];
        let rows: Vec<_> = bad.iter().chain(&["ok.md"]).map(|path| json_row(path, 4)).collect();
        let (remote, _) =
            canned(vec![api(200, &format!(r#"{{"rows":[{}],"next":4,"more":false}}"#, rows.join(",")))]);
        let Changes { rows, next, .. } = remote.changes(0).unwrap();
        assert_eq!(rows.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["ok.md"]);
        assert_eq!(next, 4);

        for path in bad {
            let stale = format!(r#"{{"error":"stale","row":{}}}"#, json_row(path, 4));
            let (remote, _) = canned(vec![api(409, &stale), api(200, &json_row(path, 4))]);
            let files = vec![upload("a.md", 0, ""), upload("a.md", 0, "")];
            assert_eq!(remote.put(files), [Err(Failure::Unexpected(409)), Err(Failure::Unexpected(200))]);
        }
    }

    /// Windows で使えない名前。ほかの OS では使える。
    const NOT_ON_WINDOWS: [&str; 18] = [
        "C:a.md",
        "C:/a.md",
        "a.md:b.md",
        "a<b.md",
        "a>b.md",
        "a\"b.md",
        "a|b.md",
        "a?.md",
        "a*.md",
        "x/NUL.md",
        "nul/a.md",
        "con.md",
        "com1.a.md",
        "LPT9 .md",
        "COM¹.md",
        "CONIN$.md",
        "dir./a.md",
        "dir /a.md",
    ];

    #[test]
    fn knows_the_names_windows_cannot_use() {
        for path in NOT_ON_WINDOWS.into_iter().chain(["a.md.", "a.md "]) {
            assert!(has_usable_name(path, false), "{path}");
            assert!(!has_usable_name(path, true), "{path}");
        }
        for path in ["a.md", "daily/が メモ.md", "console.md", "com.md", "com10.md", "a.nul.md", " a. b.md"]
        {
            assert!(has_usable_name(path, true), "{path}");
        }
    }

    /// 数えて知らせられるよう、Remote は隠さない。
    #[test]
    fn passes_on_names_that_only_windows_cannot_use() {
        let rows: Vec<_> = NOT_ON_WINDOWS.iter().map(|path| json_row(path, 4)).collect();
        let (remote, _) =
            canned(vec![api(200, &format!(r#"{{"rows":[{}],"next":4,"more":false}}"#, rows.join(",")))]);
        assert_eq!(remote.changes(0).unwrap().rows.len(), NOT_ON_WINDOWS.len());
    }

    #[test]
    fn syncs_the_same_pictures_the_editor_shows() {
        for name in ["a.png", "a.JPG", "a.jpeg", "a.gif", "a.webp", "a.svg", "a.bmp", "a.md", "png"] {
            assert_eq!(Kind::of(name) == Some(Kind::Image), crate::store::is_image(name.as_ref()), "{name}");
        }
    }

    #[test]
    fn names_every_failure() {
        let stale = format!(r#"{{"error":"stale","row":{}}}"#, json_row("a.md", 7));
        for (status, body, want) in [
            (409, r#"{"error":"name-taken"}"#, Failure::NameTaken),
            (413, r#"{"error":"too-large"}"#, Failure::TooLarge),
            (507, r#"{"error":"full"}"#, Failure::Full),
            (404, r#"{"error":"not-found"}"#, Failure::NotFound),
            (401, r#"{"error":"unauthorized"}"#, Failure::Unauthorized),
            (500, r#"{"error":"misconfigured"}"#, Failure::Misconfigured),
            (400, r#"{"error":"bad-path"}"#, Failure::Unexpected(400)),
            (400, r#"{"error":"bad-hash"}"#, Failure::Unexpected(400)),
            (409, r#"{"error":"stale"}"#, Failure::Unexpected(409)),
            (409, r#"{"error":"stale","row":{"path":1}}"#, Failure::Unexpected(409)),
            (418, r#"{"error":7}"#, Failure::Unexpected(418)),
            (500, "oops", Failure::Unexpected(500)),
        ] {
            assert_eq!(
                canned(vec![api(status, body)]).0.put(vec![upload("a.md", 0, "")]),
                [Err(want)],
                "{body}"
            );
        }
        let answer = canned(vec![api(409, &stale)]).0.put(vec![upload("a.md", 0, "")]).remove(0);
        assert!(matches!(answer, Err(Failure::Stale(row)) if row.path == "a.md" && row.seq == 7));
    }

    #[test]
    fn remembers_the_last_usage() {
        let usage = |value: &str, mut reply: Response| {
            reply.headers.push(("Memoris-Usage".into(), value.into()));
            reply
        };
        let status = r#"{"server":"s","api":1}"#;
        let (remote, _) = canned(vec![
            usage("12 34", api(404, r#"{"error":"not-found"}"#)),
            usage("5", api(200, status)),
            usage("5 -6", api(200, status)),
            api(200, status),
            usage("7 8", api(200, status)),
        ]);
        assert_eq!(remote.usage(), None);
        assert_eq!(remote.status(), Err(Failure::NotFound));
        for _ in 0..3 {
            assert_eq!(remote.status().as_deref(), Ok("s"));
            assert_eq!(remote.usage(), Some(Usage { notes: 12, images: 34 }));
        }
        remote.status().unwrap();
        assert_eq!(remote.usage(), Some(Usage { notes: 7, images: 8 }));
    }
}
