//! Android に入っている通信。TLS の部品を足さず、`android/src/Http.kt` を通して使う。
use super::curl::{CONNECT, LIMITS};
use super::wire::{Line, Wire};
use super::{Method, Request, Transport as _};
use jni::errors::Result;
use jni::objects::{JByteArray, JClass, JObject, JObjectArray, JString};
use jni::refs::Global;
use jni::{Env, EnvUnowned, JValue, JavaVM, jni_sig, jni_str};
use std::sync::{Arc, OnceLock};

/// 準備ができていなければ、どの要求も `Offline` になる。
static READY: OnceLock<Ready> = OnceLock::new();

struct Ready {
    vm: JavaVM,
    http: Global<JClass<'static>>,
}

/// `Http.prepare()`。アプリが、画面を作る前に呼ぶ。
#[unsafe(no_mangle)]
extern "system" fn Java_io_github_izu12ki_memoris_Http_prepare<'a>(
    mut env: EnvUnowned<'a>,
    class: JClass<'a>,
) {
    let _ = env.with_env(|env| prepare(env, class)).into_outcome();
}

fn prepare(env: &mut Env, class: JClass) -> Result<()> {
    let ready = Ready { vm: env.get_java_vm()?, http: env.new_global_ref(class)? };
    // 画面を作り直すと、もう一度呼ばれる
    let _ = READY.set(ready);
    Ok(())
}

/// サーバーへの通信。
pub fn phone_line(url: &str, key: &str) -> Wire {
    Wire::new(url, key, || Http::new().map(|http| Arc::new(http) as Arc<dyn Line>))
}

/// 転送には従わず、「状態 転送先」の形で返す。同期のサーバーではないので、鍵は送らない。
pub fn phone_redirect(url: &str, target: &str) -> Option<String> {
    let request =
        Request { method: Method::Get, target: target.to_owned(), headers: Vec::new(), body: Vec::new() };
    let answer = phone_line(url, "").with_patience(15).send(&[request]).pop()?.ok()?;
    let to = answer.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("location"));
    Some(format!("{} {}", answer.status, to.map_or("", |(_, to)| to)))
}

struct Http {
    ready: &'static Ready,
    /// `open` で作る、Kotlin の `Http`。
    object: OnceLock<Global<JObject<'static>>>,
}

impl Http {
    fn new() -> Option<Http> {
        READY.get().map(|ready| Http { ready, object: OnceLock::new() })
    }

    /// Java の例外は、文を見ずに消して None にする。
    fn with<T>(&self, act: impl FnOnce(&mut Env) -> Result<T>) -> Option<T> {
        self.ready.vm.attach_current_thread(act).ok()
    }

    fn make(
        &self,
        env: &mut Env,
        url: &str,
        request: &Request,
        key: &str,
    ) -> Result<Global<JObject<'static>>> {
        let method = match request.method {
            Method::Get => "GET",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
        };
        let (url, method) = (env.new_string(url)?, env.new_string(method)?);
        let signature = jni_sig!("(Ljava/lang/String;Ljava/lang/String;)V");
        let http =
            env.new_object(&self.ready.http, &signature, &[JValue::from(&url), JValue::from(&method)])?;
        let authorization = (!key.is_empty()).then(|| ("Authorization", format!("Bearer {key}")));
        for (name, value) in authorization.iter().chain(&request.headers) {
            // 改行などは HTTP のヘッダーに入れられない
            let (name, value) =
                (env.new_string(name)?, env.new_string(value.replace(char::is_control, " "))?);
            let pair = [JValue::from(&name), JValue::from(&value)];
            env.call_method(&http, jni_str!("header"), &signature, &pair)?;
        }
        env.new_global_ref(http)
    }
}

impl Line for Http {
    fn open(&self, url: &str, request: &Request, key: &str) -> Option<()> {
        let http = self.with(|env| self.make(env, url, request, key))?;
        let http = self.object.get_or_init(|| http);
        let length = match request.method {
            Method::Put => i32::try_from(request.body.len()).ok()?,
            _ => -1,
        };
        // 読むのを待つ長さは、いちばん長く黙ってよい時間。全体の時間は `Wire` が見る
        let millis = |seconds: u32| JValue::Int((seconds * 1000) as i32);
        let times = [JValue::Int(length), millis(CONNECT), millis(LIMITS.short)];
        self.with(|env| env.call_method(http, jni_str!("open"), jni_sig!("(III)V"), &times)?.v())
    }

