//! メモのフォルダの中から、文章を探す。索引のファイルは作らない。
//!
//! 時間のほとんどは、ファイルを開くのにかかる。そこで、複数のスレッドで読み、一度読んだメモは小さな要約を覚えて、
//! 語がありえないメモを次から開かない。見つかった行は、いつも今のファイルから出す。
use super::digest::Digest;
use super::document::decode;
use super::notes::{title, title_of};
use std::collections::HashMap;
use std::fs;
use std::io::Read as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

/// 1 つのメモから出す行数。
pub const PER_NOTE: usize = 3;
/// 全体で出す行数。
pub const MOST_HITS: usize = 100;
/// 同時に読むスレッドの数の上限。
const MOST_THREADS: usize = 8;
/// 覚えておく要約の大きさの合計。文章にして、およそ 80 MB 分。超えた分のメモは、毎回読む。
const MOST_SEEN: usize = 8 << 20;
/// 変更されてからこの時間がたつまでは覚えない。更新日時の刻みが粗いと、続けて変わっても見分けられない。
pub(super) const SETTLED: Duration = Duration::from_secs(3);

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

/// 前に読んだメモを覚えておき、次の検索を速くする。
#[derive(Default)]
pub struct Searcher {
    seen: Mutex<HashMap<PathBuf, (Stamp, Digest)>>,
}

/// 同じなら、ファイルの中身も同じとみなす。
#[derive(Debug, Clone, PartialEq)]
pub struct Stamp {
    pub(crate) modified: SystemTime,
    pub(crate) len: u64,
    /// ファイルの番号と、属性も含めて最後に変わった時刻。
    #[cfg(unix)]
    pub(crate) unix: (u64, u64, i64, i64),
    #[cfg(not(unix))]
    pub(crate) created: Option<SystemTime>,
}

impl Stamp {
    pub(crate) fn new(meta: &fs::Metadata) -> Stamp {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Stamp {
            modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            len: meta.len(),
            #[cfg(unix)]
            unix: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            #[cfg(not(unix))]
            created: meta.created().ok(),
        }
    }

    /// 覚えておいてよいファイルのもの。変わったばかりか、更新日時が未来なら None。
    /// `now` には、中身を読むより前の時刻を渡す。
    pub(crate) fn settled(meta: &fs::Metadata, now: SystemTime) -> Option<Stamp> {
        Some(Stamp::new(meta)).filter(|stamp| stamp.is_settled(now))
    }

    fn is_settled(&self, now: SystemTime) -> bool {
        now.duration_since(self.modified).is_ok_and(|age| age > SETTLED)
    }
}

struct Note {
    path: PathBuf,
    stamp: Stamp,
    digest: Option<Digest>,
}

/// 1 つのメモを調べた結果。
#[derive(Default)]
struct Looked {
    hits: Vec<Hit>,
    more: bool,
    /// 初めて読んだときだけある。
    digest: Option<Digest>,
}

impl Searcher {
    /// 初めての検索も速くなるよう、まだ読んでいないメモを読んでおく。
    /// `stop` が true を返したら途中でやめ、読んだ分だけ覚える。
    pub fn prepare(&self, folder: &Path, stop: impl Fn() -> bool + Sync) {
        self.run(folder, &[], stop);
    }

    /// 空白で区切った語を、すべて含む行を探す。大文字と小文字は区別しない。新しく変更されたメモから順に返す。
    /// `stop` が true を返したら、途中でやめて None。
    pub fn search(&self, folder: &Path, query: &str, stop: impl Fn() -> bool + Sync) -> Option<Found> {
        let words: Vec<String> = query.split_whitespace().map(fold).collect();
        if words.is_empty() {
            return Some(Found::default());
        }
        self.run(folder, &words, stop)
    }

    /// `words` が空なら、初めて読むメモを覚えるだけで、何も見つけない。
    fn run(&self, folder: &Path, words: &[String], stop: impl Fn() -> bool + Sync) -> Option<Found> {
        // 前の検索がまだ動いていれば、やめて覚え終えるのを待つ。
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let now = SystemTime::now();
        let mut notes = vec![];
        collect(folder, &stop, &mut notes)?;
        notes.sort_unstable_by(|a, b| (b.stamp.modified, &b.path).cmp(&(a.stamp.modified, &a.path)));
        for note in &mut notes {
            let known = seen.remove(&note.path).filter(|(stamp, _)| *stamp == note.stamp);
            note.digest = known.map(|(_, digest)| digest);
        }

        let looked = look(&notes, words, &stop);

        // なくなったメモは忘れる。途中でやめても、読んだ分は覚える。
        seen.clear();
        let mut found = Found::default();
        let mut size = 0;
        let mut looked = looked.into_iter().peekable();
        for (n, note) in notes.into_iter().enumerate() {
            let new = looked.next_if(|(at, _)| *at == n).map(|(_, new)| new).unwrap_or_default();
            found.more |= new.more;
            for hit in new.hits {
                if found.hits.len() == MOST_HITS {
                    found.more = true;
                    break;
                }
                found.hits.push(hit);
            }
            if let Some(digest) = note.digest.or(new.digest).filter(|_| note.stamp.is_settled(now)) {
                size += digest.size();
                if size <= MOST_SEEN {
                    seen.insert(note.path, (note.stamp, digest));
                }
            }
        }
        (!stop()).then_some(found)
    }
}

