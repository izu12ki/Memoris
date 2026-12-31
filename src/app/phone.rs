//! スマホとして動くときの、始め方。
use super::state::{State, now as now_local};
use crate::markdown;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// 離れてからこの間に戻れば、同じ場所から続ける。
pub const STAYS: Duration = Duration::from_secs(30 * 60);

/// 離れたときの場所。
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub at: SystemTime,
    pub note: PathBuf,
    /// 本文の中の、カーソルの位置。
    pub caret: usize,
    /// 書いていた。読んでいただけなら、戻ったときにキーボードを出さない。
    pub writes: bool,
}

const FILE: &str = "place";
const WRITES: &str = "writes";

/// `since` に離れて `now` に戻ったとき、同じ場所から続けるか。時計が戻っていたら、続けない。
fn stays(since: SystemTime, now: SystemTime) -> bool {
    now.duration_since(since).is_ok_and(|away| away <= STAYS)
}

impl Place {
    /// 書きかけで切れたものなど、読めない記録は、ないものとする。
    pub fn load(file: &Path) -> Option<Place> {
        let text = fs::read_to_string(file).ok()?;
        let mut lines = text.splitn(4, '\n');
        let at = SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(lines.next()?.parse().ok()?))?;
        let caret = lines.next()?.parse().ok()?;
        let writes = lines.next()? == WRITES;
        Some(Place { at, note: lines.next()?.into(), caret, writes })
    }

    pub fn save(&self, file: &Path) -> io::Result<()> {
        let at = self.at.duration_since(SystemTime::UNIX_EPOCH).map_err(io::Error::other)?.as_millis();
        let note = self.note.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
        let writes = if self.writes { WRITES } else { "reads" };
        fs::create_dir_all(file.parent().unwrap_or(file))?;
        fs::write(file, format!("{at}\n{}\n{writes}\n{note}", self.caret))
    }

    /// 続きから始めてよい、`folder` の中のメモか。
    fn is_usable(&self, folder: &Path, now: SystemTime) -> bool {
        let inside = self.note.strip_prefix(folder).is_ok_and(|rest| {
            rest.file_name().is_some() && rest.components().all(|part| matches!(part, Component::Normal(_)))
        });
        inside && stays(self.at, now) && self.note.is_file()
    }
}

