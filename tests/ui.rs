//! 窓を出さずに、画面とキー入力を通して確かめる。
use memo::app::{self, Notice, State};
use memo::store::Config;
use rune::{ClipboardContent, Env, Ime, Key, KeyEvent, Mods, Runtime};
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
    fn rect(&self, key: &str) -> [f32; 4] {
        let found = self.rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("{key} がない")).rect
    }
    fn click(&mut self, key: &str) {
        let r = self.rect(key);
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

// ---- 編集、日本語入力、自動保存 ----

#[test]
fn composition_is_not_saved_until_committed() {
    let mut ui = Ui::with("**太字**\n");
    ui.composing("にほんご");
    ui.wait(3.0);
    assert_eq!(ui.on_disk(), "**太字**\n");
    ui.typed("日本語");
    ui.wait(0.35);
    assert_eq!(ui.on_disk(), "**太字**\n日本語");
}

#[test]
fn typing_is_saved_after_a_pause_or_two_seconds() {
    let mut ui = Ui::with("");
    ui.typed("a");
    ui.wait(0.25);
    assert_eq!(ui.on_disk(), "");
    ui.wait(0.1);
    assert_eq!(ui.on_disk(), "a");
    assert!(ui.shown().contains("保存済み"));
    for _ in 0..21 {
        ui.typed("b");
        ui.wait(0.1);
    }
    assert!(ui.on_disk().starts_with("abbb"), "続けて入力していても保存する: {}", ui.on_disk());
}

#[test]
fn clicking_during_composition_saves_the_text() {
    let mut ui = Ui::with("一行目の文\n");
    ui.composing("あした");
    let r = ui.rect("editor");
    ui.click_at(r[0] + 20.0, r[1] + 13.0);
    ui.wait(0.5);
    assert_eq!(ui.on_disk(), "一行目の文\nあした");
}

#[test]
fn switching_blurring_and_quitting_keep_the_composition() {
    type Leave = fn(&mut Ui);
    let ways: [(&str, Leave); 4] = [
        ("switch", |ui| ui.click("new")),
        ("blur", |ui| ui.rt.window_focus(false)),
        ("quit", |ui| {
            ui.rt.request_quit(rune::QuitReason::User);
        }),
        ("close", |ui| {
            ui.rt.request_close();
        }),
    ];
    for (name, leave) in ways {
        let mut ui = Ui::with("a");
        ui.composing("あした");
        leave(&mut ui);
        ui.rt.frame(0.0);
        assert_eq!(ui.on_disk(), "aあした", "{name}");
    }
}

#[test]
fn escape_keeps_focus() {
    let mut ui = Ui::with("a");
    ui.key(Key::Escape);
    ui.typed("x");
    assert_eq!(ui.text(), "ax");
}

#[test]
fn keys_during_composition_go_to_the_input_method() {
    let mut ui = Ui::with("- a");
    ui.composing("あ");
    for key in [Key::Escape, Key::Enter, Key::Tab] {
        let taken = ui.rt.state.takes_key(&KeyEvent { key: key.clone(), mods: Mods::default() });
        assert!(!taken, "{key:?}");
    }
    ui.key(Key::Enter);
    ui.key(Key::Tab);
    assert!(!ui.text().contains("- a\n- ") && !ui.text().starts_with("  "), "{:?}", ui.text());
}

#[test]
fn enter_continues_a_list_and_undo_reverts_it_once() {
    let mut ui = Ui::with("- a");
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "- a\n- ");
    ui.typed("b");
    ui.command('z');
    ui.command('z');
    assert_eq!(ui.text(), "- a");
    ui.key(Key::Enter);
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "- a\n");
    ui.typed("普通");
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "- a\n普通\n");
}

#[test]
fn tab_indents_and_keeps_focus() {
    let mut ui = Ui::with("- a");
    ui.key(Key::Tab);
    assert_eq!(ui.text(), "  - a");
    ui.chord(Key::Tab, Mods { shift: true, ..Mods::default() });
    assert_eq!(ui.text(), "- a");
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), "- a");
}

#[test]
fn clicking_a_checkbox_toggles_it() {
    let mut ui = Ui::with("- [ ] 買い物\n\n下の行");
    let r = ui.rect("editor");
    ui.click_at(r[0] + 18.0, r[1] + 13.0);
    assert_eq!(ui.text(), "- [x] 買い物\n\n下の行");
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), "- [x] 買い物\n\n下の行");
    ui.typed("!");
    assert_eq!(ui.text(), "- [x] 買い物\n\n下の行!", "キャレットは動かない");
    ui.click_at(r[0] + 80.0, r[1] + 13.0);
    assert!(ui.text().starts_with("- [x]"), "文章のクリックでは切り替えない");
}

