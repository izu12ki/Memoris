//! 題名からファイル名を作る決まり。
use super::document::fit_name;
use crate::markdown;
use jiff::civil::DateTime;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// 題名の行の範囲（改行を除く）と、題名の文字の範囲。`markdown::body_start` と同じ行を題名とみなす。
pub struct Heading {
    pub line: Range<usize>,
    pub title: Range<usize>,
}

pub fn heading(text: &str) -> Option<Heading> {
    let start = markdown::title_line(text)?;
    let line = text[start..].split('\n').next().unwrap_or_default().trim_end_matches('\r');
    let end = start + line.len();
    // `title_line` が、空白の次に `# ` があることを確かめている
    let after = &line[line.find('#')? + 1..];
    let title = end - after.trim_start().len();
    Some(Heading { line: start..end, title: title..title + after.trim().len() })
}

/// 題名から作る、拡張子のないファイル名。空の題名なら None。
pub fn stem_for(title: &str) -> Option<String> {
    let mut stem: String = title
        .trim()
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '-' } else { c })
        .collect();
    // 先頭が `.` だと隠しファイルになり、同期もされない
    if stem.starts_with('.') {
        stem.replace_range(..1, "-");
    }
    // Windows では、終わりの `.` と空白が消える
    let trim = |c: char| c == '.' || c.is_whitespace();
    stem.truncate(stem.trim_end_matches(trim).len());
    if stem.is_empty() {
        return None;
    }
    if is_device(&stem) {
        stem.insert(0, '-');
    }
    let fitted = fit_name(&stem, ".md");
    Some(fitted.strip_suffix(".md")?.trim_end_matches(trim).to_owned())
}

/// `stem` が、`title` から作った名前か、それに番号を付けたものか。
pub fn is_named_after(stem: &str, title: &str) -> bool {
    let Some(base) = stem_for(title) else { return false };
    let name = name_key(&format!("{stem}.md"));
    name == name_key(&format!("{base}.md"))
        || stem
            .rsplit_once(' ')
            .and_then(|(_, n)| n.parse::<u32>().ok())
            .is_some_and(|n| n >= 2 && name == name_key(&fit_name(&base, &format!(" {n}.md"))))
}

/// Memoris が付けた日時（`YYYY-MM-DD HHMMSS`、`-2` など）か。
pub fn is_dated(stem: &str) -> bool {
    const FORMAT: &str = "%Y-%m-%d %H%M%S";
    let Some((date, rest)) = stem.split_at_checked("YYYY-MM-DD HHMMSS".len()) else { return false };
    // 桁の足りない書き方も読めるので、書き直して同じになるかを見る
    DateTime::strptime(FORMAT, date).is_ok_and(|at| at.strftime(FORMAT).to_string() == date)
        && (rest.is_empty()
            || rest
                .strip_prefix('-')
                .and_then(|n| n.parse::<u32>().ok().filter(|v| *v >= 2 && v.to_string() == n))
                .is_some())
}

/// 空いているパス。`now` は今のファイルで、重なりに数えない。
pub fn path_for(folder: &Path, title: &str, now: Option<&Path>) -> io::Result<Option<PathBuf>> {
    let Some(stem) = stem_for(title) else { return Ok(None) };
    let listing = Listing::read(folder, now)?;
    let mut name = fit_name(&stem, ".md");
    let mut n = 2;
    while !listing.is_free(&name)? {
        name = fit_name(&stem, &format!(" {n}.md"));
        n += 1;
    }
    Ok(Some(folder.join(name)))
}

/// フォルダの中の名前。新しい名前が空いているかを確かめる。
pub(super) struct Listing<'a> {
    folder: &'a Path,
    /// `name_key` ごとの、実際の名前。
    listed: HashMap<String, Vec<OsString>>,
    /// 今のファイル。書き方が違っても自分だと分かるよう、パスではなくファイルそのもので比べる。
    here: Option<FileId>,
}

