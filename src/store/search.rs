//! メモのフォルダの中から、文章を探す。索引は作らず、毎回ファイルを読む。
use super::document::Document;
use super::notes::title_of;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 1 つのメモから出す行数。
pub const PER_NOTE: usize = 3;
/// 全体で出す行数。
pub const MOST_HITS: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    pub title: String,
    /// 本文の何行目か。0 から数える。
    pub line: usize,
    /// その行の全文。
    pub text: String,
    /// 最初の語の、行の中の位置。
    pub range: Range<usize>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// 上限で省いた行がある。
    pub more: bool,
}

/// 空白で区切った語を、すべて含む行を探す。大文字と小文字は区別しない。新しく変更されたメモから順に返す。
/// `stop` が true を返したら、途中でやめて None。
pub fn search(folder: &Path, query: &str, stop: impl Fn() -> bool) -> Option<Found> {
    let words: Vec<String> = query.split_whitespace().map(|w| fold(w).collect()).collect();
    let mut found = Found::default();
    let Some(first) = words.first() else { return Some(found) };
    let mut notes = vec![];
    collect(folder, &stop, &mut notes)?;
    notes.sort_by(|a, b| b.cmp(a));
    for (_, path) in notes {
        if stop() {
            return None;
        }
        // 読めないものと UTF-8 でないものは飛ばす。
        let Ok(Document { text, .. }) = Document::open(&path) else { continue };
        let folded: String = fold(&text).collect();
        if !words.iter().all(|w| folded.contains(w)) {
            continue;
        }
        let matches = text.split('\n').zip(folded.split('\n')).enumerate();
        let matches = matches.filter(|(_, (_, folded))| words.iter().all(|w| folded.contains(w)));
        for (n, (line, (text_line, folded))) in matches.enumerate() {
            if n == PER_NOTE {
                found.more = true;
                break;
            }
            if found.hits.len() == MOST_HITS {
                found.more = true;
                return Some(found);
            }
            let at = folded.find(first).unwrap_or(0);
            found.hits.push(Hit {
                path: path.clone(),
                title: title_of(&text, &path),
                line,
                text: text_line.to_owned(),
                range: unfold(text_line, at..at + first.len()),
            });
        }
    }
    Some(found)
}

/// フォルダの中の `.md` を、更新日時とともに集める。隠しフォルダとリンクされたフォルダは見ない。
fn collect(folder: &Path, stop: &impl Fn() -> bool, notes: &mut Vec<(SystemTime, PathBuf)>) -> Option<()> {
    if stop() {
        return None;
    }
    let Ok(entries) = fs::read_dir(folder) else { return Some(()) };
    for entry in entries.flatten() {
        let (path, Ok(kind)) = (entry.path(), entry.file_type()) else { continue };
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        if kind.is_dir() {
            collect(&path, stop, notes)?;
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
            && let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
        {
            notes.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), path));
        }
    }
    Some(())
}

fn fold(text: &str) -> impl Iterator<Item = char> {
    text.chars().flat_map(char::to_lowercase)
}

/// `fold` した文章の中の範囲を、元の文章の範囲に直す。長さが変わる文字があるため、1 文字ずつ数える。
fn unfold(text: &str, folded: Range<usize>) -> Range<usize> {
    let (mut at, mut start, mut end) = (0, None, text.len());
    for (i, c) in text.char_indices() {
        at += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        if start.is_none() && at > folded.start {
            start = Some(i);
        }
        if at >= folded.end {
            end = i + c.len_utf8();
            break;
        }
    }
    start.unwrap_or(end)..end
}

