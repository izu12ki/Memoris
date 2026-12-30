//! 2 台の書き換えをまとめるための、元の中身の置き場所。ファイル名は、中身の `hash`。
//! 無くても壊れていても、まとめずに控えが残るだけなので、ディスクに届くのは待たない。
use super::remote::is_hash;
use crate::store::writing_after_others;
use rune_sha::{hex_lower, sha256};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// `prune` が新しいとみなす幅。ファイルの日時は最大 2 秒切り捨てられることがあり、時計も少し戻る。
/// 要らない中身は、後の同期まで残るだけ。時計が大きく飛んでも、控えが残るだけになる。
const MARGIN: Duration = Duration::from_secs(10);

/// 置き場所のフォルダ。中身は暗号化しないので、Linux と macOS では本人だけが読める。
pub(crate) struct Bases(PathBuf);

impl Bases {
    pub(crate) fn new(folder: PathBuf) -> Bases {
        Bases(folder)
    }

    /// 同じ中身がもうあっても書き直して、更新日時を新しくする。画面が `writing` を持って呼ぶ。
    pub(crate) fn keep(&self, body: &[u8]) -> io::Result<()> {
        make_folder(&self.0)?;
        let mut options = fs::OpenOptions::new();
        // 先に空にしない。書いている間に `find` が読んでも、正しい中身はそのまま読める
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(self.0.join(hex_lower(&sha256(body))))?;
        file.write_all(body)?;
        file.set_len(body.len() as u64)?;
        // 書いたときの日時は、少し前の時刻になることがある。`prune` の `started` と比べられるようにする
        file.set_modified(SystemTime::now())
    }

    /// 中身の `hash` が合うときだけ返す。
    #[cfg_attr(not(test), expect(dead_code, reason = "同期から使う"))]
    pub(crate) fn find(&self, hash: &str) -> Option<Vec<u8>> {
        if !is_hash(hash) {
            return None;
        }
        let body = fs::read(self.0.join(hash)).ok()?;
        (hex_lower(&sha256(&body)) == hash).then_some(body)
    }

    /// `needed` になく、`started` より `MARGIN` を超えて前に置いたものを消す。消せないものは残す。
    /// `writing` を持たずに呼ぶ。
    #[cfg_attr(not(test), expect(dead_code, reason = "同期から使う"))]
    pub(crate) fn prune(&self, needed: &BTreeSet<String>, started: SystemTime) {
        let Some(limit) = started.checked_sub(MARGIN) else { return };
        let Ok(entries) = fs::read_dir(&self.0) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_str().is_some_and(|name| is_hash(name) && !needed.contains(name)) {
                continue;
            }
            // 日時を見てから消すまでの間に、`keep` が入らないようにする。画面が待っていれば、間で譲る
            let _writing = writing_after_others();
            // 鍵の中で読み直す。Windows の `entry.metadata` は、一覧を作ったときのもの
            let path = entry.path();
            let old = fs::symlink_metadata(&path)
                .is_ok_and(|file| file.is_file() && file.modified().is_ok_and(|time| time < limit));
            if old {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// フォルダごと、すべて消す。`writing` を持たずに呼ぶ。
    pub(crate) fn clear(&self) -> io::Result<()> {
        let _writing = writing_after_others();
        match fs::remove_dir_all(&self.0) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// 無ければ作る。権限を絞るのは、このフォルダだけ。
fn make_folder(folder: &Path) -> io::Result<()> {
    if folder.is_dir() {
        return Ok(());
    }
    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    match builder.create(folder) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn hash(body: &[u8]) -> String {
        hex_lower(&sha256(body))
    }

    fn store() -> (tempfile::TempDir, Bases) {
        let config = tempfile::tempdir().unwrap();
        let bases = Bases::new(config.path().join("sync-bases"));
        (config, bases)
    }

    /// ずっと前に置いたことにする。
    fn age(bases: &Bases, name: &str) {
        let file = fs::File::options().write(true).open(bases.0.join(name)).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    }

    /// 置いた中身は `hash` で読める。知らないものや、`hash` でない名前は読まない。
    #[test]
    fn finds_what_was_kept() {
        let (_config, bases) = store();
        bases.keep(b"a").unwrap();
        bases.keep(b"").unwrap();
        assert_eq!(bases.find(&hash(b"a")), Some(b"a".to_vec()));
        assert_eq!(bases.find(&hash(b"")), Some(Vec::new()));
        assert_eq!(bases.find(&hash(b"b")), None);
        assert_eq!(bases.find(&format!("../sync-bases/{}", hash(b"a"))), None);
    }

    /// 壊れたファイルは使わず、もう一度置けば直る。
    #[test]
    fn a_damaged_file_is_not_used() {
        let (_config, bases) = store();
        bases.keep(b"text").unwrap();
        for damaged in [&b"te"[..], b"TEXT", b"text and more"] {
            fs::write(bases.0.join(hash(b"text")), damaged).unwrap();
            assert_eq!(bases.find(&hash(b"text")), None);
            bases.keep(b"text").unwrap();
            assert_eq!(bases.find(&hash(b"text")), Some(b"text".to_vec()));
        }
    }

    /// 要るものと、片付けを始めた後に置いたものは残す。ここで置いたのではないファイルは消さない。
    #[test]
    fn prune_leaves_what_is_needed_or_new() {
        let (_config, bases) = store();
        for body in [&b"needed"[..], b"old", b"again", b""] {
            bases.keep(body).unwrap();
            age(&bases, &hash(body));
        }
        fs::write(bases.0.join("other"), "x").unwrap();
        age(&bases, "other");
        fs::create_dir(bases.0.join(hash(b"folder"))).unwrap();
        let started = SystemTime::now();
        // 日時が切り捨てられたり、時計が少し戻ったりしたもの
        bases.keep(b"just before").unwrap();
        let file = fs::File::options().write(true).open(bases.0.join(hash(b"just before"))).unwrap();
        file.set_modified(started - Duration::from_secs(1)).unwrap();
        bases.keep(b"new").unwrap();
        bases.keep(b"again").unwrap();
        bases.keep(b"").unwrap();
        bases.prune(&BTreeSet::from([hash(b"needed")]), started);
        for body in [&b"needed"[..], b"just before", b"new", b"again", b""] {
            assert_eq!(bases.find(&hash(body)), Some(body.to_vec()), "{body:?}");
        }
        assert_eq!(bases.find(&hash(b"old")), None);
        assert!(bases.0.join("other").exists());
        assert!(bases.0.join(hash(b"folder")).exists());
    }

    /// すべて消す。何も置いていなくてもよい。
    #[test]
    fn clear_removes_everything() {
        let (_config, bases) = store();
        bases.clear().unwrap();
        bases.prune(&BTreeSet::new(), SystemTime::now());
        bases.keep(b"a").unwrap();
        bases.clear().unwrap();
        assert!(!bases.0.exists());
        assert_eq!(bases.find(&hash(b"a")), None);
    }

    /// 中身は暗号化しないので、本人だけが読めるようにする。
    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_config, bases) = store();
        bases.keep(b"a").unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&bases.0), 0o700);
        assert_eq!(mode(&bases.0.join(hash(b"a"))), 0o600);
    }
}
