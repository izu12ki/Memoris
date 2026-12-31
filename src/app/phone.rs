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
        s.open_first(|s| s.open_today(now().date()));
        s
    }
}
