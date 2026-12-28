//! 接続先と鍵。住所の整え方、ほかの端末に渡す接続コード、鍵の保管。
//! 鍵は OS の保管場所に置き、使えないときだけ設定のフォルダの `sync-key` に置く。
//! どちらも、エラーの文に鍵を入れない。
use super::curl::is_local;
use crate::store::wait_for_disk;
use rune::credentials::{Credential, CredentialError, Credentials};
use rune_sha::{hex_lower, sha256};
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::BuildHasher as _;
use std::io::{self, ErrorKind, Write as _};
use std::path::{self, Path, PathBuf};

const SERVICE: &str = "io.github.izu12ki.memoris.sync";
const FILE: &str = "sync-key";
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
    let numbered = |p: &str| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok();
    if !matches!(scheme.as_str(), "http" | "https") || !named || !port.is_none_or(numbered) {
        return Err(BadUrl::NotAUrl);
    }
    // 管理画面の住所には ? が付くことが多いので、先に調べる
    if host == "dash.cloudflare.com" {
        return Err(BadUrl::Dashboard);
    }
    if path.contains(['?', '#']) {
        return Err(BadUrl::NotAUrl);
    }
    let url = format!("{scheme}://{authority}");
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

/// OS の保管場所。画面のないテストでは、`rune` がメモリの中のものに替える。
/// そのためには、先に `headless_runtime` を作っておく必要がある。
#[cfg(not(test))]
fn system() -> Credentials {
    Credentials::system()
}

/// 単体テストは、本物の保管場所に触れない。
#[cfg(test)]
fn system() -> Credentials {
    static MEMORY: std::sync::LazyLock<Credentials> = std::sync::LazyLock::new(Credentials::memory);
    MEMORY.clone()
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

/// 保管した鍵を消す。待たされることがあるので、画面とは別のスレッドで呼ぶ。
pub fn forget_key(config_dir: &Path) -> io::Result<()> {
    forget_in(&system(), config_dir)
}

// ファイルがあれば、保管場所より新しい。保管場所に書けたら、ファイルは消す。

fn save_in(store: &impl Store, config_dir: &Path, key: &str) -> io::Result<()> {
    match store.write(&account_name(config_dir), key.as_bytes()) {
        Ok(()) => remove_file(config_dir),
        Err(CredentialError::Unsupported | CredentialError::Failed(_)) => write_file(config_dir, key),
        // 断られたときは、黙って平文で残さない
        Err(e) => Err(error(e)),
    }
}

fn load_in(store: &impl Store, config_dir: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(config_dir.join(FILE)) {
        // 空のファイルは、鍵を消した印
        Ok(key) => return Ok(Some(key.trim().to_owned()).filter(|key| !key.is_empty())),
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    match store.read(&account_name(config_dir)) {
        Ok(None) | Err(CredentialError::Unsupported) => Ok(None),
        Ok(Some(found)) => match std::str::from_utf8(found.secret()) {
            Ok(key) => Ok(Some(key.to_owned())),
            Err(_) => Err(ErrorKind::InvalidData.into()),
        },
        Err(e) => Err(error(e)),
    }
}

fn forget_in(store: &impl Store, config_dir: &Path) -> io::Result<()> {
    match store.delete(&account_name(config_dir)) {
        Ok(_) | Err(CredentialError::Unsupported) => remove_file(config_dir),
        // 消せたか分からない。残った鍵が後で使われないよう、空のファイルを置く
        Err(CredentialError::Failed(_)) => write_file(config_dir, ""),
        Err(e) => Err(error(e)),
    }
}

fn error(e: CredentialError) -> io::Error {
    let kind = match e {
        CredentialError::Denied => ErrorKind::PermissionDenied,
        _ => ErrorKind::Other,
    };
    io::Error::new(kind, e)
}

fn remove_file(config_dir: &Path) -> io::Result<()> {
    match fs::remove_file(config_dir.join(FILE)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// 本人だけが読めるファイルを新しく作ってから、名前を変える。前のファイルの権限は引き継がない。
/// Windows では権限を指定せず、設定のフォルダ（利用者ごとの場所）の権限に任せる。
fn write_file(config_dir: &Path, key: &str) -> io::Result<()> {
    fs::create_dir_all(config_dir)?;
    let tmp = config_dir.join(format!(".{FILE}-{:016x}", RandomState::new().hash_one(0)));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let written = file.write_all(key.as_bytes()).and_then(|()| wait_for_disk(&file));
    drop(file);
    let written = written.and_then(|()| fs::rename(&tmp, config_dir.join(FILE)));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "途中のファイルを残さない");
            assert_eq!(loaded(&store, &dir).as_deref(), Some(NEW));
            forget_in(&store, &dir).unwrap();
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
        for error in [
            save_in(&denied, dir.path(), NEW).unwrap_err(),
            load_in(&denied, dir.path()).unwrap_err(),
            forget_in(&denied, dir.path()).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(!format!("{error} {error:?}").contains(NEW));
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        assert_eq!(loaded(&kept, dir.path()).as_deref(), Some(OLD));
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
            forget_in(&failing, dir.path()).unwrap();
            forget_in(&failing, dir.path()).unwrap();
            if matches!(error, CredentialError::Failed(_)) {
                // 保管場所からは消せていないかもしれないが、使わない
                assert_eq!(loaded(&store, dir.path()), None);
            }
        }
    }

    /// 保管場所が失敗して、ファイルもなければ、鍵がないとは言い切れない。
    #[test]
    fn a_failed_read_is_not_reported_as_no_key() {
        let dir = tempfile::tempdir().unwrap();
        let failed = Stand::new().failing(CredentialError::Failed("locked".into()));
        assert!(load_in(&failed, dir.path()).is_err());
        assert_eq!(loaded(&Stand::new().failing(CredentialError::Unsupported), dir.path()), None);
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
