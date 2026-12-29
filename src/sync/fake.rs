//! テスト用の、手元だけのサーバー。`cloudflare/src/index.ts` と `store.ts` と同じ答えを返す。
use super::files::KEEP_REMOVED_DAYS;
use super::remote::is_hash;
use super::scan::key;
use super::{Kind, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Method, Offline, Request, Response, Row, Transport};
use rune_json::{Value, json};
use rune_sha::{hex_lower, sha256};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

pub const MAX_NOTES_TOTAL_BYTES: u64 = 950_000_000;
pub const MAX_IMAGES_TOTAL_BYTES: u64 = 9_500_000_000;
pub const PAGE_ROWS: usize = 500;

/// `Clone` は同じサーバーを指す。
#[derive(Clone)]
pub struct FakeServer(Arc<Mutex<State>>);

impl Default for FakeServer {
    /// 新しい、空のサーバー。ID は 1 つずつ違う。
    fn default() -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(1);
        let id = format!("fake-{}", COUNT.fetch_add(1, Ordering::Relaxed));
        Self(Arc::new(Mutex::new(State { id, max_notes: MAX_NOTES_TOTAL_BYTES, ..State::default() })))
    }
}

#[derive(Default)]
struct State {
    id: String,
    /// メモの合計の上限。
    max_notes: u64,
    fail: usize,
    lose: usize,
    limit: usize,
    hold: usize,
    /// 止める要求を送る端末。
    holder: usize,
    /// まだ途中にある要求と、送った端末。
    held: Vec<(usize, Request)>,
    seq: u64,
    /// 鍵は、パスの `key`。
    files: HashMap<String, File>,
    /// 置いた画像の大きさと、中身を確かめたか。鍵は hash。消した画像も残る。
    pictures: HashMap<String, (u64, bool)>,
    /// 消したメモのバイト数。
    deleted: u64,
    /// アプリが知らない種類だと答える行の `key`。
    strange: HashSet<String>,
}

struct File {
    row: Row,
    body: Vec<u8>,
}