/// 語があるかもしれないメモを、複数のスレッドで先頭から順に調べる。`notes` の番号の順に返す。
/// 出せる行数を超えるだけ見つかったら、残りは調べない。
fn look(notes: &[Note], words: &[String], stop: &(impl Fn() -> bool + Sync)) -> Vec<(usize, Looked)> {
    let may_have = |digest: &Digest| !words.is_empty() && words.iter().all(|w| digest.may_contain(w));
    let maybe: Vec<usize> =
        (0..notes.len()).filter(|&n| notes[n].digest.as_ref().is_none_or(may_have)).collect();
    let (next, hits) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let work = || {
        let (mut done, mut bytes, mut folded) = (vec![], vec![], String::new());
        // 取った番号は必ず調べ終えるので、調べたメモに抜けはなく、先頭からの行がそろう。
        while hits.load(Ordering::Relaxed) <= MOST_HITS && !stop() {
            let Some(&n) = maybe.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
            let looked = read(&notes[n], words, &mut bytes, &mut folded);
            hits.fetch_add(looked.hits.len(), Ordering::Relaxed);
            done.push((n, looked));
        }
        done
    };
    let threads = thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS).min(maybe.len());
    let mut looked = thread::scope(|scope| {
        // 1 つは今のスレッドで動かす。スレッドを作れなくても、遅くなるだけで済む。
        let others: Vec<_> =
            (1..threads).filter_map(|_| thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
        let mut looked = work();
        for other in others {
            looked.extend(other.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        looked
    });
    looked.sort_unstable_by_key(|(n, _)| *n);
    looked
}

/// メモを読み、語をすべて含む行を探す。読めないものと UTF-8 でないものは飛ばす。`bytes` と `folded` は使い回す。
fn read(note: &Note, words: &[String], bytes: &mut Vec<u8>, folded: &mut String) -> Looked {
    let mut looked = Looked::default();
    bytes.clear();
    let read = fs::File::open(&note.path).and_then(|mut file| file.read_to_end(bytes));
    let (Ok(_), Ok(raw)) = (read, std::str::from_utf8(bytes)) else { return looked };
    fold_into(raw, folded);
    if note.digest.is_none() {
        looked.digest = Some(Digest::new(folded));
    }
    if words.is_empty() || !words.iter().all(|w| folded.contains(w)) {
        return looked;
    }
    // 行と位置は、開いたときの本文に合わせる。
    let Some((text, ..)) = decode(bytes) else { return looked };
    if text.len() != bytes.len() {
        fold_into(&text, folded);
    }
    let lines = text.split('\n').zip(folded.split('\n')).enumerate();
    for (line, (text_line, folded)) in lines.filter(|(_, (_, line))| words.iter().all(|w| line.contains(w))) {
        if looked.hits.len() == PER_NOTE {
            looked.more = true;
            break;
        }
        let at = folded.find(&words[0]).unwrap_or(0);
        looked.hits.push(Hit {
            path: note.path.clone(),
            title: title_of(&text, &note.path),
            line,
            text: text_line.to_owned(),
            range: unfold(text_line, at..at + words[0].len()),
        });
    }
    looked
}

/// フォルダの中のメモのパスと題名。新しく変更されたものから順に返す。
pub fn list_notes(folder: &Path) -> Vec<(PathBuf, String)> {
    let mut notes = vec![];
    collect(folder, &|| false, &mut notes);
    notes.sort_unstable_by(|a, b| (b.stamp.modified, &b.path).cmp(&(a.stamp.modified, &a.path)));
    notes.into_iter().map(|n| (title(&n.path), n.path)).map(|(title, path)| (path, title)).collect()
}

/// フォルダの中のメモのパス。順は決まっていない。
pub(super) fn notes_in(folder: &Path) -> Vec<PathBuf> {
    let mut notes = vec![];
    collect(folder, &|| false, &mut notes);
    notes.into_iter().map(|note| note.path).collect()
}

/// フォルダの中の `.md` を集める。隠しフォルダとリンクされたフォルダは見ない。
fn collect(folder: &Path, stop: &impl Fn() -> bool, notes: &mut Vec<Note>) -> Option<()> {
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
            notes.push(Note { path, stamp: Stamp::new(&meta), digest: None });
        }
    }
    Some(())
}

