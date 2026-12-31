//! スマホとして動くときの、始め方。
use super::state::{State, now};
use std::fs;
use std::path::PathBuf;

impl State {
    /// メモを決まった場所 `folder` に置き、今日のノートの末尾から書けるようにする。
    pub fn start_phone(config_dir: PathBuf, folder: PathBuf, languages: &[String]) -> State {
        let mut s = State::load(config_dir, languages);
        s.is_phone = true;
        // 作れなければ、開くときに知らせる。
        let _ = fs::create_dir_all(&folder);
        s.config.folder = Some(folder);
        s.config.check_updates = false;
        s.sidebar_open = false;
        s.open_first(|s| {
            s.open_today(now().date());
            if s.doc.is_none() {
                // 読めなかった理由を残し、新しいメモに書けるようにする。
                let why = s.notice.take();
                s.new_note();
                s.notice = s.notice.take().or(why);
            }
        });
        s
    }

    /// 本文と一覧を入れ替える。開いたままかどうかは覚えず、どちらでもキーボードを出さない。
    pub(super) fn toggle_list(&mut self) {
        self.finish_typing();
        self.sidebar_open = !self.sidebar_open;
        self.focus_editor();
        self.stop_writing();
        self.stirred();
    }

    /// 一覧から本文に移る。PC では、並んで見えている。
    pub(super) fn show_page(&mut self) {
        self.sidebar_open &= !self.is_phone;
    }

    pub(super) fn stop_writing(&mut self) {
        self.edit.focused = false;
        self.tables.edit.focused = false;
    }

    /// 戻るボタン。見えているものを 1 つ閉じる。何もなければ false で、アプリを離れる。
    pub(super) fn go_back(&mut self) -> bool {
        if self.sidebar_open {
            if self.find.is_on() { self.end_search() } else { self.toggle_list() }
        } else if self.within.open {
            self.end_within();
        } else {
            return false;
        }
        true
    }
}
