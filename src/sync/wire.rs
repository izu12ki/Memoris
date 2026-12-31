//! OS の通信の部品で、curl と同じ約束を守って送る。1 件ずつの部品を、並べて動かし、待ちすぎないように見張る。
use super::curl::{Cancel, LIMITS, Limits, MAX_ANSWER, SLOWEST, has_contents, is_local};
use super::{Method, Offline, Request, Response, Transport};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// 同時に送る数。
const AT_ONCE: usize = 6;
/// 一度に読み書きする大きさ。
const PART: usize = 64 * 1024;

/// OS の通信 1 件。どれも待たされる。`None` は失敗。
pub trait Line: Send + Sync + 'static {
    /// 転送先には従わない。`Put` なら、中身の長さも伝える。
    fn open(&self, url: &str, request: &Request, key: &str) -> Option<()>;
    fn write(&self, part: &[u8]) -> Option<()>;
    /// 状態とヘッダー。
    fn answer(&self) -> Option<(u16, Vec<(String, String)>)>;
    /// 読めた長さ。0 なら終わり。
    fn read(&self, part: &mut [u8]) -> Option<usize>;
    /// ほかのスレッドから呼び、待っているものを終わらせる。
    fn cut(&self);
}

type Dial = dyn Fn() -> Option<Arc<dyn Line>> + Send + Sync;

// 鍵を表示してしまわないよう、Debug は付けない。
pub struct Wire {
    url: String,
    key: String,
    limits: Limits,
    cancel: Cancel,
    dial: Box<Dial>,
}

impl Wire {
    pub fn new(
        url: &str,
        key: &str,
        dial: impl Fn() -> Option<Arc<dyn Line>> + Send + Sync + 'static,
    ) -> Wire {
        Wire {
            url: url.trim_end_matches('/').to_owned(),
            key: key.to_owned(),
            limits: LIMITS,
            cancel: Cancel::default(),
            dial: Box::new(dial),
        }
    }

    /// `cancel` でやめられるようにする。
    pub fn with_cancel(self, cancel: Cancel) -> Wire {
        Wire { cancel, ..self }
    }

    /// 中身を運ばない要求を、`seconds` 秒であきらめる。
    #[cfg(target_os = "android")]
    pub fn with_patience(self, seconds: u32) -> Wire {
        Wire { limits: Limits { short: seconds, ..self.limits }, ..self }
    }

    /// 別のスレッドで始める。終わると、`done` に番号と答えを送る。
    fn start(&self, number: usize, request: &Request, done: &mpsc::Sender<News>) -> Option<Running> {
        let line = (self.dial)()?;
        let moved = Arc::new(AtomicU64::new(0));
        let (url, key) = (format!("{}{}", self.url, request.target), self.key.clone());
        let (request, done) = (request.clone(), done.clone());
        let (limit, stall) = match has_contents(&request) {
            true => (self.limits.file, Some(self.limits.stall)),
            false => (self.limits.short, None),
        };
        let now = Instant::now();
        let running = Running {
            number,
            line: line.clone(),
            moved: moved.clone(),
            end: now + Duration::from_secs(limit.into()),
            stall: stall.map(|stall| Stall { seconds: stall, since: now, moved: 0 }),
        };
        let work = move || {
            let answer = exchange(&*line, &url, &request, &key, &moved);
            if answer.is_none() {
                line.cut();
            }
            // 待つのをやめていれば、受け取る相手はいない
            let _ = done.send(Some((number, answer)));
        };
        thread::Builder::new().spawn(work).ok()?;
        Some(running)
    }
}

/// 終わった要求の番号と答え。None は、やめろと言われたとき。
type News = Option<(usize, Option<Response>)>;

struct Running {
    number: usize,
    line: Arc<dyn Line>,
    /// 送り受けしたバイト数。
    moved: Arc<AtomicU64>,
    end: Instant,
    stall: Option<Stall>,
}

/// 遅くても進んでいるかを見る。
struct Stall {
    seconds: u32,
    /// 最後に、進んでいると分かった時刻と、そのときの `moved`。
    since: Instant,
    moved: u64,
}

