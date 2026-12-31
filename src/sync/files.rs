//! 同期で使う、ファイルとフォルダの操作。通信にも記録にも触らない。
use super::{Kind, key};
use crate::store::{Listing, daily_start, fit_name, wait_for_disk};
use jiff::ToSpan as _;
use jiff::civil::{Date, DateTime};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

/// `removed` に残す日数。
pub(crate) const KEEP_REMOVED_DAYS: i64 = 30;
/// `removed` に移したファイルの名前に付ける。`a.md` は `a (removed 2026-12-28 153045).md` になる。
pub(crate) const REMOVED_MARK: &str = " (removed ";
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
    #[cfg(test)]
    listed::add();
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

/// テストで、`names_in` がフォルダを読んだ回数を数える。
#[cfg(test)]
pub mod listed {
    use std::cell::Cell;

    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }

    pub fn add() {
        COUNT.set(COUNT.get() + 1);
    }

    pub fn take() -> usize {
        COUNT.take()
    }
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
        crate::store::held::check();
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

/// リンクをたどった本当の場所で、`file` が `folder` の中にあるか、同じか。`file` は、まだなくてもよい。
pub fn is_inside(file: &Path, folder: &Path) -> bool {
    let real = |path: &Path| {
        let found = path.ancestors().find_map(|at| Some((fs::canonicalize(at).ok()?, at)));
        found.map_or_else(|| path.to_owned(), |(real, at)| real.join(path.strip_prefix(at).unwrap_or(at)))
    };
    real(file).starts_with(real(folder))
}

/// `removed` にあるメモ。
#[derive(Debug, Clone, PartialEq)]
pub struct Removed {
    pub file: PathBuf,
    /// 外す前の、メモのフォルダから見た、`/` で区切ったパス。長すぎて縮めた名前は、縮めたまま。
    pub path: String,
    pub at: DateTime,
}

/// メモを `removed` に移す。`path` は、メモのフォルダから見たもの。`store::writing()` を持って呼ぶ。
pub(crate) fn put_away(file: &Path, path: &str, removed: &Path, now: DateTime) -> io::Result<Removed> {
    let to = removed_path(removed, path, now)?;
    fs::rename(file, &to)?;
    // もう移してある。停電で前の名前に戻っても、文章はなくならない
    let _ = [&to, file].into_iter().filter_map(|at| at.parent()).try_for_each(flush);
    Ok(Removed { file: to, path: path.to_owned(), at: now })
}

/// `removed` にあるメモを、新しい順に返す。画像と、人が置いたものは入れない。
pub(crate) fn removed_notes(removed: &Path) -> Vec<Removed> {
    let mut notes = vec![];
    let mut folders = vec![(removed.to_owned(), String::new())];
    while let Some((at, above)) = folders.pop() {
        for entry in fs::read_dir(&at).into_iter().flatten().flatten() {
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else { continue };
            if kind.is_dir() {
                folders.push((entry.path(), join(&above, &name)));
            } else if kind.is_file()
                && Kind::of(&name) == Some(Kind::Note)
                && let Some((before, at)) = before_removed(&name)
            {
                notes.push(Removed { file: entry.path(), path: join(&above, &before), at });
            }
        }
    }
    notes.sort_unstable_by(|a, b| b.at.cmp(&a.at).then_with(|| a.file.cmp(&b.file)));
    notes
}

/// 元の場所に戻し、そのパスを返す。同じ名前があれば番号を付ける。まだ何も書いていないデイリーノートとは入れ替える。
/// `store::writing()` を持って呼ぶ。
pub(crate) fn bring_back(note: &Removed, folder: &Path) -> io::Result<PathBuf> {
    let folder = folder.join(parent(&note.path));
    fs::create_dir_all(&folder)?;
    let name = file_name(&note.path);
    let listing = Listing::read(&folder, None)?;
    let to = if listing.is_free(name)? || is_unwritten_daily(&folder.join(name)) {
        folder.join(name)
    } else {
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        folder.join(listing.free_name(stem)?)
    };
    fs::rename(&note.file, &to)?;
    let _ = [&to, &note.file].into_iter().filter_map(|at| at.parent()).try_for_each(flush);
    Ok(to)
}

