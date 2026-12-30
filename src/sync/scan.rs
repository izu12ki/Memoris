//! 同期するメモと画像を、フォルダから集める。範囲は検索と同じで、画像も入る。
//! 読めないものや迷うものを、消えたことにしない。消えたと見れば、ほかの端末からも消えるため。
use super::files::names_in;
use super::remote::is_safe;
use super::{Entry, Kind, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Record};
use crate::store::{Stamp, is_beside};
use rune_sha::{hex_lower, sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// iCloud が中身を手元から外したファイルの、目印の名前の終わり。
const EVICTED: &str = ".icloud";

/// 大文字小文字と濁点の書き方をそろえた、同じ場所を表す名前。サーバーの `normalizePath` と `keyOf` に合わせる。
pub fn key(path: &str) -> String {
    crate::store::name_key(path)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    /// フォルダからの相対パス。NFC で、区切りはどの OS でも `/`。
    pub path: String,
    /// ディスクの上の名前のままのパス。
    pub file: PathBuf,
    /// 中身を読む前のもの。変わったばかりのファイルは、更新日時の刻みが粗いと次の変更を見分けられないので None。
    /// None のファイルが調べたときのままかは、`hash` を比べて確かめる。
    pub stamp: Option<Stamp>,
    pub hash: String,
    pub size: u64,
    pub kind: Kind,
}

/// 消えたのは、記録にあって、どの一覧にもなく、`unknown` のフォルダの下でもないものだけ。
/// `unknown`、`too_large`、`clashing` は、どれもディスクにある。その名前に書き込んでもいけない。
/// 比べるときは `key` を通す。`files` にある `key` は、ほかの一覧にもあっても `files` のほうを使う。
#[derive(Debug, Default)]
pub struct Scan {
    /// 鍵は `path` の `key`。
    pub files: BTreeMap<String, Local>,
    /// 中が分からないか、サーバーが受け取れない名前のもの。フォルダの外を指すリンク、リンクされたフォルダ、
    /// iCloud が中身を手元から外したもの、一覧に出なかったのに名前が残っているものも入る。
    /// フォルダなら、その下のすべてを含む。UTF-8 でない名前は、読めない文字を置き換えてある。
    pub unknown: Vec<String>,
    /// サーバーが受け取る大きさを超えるもの。
    pub too_large: Vec<String>,
    /// `key` が同じファイルが 2 つ以上あり、選ばなかったほう。選んだほうは、ふつう `files` にある。
    /// 濁点の書き方だけが違えば、`files` と同じパスになる。
    pub clashing: Vec<String>,
    /// 前に書きかけたまま残った、このアプリのファイル。
    pub(super) left_over: Vec<PathBuf>,
}

/// 見つけたファイル。中はまだ見ていない。
#[derive(Debug, Clone, PartialEq)]
struct Found {
    path: String,
    file: PathBuf,
    is_link: bool,
}

enum Looked {
    File(Local),
    TooLarge,
    Unknown,
    /// 見つけた後に消えた。
    Gone,
}

/// `unknown` は、読めなかったフォルダかファイルの相対パス。フォルダ自体を読めなければ Err。
pub fn scan(folder: &Path, record: &Record) -> io::Result<Scan> {
    let root = fs::canonicalize(folder)?;
    let before = fs::metadata(folder)?;
    let now = SystemTime::now();
    let mut scan = Scan::default();
    let mut same_key: BTreeMap<String, Vec<Found>> = BTreeMap::new();
    let mut folders = vec![(folder.to_owned(), String::new())];
    while let Some((at, parent)) = folders.pop() {
        // 途中までしか読めなかった一覧は使わない
        let entries = match fs::read_dir(&at).and_then(Iterator::collect::<io::Result<Vec<_>>>) {
            Ok(entries) => entries,
            Err(e) if parent.is_empty() => return Err(e),
            Err(_) => {
                if !is_gone(&at) {
                    scan.unknown.push(parent);
                }
                continue;
            }
        };
        let (mut here, mut evicted) = (BTreeSet::new(), vec![]);
        for entry in entries {
            let (name, file) = (entry.file_name(), entry.path());
            if name.as_encoded_bytes().starts_with(b".") {
                if is_beside(&name) {
                    scan.left_over.push(file);
                }
                evicted.extend(evicted_name(&name).map(|name| path_in(&parent, OsStr::new(&name)).0));
                continue;
            }
            let (path, usable) = path_in(&parent, &name);
            here.insert(key(&path));
            let syncs = Kind::of(&path).is_some();
            let Ok(kind) = entry.file_type() else {
                if !is_gone(&file) {
                    scan.unknown.push(path);
                }
                continue;
            };
            let is_link = kind.is_symlink();
            if kind.is_dir() && usable {
                folders.push((file, path));
            } else if syncs && usable {
                same_key.entry(key(&path)).or_default().push(Found { path, file, is_link });
            } else if syncs || kind.is_dir() || is_link && !fs::metadata(&file).is_ok_and(|m| !m.is_dir()) {
                // 開けないリンクは、つながっていないフォルダかもしれない
                scan.unknown.push(path);
            }
        }
        // 本物も並んでいれば、そちらを使う
        scan.unknown.extend(evicted.into_iter().filter(|path| !here.contains(&key(path))));
    }
    for (key, mut same) in same_key {
        let entry = record.files.get(&key);
        put_chosen_first(&mut same, folder, entry.map(|e| e.path.as_str()));
        let mut same = same.into_iter();
        let Some(chosen) = same.next() else { continue };
        scan.clashing.extend(same.map(|other| other.path));
        let path = chosen.path.clone();
        match look(chosen, &root, entry, now) {
            Looked::File(local) => drop(scan.files.insert(key, local)),
            Looked::TooLarge => scan.too_large.push(path),
            Looked::Unknown => scan.unknown.push(path),
            Looked::Gone => {}
        }
    }
    keep_missed(&mut scan, folder, record);
    for list in [&mut scan.unknown, &mut scan.too_large, &mut scan.clashing] {
        list.sort_unstable();
    }
    // 調べている間にディスクが外れると、残りがすべて消えたように見える
    if !is_same_folder(&before, &fs::metadata(folder)?) {
        return Err(ErrorKind::NotFound.into());
    }
    Ok(scan)
}

/// 記録にあって、どの一覧にもないファイルを、名前でもう一度確かめる。
/// 調べている間に置き換えられたファイルは、一覧に出ないことがある。
fn keep_missed(scan: &mut Scan, folder: &Path, record: &Record) {
    let lists = [&scan.unknown, &scan.too_large, &scan.clashing];
    let there: BTreeSet<String> = lists.into_iter().flatten().map(|path| key(path)).collect();
    let is_below = |path: &str| path.match_indices('/').any(|(at, _)| there.contains(&path[..at]));
    let mut listings = Listings::default();
    for (key, entry) in &record.files {
        let is_listed = scan.files.contains_key(key) || there.contains(key) || is_below(key);
        if !is_listed && !listings.is_gone(folder, &entry.path) {
            scan.unknown.push(entry.path.clone());
        }
    }
}

/// ディスクが外れて、つなぐ場所だけの空のフォルダに変わっていないか。
#[cfg(unix)]
pub(super) fn is_same_folder(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    (before.dev(), before.ino()) == (after.dev(), after.ino())
}

/// 番号は調べられないので、作られた日時で見分ける。
#[cfg(not(unix))]
pub(super) fn is_same_folder(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    before.created().ok() == after.created().ok()
}

/// もうないと、はっきり分かるか。リンクの先ではなく、その名前そのものを見る。iCloud の目印があれば、まだある。
pub(super) fn is_gone(file: &Path) -> bool {
    let mut mark = OsString::from(".");
    mark.push(file.file_name().unwrap_or_default());
    mark.push(EVICTED);
    // 目印の名前は長すぎることがあるので、どんな失敗でも、ないとみなす
    fs::symlink_metadata(file).is_err_and(|e| e.kind() == ErrorKind::NotFound)
        && fs::symlink_metadata(file.with_file_name(mark)).is_err()
}

/// フォルダの一覧。同じフォルダを何度も読まないよう、続けて確かめる間だけ取っておく。
#[derive(Default)]
pub(super) struct Listings(BTreeMap<PathBuf, Listing>);

/// NFC にした名前と、ディスクの上の名前。読めなかったフォルダは None。
type Listing = Option<BTreeMap<String, Vec<OsString>>>;

impl Listings {
    /// `folder` の中の、記録にある `path` のファイルが、もうないと、はっきり分かるか。
    /// 記録のパスは NFC なので、濁点の書き方を区別するディスクでは、違う書き方のフォルダやファイルも探す。
    /// 記録のとおりの名前は、一覧を取った後に戻ったものも見つかるよう、呼ぶたびにディスクで確かめる。
    pub(super) fn is_gone(&mut self, folder: &Path, path: &str) -> bool {
        let is_gone = is_gone(&folder.join(path));
        if path.is_ascii() || !is_gone {
            return is_gone;
        }
        let (name, rest) = path.split_once('/').map_or((path, None), |(name, rest)| (name, Some(rest)));
        let Some(names) = self.names(folder) else { return false };
        let found = names.get(name).cloned().unwrap_or_default();
        !found.into_iter().any(|found| rest.is_none_or(|rest| !self.is_gone(&folder.join(found), rest)))
    }

    fn names(&mut self, folder: &Path) -> &Listing {
        self.0.entry(folder.to_owned()).or_insert_with(|| {
            let found = match names_in(folder) {
                Ok(found) => found,
                Err(e) if e.kind() == ErrorKind::NotFound => vec![],
                Err(_) => return None,
            };
            let mut names: BTreeMap<_, Vec<_>> = BTreeMap::new();
            found.into_iter().for_each(|(name, shown)| names.entry(shown).or_default().push(name));
            Some(names)
        })
    }
}

/// iCloud が中身を手元から外し、`.名前.icloud` という目印に置き換えたものの、元の名前。
fn evicted_name(name: &OsStr) -> Option<String> {
    let name = name.to_string_lossy();
    let name = name.strip_prefix('.')?.strip_suffix(EVICTED)?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// 選んだファイルを読む。`root` は、リンクを含まない形のフォルダのパス。
fn look(found: Found, root: &Path, entry: Option<&Entry>, now: SystemTime) -> Looked {
    let failed = |file: &Path| if is_gone(file) { Looked::Gone } else { Looked::Unknown };
    let Found { path, file, is_link } = found;
    let Some(kind) = Kind::of(&path) else { return Looked::Unknown };
    let Ok(meta) = fs::metadata(&file) else { return failed(&file) };
    if !meta.is_file() || is_link && !fs::canonicalize(&file).is_ok_and(|to| to.starts_with(root)) {
        return Looked::Unknown;
    }
    let most = if kind == Kind::Note { MAX_NOTE_BYTES } else { MAX_IMAGE_BYTES };
    if meta.len() > most {
        return Looked::TooLarge;
    }
    let stamp = Stamp::settled(&meta, now);
    if let Some(entry) = entry.filter(|e| stamp.is_some() && e.stamp == stamp) {
        let hash = entry.hash.clone();
        return Looked::File(Local { path, file, stamp, hash, size: meta.len(), kind });
    }
    let mut body = Vec::new();
    // 調べた後に大きくなっても、上限より多くは読まない
    let read = fs::File::open(&file).and_then(|opened| opened.take(most + 1).read_to_end(&mut body));
    if read.is_err() {
        return failed(&file);
    }
    let size = body.len() as u64;
    if size > most {
        return Looked::TooLarge;
    }
    Looked::File(Local { path, file, stamp, hash: hex_lower(&sha256(&body)), size, kind })
}

/// `parent` の中の `name` の相対パスと、サーバーが受け取る名前か。
fn path_in(parent: &str, name: &OsStr) -> (String, bool) {
    let text = name.to_string_lossy();
    let path = if parent.is_empty() { text.into_owned() } else { format!("{parent}/{text}") };
    let path = rune_unicode::to_nfc(&path).into_owned();
    let usable = name.to_str().is_some() && is_safe(&path);
    (path, usable)
}

/// `file` に書くと、`scan` が集めるメモの中身が変わるか。`size` は、今の中身の大きさ。
/// リンクなら、先のファイルがフォルダの中にあり、どちらかの名前で集めるもの。
pub(crate) fn is_synced_note(folder: &Path, file: &Path, size: u64) -> bool {
    let is_collected = |root: &Path, file: &Path| {
        let Ok(inside) = file.strip_prefix(root) else { return false };
        let (path, usable) = inside.iter().fold((String::new(), true), |(parent, all_usable), name| {
            let (path, usable) = path_in(&parent, name);
            (path, all_usable && usable)
        });
        usable && Kind::of(&path) == Some(Kind::Note)
    };
    let (Ok(root), Ok(to)) = (fs::canonicalize(folder), fs::canonicalize(file)) else { return false };
    let named = || Some(fs::canonicalize(file.parent()?).ok()?.join(file.file_name()?));
    size <= MAX_NOTE_BYTES
        && to.starts_with(&root)
        && (is_collected(&root, &to) || named().is_some_and(|file| is_collected(&root, &file)))
}

/// 同じ `key` のファイルを、選ぶものが先頭になるよう並べる。記録と同じパス、なければバイト順で最初のもの。
/// パスまで同じなら（濁点の書き方だけが違う）、NFC の名前のもの。
fn put_chosen_first(same: &mut [Found], folder: &Path, recorded: Option<&str>) {
    same.sort_by_cached_key(|found| {
        let renamed = found.file != folder.join(&found.path);
        (recorded != Some(&*found.path), found.path.clone(), renamed, found.file.clone())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    const WRONG: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    fn folder(files: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let file = dir.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        dir
    }

    /// ずっと前に書いたことにする。
    fn make_old(file: &Path) {
        set_time(file, SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000));
    }

    fn set_time(file: &Path, time: SystemTime) {
        fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
    }

    fn empty() -> Record {
        Record::new(String::new(), Path::new(""))
    }

    /// 今の様子を覚えた記録。`hash` はわざと違うものにし、読んだかどうかを見分ける。
    fn remember(scan: &Scan) -> Record {
        let entry =
            |l: &Local| Entry { path: l.path.clone(), seq: 1, hash: WRONG.into(), stamp: l.stamp.clone() };
        Record { files: scan.files.iter().map(|(k, l)| (k.clone(), entry(l))).collect(), ..empty() }
    }

    fn paths(scan: &Scan) -> Vec<&str> {
        scan.files.values().map(|l| l.path.as_str()).collect()
    }

    /// `scan` が集めるメモと、同じ範囲になる。
    #[test]
    fn a_synced_note_is_one_that_is_collected() {
        let dir = folder(&[
            ("in/a.md", "a"),
            ("in/sub/が b.MD", "b"),
            ("in/t.txt", "t"),
            ("in/p.png", "p"),
            ("in/.hidden.md", "h"),
            ("in/.git/g.md", "g"),
            ("out/o.md", "o"),
        ]);
        let notes = dir.path().join("in");
        fs::write(notes.join("large.md"), vec![b'a'; MAX_NOTE_BYTES as usize + 1]).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(notes.join("t.txt"), notes.join("to text.md")).unwrap();
            symlink(dir.path().join("out/o.md"), notes.join("to outside.md")).unwrap();
            symlink(dir.path().join("out"), notes.join("linked")).unwrap();
        }
        let scan = scan(&notes, &empty()).unwrap();
        let is_synced =
            |file: &Path| is_synced_note(&notes, file, fs::metadata(file).map_or(0, |meta| meta.len()));
        let mut count = 0;
        for name in [
            "a.md",
            "sub/が b.MD",
            "t.txt",
            "p.png",
            ".hidden.md",
            ".git/g.md",
            "large.md",
            "to text.md",
            "to outside.md",
            "linked/o.md",
            "none.md",
        ] {
            let is_collected = scan.files.get(&key(name)).is_some_and(|local| local.kind == Kind::Note);
            assert_eq!(is_synced(&notes.join(name)), is_collected, "{name}");
            count += usize::from(is_collected);
        }
        assert_eq!(count, if cfg!(unix) { 3 } else { 2 });
        assert!(!is_synced(&dir.path().join("out/o.md")));
        // 書き方の違うパスや、外からのリンクでも、変わるのは同じメモ
        assert!(is_synced(&notes.join("sub/../a.md")));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(notes.join("a.md"), dir.path().join("to a.txt")).unwrap();
            assert!(is_synced(&dir.path().join("to a.txt")));
        }
    }

    #[test]
    fn one_key_for_every_way_to_write_a_name() {
        assert_eq!(key("か\u{3099}.MD"), key("が.md"));
        assert_eq!(key("Daily/É.md"), "daily/é.md");
        // JavaScript の toLowerCase と同じ。語の終わりの Σ だけが ς になる
        assert_eq!(key("ΟΔΟΣ.md"), "οδοσ.md");
        assert_eq!(key("ΟΔΟΣ/İ.md"), "οδος/i\u{307}.md");
        assert_ne!(key("a.md"), key("b.md"));
    }

    #[test]
    fn finds_notes_and_pictures() {
        let dir = folder(&[
            ("a.md", "one"),
            ("daily/a.md", ""),
            ("daily/深い/b.Md", "b"),
            ("a.PNG", "p"),
            ("a.txt", "x"),
            ("md", "x"),
            (".obsidian/a.md", "x"),
            ("daily/.a.md", "x"),
        ]);
        let scan = scan(dir.path(), &empty()).unwrap();
        assert_eq!(paths(&scan), ["a.md", "a.PNG", "daily/a.md", "daily/深い/b.Md"]);
        assert_eq!([&scan.unknown, &scan.too_large, &scan.clashing], [&[] as &[String]; 3]);
        let a = &scan.files["a.md"];
        assert_eq!((a.hash.as_str(), a.size, a.kind), (&*hex_lower(&sha256(b"one")), 3, Kind::Note));
        assert_eq!(a.file, dir.path().join("a.md"));
        assert_eq!(scan.files["a.png"].kind, Kind::Image);
        assert!(super::scan(&dir.path().join("none"), &empty()).is_err());
        assert!(super::scan(&dir.path().join("a.md"), &empty()).is_err());
    }

    #[test]
    fn keeps_the_name_on_disk_beside_the_nfc_path() {
        let dir = folder(&[("ほ\u{309a}/か\u{3099}.md", "")]);
        let scan = scan(dir.path(), &empty()).unwrap();
        let local = &scan.files["ぽ/が.md"];
        assert_eq!(local.path, "ぽ/が.md");
        assert_eq!(local.file, dir.path().join("ほ\u{309a}").join("か\u{3099}.md"));
        // 一覧に出なくても、記録の NFC のパスで見つかる
        let mut listings = Listings::default();
        let is_there =
            ["ぽ/が.md", "ぽ/か.md", "ぽ/a.md", "ほ/が.md"].map(|path| !listings.is_gone(dir.path(), path));
        assert_eq!(is_there, [true, false, false, false]);
        // 一覧を取った後に戻したファイルも見つかる
        fs::write(dir.path().join("ほ\u{309a}/か.md"), "").unwrap();
        fs::write(dir.path().join("が.md"), "").unwrap();
        assert!(["ぽ/か.md", "が.md"].iter().all(|path| !listings.is_gone(dir.path(), path)));
    }

    #[test]
    fn lists_files_the_server_would_refuse_for_their_size() {
        let dir = folder(&[]);
        for (name, len) in [
            ("max.md", MAX_NOTE_BYTES),
            ("over.md", MAX_NOTE_BYTES + 1),
            ("max.png", MAX_IMAGE_BYTES),
            ("over.png", MAX_IMAGE_BYTES + 1),
        ] {
            fs::File::create(dir.path().join(name)).unwrap().set_len(len).unwrap();
        }
        let scan = scan(dir.path(), &empty()).unwrap();
        assert_eq!(paths(&scan), ["max.md", "max.png"]);
        assert_eq!(scan.too_large, ["over.md", "over.png"]);
    }

    #[test]
    fn does_not_read_a_file_that_has_not_changed() {
        let dir = folder(&[("a.md", "one"), ("b.md", "two")]);
        make_old(&dir.path().join("a.md"));
        make_old(&dir.path().join("b.md"));
        let mut record = remember(&scan(dir.path(), &empty()).unwrap());
        record.files.get_mut("b.md").unwrap().stamp = None;
        let again = scan(dir.path(), &record).unwrap();
        assert_eq!((again.files["a.md"].hash.as_str(), again.files["a.md"].size), (WRONG, 3));
        assert_eq!(again.files["b.md"].hash, hex_lower(&sha256(b"two")));

        fs::write(dir.path().join("a.md"), "three").unwrap();
        let changed = scan(dir.path(), &record).unwrap();
        assert_eq!(changed.files["a.md"].hash, hex_lower(&sha256(b"three")));
        assert_ne!(changed.files["a.md"].stamp, record.files["a.md"].stamp);
    }

    #[test]
    fn a_file_written_just_now_is_read_again() {
        let dir = folder(&[("new.md", "one"), ("future.md", "one"), ("old.md", "one")]);
        make_old(&dir.path().join("old.md"));
        set_time(&dir.path().join("future.md"), SystemTime::now() + Duration::from_secs(86_400));
        let first = scan(dir.path(), &empty()).unwrap();
        let has_stamp = |name: &str| first.files[name].stamp.is_some();
        assert_eq!(["new.md", "future.md", "old.md"].map(has_stamp), [false, false, true]);

        let again = scan(dir.path(), &remember(&first)).unwrap();
        let read = |name: &str| again.files[name].hash == hex_lower(&sha256(b"one"));
        assert_eq!(["new.md", "future.md", "old.md"].map(read), [true, true, false]);
    }

    #[test]
    fn a_note_evicted_by_icloud_is_unknown() {
        let dir = folder(&[
            (".gone.md.icloud", ""),
            (".photos.icloud", ""),
            ("daily/.か\u{3099}.md.icloud", ""),
            (".both.md.icloud", ""),
            ("both.md", "text"),
            (".full.icloud", ""),
            ("full/a.md", ""),
            (".icloud", ""),
            ("..icloud", ""),
            (".other.md", ""),
        ]);
        let scan = scan(dir.path(), &empty()).unwrap();
        assert_eq!(paths(&scan), ["both.md", "full/a.md"]);
        assert_eq!(scan.unknown, ["daily/が.md", "gone.md", "photos"]);
    }

    #[test]
    fn a_note_evicted_after_the_listing_is_unknown() {
        let dir = folder(&[(".a.md.icloud", "")]);
        let found = Found { path: "a.md".into(), file: dir.path().join("a.md"), is_link: false };
        assert!(matches!(look(found, dir.path(), None, SystemTime::now()), Looked::Unknown));
    }

    #[test]
    fn looks_again_for_files_the_listing_missed() {
        let dir =
            folder(&[("missed.md", ""), ("Case.md", ""), ("big.md", ""), ("two.md", ""), ("sub/a.md", "")]);
        let entry =
            |path: &str| (key(path), Entry { path: path.into(), seq: 1, hash: WRONG.into(), stamp: None });
        let recorded = ["missed.md", "gone.md", "none/a.md", "case.md", "big.md", "two.md", "Sub/a.md"];
        let record = Record { files: recorded.into_iter().map(entry).collect(), ..empty() };
        let mut found = scan(dir.path(), &empty()).unwrap();
        // 名前の大文字と小文字だけを変えたファイルは、`files` にある
        found.files.retain(|key, _| key == "case.md");
        found.unknown.push("sub".into());
        found.too_large.push("big.md".into());
        found.clashing.push("Two.md".into());
        keep_missed(&mut found, dir.path(), &record);
        assert_eq!(found.unknown, ["sub", "missed.md"]);

        // 目印にすると長すぎる名前でも、消えたと分かる
        let long = format!("{}.md", "a".repeat(250));
        let record_of_long = Record { files: [entry(&long)].into(), ..empty() };
        assert_eq!(scan(dir.path(), &record_of_long).unwrap().unknown, [""; 0]);

        // 実際に調べても、消えたものと名前を変えたものは `unknown` に入らない
        let found = scan(dir.path(), &record).unwrap();
        assert_eq!(found.unknown, [""; 0]);
        assert_eq!(found.files["case.md"].path, "Case.md");
    }

    #[cfg(unix)]
    #[test]
    fn reads_a_changed_file_even_if_its_time_was_put_back() {
        use std::os::unix::fs::MetadataExt as _;
        let dir = folder(&[("a.md", "one")]);
        let file = dir.path().join("a.md");
        let changed = || fs::metadata(&file).map(|m| (m.ctime(), m.ctime_nsec())).unwrap();
        make_old(&file);
        let before = changed();
        let record = remember(&scan(dir.path(), &empty()).unwrap());
        // 属性の変わった時刻の刻みが粗くても、違いが出るまで書く
        for _ in 0..100_000 {
            fs::write(&file, "two").unwrap();
            make_old(&file);
            if changed() != before {
                break;
            }
        }
        let local = scan(dir.path(), &record).unwrap().files.remove("a.md").unwrap();
        let known = record.files["a.md"].stamp.as_ref().unwrap();
        let now = local.stamp.unwrap();
        assert_eq!((now.modified, now.len), (known.modified, known.len));
        assert_eq!(local.hash, hex_lower(&sha256(b"two")));
    }

    #[test]
    fn chooses_the_recorded_name_among_clashing_files() {
        let root = Path::new("root");
        let found =
            |path: &str, name: &str| Found { path: path.into(), file: root.join(name), is_link: false };
        let first = |recorded: Option<&str>, names: &[(&str, &str)]| {
            let mut same: Vec<_> = names.iter().map(|(path, name)| found(path, name)).collect();
            put_chosen_first(&mut same, root, recorded);
            let forward = same.clone();
            // 見つけた順では変わらない
            same.reverse();
            put_chosen_first(&mut same, root, recorded);
            assert_eq!(same, forward);
            forward[0].file.strip_prefix(root).unwrap().to_str().unwrap().to_owned()
        };
        let names = [("a.md", "a.md"), ("A.md", "A.md"), ("a.MD", "a.MD")];
        assert_eq!(first(None, &names), "A.md");
        assert_eq!(first(Some("a.md"), &names), "a.md");
        assert_eq!(first(Some("b.md"), &names), "A.md");
        assert_eq!(first(Some("が.md"), &[("が.md", "か\u{3099}.md"), ("が.md", "が.md")]), "が.md");
    }

    #[test]
    fn lists_the_clashing_files_it_did_not_choose() {
        let dir = folder(&[("Daily/A.md", "upper"), ("daily/a.md", "lower")]);
        if fs::read_dir(dir.path()).unwrap().count() == 1 {
            return; // 大文字と小文字を区別しないディスク
        }
        let scan = scan(dir.path(), &empty()).unwrap();
        assert_eq!((paths(&scan), &*scan.clashing), (vec!["Daily/A.md"], &["daily/a.md".to_owned()][..]));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_only_inside_the_folder() {
        use std::os::unix::fs::symlink;
        let outside = folder(&[("out.md", "secret"), ("sub/b.md", "")]);
        let dir = folder(&[("real.md", "text"), ("memo.txt", "")]);
        let link = |to: &Path, name: &str| symlink(to, dir.path().join(name)).unwrap();
        link(Path::new("real.md"), "inside.md");
        link(Path::new("memo.txt"), "text");
        link(&outside.path().join("out.md"), "outside.md");
        link(&outside.path().join("sub"), "folder");
        link(&outside.path().join("none.md"), "broken.md");
        link(&outside.path().join("unmounted"), "broken-folder");
        link(Path::new("loop2.md"), "loop.md");
        link(Path::new("loop.md"), "loop2.md");
        link(Path::new("."), "self");
        let scan = scan(dir.path(), &empty()).unwrap();
        assert_eq!(paths(&scan), ["inside.md", "real.md"]);
        assert_eq!(scan.files["inside.md"].hash, scan.files["real.md"].hash);
        assert_eq!(
            scan.unknown,
            ["broken-folder", "broken.md", "folder", "loop.md", "loop2.md", "outside.md", "self"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn what_cannot_be_read_is_unknown_and_not_gone() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = folder(&[("a.md", "a"), ("shut.md", "b"), ("shut/a.md", "c"), ("names/a.md", "d")]);
        let set = |name: &str, mode| {
            fs::set_permissions(dir.path().join(name), fs::Permissions::from_mode(mode)).unwrap();
        };
        set("shut.md", 0);
        set("shut", 0);
        // 名前は見えるが、中のファイルには触れない
        set("names", 0o400);
        // root なら、何でも読める
        let is_root = fs::read(dir.path().join("shut.md")).is_ok();
        let result = scan(dir.path(), &empty());
        set("shut", 0o700);
        set("names", 0o700);
        if is_root {
            return;
        }
        let result = result.unwrap();
        assert_eq!(paths(&result), ["a.md"]);
        assert_eq!(result.unknown, ["names/a.md", "shut", "shut.md"]);

        set("", 0);
        let result = scan(dir.path(), &empty());
        set("", 0o700);
        assert!(result.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn something_else_under_the_name_of_a_note_is_unknown() {
        let dir = folder(&[]);
        let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("a.md")).unwrap();
        let scan = scan(dir.path(), &empty()).unwrap();
        assert_eq!((paths(&scan), &*scan.unknown), (vec![], &["a.md".to_owned()][..]));
    }

    #[cfg(unix)]
    #[test]
    fn names_the_server_refuses_are_unknown() {
        let dir = folder(&[("a\\b.md", ""), ("t\tb.png", ""), ("d\\e/a.md", ""), ("x\\y.txt", "")]);
        let scan = scan(dir.path(), &empty()).unwrap();
        assert_eq!(paths(&scan), [""; 0]);
        assert_eq!(scan.unknown, ["a\\b.md", "d\\e", "t\tb.png"]);
    }

    #[test]
    fn a_name_that_is_not_text_is_never_usable() {
        #[cfg(unix)]
        let name = std::os::unix::ffi::OsStringExt::from_vec(b"a\xff.md".to_vec());
        #[cfg(windows)]
        let name = std::os::windows::ffi::OsStringExt::from_wide(&[0x61, 0xd800, 0x2e, 0x6d, 0x64]);
        let name: std::ffi::OsString = name;
        let (path, usable) = path_in("daily", &name);
        assert!(path.starts_with("daily/a\u{fffd}") && path.ends_with(".md") && !usable, "{path}");
        assert_eq!(path_in("", OsStr::new("か\u{3099}.md")), ("が.md".to_owned(), true));
    }

    #[test]
    fn notices_that_the_folder_was_swapped() {
        let (dir, other) = (folder(&[]), folder(&[]));
        let before = fs::metadata(dir.path()).unwrap();
        fs::write(dir.path().join("a.md"), "a").unwrap();
        assert!(is_same_folder(&before, &fs::metadata(dir.path()).unwrap()));
        #[cfg(unix)]
        assert!(!is_same_folder(&before, &fs::metadata(other.path()).unwrap()));
        #[cfg(not(unix))]
        drop(other);
    }

    #[test]
    fn a_file_that_vanished_after_the_listing_is_absent() {
        let dir = folder(&[]);
        let found = Found { path: "a.md".into(), file: dir.path().join("a.md"), is_link: false };
        assert!(matches!(look(found, dir.path(), None, SystemTime::now()), Looked::Gone));
    }
}
