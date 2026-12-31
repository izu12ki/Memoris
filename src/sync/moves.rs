//! 名前を変えたメモを、同期で移動として伝えるまで覚える。設定フォルダの `renames.txt` に、1 行に `前\t今` で置く。
use super::files::file_name;
use super::remote::is_hash;
use super::{Record, key};
use crate::store::{is_dated, replace_own};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// 画面と同期のスレッドの両方が、読んで書き直す。
static KEEPING: Mutex<()> = Mutex::new(());

/// 前のパスの `key` から、今のパスの `key`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Moves(BTreeMap<String, String>);

impl Moves {
    /// 読めなければ空。
    pub fn load(file: &Path) -> Moves {
        let text = fs::read_to_string(file).unwrap_or_default();
        let pairs = text.lines().filter_map(|line| line.split_once('\t'));
        Moves(pairs.map(|(old, new)| (old.to_owned(), new.to_owned())).collect())
    }

    pub fn get(&self, old: &str) -> Option<&str> {
        self.0.get(old).map(String::as_str)
    }

    pub fn add(file: &Path, moves: &[(String, String)]) -> io::Result<()> {
        let _keeping = keeping();
        let mut all = Moves::load(file).0;
        // 同じ `key` への変更は移動ではなく、前の記録も消さない。
        // 制御文字があると 1 行に書けず、ほかの行まで壊れる。
        let fits = |name: &str| !name.contains(char::is_control);
        for (old, new) in moves.iter().filter(|(old, new)| old != new && fits(old) && fits(new)) {
            // 前に `old` へ移したものは、`new` へ移したことになる。
            all.values_mut().filter(|to| *to == old).for_each(|to| to.clone_from(new));
            // `a→b` の後に別のメモが `x→a` と変わっても、`a→b` は初めのメモの行なので残す。
            // もう移したメモがある名前は、空いた後に別のメモが使ったもの。初めの行き先を残す。
            all.entry(old.clone()).or_insert_with(|| new.clone());
            all.retain(|old, new| old != new);
        }
        Moves(all).save(file)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter()
    }

    /// 記録にもうない、前の名前を忘れる。
    pub fn prune(file: &Path, record: &Record) -> io::Result<()> {
        // 送ったか分からないだけのものは、サーバーにあるかもしれない。
        Moves::keep(file, |old| record.files.contains_key(old) || record.doubts.contains_key(old))
    }

    /// 別のメモが使っている前の名前を忘れる。初めのメモの題名がまた変わって、行き先が変わっていても、
    /// そのメモの行であることは同じなので、行き先は見ない。
    pub(super) fn forget(file: &Path, reused: &BTreeSet<String>) -> io::Result<()> {
        Moves::keep(file, |old| !reused.contains(old))
    }

    /// 読んだものからも除く。
    pub(super) fn forget_here(&mut self, reused: &BTreeSet<String>) {
        self.0.retain(|old, _| !reused.contains(old));
    }

    /// `from` に移したものを、`to` に移したことにする。`from` を使い直した別のメモの行は、変えない。
    pub(super) fn redirect(file: &Path, from: &str, to: &str) -> io::Result<()> {
        let _keeping = keeping();
        let mut moves = Moves::load(file);
        if moves.redirect_here(from, to) { moves.save(file) } else { Ok(()) }
    }

    /// 読んだものだけを `redirect` する。変わったら true。
    pub(super) fn redirect_here(&mut self, from: &str, to: &str) -> bool {
        let mut has_changed = false;
        for at in self.0.values_mut().filter(|at| *at == from) {
            to.clone_into(at);
            has_changed = true;
        }
        has_changed
    }

    fn keep(file: &Path, is_kept: impl Fn(&String) -> bool) -> io::Result<()> {
        let _keeping = keeping();
        let before = Moves::load(file);
        let mut moves = before.clone();
        moves.0.retain(|old, _| is_kept(old));
        if moves == before { Ok(()) } else { moves.save(file) }
    }

