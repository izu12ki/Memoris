//! 新しいメモ、デイリーノート、一覧に出す題名、最近開いたファイル、ピン留め。
use super::document::{Document, OpenError, fit_name, replace, writing};
use super::names::{Listing, name_key, path_for, stem_for};
use jiff::civil::Date;
use std::fs;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

const MOST_RECENT: usize = 20;
/// 新しいメモの見出しの記号。
pub const HEADING: &str = "# ";

/// 題名を名前にし、見出しにしたメモ。何か書かれるまでファイルは作らない。
pub fn new_note(folder: &Path, title: &str) -> Document {
    let text = format!("{HEADING}{title}");
    let mut doc = Document::unsaved(new_path(folder, title), text.clone());
    doc.starter = text;
    doc
}

/// 題名を決めて作るメモ。続けて本文を書けるように、改行まで入れておく。
pub fn named_note(folder: &Path, title: &str) -> Document {
    Document::unsaved(new_path(folder, title), format!("{HEADING}{title}\n"))
}

/// フォルダを調べられなくても、書き始められるようにする。そのときは番号を確かめずに決める。
/// 同じ名前のファイルがあっても、保存が中身を読んでから書くので、置き換えない。
fn new_path(folder: &Path, title: &str) -> PathBuf {
    path_for(folder, title, None).ok().flatten().unwrap_or_else(|| {
        // 呼ぶ側は空の題名を渡さない
        let stem = stem_for(title).unwrap_or_else(|| "-".to_owned());
        folder.join(fit_name(&stem, ".md"))
    })
}

/// `name` に、`taken` の題名ともフォルダの中の名前とも重ならない最小の番号を付ける。
/// `now` は今のファイルで、重なりに数えない。
pub fn untitled<'a>(
    folder: &Path,
    name: &str,
    taken: impl Iterator<Item = &'a str> + Clone,
    now: Option<&Path>,
) -> String {
    // 調べられないときは一覧の題名だけで決め、失敗は保存が知らせる
    let listing = Listing::read(folder, now).ok();
    let is_free = |title: &String| {
        let key = name_key(title);
        taken.clone().all(|t| name_key(t) != key)
            && listing
                .as_ref()
                .zip(stem_for(title))
                .is_none_or(|(listing, stem)| listing.is_free(&fit_name(&stem, ".md")).unwrap_or(true))
    };
    (1..).map(|n| format!("{name} {n}")).find(is_free).unwrap()
}

/// その日のノートに、初めから入れておく本文。
pub(crate) fn daily_start(date: Date) -> String {
    format!("# {date}\n\n")
}

