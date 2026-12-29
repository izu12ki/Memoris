//! 接続先と鍵。住所の整え方、ほかの端末に渡す接続コード、鍵の保管。
//! 鍵は OS の保管場所に置き、使えないときだけ設定のフォルダの `sync-key` に置く。
//! 消した鍵は、`sync-key` に書いた印で使わなくする。どの場合も、エラーの文に鍵を入れない。
use super::curl::is_local;
use crate::store::wait_for_disk;
use rune::credentials::{Credential, CredentialError, Credentials};
use rune_sha::{hex_lower, sha256};
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{self, Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

const SERVICE: &str = "io.github.izu12ki.memoris.sync";
const FILE: &str = "sync-key";
/// 書き終えるまでの名前。途中で止まって残っても分かるよう、いつも同じにする。
const TEMPORARY: &str = ".sync-key.tmp";
/// 保管場所に鍵があるかもしれないことを覚える、空のファイル。
const IN_STORE: &str = "sync-key-in-store";
/// `sync-key` に鍵の代わりに書く、消した印。
const FORGOTTEN: &str = "forgotten";
const CODE: &str = "memoris-sync:";
/// 保管場所の項目の名前の上限。Windows は、終わりの 0 を含めて 513 文字（UTF-16）まで。
const MAX_ACCOUNT: usize = 512;

/// 接続先。鍵を表示してしまわないよう、Debug は付けない。
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    /// `clean_url` が返す形。
    pub url: String,
    pub key: String,
}

impl Account {
    /// ほかの端末に渡す 1 行。途中で切れると鍵が足りなくなるよう、鍵を最後に置く。
    pub fn code(&self) -> String {
        format!("{CODE}{}#{}", self.url, self.key)
    }

    /// `code` が作るものだけを受け付ける。写したときに入る空白と改行は無視する。
    pub fn from_code(code: &str) -> Option<Account> {
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        let (url, key) = code.strip_prefix(CODE)?.rsplit_once('#')?;
        let usable = is_key(key) && clean_url(url).is_ok_and(|clean| clean == url);
        usable.then(|| Account { url: url.to_owned(), key: key.to_owned() })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadUrl {
    /// `http` は、このパソコンの中だけ。
    NotHttps,
    /// Cloudflare の管理画面の住所。要るのは Worker の住所。
    Dashboard,
    NotAUrl,
}

/// 入力された住所を、`https://ホスト名` にそろえる。パスは捨てる。
pub fn clean_url(typed: &str) -> Result<String, BadUrl> {
    let typed = typed.trim();
    if typed.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(BadUrl::NotAUrl);
    }
    let (scheme, rest) = typed.split_once("://").unwrap_or(("https", typed));
    let scheme = scheme.to_ascii_lowercase();
    let (authority, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let authority = authority.to_ascii_lowercase();
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority.as_str(), None),
    };
    let label = |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    // 点のない名前は、打ち間違いか、貼り付けた鍵
    let named = (host.contains('.') || host == "localhost") && host.split('.').all(label);
    let number = |p: &str| {
        p.bytes().all(|b| b.is_ascii_digit()).then(|| p.parse::<u16>().ok()).flatten().filter(|&n| n > 0)
    };
    let port = match port.map(number) {
        Some(None) => return Err(BadUrl::NotAUrl),
        port => port.flatten(),
    };
    if !matches!(scheme.as_str(), "http" | "https") || !named {
        return Err(BadUrl::NotAUrl);
    }
    // 管理画面の住所には ? が付くことが多いので、先に調べる
    if host == "dash.cloudflare.com" || host.ends_with(".dash.cloudflare.com") {
        return Err(BadUrl::Dashboard);
    }
    if path.contains(['?', '#']) {
        return Err(BadUrl::NotAUrl);
    }
    let port = port.map(|n| format!(":{n}")).unwrap_or_default();
    let url = format!("{scheme}://{host}{port}");
    if scheme == "http" && !is_local(&url) {
        return Err(BadUrl::NotHttps);
    }
    Ok(url)
}

/// 新しい鍵。256 ビットの乱数を、64 文字の 16 進で表す。
pub fn new_key() -> String {
    let mut bytes = [0; 32];
    // OS の乱数が使えないと、安全な鍵は作れない。弱い鍵でメモを公開しないよう、ここで止める
    getrandom::fill(&mut bytes).expect("the system's random source failed");
    hex_lower(&bytes)
}

fn is_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 鍵の保管場所。テストでは、失敗するものに差し替える。
trait Store {
    fn write(&self, account: &str, key: &[u8]) -> Result<(), CredentialError>;
    fn read(&self, account: &str) -> Result<Option<Credential>, CredentialError>;
    fn delete(&self, account: &str) -> Result<bool, CredentialError>;
}

