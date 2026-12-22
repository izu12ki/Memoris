//! 新しいメモ、デイリーノート、一覧に出す題名、最近開いたファイル。
use super::document::{Document, OpenError, free_path, replace};
use chrono::{NaiveDate, NaiveDateTime};
use std::fs;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

const MOST_RECENT: usize = 20;

/// 時刻を名前にした空のメモ。何か書かれるまでファイルは作らない。
pub fn new_note(folder: &Path, now: NaiveDateTime) -> Document {
    Document::unsaved(free_path(folder, &now.format("%Y-%m-%d %H%M%S").to_string(), None), String::new())
}

/// その日のノート。なければ日付の見出しを入れて作る。
pub fn daily_note(folder: &Path, daily: &str, date: NaiveDate) -> Result<Document, OpenError> {
    let path = folder.join(daily).join(format!("{date}.md"));
    let create = || -> io::Result<()> {
        fs::create_dir_all(folder.join(daily))?;
        match fs::File::create_new(&path) {
            Ok(mut file) => write!(file, "# {date}\n\n"),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    };
    create().map_err(OpenError::Io)?;
    Document::open(&path)
}

/// 一覧に出す題名。1 行目の文章で、なければファイル名。
pub fn title(path: &Path) -> String {
    // 大きなファイルでも一覧がすぐ出るよう、先頭だけ読む。
    let mut head = Vec::new();
    if let Ok(file) = fs::File::open(path) {
        let _ = file.take(4096).read_to_end(&mut head);
    }
    let valid = std::str::from_utf8(&head).map_or_else(|e| e.valid_up_to(), str::len);
    let text = std::str::from_utf8(&head[..valid]).unwrap_or_default().trim_start_matches('\u{feff}');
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

/// 最近開いた順の絶対パス。1 行に 1 つ保存する。
#[derive(Debug)]
pub struct Recent {
    file: PathBuf,
    entries: Vec<PathBuf>,
}

impl Recent {
    pub fn load(file: PathBuf) -> Recent {
        let text = fs::read_to_string(&file).unwrap_or_default();
        let entries = text.lines().filter(|l| !l.is_empty()).map(PathBuf::from).take(MOST_RECENT).collect();
        Recent { file, entries }
    }
    pub fn touch(&mut self, note: &Path) -> io::Result<()> {
        self.entries.retain(|e| e != note);
        self.entries.insert(0, note.to_owned());
        self.entries.truncate(MOST_RECENT);
        let text: String = self.entries.iter().map(|e| format!("{}\n", e.display())).collect();
        fs::create_dir_all(self.file.parent().unwrap_or(Path::new("")))?;
        replace(&self.file, text.as_bytes())
    }
    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }
    /// なくなったファイルを外す。`open` は、開いている間は残す。
    pub fn prune(&mut self, open: Option<&Path>) {
        self.entries.retain(|e| Some(e.as_path()) == open || e.is_file());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    #[test]
    fn new_note_is_named_by_time_and_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let now = day(22).and_hms_opt(15, 30, 45).unwrap();
        let doc = new_note(dir.path(), now);
        assert_eq!(doc.path, dir.path().join("2026-12-22 153045.md"));
        assert_eq!(doc.text, "");
        assert!(!doc.path.exists());
        fs::write(&doc.path, "").unwrap();
        assert_eq!(new_note(dir.path(), now).path, dir.path().join("2026-12-22 153045-2.md"));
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
}