impl Running {
    /// 次に確かめる時刻。もう待たないなら None。
    fn next_look(&mut self, now: Instant) -> Option<Instant> {
        if now >= self.end {
            return None;
        }
        let Some(stall) = &mut self.stall else { return Some(self.end) };
        let window = Duration::from_secs(stall.seconds.into());
        if now >= stall.since + window {
            let moved = self.moved.load(Ordering::Relaxed);
            if moved - stall.moved < u64::from(SLOWEST) * u64::from(stall.seconds) {
                return None;
            }
            (stall.since, stall.moved) = (now, moved);
        }
        Some(self.end.min(stall.since + window))
    }
}

/// 1 件を、初めから終わりまで行う。
fn exchange(line: &dyn Line, url: &str, request: &Request, key: &str, moved: &AtomicU64) -> Option<Response> {
    line.open(url, request, key)?;
    if request.method == Method::Put {
        for part in request.body.chunks(PART) {
            line.write(part)?;
            moved.fetch_add(part.len() as u64, Ordering::Relaxed);
        }
    }
    let (status, headers) = line.answer()?;
    let (mut body, mut part) = (Vec::new(), vec![0; PART]);
    loop {
        let read = line.read(&mut part)?;
        let read = part.get(..read)?;
        if read.is_empty() {
            return Some(Response { status, headers, body });
        }
        if body.len() + read.len() > MAX_ANSWER as usize {
            return None;
        }
        body.extend_from_slice(read);
        moved.fetch_add(read.len() as u64, Ordering::Relaxed);
    }
}

/// 切ることにも時間がかかるかもしれないので、待たない。
fn cut(lines: Vec<Arc<dyn Line>>) {
    if !lines.is_empty() {
        // 始められなければ、OS が時間切れにするのに任せる
        let _ = thread::Builder::new().spawn(move || lines.iter().for_each(|line| line.cut()));
    }
}

impl Transport for Wire {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        let mut answers: Vec<_> = requests.iter().map(|_| Err(Offline)).collect();
        if !(self.url.starts_with("https://") || is_local(&self.url)) {
            return answers;
        }
        let (done, news) = mpsc::channel::<News>();
        let bell = done.clone();
        self.cancel.on_cancel(Some(Box::new(move || drop(bell.send(None)))));
        let (mut waiting, mut running) = (requests.iter().enumerate(), Vec::<Running>::new());
        while !self.cancel.is_cancelled() {
            let now = Instant::now();
            let (mut next, mut late) = (now + Duration::from_secs(3600), Vec::new());
            running.retain_mut(|one| match one.next_look(now) {
                Some(at) => {
                    next = next.min(at);
                    true
                }
                None => {
                    late.push(one.line.clone());
                    false
                }
            });
            cut(late);
            if running.len() < AT_ONCE
                && let Some((number, request)) = waiting.next()
            {
                running.extend(self.start(number, request, &done));
                continue;
            }
            if running.is_empty() {
                break;
            }
            if let Ok(Some((number, answer))) = news.recv_timeout(next.saturating_duration_since(now))
                && let Some(at) = running.iter().position(|one| one.number == number)
            {
                running.swap_remove(at);
                answers[number] = answer.ok_or(Offline);
            }
        }
        self.cancel.on_cancel(None);
        cut(running.into_iter().map(|one| one.line).collect());
        answers
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_server::{bodies, get, put};
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    const KEY: &str = "test-key-0123456789abcdef0123456789";

    /// 台本どおりに答える通信。`target` は `/v1/files/{読むまでのミリ秒}/{中身}`。
    #[derive(Default)]
    struct Script {
        opened: Mutex<Vec<(String, String)>>,
        written: AtomicUsize,
        now: AtomicUsize,
        most: AtomicUsize,
        cuts: AtomicUsize,
        /// 中身を、この間をあけて 2000 バイトずつ 5 回に分ける。
        pause: Option<Duration>,
        /// 中身の大きさ。
        size: Option<usize>,
        /// 切られても、気づかない。
        is_deaf: bool,
        /// 送るときに、ここで止まる。
        is_stuck: bool,
    }

    struct Fake {
        script: Arc<Script>,
        target: Mutex<String>,
        given: AtomicUsize,
        is_cut: AtomicBool,
    }

    impl Fake {
        fn sleep(&self, time: Duration) -> Option<()> {
            let end = Instant::now() + time;
            while Instant::now() < end {
                if self.is_cut.load(Ordering::Relaxed) && !self.script.is_deaf {
                    return None;
                }
                thread::sleep(Duration::from_millis(1));
            }
            Some(())
        }