/// その日のノート。なければ日付の見出しを入れて作る。
pub fn daily_note(folder: &Path, daily: &str, date: Date) -> Result<Document, OpenError> {
    let path = folder.join(daily).join(format!("{date}.md"));
    let create = || -> io::Result<()> {
        fs::create_dir_all(folder.join(daily))?;
        // 作ってから書き終えるまでに、同期が同じ日のノートを置かないようにする
        let _writing = writing();
        match fs::File::create_new(&path) {
            Ok(mut file) => file.write_all(daily_start(date).as_bytes()),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    };
    create().map_err(OpenError::Io)?;
    Document::open(&path)
}

/// 一覧に出す題名。1 行目の文章で、なければファイル名。
pub fn title(path: &Path) -> String {
    let head = head(path);
    let valid = std::str::from_utf8(&head).map_or_else(|e| e.valid_up_to(), str::len);
    title_of(std::str::from_utf8(&head[..valid]).unwrap_or_default(), path)
}

/// `head` が読むバイト数。
pub(super) const HEAD: usize = 4096;

/// ファイルの先頭。大きなファイルでも一覧がすぐ出るよう、題名のありそうなところだけ読む。
pub(super) fn head(path: &Path) -> Vec<u8> {
    let mut head = Vec::new();
    if let Ok(file) = fs::File::open(path) {
        let _ = file.take(HEAD as u64).read_to_end(&mut head);
    }
    head
}

/// ファイルを読まずに出せる題名。
pub fn name(path: &Path) -> String {
    title_of("", path)
}

/// `text` は本文か、その先頭の部分。
pub(super) fn title_of(text: &str, path: &Path) -> String {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text.lines().map(str::trim);
    if text.starts_with("---\n") || text.starts_with("---\r\n") {
        lines.next();
        lines.find(|l| *l == "---");
    }
    match lines.map(|l| l.trim_start_matches('#').trim()).find(|l| !l.is_empty()) {
        Some(line) => line.to_owned(),
        None => path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
    }
}

/// 最近開いたか、ほかの端末から届いたメモの絶対パス。1 行に 1 つ保存する。
#[derive(Debug)]
pub struct Recent {
    /// `hand_over` した後は None で、もう書かない。
    file: Option<PathBuf>,
    entries: Vec<PathBuf>,
}

impl Recent {
    pub fn load(file: PathBuf) -> Recent {
        let mut entries = read_paths(&file).unwrap_or_default();
        entries.truncate(MOST_RECENT);
        Recent { file: Some(file), entries }
    }
    pub fn touch(&mut self, note: &Path) -> io::Result<()> {
        self.entries.retain(|e| e != note);
        self.entries.insert(0, note.to_owned());
        self.entries.truncate(MOST_RECENT);
        self.write()
    }
    /// ほかの端末で作ったり直したりしたメモを、更新日時の順に差し込む。前からある行の並びは変えない。
    /// `open` は開いているメモで、それより上には入れない。次の起動で、別のメモが開かないようにするため。
    pub fn arrive(&mut self, notes: &[PathBuf], open: Option<&Path>) -> io::Result<()> {
        let time = |file: &Path| fs::metadata(file).and_then(|m| m.modified()).ok();
        let notes = notes.iter().filter(|note| Some(note.as_path()) != open);
        let mut notes: Vec<_> = notes.filter_map(|note| Some((time(note)?, note))).collect();
        notes.sort_by(|a, b| b.cmp(a));
        notes.truncate(MOST_RECENT);
        let mut times: Vec<_> = self.entries.iter().map(|e| time(e)).collect();
        let before = self.entries.clone();
        for (at, note) in notes {
            let top = self.entries.iter().position(|e| Some(e.as_path()) == open).map_or(0, |i| i + 1);
            let older = times.iter().skip(top).position(|t| t.is_none_or(|t| t < at));
            let to = older.map_or(self.entries.len(), |i| top + i);
            if let Some(from) = self.entries.iter().position(|e| e == note) {
                // 前に開いた順で、もう上にある
                if from <= to {
                    continue;
                }
                self.entries.remove(from);
                times.remove(from);
            }
            self.entries.insert(to, note.clone());
            times.insert(to, Some(at));
        }
        self.entries.truncate(MOST_RECENT);
        if self.entries == before { Ok(()) } else { self.write() }
    }
    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }
    /// `old` の名前が `new` に変わった。順は変えない。`new` がもうあれば、上にあるほうの行に残す。
    pub fn rename(&mut self, old: &Path, new: &Path) -> io::Result<()> {
        self.rename_all(&[(old.to_owned(), new.to_owned())])
    }
    /// `(前, 今)` を順に当てはめる。書くのは、最後に 1 度だけ。
    pub fn rename_all(&mut self, moves: &[(PathBuf, PathBuf)]) -> io::Result<()> {
        let mut has_changed = false;
        for (old, new) in moves {
            if old == new || !self.entries.contains(old) {
                continue;
            }
            let is_either = |e: &PathBuf| e == old || e == new;
            let top = self.entries.iter().position(is_either).unwrap_or(0);
            self.entries.retain(|e| !is_either(e));
            self.entries.insert(top, new.clone());
            has_changed = true;
        }
        if has_changed { self.write() } else { Ok(()) }
    }
    /// 記録を書く役を渡す。この後、自分は覚えるだけで、ファイルには書かない。
    pub(crate) fn hand_over(&mut self) -> Recent {
        Recent { file: self.file.take(), entries: self.entries.clone() }
    }
    fn write(&self) -> io::Result<()> {
        self.file.as_ref().map_or(Ok(()), |file| write_paths(file, &self.entries))
    }
    /// なくなったファイルを外す。`open` は、開いている間は残す。
    pub fn prune(&mut self, open: Option<&Path>) {
        self.entries.retain(|e| Some(e.as_path()) == open || e.is_file());
    }
}