type Refused = (&'static str, Option<Row>);

impl FakeServer {
    /// 次の `n` 件の要求を、届かなかったことにする。
    pub fn fail_next(&self, n: usize) {
        self.state().fail = n;
    }

    /// 次の `n` 件の要求を行ってから、答えだけを届かなかったことにする。
    pub fn lose_next_reply(&self, n: usize) {
        self.state().lose = n;
    }

    /// 次の `n` 件の要求を行ってから、その途中で 1 日の上限に達したと答える。
    pub fn limit_next_reply(&self, n: usize) {
        self.state().limit = n;
    }

    /// 端末 `from` が送る次の `n` 件の要求を途中で止め、答えは届かなかったことにする。
    pub fn hold_next(&self, n: usize, from: usize) {
        let mut state = self.state();
        (state.hold, state.holder) = (n, from);
    }

    /// 止めておいた要求を、今になって行う。
    pub fn deliver_late(&self) {
        let mut state = self.state();
        for (_, request) in std::mem::take(&mut state.held) {
            state.answer(&request);
        }
    }

    /// `from` が true を返す端末の、止めておいた要求を、もう届かないことにする。
    pub fn drop_held(&self, from: impl Fn(usize) -> bool) {
        self.state().held.retain(|(name, _)| !from(*name));
    }

    /// メモの合計の上限を、今の大きさから `room` バイト先にする。None なら、本物と同じに戻す。
    pub fn leave_room(&self, room: Option<u64>) {
        let mut state = self.state();
        state.max_notes = room.map_or(MAX_NOTES_TOTAL_BYTES, |room| state.note_bytes() + room);
    }

    /// `path` の行を、新しい Memoris が、アプリの知らない種類か、また知っている種類に変えたことにする。
    pub fn make_strange(&self, path: &str, is_strange: bool) {
        let mut state = self.state();
        state.seq += 1;
        let (key, seq) = (key(path), state.seq);
        state.files.get_mut(&key).expect("行がない").row.seq = seq;
        if is_strange {
            state.strange.insert(key);
        } else {
            state.strange.remove(&key);
        }
    }

    /// 消した印も入れた、すべての行。`seq` の順。
    pub fn rows(&self) -> Vec<Row> {
        self.state().rows()
    }

    /// 消していないファイルの中身。
    pub fn body(&self, path: &str) -> Option<Vec<u8>> {
        self.state().live(path).map(|file| file.body.clone())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Transport for FakeServer {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        let mut state = self.state();
        let mut answer = |request: &Request| {
            if state.fail > 0 {
                state.fail -= 1;
                return Err(Offline);
            }
            if state.hold > 0 {
                state.hold -= 1;
                let Request { method, target, headers, body } = request;
                let (target, headers, body) = (target.clone(), headers.clone(), body.clone());
                let from = state.holder;
                state.held.push((from, Request { method: *method, target, headers, body }));
                return Err(Offline);
            }
            let reply = state.answer(request);
            if state.lose > 0 {
                state.lose -= 1;
                return Err(Offline);
            }
            if state.limit > 0 {
                state.limit -= 1;
                let (status, body) = state.refusal(("daily-limit", None));
                return Ok(Response { status, headers: vec![("Memoris-Api".into(), "1".into())], body });
            }
            Ok(reply)
        };
        requests.iter().map(&mut answer).collect()
    }
}

impl State {
    fn answer(&mut self, request: &Request) -> Response {
        let (path, query) = request.target.split_once('?').unwrap_or((&request.target, ""));
        let mut headers = vec![("Memoris-Api".to_owned(), "1".to_owned())];
        let result = match (request.method, path) {
            (Method::Get, "/v1/status") => {
                let limits = json!({
                    "noteBytes": MAX_NOTE_BYTES,
                    "fileBytes": MAX_IMAGE_BYTES,
                    "notesTotalBytes": MAX_NOTES_TOTAL_BYTES,
                    "filesTotalBytes": MAX_IMAGES_TOTAL_BYTES,
                    "keepDeletedDays": KEEP_REMOVED_DAYS,
                });
                Ok(text(&json!({ "server": (self.id.as_str()), "api": 1, "limits": limits })))
            }
            (Method::Get, "/v1/changes") => {
                Ok(self.changes(query.strip_prefix("since=").and_then(|n| n.parse().ok()).unwrap_or(0)))
            }
            _ => match path.strip_prefix("/v1/files/") {
                Some(encoded) => self.file(request, encoded, &mut headers),
                None => Err(("not-found", None)),
            },
        };
        headers.push(("Memoris-Server".to_owned(), self.id.clone()));
        headers.push(("Memoris-Usage".to_owned(), self.usage()));
        let (status, body) = result.map_or_else(|refused| self.refusal(refused), |body| (200, body));
        Response { status, headers, body }
    }

    fn file(
        &mut self,
        request: &Request,
        encoded: &str,
        headers: &mut Vec<(String, String)>,
    ) -> Result<Vec<u8>, Refused> {
        let path = file_path(encoded).ok_or(("bad-path", None))?;
        let kind = kind_of(&path);
        let header = |name| request.headers.iter().find(|(n, _)| *n == name).map(|(_, value)| value.as_str());
        // 数でなければ、どの seq とも合わない
        let base = header("Memoris-Base").and_then(|n| n.parse().ok());
        let row = match request.method {
            Method::Get => {
                let file = self.live(&path).ok_or(("not-found", None))?;
                headers.push(("Memoris-Seq".to_owned(), file.row.seq.to_string()));
                headers.push(("Memoris-Hash".to_owned(), file.row.hash.clone()));
                headers
                    .extend(file.row.modified.map(|time| ("Memoris-Modified".to_owned(), time.to_string())));
                return Ok(file.body.clone());
            }
            Method::Put => {
                let modified = header("Memoris-Modified").and_then(modified_time);
                self.put(
                    path,
                    kind,
                    header("Memoris-Hash").unwrap_or_default(),
                    base,
                    modified,
                    &request.body,
                )?
            }
            Method::Delete => self.remove(&path, base)?,
        };
        Ok(text(&self.row_json(&row)))
    }

    fn changes(&self, since: u64) -> Vec<u8> {
        let mut rows = self.rows();
        rows.retain(|row| row.seq > since);
        let more = rows.len() > PAGE_ROWS;
        rows.truncate(PAGE_ROWS);
        let next = rows.last().map_or(since, |row| row.seq);
        let rows = Value::Array(rows.iter().map(|row| self.row_json(row)).collect());
        text(&json!({ "rows": rows, "next": next, "more": more }))
    }

    fn put(
        &mut self,
        path: String,
        kind: Kind,
        hash: &str,
        base: Option<u64>,
        modified: Option<u64>,
        body: &[u8],
    ) -> Result<Row, Refused> {
        let size = body.len() as u64;
        let max = if kind == Kind::Note { MAX_NOTE_BYTES } else { MAX_IMAGE_BYTES };
        if size > max {
            return Err(("too-large", None));
        }
        let matches = hex_lower(&sha256(body)) == hash;
        if kind == Kind::Image && is_hash(hash) {
            self.reserve(hash, size, matches)?;
        }
        if !matches {
            return Err(("bad-hash", None));
        }

        let found = self.files.get(&key(&path)).map(|file| &file.row);
        let live = found.filter(|row| !row.deleted);
        // 今の行を知っている端末だけが、大文字と小文字を変えられる
        if live.is_some_and(|row| row.path != path && base != Some(row.seq)) {
            return Err(("name-taken", None));
        }
        // 送り直しを競合にしない
        if let Some(same) = live.filter(|row| row.path == path && row.hash == hash) {
            return Ok(same.clone());
        }
        // 消した行には、新規（0）としても、その行の続きとしても書ける
        let fresh = base == Some(0) && live.is_none();
        if !fresh {
            let row = found.ok_or(("not-found", None))?;
            if base != Some(row.seq) {
                return Err(("stale", Some(row.clone())));
            }
        }
        // 大文字と小文字だけの変更では、中身が増えない
        let is_new = !live.is_some_and(|row| row.path != path && row.hash == hash);
        let (added, freed) = match kind {
            Kind::Note => (size, live.map_or(0, |row| row.size)),
            Kind::Image => (0, 0),
        };
        let grows = live.is_none() || added > freed;
        if is_new && grows && self.note_bytes() + added > self.max_notes + freed {
            return Err(("full", None));
        }
        let modified = if is_new { modified.or_else(now) } else { live.and_then(|row| row.modified) };
        self.seq += 1;
        let row = Row { path, seq: self.seq, hash: hash.to_owned(), size, kind, modified, deleted: false };
        self.files.insert(key(&row.path), File { row: row.clone(), body: body.to_vec() });
        Ok(row)
    }

    /// 画像の場所を取る。中身を確かめるまでは、大きいほうで数える。
    fn reserve(&mut self, hash: &str, size: u64, matches: bool) -> Result<(), Refused> {
        let known = self.pictures.get(hash).copied();
        let before = known.map_or(0, |(size, _)| size);
        let reserved = if known.is_some_and(|(_, stored)| stored) { before } else { size.max(before) };
        if reserved > before && self.image_bytes() + reserved - before > MAX_IMAGES_TOTAL_BYTES {
            return Err(("full", None));
        }
        if known.is_none() && self.note_bytes() > self.max_notes {
            return Err(("full", None));
        }
        let stored = known.is_some_and(|(_, stored)| stored);
        self.pictures.insert(hash.to_owned(), if matches { (size, true) } else { (reserved, stored) });
        Ok(())
    }

    fn remove(&mut self, path: &str, base: Option<u64>) -> Result<Row, Refused> {
        let file = self.files.get_mut(&key(path)).ok_or(("not-found", None))?;
        if file.row.deleted {
            return Ok(file.row.clone());
        }
        if base != Some(file.row.seq) {
            return Err(("stale", Some(file.row.clone())));
        }
        self.seq += 1;
        (file.row.seq, file.row.deleted) = (self.seq, true);
        file.body = Vec::new();
        if file.row.kind == Kind::Note {
            self.deleted += file.row.size;
        }
        Ok(file.row.clone())
    }

    fn live(&self, path: &str) -> Option<&File> {
        self.files.get(&key(path)).filter(|file| file.row.path == path && !file.row.deleted)
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = self.files.values().map(|file| file.row.clone()).collect();
        rows.sort_by_key(|row| row.seq);
        rows
    }

    fn image_bytes(&self) -> u64 {
        self.pictures.values().map(|(size, _)| size).sum()
    }

    /// 本物ではデータベースの大きさ。ここでは、メモのバイト数だけを数える。
    fn note_bytes(&self) -> u64 {
        let notes = self.files.values().filter(|file| file.row.kind == Kind::Note);
        notes.map(|file| file.body.len() as u64).sum::<u64>() + self.deleted
    }

    fn usage(&self) -> String {
        format!("{} {}", self.note_bytes(), self.image_bytes())
    }

    fn refusal(&self, (error, row): Refused) -> (u16, Vec<u8>) {
        let status = match error {
            "not-found" => 404,
            "stale" | "name-taken" => 409,
            "too-large" => 413,
            "full" => 507,
            "daily-limit" => 429,
            _ => 400,
        };
        let body = match row {
            Some(row) => json!({ "error": error, "row": (self.row_json(&row)) }),
            None => json!({ "error": error }),
        };
        (status, text(&body))
    }

    fn row_json(&self, row: &Row) -> Value {
        let kind = match row.kind {
            _ if self.strange.contains(&key(&row.path)) => "page",
            Kind::Note => "note",
            Kind::Image => "image",
        };
        json!({
            "path": (row.path.as_str()),
            "seq": (row.seq),
            "hash": (row.hash.as_str()),
            "size": (row.size),
            "kind": kind,
            "modified": (row.modified.map_or(Value::Null, |time| json!(time))),
            "deleted": (row.deleted),
        })
    }
}

/// サーバーの `kindOf`。アプリの `Kind::of` と違い、知らない拡張子も受け取る。
fn kind_of(path: &str) -> Kind {
    if Kind::of(path) == Some(Kind::Note) { Kind::Note } else { Kind::Image }
}

/// サーバーの `modifiedTime`。
fn modified_time(value: &str) -> Option<u64> {
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    let is_number = !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    value.parse().ok().filter(|time| is_number && *time <= MAX_SAFE_INTEGER)
}

fn now() -> Option<u64> {
    let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).ok()?;
    time.as_millis().try_into().ok()
}

fn text(value: &Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

/// サーバーの `filePath` と `normalizePath`。
pub fn file_path(encoded: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in encoded.split('/') {
        let part = decode(part)?;
        // %2F で区切りを作らせない
        if part.is_empty()
            || part.starts_with('.')
            || part.contains(|c: char| c.is_control() || "/\\".contains(c))
        {
            return None;
        }
        parts.push(part);
    }
    Some(rune_unicode::to_nfc(&parts.join("/")).into_owned())
}

fn decode(part: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = part.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => {
                let digit = |b: Option<u8>| char::from(b?).to_digit(16);
                (digit(rest.next())? * 16 + digit(rest.next())?) as u8
            }
            _ => byte,
        });
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::super::{Failure, Method, Remote, Upload};
    use super::*;
    use rune_sha::{hex_lower, sha256};

    fn upload(path: &str, body: &[u8]) -> Upload {
        Upload {
            path: path.into(),
            base: 0,
            hash: hex_lower(&sha256(body)),
            modified: None,
            body: body.into(),
        }
    }

    #[test]
    fn has_the_same_limits_as_the_worker() {
        let worker = include_str!("../../cloudflare/src/store.ts");
        for (name, value) in [
            ("MAX_NOTE_BYTES", MAX_NOTE_BYTES),
            ("MAX_IMAGE_BYTES", MAX_IMAGE_BYTES),
            ("MAX_NOTES_TOTAL_BYTES", MAX_NOTES_TOTAL_BYTES),
            ("MAX_IMAGES_TOTAL_BYTES", MAX_IMAGES_TOTAL_BYTES),
            ("PAGE_ROWS", PAGE_ROWS as u64),
        ] {
            let (_, rest) = worker.split_once(&format!("export const {name} = ")).unwrap();
            let written = rest.split_once(';').unwrap().0.replace('_', "");
            assert_eq!(written, value.to_string(), "{name}");
        }
    }

    #[test]
    fn a_failed_request_changes_nothing() {
        let server = FakeServer::default();
        let remote = Remote::new(server.clone());
        server.fail_next(1);
        let answers = remote.put(vec![upload("a.md", b"a"), upload("b.md", b"b")]);
        assert_eq!(answers[0], Err(Failure::Offline));
        assert_eq!(server.rows(), [answers[1].clone().unwrap()]);
        assert_eq!((server.body("a.md"), server.body("b.md")), (None, Some(b"b".to_vec())));
        assert!(remote.put(vec![upload("a.md", b"a")])[0].is_ok());
    }

    #[test]
    fn a_lost_reply_still_changes_the_server() {
        let server = FakeServer::default();
        let remote = Remote::new(server.clone());
        server.lose_next_reply(1);
        let answers = remote.put(vec![upload("a.md", b"a"), upload("b.md", b"b")]);
        assert_eq!(answers[0], Err(Failure::Offline));
        assert_eq!(answers[1].as_ref().unwrap().seq, 2);
        assert_eq!(server.body("a.md"), Some(b"a".to_vec()));
        // 送り直しても、増えない
        assert_eq!(remote.put(vec![upload("a.md", b"a")])[0].as_ref().unwrap().seq, 1);
        server.lose_next_reply(1);
        assert_eq!(remote.delete(&[("a.md".into(), 1)]), [Err(Failure::Offline)]);
        assert!(server.rows()[1].deleted);

        // 届かない要求は、答えを失う数に入らない
        server.fail_next(1);
        server.lose_next_reply(1);
        let answers = remote.put(vec![upload("c.md", b"c"), upload("d.md", b"d"), upload("e.md", b"e")]);
        assert_eq!(answers.iter().map(Result::is_ok).collect::<Vec<_>>(), [false, false, true]);
        assert_eq!((server.body("c.md"), server.body("d.md")), (None, Some(b"d".to_vec())));
    }

    /// `cloudflare/test/full.test.ts` と同じこと。
    #[test]
    fn a_full_server_refuses_only_what_grows() {
        let server = FakeServer::default();
        let remote = Remote::new(server.clone());
        let put = |path: &str, base: u64, body: &[u8]| {
            remote.put(vec![Upload { base, ..upload(path, body) }]).remove(0).map(|row| row.seq)
        };
        let delete =
            |path: &str, base: u64| remote.delete(&[(path.into(), base)]).remove(0).map(|row| row.seq);
        assert_eq!((put("a.md", 0, b"one"), put("p.png", 0, b"picture")), (Ok(1), Ok(2)));
        server.leave_room(Some(2));
        assert_eq!(put("b.md", 0, b"two"), Err(Failure::Full));
        assert_eq!(put("a.md", 1, b"longer"), Err(Failure::Full));
        assert_eq!(put("a.md", 9, b"longer").map_err(|e| matches!(e, Failure::Stale(_))), Err(true));
        assert_eq!((put("a.md", 1, b"three"), put("q.png", 0, b"other")), (Ok(3), Ok(4)));

        // もう上限を超えている
        server.state().max_notes = 4;
        assert_eq!(put("r.png", 0, b"new"), Err(Failure::Full));
        assert_eq!(put("r.png", 0, b"other"), Err(Failure::Full));
        assert_eq!(remote.usage().unwrap().images, 12);
        assert_eq!((put("a.md", 0, b"three"), put("A.md", 3, b"three")), (Ok(3), Ok(5)));
        assert_eq!((put("P.png", 2, b"picture"), delete("P.png", 6)), (Ok(6), Ok(7)));
        // 増えない書き換えはできる
        server.state().max_notes = 2;
        assert_eq!((put("A.md", 5, b"longer"), put("A.md", 5, b"other")), (Err(Failure::Full), Ok(8)));
        assert_eq!((put("A.md", 8, b"two"), put("b.md", 0, b"")), (Ok(9), Err(Failure::Full)));
        // 消した中身も、30 日の間は数える
        assert_eq!((delete("A.md", 9), put("b.md", 0, b"")), (Ok(10), Err(Failure::Full)));
    }

    #[test]
    fn every_new_server_has_its_own_id() {
        let server = FakeServer::default();
        let id = |server: &FakeServer| Remote::new(server.clone()).status().unwrap();
        assert_eq!(id(&server), id(&server.clone()));
        assert_ne!(id(&server), id(&FakeServer::default()));
    }

    /// 今の Memoris が送らないファイルも、サーバーは受け取る。
    #[test]
    fn takes_any_visible_file() {
        let server = FakeServer::default();
        for (path, kind) in [("a.pdf", Kind::Image), ("docs/README", Kind::Image), ("a.MD", Kind::Note)] {
            let request = Request {
                method: Method::Put,
                target: format!("/v1/files/{path}"),
                headers: vec![("Memoris-Base", "0".into()), ("Memoris-Hash", hex_lower(&sha256(b"a")))],
                body: b"a".to_vec(),
            };
            assert_eq!(server.send(&[request]).remove(0).ok().unwrap().status, 200, "{path}");
            assert_eq!((server.body(path), server.rows().pop().unwrap().kind), (Some(b"a".to_vec()), kind));
        }
    }

    #[test]
    fn refuses_what_the_worker_refuses() {
        let server = FakeServer::default();
        for target in [
            "/v1/files/a%2Fb.md",
            "/v1/files/a%5Cb.md",
            "/v1/files/a%00.md",
            "/v1/files/%FF.md",
            "/v1/files/%2e%2e/a.md",
            "/v1/files/a%2.md",
            "/v1/files/",
        ] {
            let request =
                Request { method: Method::Get, target: target.into(), headers: Vec::new(), body: Vec::new() };
            assert_eq!(server.send(&[request]).remove(0).ok().unwrap().status, 400, "{target}");
        }
        // base がなければ、書き換えない
        let hash = hex_lower(&sha256(b"a"));
        let request = Request {
            method: Method::Put,
            target: "/v1/files/a.md".into(),
            headers: vec![("Memoris-Hash", hash)],
            body: b"a".to_vec(),
        };
        assert_eq!(server.send(&[request]).remove(0).ok().unwrap().status, 404);
        assert_eq!(server.rows(), []);
    }
}