impl State {
    /// メモを決まった場所 `folder` に置き、今日のノートの末尾から書けるようにする。少し前に離れたのなら、
    /// その間に OS が終わらせていても、同じ場所から続ける。
    pub fn start_phone(config_dir: PathBuf, folder: PathBuf, languages: &[String]) -> State {
        let mut s = State::load(config_dir, languages);
        s.is_phone = true;
        // 作れなければ、開くときに知らせる。
        let _ = fs::create_dir_all(&folder);
        s.config.folder = Some(folder);
        s.config.check_updates = false;
        s.sidebar_open = false;
        s.clean_trash();
        s.open_first(|s| {
            s.go_to_place();
            if s.doc.is_none() {
                s.open_today(now_local().date());
            }
            s.start_below_title();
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
        self.picked = None;
        self.sidebar_open = !self.sidebar_open;
        self.focus_editor();
        self.stop_writing();
        self.stirred();
    }

    /// 一覧から本文に移る。PC では、並んで見えている。
    pub(super) fn show_page(&mut self) {
        self.picked = None;
        self.sidebar_open &= !self.is_phone;
    }

    pub(super) fn stop_writing(&mut self) {
        self.edit.focused = false;
        self.tables.edit.focused = false;
    }

    /// 戻るボタンで閉じるものが、本文の上か代わりに出ている。小窓は、Rune が閉じる。
    pub(super) fn can_go_back(&self) -> bool {
        self.sidebar_open || self.within.open
    }

    /// 戻るボタン。見えているものを 1 つ閉じる。何もなければ false で、アプリを離れる。
    pub(super) fn go_back(&mut self) -> bool {
        if self.picked.take().is_some() {
            // 「消す」だけをしまう
        } else if self.sidebar_open {
            if self.find.is_on() { self.end_search() } else { self.toggle_list() }
        } else if self.within.open {
            self.end_within();
        } else {
            return false;
        }
        true
    }

    /// アプリを離れる。このまま終わらせられてもよいように、文章と場所を残す。
    pub fn left(&mut self, now: SystemTime) {
        let writes = self.edit.focused || self.tables.edit.focused;
        self.while_leaving(State::flush);
        // 設定は本文に重なるページで、開いている間も使っている。
        let in_settings = self.settings.as_ref().is_some_and(|page| !page.is_closed());
        self.away_since = (!in_settings).then_some(now);
        let Some(doc) = &self.doc else { return };
        let place = Place { at: now, note: doc.path.clone(), caret: self.caret(), writes };
        // 残せなくても、次に今日のノートから始まるだけで済む。
        let _ = place.save(&self.config_dir.join(FILE));
    }

    /// アプリに戻った。しばらく離れていたら、今日のノートの末尾に移る。
    pub fn came_back(&mut self, now: SystemTime) {
        let Some(since) = self.away_since.take() else { return };
        if self.is_composing_anywhere() {
            return;
        }
        if stays(since, now) {
            return self.start_below_title();
        }
        self.clean_trash();
        self.close_popup();
        self.end_search();
        self.within.open = false;
        self.open_today(now_local().date());
        if self.is_in_today() {
            // もう開いていたノートは、前のカーソルのまま残っている。
            self.go_to(self.edit.text.len());
        }
    }

    pub(super) fn is_in_today(&self) -> bool {
        let name = format!("{}.md", now_local().date());
        self.doc.as_ref().is_some_and(|d| d.path.file_name().is_some_and(|n| n == name.as_str()))
    }

    /// 今日のノートに題名しかなければ、カーソルを題名の下に置く。行がなければ足す。
    pub(super) fn start_below_title(&mut self) {
        let title = self.edit.text.trim_end();
        if !self.is_in_today() || !title.starts_with("# ") || title.contains('\n') {
            return;
        }
        let missing = 2_usize.saturating_sub(self.edit.text[title.len()..].matches('\n').count());
        self.edit.set_caret(self.edit.text.len());
        if missing > 0 {
            self.edit.insert(&"\n".repeat(missing));
            self.touched();
        }
    }

    /// 本文の中の、カーソルの位置。表の中なら、セルの中の位置。
    fn caret(&self) -> usize {
        let source = self.tables.cell.and_then(|cell| markdown::cell_source(&self.edit.text, cell));
        source.map_or(self.edit.focus, |source| (source.start + self.tables.edit.focus).min(source.end))
    }

    /// `at` から書けるようにする。表の中なら、そのセルに入る。
    fn go_to(&mut self, at: usize) {
        self.leave_table();
        self.edit.set_caret(at);
        self.enter_table_at_caret();
        self.focus_editor();
    }

    fn go_to_place(&mut self) {
        let Some(place) = Place::load(&self.config_dir.join(FILE)) else { return };
        let Some(folder) = &self.config.folder else { return };
        if !place.is_usable(folder, SystemTime::now()) {
            return;
        }
        self.open_path(&place.note);
        if self.doc.is_none() {
            return;
        }
        let text = &self.edit.text;
        let caret = (0..=place.caret.min(text.len())).rev().find(|&at| text.is_char_boundary(at));
        self.go_to(caret.unwrap_or_default());
        if !place.writes {
            self.stop_writing();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cfg/place");
        assert_eq!(Place::load(&file), None);
        for writes in [true, false] {
            let at = SystemTime::UNIX_EPOCH + Duration::from_millis(1_800_000_000_123);
            let place = Place { at, note: "/memo/買い物 1.md".into(), caret: 12, writes };
            place.save(&file).unwrap();
            assert_eq!(Place::load(&file), Some(place));
        }
    }
}
