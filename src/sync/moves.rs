//! 名前を変えたメモを、同期で移動として伝えるまで覚える。設定フォルダの `renames.txt` に、1 行に `前\t今` で置く。
use super::Record;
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
        for (old, new) in moves.iter().filter(|(old, new)| old != new) {
            // 前に `old` へ移したものは、`new` へ移したことになる。
            all.values_mut().filter(|to| *to == old).for_each(|to| to.clone_from(new));
            // もう移したメモがある名前は、空いた後に別のメモが使ったもの。初めの行き先を残す。
            all.entry(old.clone()).or_insert_with(|| new.clone());
            all.retain(|old, new| old != new);
        }
        Moves(all).save(file)
    }

    /// 記録にもうない、前の名前を忘れる。
    pub fn prune(file: &Path, record: &Record) -> io::Result<()> {
        let _keeping = keeping();
        let mut moves = Moves::load(file);
        // 送ったか分からないだけのものは、サーバーにあるかもしれない。
        moves.0.retain(|old, _| record.files.contains_key(old) || record.doubts.contains_key(old));
        moves.save(file)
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let entry = Entry { path: "b".into(), seq: 1, hash: String::new(), stamp: None };
        record.files.insert("b".into(), entry);
        Moves::prune(&file, &record).unwrap();
        let moves = Moves::load(&file);
        assert_eq!((moves.get("b"), moves.get("c")), (Some("a"), None));
        // 送ったか分からないものは、サーバーにあるかもしれないので残す。
        record.files.clear();
        record.doubts.insert("b".into(), Doubt::default());
        Moves::prune(&file, &record).unwrap();
        assert_eq!(Moves::load(&file), moves);
        record.doubts.clear();
        Moves::prune(&file, &record).unwrap();
        assert!(!file.exists());

        // `a` を `b` にした後、空いた名前の別のメモを `c` にしても、初めのメモの行き先は変えない。
        add("a", "b");
        add("a", "c");
        assert_eq!(Moves::load(&file).get("a"), Some("b"));
    }

    #[test]
    fn a_move_is_marked_with_the_new_key() {
        assert_eq!(moved_text("買い物.md"), "Memoris moved this note: 買い物.md\n");
    }
}