        fn answers(&self) -> Option<(u64, String)> {
            let target = self.target.lock().unwrap();
            let (wait, body) = target.strip_prefix("/v1/files/")?.split_once('/')?;
            Some((wait.parse().ok()?, body.to_owned()))
        }
    }

    impl Line for Fake {
        fn open(&self, url: &str, request: &Request, key: &str) -> Option<()> {
            self.script.opened.lock().unwrap().push((url.to_owned(), key.to_owned()));
            *self.target.lock().unwrap() = request.target.clone();
            let now = self.script.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.script.most.fetch_max(now, Ordering::SeqCst);
            Some(())
        }
        fn write(&self, part: &[u8]) -> Option<()> {
            if self.script.is_stuck {
                self.sleep(Duration::from_secs(20))?;
            }
            self.script.written.fetch_add(part.len(), Ordering::SeqCst);
            Some(())
        }
        fn answer(&self) -> Option<(u16, Vec<(String, String)>)> {
            let slept = self.sleep(Duration::from_millis(self.answers().map_or(0, |(wait, _)| wait)));
            self.script.now.fetch_sub(1, Ordering::SeqCst);
            slept?;
            Some((200, vec![("Memoris-Api".into(), "1".into())]))
        }
        fn read(&self, part: &mut [u8]) -> Option<usize> {
            let given = self.given.load(Ordering::Relaxed);
            let body = match (self.script.pause, self.script.size) {
                (Some(pause), _) => {
                    self.sleep(pause)?;
                    vec![b'x'; if given < 10_000 { 2000 } else { 0 }]
                }
                (None, Some(size)) => vec![0; (size - given).min(part.len())],
                (None, None) => self.answers()?.1.into_bytes()[given..].to_vec(),
            };
            part[..body.len()].copy_from_slice(&body);
            self.given.fetch_add(body.len(), Ordering::Relaxed);
            (body != b"fail").then_some(body.len())
        }
        fn cut(&self) {
            self.script.cuts.fetch_add(1, Ordering::SeqCst);
            self.is_cut.store(true, Ordering::Relaxed);
        }
    }

    fn wire(url: &str, script: Script, limits: Limits) -> (Wire, Arc<Script>) {
        let script = Arc::new(script);
        let of_line = script.clone();
        let dial = move || -> Option<Arc<dyn Line>> {
            Some(Arc::new(Fake {
                script: of_line.clone(),
                target: Mutex::default(),
                given: AtomicUsize::default(),
                is_cut: AtomicBool::default(),
            }))
        };
        (Wire { limits, ..Wire::new(url, KEY, dial) }, script)
    }

    const URL: &str = "https://example.com";

    #[test]
    fn answers_come_back_in_order_six_at_a_time() {
        let (wire, script) = wire("https://example.com/", Script::default(), LIMITS);
        // 早い番号ほど遅く答える
        let requests: Vec<_> = (0..20).map(|n| get(&format!("/v1/files/{}/{n}", 40 - n * 2))).collect();
        let want: Vec<_> = (0..20).map(|n| Some(format!("{n}").into_bytes())).collect();
        assert_eq!(bodies(wire.send(&requests)), want);
        assert_eq!(script.most.load(Ordering::SeqCst), 6);
        let opened = script.opened.lock().unwrap();
        assert!(opened.contains(&("https://example.com/v1/files/40/0".into(), KEY.into())), "{opened:?}");
        assert!(wire.send(&[]).is_empty());
    }

    #[test]
    fn one_failure_does_not_move_the_other_answers() {
        let (wire, script) = wire(URL, Script::default(), LIMITS);
        let answers = wire.send(&["a", "fail", "b"].map(|body| get(&format!("/v1/files/0/{body}"))));
        assert_eq!(bodies(answers), [Some(b"a".to_vec()), None, Some(b"b".to_vec())]);
        assert_eq!(script.cuts.load(Ordering::SeqCst), 1, "失敗したものは、つないだままにしない");
    }

