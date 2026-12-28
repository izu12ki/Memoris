//! 同期で使う、ファイルとフォルダの操作。通信にも記録にも触らない。
use super::key;
use crate::store::{fit_name, wait_for_disk};
use jiff::ToSpan as _;
use jiff::civil::DateTime;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

/// `removed` に残す日数。
const KEEP_REMOVED_DAYS: i64 = 30;
/// `removed` に移したファイルの名前に付ける。`a.md` は `a (removed 2026-12-28 153045).md` になる。
const REMOVED_MARK: &str = " (removed ";
const REMOVED_TIME: &str = "%Y-%m-%d %H%M%S";

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

pub fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

pub fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") }
}

/// フォルダの中の、ディスクの上の名前と、NFC にした名前。
pub fn names_in(folder: &Path) -> io::Result<Vec<(OsString, String)>> {
    let name = |entry: io::Result<fs::DirEntry>| {
        let name = entry?.file_name();
        let shown = rune_unicode::to_nfc(&name.to_string_lossy()).into_owned();
        Ok((name, shown))
    };
    fs::read_dir(folder)?.map(name).collect()
}

/// `folder` の中のすべての名前の `key` と、フォルダか。リンクの先は見ない。読めないところは飛ばす。
pub fn keys_in(folder: &Path) -> BTreeMap<String, bool> {
    let mut keys = BTreeMap::new();
    let mut folders = vec![(folder.to_owned(), String::new())];
    while let Some((at, above)) = folders.pop() {
        for entry in fs::read_dir(&at).into_iter().flatten().flatten() {
            let path = join(&above, &rune_unicode::to_nfc(&entry.file_name().to_string_lossy()));
            let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            keys.insert(key(&path), is_folder);
            // `.` で始まるフォルダは同期しない
            if is_folder && !file_name(&path).starts_with('.') {
                folders.push((entry.path(), path));
            }
        }
    }
    keys
}