    fn write(&self, part: &[u8]) -> Option<()> {
        let http = self.object.get()?;
        self.with(|env| {
            let part = env.byte_array_from_slice(part)?;
            env.call_method(http, jni_str!("write"), jni_sig!("([B)V"), &[JValue::from(&part)])?.v()
        })
    }

    fn answer(&self) -> Option<(u16, Vec<(String, String)>)> {
        let http = self.object.get()?;
        let (status, all) = self.with(|env| {
            let status = env.call_method(http, jni_str!("answer"), jni_sig!("()I"), &[])?.i()?;
            let all =
                env.call_method(http, jni_str!("headers"), jni_sig!("()[Ljava/lang/String;"), &[])?.l()?;
            let all = env.cast_local::<JObjectArray<JString>>(all)?;
            let texts = (0..all.len(env)?).map(|i| all.get_element(env, i)?.try_to_string(env));
            Ok((status, texts.collect::<Result<Vec<_>>>()?))
        })?;
        let headers =
            all.as_chunks().0.iter().map(|[name, value]| (name.clone(), value.trim().to_owned())).collect();
        Some((status.try_into().ok()?, headers))
    }

    fn read(&self, part: &mut [u8]) -> Option<usize> {
        let http = self.object.get()?;
        self.with(|env| {
            let bytes = JByteArray::new(env, part.len())?;
            let size =
                env.call_method(http, jni_str!("read"), jni_sig!("([B)I"), &[JValue::from(&bytes)])?.i()?;
            let size = usize::try_from(size).unwrap_or_default().min(part.len());
            // SAFETY: u8 と i8 は同じ大きさと並びで、`size` は `part` の長さを超えない
            let read = unsafe { std::slice::from_raw_parts_mut(part.as_mut_ptr().cast::<i8>(), size) };
            bytes.get_region(env, 0, read)?;
            Ok(size)
        })
    }

    fn cut(&self) {
        if let Some(http) = self.object.get() {
            // もう終わっていれば、することはない
            let _ = self.with(|env| env.call_method(http, jni_str!("cut"), jni_sig!("()V"), &[])?.v());
        }
    }
}

/// 通信のテスト。`scripts/test-android.sh` が、Java を使えるようにして、端末の中で動かす。
#[cfg(test)]
pub(super) mod tests {
    use super::super::Response;
    use super::super::curl::Cancel;
    use super::super::test_server::{bodies, get, put, raw, reply, serve};
    use super::*;
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::net::TcpListener;
    use std::sync::Once;
    use std::thread;
    use std::time::{Duration, Instant};

    const KEY: &str = "test-key-0123456789abcdef0123456789";

    #[link(name = "nativehelper")]
    unsafe extern "C" {
        fn JNI_CreateJavaVM(
            vm: *mut *mut jni::sys::JavaVM,
            env: *mut *mut jni::sys::JNIEnv,
            args: *mut c_void,
        ) -> i32;
    }

