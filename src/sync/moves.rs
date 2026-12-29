//! 名前を変えたメモを、同期で移動として伝えるまで覚える。設定フォルダの `renames.txt` に、1 行に `前\t今` で置く。
use super::{Record, key};
use crate::store::replace_own;
use std::collections::BTreeMap;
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
            // もう移したメモがある名前は、空いた後に別のメモが使ったもの。初めの行き先を残す。
            all.entry(old.clone()).or_insert_with(|| new.clone());
            all.retain(|old, new| old != new);
        }
        Moves(all).save(file)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter()
    }

    /// 記録にもうない、前の名前を忘れる。`reused` は、別のメモが使っている前の名前と、そのときの行き先。
    pub fn prune(file: &Path, record: &Record, reused: &BTreeMap<String, String>) -> io::Result<()> {
        let _keeping = keeping();
        let before = Moves::load(file);
        let mut moves = before.clone();
        moves.0.retain(|old, to| {
            // 送ったか分からないだけのものは、サーバーにあるかもしれない。
            let is_known = record.files.contains_key(old) || record.doubts.contains_key(old);
            is_known && reused.get(old) != Some(to)
        });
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

/// どこかのメモへの `moved_text` か。
pub(super) fn is_moved_text(body: &[u8]) -> bool {
    let text = std::str::from_utf8(body).unwrap_or_default();
    let to = text.strip_prefix("Memoris moved this note: ").and_then(|to| to.strip_suffix('\n'));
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
        let forget = |record: &Record| Moves::prune(&file, record, &BTreeMap::new()).unwrap();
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
        // 別のメモが使っている名前は忘れる。その間に行き先が変わっていれば、残す。
        let reused = |to: &str| BTreeMap::from([("a".to_owned(), to.to_owned())]);
        Moves::prune(&file, &record, &reused("x")).unwrap();
        assert_eq!(Moves::load(&file).get("a"), Some("b"));
        Moves::prune(&file, &record, &reused("b")).unwrap();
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
        // `key` にした名前しか送らない
        assert!(!is_moved_text(moved_text("A.md").as_bytes()));
    }

    #[test]
    fn a_move_is_marked_with_the_new_key() {
        assert_eq!(moved_text("買い物.md"), "Memoris moved this note: 買い物.md\n");
    }
}