/// 1 つの文章から、`query` と同じところをすべて探す。大文字と小文字は区別せず、空白も文字として扱う。
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let word: String = fold(query).collect();
    if word.is_empty() {
        return vec![];
    }
    let folded: String = fold(text).collect();
    let mut chars = text.chars();
    // 元の文章と `folded` の、読み終えた長さ。
    let (mut at, mut seen) = (0, 0);
    let mut found: Vec<Range<usize>> = vec![];
    for (from, _) in folded.match_indices(&word) {
        let mut start = at;
        while seen < from + word.len() {
            let Some(c) = chars.next() else { break };
            if seen <= from {
                start = at;
            }
            at += c.len_utf8();
            seen += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        }
        if start < at {
            found.push(start..at);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    fn folder(notes: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in notes {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        dir
    }
    fn found(dir: &TempDir, query: &str) -> Found {
        search(dir.path(), query, || false).unwrap()
    }
    /// 見つかった行の文章。
    fn lines(dir: &TempDir, query: &str) -> Vec<String> {
        let mut lines: Vec<String> = found(dir, query).hits.into_iter().map(|h| h.text).collect();
        lines.sort();
        lines
    }

    #[test]
    fn finds_lines_in_every_folder() {
        let dir = folder(&[
            ("a.md", "# 題\n\n鍵 1"),
            ("daily/b.md", "鍵 2"),
            ("x/y/c.MD", "鍵 3"),
            ("d.txt", "鍵 4"),
            (".obsidian/e.md", "鍵 5"),
        ]);
        assert_eq!(lines(&dir, "鍵"), ["鍵 1", "鍵 2", "鍵 3"]);
        let hit = found(&dir, "鍵 1").hits.remove(0);
        assert_eq!((hit.path, hit.title.as_str(), hit.line), (dir.path().join("a.md"), "題", 2));
        assert_eq!(found(&dir, " \u{3000}"), Found::default());
        assert_eq!(found(&dir, ""), Found::default());
    }

    #[cfg(unix)]
    #[test]
    fn linked_folders_are_not_followed() {
        let (dir, other) = (folder(&[("a.md", "鍵 1")]), folder(&[("b.md", "鍵 2")]));
        std::os::unix::fs::symlink(other.path(), dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();
        assert_eq!(lines(&dir, "鍵"), ["鍵 1"]);
    }

    #[test]
    fn every_word_must_be_on_the_line_in_any_case() {
        let dir = folder(&[("a.md", "MEMO in rust\nrust だけ\nmemo だけ")]);
        assert_eq!(lines(&dir, "Rust memo"), ["MEMO in rust"]);
        assert_eq!(lines(&dir, "rust\u{3000}MEMO"), ["MEMO in rust"]);
        assert_eq!(found(&dir, "Rust memo").hits[0].range, 8..12, "最初の語の位置");
    }

    #[test]
    fn ranges_are_correct_when_lowercase_changes_length() {
        let dir = folder(&[("a.md", "İİ Straße 検索 ΟΔΟΣ")]);
        for word in ["検索", "Straße", "ΟΔΟΣ", "İ"] {
            let hit = found(&dir, word).hits.remove(0);
            assert_eq!(&hit.text[hit.range], word);
        }
    }

    #[test]
    fn every_match_in_a_text_is_found() {
        assert_eq!(matches("Memo memo\nMEMO", "memo"), [0..4, 5..9, 10..14]);
        assert_eq!(matches("aaaa", "aa"), [0..2, 2..4], "重ねては数えない");
        assert_eq!(matches("a b ab a b", "a b"), [0..3, 7..10], "空白も文字として探す");
        assert_eq!(matches("a", ""), []);
        let text = "İİ 検索 ΟΔΟΣ 検索";
        let words = |q| matches(text, q).into_iter().map(|r| &text[r]).collect::<Vec<_>>();
        assert_eq!(words("検索"), ["検索", "検索"]);
        assert_eq!(words("οδοσ"), ["ΟΔΟΣ"]);
        assert_eq!(words("İ"), ["İ", "İ"]);
    }

    #[test]
    fn newest_notes_come_first_and_limits_are_reported() {
        let dir = folder(&[("old.md", "鍵 old"), ("new.md", "鍵\n鍵\n鍵\n鍵")]);
        let old = fs::File::options().write(true).open(dir.path().join("old.md")).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(60)).unwrap();
        let got = found(&dir, "鍵");
        let names: Vec<_> = got.hits.iter().map(|h| h.path.file_name().unwrap().to_owned()).collect();
        assert_eq!(names, ["new.md", "new.md", "new.md", "old.md"]);
        assert!(got.more);
        assert!(!found(&dir, "old").more);

        for n in 0..100 {
            fs::write(dir.path().join(format!("{n}.md")), "扉").unwrap();
        }
        let got = found(&dir, "扉");
        assert_eq!((got.hits.len(), got.more), (100, false));
        fs::write(dir.path().join("100.md"), "扉").unwrap();
        let got = found(&dir, "扉");
        assert_eq!((got.hits.len(), got.more), (100, true));
    }

    #[test]
    fn unreadable_notes_are_skipped() {
        let dir = folder(&[("a.md", "鍵")]);
        fs::write(dir.path().join("b.md"), [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(lines(&dir, "鍵"), ["鍵"]);
        assert_eq!(search(&dir.path().join("ない"), "鍵", || false), Some(Found::default()));
    }

    #[test]
    fn crlf_and_bom_do_not_shift_the_match() {
        let dir = folder(&[("a.md", "\u{feff}一\r\n二\r\nここに鍵\r\n")]);
        let hit = found(&dir, "鍵").hits.remove(0);
        let text = Document::open(&hit.path).unwrap().text;
        assert_eq!(text.split('\n').nth(hit.line), Some(hit.text.as_str()));
        assert_eq!(&hit.text[hit.range], "鍵");
    }

    #[test]
    fn stops_when_asked() {
        let dir = folder(&[("a.md", "鍵")]);
        assert_eq!(search(dir.path(), "鍵", || true), None);
    }

    /// `cargo test --release --lib -- --ignored search_cost --nocapture`
    #[test]
    #[ignore = "計測。release で動かす"]
    fn search_cost() {
        let line = "これは検索の速さを測るための文章です。English words too.\n";
        let dir = tempfile::tempdir().unwrap();
        for n in 0..1000 {
            fs::write(dir.path().join(format!("{n}.md")), line.repeat(80)).unwrap();
        }
        let start = std::time::Instant::now();
        assert!(found(&dir, "どこにもない").hits.is_empty());
        let ms = start.elapsed().as_millis();
        println!("1,000 件・約 6 MB の検索: {ms} ms");
        assert!(ms <= 500);
    }
}