/// `folder/name` で開けるものの、ディスクの上の名前。
/// 濁点の書き方だけが違う名前は、ディスクが区別していても、同じ名前とみなす。
pub fn name_on_disk(folder: &Path, name: &str) -> io::Result<Option<OsString>> {
    let names = names_in(folder)?;
    if let Some((found, _)) = names.iter().find(|(_, shown)| shown == name) {
        return Ok(Some(found.clone()));
    }
    match fs::symlink_metadata(folder.join(name)) {
        Ok(_) => {
            let same = names.into_iter().find(|(_, shown)| key(shown) == key(name));
            Ok(Some(same.map_or_else(|| name.into(), |(found, _)| found)))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// フォルダの中の名前の変更がディスクに届くまで待つ。待てない OS（Windows）とディスクでは、何もしない。
pub fn flush(folder: &Path) -> io::Result<()> {
    #[cfg(test)]
    return flushed::flush(folder);
    #[cfg(not(test))]
    flush_now(folder)
}

#[cfg(unix)]
fn flush_now(folder: &Path) -> io::Result<()> {
    const ENOTTY: i32 = 25;
    let Err(e) = fs::File::open(folder).and_then(|folder| folder.sync_all()) else { return Ok(()) };
    match e.kind() {
        // もうないフォルダの中は、残らなくてよい
        ErrorKind::NotFound | ErrorKind::Unsupported | ErrorKind::InvalidInput => Ok(()),
        _ if e.raw_os_error() == Some(ENOTTY) => Ok(()),
        _ => Err(e),
    }
}

#[cfg(not(unix))]
fn flush_now(_: &Path) -> io::Result<()> {
    Ok(())
}

/// テストでは待たずに、どのフォルダを待つかを覚える。
#[cfg(test)]
pub mod flushed {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeSet;

    thread_local! {
        static FOLDERS: RefCell<BTreeSet<PathBuf>> = RefCell::default();
        static FAILS: RefCell<Option<PathBuf>> = RefCell::default();
    }

    pub fn flush(folder: &Path) -> io::Result<()> {
        FOLDERS.with_borrow_mut(|folders| folders.insert(folder.to_owned()));
        let fails = FAILS.with_borrow(|fails| fails.as_deref() == Some(folder));
        if fails { Err(io::Error::other("届かない")) } else { Ok(()) }
    }

    pub fn take() -> BTreeSet<PathBuf> {
        FOLDERS.take()
    }

    /// `folder` では、いつも失敗する。
    pub fn fail_at(folder: Option<PathBuf>) {
        FAILS.set(folder);
    }
}

/// 新しいファイルを書き、停電しても残るところまで待つ。書けなければ、書きかけを残さない。
pub fn write_durably(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut new = fs::File::create_new(file)?;
    let written = new.write_all(bytes).and_then(|()| wait_for_disk(&new));
    let written = written.and_then(|()| file.parent().map_or(Ok(()), flush));
    if written.is_err() {
        drop(new);
        let _ = fs::remove_file(file);
    }
    written
}

/// `removed` の中の、まだ使われていない名前。フォルダも作る。
pub fn removed_path(removed: &Path, path: &str, now: DateTime) -> io::Result<PathBuf> {
    let folder = removed.join(parent(path));
    // 元のファイルを消す前に、作ったフォルダもディスクに届ける
    let new: Vec<&Path> = folder.ancestors().take_while(|at| !at.exists()).collect();
    fs::create_dir_all(&folder)?;
    new.into_iter().filter_map(Path::parent).try_for_each(flush)?;
    let (stem, extension) = file_name(path).rsplit_once('.').unwrap_or((path, "md"));
    let time = now.strftime(REMOVED_TIME).to_string();
    for n in 1.. {
        let number = if n == 1 { String::new() } else { format!("-{n}") };
        let file = folder.join(fit_name(stem, &format!("{REMOVED_MARK}{time}{number}).{extension}")));
        match fs::symlink_metadata(&file) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(file),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    unreachable!()
}

/// `to` に移す。別のディスクなら、写し終えてから消す。リンクは、先の中身を写す。
pub fn put_away(file: &Path, body: &[u8], to: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(file)?.is_symlink() && fs::rename(file, to).is_ok() {
        return Ok(());
    }
    write_durably(to, body)?;
    let removed = fs::remove_file(file);
    if removed.is_err() {
        // 元のファイルが残っているので、写しは要らない
        let _ = fs::remove_file(to);
    }
    removed
}

/// 名前に付けた日時。同期が付けた形の名前でなければ None。ファイルの更新日時は、メモを書いた時刻なので使わない。
fn removed_at(name: &str) -> Option<DateTime> {
    let (stem, _) = name.rsplit_once('.')?;
    let mark = stem.rsplit_once(REMOVED_MARK)?.1.strip_suffix(')')?;
    let (time, number) = mark.split_at_checked("2026-12-28 153045".len())?;
    let is_number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    (number.is_empty() || number.strip_prefix('-').is_some_and(is_number)).then_some(())?;
    let at = DateTime::strptime(REMOVED_TIME, time).ok()?;
    (at.strftime(REMOVED_TIME).to_string() == time).then_some(at)
}

/// 同期が移してから 30 日を過ぎたファイルを消す。人が置いたものと、リンクの先には触らない。消したら true。
pub fn clean_removed(folder: &Path, now: DateTime) -> bool {
    let is_folder = fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir());
    let (Ok(until), true) = (now.checked_sub(KEEP_REMOVED_DAYS.days()), is_folder) else { return false };
    let mut has_removed = false;
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if clean_removed(&entry.path(), now) {
                // 空になったときだけ消える
                has_removed |= fs::remove_dir(entry.path()).is_ok();
            }
        } else if kind.is_file()
            && entry.file_name().to_str().and_then(removed_at).is_some_and(|at| at < until)
        {
            has_removed |= fs::remove_file(entry.path()).is_ok();
        }
    }
    has_removed
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: DateTime = DateTime::constant(2026, 12, 28, 15, 30, 45, 0);

    #[test]
    fn puts_removed_files_away_without_writing_over_others() {
        let dir = tempfile::tempdir().unwrap();
        let put = |path: &str, text: &str| {
            let (file, to) = (dir.path().join("t.md"), removed_path(dir.path(), path, NOW).unwrap());
            fs::write(&file, text).unwrap();
            put_away(&file, text.as_bytes(), &to).unwrap();
            assert_eq!((file.exists(), fs::read_to_string(&to).unwrap()), (false, text.to_owned()));
            to.strip_prefix(dir.path()).unwrap().to_str().unwrap().to_owned()
        };
        assert_eq!(put("a.md", "1"), "a (removed 2026-12-28 153045).md");
        assert_eq!(put("a.md", "2"), "a (removed 2026-12-28 153045-2).md");
        assert_eq!(fs::read(dir.path().join("a (removed 2026-12-28 153045).md")).unwrap(), b"1");
        // 長い名前でも、置けて、後で片付けられる
        let long = put(&format!("daily/{}.md", "a".repeat(252)), "3");
        assert_eq!(removed_at(file_name(&long)), Some(NOW.with().subsec_nanosecond(0).build().unwrap()));
        assert!(long.starts_with("daily/aaa") && file_name(&long).len() <= 255, "{long}");
    }

    #[test]
    fn waits_for_real_folders() {
        let dir = tempfile::tempdir().unwrap();
        flush_now(dir.path()).unwrap();
        flush_now(&dir.path().join("none")).unwrap();
    }

    /// 元のファイルを消す前に、写しへの道がディスクに届いていなければならない。
    #[test]
    fn waits_for_new_folders_in_removed() {
        let dir = tempfile::tempdir().unwrap();
        let removed = dir.path().join("config/removed");
        flushed::take();
        removed_path(&removed, "x/a.md", NOW).unwrap();
        let folders = [dir.path().to_owned(), dir.path().join("config"), removed.clone()];
        assert_eq!(flushed::take(), folders.into());
        removed_path(&removed, "x/b.md", NOW).unwrap();
        assert_eq!(flushed::take(), [].into());
        flushed::fail_at(Some(removed.clone()));
        assert!(removed_path(&removed, "y/a.md", NOW).is_err());
        assert!(write_durably(&removed.join("c.md"), b"c").is_err() && !removed.join("c.md").exists());
        flushed::fail_at(None);
    }

    /// 別のディスクへは、写してから消す。リンクも同じ道を通る。
    #[cfg(unix)]
    #[test]
    fn puts_away_by_copying_when_it_cannot_move() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::write(at("real.md"), "text").unwrap();
        std::os::unix::fs::symlink("real.md", at("link.md")).unwrap();
        put_away(&at("link.md"), b"text", &at("kept.md")).unwrap();
        assert!(fs::symlink_metadata(at("link.md")).is_err());
        assert!(fs::symlink_metadata(at("kept.md")).unwrap().is_file());
        assert_eq!(
            (fs::read(at("kept.md")).unwrap(), fs::read(at("real.md")).unwrap()),
            (b"text".to_vec(), b"text".to_vec())
        );
        // 先にあるファイルには書かない
        assert!(write_durably(&at("kept.md"), b"other").is_err());
        assert_eq!(fs::read(at("kept.md")).unwrap(), b"text");
    }
}
