//! 使う人がアプリの中で消したメモを、同期が送り終えるまで覚える。設定フォルダの `deletions.txt` に、
//! 1 行に 1 つ、メモのフォルダから見たパスを置く。理由の分からない削除と分けて、消してよいか尋ねないため。
use super::key;
use crate::store::replace_own;
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// 画面と同期のスレッドの両方が、読んで書き直す。
static KEEPING: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chosen(BTreeSet<String>);

impl Chosen {
    /// 読めなければ空。なくしても、消してよいか尋ねるようになるだけ。
    pub fn load(file: &Path) -> Chosen {
        Chosen(fs::read_to_string(file).unwrap_or_default().lines().map(str::to_owned).collect())
    }

    pub fn has(&self, wanted: &str) -> bool {
        self.0.iter().any(|path| key(path) == wanted)
    }

    pub fn add(file: &Path, path: &str) -> io::Result<()> {
        // 1 行に書けず、ほかの行まで壊れる
        if path.contains(char::is_control) {
            return Ok(());
        }
        change(file, |paths| {
            paths.insert(path.to_owned());
        })
    }

    /// 戻したので、もう消したものではない。
    pub fn forget(file: &Path, path: &str) -> io::Result<()> {
        Chosen::keep(file, |other| key(other) != key(path))
    }

    pub(super) fn keep(file: &Path, is_kept: impl Fn(&str) -> bool) -> io::Result<()> {
        change(file, |paths| paths.retain(|path| is_kept(path)))
    }
}

fn change(file: &Path, act: impl FnOnce(&mut BTreeSet<String>)) -> io::Result<()> {
    let _keeping = KEEPING.lock().unwrap_or_else(PoisonError::into_inner);
    let before = Chosen::load(file);
    let mut paths = before.0.clone();
    act(&mut paths);
    if paths == before.0 {
        return Ok(());
    }
    if paths.is_empty() {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let text: String = paths.iter().map(|path| format!("{path}\n")).collect();
    replace_own(file, text.as_bytes())
}