impl Store for Credentials {
    fn write(&self, account: &str, key: &[u8]) -> Result<(), CredentialError> {
        self.write_account(SERVICE, account, key)
    }

    fn read(&self, account: &str) -> Result<Option<Credential>, CredentialError> {
        self.read_account(SERVICE, account)
    }

    fn delete(&self, account: &str) -> Result<bool, CredentialError> {
        self.delete_account(SERVICE, account)
    }
}

static USE_SYSTEM: AtomicBool = AtomicBool::new(false);

/// これより後は、OS の保管場所を使う。呼ぶのはアプリの起動だけで、テストは呼ばない。
/// `RUNE_CREDENTIALS=memory` と画面のない実行では、`rune` がメモリの中のものに替える。
pub fn use_system_store() {
    USE_SYSTEM.store(true, Ordering::Relaxed);
}

/// 呼ばれていなければ、プロセスで 1 つの、メモリの中の保管場所。
fn system() -> Credentials {
    static MEMORY: LazyLock<Credentials> = LazyLock::new(Credentials::memory);
    if USE_SYSTEM.load(Ordering::Relaxed) { Credentials::system() } else { MEMORY.clone() }
}

/// 設定のフォルダごとに分ける。長すぎるパスと、文字にできないパスは、ハッシュにする。
fn account_name(config_dir: &Path) -> String {
    let full = path::absolute(config_dir).unwrap_or_else(|_| config_dir.into());
    // 終わりの / があってもなくても、同じ名前にする
    let full: PathBuf = full.components().collect();
    match full.to_str() {
        Some(name) if name.len() <= MAX_ACCOUNT => name.to_owned(),
        _ => format!("sha256:{}", hex_lower(&sha256(full.as_os_str().as_encoded_bytes()))),
    }
}

/// 鍵を保管する。待たされることがあるので、画面とは別のスレッドで呼ぶ。
pub fn save_key(config_dir: &Path, key: &str) -> io::Result<()> {
    save_in(&system(), config_dir, key)
}

/// 保管した鍵。待たされることがあるので、画面とは別のスレッドで呼ぶ。
pub fn load_key(config_dir: &Path) -> io::Result<Option<String>> {
    load_in(&system(), config_dir)
}

/// 保管した鍵。なければ、作って保管する。待たされることがあるので、画面とは別のスレッドで呼ぶ。
pub fn load_or_make_key(config_dir: &Path) -> io::Result<String> {
    load_or_make_in(&system(), config_dir)
}

/// 保管した鍵を消す。待たされることがあるので、画面とは別のスレッドで呼ぶ。
pub fn forget_key(config_dir: &Path) -> io::Result<()> {
    forget_in(&system(), config_dir)
}

// `sync-key` があれば、保管場所より新しい。保管場所に書けたら消す。

fn save_in(store: &impl Store, config_dir: &Path, key: &str) -> io::Result<()> {
    let recorded = config_dir.join(IN_STORE).exists();
    // 書いた直後に止まっても忘れないよう、先に覚える
    fs::create_dir_all(config_dir)?;
    fs::OpenOptions::new().create(true).append(true).open(config_dir.join(IN_STORE))?;
    match store.write(&account_name(config_dir), key.as_bytes()) {
        Ok(()) => remove_key_files(config_dir),
        Err(e) => {
            // 保管場所がないので、何も書かれていない
            if e == CredentialError::Unsupported && !recorded {
                remove(config_dir, IN_STORE)?;
            }
            match e {
                CredentialError::Unsupported | CredentialError::Failed(_) => write_file(config_dir, key),
                // 断られたときは、黙って平文で残さない
                e => Err(error(e)),
            }
        }
    }
}

