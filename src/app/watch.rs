//! 開いているメモのフォルダの監視。
use rune_fs_watch::{RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 監視できない環境でも動く。そのときは、窓に戻ったときと保存の前の確認だけになる。
pub struct Watch {
    watcher: Option<Watcher>,
    folder: Option<PathBuf>,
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
        Watch { watcher: watcher.ok(), folder: None, changed }
    }

    /// 見るのは `note` のあるフォルダだけ。中のフォルダは見ない。
    pub fn follow(&mut self, note: &Path) {
        let folder = note.parent().filter(|f| f.is_dir());
        let Some(watcher) = &mut self.watcher else { return };
        if folder == self.folder.as_deref() {
            return;
        }
        if let Some(old) = self.folder.take() {
            let _ = watcher.unwatch(&old);
        }
        self.folder =
            folder.filter(|f| watcher.watch(f, RecursiveMode::NonRecursive).is_ok()).map(Path::to_owned);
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
}
