//! 窓を出さずに、画面とキー入力を通して確かめる。
use memo::app::{self, Notice, State};
use memo::store::Config;
use rune::{Env, Ime, Key, KeyEvent, Mods, Runtime};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Ui {
    rt: Runtime<State>,
    dir: TempDir,
}

impl Ui {
    /// 設定もメモもない、初めての起動。
    fn first_run() -> Ui {
        Ui::start(tempfile::tempdir().unwrap(), "ja-JP")
    }
    /// `notes/t.md` を最後に開いていた状態。
    fn with(text: &str) -> Ui {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes");
        fs::create_dir_all(dir.path().join("cfg")).unwrap();
        fs::create_dir(&notes).unwrap();
        fs::write(notes.join("t.md"), text).unwrap();
        Config::set_folder(&dir.path().join("cfg/config.toml"), &notes).unwrap();
        fs::write(dir.path().join("cfg/recent.txt"), format!("{}\n", notes.join("t.md").display())).unwrap();
        Ui::start(dir, "ja-JP")
    }
    fn start(dir: TempDir, language: &str) -> Ui {
        let state = State::start(dir.path().join("cfg"), &[language.to_owned()]);
        let mut rt = app::app(state).headless_runtime((900.0, 640.0), Env::new(false, 2.0));
        rt.frame(0.0);
        Ui { rt, dir }
    }
    fn restart(self) -> Ui {
        let Ui { rt, dir } = self;
        drop(rt);
        Ui::start(dir, "ja-JP")
    }

    fn cfg(&self) -> PathBuf {
        self.dir.path().join("cfg/config.toml")
    }
    fn notes(&self) -> PathBuf {
        self.dir.path().join("notes")
    }
    fn note(&self) -> PathBuf {
        self.notes().join("t.md")
    }
    fn on_disk(&self) -> String {
        fs::read_to_string(self.note()).unwrap()
    }
    fn text(&self) -> &str {
        &self.rt.state.edit.text
    }
    fn open_file(&self) -> &Path {
        &self.rt.state.doc.as_ref().unwrap().path
    }

    fn has(&self, key: &str) -> bool {
        self.rt.elements().iter().any(|e| e.key.as_deref() == Some(key))
    }
    fn focused(&self) -> Option<String> {
        self.rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key)
    }
    /// 画面に出ている文字すべて。
    fn shown(&self) -> String {
        self.rt
            .elements()
            .iter()
            .filter_map(|e| e.text.as_deref().map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn wait(&mut self, seconds: f64) {
        let mut left = seconds;
        while left > 1e-9 {
            let dt = left.min(0.05);
            self.rt.frame(dt);
            left -= dt;
        }
    }
    fn click(&mut self, key: &str) {
        let r = self
            .rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("{key} がない"))
            .rect;
        self.click_at(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    }
    fn click_at(&mut self, x: f32, y: f32) {
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(0.0);
    }
    fn key(&mut self, key: Key) {
        self.chord(key, Mods::default())
    }
    fn chord(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent { key, mods });
        self.rt.frame(0.0);
    }
    fn command(&mut self, c: char) {
        self.chord(Key::Command(c), Mods { cmd: true, ..Mods::default() })
    }
    fn shift_command(&mut self, c: char) {
        self.chord(Key::Command(c), Mods { cmd: true, shift: true, ..Mods::default() })
    }
    fn typed(&mut self, s: &str) {
        self.rt.ime(Ime::Commit(s.into()));
        self.rt.frame(0.0);
    }
    fn composing(&mut self, s: &str) {
        self.rt.ime(Ime::Preedit(s.into(), Some((s.len(), s.len())), vec![]));
        self.rt.frame(0.0);
    }
    fn answer_dialog(&mut self, path: &Path) {
        self.rt.resolve_file_dialog(Some(path.to_owned())).unwrap();
        self.rt.frame(0.0);
    }
}

#[test]
fn first_run_asks_for_a_folder() {
    let mut ui = Ui::first_run();
    assert!(ui.has("choose-folder") && ui.has("use-default") && !ui.has("editor"));
    assert!(!ui.cfg().exists(), "選ぶ前には何も書かない");
    let notes = ui.notes();
    fs::create_dir(&notes).unwrap();
    ui.click("choose-folder");
    ui.answer_dialog(&notes);
    assert_eq!(Config::load(&ui.cfg()).unwrap().folder, Some(notes));
    assert_eq!(ui.focused().as_deref(), Some("editor"));
}

