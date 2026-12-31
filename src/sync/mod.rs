//! 利用者が自分の Cloudflare に置いたサーバーとの同期。
//! 約束（/v1）は `cloudflare/src/index.ts` と `store.ts` が決める。
//! 画面には頼らない。`rune` を使うのは、鍵の保管（`account`）だけ。
mod account;
#[cfg(target_os = "android")]
mod android;
mod bases;
mod chosen;
pub mod curl;
pub mod decide;
pub mod engine;
#[doc(hidden)]
pub mod fake;
mod files;
mod moves;
pub mod record;
pub mod remote;
pub mod scan;
#[cfg(test)]
mod test_server;
#[cfg(any(test, target_os = "android"))]
mod wire;

pub use account::{
    Account, BadUrl, clean_url, forget_key, load_key, load_or_make_key, new_key, save_key, use_system_store,
};
#[cfg(target_os = "android")]
pub use android::{phone_line, phone_redirect};
pub(crate) use bases::Bases;
pub use chosen::Chosen;
pub use curl::{Cancel, Curl, MIN_CURL, clean_folders};
pub use decide::{Action, Halt, MANY_GONE, decide, too_many};
pub use engine::{Answer, Hooks, Places, Refused, Report, Skip, Stopped, sync};
pub(crate) use engine::{daily_date, stopped};
pub use files::Removed;
#[cfg(test)]
pub(crate) use files::{KEEP_REMOVED_DAYS, REMOVED_MARK};
pub(crate) use files::{bring_back, clean_removed, is_inside, put_away, removed_notes};
pub use moves::{Moves, mark_text, moved_text};
pub use record::{Change, Doubt, Entry, Mark, Merging, Record, Sending, start_over};
pub use remote::{
    Changes, Failure, Kind, Listed, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Remote, Row, Unknown, Upload, Usage,
    has_usable_name,
};
pub(crate) use scan::is_synced_note;
pub use scan::{Local, Scan, key, scan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Put,
    Delete,
}

#[derive(Clone)]
pub struct Request {
    pub method: Method,
    /// `/v1/…`。パスは % で書き換えてある。
    pub target: String,
    pub headers: Vec<(&'static str, String)>,
    /// `Put` のときだけ送る。
    pub body: Vec<u8>,
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// 答えが届かなかった。後でやり直せばよい。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offline;

/// つながらない理由のうち、この端末の curl のこと。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurlProblem {
    Missing,
    /// `MIN_CURL` より古い。
    TooOld,
}

/// サーバーとのやりとり。同時に送るので、届く順は決まらない。
pub trait Transport: Send {
    /// 答えは `requests` と同じ順。
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>>;

    /// `Offline` の後にだけ呼び、curl のせいだったかを調べる。curl を使わないなら None。
    fn curl_problem(&self) -> Option<CurlProblem> {
        None
    }
}

impl Transport for Box<dyn Transport> {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        (**self).send(requests)
    }

    fn curl_problem(&self) -> Option<CurlProblem> {
        (**self).curl_problem()
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeServer, PAGE_ROWS};
    use super::*;
    use rune_sha::{hex_lower, sha256};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// サーバーの時刻は、これより後。2026-01-01。
    const NOW: u64 = 1_767_225_600_000;