impl<'a> Listing<'a> {
    pub(super) fn read(folder: &'a Path, now: Option<&Path>) -> io::Result<Listing<'a>> {
        let mut listed: HashMap<String, Vec<OsString>> = HashMap::new();
        for entry in fs::read_dir(folder)? {
            let name = entry?.file_name();
            listed.entry(name_key(&name.to_string_lossy())).or_default().push(name);
        }
        let here = match now {
            Some(now) => file_id(now)?,
            None => None,
        };
        Ok(Listing { folder, listed, here })
    }

    pub(super) fn is_free(&self, name: &str) -> io::Result<bool> {
        for other in self.listed.get(&name_key(name)).into_iter().flatten() {
            if self.here.is_none() || file_id(&self.folder.join(other))? != self.here {
                return Ok(false);
            }
        }
        // ディスクは `name_key` より多くの違いを同じ名前とみなすことがある（APFS の `ß` と `ss` など）
        Ok(file_id(&self.folder.join(name))?.is_none_or(|there| self.here.as_ref() == Some(&there)))
    }
}

#[cfg(unix)]
type FileId = (u64, u64);
#[cfg(not(unix))]
type FileId = PathBuf;

/// 同じファイルかを比べるための値。リンクは、先ではなくそれ自体を見る。なければ None。
#[cfg(unix)]
fn file_id(path: &Path) -> io::Result<Option<FileId>> {
    use std::os::unix::fs::MetadataExt as _;
    Ok(found(fs::symlink_metadata(path))?.map(|meta| (meta.dev(), meta.ino())))
}

/// Windows の std はファイルの番号を出せないので、ディスクの上の書き方に直したパスで比べる。
/// リンクは直すと先になるので、名前は書かれたままにする。
#[cfg(not(unix))]
fn file_id(path: &Path) -> io::Result<Option<FileId>> {
    let Some(meta) = found(fs::symlink_metadata(path))? else { return Ok(None) };
    if !meta.is_symlink() {
        return found(fs::canonicalize(path));
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    Ok(found(fs::canonicalize(parent))?.map(|parent| parent.join(path.file_name().unwrap_or_default())))
}

/// ないことだけを None にする。ほかの失敗は、空いているとみなせないので返す。
fn found<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// 大文字小文字と濁点の書き方をそろえた、同じ名前かを比べるための形。
pub(crate) fn name_key(name: &str) -> String {
    rune_unicode::to_nfc(name).to_lowercase()
}

/// Windows で機器を指す名前か。拡張子が付いていても機器になる。
pub(crate) fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let number = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || matches!(number, Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_title_becomes_a_usable_file_name() {
        for (title, want) in [
            ("買い物リスト", Some("買い物リスト")),
            ("  a  ", Some("a")),
            ("", None),
            ("   ", None),
            (r#"a/b\c:d*e?f"g<h>i|j"#, Some("a-b-c-d-e-f-g-h-i-j")),
            ("a\tb", Some("a-b")),
            (".gitignore", Some("-gitignore")),
            (".", Some("-")),
            ("終わり. .", Some("終わり")),
            ("CON", Some("-CON")),
            ("nul.txt", Some("-nul.txt")),
            ("COM1", Some("-COM1")),
            ("CONTENT", Some("CONTENT")),
        ] {
            assert_eq!(stem_for(title).as_deref(), want, "{title:?}");
        }
    }

    #[test]
    fn only_a_first_level_heading_at_the_top_is_a_title() {
        for (text, want) in [
            ("# 題\n本文", Some("題")),
            ("\n\n# 題", Some("題")),
            ("---\ntags: a\n---\n# 題\n", Some("題")),
            ("# ", Some("")),
            ("# \n本文", Some("")),
            ("## 題", None),
            ("本文\n# 題", None),
            ("#題", None),
            ("", None),
        ] {
            assert_eq!(heading(text).map(|h| &text[h.title]), want, "{text:?}");
        }
    }

    /// 行の範囲に、改行（CRLF も）は入れない。
    #[test]
    fn the_title_line_leaves_out_the_line_break() {
        for (text, line) in
            [("\n\n# 題 \n本文", "# 題 "), ("# 題\r\n本文", "# 題"), ("\u{feff}\n  # 題", "  # 題")]
        {
            let found = heading(text).unwrap();
            assert_eq!((&text[found.line], &text[found.title]), (line, "題"), "{text:?}");
        }
    }

    #[test]
    fn knows_which_names_came_from_a_title() {
        for (stem, title, want) in [
            ("買い物", "買い物", true),
            ("買い物 2", "買い物", true),
            ("買い物 1", "買い物", false),
            ("買い物 02", "買い物", false),
            ("買い物 (競合 2026-12-22 153045)", "買い物", false),
            ("Note", "note", true),
            ("か\u{3099}", "が", true),
            ("a-b", "a/b", true),
            ("memo", "買い物", false),
        ] {
            assert_eq!(is_named_after(stem, title), want, "{stem} {title}");
        }
        for (stem, want) in [
            ("2026-12-29 192344", true),
            ("2026-12-29 192344-2", true),
            ("2026-12-29 192344-1", false),
            ("2026-12-29", false),
            ("2026-13-29 192344", false),
            ("2026-12-29 192344 (競合 2026-12-29 192400)", false),
        ] {
            assert_eq!(is_dated(stem), want, "{stem}");
        }
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        for name in ["買い物.md", "買い物 2.md", "Note.md"] {
            fs::write(folder.join(name), "").unwrap();
        }
        let path = |title, now: Option<&Path>| path_for(folder, title, now).unwrap();
        assert_eq!(path("買い物", None), Some(folder.join("買い物 3.md")));
        assert_eq!(path("note", None), Some(folder.join("note 2.md")));
        // 自分自身は重なりに数えないので、大文字と小文字だけを変えられる
        assert_eq!(path("note", Some(&folder.join("Note.md"))), Some(folder.join("note.md")));
        assert_eq!(path(" ", None), None);
    }

    /// APFS は `name_key` より多くの違いを同じ名前とみなすので、ディスクにも聞く。
    #[cfg(target_os = "macos")]
    #[test]
    fn a_name_the_disk_treats_as_taken_gets_a_number() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let old = folder.join("straße.md");
        fs::write(&old, "").unwrap();
        if !folder.join("strasse.md").exists() {
            return; // 違う名前とみなすディスク
        }
        let path = |title, now: Option<&Path>| path_for(folder, title, now).unwrap();
        assert_eq!(path("strasse", None), Some(folder.join("strasse 2.md")));
        assert_eq!(path("strasse", Some(&old)), Some(folder.join("strasse.md")));
        // 先のないリンクも、置き換えてはいけない
        std::os::unix::fs::symlink("gone", folder.join("ﬁle.md")).unwrap();
        assert_eq!(path("file", None), Some(folder.join("file 2.md")));
    }

    /// `now` の書き方がディスクの上の名前と違っても、自分とは重ならない。
    #[test]
    fn the_note_itself_is_found_however_it_is_spelled() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        for (on_disk, now, title) in [("Note.md", "note.md", "note"), ("が.md", "か\u{3099}.md", "が")] {
            fs::write(folder.join(on_disk), "").unwrap();
            let now = folder.join(now);
            if !now.exists() {
                continue; // 違う名前とみなすディスク
            }
            let path = path_for(folder, title, Some(&now)).unwrap();
            assert_eq!(path, Some(folder.join(format!("{title}.md"))));
        }
    }

    /// 確かめられない名前は、空いているとみなさない。
    #[cfg(unix)]
    #[test]
    fn a_name_that_cannot_be_checked_is_an_error() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let mode = |mode| fs::set_permissions(dir.path(), fs::Permissions::from_mode(mode)).unwrap();
        // 一覧は読めるが、中のファイルは調べられない（root なら調べられる）
        mode(0o400);
        let can_stat =
            fs::symlink_metadata(dir.path().join("a.md")).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
        let path = path_for(dir.path(), "a", None);
        mode(0o700);
        if !can_stat {
            assert_eq!(path.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn a_long_title_fits() {
        let dir = tempfile::tempdir().unwrap();
        let title = "長".repeat(400);
        let first = path_for(dir.path(), &title, None).unwrap().unwrap();
        fs::write(&first, "").unwrap();
        let second = path_for(dir.path(), &title, None).unwrap().unwrap();
        fs::write(&second, "").unwrap();
        assert!(second.to_str().unwrap().ends_with(" 2.md"), "{second:?}");
        let stem = first.file_stem().unwrap().to_str().unwrap();
        assert!(is_named_after(stem, &title));
        assert!(is_named_after(second.file_stem().unwrap().to_str().unwrap(), &title));
    }
}