    fn save(&self, file: &Path) -> io::Result<()> {
        if self.0.is_empty() {
            return match fs::remove_file(file) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        let text: String = self.0.iter().map(|(old, new)| format!("{old}\t{new}\n")).collect();
        replace_own(file, text.as_bytes())
    }
}

fn keeping() -> MutexGuard<'static, ()> {
    KEEPING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 移した前の名前に、消す前に送る中身。ほかの端末は、この `hash` で移動だと分かる。
pub fn moved_text(new_key: &str) -> String {
    format!("Memoris moved this note: {new_key}\n")
}

/// `moved_text` に、置き換える文章の `hash` を付けたもの。
pub(super) fn moved_text_over(new_key: &str, replaced: &str) -> String {
    format!("{}{replaced}\n", moved_text(new_key))
}

/// `old` に付ける印の文。`無題 1` のように番号で終わる名前は、Memoris が別のメモにもう 1 度使うので、
/// どの文章を移したのかも書く。ほかの名前には書かない。長く同期していない端末が、続けて変えた名前
/// （`a→b→c`）を追えなくなるため。
/// 人が付けた名前を別のメモが使い直したときと、行き先を使い直したとき（`a→b`、`b→c`、新しい `b`）は、
/// その間ずっと同期していなかった端末が、もう 1 つのメモに付いていくことがある。
pub fn mark_text(old: &str, new_key: &str, replaced: &str) -> String {
    let name = file_name(old);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let number = stem.rsplit_once(' ').map_or("", |(_, number)| number);
    let is_numbered = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    if is_numbered && !is_dated(stem) { moved_text_over(new_key, replaced) } else { moved_text(new_key) }
}

/// どこかのメモへの印の文か。`moved_text` と `moved_text_over` の、どちらの形でもよい。
pub(super) fn is_moved_text(body: &[u8]) -> bool {
    let text = std::str::from_utf8(body).unwrap_or_default();
    let to = text.strip_prefix("Memoris moved this note: ").and_then(|to| to.strip_suffix('\n'));
    let to = to.map(|to| to.rsplit_once('\n').filter(|(_, hash)| is_hash(hash)).map_or(to, |(to, _)| to));
    to.is_some_and(|to| !to.is_empty() && !to.contains(char::is_control) && key(to) == to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Stamp;
    use crate::sync::{Doubt, Entry, Record};

    #[test]
    fn renames_are_joined_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("renames.txt");
        let add = |old: &str, new: &str| Moves::add(&file, &[(old.into(), new.into())]).unwrap();
        add("a", "b");
        add("b", "c");
        let moves = Moves::load(&file);
        assert_eq!((moves.get("a"), moves.get("b")), (Some("c"), Some("c")));
        add("c", "a");
        let moves = Moves::load(&file);
        assert_eq!((moves.get("a"), moves.get("b"), moves.get("c")), (None, Some("a"), Some("a")));
        // 大文字と小文字だけの違いは key が同じ。前の記録を消さない。
        add("b", "b");
        assert_eq!(Moves::load(&file), moves);

        let mut record = Record::new("server".into(), dir.path());
        let forget = |record: &Record| Moves::prune(&file, record).unwrap();
        let entry = Entry { path: "b".into(), seq: 1, hash: String::new(), stamp: None };
        record.files.insert("b".into(), entry);
        forget(&record);
        let moves = Moves::load(&file);
        assert_eq!((moves.get("b"), moves.get("c")), (Some("a"), None));
        // 送ったか分からないものは、サーバーにあるかもしれないので残す。
        record.files.clear();
        record.doubts.insert("b".into(), Doubt::default());
        forget(&record);
        assert_eq!(Moves::load(&file), moves);
        record.doubts.clear();
        forget(&record);
        assert!(!file.exists());

        // 変わらなければ、書き直さない。
        add("a", "b");
        let entry = Entry { path: "a".into(), seq: 1, hash: String::new(), stamp: None };
        record.files.insert("a".into(), entry);
        let before = Stamp::new(&fs::metadata(&file).unwrap());
        forget(&record);
        assert_eq!(Stamp::new(&fs::metadata(&file).unwrap()), before);
        // 別のメモが使っている名前だけを忘れる。
        let reused = |old: &str| BTreeSet::from([old.to_owned()]);
        Moves::forget(&file, &reused("b")).unwrap();
        assert_eq!(Moves::load(&file).get("a"), Some("b"));
        Moves::forget(&file, &reused("a")).unwrap();
        assert!(!file.exists());

        // `a` を `b` にした後、空いた名前の別のメモを `c` にしても、初めのメモの行き先は変えない。
        add("a", "b");
        add("a", "c");
        assert_eq!(Moves::load(&file).get("a"), Some("b"));
    }

    /// 1 行に書けない名前は、覚えない。
    #[test]
    fn names_with_control_characters_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("renames.txt");
        let pair = |old: &str, new: &str| (old.to_owned(), new.to_owned());
        Moves::add(&file, &[pair("a\tb", "c"), pair("d", "e\nf"), pair("g", "h")]).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "g\th\n");
    }

    #[test]
    fn only_the_whole_text_is_a_mark() {
        assert!(is_moved_text(moved_text("買い物.md").as_bytes()));
        for text in ["", "a", "Memoris moved this note: \n", "Memoris moved this note: a.md", " a"] {
            assert!(!is_moved_text(text.as_bytes()), "{text}");
        }
        assert!(!is_moved_text(format!("{}b", moved_text("a.md")).as_bytes()));
        let hash = "0".repeat(64);
        assert!(is_moved_text(moved_text_over("買い物.md", &hash).as_bytes()));
        assert!(!is_moved_text(moved_text_over("a.md", "0").as_bytes()));
        assert!(!is_moved_text(format!("{}{hash}\n", moved_text_over("a.md", &hash)).as_bytes()));
        // `key` にした名前しか送らない
        assert!(!is_moved_text(moved_text("A.md").as_bytes()));
    }

    #[test]
    fn only_numbered_names_are_bound_to_their_text() {
        for (old, is_bound) in [
            ("無題 1.md", true),
            ("daily/会議 12.md", true),
            ("無題.md", false),
            ("a1.md", false),
            ("a 1b.md", false),
            ("a .md", false),
            ("2026-12-29 192344.md", false),
            ("2026-12-29 192344-2.md", false),
        ] {
            let want = if is_bound { moved_text_over("b.md", "h") } else { moved_text("b.md") };
            assert_eq!(mark_text(old, "b.md", "h"), want, "{old}");
        }
    }

    #[test]
    fn a_move_is_marked_with_the_new_key() {
        assert_eq!(moved_text("買い物.md"), "Memoris moved this note: 買い物.md\n");
    }
}