/// ピン留めしたメモの絶対パス。留めた順。なくなったファイルも、戻ったときのために残す。
#[derive(Debug)]
pub struct Pins {
    /// `hand_over` した後は None で、もう書かない。
    file: Option<PathBuf>,
    /// 記録を読めたか。読めないまま書くと、前のピンを失う。
    loaded: bool,
    entries: Vec<PathBuf>,
}

impl Pins {
    pub fn load(file: PathBuf) -> Pins {
        let read = read_paths(&file);
        Pins { loaded: read.is_ok(), entries: read.unwrap_or_default(), file: Some(file) }
    }
    /// 留める、または外す。書けなければ何も変えない。
    pub fn toggle(&mut self, note: &Path) -> io::Result<()> {
        let old = match &self.file {
            Some(file) if !self.loaded => read_paths(file)?,
            _ => self.entries.clone(),
        };
        let mut entries = old.clone();
        entries.retain(|e| e != note);
        if entries.len() == old.len() {
            entries.push(note.to_owned());
        }
        if let Some(file) = &self.file {
            write_paths(file, &entries)?;
        }
        self.entries = entries;
        self.loaded = true;
        Ok(())
    }
    /// `old` の名前が `new` に変わった。
    pub fn rename(&mut self, old: &Path, new: &Path) -> io::Result<()> {
        self.rename_all(&[(old.to_owned(), new.to_owned())])
    }
    /// `(前, 今)` を順に当てはめる。書くのは、最後に 1 度だけ。
    pub fn rename_all(&mut self, moves: &[(PathBuf, PathBuf)]) -> io::Result<()> {
        let mut has_changed = false;
        for (old, new) in moves {
            if old == new || !self.contains(old) {
                continue;
            }
            self.entries.retain(|e| e != new);
            self.entries.iter_mut().filter(|e| *e == old).for_each(|e| e.clone_from(new));
            has_changed = true;
        }
        if !has_changed {
            return Ok(());
        }
        self.file.as_ref().map_or(Ok(()), |file| write_paths(file, &self.entries))
    }
    /// 記録を書く役を渡す。この後、自分は覚えるだけで、ファイルには書かない。
    pub(crate) fn hand_over(&mut self) -> Pins {
        Pins { file: self.file.take(), loaded: self.loaded, entries: self.entries.clone() }
    }
    pub fn contains(&self, note: &Path) -> bool {
        self.entries.iter().any(|e| e == note)
    }
    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }
}

pub(crate) fn read_paths(file: &Path) -> io::Result<Vec<PathBuf>> {
    let text = match fs::read_to_string(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        read => read?,
    };
    Ok(text.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect())
}