    /// 同じ手順を当てて、答えを並べる。`folder` は、サーバーでまだ使っていない名前にする。
    fn contract<T: Transport>(transport: T, folder: &str) -> Vec<String> {
        let mut log = vec![raw_status(&transport)];
        let remote = Remote::new(transport);
        let id = remote.status().unwrap();
        assert!(!id.is_empty());
        assert_eq!(remote.status().unwrap(), id);
        let start = remote.changes(0).unwrap().next;
        let images = remote.usage().unwrap().images;
        let shift = |mut row: Row| {
            row.seq -= start;
            // サーバーが決めた時刻は、比べられない
            row.modified = row.modified.filter(|time| *time < NOW);
            row
        };
        let shown = |result: Result<Row, Failure>| match result {
            Err(Failure::Stale(row)) => Err(Failure::Stale(shift(row))),
            other => other.map(shift),
        };
        let upload = |path: &str, base: u64, body: &[u8]| Upload {
            path: format!("{folder}/{path}"),
            base,
            hash: hex_lower(&sha256(body)),
            modified: Some(1_600_000_000_123),
            body: body.to_vec(),
        };
        let mut note = |step: &str, answer: Result<Row, Failure>| {
            log.push(format!("{step}: {:?}", shown(answer.clone())));
            answer
        };
        let put = |file: Upload| remote.put(vec![file]).remove(0);
        let delete = |path: &str, base: u64| remote.delete(&[(format!("{folder}/{path}"), base)]).remove(0);
        let get = |row: &Row| remote.get(std::slice::from_ref(row)).remove(0);

        let name = "a b#?%'(が.md";
        let one = note("add", put(upload(name, 0, b"one"))).unwrap();
        assert_eq!(get(&one).unwrap(), b"one");
        let _ = note("same again", put(upload(name, 0, b"one")));
        let _ = note("same in NFD", put(upload("a b#?%'(か\u{3099}.md", 0, b"one")));
        let _ = note("stale", put(upload(name, 0, b"two")));
        let two = note("update", put(upload(name, one.seq, b"two"))).unwrap();
        assert_eq!(get(&one), Err(Failure::Offline), "前の行の hash とは合わない");
        let _ = note("other case", put(upload("A b#?%'(が.md", 0, b"two")));
        let _ = note("bad hash", put(Upload { hash: one.hash.clone(), ..upload(name, two.seq, b"three") }));
        let _ = note("bad path", put(upload(".git/a.md", 0, b"x")));
        let _ = note("unknown base", put(upload("new.md", start + 1_000_000, b"x")));
        let _ = note("delete stale", delete(name, one.seq));
        let gone = note("delete", delete(name, two.seq)).unwrap();
        let _ = note("delete again", delete(name, 0));
        let _ = note("delete missing", delete("none.md", 0));
        assert_eq!(get(&two), Err(Failure::NotFound));
        let _ = note("stale on deleted", put(upload(name, one.seq, b"four")));
        let _ = note("back in other case", put(upload("A b#?%'(が.md", gone.seq, b"four")));
        let lower = note("lower case", put(upload("case.md", 0, b"one"))).unwrap();
        let _ = note("case with an old base", put(upload("Case.md", 0, b"one")));
        let upper = note("only the case", put(upload("Case.md", lower.seq, b"one"))).unwrap();
        assert_eq!(get(&upper).unwrap(), b"one");
        assert_eq!(get(&lower), Err(Failure::NotFound));
        let _ = note("only the case again", put(upload("Case.md", lower.seq, b"one")));
        let _ = note("case and contents", put(upload("cASE.md", upper.seq, b"two")));
        let later = |file: Upload| Upload { modified: Some(1_650_000_000_456), ..file };
        let timed = note("time", put(later(upload("time.md", 0, b"one")))).unwrap();
        let _ = note("time of the same contents", put(upload("time.md", 0, b"one")));
        let _ = note("time and only the case", put(upload("Time.md", timed.seq, b"one")));
        for (path, modified) in [("server.md", None), ("unsafe.md", Some(u64::MAX))] {
            let row = put(Upload { modified, ..upload(path, 0, b"one") }).unwrap();
            assert!(row.modified.is_some_and(|time| time > NOW), "サーバーの時刻になる: {row:?}");
        }
        let empty = note("empty", put(upload("empty.md", 0, b""))).unwrap();
        assert_eq!(get(&empty).unwrap(), b"");

        // 画像は、前の実行と中身が同じにならないようにする
        let picture: Vec<u8> = folder.bytes().chain((0..3_000_000u32).map(|i| (i % 251) as u8)).collect();
        let image = note("picture", put(upload("p.png", 0, &picture))).unwrap();
        assert!(get(&image).unwrap() == picture);
        let _ = note("same picture", put(upload("q.JPG", 0, &picture)));
        let _ = note(
            "bad picture",
            put(Upload { hash: hex_lower(&sha256(folder.as_bytes())), ..upload("r.png", 0, b"r") }),
        );
        let _ = note("no picture hash", put(Upload { hash: String::new(), ..upload("r.png", 0, b"r") }));
        let _ = note("stale picture", put(upload("p.png", 0, format!("{folder}2").as_bytes())));
        let _ = note("delete picture", delete("p.png", image.seq));
        let _ = note("largest note", put(upload("max.md", 0, &vec![b'a'; MAX_NOTE_BYTES as usize])));
        let _ = note("large note", put(upload("over.md", 0, &vec![b'a'; MAX_NOTE_BYTES as usize + 1])));
        let _ = note("large picture", put(upload("over.png", 0, &vec![0; MAX_IMAGE_BYTES as usize + 1])));

        // 名前を変えたメモ。消した後の行にも、印の `hash` が残る
        let titled = note("title", put(upload("titled.md", 0, b"one"))).unwrap();
        let mark = moved_text(&format!("{folder}/new title.md"));
        let marked = note("mark", put(upload("titled.md", titled.seq, mark.as_bytes()))).unwrap();
        let _ = note("same mark again", put(upload("titled.md", titled.seq, mark.as_bytes())));
        let gone = note("delete the mark", delete("titled.md", marked.seq)).unwrap();
        let _ = note("late mark", put(upload("titled.md", titled.seq, mark.as_bytes())));
        assert!(gone.deleted && gone.hash == hex_lower(&sha256(mark.as_bytes())), "{gone:?}");
        assert!(remote.changes(start).unwrap().rows.contains(&gone));

        // 同じ中身は 2 度数えないので、これも前の実行と変える
        let other = put(upload("other.txt", 0, format!("{folder}3").as_bytes()));
        assert_eq!(other, Err(Failure::Unexpected(200)), "この版は送らないが、サーバーは受け取る");
        let Changes { rows, unknown, next } = remote.changes(start).unwrap();
        log.push(format!("other kinds: {:?}", unknown.iter().map(|row| &row.path).collect::<Vec<_>>()));
        log.push(format!("changes: {} {:?}", next - start, rows.into_iter().map(shift).collect::<Vec<_>>()));
        log.push(format!("images: {}", remote.usage().unwrap().images - images));

        // 1 ページにも、1 回の送信にも入らない数。seq の順は決まらない
        let many: Vec<_> = (0..PAGE_ROWS + 10)
            .map(|i| upload(&format!("many/{i}.md"), 0, format!("{i}").as_bytes()))
            .collect();
        let rows: Vec<Row> = remote.put(many).into_iter().map(Result::unwrap).collect();
        for (i, body) in remote.get(&rows).into_iter().enumerate() {
            assert_eq!(rows[i].path, format!("{folder}/many/{i}.md"));
            assert_eq!(body.unwrap(), format!("{i}").as_bytes());
        }
        let mut sorted = rows.clone();
        sorted.sort_by_key(|row| row.seq);
        let last = sorted[sorted.len() - 1].seq;
        assert_eq!(remote.changes(next).unwrap(), Changes { rows: sorted, unknown: Vec::new(), next: last });
        log
    }