#[test]
fn starts_in_the_last_note_ready_to_type() {
    let mut ui = Ui::with("一行目\n");
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    ui.typed("あ");
    assert_eq!(ui.text(), "一行目\nあ");
}

#[test]
fn missing_folder_offers_to_choose_again() {
    let ui = Ui::with("a");
    fs::remove_dir_all(ui.notes()).unwrap();
    let ui = ui.restart();
    assert!(matches!(ui.rt.state.notice, Some(Notice::FolderMissing(_))));
    assert!(ui.has("choose-folder") && !ui.has("editor"));
    assert!(ui.shown().contains("メモのフォルダが見つかりません"));
    assert!(!ui.notes().exists(), "勝手に作り直さない");
}

#[test]
fn today_and_new_have_shortcuts() {
    let mut ui = Ui::with("a");
    ui.command('d');
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    assert_eq!(ui.open_file(), ui.notes().join("daily").join(format!("{today}.md")));
    assert_eq!(ui.text(), format!("# {today}\n\n"));
    ui.command('n');
    assert_eq!(ui.text(), "");
    assert_eq!(ui.open_file().parent().unwrap(), ui.notes());
    ui.click("today");
    assert!(ui.open_file().starts_with(ui.notes().join("daily")));
    ui.click("new");
    assert_eq!(ui.text(), "");
}

#[test]
fn an_untouched_new_note_leaves_no_file() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.click("recent-0");
    assert_eq!(ui.open_file(), ui.note());
    assert_eq!(fs::read_dir(ui.notes()).unwrap().count(), 1);
    assert_eq!(ui.rt.state.recent.entries(), [ui.note()]);
}

#[test]
fn a_written_new_note_is_saved_when_leaving_it() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.typed("## 下書き");
    let path = ui.open_file().to_owned();
    ui.click("recent-0");
    assert_eq!(fs::read_to_string(&path).unwrap(), "## 下書き");
    assert_eq!(ui.rt.state.recent.entries(), [ui.note(), path]);
    assert!(ui.shown().contains("下書き") && !ui.shown().contains("## 下書き"));
}

#[test]
fn opens_a_file_outside_the_folder() {
    let mut ui = Ui::with("a");
    let outside = ui.dir.path().join("外.md");
    fs::write(&outside, "外の文").unwrap();
    ui.command('o');
    ui.answer_dialog(&outside);
    assert_eq!(ui.text(), "外の文");
    assert_eq!(ui.rt.state.recent.entries()[0], outside);
}

#[test]
fn non_utf8_is_refused_and_the_current_note_stays() {
    let mut ui = Ui::with("a");
    let bad = ui.notes().join("sjis.md");
    fs::write(&bad, [0x93, 0xfa]).unwrap();
    ui.command('o');
    ui.answer_dialog(&bad);
    assert!(matches!(ui.rt.state.notice, Some(Notice::NotUtf8)));
    assert_eq!((ui.open_file(), ui.text()), (ui.note().as_path(), "a"));
    ui.click("notice-close");
    assert!(ui.rt.state.notice.is_none());
}

#[test]
fn broken_config_is_reported_and_not_overwritten() {
    let ui = Ui::with("a");
    fs::write(ui.cfg(), "daily = \"a\"\nfolder =\n").unwrap();
    let ui = ui.restart();
    assert!(
        matches!(&ui.rt.state.notice, Some(Notice::ConfigError(e)) if e.contains("line 2")),
        "{:?}",
        ui.rt.state.notice
    );
    assert_eq!(fs::read_to_string(ui.cfg()).unwrap(), "daily = \"a\"\nfolder =\n");
}

#[test]
fn sidebar_shows_titles_not_file_names() {
    let ui = Ui::with("# 議事録\n本文");
    assert!(ui.shown().contains("議事録"));
}

#[test]
fn language_follows_config_then_the_system() {
    let ui = Ui::with("a");
    assert!(ui.shown().contains("今日のノート"));
    let mut cfg = fs::read_to_string(ui.cfg()).unwrap();
    cfg.push_str("language = \"en\"\n");
    fs::write(ui.cfg(), cfg).unwrap();
    assert!(ui.restart().shown().contains("Today's note"));
}