    unsafe extern "C" {
        fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    /// Java の本体を読み込む。NDK には名前が出ていないので、探して呼ぶ。
    fn load_java() {
        type Create = unsafe extern "C" fn() -> *mut c_void;
        type Init = unsafe extern "C" fn(*mut c_void, *const c_char) -> bool;
        // SAFETY: どちらも libnativehelper にある、この形の関数。読み込んだものは、最後まで残す
        unsafe {
            let find = |name: &CStr| {
                let found = dlsym(std::ptr::null_mut(), name.as_ptr());
                assert!(!found.is_null(), "{name:?} がない");
                found
            };
            let create = std::mem::transmute::<*mut c_void, Create>(find(c"JniInvocationCreate"));
            let init = std::mem::transmute::<*mut c_void, Init>(find(c"JniInvocationInit"));
            assert!(init(create(), std::ptr::null()), "Java を読み込めない");
        }
    }

    /// アプリの外なので、Java を自分で始める。クラスは `CLASSPATH` のファイルにある。
    pub fn start_java() {
        static START: Once = Once::new();
        START.call_once(|| {
            load_java();
            let path = std::env::var("CLASSPATH").expect("scripts/test-android.sh で動かす");
            let path = CString::new(format!("-Djava.class.path={path}")).unwrap();
            let mut option = jni::sys::JavaVMOption {
                optionString: path.as_ptr().cast_mut(),
                extraInfo: std::ptr::null_mut(),
            };
            let mut args = jni::sys::JavaVMInitArgs {
                version: jni::sys::JNI_VERSION_1_6,
                nOptions: 1,
                options: &mut option,
                ignoreUnrecognized: false,
            };
            let (mut vm, mut env) = (std::ptr::null_mut(), std::ptr::null_mut());
            // SAFETY: 引数はどれも、呼んでいる間は生きている。1 つのプロセスで 1 度だけ呼ぶ
            let result = unsafe { JNI_CreateJavaVM(&mut vm, &mut env, (&raw mut args).cast()) };
            assert_eq!(result, 0, "Java を始められない");
            // SAFETY: 始めたばかりで、プロセスが終わるまで残る
            let vm = unsafe { JavaVM::from_raw(vm) };
            vm.attach_current_thread(|env| {
                let class = env.find_class(jni_str!("io/github/izu12ki/memoris/Http"))?;
                prepare(env, class)
            })
            .unwrap();
        });
    }

    fn line(url: &str, key: &str) -> Wire {
        start_java();
        phone_line(url, key)
    }

    #[test]
    fn sends_and_receives_bytes_as_they_are() {
        let (url, seen) = serve(|seen| reply("200 OK", &seen.body));
        let binary: Vec<u8> = (0..=255).cycle().take(2_500_000).collect();
        let delete = Request { method: Method::Delete, ..put("/d", Vec::new()) };
        let answers =
            line(&url, KEY).send(&[put("/a", binary.clone()), put("/b", Vec::new()), delete, get("/e")]);
        assert!(bodies(answers) == [Some(binary), Some(Vec::new()), Some(Vec::new()), Some(Vec::new())]);

        let mut seen = seen.lock().unwrap().clone();
        seen.sort_by(|a, b| a.line.cmp(&b.line));
        let lines: Vec<_> = seen.iter().map(|s| s.line.as_str()).collect();
        assert_eq!(lines, ["DELETE /d HTTP/1.1", "GET /e HTTP/1.1", "PUT /a HTTP/1.1", "PUT /b HTTP/1.1"]);
        assert_eq!(seen[2].header("Content-Length"), Some("2500000"));
        assert_eq!(seen[3].header("Content-Length"), Some("0"));
        for s in &seen {
            assert_eq!(s.header("Authorization"), Some(&*format!("Bearer {KEY}")));
            assert_eq!(s.header("Memoris-Base"), (!s.line.starts_with("GET")).then_some("7"));
            assert_eq!(s.header("User-Agent"), Some("Memoris"), "機種の名前を送らない");
            assert_eq!(s.header("Accept-Encoding"), Some("identity"));
            assert_eq!((s.header("Expect"), s.header("Transfer-Encoding")), (None, None));
        }
    }

    #[test]
    fn many_answers_come_back_in_order() {
        let (url, _) = serve(|seen| {
            let n: u64 = seen.line.split(['/', ' ']).nth(2).unwrap().parse().unwrap();
            thread::sleep(Duration::from_millis(40 - n % 40));
            reply("200 OK", format!("answer {n}").as_bytes())
        });
        let requests: Vec<_> = (0..150).map(|n| get(&format!("/{n}"))).collect();
        let want: Vec<_> = (0..150).map(|n| Some(format!("answer {n}").into_bytes())).collect();
        assert_eq!(bodies(line(&url, KEY).send(&requests)), want);
    }

    #[test]
    fn a_hostile_key_arrives_as_one_header() {
        let (url, seen) = serve(|_| reply("200 OK", b""));
        assert!(line(&url, "k\"\\e\r\ny: 1\r\n\r\nGET /evil HTTP/1.1").send(&[get("/v1/status")])[0].is_ok());
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].header("Authorization"), Some("Bearer k\"\\e  y: 1    GET /evil HTTP/1.1"));
        assert_eq!(seen[0].header("y"), None);
    }

    #[test]
    fn failures_keep_their_status_and_body() {
        let (other, reached) = serve(|_| reply("200 OK", b"other"));
        let (url, _) = serve(move |seen| match seen.line.split(' ').nth(1).unwrap() {
            "/cut" => b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 100\r\n\r\nshort".to_vec(),
            "/closed" => Vec::new(),
            "/moved" => {
                format!("HTTP/1.1 302 Found\r\nLocation: {other}/\r\nContent-Length: 0\r\n\r\n").into_bytes()
            }
            target => reply(&format!("{} Any", &target[1..]), b"why"),
        });
        let targets =
            ["/200", "/cut", "/401", "/404", "/closed", "/409", "/413", "/429", "/500", "/507", "/moved"];
        let mut requests: Vec<_> = targets.map(get).into();
        requests.extend(["/401", "/409", "/413"].map(|target| put(target, vec![1; 100_000])));
        let answers = line(&url, KEY).send(&requests);
        let shown = |answer: &std::result::Result<Response, _>| {
            answer.as_ref().ok().map_or(0, |answer| answer.status)
        };
        let statuses: Vec<_> = answers.iter().map(shown).collect();
        assert_eq!(statuses, [200, 0, 401, 404, 0, 409, 413, 429, 500, 507, 302, 401, 409, 413]);
        for answer in answers.iter().flatten().filter(|answer| answer.status != 302) {
            assert_eq!(answer.body, b"why", "{}", answer.status);
        }
        assert!(reached.lock().unwrap().is_empty(), "転送先に、鍵を渡さない");
    }

    #[test]
    fn reads_headers_in_any_case() {
        let (url, _) = serve(|_| {
            b"HTTP/1.1 200 OK\r\nmemoris-usage:  1 2 \r\nTransfer-Encoding: chunked\r\n\r\n2\r\nok\r\n0\r\n\r\n".to_vec()
        });
        let answer = line(&url, KEY).send(&[get("/")]).remove(0).ok().unwrap();
        assert_eq!(answer.body, b"ok");
        assert!(answer.headers.contains(&("memoris-usage".into(), "1 2".into())), "{:?}", answer.headers);
    }

    /// 更新の確認。転送先を読むだけで、鍵も送らない。
    #[test]
    fn a_redirect_is_read_without_a_key() {
        start_java();
        let (url, seen) = serve(|_| {
            b"HTTP/1.1 302 Found\r\nlocation: https://example.com/releases/tag/v9.0.0\r\nContent-Length: 0\r\n\r\n".to_vec()
        });
        let answer = phone_redirect(&url, "/releases/latest");
        assert_eq!(answer.as_deref(), Some("302 https://example.com/releases/tag/v9.0.0"));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].line, "GET /releases/latest HTTP/1.1");
        assert_eq!(seen[0].header("Authorization"), None);
    }

    #[test]
    fn is_offline_without_a_server() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let line = line(&format!("http://127.0.0.1:{port}"), KEY);
        assert_eq!(bodies(line.send(&[get("/1"), put("/2", b"x".to_vec())])), [None, None]);
    }

    /// 黙ったサーバーを待っていても、送っている途中でも、すぐに終わる。
    #[test]
    fn a_cancelled_request_ends_at_once() {
        let (url, cancel) = (raw(|_| thread::sleep(Duration::from_secs(30))), Cancel::default());
        let line = line(&url, KEY).with_cancel(cancel.clone());
        let start = Instant::now();
        thread::scope(|scope| {
            let all = [get("/v1/status"), put("/v1/files/a.png", vec![0; 20_000_000])];
            let waiting = scope.spawn(move || bodies(line.send(&all)));
            thread::sleep(Duration::from_millis(1000));
            cancel.cancel();
            assert_eq!(waiting.join().unwrap(), [None, None]);
        });
        assert!(start.elapsed() < Duration::from_millis(1500), "{:?}", start.elapsed());
    }
}