    /// アプリがまだ使わないものも含めた、`/v1/status` の答えと、どの答えにもある ID。
    fn raw_status(transport: &impl Transport) -> String {
        let request =
            Request { method: Method::Get, target: "/v1/status".into(), headers: vec![], body: vec![] };
        let reply = transport.send(&[request]).remove(0).unwrap();
        let body = rune_json::parse_owned(std::str::from_utf8(&reply.body).unwrap()).unwrap();
        let id = reply.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("Memoris-Server"));
        assert_eq!(id.map(|(_, id)| id.as_str()), body.get("server").unwrap().as_str());
        let limits = body.get("limits").unwrap();
        let limit = |name| (name, limits.get(name).unwrap().as_u64().unwrap());
        let names = ["noteBytes", "fileBytes", "notesTotalBytes", "filesTotalBytes", "keepDeletedDays"];
        format!("status: api {:?} {:?}", body.get("api").unwrap().as_u64(), names.map(limit))
    }

    /// 本物と同じ手順を通ることを、手元のサーバーで確かめる。
    #[test]
    fn the_fake_server_follows_the_contract() {
        let log = contract(FakeServer::default(), "test");
        assert!(log[1].starts_with("add: Ok(Row { path: \"test/a b#?%'(が.md\", seq: 1,"), "{}", log[1]);
    }

    #[cfg(not(target_os = "android"))]
    fn real_line(url: &str, key: &str) -> impl Transport + use<> {
        Curl::new(url, key)
    }

    #[cfg(target_os = "android")]
    fn real_line(url: &str, key: &str) -> impl Transport + use<> {
        android::tests::start_java();
        phone_line(url, key)
    }

    /// `npx wrangler dev` で動かした Worker に、アプリと同じ通信で本当に送る。
    #[test]
    #[ignore = "MEMORIS_SYNC_URL と MEMORIS_SYNC_KEY が要る"]
    fn speaks_to_a_real_worker() {
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} がない"));
        let (url, key) = (var("MEMORIS_SYNC_URL"), var("MEMORIS_SYNC_KEY"));
        let folder = format!("test-{}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos());
        assert_eq!(Remote::new(real_line(&url, "wrong")).status(), Err(Failure::Unauthorized));
        let real = contract(real_line(&url, &key), &folder);
        let fake = contract(FakeServer::default(), &folder);
        assert_eq!(real, fake);
    }
}