pub(crate) fn write_paths(file: &Path, paths: &[PathBuf]) -> io::Result<()> {
    let text: String = paths.iter().map(|p| format!("{}\n", p.display())).collect();
    fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
    replace(file, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::store::SaveOutcome;

    fn day(d: i8) -> Date {
        Date::constant(2026, 12, d)
    }

    #[test]
    fn new_note_is_named_by_its_title_and_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let doc = new_note(dir.path(), "無題 1");
        assert_eq!(doc.path, dir.path().join("無題 1.md"));
        assert_eq!(doc.text, "# 無題 1");
        assert!(!doc.is_dirty(), "見出しだけでは保存しない");
        assert!(!doc.path.exists());
        fs::write(&doc.path, "").unwrap();
        assert_eq!(new_note(dir.path(), "無題 1").path, dir.path().join("無題 1 2.md"));
    }

    /// 作るのは失敗させず、フォルダの問題は保存が知らせる。
    #[test]
    fn a_note_is_made_even_when_the_folder_cannot_be_listed() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("ない");
        assert_eq!(new_note(&gone, "無題 1").path, gone.join("無題 1.md"));
        assert_eq!(named_note(&gone, "a/b").path, gone.join("a-b.md"));
        assert!(!gone.exists(), "フォルダは作らない");
        assert_eq!(untitled(&gone, "無題", std::iter::empty(), None), "無題 1");
    }

    /// 調べずに決めた名前にファイルがあっても、保存で置き換えない。
    #[cfg(unix)]
    #[test]
    fn an_unchecked_name_never_overwrites_a_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("notes");
        fs::create_dir(&folder).unwrap();
        let there = folder.join("題.md");
        fs::write(&there, "前からある").unwrap();
        let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        let now = day(22).at(15, 30, 45, 0);
        // 一覧は読めず、名前を指せば読み書きできる
        mode(&folder, 0o300);
        let listed = fs::read_dir(&folder).is_ok(); // root なら読める
        let mut doc = named_note(&folder, "題");
        // ファイルも読めないときは、何も書かずに失敗する
        mode(&there, 0o200);
        let unreadable = fs::read(&there).is_err();
        let blind = unreadable.then(|| doc.save(now).map(|_| ()));
        mode(&there, 0o600);
        let saved = doc.save(now);
        mode(&folder, 0o700);
        if listed {
            return;
        }
        assert_eq!(blind.map(|r| r.unwrap_err().kind()), unreadable.then_some(ErrorKind::PermissionDenied));
        let SaveOutcome::Conflict { copy } = saved.unwrap() else { panic!("控えがない") };
        assert_eq!(fs::read_to_string(&there).unwrap(), "前からある");
        assert_eq!(fs::read_to_string(copy).unwrap(), "# 題\n");
    }

    #[test]
    fn untitled_takes_the_smallest_free_number() {
        let dir = tempfile::tempdir().unwrap();
        for (taken, want) in [
            (&[][..], "無題 1"),
            (&["無題 1", "無題 3", "議事録"], "無題 2"),
            (&["無題", "無題 10", "Untitled 1"], "無題 1"),
        ] {
            assert_eq!(untitled(dir.path(), "無題", taken.iter().copied(), None), want);
        }
        // 一覧になくても、フォルダにある名前は使わない
        fs::write(dir.path().join("無題 1.md"), "").unwrap();
        assert_eq!(untitled(dir.path(), "無題", std::iter::empty(), None), "無題 2");
    }

    #[test]
    fn untitled_compares_names_as_the_file_names_are_compared() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("note 1.md"), "").unwrap();
        assert_eq!(untitled(dir.path(), "Note", ["NOTE 2"].into_iter(), None), "Note 3");
    }

    /// APFS が同じとみなす名前も避けるので、返した題名には番号が足されない。
    #[cfg(target_os = "macos")]
    #[test]
    fn untitled_avoids_names_the_disk_treats_as_taken() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("straße 1.md"), "").unwrap();
        if !dir.path().join("strasse 1.md").exists() {
            return; // 違う名前とみなすディスク
        }
        let title = untitled(dir.path(), "strasse", std::iter::empty(), None);
        assert_eq!(title, "strasse 2");
        assert_eq!(new_note(dir.path(), &title).path, dir.path().join("strasse 2.md"));
    }

    #[test]
    fn daily_note_is_created_once() {
        let dir = tempfile::tempdir().unwrap();
        let doc = daily_note(dir.path(), "daily", day(22)).unwrap();
        assert_eq!(doc.path, dir.path().join("daily").join("2026-12-22.md"));
        assert_eq!(fs::read_to_string(&doc.path).unwrap(), "# 2026-12-22\n\n");
        fs::write(&doc.path, "# 2026-12-22\n\n書いた").unwrap();
        assert_eq!(daily_note(dir.path(), "daily", day(22)).unwrap().text, "# 2026-12-22\n\n書いた");
    }

    #[test]
    fn daily_note_follows_the_given_date() {
        let dir = tempfile::tempdir().unwrap();
        daily_note(dir.path(), "日記", day(22)).unwrap();
        assert!(daily_note(dir.path(), "日記", day(23)).unwrap().path.ends_with("日記/2026-12-23.md"));
    }

    #[test]
    fn title_is_the_first_line_without_heading_marks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memo.md");
        let long = format!("{}\n", "あ".repeat(3000));
        for (text, want) in [
            ("\n## 議事録\n本文", "議事録"),
            ("ただの文", "ただの文"),
            ("", "memo"),
            ("  \n\n", "memo"),
            ("---\ntags: a\n---\n# 題\n", "題"),
            ("\u{feff}# 題", "題"),
        ] {
            fs::write(&path, text).unwrap();
            assert_eq!(title(&path), want, "{text:?}");
        }
        fs::write(&path, long).unwrap();
        assert!(title(&path).chars().all(|c| c == 'あ'), "文字の途中で切れない");
        assert_eq!(title(&dir.path().join("ない.md")), "ない");
    }

    #[test]
    fn recent_is_newest_first_unique_and_capped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cfg").join("recent.txt");
        let mut r = Recent::load(file.clone());
        let note = |n: u32| dir.path().join(format!("{n}.md"));
        for n in 0..25 {
            r.touch(&note(n)).unwrap();
        }
        r.touch(&note(10)).unwrap();
        assert_eq!(r.entries().len(), 20);
        assert_eq!(r.entries()[..3], [note(10), note(24), note(23)]);
        assert_eq!(Recent::load(file).entries(), r.entries());
    }

    #[test]
    fn arrived_notes_are_placed_by_time_below_the_open_one() {
        let dir = tempfile::tempdir().unwrap();
        let note = |name: &str, seconds: u64| {
            let path = dir.path().join(name);
            fs::write(&path, "").unwrap();
            let time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            path
        };
        let (open, a, b) = (note("open.md", 1), note("a.md", 50), note("b.md", 30));
        let file = dir.path().join("recent.txt");
        let mut r = Recent::load(file.clone());
        [&b, &a, &open].into_iter().for_each(|n| r.touch(n).unwrap());
        let (new, middle) = (note("new.md", 90), note("middle.md", 40));
        let arrived = [middle.clone(), open.clone(), new.clone(), dir.path().join("none.md")];
        r.arrive(&arrived, Some(&open)).unwrap();
        assert_eq!(r.entries(), [&open, &new, &a, &middle, &b].map(Clone::clone));
        // 直されたものは上がる。もう上にあるものは、動かさない
        note("b.md", 95);
        note("new.md", 20);
        r.arrive(&[b.clone(), new.clone()], Some(&open)).unwrap();
        assert_eq!(r.entries(), [&open, &b, &new, &a, &middle].map(Clone::clone));
        assert_eq!(Recent::load(file.clone()).entries(), r.entries());
        // たくさん届いても、何回に分かれても、新しい 20 件だけにする
        let many: Vec<_> = (0..60).map(|n| note(&format!("{n}.md"), 100 + n)).collect();
        many.chunks(25).for_each(|some| r.arrive(some, Some(&open)).unwrap());
        let newest = many.iter().rev().take(19).cloned();
        assert_eq!(r.entries(), std::iter::once(open.clone()).chain(newest).collect::<Vec<_>>());
        // 前に使っていたメモのほうが新しければ、押し出さない
        let old: Vec<_> = (0..30).map(|n| note(&format!("old{n}.md"), 2)).collect();
        let before = r.entries().to_vec();
        r.arrive(&old, Some(&open)).unwrap();
        assert_eq!(r.entries(), before);
    }

    #[test]
    fn recent_drops_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.md"), dir.path().join("b.md"));
        fs::write(&a, "").unwrap();
        let mut r = Recent::load(dir.path().join("recent.txt"));
        r.touch(&a).unwrap();
        r.touch(&b).unwrap();
        r.prune(Some(&b));
        assert_eq!(r.entries().len(), 2, "開いているメモは残す");
        r.prune(None);
        assert_eq!(r.entries(), [a]);
    }

    #[test]
    fn pins_keep_their_order_and_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cfg").join("pinned.txt");
        let [a, b, c] = ["a.md", "b.md", "c.md"].map(|n| dir.path().join(n));
        let mut pins = Pins::load(file.clone());
        for note in [&a, &b, &c, &b] {
            pins.toggle(note).unwrap();
        }
        assert_eq!(pins.entries(), [a.clone(), c]);
        assert!(pins.contains(&a) && !pins.contains(&b));
        assert_eq!(Pins::load(file).entries(), pins.entries());
    }

    #[test]
    fn a_renamed_note_keeps_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, new] = ["a.md", "b.md", "A.md"].map(|n| dir.path().join(n));
        let (mut recent, mut pins) =
            (Recent::load(dir.path().join("recent.txt")), Pins::load(dir.path().join("pinned.txt")));
        for note in [&a, &b] {
            recent.touch(note).unwrap();
            pins.toggle(note).unwrap();
        }
        recent.rename(&a, &new).unwrap();
        pins.rename(&a, &new).unwrap();
        assert_eq!(Recent::load(dir.path().join("recent.txt")).entries(), [b.clone(), new.clone()]);
        assert_eq!(Pins::load(dir.path().join("pinned.txt")).entries(), [new.clone(), b.clone()]);
        recent.rename(&a, &b).unwrap();
        assert_eq!(recent.entries(), [b, new], "ない名前では、何も変えない");
    }

    /// 新しい名前がもう一覧にあれば、最近のメモは上にあるほうの行に残す。下げると、次の起動で別のメモが開く。
    #[test]
    fn a_renamed_note_that_is_already_listed_keeps_the_higher_place() {
        let dir = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.md", "b.md", "c.md"].map(|n| dir.path().join(n));
        for (old, new, want) in [(&a, &c, [&c, &b]), (&c, &a, [&a, &b])] {
            let mut recent = Recent::load(dir.path().join("recent.txt"));
            for note in [&a, &b, &c] {
                recent.touch(note).unwrap();
            }
            recent.rename(old, new).unwrap();
            assert_eq!(recent.entries().iter().collect::<Vec<_>>(), want);
        }
        // ピン留めは、留めた行のまま
        let mut pins = Pins::load(dir.path().join("pinned.txt"));
        for note in [&a, &b, &c] {
            pins.toggle(note).unwrap();
        }
        pins.rename(&c, &a).unwrap();
        assert_eq!(pins.entries(), [b, a]);
    }

    /// 書く役を渡した後は、受け取った側だけが書く。
    #[test]
    fn lists_that_were_handed_over_are_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let [recent_file, pin_file] = ["recent.txt", "pinned.txt"].map(|n| dir.path().join(n));
        let [a, b, c, d] = ["a.md", "b.md", "c.md", "d.md"].map(|n| dir.path().join(n));
        let (mut recent, mut pins) = (Recent::load(recent_file.clone()), Pins::load(pin_file.clone()));
        recent.touch(&a).unwrap();
        pins.toggle(&a).unwrap();
        let (mut last_recent, mut last_pins) = (recent.hand_over(), pins.hand_over());
        last_recent.rename(&a, &b).unwrap();
        last_pins.rename(&a, &b).unwrap();
        recent.rename(&a, &c).unwrap();
        pins.rename(&a, &c).unwrap();
        recent.touch(&d).unwrap();
        pins.toggle(&d).unwrap();
        assert_eq!((recent.entries(), pins.entries()), (&[d.clone(), c.clone()][..], &[c, d][..]));
        assert_eq!(Recent::load(recent_file).entries(), std::slice::from_ref(&b));
        assert_eq!(Pins::load(pin_file).entries(), [b]);
    }

    #[test]
    fn pins_remember_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let (file, note) = (dir.path().join("pinned.txt"), dir.path().join("a.md"));
        fs::write(&note, "").unwrap();
        Pins::load(file.clone()).toggle(&note).unwrap();
        fs::remove_file(&note).unwrap();
        assert_eq!(Pins::load(file).entries(), [note]);
    }

    #[test]
    fn a_pin_that_cannot_be_written_is_not_shown_as_pinned() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("cfg"), "フォルダではない").unwrap();
        let mut pins = Pins::load(dir.path().join("cfg").join("pinned.txt"));
        assert!(pins.toggle(Path::new("/a.md")).is_err());
        assert!(pins.entries().is_empty());
    }

    #[test]
    fn an_unreadable_pin_file_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pinned.txt");
        fs::write(&file, b"/a.md\n/\xff.md\n").unwrap();
        assert!(Pins::load(file.clone()).toggle(Path::new("/b.md")).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"/a.md\n/\xff.md\n");
    }
}