#[test]
fn marks_show_only_on_the_caret_line() {
    let mut ui = Ui::with("**a**\n**b**");
    let hidden = |ui: &Ui| ui.rt.state.styled().hidden;
    assert_eq!(hidden(&ui), [0..2, 3..5]);
    ui.key(Key::Up);
    assert_eq!(hidden(&ui), [6..8, 9..11]);
}

#[test]
fn an_idle_window_asks_for_no_more_frames() {
    let mut ui = Ui::with("a");
    ui.typed("b");
    ui.wait(1.0);
    assert_eq!(ui.rt.state.next_save(), None);
}

/// `cargo test --release --test ui -- --ignored typing_cost`
#[test]
#[ignore = "計測。release で動かす"]
fn typing_cost() {
    let line = "これは **太字** と [リンク](https://example.com) を含む行です。\n";
    let mut ui = Ui::with(&line.repeat(1000));
    ui.wait(0.2);
    let mut ms: Vec<f64> = (0..40)
        .map(|_| {
            let t = std::time::Instant::now();
            ui.rt.ime(Ime::Commit("あ".into()));
            ui.rt.frame(0.001);
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    println!("1,000 行での 1 文字: 中央値 {:.1} ms、最大 {:.1} ms", ms[20], ms[39]);
    assert!(ms[20] <= 4.0);
}

// ---- 貼り付け、コピー、リンク ----

fn rich() -> ClipboardContent {
    ClipboardContent::new("重要").with_html("<p><b>重要</b></p>")
}

#[test]
fn rich_paste_arrives_as_markdown() {
    let mut ui = Ui::with("");
    ui.rt.paste_content(rich());
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "**重要**");
    ui.command('z');
    assert_eq!(ui.text(), "", "1 回の取り消しで消える");
    ui.rt.paste_content(rich());
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), "**重要**");
}

#[test]
fn paste_replaces_the_selection_and_stays_plain_in_code() {
    let mut ui = Ui::with("```\nx\n```");
    ui.rt.state.edit.set_selection(4, 5);
    ui.rt.paste_content(rich());
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "```\n重要\n```");
}

#[test]
fn plain_paste_shortcut_ignores_html() {
    let mut ui = Ui::with("");
    ui.shift_command('v');
    let asked = ui.rt.take_clipboard_read_requests();
    assert_eq!(asked.len(), 1);
    ui.rt.complete_clipboard_read(asked[0].id, rich());
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "重要");
}

#[test]
fn copy_is_markdown_only() {
    let mut ui = Ui::with("**太字**");
    ui.command('a');
    ui.command('c');
    let copied = ui.rt.take_copy_request().unwrap();
    assert_eq!((copied.content().text(), copied.content().html()), ("**太字**", None));
}

#[test]
fn rich_copy_offers_both_forms() {
    let mut ui = Ui::with("**太字** と普通");
    ui.shift_command('c');
    let all = ui.rt.take_copy_request().unwrap();
    assert_eq!(all.content().text(), "**太字** と普通");
    ui.rt.state.edit.set_selection(0, "**太字**".len());
    ui.shift_command('c');
    let part = ui.rt.take_copy_request().unwrap();
    assert_eq!(part.content().text(), "**太字**");
    assert!(part.content().html().unwrap().contains("<strong>太字</strong>"));
}

#[test]
fn bold_and_italic_shortcuts() {
    let mut ui = Ui::with("語");
    ui.command('a');
    ui.command('b');
    assert_eq!(ui.text(), "**語**");
    ui.command('b');
    assert_eq!(ui.text(), "語");
    ui.command('i');
    assert_eq!(ui.text(), "*語*");
}

#[test]
fn modified_click_opens_only_safe_links() {
    let src = "[リンク](https://example.com)\n[危険](file:///etc/passwd)\n";
    let mut ui = Ui::with(src);
    let r = ui.rect("editor");
    let mut click = |line: f32, held: bool| {
        ui.rt.physical_input(rune::PhysicalInput::Modifiers(Mods { cmd: held, ..Mods::default() }));
        ui.click_at(r[0] + 20.0, r[1] + 13.0 + 27.0 * line);
        ui.rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
        let caret = ui.rt.state.edit.focus;
        ui.rt.state.edit.set_selection(src.len(), src.len());
        ui.wait(0.6);
        (ui.rt.take_url_requests(), caret)
    };
    assert_eq!(click(0.0, true), (vec!["https://example.com".to_owned()], src.len()));
    let (urls, caret) = click(0.0, false);
    assert!(urls.is_empty() && caret < 12, "普通のクリックはキャレットだけ動かす: {caret}");
    assert!(click(1.0, true).0.is_empty());
}
