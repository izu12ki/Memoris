//! 同期するメモと画像を、フォルダから集める。範囲は検索と同じで、画像も入る。
//! 読めないものや迷うものを、消えたことにしない。消えたと見れば、ほかの端末からも消えるため。
use super::remote::is_safe;
use super::{Entry, Kind, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, Record};
use crate::store::Stamp;
use rune_sha::{hex_lower, sha256};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind, Read as _};
use std::path::{Path, PathBuf};

/// 大文字小文字と濁点の書き方をそろえた、同じ場所を表す名前。サーバーの `normalizePath` と `keyOf` に合わせる。
pub fn key(path: &str) -> String {
    rune_unicode::to_nfc(path).to_lowercase()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    /// フォルダからの相対パス。NFC で、区切りはどの OS でも `/`。
    pub path: String,
    /// ディスクの上の名前のままのパス。
    pub file: PathBuf,
    /// 中身を読む前のもの。読んでいる間に変わったファイルは、次に調べたときに違って見える。
    pub stamp: Stamp,
    pub hash: String,
    pub size: u64,
    pub kind: Kind,
}

/// `unknown`、`too_large`、`clashing` は、どれもディスクにある。記録にあって `files` にないだけで、
/// 消えたと数えてはいけない。その名前に書き込んでもいけない。比べるときは `key` を通す。
#[derive(Debug, Default)]
pub struct Scan {
    /// 鍵は `path` の `key`。
    pub files: BTreeMap<String, Local>,
    /// 中が分からないか、サーバーが受け取れない名前のもの。フォルダの外を指すリンクと、リンクされたフォルダも入る。
    /// フォルダなら、その下のすべてを含む。UTF-8 でない名前は、読めない文字を置き換えてある。
    pub unknown: Vec<String>,
    /// サーバーが受け取る大きさを超えるもの。
    pub too_large: Vec<String>,
    /// `key` が同じファイルが 2 つ以上あり、選ばなかったほう。
    pub clashing: Vec<String>,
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
        for entry in entries {
            let (name, file) = (entry.file_name(), entry.path());
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let (path, usable) = path_in(&parent, &name);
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
    }
    for (key, mut same) in same_key {
        let entry = record.files.get(&key);
        put_chosen_first(&mut same, folder, entry.map(|e| e.path.as_str()));
        let mut same = same.into_iter();
        let Some(chosen) = same.next() else { continue };
        scan.clashing.extend(same.map(|other| other.path));
        let path = chosen.path.clone();
        match look(chosen, &root, entry) {
            Looked::File(local) => drop(scan.files.insert(key, local)),
            Looked::TooLarge => scan.too_large.push(path),
            Looked::Unknown => scan.unknown.push(path),
            Looked::Gone => {}
        }
    }
    for list in [&mut scan.unknown, &mut scan.too_large, &mut scan.clashing] {
        list.sort_unstable();
    }
    // 調べている間にディスクが外れると、残りがすべて消えたように見える
    if !is_same_folder(&before, &fs::metadata(folder)?) {
        return Err(ErrorKind::NotFound.into());
    }
    Ok(scan)
}

/// ディスクが外れて、つなぐ場所だけの空のフォルダに変わっていないか。
#[cfg(unix)]
fn is_same_folder(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    (before.dev(), before.ino()) == (after.dev(), after.ino())
}

/// 番号は調べられないので、作られた日時で見分ける。
#[cfg(not(unix))]
fn is_same_folder(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    before.created().ok() == after.created().ok()
}

/// もうないと、はっきり分かるか。リンクの先ではなく、その名前そのものを見る。
fn is_gone(file: &Path) -> bool {
    fs::symlink_metadata(file).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// 選んだファイルを読む。`root` は、リンクを含まない形のフォルダのパス。
fn look(found: Found, root: &Path, entry: Option<&Entry>) -> Looked {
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
    let stamp = Stamp::new(&meta);
    if let Some(entry) = entry.filter(|e| e.stamp.as_ref() == Some(&stamp)) {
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

    fn empty() -> Record {
        Record { server: String::new(), folder: PathBuf::new(), since: 0, files: BTreeMap::new() }
    }

    /// 今の様子を覚えた記録。`hash` はわざと違うものにし、読んだかどうかを見分ける。
    fn remember(scan: &Scan) -> Record {
        let entry = |l: &Local| Entry {
            path: l.path.clone(),
            seq: 1,
            hash: WRONG.into(),
            stamp: Some(l.stamp.clone()),
        };
        Record { files: scan.files.iter().map(|(k, l)| (k.clone(), entry(l))).collect(), ..empty() }
    }

    fn paths(scan: &Scan) -> Vec<&str> {
        scan.files.values().map(|l| l.path.as_str()).collect()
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
        let mut record = remember(&scan(dir.path(), &empty()).unwrap());
        record.files.get_mut("b.md").unwrap().stamp = None;
        let again = scan(dir.path(), &record).unwrap();
        assert_eq!((again.files["a.md"].hash.as_str(), again.files["a.md"].size), (WRONG, 3));
        assert_eq!(again.files["b.md"].hash, hex_lower(&sha256(b"two")));

        fs::write(dir.path().join("a.md"), "three").unwrap();
        let changed = scan(dir.path(), &record).unwrap();
        assert_eq!(changed.files["a.md"].hash, hex_lower(&sha256(b"three")));
        assert_ne!(Some(&changed.files["a.md"].stamp), record.files["a.md"].stamp.as_ref());
    }

    #[cfg(unix)]
    #[test]
    fn reads_a_changed_file_even_if_its_time_was_put_back() {
        use std::time::{Duration, SystemTime};
        let dir = folder(&[("a.md", "one")]);
        let file = dir.path().join("a.md");
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let set = || fs::File::options().write(true).open(&file).unwrap().set_modified(time).unwrap();
        set();
        let record = remember(&scan(dir.path(), &empty()).unwrap());
        // 属性の変わった時刻の刻みが粗いディスクでも、違いが出るまで待つ
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&file, "two").unwrap();
        set();
        let local = scan(dir.path(), &record).unwrap().files.remove("a.md").unwrap();
        assert_eq!((local.stamp.modified, local.size), (time, 3));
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
        assert!(matches!(look(found, dir.path(), None), Looked::Gone));
    }
}
