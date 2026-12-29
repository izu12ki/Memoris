//! 題名からファイル名を作る決まり。
use super::document::fit_name;
use crate::markdown;
use jiff::civil::DateTime;
use std::collections::HashSet;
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
    let mut taken = HashSet::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if now != Some(entry.path().as_path()) {
            taken.insert(name_key(&entry.file_name().to_string_lossy()));
        }
    }
    let mut name = fit_name(&stem, ".md");
    let mut n = 2;
    while taken.contains(&name_key(&name)) {
        name = fit_name(&stem, &format!(" {n}.md"));
        n += 1;
    }
    Ok(Some(folder.join(name)))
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
