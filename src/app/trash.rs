//! スマホで、メモを消し、戻す。消したメモは、ほかの端末で消されたものと同じ `removed` に移し、30 日残す。
use super::state::{Notice, State, now};
use crate::store;
use crate::sync::{Removed, bring_back, clean_removed, put_away};
use std::path::{Path, PathBuf};
use std::{io, thread};

/// 長押しして「消す」を出している行。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Picked {
    pub(super) path: PathBuf,
    /// 検索の結果なら、その番号。同じメモの行がいくつもある。
    pub(super) hit: Option<usize>,
}

impl State {
    fn removed_dir(&self) -> PathBuf {
        self.config_dir.join("removed")
    }

    /// 一覧からメモを消す。確かめない代わりに、元に戻せるようにする。開いているメモなら、保存してから消し、
    /// 今日のノートに移る。
    pub fn delete_note(&mut self, path: &Path) {
        self.picked = None;
        let is_open = self.doc.as_ref().is_some_and(|doc| doc.path == path);
        // 書いたものを残さずに消さない。保存できなければ、その知らせが出ている。
        self.leave();
        if is_open && self.is_dirty() {
            return;
        }
        // 保存で名前が変わっていることもある。
        let open = self.doc.as_ref().filter(|_| is_open).map(|doc| doc.path.clone());
        let path = open.unwrap_or_else(|| path.to_owned());
        let put = match self.put_away(&path) {
            Ok(put) => put,
            Err(e) => {
                self.notice = Some(Notice::NotDeleted(e.to_string()));
                return self.prune_list();
            }
        };
        if let Some(found) = &mut self.find.found {
            found.hits.retain(|hit| hit.path != path);
        }
        if is_open {
            // 離れるときに、作り直さない。
            self.let_go = true;
            let in_list = self.sidebar_open;
            self.leave_deleted(&path);
            self.sidebar_open = in_list;
            self.stop_writing();
        } else {
            self.prune_list();
        }
        self.undo = Some(put);
        self.syncing.saved();
    }

    fn put_away(&self, path: &Path) -> io::Result<Removed> {
        let inside = self.path_in_folder(path).ok_or(io::ErrorKind::NotFound)?;
        let removed = self.removed_dir();
        // 同期が、なくなったことだけを先に見ないようにする。
        let _writing = store::writing();
        let put = put_away(path, &inside, &removed, now())?;
        self.remember_deletion(&inside);
        Ok(put)
    }

    /// 消したメモから、今日のノートに移る。
    fn leave_deleted(&mut self, path: &Path) {
        self.open_today_quietly(now().date());
        if self.doc.as_ref().is_some_and(|doc| doc.path == path && !path.is_file()) {
            // 今日のノートを開けない。消したメモの続きを書かせず、新しいメモにする。
            let why = self.notice.take();
            self.new_note();
            self.notice = self.notice.take().or(why);
        }
    }

    /// 消したばかりのメモを戻す。
    pub fn undo_delete(&mut self) {
        if let Some(note) = self.undo.take() {
            self.restore(&note);
        }
    }

    /// 元のフォルダと名前に戻す。できたら true。
    pub fn restore(&mut self, note: &Removed) -> bool {
        let Some(folder) = self.config.folder.clone() else { return false };
        // 戻す先を開いていて、まだ保存していない文章があれば、先に書く。
        self.without_waiting(State::flush);
        let back = {
            let _writing = store::writing();
            let back = bring_back(note, &folder);
            if back.is_ok() {
                self.forget_deletion(&note.path);
            }
            back
        };
        if self.undo.as_ref().is_some_and(|undo| undo.file == note.file) {
            self.undo = None;
        }
        match back {
            Ok(path) => {
                // 覚えられなくても、メモは戻っている。
                let _ = self.recent.touch(&path);
                self.syncing.saved();
                // 空の今日のノートと入れ替わったなら、画面にも出す。
                self.check_disk();
                self.read_titles();
                self.prune_list();
                if self.find.is_on() {
                    self.look(true);
                }
                if matches!(self.notice, Some(Notice::NotRestored(_))) {
                    self.notice = None;
                }
                true
            }
            Err(e) => {
                self.notice = Some(Notice::NotRestored(e.to_string()));
                false
            }
        }
    }

    /// 30 日を過ぎたものを、裏で片付ける。同期していれば、同期も片付ける。
    pub(super) fn clean_trash(&self) {
        let removed = self.removed_dir();
        // 片付けられなくても、次の機会にまた試す。
        let _ = thread::Builder::new().spawn(move || clean_removed(&removed, now()));
    }
}