/// 開いただけの、日付の題名しかないデイリーノートか。
fn is_unwritten_daily(file: &Path) -> bool {
    let date = file.file_stem().and_then(|stem| stem.to_str()?.parse::<Date>().ok());
    let is_file = fs::symlink_metadata(file).is_ok_and(|meta| meta.is_file());
    date.filter(|_| is_file)
        .zip(fs::read_to_string(file).ok())
        .is_some_and(|(date, text)| text.trim_end() == daily_start(date).trim_end())
}

/// 名前に付けた日時。同期が付けた形の名前でなければ None。ファイルの更新日時は、メモを書いた時刻なので使わない。
fn removed_at(name: &str) -> Option<DateTime> {
    before_removed(name).map(|(_, at)| at)
}

/// 外す前の名前と、外した日時。
fn before_removed(name: &str) -> Option<(String, DateTime)> {
    let (stem, extension) = name.rsplit_once('.')?;
    let (before, mark) = stem.rsplit_once(REMOVED_MARK)?;
    let mark = mark.strip_suffix(')')?;
    let (time, number) = mark.split_at_checked("2026-12-28 153045".len())?;
    let is_number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    (number.is_empty() || number.strip_prefix('-').is_some_and(is_number)).then_some(())?;
    let at = DateTime::strptime(REMOVED_TIME, time).ok()?;
    (at.strftime(REMOVED_TIME).to_string() == time).then(|| (format!("{before}.{extension}"), at))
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
            fs::rename(&file, &to).unwrap();
            assert_eq!((file.exists(), fs::read_to_string(&to).unwrap()), (false, text.to_owned()));
            // Windows の区切りは `\`
            to.strip_prefix(dir.path()).unwrap().to_str().unwrap().replace('\\', "/")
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

    #[test]
    fn writes_only_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("kept.md");
        write_durably(&file, b"text").unwrap();
        // 先にあるファイルには書かない
        assert!(write_durably(&file, b"other").is_err());
        assert_eq!(fs::read(&file).unwrap(), b"text");
    }

    /// メモのフォルダと、`removed`。
    fn folders() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let (folder, removed) = (dir.path().join("memo"), dir.path().join("cfg/removed"));
        fs::create_dir_all(folder.join("仕事")).unwrap();
        (dir, folder, removed)
    }

    #[test]
    fn a_removed_note_goes_back_to_its_folder() {
        let (_dir, folder, removed) = folders();
        let file = folder.join("仕事/会議.md");
        fs::write(&file, "議題").unwrap();
        let put = put_away(&file, "仕事/会議.md", &removed, NOW).unwrap();
        assert!(!file.exists() && put.file.starts_with(&removed));
        assert_eq!(removed_notes(&removed), std::slice::from_ref(&put));
        assert_eq!((put.path.as_str(), put.at), ("仕事/会議.md", NOW));
        fs::remove_dir(folder.join("仕事")).unwrap();
        assert_eq!(bring_back(&put, &folder).unwrap(), file);
        assert_eq!(fs::read_to_string(&file).unwrap(), "議題");
        assert_eq!(removed_notes(&removed), []);
    }

    #[test]
    fn bringing_back_never_writes_over_another_note() {
        let (_dir, folder, removed) = folders();
        fs::write(folder.join("a.md"), "前").unwrap();
        let put = put_away(&folder.join("a.md"), "a.md", &removed, NOW).unwrap();
        fs::write(folder.join("A.md"), "後").unwrap();
        let back = bring_back(&put, &folder).unwrap();
        assert_eq!(back, folder.join("a 2.md"));
        let read = |path: &Path| fs::read_to_string(path).unwrap();
        assert_eq!((read(&back).as_str(), read(&folder.join("A.md")).as_str()), ("前", "後"));
    }

    #[test]
    fn only_removed_notes_are_listed() {
        let (_dir, _, removed) = folders();
        assert_eq!(removed_notes(&removed), []);
        fs::create_dir_all(removed.join("x")).unwrap();
        let names = [
            "a (removed 2026-12-28 153045).png",
            "b.md",
            "x/c (removed 2026-12-28 153045-2).md",
            "d (removed 2026-12-29 000000).md",
        ];
        names.iter().for_each(|name| fs::write(removed.join(name), "").unwrap());
        let paths: Vec<_> = removed_notes(&removed).into_iter().map(|note| note.path).collect();
        assert_eq!(paths, ["d.md", "x/c.md"]);
    }
}
