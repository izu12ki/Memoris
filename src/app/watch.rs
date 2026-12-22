//! 開いているメモのフォルダの監視。
use crate::store::link_target;
use rune_fs_watch::{RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 監視できない環境でも動く。そのときは、窓に戻ったときと保存の前の確認だけになる。
pub struct Watch {
    watcher: Option<Watcher>,
    folders: Vec<PathBuf>,
    changed: Arc<AtomicBool>,
}

impl Watch {
    /// `wake` は、変更があったときに別のスレッドから呼ばれる。
    pub fn new(wake: impl Fn() + Send + 'static) -> Watch {
        let changed = Arc::new(AtomicBool::new(false));
        let mark = changed.clone();
        let watcher = Watcher::new(move |_| {
            mark.store(true, Ordering::Release);
            wake();
        });
        Watch { watcher: watcher.ok(), folders: vec![], changed }
    }

    /// 見るのは `note` のあるフォルダと、リンクならその先のフォルダだけ。中のフォルダは見ない。
    pub fn follow(&mut self, note: &Path) {
        let Some(watcher) = &mut self.watcher else { return };
        let mut folders: Vec<PathBuf> = note.parent().map(Path::to_owned).into_iter().collect();
        if note.is_symlink() {
            folders.extend(link_target(note).parent().map(Path::to_owned));
        }
        folders.retain(|f| f.is_dir());
        if folders == self.folders {
            return;
        }
        for old in self.folders.drain(..) {
            let _ = watcher.unwatch(&old);
        }
        folders.retain(|f| watcher.watch(f, RecursiveMode::NonRecursive).is_ok());
        self.folders = folders;
    }

    /// 前に呼んでから変更があったか。
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn watcher_reports_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("t.md");
        fs::write(&note, "a").unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watch = Watch::new(move || _ = tx.send(()));
        watch.follow(&note);
        // 監視が始まるまでの書き込みは届かないことがあるので、届くまで書き換える。
        let seen = (0..50).any(|n| {
            fs::write(&note, format!("b{n}")).unwrap();
            rx.recv_timeout(Duration::from_millis(100)).is_ok()
        });
        assert!(seen);
        assert!(watch.take_changed());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_note_is_watched_where_it_really_is() {
        let (dir, real) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (note, target) = (dir.path().join("t.md"), real.path().join("r.md"));
        fs::write(&target, "a").unwrap();
        std::os::unix::fs::symlink(&target, &note).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut watch = Watch::new(move || _ = tx.send(()));
        watch.follow(&note);
        let seen = (0..20).any(|n| {
            fs::write(&target, format!("b{n}")).unwrap();
            rx.recv_timeout(Duration::from_millis(100)).is_ok()
        });
        assert!(seen);
    }
}