    #[test]
    fn sends_the_body_only_when_putting() {
        let (wire, script) = wire(URL, Script::default(), LIMITS);
        let delete = Request { method: Method::Delete, ..put("/v1/files/0/c", b"delete".to_vec()) };
        let answers = wire.send(&[put("/v1/files/0/a", vec![1; PART * 2 + 1]), delete]);
        assert_eq!(bodies(answers), [Some(b"a".to_vec()), Some(b"c".to_vec())]);
        assert_eq!(script.written.load(Ordering::SeqCst), PART * 2 + 1);
    }

    /// 切っても戻らない通信を、待ち続けない。
    #[test]
    fn cancelling_returns_at_once_even_if_the_line_is_deaf() {
        let (wire, script) = wire(URL, Script { is_deaf: true, ..Script::default() }, LIMITS);
        let cancel = Cancel::default();
        let wire = wire.with_cancel(cancel.clone());
        let requests: Vec<_> = (0..10).map(|n| get(&format!("/v1/files/3000/{n}"))).collect();
        let start = Instant::now();
        thread::scope(|scope| {
            let waiting = scope.spawn(|| wire.send(&requests));
            while script.opened.lock().unwrap().len() < 6 {
                assert!(start.elapsed() < Duration::from_secs(2), "始まらない");
                thread::sleep(Duration::from_millis(1));
            }
            cancel.cancel();
            assert!(waiting.join().unwrap().iter().all(Result::is_err));
        });
        assert!(start.elapsed() < Duration::from_millis(2500), "{:?}", start.elapsed());
        assert!(wire.send(&requests).iter().all(Result::is_err));
        assert_eq!(script.opened.lock().unwrap().len(), 6, "やめた後は、始めない");
    }

    #[test]
    fn a_stalled_line_is_cut() {
        let limits = Limits { short: 30, file: 30, stall: 1, ..LIMITS };
        let start = Instant::now();
        let (down, script) = wire(URL, Script::default(), limits);
        assert_eq!(bodies(down.send(&[get("/v1/files/20000/a")])), [None]);
        let (up, _) = wire(URL, Script { is_stuck: true, ..Script::default() }, limits);
        assert_eq!(bodies(up.send(&[put("/v1/files/0/a", vec![0; 10])])), [None]);
        assert!(start.elapsed() < Duration::from_secs(5));
        while script.cuts.load(Ordering::SeqCst) == 0 {
            assert!(start.elapsed() < Duration::from_secs(5), "切らない");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_slow_line_gets_through() {
        let script = Script { pause: Some(Duration::from_millis(400)), ..Script::default() };
        let (wire, _) = wire(URL, script, Limits { short: 1, file: 30, stall: 1, ..LIMITS });
        assert_eq!(bodies(wire.send(&[get("/v1/files/0/a")])), [Some(vec![b'x'; 10_000])]);
    }

    #[test]
    fn every_request_has_a_total_limit() {
        let slow = || Script { pause: Some(Duration::from_millis(400)), ..Script::default() };
        let delete = Request { method: Method::Delete, ..get("/v1/files/0/a") };
        let (short, _) = wire(URL, slow(), Limits { short: 1, file: 30, stall: 30, ..LIMITS });
        assert_eq!(bodies(short.send(&[get("/v1/status"), delete])), [None, None]);
        let (file, _) = wire(URL, slow(), Limits { short: 30, file: 1, stall: 30, ..LIMITS });
        assert_eq!(bodies(file.send(&[get("/v1/files/0/a")])), [None]);
    }

    #[test]
    fn stops_an_answer_larger_than_anything_we_store() {
        for (size, passes) in [(MAX_ANSWER as usize, true), (MAX_ANSWER as usize + 1, false)] {
            let (wire, _) = wire(URL, Script { size: Some(size), ..Script::default() }, LIMITS);
            assert_eq!(wire.send(&[get("/v1/files/0/a")])[0].is_ok(), passes, "{size}");
        }
    }

    #[test]
    fn allows_plain_http_only_on_this_device() {
        for (url, passes) in [
            ("https://example.com", true),
            ("http://127.0.0.1:8787", true),
            ("http://example.com", false),
            ("http://localhost:80@example.com", false),
            ("ftp://example.com", false),
        ] {
            let (wire, script) = wire(url, Script::default(), LIMITS);
            assert_eq!(wire.send(&[get("/v1/files/0/a")])[0].is_ok(), passes, "{url}");
            assert_eq!(script.opened.lock().unwrap().is_empty(), !passes, "鍵を渡さない: {url}");
        }
    }
}