/// 1 文字ずつ小文字にする。小文字にしても変わらない文字は、続いている分をまとめて写す。
fn fold(text: &str) -> String {
    let mut out = String::new();
    fold_into(text, &mut out);
    out
}

/// `out` は使い回す。
fn fold_into(text: &str, out: &mut String) {
    out.clear();
    out.reserve(text.len());
    // まだ写していない文字の始まりと、今見ている場所。
    let (mut from, mut at) = (0, 0);
    while let Some(&byte) = text.as_bytes().get(at) {
        match byte {
            // 英数字は、最後にまとめて直す。
            0..=0x7f => at += 1,
            // U+3000〜U+9FFF のかなや漢字に、大文字はない。3 バイトで書かれる。
            0xe3..=0xe9 => at += 3,
            _ => {
                let Some(c) = text[at..].chars().next() else { break };
                if !c.to_lowercase().eq([c]) {
                    out.push_str(&text[from..at]);
                    out.extend(c.to_lowercase());
                    from = at + c.len_utf8();
                }
                at += c.len_utf8();
            }
        }
    }
    out.push_str(&text[from..]);
    out.make_ascii_lowercase();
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
    let word: String = fold(query);
    if word.is_empty() {
        return vec![];
    }
    let folded: String = fold(text);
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
    use crate::store::Document;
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
        Searcher::default().search(dir.path(), query, || false).unwrap()
    }
    /// 見つかった行の文章。
    fn lines(dir: &TempDir, query: &str) -> Vec<String> {
        let mut lines: Vec<String> = found(dir, query).hits.into_iter().map(|h| h.text).collect();
        lines.sort();
        lines
    }

    #[test]
    fn only_a_settled_stamp_is_worth_remembering() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.md");
        fs::write(&file, "a").unwrap();
        let meta = fs::metadata(&file).unwrap();
        let written = meta.modified().unwrap();
        let settled = |now| Stamp::settled(&meta, now).is_some();
        let second = Duration::from_secs(1);
        assert!(!settled(written - second), "更新日時が未来");
        assert!(!settled(written));
        assert!(!settled(written + SETTLED));
        assert!(settled(written + SETTLED + second));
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
        let none = Searcher::default().search(&dir.path().join("ない"), "鍵", || false);
        assert_eq!(none, Some(Found::default()));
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
        assert_eq!(Searcher::default().search(dir.path(), "鍵", || true), None);
    }

    /// 書いたばかりのメモは要約を覚えないので、前に書いたことにする。
    fn age(path: &Path) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)).unwrap();
    }

    #[test]
    fn notes_seen_before_are_remembered_until_they_are_gone() {
        let dir = folder(&[("a.md", "鍵 1"), ("b.md", "鍵 2"), ("new.md", "鍵 3")]);
        let (a, b) = (dir.path().join("a.md"), dir.path().join("b.md"));
        age(&a);
        age(&b);
        let searcher = Searcher::default();
        let search = |query| searcher.search(dir.path(), query, || false).unwrap().hits.len();
        assert_eq!(search("鍵"), 3);
        let seen = || {
            let mut seen: Vec<PathBuf> = searcher.seen.lock().unwrap().keys().cloned().collect();
            seen.sort();
            seen
        };
        assert_eq!(seen(), [a.clone(), b.clone()], "変わったばかりのメモは覚えない");
        assert_eq!((search("鍵"), search("鍵 2"), search("扉")), (3, 1, 0), "覚えていても結果は同じ");
        fs::remove_file(&b).unwrap();
        assert_eq!((search("鍵"), seen()), (2, vec![a]));
    }

    #[test]
    fn preparing_remembers_every_settled_note_until_stopped() {
        let dir = folder(&[("a.md", "鍵"), ("x/b.md", "窓"), ("new.md", "扉")]);
        let (a, b) = (dir.path().join("a.md"), dir.path().join("x/b.md"));
        age(&a);
        age(&b);
        let searcher = Searcher::default();
        searcher.prepare(dir.path(), || true);
        assert!(searcher.seen.lock().unwrap().is_empty());
        searcher.prepare(dir.path(), || false);
        let mut seen: Vec<PathBuf> = searcher.seen.lock().unwrap().keys().cloned().collect();
        seen.sort();
        assert_eq!(seen, [a, b]);
        assert_eq!(searcher.search(dir.path(), "窓", || false).unwrap().hits.len(), 1);
    }

    /// 長さも更新日時も同じままの書き換えは、Windows では見分けられない。
    #[cfg(unix)]
    #[test]
    fn a_changed_note_is_read_again() {
        let dir = folder(&[("a.md", "鍵"), ("b.md", "窓")]);
        let (a, b) = (dir.path().join("a.md"), dir.path().join("b.md"));
        age(&a);
        age(&b);
        let searcher = Searcher::default();
        let search = |query| searcher.search(dir.path(), query, || false).unwrap().hits.len();
        assert_eq!((search("鍵"), search("扉")), (1, 0));
        fs::write(&a, "扉").unwrap();
        assert_eq!((search("鍵"), search("扉")), (0, 1));
        age(&a);
        assert_eq!((search("鍵"), search("扉")), (0, 1));
        fs::write(&a, "棚").unwrap();
        age(&a);
        assert_eq!((search("扉"), search("棚")), (0, 1), "更新日時が元に戻されていても気づく");
        fs::rename(&b, &a).unwrap();
        assert_eq!((search("棚"), search("窓")), (0, 1), "ほかのメモで置き換えられても気づく");
    }

    #[test]
    fn a_search_that_was_stopped_does_not_spoil_the_next() {
        let names: Vec<String> = (0..50).map(|n| format!("{n}.md")).collect();
        let dir = folder(&names.iter().map(|n| (n.as_str(), "鍵")).collect::<Vec<_>>());
        names.iter().for_each(|n| age(&dir.path().join(n)));
        let searcher = Searcher::default();
        let asked = AtomicUsize::new(0);
        assert_eq!(searcher.search(dir.path(), "鍵", || asked.fetch_add(1, Ordering::Relaxed) > 10), None);
        assert_eq!(searcher.search(dir.path(), "鍵", || false).unwrap().hits.len(), 50);
    }

    #[test]
    fn hits_and_their_order_do_not_depend_on_threads() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..300 {
            let path = dir.path().join(format!("{n:03}.md"));
            fs::write(&path, format!("# {n}\n{}", "鍵\n".repeat(n % 5))).unwrap();
            age(&path);
        }
        // 更新日時が同じなら、名前の逆の順。
        let mut want = vec![];
        for n in (0..300).rev() {
            want.extend((0..(n % 5).min(PER_NOTE)).map(|line| (n.to_string(), line + 1)));
        }
        want.truncate(MOST_HITS);
        let searcher = Searcher::default();
        for _ in 0..20 {
            let found = searcher.search(dir.path(), "鍵", || false).unwrap();
            let got: Vec<_> = found.hits.into_iter().map(|h| (h.title, h.line)).collect();
            assert!(found.more);
            assert_eq!(got, want);
        }
    }

    #[test]
    fn folding_is_the_same_as_lowercasing_each_character() {
        let every: String = (0..=0x10ffff).filter_map(char::from_u32).collect();
        let mixed = "Memo メモ ABCdef検索XYZ İK ΟΔΟΣ Ａé🔑\n";
        for text in [every.as_str(), mixed, "", "a", "あ"] {
            let want: String = text.chars().flat_map(char::to_lowercase).collect();
            assert!(fold(text) == want, "{}", text.len());
        }
    }

    /// `cargo test --release --lib -- --ignored search_cost --nocapture`
    #[test]
    #[ignore = "計測。release で動かす"]
    fn search_cost() {
        let line = "これは検索の速さを測るための文章です。English words too.\n";
        // 件数と、初回・2 回目からの上限（ミリ秒）。
        for (count, most_first, most_again) in [(1_000, 50.0, 10.0), (10_000, 600.0, 100.0)] {
            let dir = tempfile::tempdir().unwrap();
            for n in 0..count {
                let path = dir.path().join(format!("{n}.md"));
                // 「目印」は 1 件のメモにだけある。
                fs::write(&path, line.repeat(80) + if n == 777 { "目印七" } else { "" }).unwrap();
                age(&path);
            }
            let median = |searchers: &[Searcher], query: &str, hits: usize| {
                let mut ms: Vec<f64> = (0..15)
                    .map(|n| {
                        let start = std::time::Instant::now();
                        let found =
                            searchers[n % searchers.len()].search(dir.path(), query, || false).unwrap();
                        assert_eq!(found.hits.len(), hits);
                        start.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                ms.sort_by(f64::total_cmp);
                ms[7]
            };
            let new: Vec<Searcher> = (0..15).map(|_| Searcher::default()).collect();
            let first = median(&new, "目印七", 1);
            let again = median(&new[..1], "目印七", 1);
            let common = median(&new[..1], "検索", MOST_HITS);
            println!(
                "{count} 件の検索: 初回 {first:.1} ms、2 回目から {again:.1} ms、どのメモにもある語 {common:.1} ms"
            );
            assert!(first <= most_first && again <= most_again && common <= most_again);
        }
    }
}