fn load_in(store: &impl Store, config_dir: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(config_dir.join(FILE)) {
        Ok(text) => {
            return match text.trim() {
                FORGOTTEN => Ok(None),
                key if is_key(key) => Ok(Some(key.to_owned())),
                _ => Err(io::Error::new(ErrorKind::InvalidData, "the sync-key file is damaged")),
            };
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    match store.read(&account_name(config_dir)) {
        Ok(None) => Ok(None),
        Ok(Some(found)) => match std::str::from_utf8(found.secret()) {
            Ok(key) => Ok(Some(key.to_owned())),
            Err(_) => Err(ErrorKind::InvalidData.into()),
        },
        // 今は使えないだけで、鍵は入っているかもしれない
        Err(e) => Err(error(e)),
    }
}

fn load_or_make_in(store: &impl Store, config_dir: &Path) -> io::Result<String> {
    let is_kept = || [FILE, IN_STORE].iter().any(|name| config_dir.join(name).exists());
    match load_in(store, config_dir) {
        Ok(Some(key)) => return Ok(key),
        Ok(None) => {}
        // 壊れた鍵は、もう使えない
        Err(e) if e.kind() == ErrorKind::InvalidData => {}
        // 保管場所を使えなくても、一度も保管していなければ、失う鍵はない
        Err(e) if e.kind() != ErrorKind::PermissionDenied && !is_kept() => {}
        Err(e) => return Err(e),
    }
    let key = new_key();
    save_in(store, config_dir, &key)?;
    Ok(key)
}

fn forget_in(store: &impl Store, config_dir: &Path) -> io::Result<()> {
    // 先に印を書く。平文の鍵はなくなり、この後どこで失敗しても鍵は使われない
    let marked = mark_forgotten(config_dir);
    match store.delete(&account_name(config_dir)) {
        // 保管場所から消せたので、印が書けなかったとしても、残るものはない
        Ok(_) => {
            remove(config_dir, IN_STORE)?;
            remove_key_files(config_dir)
        }
        // 保管場所を一度も使っていないので、残るのはファイルだけ
        Err(CredentialError::Unsupported) if !config_dir.join(IN_STORE).exists() => marked,
        Err(e) => Err(error(e)),
    }
}

/// 消した印を書く。書けなければ、`sync-key` を空にする。`load_key` は空のファイルをエラーにする。
fn mark_forgotten(config_dir: &Path) -> io::Result<()> {
    // 前の印は、書き直さない。書き直しに失敗して、なくさないため
    if fs::read_to_string(config_dir.join(FILE)).is_ok_and(|text| text.trim() == FORGOTTEN) {
        return remove(config_dir, TEMPORARY);
    }
    write_file(config_dir, FORGOTTEN).inspect_err(|_| {
        // 空にもできなければ、これ以上できることはない
        let _ = empty_file(config_dir);
    })
}

/// 中身を書かないので、空き容量がなくてもできる。
fn empty_file(config_dir: &Path) -> io::Result<()> {
    let file = config_dir.join(FILE);
    // リンクは、先を空にせず、置き換える
    if fs::symlink_metadata(&file).is_ok_and(|found| found.is_symlink()) {
        fs::remove_file(&file)?;
    }
    private_options().create(true).truncate(true).open(file).map(drop)
}

fn error(e: CredentialError) -> io::Error {
    let kind = match e {
        CredentialError::Denied => ErrorKind::PermissionDenied,
        // 保管場所がないか、今は動いていない
        CredentialError::Unsupported => ErrorKind::Unsupported,
        _ => ErrorKind::Other,
    };
    io::Error::new(kind, e)
}

fn remove(config_dir: &Path, name: &str) -> io::Result<()> {
    match fs::remove_file(config_dir.join(name)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// 鍵の入るファイルを消す。
fn remove_key_files(config_dir: &Path) -> io::Result<()> {
    remove(config_dir, TEMPORARY)?;
    remove(config_dir, FILE)
}

/// 書くためのファイルの開き方。新しく作るときは、本人だけが読めるようにする。
fn private_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// 本人だけが読めるファイルを新しく作ってから、名前を変える。前のファイルの権限は引き継がない。
/// Windows では権限を指定せず、設定のフォルダ（利用者ごとの場所）の権限に任せる。
fn write_file(config_dir: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(config_dir)?;
    // 残っていたものは消して、作り直す。`create_new` は、同じ名前のリンクをたどらない
    remove(config_dir, TEMPORARY)?;
    let tmp = config_dir.join(TEMPORARY);
    let mut file = private_options().create_new(true).open(&tmp)?;
    let written = put(&mut file, text.as_bytes()).and_then(|()| wait_for_disk(&file));
    drop(file);
    let written = written.and_then(|()| fs::rename(&tmp, config_dir.join(FILE)));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// テストでは、空き容量がないときのように失敗させられる。
fn put(file: &mut fs::File, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    if tests::DISK_FULL.get() {
        return Err(ErrorKind::StorageFull.into());
    }
    file.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::collections::HashSet;
    use std::fs;

    thread_local! {
        /// このテストのスレッドでは、ファイルに中身を書けない。作ること、空にすること、消すことはできる。
        pub(super) static DISK_FULL: Cell<bool> = const { Cell::new(false) };
    }

    fn on_a_full_disk<T>(full: bool, call: impl FnOnce() -> T) -> T {
        DISK_FULL.set(full);
        let result = call();
        DISK_FULL.set(false);
        result
    }

    const OLD: &str = "0000000000000000000000000000000000000000000000000000000000000000";
    const NEW: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// OS の保管場所の代わり。`fails` があれば、どの操作もそれで失敗する。
    #[derive(Clone)]
    struct Stand {
        kept: Credentials,
        fails: Option<CredentialError>,
    }

    impl Stand {
        fn new() -> Stand {
            Stand { kept: Credentials::memory(), fails: None }
        }

        /// 同じ中身のまま、失敗するようになったもの。
        fn failing(&self, error: CredentialError) -> Stand {
            Stand { fails: Some(error), ..self.clone() }
        }

        fn check(&self) -> Result<&Credentials, CredentialError> {
            self.fails.clone().map_or(Ok(&self.kept), Err)
        }
    }

    impl Store for Stand {
        fn write(&self, account: &str, key: &[u8]) -> Result<(), CredentialError> {
            Store::write(self.check()?, account, key)
        }

        fn read(&self, account: &str) -> Result<Option<Credential>, CredentialError> {
            Store::read(self.check()?, account)
        }

        fn delete(&self, account: &str) -> Result<bool, CredentialError> {
            Store::delete(self.check()?, account)
        }
    }

    /// 使えないときの 2 通り。
    fn unusable() -> [CredentialError; 2] {
        [CredentialError::Unsupported, CredentialError::Failed("no service".into())]
    }

    fn loaded(store: &impl Store, dir: &Path) -> Option<String> {
        load_in(store, dir).unwrap()
    }

    #[test]
    fn typed_addresses_are_cleaned() {
        for (typed, url) in [
            (" https://memo.me.workers.dev/ ", "https://memo.me.workers.dev"),
            ("memo.me.workers.dev", "https://memo.me.workers.dev"),
            ("https://memo.me.workers.dev/v1/status", "https://memo.me.workers.dev"),
            ("HTTPS://Memo.Me.Workers.DEV/A@b", "https://memo.me.workers.dev"),
            ("memo.example.com:8443/", "https://memo.example.com:8443"),
            ("memo.example.com:00080", "https://memo.example.com:80"),
            ("http://localhost:08791", "http://localhost:8791"),
            ("http://localhost:8791", "http://localhost:8791"),
            ("http://127.0.0.1:8791/v1", "http://127.0.0.1:8791"),
        ] {
            assert_eq!(clean_url(typed), Ok(url.to_owned()), "{typed}");
        }
    }

    #[test]
    fn other_addresses_are_refused() {
        use BadUrl::{Dashboard, NotAUrl, NotHttps};
        let code = Account { url: "https://memo.me.workers.dev".into(), key: NEW.into() }.code();
        for (typed, why) in [
            ("http://memo.me.workers.dev", NotHttps),
            ("http://localhost", NotHttps),
            ("http://localhost.example.com:80", NotHttps),
            ("https://dash.cloudflare.com/x", Dashboard),
            ("dash.cloudflare.com/abc/workers?to=x#y", Dashboard),
            ("https://one.dash.cloudflare.com", Dashboard),
            ("https://a.B.Dash.Cloudflare.com/x", Dashboard),
            ("https://memo.dev:0", NotAUrl),
            ("http://localhost:00", NotAUrl),
            ("https://memo.dev:+80", NotAUrl),
            ("", NotAUrl),
            ("   ", NotAUrl),
            ("メモ", NotAUrl),
            ("memo", NotAUrl),
            (NEW, NotAUrl),
            (code.as_str(), NotAUrl),
            ("https://", NotAUrl),
            ("https:///v1", NotAUrl),
            ("https://a@b.example.com", NotAUrl),
            ("http://localhost:80@example.com", NotAUrl),
            ("https://memo.me.workers.dev?x=1", NotAUrl),
            ("https://memo.me.workers.dev/#x", NotAUrl),
            ("https://memo.me.workers.dev/a b", NotAUrl),
            ("https://memo. me.workers.dev", NotAUrl),
            ("https://memo.me.workers.dev\u{0}", NotAUrl),
            ("https://memo.me\n.workers.dev", NotAUrl),
            ("https://memo..dev", NotAUrl),
            ("https://.dev", NotAUrl),
            ("https://memo.dev:", NotAUrl),
            ("https://memo.dev:x", NotAUrl),
            ("https://memo.dev:70000", NotAUrl),
            ("https://memo.dev\\x", NotAUrl),
            ("ftp://memo.dev", NotAUrl),
        ] {
            assert_eq!(clean_url(typed), Err(why), "{typed:?}");
        }
    }

    #[test]
    fn a_connection_code_carries_the_address_and_the_key() {
        for url in ["https://memo.me.workers.dev", "http://localhost:8791"] {
            let account = Account { url: url.into(), key: NEW.into() };
            let code = account.code();
            assert!(code.starts_with("memoris-sync:"), "{url}");
            assert!(Account::from_code(&code) == Some(account), "{url}");
        }
    }

    /// メールやチャットから写すと、途中に改行や空白が入ることがある。
    #[test]
    fn spaces_in_a_connection_code_are_ignored() {
        let account = Account { url: "https://memo.me.workers.dev".into(), key: NEW.into() };
        let code = account.code();
        let (head, tail) = code.split_at(30);
        let (middle, end) = tail.split_at(40);
        let broken = format!("  \n{head}\r\n {middle}\u{3000}\t{end}\n");
        assert!(Account::from_code(&broken) == Some(account));
    }

    #[test]
    fn a_damaged_connection_code_is_refused() {
        let url = "https://memo.me.workers.dev";
        let code = Account { url: url.into(), key: NEW.into() }.code();
        for end in 0..code.len() {
            assert!(Account::from_code(&code[..end]).is_none(), "途中で切れた: {end} 文字");
        }
        let with = |url: &str, key: &str| Account { url: url.into(), key: key.into() }.code();
        for bad in [
            format!("{code}0"),
            with(url, &NEW.to_uppercase()),
            with(url, &"g".repeat(64)),
            with("http://memo.me.workers.dev", NEW),
            with("https://memo.me.workers.dev/", NEW),
            with("memo.me.workers.dev", NEW),
            code.replace("memoris-sync:", "other:"),
        ] {
            assert!(Account::from_code(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_new_key_is_256_random_bits() {
        let (a, b) = (new_key(), new_key());
        assert!(is_key(&a) && is_key(&b));
        assert_ne!(a, b);
    }

    #[test]
    fn the_key_is_kept_in_the_store_for_each_settings_folder() {
        let (store, one, two) = (Stand::new(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert_eq!(loaded(&store, one.path()), None);
        save_in(&store, one.path(), OLD).unwrap();
        save_in(&store, two.path(), NEW).unwrap();
        assert_eq!(loaded(&store, one.path()).as_deref(), Some(OLD));
        // 書き方が違っても、同じフォルダ
        assert_eq!(loaded(&store, &two.path().join("")).as_deref(), Some(NEW));
        assert!(!one.path().join("sync-key").exists(), "保管できたら、ファイルは作らない");
        forget_in(&store, one.path()).unwrap();
        assert_eq!(loaded(&store, one.path()), None);
        assert_eq!(loaded(&store, two.path()).as_deref(), Some(NEW));
        forget_in(&store, one.path()).unwrap();
    }

    /// パスが長すぎるときは、短い決まった形を使う。
    #[test]
    fn a_long_folder_path_is_shortened() {
        let long = Path::new("/").join("長".repeat(400));
        let name = account_name(&long);
        assert!(name.len() <= MAX_ACCOUNT, "{name}");
        assert_eq!(name, account_name(&long));
        assert_ne!(name, account_name(&long.join("x")));
        let store = Stand::new();
        store.write(&name, NEW.as_bytes()).unwrap();
        assert_eq!(store.read(&account_name(&long)).unwrap().unwrap().secret(), NEW.as_bytes());
    }

    #[cfg(unix)]
    fn mode(file: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        fs::metadata(file).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn without_a_store_the_key_goes_to_a_private_file() {
        for error in unusable() {
            let (store, temp) = (Stand::new().failing(error), tempfile::tempdir().unwrap());
            // 設定のフォルダが、まだないこともある
            let dir = temp.path().join("memoris");
            save_in(&store, &dir, OLD).unwrap();
            save_in(&store, &dir, NEW).unwrap();
            let file = dir.join("sync-key");
            assert_eq!(fs::read_to_string(&file).unwrap(), NEW);
            #[cfg(unix)]
            assert_eq!(mode(&file), 0o600);
            assert!(!dir.join(".sync-key.tmp").exists(), "途中のファイルを残さない");
            assert_eq!(loaded(&store, &dir).as_deref(), Some(NEW));
            let _ = forget_in(&store, &dir);
            assert_eq!(loaded(&Stand::new(), &dir), None);
        }
    }

    /// 前からあるファイルが、ほかの人に読める権限でも、新しい鍵は本人だけが読める。
    #[cfg(unix)]
    #[test]
    fn a_wide_open_old_file_is_not_reused() {
        use std::io::Read as _;
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync-key");
        fs::write(&file, OLD).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let mut open = fs::File::open(&file).unwrap();
        save_in(&Stand::new().failing(CredentialError::Unsupported), dir.path(), NEW).unwrap();
        assert_eq!(mode(&file), 0o600);
        let mut seen = String::new();
        open.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, OLD, "前のファイルには、新しい鍵を書かない");
    }

    /// 断られたときは、黙って平文で残さない。
    #[test]
    fn a_denied_store_is_an_error_and_writes_no_file() {
        let (kept, dir) = (Stand::new(), tempfile::tempdir().unwrap());
        save_in(&kept, dir.path(), OLD).unwrap();
        let denied = kept.failing(CredentialError::Denied);
        assert_eq!(save_in(&denied, dir.path(), NEW).unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert!(!dir.path().join("sync-key").exists());
        assert_eq!(loaded(&kept, dir.path()).as_deref(), Some(OLD));
        for error in [
            save_in(&denied, dir.path(), NEW).unwrap_err(),
            load_in(&denied, dir.path()).unwrap_err(),
            forget_in(&denied, dir.path()).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(!format!("{error} {error:?}").contains(NEW));
        }
        // 削除は断られても、鍵は使わなくなる
        assert_eq!(loaded(&kept, dir.path()), None);
    }

    /// 保管場所に前の鍵が残っていても、後でファイルに書いた鍵が勝つ。
    #[test]
    fn an_old_key_never_wins_over_a_new_one() {
        for error in unusable() {
            let (store, dir) = (Stand::new(), tempfile::tempdir().unwrap());
            save_in(&store, dir.path(), OLD).unwrap();
            save_in(&store.failing(error.clone()), dir.path(), NEW).unwrap();
            assert_eq!(loaded(&store, dir.path()).as_deref(), Some(NEW), "{error}");
            // また保管できるようになったら、ファイルは消す
            save_in(&store, dir.path(), OLD).unwrap();
            assert!(!dir.path().join("sync-key").exists());
            assert_eq!(loaded(&store, dir.path()).as_deref(), Some(OLD));
        }
    }

    #[test]
    fn a_forgotten_key_does_not_come_back() {
        for error in unusable() {
            let (store, dir) = (Stand::new(), tempfile::tempdir().unwrap());
            save_in(&store, dir.path(), OLD).unwrap();
            let failing = store.failing(error.clone());
            // 保管場所に残っているかもしれないので、成功とは言わない
            assert!(forget_in(&failing, dir.path()).is_err(), "{error}");
            assert_eq!(loaded(&failing, dir.path()), None, "{error}");
            assert_eq!(loaded(&store, dir.path()), None, "{error}");
            // もう一度忘れると、保管場所からも消える
            forget_in(&store, dir.path()).unwrap();
            assert!(store.read(&account_name(dir.path())).unwrap().is_none());
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0, "印も要らなくなる");
            save_in(&store, dir.path(), NEW).unwrap();
            assert_eq!(loaded(&store, dir.path()).as_deref(), Some(NEW));
        }
    }

    #[test]
    fn forgetting_reports_what_may_be_left_in_the_store() {
        for (error, kind) in [
            (CredentialError::Unsupported, ErrorKind::Unsupported),
            (CredentialError::Failed("no service".into()), ErrorKind::Other),
            (CredentialError::Denied, ErrorKind::PermissionDenied),
        ] {
            // 保管場所に書いたことがある
            let (store, dir) = (Stand::new(), tempfile::tempdir().unwrap());
            save_in(&store, dir.path(), OLD).unwrap();
            // 後から、平文のファイルにも書いた
            save_in(&store.failing(CredentialError::Unsupported), dir.path(), NEW).unwrap();
            let failed = forget_in(&store.failing(error), dir.path()).unwrap_err();
            assert_eq!(failed.kind(), kind);
            let file = fs::read_to_string(dir.path().join("sync-key")).unwrap();
            assert_eq!(file, "forgotten", "平文の鍵は残さない");
            assert_eq!(loaded(&store, dir.path()), None);
        }
    }

    /// 保管場所がないパソコンでは、鍵はファイルだけにあるので、消せば終わり。
    #[test]
    fn forgetting_without_ever_having_a_store_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let none = Stand::new().failing(CredentialError::Unsupported);
        forget_in(&none, dir.path()).unwrap();
        save_in(&none, dir.path(), OLD).unwrap();
        forget_in(&none, dir.path()).unwrap();
        forget_in(&none, dir.path()).unwrap();
        assert_eq!(loaded(&none, dir.path()), None);
    }

    /// 保管場所を使えず、ファイルもなければ、鍵がないとは言い切れない。
    #[test]
    fn an_unavailable_store_is_not_reported_as_no_key() {
        let dir = tempfile::tempdir().unwrap();
        let none = Stand::new().failing(CredentialError::Unsupported);
        assert_eq!(load_in(&none, dir.path()).unwrap_err().kind(), ErrorKind::Unsupported);
        let failed = Stand::new().failing(CredentialError::Failed("locked".into()));
        assert!(load_in(&failed, dir.path()).is_err());
    }

    /// 始めるときの鍵は、何度頼んでも同じ。保管場所のないパソコンでも作れる。
    #[test]
    fn a_key_is_made_once() {
        let [unsupported, failed] = unusable();
        for store in [Stand::new(), Stand::new().failing(unsupported), Stand::new().failing(failed)] {
            let dir = tempfile::tempdir().unwrap();
            let key = load_or_make_in(&store, dir.path()).unwrap();
            assert!(is_key(&key));
            assert_eq!(load_or_make_in(&store, dir.path()).unwrap(), key);
            // やめた後は、別の鍵
            let _ = forget_in(&store, dir.path());
            assert_ne!(load_or_make_in(&store, dir.path()).unwrap(), key);
        }
        // 壊れた鍵は、もう使えない
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), "").unwrap();
        assert!(is_key(&load_or_make_in(&Stand::new(), dir.path()).unwrap()));
    }

    /// 鍵が入っているかもしれないなら、黙って別の鍵にしない。
    #[test]
    fn a_key_that_may_exist_is_not_made_again() {
        let (store, dir) = (Stand::new(), tempfile::tempdir().unwrap());
        save_in(&store, dir.path(), OLD).unwrap();
        for error in unusable().into_iter().chain([CredentialError::Denied]) {
            assert!(load_or_make_in(&store.failing(error), dir.path()).is_err());
        }
        assert_eq!(load_or_make_in(&store, dir.path()).unwrap(), OLD);
        // 断られたなら、鍵があるかどうかも分からない
        let denied = Stand::new().failing(CredentialError::Denied);
        assert!(load_or_make_in(&denied, tempfile::tempdir().unwrap().path()).is_err());
    }

    /// 印を書けなくても、平文の鍵は残さず、後で鍵が戻らない。
    #[test]
    fn a_marker_that_cannot_be_written_does_not_bring_the_key_back() {
        let [unsupported, failed] = unusable();
        for error in [unsupported, failed, CredentialError::Denied] {
            // 前の手順: 一度忘れて印がある、鍵は保管場所だけ、平文のファイルにもある
            for before in ["marker", "store", "file"] {
                let (store, dir) = (Stand::new(), tempfile::tempdir().unwrap());
                let file = dir.path().join("sync-key");
                save_in(&store, dir.path(), OLD).unwrap();
                let failing = store.failing(error.clone());
                match before {
                    "file" => fs::write(&file, OLD).unwrap(),
                    "marker" => assert!(forget_in(&failing, dir.path()).is_err()),
                    _ => {}
                }
                let failed = on_a_full_disk(true, || forget_in(&failing, dir.path()));
                assert!(failed.is_err(), "{before} {error}");
                for seen in states() {
                    let read = load_in(&Stand { fails: seen, ..store.clone() }, dir.path());
                    assert!(!matches!(read, Ok(Some(_))), "{before} {error}");
                }
                let left = fs::read_to_string(&file).unwrap();
                assert_eq!(left, if before == "marker" { "forgotten" } else { "" }, "{before} {error}");
                // 新しい鍵は、印や空のファイルより優先する
                save_in(&store, dir.path(), NEW).unwrap();
                assert_eq!(loaded(&store, dir.path()).as_deref(), Some(NEW));
            }
        }
    }

    /// 保管場所から消せたら、印を書けなくても、何も残らない。
    #[test]
    fn a_marker_is_not_needed_once_the_store_has_deleted_the_key() {
        let (store, dir) = (Stand::new(), tempfile::tempdir().unwrap());
        save_in(&store, dir.path(), OLD).unwrap();
        on_a_full_disk(true, || forget_in(&store, dir.path())).unwrap();
        assert!(store.read(&account_name(dir.path())).unwrap().is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_emptied_through() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        fs::write(&other, "mine").unwrap();
        std::os::unix::fs::symlink(&other, dir.path().join("sync-key")).unwrap();
        let store = Stand::new().failing(CredentialError::Denied);
        assert!(on_a_full_disk(true, || forget_in(&store, dir.path())).is_err());
        assert_eq!(fs::read_to_string(&other).unwrap(), "mine");
        assert_eq!(load_in(&store, dir.path()).unwrap_err().kind(), ErrorKind::InvalidData);
    }

    /// 保管場所が、動く、使えない、失敗する、断る。
    fn states() -> [Option<CredentialError>; 4] {
        let [unsupported, failed] = unusable();
        [None, Some(unsupported), Some(failed), Some(CredentialError::Denied)]
    }

    /// `path` の順に保存と削除をして、最後の手順の後を確かめる。返すのは、後の様子。
    /// 手順は 16 通りで、保存か削除か（2）と、そのときの保管場所の状態（4）と、印や鍵を書けるか（2）。
    fn replay(dir: &Path, path: &[usize]) -> [Option<&'static str>; 3] {
        let store = Stand::new();
        let mut current = None;
        for (step, &choice) in path.iter().enumerate() {
            let state = states()[choice % 4].clone();
            let now = Stand { fails: state.clone(), ..store.clone() };
            let full = choice >= 8;
            if choice % 8 < 4 {
                let key = format!("{step:064x}");
                let saved = on_a_full_disk(full, || save_in(&now, dir, &key));
                // 書けないときは、保管場所に書けた場合だけ成功する
                let expected = state.is_none() || (!full && state != Some(CredentialError::Denied));
                assert_eq!(saved.is_ok(), expected, "{path:?}");
                if saved.is_ok() {
                    current = Some(key);
                }
            } else {
                let forgotten = on_a_full_disk(full, || forget_in(&now, dir));
                current = None;
                let left = store.read(&account_name(dir)).unwrap().is_some();
                match state {
                    None => assert!(forgotten.is_ok() && !left, "{path:?}"),
                    Some(CredentialError::Unsupported) => assert!(forgotten.is_err() || !left, "{path:?}"),
                    Some(_) => assert!(forgotten.is_err(), "{path:?}"),
                }
            }
        }
        for seen in states() {
            let read = load_in(&Stand { fails: seen.clone(), ..store.clone() }, dir);
            if let Ok(Some(key)) = &read {
                assert_eq!(Some(key), current.as_ref(), "{path:?} → {seen:?}");
            }
            // 空のファイルは、忘れたのに印を書けなかった跡
            if fs::read_to_string(dir.join(FILE)).is_ok_and(|text| text.is_empty()) {
                assert!(current.is_none() && read.is_err(), "{path:?} → {seen:?}");
            } else if seen.is_none() {
                assert_eq!(read.unwrap(), current, "{path:?}");
            }
        }
        // 鍵の値は、今のものか、古いものかだけを区別する
        let kind = |text: String| match Some(&text) {
            _ if text == FORGOTTEN => "forgotten",
            _ if text.is_empty() => "empty",
            key if key == current.as_ref() => "current",
            _ => "old",
        };
        let stored = store.read(&account_name(dir)).unwrap();
        [
            fs::read_to_string(dir.join(FILE)).ok().map(kind),
            stored.map(|found| kind(String::from_utf8(found.secret().to_vec()).unwrap())),
            dir.join(IN_STORE).exists().then_some("recorded"),
        ]
    }

    /// 保存と削除のどんな順でも、間で保管場所の状態が変わっても、古い鍵は戻らない。
    /// 後の様子が同じになる順は、その先も同じなので、新しい様子になった順だけを伸ばす。
    #[test]
    fn no_order_of_calls_brings_back_an_old_key() {
        let temp = tempfile::tempdir().unwrap();
        let (mut known, mut paths, mut count) = (HashSet::new(), vec![Vec::new()], 0);
        while let Some(path) = paths.pop() {
            for choice in 0..16 {
                let mut next: Vec<usize> = path.clone();
                next.push(choice);
                count += 1;
                if known.insert(replay(&temp.path().join(count.to_string()), &next)) {
                    paths.push(next);
                }
            }
        }
        assert!(known.len() > 5, "{known:?}");
    }

    #[test]
    fn a_damaged_key_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync-key");
        for text in ["", "\n", "abc", &NEW[1..], &NEW.to_uppercase()] {
            fs::write(&file, text).unwrap();
            let error = load_in(&Stand::new(), dir.path()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData, "{text:?}");
        }
        // 手で直したときの改行は、そのまま読める
        fs::write(&file, format!("{NEW}\n")).unwrap();
        assert_eq!(loaded(&Stand::new(), dir.path()).as_deref(), Some(NEW));
    }

    /// 書いている途中で止まると、鍵の入ったファイルが残る。次の保存と削除で消す。
    #[test]
    fn a_half_written_file_is_removed() {
        let none = Stand::new().failing(CredentialError::Unsupported);
        let calls: [&dyn Fn(&Path); 3] = [
            &|dir| save_in(&none, dir, NEW).unwrap(),
            &|dir| save_in(&Stand::new(), dir, NEW).unwrap(),
            &|dir| forget_in(&Stand::new(), dir).unwrap(),
        ];
        for call in calls {
            let dir = tempfile::tempdir().unwrap();
            let left = dir.path().join(".sync-key.tmp");
            fs::write(&left, OLD).unwrap();
            call(dir.path());
            assert!(!left.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_temporary_name_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other");
        fs::write(&other, "mine").unwrap();
        std::os::unix::fs::symlink(&other, dir.path().join(".sync-key.tmp")).unwrap();
        save_in(&Stand::new().failing(CredentialError::Unsupported), dir.path(), NEW).unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "mine");
        assert!(fs::symlink_metadata(dir.path().join("sync-key")).unwrap().is_file());
    }

    /// OS の保管場所は、アプリを起動したときだけ使う。
    #[test]
    fn the_default_store_is_not_persistent() {
        assert!(!system().is_persistent());
    }

    /// 単体テストでは、公開の関数もメモリの中だけを使う。
    #[test]
    fn the_public_functions_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!system().is_persistent());
        save_key(dir.path(), NEW).unwrap();
        assert_eq!(load_key(dir.path()).unwrap().as_deref(), Some(NEW));
        forget_key(dir.path()).unwrap();
        assert_eq!(load_key(dir.path()).unwrap(), None);
    }
}
