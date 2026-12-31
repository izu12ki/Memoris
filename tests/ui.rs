//! 窓を出さずに、画面とキー入力を通して確かめる。
use memoris::app::sync::{KeyProblem, Keys, NotConnected, Outside, Phase};
use memoris::app::{self, Notice, Staged, State, Status};
use memoris::store::{Config, Scheme};
use memoris::sync::fake::FakeServer;
use memoris::sync::{
    Account, Answer, Cancel, CurlProblem, Method, Offline, Remote, Request, Response, Skip, Stopped,
    Transport, Upload, mark_text,
};
use rune::{App, AppSpec, ClipboardContent, Env, Ime, Key, KeyEvent, Mods, Runtime};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, io, thread};
use tempfile::TempDir;

/// ファイルが書き終わったとみなせるほど前に、変わったことにする。`settled` でなければ、時計がずれた未来にする。
fn set_age(file: &Path, settled: bool) {
    let (now, minute) = (SystemTime::now(), Duration::from_secs(60));
    let time = if settled { now - minute } else { now + minute };
    fs::File::options().write(true).open(file).unwrap().set_modified(time).unwrap();
}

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
        Ui::start(Ui::files(text), "ja-JP")
    }
    fn files(text: &str) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes");
        fs::create_dir_all(dir.path().join("cfg")).unwrap();
        fs::create_dir(&notes).unwrap();
        fs::write(notes.join("t.md"), text).unwrap();
        Config::set_folder(&dir.path().join("cfg/config.toml"), &notes).unwrap();
        fs::write(dir.path().join("cfg/recent.txt"), format!("{}\n", notes.join("t.md").display())).unwrap();
        dir
    }
    fn start(dir: TempDir, language: &str) -> Ui {
        Ui::sized(dir, language, (900.0, 640.0))
    }
    fn sized(dir: TempDir, language: &str, size: (f32, f32)) -> Ui {
        let state = State::start(dir.path().join("cfg"), &[language.to_owned()]);
        Ui::run(dir, state, size)
    }
    fn run(dir: TempDir, state: State, size: (f32, f32)) -> Ui {
        let mut rt = app::app(state).headless_runtime(size, Env::new(false, 2.0));
        // `memo` の版に入れ忘れたものがあれば、古い表示を使い回したところで失敗する。
        rt.verify_memos(rune::memo::MemoVerifyMode::STRICT);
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
    /// 開いているメモと同じ名前のフォルダを置き、保存も、外の内容を読むこともできなくする。
    #[cfg(unix)]
    fn block_saving(&self) {
        fs::remove_file(self.open_file()).unwrap();
        fs::create_dir(self.open_file()).unwrap();
    }
    /// ほかのアプリが、しばらく前に `text` にした。
    fn outside(&self, text: &str) {
        fs::write(self.open_file(), text).unwrap();
        set_age(self.open_file(), true);
    }
    fn open_file(&self) -> &Path {
        &self.rt.state.doc.as_ref().unwrap().path
    }

    fn has(&self, key: &str) -> bool {
        self.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key))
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

    /// アプリが終了を頼んだか。
    fn leaving(&mut self) -> bool {
        format!("{:?}", self.rt.take_shell_request()) == "Some(Quit)"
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
    /// ⇧⌘O で開く。
    fn open(&mut self, path: &Path) {
        self.shift_command('o');
        self.answer_dialog(path);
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
    ui.shift_command('d');
    let today = jiff::ZonedDateTime::now().strftime("%Y-%m-%d").to_string();
    assert_eq!(ui.open_file(), ui.notes().join("daily").join(format!("{today}.md")));
    assert_eq!(ui.text(), format!("# {today}\n\n"));
    ui.command('n');
    assert_eq!(ui.text(), "# 無題 1");
    assert_eq!(ui.open_file().parent().unwrap(), ui.notes());
    ui.click("today");
    assert!(ui.open_file().starts_with(ui.notes().join("daily")));
    ui.click("new");
    assert_eq!(ui.text(), "# 無題 1");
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

/// 一覧を読めないフォルダを選んだまま起動する。権限を無視できる root なら None。
#[cfg(unix)]
fn start_unlistable() -> Option<Ui> {
    let dir = Ui::files("a");
    set_mode(&dir.path().join("notes"), 0o000);
    let listed = fs::read_dir(dir.path().join("notes")).is_ok();
    let ui = Ui::start(dir, "ja-JP");
    if listed {
        set_mode(&ui.notes(), 0o700);
        return None;
    }
    Some(ui)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn an_unlistable_folder_still_opens_the_editor() {
    let Some(mut ui) = start_unlistable() else { return };
    let config = fs::read_to_string(ui.cfg()).unwrap();
    let editor = ui.has("editor");
    ui.typed("下書き");
    ui.wait(0.4);
    let failed = matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_)));
    let kept = ui.text().to_owned();
    set_mode(&ui.notes(), 0o700);
    assert!(editor, "初めての画面ではなく、編集の画面を出す");
    assert_eq!(ui.rt.state.config.folder, Some(ui.notes()));
    assert_eq!(fs::read_to_string(ui.cfg()).unwrap(), config);
    assert!(failed);
    assert_eq!(kept, "# 下書き");
    ui.wait(5.2);
    assert_eq!(fs::read_to_string(ui.notes().join("無題 1.md")).unwrap(), "# 下書き");
    assert!(ui.rt.state.notice.is_none());
    assert_eq!(ui.on_disk(), "a");
}

#[cfg(unix)]
#[test]
fn a_title_typed_for_an_unlistable_folder_is_kept() {
    let Some(mut ui) = start_unlistable() else { return };
    ui.go_to("議事録");
    ui.chord(Key::Enter, Mods { shift: true, ..Mods::default() });
    let failed = matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_)));
    let kept = ui.text().to_owned();
    set_mode(&ui.notes(), 0o700);
    assert!(failed);
    assert_eq!(kept, "# 議事録\n");
    ui.wait(5.2);
    assert_eq!(fs::read_to_string(ui.notes().join("議事録.md")).unwrap(), "# 議事録\n");
}

#[test]
fn a_written_new_note_is_saved_when_leaving_it() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.typed("下書き");
    let path = ui.notes().join("下書き.md");
    ui.click("recent-0");
    assert_eq!(fs::read_to_string(&path).unwrap(), "# 下書き");
    assert_eq!(ui.rt.state.recent.entries(), [ui.note(), path]);
    assert!(ui.shown().contains("下書き") && !ui.shown().contains("# 下書き"));
}

#[test]
fn a_new_note_starts_with_its_title_selected() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.typed("議事録");
    assert_eq!(ui.text(), "# 議事録");

    ui.command('n');
    ui.key(Key::Enter);
    ui.typed("本文");
    assert_eq!(ui.text(), "# 無題 1\n本文", "Enter では見出しを消さない");
    ui.command('n');
    assert_eq!(ui.text(), "# 無題 2");
    ui.command('n');
    assert_eq!(ui.text(), "# 無題 2", "触らなかった番号は、また使う");
}

// ---- 題名に合わせたファイルの名前 ----

impl Ui {
    /// `name` という名前のメモだけがあり、それを開いている。
    fn named(name: &str, text: &str) -> Ui {
        let dir = Ui::files("");
        let notes = dir.path().join("notes");
        fs::remove_file(notes.join("t.md")).unwrap();
        let note = name.strip_prefix("../").map_or(notes.join(name), |name| dir.path().join(name));
        fs::create_dir_all(note.parent().unwrap()).unwrap();
        fs::write(&note, text).unwrap();
        fs::write(dir.path().join("cfg/recent.txt"), format!("{}\n", note.display())).unwrap();
        Ui::start(dir, "ja-JP")
    }
    /// 題名を選んで打ち直す。空なら消す。
    fn retitle(&mut self, title: &str) {
        let at = memoris::store::heading(self.text()).unwrap().title;
        self.rt.state.edit.set_selection(at.start, at.end);
        self.rt.frame(0.0);
        if title.is_empty() { self.key(Key::Backspace) } else { self.typed(title) }
    }
    /// 題名の行を離れる。
    fn leave_title(&mut self) {
        self.key(Key::Down);
        self.wait(0.1);
    }
    /// メモのフォルダの中の、すべてのファイルの名前。
    fn files_there(&self) -> Vec<String> {
        let files = fs::read_dir(self.notes()).unwrap();
        let mut names: Vec<_> = files
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.contains('.'))
            .collect();
        names.sort();
        names
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.notes().join(name)).unwrap()
    }
}

#[test]
fn the_file_is_renamed_when_the_caret_leaves_the_title() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.typed("買い物");
    ui.wait(1.0);
    assert!(ui.notes().join("無題 1.md").is_file(), "打っている間は変えない");
    ui.key(Key::Enter);
    ui.wait(0.1);
    assert_eq!(ui.open_file(), ui.notes().join("買い物.md"));
    assert!(!ui.notes().join("無題 1.md").exists());
    ui.typed("卵");
    ui.wait(1.0);
    assert_eq!(fs::read_to_string(ui.open_file()).unwrap(), "# 買い物\n卵");
}

#[test]
fn an_empty_title_becomes_untitled() {
    let mut ui = Ui::named("買い物.md", "# 買い物\n卵");
    ui.retitle("");
    ui.wait(1.0);
    assert_eq!(ui.text(), "# \n卵", "題名の行にいる間は補わない");
    ui.rt.state.edit.set_caret("# \n".len());
    ui.wait(0.1);
    assert_eq!(ui.text(), "# 無題 1\n卵");
    assert_eq!((ui.files_there(), ui.read("無題 1.md")), (vec!["無題 1.md".into()], "# 無題 1\n卵".into()));
    assert!(ui.text()[ui.rt.state.edit.focus..].starts_with('卵'), "キャレットは同じ文字の前");
    ui.command('z');
    assert_eq!(ui.text(), "# \n卵");
}

/// 自分の番号は、重なりに数えない。
#[test]
fn clearing_an_untitled_title_keeps_its_number() {
    let mut ui = Ui::named("無題 1.md", "# 無題 1\n卵");
    ui.retitle("");
    ui.wait(1.0);
    ui.leave_title();
    assert_eq!((ui.text(), ui.files_there()), ("# 無題 1\n卵", vec!["無題 1.md".to_owned()]));
}

#[test]
fn pasted_lines_get_a_title_when_leaving() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.rt.paste_content(ClipboardContent::new("一行目\n二行目"));
    ui.wait(1.0);
    assert_eq!(ui.text(), "一行目\n二行目");
    ui.click("recent-1");
    assert_eq!(ui.open_file(), ui.note());
    assert_eq!(ui.read("無題 1.md"), "# 無題 1\n一行目\n二行目");
}

/// 題名を消して打ち直す途中で行がなくなっても、勝手に補わない。
#[test]
fn a_heading_erased_while_typing_is_not_filled_in() {
    let mut ui = Ui::named("買い物.md", "# 買い物\n卵");
    ui.retitle("");
    for _ in 0.."# ".len() {
        ui.key(Key::Backspace);
        ui.wait(1.0);
    }
    assert_eq!(ui.text(), "\n卵");
    ui.typed("# 新しい");
    ui.leave_title();
    assert_eq!((ui.text(), ui.files_there()), ("# 新しい\n卵", vec!["新しい.md".to_owned()]));

    // すべて消した新しいメモは、ファイルにしない。
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.rt.state.edit.set_selection(0, ui.text().len());
    ui.key(Key::Backspace);
    ui.rt.window_focus(false);
    ui.wait(1.0);
    assert_eq!((ui.text(), ui.files_there()), ("", vec!["t.md".to_owned()]));
}

/// 題名の行をなくしたメモに、書いていない題名を足さず、付けた名前も変えない。
#[test]
fn a_removed_heading_changes_neither_text_nor_name() {
    type Act = fn(&mut Ui);
    let edits: [(Act, &str); 3] = [
        (
            |ui| {
                ui.rt.state.edit.set_selection(0, "# Foo\n".len());
                ui.key(Key::Backspace);
            },
            "body",
        ),
        (
            |ui| {
                ui.rt.state.edit.set_caret(0);
                ui.typed("#");
            },
            "## Foo\nbody",
        ),
        (
            |ui| {
                ui.rt.state.edit.set_caret(0);
                ui.typed("上");
                ui.key(Key::Enter);
            },
            "上\n# Foo\nbody",
        ),
    ];
    // ⌘O で名前を付けて作ったメモは、作ったときに題名が決まっている。
    let starts: [fn() -> Ui; 2] = [
        || Ui::named("Foo.md", "# Foo\nbody"),
        || {
            let mut ui = Ui::named("t.md", "");
            ui.go_to("Foo");
            ui.key(Key::Enter);
            fs::remove_file(ui.notes().join("t.md")).unwrap();
            ui.typed("body");
            assert_eq!(ui.text(), "# Foo\nbody");
            ui
        },
    ];
    let leaves: [Act; 2] = [|ui| ui.command('n'), |ui| ui.rt.window_focus(false)];
    for start in starts {
        for (edit, want) in edits {
            for leave in leaves {
                let mut ui = start();
                edit(&mut ui);
                assert_eq!(ui.text(), want);
                leave(&mut ui);
                ui.wait(1.0);
                assert_eq!(
                    (ui.files_there(), ui.read("Foo.md")),
                    (vec!["Foo.md".to_owned()], want.to_owned())
                );
            }
        }
    }

    // 新しいメモも、1 度題名が決まった後は同じ。
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.typed("買い物");
    ui.key(Key::Enter);
    ui.typed("卵");
    ui.wait(1.0);
    ui.rt.state.edit.set_selection(0, "# 買い物\n".len());
    ui.key(Key::Backspace);
    ui.rt.window_focus(false);
    assert_eq!((ui.text(), ui.read("買い物.md")), ("卵", "卵".to_owned()));
    assert_eq!(ui.files_there(), ["t.md", "買い物.md"]);
}

/// ⌘O で付けた名前は、初めの保存ができなくても残す。
#[cfg(unix)]
#[test]
fn a_name_given_to_a_new_note_stays_when_it_cannot_be_saved() {
    let mut ui = Ui::with("a");
    set_mode(&ui.notes(), 0o555);
    if fs::write(ui.notes().join("x"), "").is_ok() {
        return set_mode(&ui.notes(), 0o755); // root
    }
    ui.go_to("Foo");
    ui.key(Key::Enter);
    let failed = matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_)));
    set_mode(&ui.notes(), 0o755);
    assert!(failed && !ui.notes().join("Foo.md").exists());
    ui.typed("body");
    ui.rt.state.edit.set_selection(0, "# Foo\n".len());
    ui.key(Key::Backspace);
    ui.rt.window_focus(false);
    assert_eq!((ui.files_there(), ui.read("Foo.md")), (vec!["Foo.md".into(), "t.md".into()], "body".into()));
}

/// 題名の行がない間に窓を離れても、外で本文が変わっても、後で打った題名には付いていく。
#[test]
fn a_heading_typed_after_removing_the_old_one_renames() {
    type Act = fn(&mut Ui);
    let betweens: [(Act, &str); 3] = [
        (|_| {}, "body"),
        (
            |ui| {
                fs::write(ui.notes().join("Foo.md"), "outside").unwrap();
                ui.rt.state.check_disk();
                assert!(ui.rt.state.notice.is_none());
            },
            "outside",
        ),
        (
            |ui| {
                let end = ui.text().len();
                ui.rt.state.edit.set_caret(end);
                ui.typed("!");
                fs::write(ui.notes().join("Foo.md"), "outside").unwrap();
                set_age(&ui.notes().join("Foo.md"), true);
                ui.command('s');
                assert!(matches!(ui.rt.state.notice, Some(Notice::Conflict(_))));
            },
            "outside",
        ),
    ];
    for (between, body) in betweens {
        let mut ui = Ui::named("Foo.md", "# Foo\nbody");
        ui.rt.state.edit.set_selection(0, "# Foo\n".len());
        ui.key(Key::Backspace);
        ui.rt.window_focus(false);
        ui.rt.window_focus(true);
        assert_eq!(ui.read("Foo.md"), "body");
        between(&mut ui);
        ui.rt.window_focus(false);
        ui.rt.window_focus(true);
        assert_eq!((ui.text(), ui.read("Foo.md")), (body, body.to_owned()));
        ui.rt.state.edit.set_caret(0);
        ui.typed("# Bar");
        ui.key(Key::Enter);
        ui.wait(0.1);
        assert_eq!(ui.open_file(), ui.notes().join("Bar.md"));
        assert_eq!(ui.read("Bar.md"), format!("# Bar\n{body}"));
        assert!(!ui.notes().join("Foo.md").exists());
    }
}

/// 貼った文章に題名がない新しいメモには、自動で保存した後でも、外で本文が変わった後でも、題名を足す。
#[test]
fn pasted_lines_get_a_title_even_after_saving() {
    for (saved, outside) in [(false, false), (true, false), (true, true)] {
        let mut ui = Ui::with("a");
        ui.command('n');
        ui.rt.paste_content(ClipboardContent::new("一行目\n二行目"));
        ui.rt.frame(0.0);
        let mut body = "一行目\n二行目";
        if saved {
            ui.wait(1.0);
            assert_eq!(ui.read("無題 1.md"), body);
        }
        if outside {
            body = "外の行\n二行目";
            ui.outside(body);
            ui.rt.state.check_disk();
        }
        ui.rt.window_focus(false);
        assert_eq!((ui.text(), ui.read("無題 1.md")), (&*format!("# 無題 1\n{body}"), ui.text().to_owned()));
        assert_eq!(ui.files_there(), ["t.md", "無題 1.md"]);
    }
}

#[test]
fn a_title_is_added_below_the_settings() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.rt.state.edit = rune::TextEdit::new("---\ntags: a\n---\n本文");
    ui.rt.state.edit.focused = true;
    ui.rt.state.edit.set_caret("---\nta".len());
    ui.rt.window_focus(false);
    assert_eq!(ui.text(), "---\ntags: a\n---\n# 無題 1\n本文");
    assert_eq!(ui.rt.state.edit.focus, "---\nta".len());
    assert_eq!(ui.read("無題 1.md"), ui.text());

    // 題名の上にある設定に移っても、題名を離れたことになる。
    let mut ui = Ui::named("題.md", "---\ntags: a\n---\n# 題\n本文");
    ui.retitle("新しい");
    ui.key(Key::Up);
    ui.wait(0.1);
    assert_eq!(ui.files_there(), ["新しい.md"]);
}

#[test]
fn a_taken_title_gets_a_number_and_keeps_its_text() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    fs::write(ui.notes().join("買い物.md"), "前からある").unwrap();
    ui.retitle("買い物");
    ui.leave_title();
    assert_eq!(ui.open_file(), ui.notes().join("買い物 2.md"));
    assert_eq!((ui.read("買い物 2.md"), ui.read("買い物.md")), ("# 買い物\n卵".into(), "前からある".into()));
    assert_eq!(ui.files_there(), ["買い物 2.md", "買い物.md"]);
}

#[test]
fn only_the_case_can_change() {
    let mut ui = Ui::named("note.md", "# note\n卵");
    ui.retitle("Note");
    ui.leave_title();
    assert_eq!((ui.files_there(), ui.open_file()), (vec!["Note.md".into()], &*ui.notes().join("Note.md")));
}

#[test]
fn undo_brings_the_old_name_back() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    ui.retitle("買い物");
    ui.leave_title();
    assert_eq!(ui.files_there(), ["買い物.md"]);
    ui.command('z');
    assert_eq!(ui.text(), "# 題\n卵");
    ui.leave_title();
    ui.rt.window_focus(false);
    assert_eq!((ui.files_there(), ui.read("題.md")), (vec!["題.md".into()], "# 題\n卵".into()));
}

#[test]
fn composing_in_the_title_does_not_rename() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    let end = "# 題".len();
    ui.rt.state.edit.set_selection(end, end);
    ui.rt.frame(0.0);
    ui.composing("めい");
    ui.wait(3.0);
    assert_eq!(ui.files_there(), ["題.md"]);
    ui.typed("名");
    ui.wait(1.0);
    assert_eq!((ui.files_there(), ui.read("題.md")), (vec!["題.md".into()], "# 題名\n卵".into()));
    ui.leave_title();
    assert_eq!(ui.files_there(), ["題名.md"]);
}

#[test]
fn names_given_elsewhere_stay() {
    let today = jiff::ZonedDateTime::now().strftime("%Y-%m-%d").to_string();
    let daily = format!("daily/{today}.md");
    for (name, text) in [
        ("t.md", "# 題\n卵"),
        (daily.as_str(), &format!("# {today}\n卵")),
        ("買い物 (競合 2026-12-22 153045).md", "# 買い物\n卵"),
        ("買い物.txt", "# 買い物\n卵"),
        ("../外.md", "# 外\n卵"),
    ] {
        for title in ["新しい", ""] {
            let mut ui = Ui::named(name, text);
            let path = ui.open_file().to_owned();
            ui.retitle(title);
            ui.leave_title();
            ui.rt.window_focus(false);
            assert_eq!((ui.open_file(), ui.text()), (path.as_path(), &*format!("# {title}\n卵")), "{name}");
            assert_eq!(fs::read_to_string(&path).unwrap(), ui.text());
        }
    }
    let mut ui = Ui::with("一行目");
    ui.typed("だけ");
    ui.click("new");
    assert_eq!((ui.files_there(), ui.on_disk()), (vec!["t.md".into()], "一行目だけ".into()));
}

#[test]
fn a_dated_note_is_renamed_only_after_its_title_changes() {
    let name = "2026-12-29 192344.md";
    let mut ui = Ui::named(name, "# 題\n卵");
    ui.typed("と牛乳");
    ui.rt.state.edit.set_selection("# 題".len(), "# 題".len());
    ui.rt.frame(0.0);
    ui.leave_title();
    ui.rt.window_focus(false);
    assert_eq!((ui.files_there(), ui.read(name)), (vec![name.into()], "# 題\n卵と牛乳".into()));
    ui.retitle("買い物");
    ui.leave_title();
    assert_eq!(ui.files_there(), ["買い物.md"]);
}

#[test]
fn saving_with_the_key_leaves_the_title_alone() {
    let mut ui = Ui::named("買い物.md", "# 買い物\n卵");
    ui.retitle("");
    ui.command('s');
    assert_eq!((ui.text(), ui.read("買い物.md")), ("# \n卵", "# \n卵".into()));
    assert_eq!(ui.files_there(), ["買い物.md"]);
}

#[test]
fn leaving_the_window_or_quitting_renames() {
    type Leave = fn(&mut Ui);
    let ways: [Leave; 3] = [
        |ui| ui.rt.window_focus(false),
        |ui| _ = ui.rt.request_quit(rune::QuitReason::User),
        |ui| ui.click("recent-0"),
    ];
    for leave in ways {
        let mut ui = Ui::with("a");
        ui.command('n');
        ui.typed("買い物");
        leave(&mut ui);
        assert_eq!(
            (ui.files_there(), ui.read("買い物.md")),
            (vec!["t.md".into(), "買い物.md".into()], "# 買い物".into())
        );
    }
}

/// 同期で移動として伝えるために、つないでいる間だけ、変えた名前を覚える。
#[test]
fn renames_are_remembered_only_while_syncing() {
    let renames = |ui: &Ui| fs::read_to_string(ui.dir.path().join("cfg/renames.txt")).ok();
    let mut ui = Ui::named("題.md", "# 題\n卵");
    ui.retitle("買い物");
    ui.leave_title();
    assert_eq!((ui.files_there(), renames(&ui)), (vec!["買い物.md".into()], None));

    let cloud = Cloud::new();
    let mut ui = Ui::connected("# t\n卵", &cloud);
    // 大文字と小文字だけの変更は、同期では同じ名前。
    ui.retitle("T");
    ui.leave_title();
    assert_eq!((ui.files_there(), renames(&ui)), (vec!["T.md".into()], None));
    ui.key(Key::Up);
    ui.retitle("買い物");
    ui.leave_title();
    assert_eq!(renames(&ui).as_deref(), Some("t.md\t買い物.md\n"));
    // 前の名前を 1 度も送っていなければ、同期の後に忘れる。
    ui.sync_now();
    assert_eq!(renames(&ui), None);

    // 覚えられなくても、名前は変える。
    let cloud = Cloud::new();
    let mut ui = Ui::connected("# t\n卵", &cloud);
    fs::create_dir(ui.dir.path().join("cfg/renames.txt")).unwrap();
    ui.retitle("買い物");
    ui.leave_title();
    assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["買い物.md".into()], &None));
}

#[cfg(unix)]
#[test]
fn a_failed_rename_keeps_the_text() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    let failed = |ui: &Ui| matches!(ui.rt.state.notice, Some(Notice::RenameFailed(_)));
    ui.retitle("買い物");
    set_mode(&ui.notes(), 0o555);
    if fs::write(ui.notes().join("x"), "").is_ok() {
        return set_mode(&ui.notes(), 0o755); // root
    }
    ui.leave_title();
    let first = (failed(&ui), ui.files_there(), ui.read("題.md"));
    set_mode(&ui.notes(), 0o755);
    assert_eq!(first, (true, vec!["題.md".into()], "# 買い物\n卵".into()));
    ui.key(Key::Up);
    ui.leave_title();
    assert_eq!((failed(&ui), ui.files_there()), (false, vec!["買い物.md".into()]));

    // 一覧を読めなければ、空いている名前が分からない。別のメモに移っても、知らせは残す。
    ui.retitle("別の題");
    set_mode(&ui.notes(), 0o333);
    ui.command('n');
    let second = (failed(&ui), ui.read("買い物.md"));
    set_mode(&ui.notes(), 0o755);
    assert_eq!(second, (true, "# 別の題\n卵".into()));
    assert_eq!(ui.text(), "# 無題 1");
}

/// 名前を変えられない知らせで、まだ読んでいない競合の知らせを消さない。
#[cfg(unix)]
#[test]
fn a_failed_rename_keeps_a_conflict_notice() {
    for notice in [Notice::Conflict, Notice::SyncConflict] {
        let notice = || Some(notice("控え.md".into()));
        let mut ui = Ui::named("題.md", "# 題\n卵");
        ui.rt.state.notice = notice();
        ui.retitle("買い物");
        set_mode(&ui.notes(), 0o555);
        if fs::write(ui.notes().join("x"), "").is_ok() {
            return set_mode(&ui.notes(), 0o755); // root
        }
        ui.leave_title();
        set_mode(&ui.notes(), 0o755);
        assert_eq!((&ui.rt.state.notice, ui.files_there()), (&notice(), vec!["題.md".into()]));
        assert_eq!(ui.read("題.md"), "# 買い物\n卵");
    }
}

/// 変えられなかった名前は、移動として覚えない。
#[cfg(unix)]
#[test]
fn a_failed_rename_is_not_remembered() {
    let cloud = Cloud::new();
    let mut ui = Ui::connected("# t\n卵", &cloud);
    ui.retitle("買い物");
    set_mode(&ui.notes(), 0o555);
    if fs::write(ui.notes().join("x"), "").is_ok() {
        return set_mode(&ui.notes(), 0o755); // root
    }
    ui.leave_title();
    set_mode(&ui.notes(), 0o755);
    assert!(matches!(ui.rt.state.notice, Some(Notice::RenameFailed(_))));
    assert_eq!(
        (ui.files_there(), ui.dir.path().join("cfg/renames.txt").exists()),
        (vec!["t.md".into()], false)
    );
}

/// まだファイルのないメモでも、名前を決められなければ、前の名前で保存して知らせる。
#[cfg(unix)]
#[test]
fn a_new_note_is_saved_even_when_its_name_cannot_be_checked() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.typed("買い物");
    set_mode(&ui.notes(), 0o333);
    let listed = fs::read_dir(ui.notes()).is_ok(); // root なら読める
    ui.key(Key::Enter);
    let failed = matches!(ui.rt.state.notice, Some(Notice::RenameFailed(_)));
    set_mode(&ui.notes(), 0o755);
    if !listed {
        assert!(failed);
        assert_eq!(ui.read("無題 1.md"), "# 買い物\n");
    }
}

#[test]
fn a_note_changed_elsewhere_is_not_renamed_over() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    ui.retitle("買い物");
    fs::write(ui.notes().join("題.md"), "# 題\n外").unwrap();
    ui.leave_title();
    let Some(Notice::Conflict(copy)) = &ui.rt.state.notice else { panic!("{:?}", ui.rt.state.notice) };
    assert_eq!(fs::read_to_string(copy).unwrap(), "# 買い物\n卵");
    assert_eq!((ui.read("題.md"), ui.text()), ("# 題\n外".into(), "# 題\n外"));
    assert_eq!(ui.files_there().len(), 2);

    for title in ["買い物", ""] {
        let mut ui = Ui::named("題.md", "# 題\n卵");
        ui.retitle(title);
        fs::remove_file(ui.notes().join("題.md")).unwrap();
        ui.key(Key::Down);
        assert_eq!(ui.rt.state.notice, Some(Notice::Deleted));
        assert_eq!((ui.text(), ui.files_there().len()), (&*format!("# {title}\n卵"), 0));
    }
}

/// 外で書き換わった題名には、頼まれていないので合わせない。
#[test]
fn a_title_changed_elsewhere_does_not_rename() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    ui.typed("と牛乳");
    fs::write(ui.notes().join("題.md"), "# 外の題\n卵").unwrap();
    set_age(&ui.notes().join("題.md"), true);
    ui.rt.window_focus(false);
    assert!(matches!(ui.rt.state.notice, Some(Notice::Conflict(_))));
    ui.rt.window_focus(false);
    ui.command('n');
    assert_eq!(ui.read("題.md"), "# 外の題\n卵");
}

/// 手元で本文を、外で題名を直した。まとめた後も、どちらの題名にも合わせない。
#[test]
fn a_title_changed_by_a_merge_does_not_rename_the_file() {
    type Leave = fn(&mut Ui);
    let ways: [Leave; 3] = [|ui| ui.rt.window_focus(false), |ui| ui.command('n'), |ui| ui.command('s')];
    for leave in ways {
        // 番号の付いた名前も、題名だけの名前に直さない
        for name in ["題.md", "題 2.md"] {
            let mut ui = Ui::named(name, "# 題\n卵\n牛乳\n");
            ui.typed("パン");
            ui.outside("# 外の題\n卵\n牛乳\n");
            leave(&mut ui);
            ui.command('n');
            ui.wait(1.0);
            assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec![name.to_owned()], &None));
            assert_eq!(ui.read(name), "# 外の題\n卵\n牛乳\nパン");
        }
    }
}

/// 題名を直している間に、外で本文だけが変わっても、離れたら名前を合わせる。
#[test]
fn a_reload_while_editing_the_title_still_renames() {
    for (title, want) in [("買い物", "買い物"), ("", "無題 1")] {
        // 比べきれないほど足されると、入れ替わった後のキャレットは、もう題名の行にない。
        let long = format!("---\n{}---\n", "tags: abcdefgh\n".repeat(2000));
        for (above, leaves) in [("", true), ("---\ntags: abcdefgh\n---\n", true), (&*long, false)] {
            let mut ui = Ui::named("題.md", "# 題\n卵");
            ui.retitle(title);
            ui.wait(1.0);
            assert_eq!(ui.read("題.md"), format!("# {title}\n卵"));
            fs::write(ui.notes().join("題.md"), format!("{above}# {title}\n外")).unwrap();
            ui.rt.state.check_disk();
            assert_eq!(ui.text(), format!("{above}# {title}\n外"));
            if leaves {
                ui.wait(1.0);
                assert_eq!(ui.files_there(), ["題.md"], "題名の行にいる間は変えない");
                ui.leave_title();
            }
            ui.wait(1.0);
            let name = format!("{want}.md");
            assert_eq!(ui.files_there(), [name.as_str()], "{title:?} {above:?}");
            assert_eq!(ui.read(&name), format!("{above}# {want}\n外"));
        }
    }
}

/// 競合で入れ替わった内容の題名が、もう保存してあった題名なら、離れたときに名前を合わせる。
#[test]
fn a_conflict_with_the_saved_title_still_renames() {
    for leaves_first in [false, true] {
        let mut ui = Ui::named("題.md", "# 題\n卵");
        ui.retitle("買い物");
        ui.wait(1.0);
        // 題名の行にキャレットを残したまま、本文を足す。
        let (caret, end) = (ui.rt.state.edit.focus, ui.text().len());
        ui.rt.state.edit.set_caret(end);
        ui.rt.state.edit.insert("と牛乳");
        ui.rt.state.edit.set_caret(caret);
        fs::write(ui.notes().join("題.md"), "# 買い物\n外").unwrap();
        set_age(&ui.notes().join("題.md"), true);
        if !leaves_first {
            ui.command('s');
            assert!(matches!(ui.rt.state.notice, Some(Notice::Conflict(_))));
        }
        ui.leave_title();
        ui.wait(1.0);
        let Some(Notice::Conflict(copy)) = &ui.rt.state.notice else { panic!("{:?}", ui.rt.state.notice) };
        assert_eq!(fs::read_to_string(copy).unwrap(), "# 買い物\n卵と牛乳");
        assert_eq!(ui.open_file(), ui.notes().join("買い物.md"));
        assert_eq!((ui.read("買い物.md"), ui.files_there().len()), ("# 買い物\n外".into(), 2));
    }
}

#[test]
fn lists_and_history_follow_the_new_name() {
    let mut ui = Ui::with("a");
    let (old, new) = (ui.notes().join("題.md"), ui.notes().join("買い物.md"));
    fs::write(&old, "# 題\n卵").unwrap();
    ui.open(&old);
    ui.rt.state.toggle_pin(&old);
    ui.retitle("買い物");
    // 題名を打った直後に切り替えても、戻れる。
    ui.open(&ui.note());
    assert!(new.is_file() && !old.exists());
    assert_eq!(ui.rt.state.pins.entries(), std::slice::from_ref(&new));
    assert_eq!(ui.rt.state.recent.entries(), [ui.note(), new.clone()]);
    ui.rt.state.travel(false);
    assert_eq!(ui.open_file(), new);

    // 開いているメモの前後の履歴も、名前に付いていく。
    let newer = ui.notes().join("新しい.md");
    ui.rt.state.travel(true);
    ui.open(&new);
    ui.open(&ui.note());
    ui.open(&new);
    ui.retitle("新しい");
    ui.leave_title();
    ui.rt.state.travel(false);
    assert_eq!(ui.open_file(), ui.note());
    ui.rt.state.travel(false);
    assert_eq!(ui.open_file(), newer);

    let end = ui.text().len();
    ui.rt.state.edit.set_selection(end, end);
    ui.rt.paste_content(ClipboardContent::new("").with_image(png()));
    ui.wait_for("image-0");
}

/// 題名を打った直後に、自分の行や、自分の中の見つかったところを押しても開ける。
#[test]
fn a_note_can_be_picked_right_after_its_title_changes() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    ui.retitle("買い物");
    ui.click("recent-0");
    assert_eq!((ui.rt.state.notice.as_ref(), ui.files_there()), (None, vec!["買い物.md".to_owned()]));
    assert_eq!((ui.open_file(), ui.text()), (&*ui.notes().join("買い物.md"), "# 買い物\n卵"));

    ui.search("卵");
    ui.click("hit-0");
    ui.retitle("新しい");
    ui.rt.update(|s, tx| s.open_hit(0, tx));
    ui.rt.frame(0.0);
    assert_eq!((ui.rt.state.notice.as_ref(), ui.files_there()), (None, vec!["新しい.md".to_owned()]));
    let found = ui.text().find('卵').unwrap();
    assert_eq!(ui.rt.state.edit.range(), (found, found + '卵'.len_utf8()));
}

/// 空の題名を補うと後ろがずれるが、入ったセルはそのまま書ける。
#[test]
fn a_cell_stays_open_when_the_title_is_filled_in() {
    let mut ui = Ui::named("題.md", "# 題\n\n| a | b |\n| --- | --- |\n| 1 | 2 |");
    ui.rt.state.step_out(0);
    ui.retitle("");
    let at = ui.text().find('1').unwrap();
    ui.rt.state.edit.set_caret(at);
    ui.rt.state.enter_table_at_caret();
    ui.wait(0.1);
    ui.typed("9");
    ui.wait(1.0);
    assert_eq!(ui.text(), "# 無題 1\n\n| a | b |\n| --- | --- |\n| 91 | 2 |");
    assert_eq!((ui.files_there(), ui.read("無題 1.md")), (vec!["無題 1.md".into()], ui.text().to_owned()));
}

/// 絵文字を選んでいる間は、まだ題名を書いている。
#[test]
fn picking_an_emoji_for_the_title_does_not_rename() {
    let mut ui = Ui::named("題.md", "# 題\n卵");
    ui.retitle("");
    ui.command('e');
    ui.wait(1.0);
    assert_eq!((ui.text(), ui.files_there()), ("# \n卵", vec!["題.md".to_owned()]));
    ui.key(Key::Escape);
    ui.typed("買い物");
    ui.leave_title();
    assert_eq!(ui.files_there(), ["買い物.md"]);
}

/// 初めて保存する前に同じ名前のファイルが届いても、関係のないメモとの競合にしない。
#[test]
fn a_new_note_makes_way_for_a_file_that_arrives_first() {
    let mut ui = Ui::with("a");
    ui.command('n');
    fs::write(ui.notes().join("無題 1.md"), "# 届いた").unwrap();
    // 触る前に気づいても、画面を届いた内容に入れ替えない。
    ui.rt.state.check_disk();
    assert_eq!(ui.text(), "# 無題 1");
    ui.key(Key::Enter);
    ui.typed("手元");
    ui.wait(1.0);
    assert!(ui.rt.state.notice.is_none(), "{:?}", ui.rt.state.notice);
    assert_eq!((ui.read("無題 1.md"), ui.text()), ("# 届いた".into(), "# 無題 1\n手元"));
    assert_eq!(ui.files_there(), ["t.md", "無題 1 2.md", "無題 1.md"]);

    // 保存の直前に届いたとき。
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.key(Key::Enter);
    ui.typed("手元");
    fs::write(ui.notes().join("無題 1.md"), "# 届いた").unwrap();
    ui.command('s');
    assert!(ui.rt.state.notice.is_none(), "{:?}", ui.rt.state.notice);
    assert_eq!((ui.read("無題 1.md"), ui.read("無題 1 2.md")), ("# 届いた".into(), "# 無題 1\n手元".into()));

    // 1 度ファイルになったメモは、外で消えた後に別のものができたら、競合にする。
    let path = ui.open_file().to_owned();
    fs::remove_file(&path).unwrap();
    ui.rt.state.check_disk();
    ui.typed("続き");
    fs::write(&path, "# 別").unwrap();
    set_age(&path, false);
    ui.command('s');
    assert_eq!(ui.rt.state.notice, None, "書き終わるのを待つ間は、消えたとも言わない");
    set_age(&path, true);
    ui.command('s');
    assert!(matches!(ui.rt.state.notice, Some(Notice::Conflict(_))), "{:?}", ui.rt.state.notice);
    assert_eq!(fs::read_to_string(&path).unwrap(), "# 別");
}

#[test]
fn tab_moves_from_the_title_to_the_body() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.key(Key::Tab);
    ui.typed("本文");
    assert_eq!(ui.text(), "# 無題 1\n本文", "題名を選んだままでも、消さない");
    ui.command('n');
    ui.typed("議事録");
    ui.key(Key::Tab);
    ui.typed("本文");
    assert_eq!(ui.text(), "# 議事録\n本文");

    // もう本文があれば、その始まりに移る。
    let src = "---\ntags: a\n---\n# 題\n\n本文\n# 次";
    let mut ui = Ui::with(src);
    let title = src.find("題").unwrap();
    ui.rt.state.edit.set_selection(title, title);
    ui.key(Key::Tab);
    assert_eq!((ui.text(), ui.rt.state.edit.focus), (src, src.find("本文").unwrap()));

    // 題名でない見出しでは、これまでどおり字下げする。
    ui.rt.state.edit.set_selection(src.len(), src.len());
    ui.key(Key::Tab);
    assert_eq!(ui.text(), format!("{src}\t"));
}

#[test]
fn the_untitled_heading_follows_the_language() {
    let Ui { rt, dir } = Ui::with("a");
    drop(rt);
    let mut ui = Ui::start(dir, "en-US");
    ui.command('n');
    assert_eq!(ui.text(), "# Untitled 1");
}

#[test]
fn pasting_into_a_new_note_keeps_long_text_out_of_the_title() {
    let table = "| a | b |\n| --- | --- |\n| 1 | 2 |";
    for (pasted, want) in [
        ("買い物 #1 [急ぎ]", "# 買い物 #1 [急ぎ]".to_owned()),
        ("一行目\n二行目", "一行目\n二行目".to_owned()),
        ("# 題", "# 題".to_owned()),
        (table, format!("{table}\n\n")),
    ] {
        let mut ui = Ui::with("a");
        ui.command('n');
        ui.rt.paste_content(ClipboardContent::new(pasted));
        ui.rt.frame(0.0);
        assert_eq!(ui.text(), want);
        ui.command('z');
        assert_eq!(ui.text(), "# 無題 1", "1 回で戻る");
    }
    // 見出しを打った後は、ふつうに貼る。
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.typed("題");
    ui.rt.paste_content(ClipboardContent::new("一\n二"));
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "# 題一\n二");
}

#[test]
fn opens_a_file_outside_the_folder() {
    let mut ui = Ui::with("a");
    let outside = ui.dir.path().join("外.md");
    fs::write(&outside, "外の文").unwrap();
    ui.shift_command('o');
    ui.answer_dialog(&outside);
    assert_eq!(ui.text(), "外の文");
    assert_eq!(ui.rt.state.recent.entries()[0], outside);
}

#[test]
fn non_utf8_is_refused_and_the_current_note_stays() {
    let mut ui = Ui::with("a");
    let bad = ui.notes().join("sjis.md");
    fs::write(&bad, [0x93, 0xfa]).unwrap();
    ui.shift_command('o');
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
    assert_eq!(ui.text(), "\t- a");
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
    ui.click_at(r[0] + 22.0, r[1] + 13.0);
    assert_eq!(ui.text(), "- [x] 買い物\n\n下の行");
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), "- [x] 買い物\n\n下の行");
    ui.typed("!");
    assert_eq!(ui.text(), "- [x] 買い物\n\n下の行!", "キャレットは動かない");
    ui.click_at(r[0] + 80.0, r[1] + 13.0);
    assert!(ui.text().starts_with("- [x]"), "文章のクリックでは切り替えない");
}

#[test]
fn command_enter_cycles_the_line() {
    let enter = Mods { cmd: true, ..Mods::default() };
    let mut ui = Ui::with("- [ ] a\n買い物");
    for want in ["- 買い物", "- [ ] 買い物", "- [x] 買い物", "- 買い物"] {
        ui.chord(Key::Enter, enter);
        assert_eq!(ui.text(), format!("- [ ] a\n{want}"));
    }
    ui.command('z');
    assert_eq!(ui.text(), "- [ ] a\n- [x] 買い物", "1 回ずつ戻る");
    ui.typed("!");
    assert_eq!(ui.text(), "- [ ] a\n- [x] 買い物!", "キャレットは文字についていく");
    ui.command('a');
    ui.chord(Key::Enter, enter);
    assert_eq!(ui.text(), "- [x] a\n- [x] 買い物!");
}

#[test]
fn command_l_makes_a_task_then_checks_it() {
    let mut ui = Ui::with("牛乳");
    for want in ["- [ ] 牛乳", "- [x] 牛乳", "- [ ] 牛乳"] {
        ui.command('l');
        assert_eq!(ui.text(), want);
    }
    ui.typed("!");
    assert_eq!(ui.text(), "- [ ] 牛乳!", "キャレットは文字についていく");

    ui.command('n');
    ui.command('l');
    ui.typed("卵");
    assert_eq!(ui.text(), "# 無題 1\n- [ ] 卵", "新しいメモでは、見出しの下に作る");
}

#[test]
fn lines_are_deleted_indented_and_linked() {
    let mut ui = Ui::with("あい\nうえ\nおか");
    ui.command('d');
    assert_eq!(ui.text(), "あい\nうえ");
    ui.command(']');
    assert_eq!(ui.text(), "あい\n\tうえ");
    ui.command('[');
    assert_eq!(ui.text(), "あい\nうえ");
    ui.shift_command('k');
    assert_eq!(ui.text(), "あい");
    ui.command('z');
    assert_eq!(ui.text(), "あい\nうえ");
    ui.command('k');
    ui.typed("x");
    assert_eq!(ui.text(), "あい\nうえ[x]()");
}

#[test]
fn line_keys_leave_tables_and_search_fields_alone() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-0");
    for c in ['l', 'd', ']', '['] {
        ui.command(c);
        assert_eq!(ui.text(), TABLE, "{c}");
    }
    let mut ui = Ui::with("a");
    ui.command('f');
    for c in ['l', 'd', ']', 'k'] {
        ui.command(c);
        assert_eq!(ui.text(), "a", "{c}");
    }
    assert!(ui.rt.state.within.open);
}

#[test]
fn copying_without_a_selection_takes_the_line() {
    let mut ui = Ui::with("あ\nい");
    let clipboard = rune::clipboard::memory();
    ui.rt.use_clipboard(&clipboard);
    ui.command('c');
    assert_eq!(clipboard.content().unwrap().text(), "い\n");
    ui.rt.paste_content(clipboard.content().unwrap());
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "あ\nい\nい", "行の途中に割り込まない");
    ui.command('x');
    assert_eq!(ui.text(), "あ\nい");
    ui.command('a');
    ui.command('c');
    assert_eq!(clipboard.content().unwrap().text(), "あ\nい", "選んでいれば、その文字だけ");
}

#[test]
fn option_enter_opens_the_link_at_the_caret() {
    let mut ui = Ui::with("字 https://x.jp/a");
    let alt = Mods { alt: true, ..Mods::default() };
    ui.chord(Key::Enter, alt);
    assert_eq!(ui.rt.take_url_requests(), ["https://x.jp/a"]);
    assert_eq!(ui.text(), "字 https://x.jp/a");
}

#[test]
fn command_s_saves_at_once() {
    let mut ui = Ui::with("a");
    ui.typed("b");
    ui.command('s');
    assert_eq!(ui.on_disk(), "ab");
}

#[test]
fn a_nested_task_is_clicked_where_it_is_drawn() {
    let mut ui = Ui::with("- a\n    - [ ] b\n\nc");
    let r = ui.rect("editor");
    ui.click_at(r[0] + 62.0, r[1] + 40.0);
    assert_eq!(ui.text(), "- a\n    - [x] b\n\nc");
}

#[test]
fn backspace_after_a_mark_removes_only_what_is_seen() {
    let mut ui = Ui::with("- [ ] ");
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "- [ ]");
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
    one_letter("文章", &line.repeat(1000));
    one_letter("箇条書き", &"- [ ] これは **太字** を含む項目\n  - 入れ子の項目\n".repeat(500));
    let table = format!("あ\n\n| 日付 | 名前 |\n|---|---|\n{}", "| 1/2 | これの品目 |\n".repeat(1000));
    one_letter_at("表の上", &table, 0);
    one_letter_at("表の中", &table, table.find("1/2").unwrap());
}

fn one_letter(name: &str, text: &str) {
    let ms = one_letter_at(name, text, text.len());
    assert!(ms <= 4.0);
}

fn one_letter_at(name: &str, text: &str, at: usize) -> f64 {
    let mut ui = Ui::with(text);
    if at < text.len() {
        ui.rt.state.step_out(at);
        ui.rt.state.enter_table_at_caret();
    }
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
    println!("1,000 行の{name}での 1 文字: 中央値 {:.1} ms、最大 {:.1} ms", ms[20], ms[39]);
    assert!(ui.text().contains(&"あ".repeat(40)));
    ms[20]
}

/// `cargo test --release --test ui -- --ignored within_cost --nocapture`
#[test]
#[ignore = "計測。release で動かす"]
fn within_cost() {
    let line = "これは **太字** と [リンク](https://example.com) を含む行です。\n";
    let rows = |n| {
        let row = "| 1/2 | これの品目 | 120 | それとこれ |\n";
        format!("| 日付 | 名前 | 値段 | メモ |\n|---|---|---|---|\n{}\n", row.repeat(n))
    };
    // scripts/measure-obsidian.mjs の `find` と同じ文章と言葉。
    for (name, text, word) in [
        ("1,000 行の文章", line.repeat(1000), "太字"),
        ("10,000 行の文章", line.repeat(10000), "太字"),
        ("100 行の表", rows(100), "品目"),
        ("1,000 行の表", rows(1000), "品目"),
    ] {
        for word in ["目印七", word] {
            find_and_replace(name, &format!("{text}目印七\n"), word);
        }
    }
}

fn find_and_replace(name: &str, text: &str, word: &str) {
    let timed = |ui: &mut Ui, act: &mut dyn FnMut(&mut Ui)| {
        let t = std::time::Instant::now();
        act(ui);
        ui.rt.frame(0.001);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        // 次に押すまでに、前の動きは終わっている。
        ui.wait(0.4);
        ms
    };
    let median = |mut ms: Vec<f64>| {
        ms.sort_by(f64::total_cmp);
        ms[ms.len() / 2]
    };
    let command = Mods { cmd: true, ..Mods::default() };
    let (mut base, mut find, mut next, mut one, mut all) = (vec![], vec![], vec![], vec![], vec![]);
    let count = text.matches(word).count();
    for _ in 0..3 {
        let mut ui = Ui::with(text);
        ui.rt.state.edit.set_selection(0, 0);
        ui.wait(0.2);
        base.extend((0..5).map(|_| timed(&mut ui, &mut |ui| ui.key(Key::Right))));
        ui.command('f');
        ui.wait(0.2);
        find.push(timed(&mut ui, &mut |ui| {
            ui.rt.ime(Ime::Commit(word.into()));
        }));
        next.extend((0..5).map(|_| timed(&mut ui, &mut |ui| ui.key(Key::Enter))));
        ui.open_replace();
        ui.typed("新");
        ui.wait(0.2);
        if count > 1 {
            ui.key(Key::Enter);
            let left = ui.text().matches(word).count();
            one.push(timed(&mut ui, &mut |ui| ui.key(Key::Enter)));
            assert_eq!(ui.text().matches(word).count(), left - 1);
        }
        all.push(timed(&mut ui, &mut |ui| ui.chord(Key::Enter, command)));
        assert_eq!((ui.text().matches(word).count(), ui.text().matches('新').count()), (0, count), "{word}");
    }
    let one = if one.is_empty() { "-".into() } else { format!("{:.1}", median(one)) };
    println!(
        "{name}、{count} か所: 右へ {:.1} ms、探す {:.1} ms、次へ {:.1} ms、1 つ置換 {one} ms、すべて置換 {:.1} ms",
        median(base),
        median(find),
        median(next),
        median(all)
    );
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
fn select_all_leaves_out_the_title() {
    let mut ui = Ui::with("# 題\n\n本文\n二行目");
    let copied = |ui: &mut Ui| {
        ui.command('c');
        ui.rt.take_copy_request().unwrap().content().text().to_owned()
    };
    ui.command('a');
    assert_eq!(copied(&mut ui), "本文\n二行目");
    ui.command('a');
    assert_eq!(copied(&mut ui), "# 題\n\n本文\n二行目", "もう一度押すと題名も");
    ui.command('a');
    ui.key(Key::Backspace);
    ui.command('a');
    ui.key(Key::Backspace);
    ui.typed("新");
    assert!(ui.text().starts_with("# 題"), "本文が空でも題名は選ばない: {:?}", ui.text());

    // 検索欄では、検索の語を選ぶ。
    ui.shift_command('f');
    ui.typed("語");
    ui.command('a');
    ui.typed("別");
    assert_eq!(ui.rt.state.find.query.text, "別");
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

// ---- 外での変更、保存の失敗、終了 ----

#[test]
fn outside_edit_reloads_a_clean_note() {
    let mut ui = Ui::with("一行目\n二行目\n");
    ui.outside("外で直した\n");
    ui.rt.state.check_disk();
    assert_eq!(ui.text(), "外で直した\n");
    assert!(ui.rt.state.notice.is_none());
    ui.typed("!");
    assert_eq!(ui.text(), "外で直した\n!");

    ui.wait(0.4);
    fs::write(ui.note(), "二度目").unwrap();
    ui.rt.window_focus(false);
    ui.rt.window_focus(true);
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "二度目", "窓に戻ったときにも確かめる");
}

#[test]
fn outside_edit_with_local_changes_keeps_both() {
    let mut ui = Ui::with("元");
    ui.typed("+手元");
    ui.outside("外");
    ui.rt.state.check_disk();
    assert_eq!((ui.text(), ui.on_disk().as_str()), ("外", "外"));
    let Some(Notice::Conflict(copy)) = &ui.rt.state.notice else { panic!("{:?}", ui.rt.state.notice) };
    assert!(copy.file_name().unwrap().to_string_lossy().starts_with("t (競合 "));
    assert_eq!(fs::read_to_string(copy).unwrap(), "元+手元");
}

#[test]
fn outside_edit_during_composition_waits() {
    let mut ui = Ui::with("元");
    ui.typed("+");
    ui.composing("へん");
    ui.outside("外");
    ui.rt.state.check_disk();
    ui.wait(1.0);
    assert!(ui.rt.state.edit.is_composing(), "変換を壊さない");
    assert_eq!((ui.text(), ui.on_disk().as_str()), ("元+", "外"));
    ui.typed("変");
    ui.wait(0.4);
    assert_eq!(ui.text(), "外");
    let Some(Notice::Conflict(copy)) = &ui.rt.state.notice else { panic!("{:?}", ui.rt.state.notice) };
    assert_eq!(fs::read_to_string(copy).unwrap(), "元+変");
}

/// 書いている途中に別の行が変わったら、知らせずにまとめ、書いていた文字の前から続けられる。
#[test]
fn a_change_that_arrives_while_typing_is_merged() {
    let mut ui = Ui::with("一\n二\n三");
    ui.typed("四六");
    ui.key(Key::Left);
    ui.outside("足した\n一\n二\n三");
    ui.rt.state.check_disk();
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "足した\n一\n二\n三四六");
    assert_eq!((ui.on_disk().as_str(), &ui.rt.state.notice), (ui.text(), &None));
    assert_eq!(ui.caret(), ui.text().find('六').unwrap());
    ui.typed("五");
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), "足した\n一\n二\n三四五六");
    assert_eq!(ui.files_there(), ["t.md"]);

    // 監視が知らせる前に、自動保存が見つけたとき
    ui.typed("!");
    ui.outside("足した\n一\n二つ目\n三四五六");
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), "足した\n一\n二つ目\n三四五!六");
    assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["t.md".into()], &None));
}

/// ほとんど書き直していても、日付の名前なら同じノート。ほかの名前なら、別のメモかもしれない。
#[test]
fn only_a_daily_note_is_merged_when_little_is_left() {
    for (name, merges) in [("daily/2026-12-28.md", true), ("2026-12-28.md", false), ("daily/a.md", false)] {
        let mut ui = Ui::named(name, "# 2026-12-28\n\n朝\n");
        ui.typed("昼");
        ui.outside("# 2026-12-28\n\n早朝\n");
        ui.rt.state.check_disk();
        assert_eq!(ui.rt.state.notice.is_none(), merges, "{name} {:?}", ui.rt.state.notice);
        let want = if merges { "# 2026-12-28\n\n早朝\n昼" } else { "# 2026-12-28\n\n早朝\n" };
        assert_eq!((ui.text(), &*ui.read(name)), (want, want), "{name}");
    }
}

#[test]
fn the_caret_follows_its_line_when_a_note_is_reloaded() {
    let mut ui = Ui::with("一\n二\n三四");
    ui.key(Key::Left);
    fs::write(ui.note(), "足した\n一\n二\n三四").unwrap();
    ui.rt.state.check_disk();
    assert_eq!(ui.caret(), ui.text().find('四').unwrap());
}

/// 変換中は本文を入れ替えず、確定した後にまとめる。
#[test]
fn a_change_waits_for_the_input_method() {
    let mut ui = Ui::with("一\n二\n三");
    ui.typed("+");
    ui.composing("へん");
    ui.outside("一番\n二\n三");
    ui.rt.state.check_disk();
    ui.wait(1.0);
    assert!(ui.rt.state.edit.is_composing(), "変換を壊さない");
    assert_eq!((ui.text(), ui.on_disk().as_str()), ("一\n二\n三+", "一番\n二\n三"));
    ui.typed("変");
    ui.wait(0.4);
    assert_eq!((ui.text(), ui.on_disk().as_str()), ("一番\n二\n三+変", "一番\n二\n三+変"));
    assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["t.md".into()], &None));
}

/// 書いている途中で止まったファイルと、手元の入力。
fn deferred() -> Ui {
    let mut ui = Ui::with("一\n二\n三\n");
    ui.typed("手元");
    fs::write(ui.note(), "一\n二\n").unwrap();
    set_age(&ui.note(), false);
    ui.rt.state.check_disk();
    ui.rt.frame(0.0);
    assert_eq!((ui.on_disk().as_str(), ui.text()), ("一\n二\n", "一\n二\n三\n手元"));
    assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["t.md".into()], &None));
    assert!(!ui.rt.state.is_saved());
    ui
}

fn conflict_copy(ui: &Ui) -> String {
    let Some(Notice::Conflict(copy)) = &ui.rt.state.notice else { panic!("{:?}", ui.rt.state.notice) };
    fs::read_to_string(copy).unwrap()
}

/// ほかのアプリが書いている間は、触らずに待つ。書き終わったら、待つ間に打った文字もまとめる。
#[test]
fn a_change_still_being_written_is_merged_when_it_is_done() {
    // 窓を離れるのと、⌘S と、検索は、メモを離れることではない
    let betweens: [fn(&mut Ui); 4] =
        [|_| {}, |ui| ui.rt.window_focus(false), |ui| ui.command('s'), |ui| ui.rt.state.flush()];
    for between in betweens {
        let mut ui = deferred();
        between(&mut ui);
        ui.wait(5.0);
        ui.typed("!");
        ui.wait(4.0);
        assert_eq!((ui.on_disk().as_str(), ui.text()), ("一\n二\n", "一\n二\n三\n手元!"));
        ui.outside("一\n二\n三\n外\n");
        ui.wait(0.6);
        assert_eq!((ui.on_disk().as_str(), ui.text()), ("一\n二\n三\n外\n手元!", "一\n二\n三\n外\n手元!"));
        assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["t.md".into()], &None));
        // 次に待つときは、また初めから数える
        ui.typed("?");
        fs::write(ui.note(), "一\n").unwrap();
        set_age(&ui.note(), false);
        ui.wait(5.0);
        assert_eq!((ui.on_disk().as_str(), &ui.rt.state.notice), ("一\n", &None));
    }
}

type Leave = (&'static str, fn(&mut Ui));

/// メモを離れるか、終了する。どれも、外のファイルの様子では止まらない。
const LEAVES: [Leave; 5] = [
    ("new", |ui| {
        ui.command('n');
        assert_eq!(ui.text(), "# 無題 1");
    }),
    ("open", |ui| {
        let other = ui.notes().join("other.md");
        fs::write(&other, "別").unwrap();
        ui.rt.state.open_path(&other);
        assert_eq!((ui.open_file(), ui.text()), (&*other, "別"));
        fs::remove_file(other).unwrap();
    }),
    ("quit", |ui| assert_eq!(ui.rt.request_quit(rune::QuitReason::User), rune::QuitResponse::Quit)),
    ("close", |ui| assert_eq!(ui.rt.request_close(), rune::CloseResponse::Close)),
    ("logout", |ui| {
        assert_eq!(ui.rt.request_quit(rune::QuitReason::SessionEnd), rune::QuitResponse::Quit);
    }),
];

/// 日本語の文字の途中で切れていても、知らせずに待ち、離れても終了しても、打った文字を 1 つの控えに残す。
#[test]
fn a_note_cut_inside_a_character_can_be_left() {
    let theirs = "一\n二\n三\n外\n".as_bytes();
    // ちょうど 3 行目までなら、外では何も変わっていない
    for end in (0..theirs.len()).filter(|end| *end != "一\n二\n三\n".len()) {
        for (name, leave) in LEAVES {
            let mut ui = Ui::with("一\n二\n三\n");
            ui.typed("手元");
            fs::write(ui.note(), &theirs[..end]).unwrap();
            set_age(&ui.note(), false);
            ui.wait(1.0);
            let case = format!("{end} {name} {:?}", ui.rt.state.notice);
            assert_eq!((ui.files_there().len(), &ui.rt.state.notice), (1, &None), "{case}");
            assert_eq!(ui.text(), "一\n二\n三\n手元", "{case}");
            leave(&mut ui);
            assert_eq!(conflict_copy(&ui), "一\n二\n三\n手元", "{case}");
            assert_eq!(fs::read(ui.note()).unwrap(), &theirs[..end], "{case}");
            assert_eq!(ui.files_there().len(), 2, "{case} {:?}", ui.files_there());
        }
    }
}

/// 文字の途中で切れたファイルも、書き終わればまとめる。
#[test]
fn a_note_cut_inside_a_character_is_merged_when_it_is_done() {
    let mut ui = Ui::with("一\n二\n三\n");
    ui.typed("手元");
    fs::write(ui.note(), &"一\n二\n三\n".as_bytes()[..5]).unwrap();
    set_age(&ui.note(), false);
    ui.wait(9.0);
    assert_eq!((ui.text(), &ui.rt.state.notice), ("一\n二\n三\n手元", &None));
    ui.outside("一\n二\n三\n外\n");
    ui.wait(0.6);
    assert_eq!((ui.on_disk().as_str(), ui.text()), ("一\n二\n三\n外\n手元", "一\n二\n三\n外\n手元"));
    assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["t.md".into()], &None));
}

/// 読めないか書けないファイルでも、尋ねずに離れて、打った文字を控えに 1 つ残す。題名を直していても同じ。
#[cfg(unix)]
#[test]
fn a_locked_note_can_be_left() {
    for mode in [0o000, 0o444] {
        for (name, leave) in LEAVES {
            for title in ["題", "買い物"] {
                let mut ui = Ui::named("題.md", "# 題\n卵\n");
                let note = ui.notes().join("題.md");
                set_mode(&note, mode);
                if mode == 0 && fs::read(&note).is_ok() {
                    return; // root
                }
                if title != "題" {
                    ui.retitle(title);
                }
                let end = ui.text().len();
                ui.rt.state.edit.set_caret(end);
                ui.typed("手元");
                ui.wait(1.0);
                assert!(
                    matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_))),
                    "{:?}",
                    ui.rt.state.notice
                );
                leave(&mut ui);
                let case = format!("{mode:o} {name} {title}");
                let Some(Notice::Kept(copy)) = &ui.rt.state.notice else {
                    panic!("{case} {:?}", ui.rt.state.notice)
                };
                assert_eq!(fs::read_to_string(copy).unwrap(), format!("# {title}\n卵\n手元"), "{case}");
                assert!(ui.rt.state.recent.entries().contains(copy), "{case}");
                assert_eq!(ui.files_there().len(), 2, "{case} {:?}", ui.files_there());
                set_mode(&note, 0o644);
                assert_eq!(ui.read("題.md"), "# 題\n卵\n", "{case}");
            }
        }
    }
}

/// 読み直したばかりのファイルに書き足しても、ほかのアプリが書き終わるまで置き換えない。
#[test]
fn typing_after_a_half_written_reload_waits() {
    let mut ui = Ui::with("一\n二\n三\n");
    fs::write(ui.note(), "一\n").unwrap();
    set_age(&ui.note(), false);
    ui.rt.state.check_disk();
    assert_eq!(ui.text(), "一\n");
    ui.typed("手元");
    ui.wait(5.0);
    assert_eq!((ui.on_disk().as_str(), ui.text(), &ui.rt.state.notice), ("一\n", "一\n手元", &None));
    ui.outside("一\n二\n三\n外\n");
    ui.wait(1.0);
    assert_eq!(ui.on_disk(), "一\n二\n三\n外\n手元");
    assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["t.md".into()], &None));
}

/// 本当に UTF-8 でなくなったら、知らせて画面に残す。控えは、離れるときに 1 つだけ作る。
#[test]
fn a_note_that_stays_unreadable_is_kept_on_screen_until_leaving() {
    // しばらく前に変わったか、時計がずれていて、いつまでも書き終わったと分からない
    for settled in [true, false] {
        for (name, leave) in LEAVES {
            let mut ui = Ui::with("元\n");
            ui.typed("手元");
            fs::write(ui.note(), [0x93, 0xfa]).unwrap();
            set_age(&ui.note(), settled);
            ui.wait(if settled { 1.0 } else { 11.0 });
            for _ in 0..3 {
                assert!(
                    matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_))),
                    "{:?}",
                    ui.rt.state.notice
                );
                assert_eq!((ui.text(), ui.files_there().len()), ("元\n手元", 1));
                ui.wait(7.0);
            }
            leave(&mut ui);
            assert_eq!(conflict_copy(&ui), "元\n手元", "{name}");
            assert_eq!(
                (fs::read(ui.note()).unwrap(), ui.files_there().len()),
                (vec![0x93, 0xfa], 2),
                "{name}"
            );
        }
    }
}

/// 題名を直して名前を変えられなくても、開いている間は画面に持ち続け、打ち足しても控えを増やさない。離れるときに 1 つだけ残す。
#[test]
fn a_title_is_not_lost_when_the_file_cannot_be_read() {
    for settled in [true, false] {
        for (name, leave) in LEAVES {
            let mut ui = Ui::named("題.md", "# 題\n卵\n");
            ui.retitle("買い物");
            fs::write(ui.notes().join("題.md"), [0x93, 0xfa]).unwrap();
            set_age(&ui.notes().join("題.md"), settled);
            ui.leave_title();
            let mut text = "# 買い物\n卵\n".to_owned();
            for _ in 0..4 {
                ui.rt.window_focus(false);
                ui.rt.window_focus(true);
                ui.wait(6.0);
                assert!(
                    matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_))),
                    "{:?}",
                    ui.rt.state.notice
                );
                assert_eq!((ui.text(), ui.files_there()), (&*text, vec!["題.md".into()]));
                assert_eq!(ui.open_file(), ui.notes().join("題.md"));
                ui.rt.state.edit.set_selection(text.len(), text.len());
                ui.typed("足");
                text += "足";
            }
            leave(&mut ui);
            assert_eq!(conflict_copy(&ui), text, "{name}");
            assert_eq!(ui.files_there().len(), 2, "{name} {:?}", ui.files_there());
            assert_eq!(fs::read(ui.notes().join("題.md")).unwrap(), [0x93, 0xfa], "{name}");
        }
    }
}

/// 控えに残した後も開いていて、外のファイルが前の中身に戻ったら、画面の内容をふだんどおり保存する。
#[test]
fn a_note_kept_in_a_copy_is_saved_when_the_file_is_back() {
    let mut ui = Ui::with("元\n");
    ui.typed("手元");
    fs::write(ui.note(), [0x93, 0xfa]).unwrap();
    set_age(&ui.note(), true);
    assert_eq!(ui.rt.request_close(), rune::CloseResponse::Close);
    assert_eq!((conflict_copy(&ui).as_str(), ui.text()), ("元\n手元", "元\n手元"));
    ui.outside("元\n");
    ui.rt.state.check_disk();
    ui.rt.frame(0.0);
    assert_eq!((ui.on_disk().as_str(), ui.text()), ("元\n手元", "元\n手元"));
    assert!(ui.rt.state.is_saved() && !ui.rt.state.is_dirty());
    assert_eq!(ui.files_there().len(), 2);
}

#[test]
fn a_change_that_never_settles_leaves_a_copy() {
    let mut ui = deferred();
    ui.wait(9.0);
    assert_eq!((ui.files_there().len(), &ui.rt.state.notice), (1, &None));
    ui.wait(2.0);
    assert_eq!(conflict_copy(&ui), "一\n二\n三\n手元");
    assert_eq!((ui.on_disk().as_str(), ui.text()), ("一\n二\n", "一\n二\n"));
}

/// 待っている間に離れても、終了しても、題名に合わせても、打った文字を失わない。
#[test]
fn leaving_while_a_change_is_being_written_leaves_a_copy() {
    let ways: [fn(&mut Ui); 4] = [
        |ui| ui.command('n'),
        |ui| ui.rt.state.open_path(&ui.notes().join("other.md")),
        |ui| _ = ui.rt.request_quit(rune::QuitReason::User),
        |ui| _ = ui.rt.request_close(),
    ];
    for leave in ways {
        let mut ui = deferred();
        fs::write(ui.notes().join("other.md"), "別").unwrap();
        leave(&mut ui);
        assert_eq!(conflict_copy(&ui), "一\n二\n三\n手元");
        assert_eq!(ui.on_disk(), "一\n二\n");
    }

    let mut ui = Ui::named("題.md", "# 題\n卵\n牛乳\n");
    ui.retitle("買い物");
    fs::write(ui.notes().join("題.md"), "# 題\n卵\n").unwrap();
    set_age(&ui.notes().join("題.md"), false);
    ui.leave_title();
    assert_eq!(conflict_copy(&ui), "# 買い物\n卵\n牛乳\n");
    assert_eq!(ui.read("題.md"), "# 題\n卵\n");
}

#[test]
fn our_own_save_is_not_an_outside_edit() {
    let mut ui = Ui::with("abc");
    ui.key(Key::Left);
    ui.typed("X");
    ui.wait(0.4);
    let caret = ui.rt.state.edit.focus;
    ui.rt.state.check_disk();
    ui.rt.frame(0.0);
    assert_eq!((ui.text(), ui.rt.state.edit.focus), ("abXc", caret));
    ui.command('z');
    assert_eq!(ui.text(), "abc", "取り消しの履歴も残る");
}

#[test]
fn deleted_note_stays_and_returns_on_typing() {
    let mut ui = Ui::with("残る");
    fs::remove_file(ui.note()).unwrap();
    ui.rt.state.check_disk();
    ui.wait(1.0);
    assert!(matches!(ui.rt.state.notice, Some(Notice::Deleted)));
    assert_eq!(ui.text(), "残る");
    assert!(!ui.note().exists());
    ui.typed("!");
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), "残る!");
    assert!(ui.rt.state.notice.is_none());
}

#[test]
fn failed_save_shows_why_and_retries() {
    let mut ui = Ui::with("a");
    fs::remove_dir_all(ui.notes()).unwrap();
    ui.typed("b");
    ui.wait(0.4);
    ui.rt.state.check_disk();
    assert!(
        matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_))),
        "消えた知らせより、保存できないことを優先する"
    );
    assert_eq!(ui.text(), "ab");
    ui.click("notice-close");
    assert!(ui.shown().contains("未保存"), "知らせを閉じても、保存済みとは出さない");
    ui.command('n');
    assert_eq!(ui.text(), "ab", "保存できないまま別のメモに移らない");
    fs::create_dir(ui.notes()).unwrap();
    ui.wait(5.2);
    assert_eq!(ui.on_disk(), "ab");
    assert!(ui.rt.state.notice.is_none());
    assert!(ui.shown().contains("保存済み"));
}

#[test]
fn quitting_with_unsaved_text_asks_first() {
    let broken = || {
        let mut ui = Ui::with("a");
        fs::remove_dir_all(ui.notes()).unwrap();
        ui.typed("b");
        ui.rt.request_quit(rune::QuitReason::User);
        ui.rt.frame(0.0);
        assert!(!ui.rt.quitted() && ui.has("quit-anyway"));
        ui
    };
    let mut ui = broken();
    ui.click("go-back");
    assert!(!ui.has("quit-anyway"));
    ui.typed("c");
    assert_eq!(ui.text(), "abc");
    ui.rt.request_close();
    ui.rt.frame(0.0);
    assert!(ui.has("quit-anyway"), "窓を閉じるときも確かめる");

    let mut ui = broken();
    ui.wait(0.1);
    assert_eq!(ui.focused().as_deref(), Some("go-back"));
    ui.key(Key::Escape);
    assert!(!ui.has("quit-anyway"), "Esc でも戻る");

    let mut ui = broken();
    ui.wait(0.1);
    ui.key(Key::Enter);
    assert!(!ui.has("quit-anyway") && !ui.rt.quitted(), "Enter は安全な方");
    assert_eq!(ui.text(), "ab");

    let mut ui = broken();
    ui.click("quit-anyway");
    assert!(ui.leaving());
    ui.rt.request_quit(rune::QuitReason::User);
    assert!(ui.rt.quitted(), "もう一度は聞かない");

    let mut ui = broken();
    fs::create_dir(ui.notes()).unwrap();
    ui.wait(5.2);
    assert_eq!(ui.on_disk(), "ab");
    assert!(ui.leaving(), "保存できたら、頼まれたとおり終了する");
}

#[test]
fn a_long_notice_wraps_beside_its_button() {
    let ui = Ui::with("a");
    // 日本語の書体がない環境でも、同じように長くなる名前。
    let missing = ui.dir.path().join("long folder name ".repeat(20));
    Config::set_folder(&ui.cfg(), &missing).unwrap();
    let ui = ui.restart();
    let close = ui.rect("notice-close");
    let elements = ui.rt.elements();
    let message =
        elements.iter().find(|e| e.text.as_deref().is_some_and(|t| t.contains("見つかりません"))).unwrap();
    assert!(message.rect[0] + message.rect[2] <= close[0], "{:?} {close:?}", message.rect);
    assert!(message.rect[3] > 30.0, "折り返して全部見せる");
    assert!(close[0] + close[2] <= 900.0);
}

#[test]
fn a_conflict_found_while_leaving_is_still_reported() {
    let mut ui = Ui::with("元");
    ui.typed("+手元");
    fs::write(ui.note(), "外").unwrap();
    ui.click("new");
    assert_eq!(ui.text(), "# 無題 1");
    assert!(matches!(ui.rt.state.notice, Some(Notice::Conflict(_))), "{:?}", ui.rt.state.notice);
}

#[test]
fn choosing_a_folder_with_a_broken_config_still_reports_it() {
    let ui = Ui::with("a");
    fs::write(ui.cfg(), "folder =\n").unwrap();
    let mut ui = ui.restart();
    let notes = ui.notes();
    ui.click("choose-folder");
    ui.answer_dialog(&notes);
    assert!(ui.has("editor"));
    assert!(matches!(ui.rt.state.notice, Some(Notice::ConfigError(_))), "{:?}", ui.rt.state.notice);
    assert_eq!(fs::read_to_string(ui.cfg()).unwrap(), "folder =\n");
}

#[test]
fn reopening_the_open_note_keeps_its_undo() {
    let mut ui = Ui::with("a");
    ui.typed("b");
    ui.click("recent-0");
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    ui.command('z');
    assert_eq!(ui.text(), "a");
}

#[test]
fn the_caret_stops_blinking_when_nothing_happens() {
    let mut ui = Ui::with("abc");
    ui.wait(1.0);
    assert!(ui.rt.state.caret_blinks());
    ui.wait(4.5);
    assert!(!ui.rt.state.caret_blinks(), "待機中は描き直さない");
    ui.key(Key::Left);
    ui.wait(0.1);
    assert!(ui.rt.state.caret_blinks());
    ui.wait(5.5);
    ui.typed("d");
    ui.wait(0.1);
    assert!(ui.rt.state.caret_blinks());
}

#[test]
fn spelling_is_checked_once_typing_stops() {
    let mut ui = Ui::with("abc");
    ui.wait(1.0);
    assert!(ui.rt.state.checks_spelling());
    for _ in 0..5 {
        ui.typed("d");
        ui.wait(0.2);
        assert!(!ui.rt.state.checks_spelling(), "入力が続く間は確かめない");
    }
    ui.wait(0.5);
    assert!(ui.rt.state.checks_spelling());
    ui.key(Key::Left);
    ui.wait(0.1);
    assert!(ui.rt.state.checks_spelling(), "キャレットの移動では消さない");

    ui.rt.state.config.spellcheck = false;
    ui.wait(1.0);
    assert!(!ui.rt.state.checks_spelling());
}

#[test]
fn leaving_a_deleted_note_writes_it_back_unless_dismissed() {
    type Leave = fn(&mut Ui);
    let ways: [Leave; 2] = [|ui| ui.click("new"), |ui| _ = ui.rt.request_quit(rune::QuitReason::User)];
    for leave in ways {
        let mut ui = Ui::with("残る");
        fs::remove_file(ui.note()).unwrap();
        leave(&mut ui);
        assert_eq!(ui.on_disk(), "残る", "気づく前に離れても残す");

        let mut ui = Ui::with("残る");
        fs::remove_file(ui.note()).unwrap();
        ui.rt.state.check_disk();
        ui.rt.window_focus(false);
        assert!(!ui.note().exists(), "窓を離れただけでは作り直さない");
        ui.rt.window_focus(true);
        ui.rt.frame(0.0);
        ui.click("notice-close");
        leave(&mut ui);
        assert!(!ui.note().exists(), "知らせを閉じたら、削除を受け入れる");
    }
}

#[test]
fn a_conflict_copy_made_while_quitting_is_listed() {
    let mut ui = Ui::with("元");
    ui.typed("+手元");
    fs::write(ui.note(), "外").unwrap();
    ui.rt.request_quit(rune::QuitReason::User);
    let ui = ui.restart();
    let entries = ui.rt.state.recent.entries();
    assert_eq!(entries[0], ui.note());
    assert_eq!(fs::read_to_string(&entries[1]).unwrap(), "元+手元");
}

#[test]
fn deleted_notes_leave_the_list_while_running() {
    let mut ui = Ui::with("t");
    // 監視しているのは、開いているメモのフォルダだけ。ここで消えたことには、すぐには気づかない。
    let far = ui.dir.path().join("far");
    fs::create_dir(&far).unwrap();
    let (b, c) = (far.join("b.md"), far.join("c.md"));
    for path in [&b, &c, &ui.note()] {
        fs::write(path, path.file_stem().unwrap().as_encoded_bytes()).unwrap();
        ui.rt.state.open_path(path);
    }
    fs::remove_file(&c).unwrap();
    ui.typed("+");
    ui.wait(3.0);
    assert_eq!(ui.rt.state.recent.entries(), [ui.note(), b.clone()]);
    assert!(ui.has("recent-1") && !ui.has("recent-2"));

    // 押した瞬間になくなっていたとき。
    // 監視の知らせが先に届くと行が消えるので、クリックを通さずに確かめる。
    fs::remove_file(&b).unwrap();
    ui.rt.state.open_path(&b);
    assert!(matches!(ui.rt.state.notice, Some(Notice::OpenFailed(_))));
    assert_eq!(ui.rt.state.recent.entries(), [ui.note()]);
}

#[test]
fn titles_follow_saves_and_are_read_again_on_return() {
    let mut ui = Ui::with("t");
    let b = ui.notes().join("b.md");
    fs::write(&b, "前の題").unwrap();
    ui.rt.state.open_path(&b);
    ui.rt.state.open_path(&ui.note());
    ui.typed("いとる");
    ui.wait(3.0);
    assert!(ui.shown().contains("tいとる") && ui.shown().contains("前の題"));
    ui.rt.window_focus(false);
    fs::write(&b, "次の題").unwrap();
    ui.rt.window_focus(true);
    ui.rt.frame(0.0);
    assert!(ui.shown().contains("次の題"), "{}", ui.shown());
}

/// macOS では、「ダウンロード」などのファイルを読むだけで、許可を求める窓が出る。
#[test]
fn files_outside_the_folder_are_not_read_until_opened() {
    let ui = Ui::with("中の題");
    let far = ui.dir.path().join("far");
    fs::create_dir(&far).unwrap();
    let (a, b) = (far.join("外a.md"), far.join("外b.md"));
    fs::write(&a, "題a").unwrap();
    fs::write(&b, "題b").unwrap();
    let cfg = ui.dir.path().join("cfg");
    let list = |paths: &[&PathBuf]| paths.iter().map(|p| format!("{}\n", p.display())).collect::<String>();
    fs::write(cfg.join("recent.txt"), list(&[&ui.note(), &a])).unwrap();
    fs::write(cfg.join("pinned.txt"), list(&[&b])).unwrap();
    let refocus = |ui: &mut Ui| {
        ui.rt.window_focus(false);
        ui.rt.window_focus(true);
        ui.rt.frame(0.0);
    };
    let mut ui = ui.restart();
    for _ in 0..2 {
        let shown = ui.shown();
        assert!(shown.contains("中の題") && shown.contains("外a") && shown.contains("外b"), "{shown}");
        assert!(!shown.contains("題a") && !shown.contains("題b"), "{shown}");
        refocus(&mut ui);
    }
    ui.open(&a);
    ui.open(&ui.note());
    refocus(&mut ui);
    assert!(ui.shown().contains("題a"), "開いたあとは、題名を覚えている: {}", ui.shown());
}

#[test]
fn rich_copy_leaves_out_front_matter() {
    let html = |text: &str| {
        let mut ui = Ui::with(text);
        ui.rt.state.edit.set_selection(0, 0);
        ui.shift_command('c');
        let copied = ui.rt.take_copy_request().unwrap();
        assert_eq!(copied.content().text(), text, "文字のほうは全文");
        copied.content().html().unwrap().to_owned()
    };
    let got = html("---\ntags:\n  - a\n---\n本文");
    assert!(got.contains("本文") && !got.contains("tags"), "{got}");
    let got = html("---\n区切り線の間の文章\n---\n本文");
    assert!(got.contains("区切り線の間の文章"), "設定でなければ残す: {got}");
}

/// 画面なしの実行ではファイル選択を差し替えるので、機能の付け忘れに気づけない。構成を直接確かめる。
#[test]
fn every_build_can_show_the_file_dialogs() {
    let manifest: toml_edit::DocumentMut = include_str!("../Cargo.toml").parse().unwrap();
    let mut seen = 0;
    for (target, tables) in manifest["target"].as_table().unwrap() {
        // Android だけの欄のように、rune を指定しないものもある。
        let Some(rune) = tables["dependencies"].get("rune") else { continue };
        let features = rune.get("features").and_then(|f| f.as_array());
        let found = features.is_some_and(|f| f.iter().any(|f| f.as_str() == Some("native-file-dialog")));
        assert!(found, "{target} の rune に native-file-dialog がない");
        seen += 1;
    }
    assert_eq!(seen, 2, "macOS と、それ以外");
}

/// 設定の窓を開いて閉じるだけで、手で書いた今日のノートのフォルダを変えない。
#[test]
fn closing_settings_keeps_the_daily_folder() {
    let mut ui = Ui::with("本文");
    ui.rt.state.config.daily = " 日記".to_owned();
    ui.rt.update(|s, tx| s.open_settings(tx));
    ui.rt.frame(0.0);
    ui.rt.request_close_window("settings");
    ui.rt.frame(0.0);
    assert_eq!(ui.rt.state.config.daily, " 日記");
}

// ---- ピン留め ----

#[test]
fn pinning_moves_a_note_out_of_recent() {
    let mut ui = Ui::with("t の本文");
    let b = ui.notes().join("b.md");
    fs::write(&b, "b の本文").unwrap();
    ui.open(&b);
    let before = fs::metadata(ui.note()).unwrap().modified().unwrap();
    assert!(!ui.shown().contains("ピン留め"), "1 件もなければ見出しも出さない");

    ui.click("pin-recent-1");
    assert!(ui.has("pinned-0") && ui.has("recent-0") && !ui.has("recent-1"));
    assert!(ui.shown().contains("ピン留め"));
    assert_eq!(ui.open_file(), b, "押しても、メモは切り替わらない");
    assert_eq!(ui.on_disk(), "t の本文");
    assert_eq!(fs::metadata(ui.note()).unwrap().modified().unwrap(), before);

    ui.click("pin-pinned-0");
    assert!(!ui.has("pinned-0") && ui.has("recent-1"));
}

#[test]
fn a_long_title_stops_before_the_pin() {
    for title in
        ["C&G様_PC版トレナビ_260528_打ち合わせの議事録", "日本語 と spaces が 混ざった とても 長い 題名"]
    {
        let mut ui = Ui::with(title);
        for kind in ["recent", "pinned"] {
            let pin = ui.rect(&format!("pin-{kind}-0"));
            let row = ui.rect(&format!("{kind}-0"));
            let label = ui.rt.elements().into_iter().find(|e| {
                e.text.as_deref() == Some(title) && e.rect[1] >= row[1] && e.rect[1] < row[1] + row[3]
            });
            let label = label.expect("題名がない").rect;
            assert!(label[0] + label[2] <= pin[0], "{kind}: 題名 {label:?} がピン {pin:?} に重なる");
            if kind == "recent" {
                ui.click("pin-recent-0");
            }
        }
    }
}

#[test]
fn pinned_notes_stay_after_twenty_others() {
    let mut ui = Ui::with("留めた");
    ui.click("pin-recent-0");
    for n in 0..20 {
        let path = ui.notes().join(format!("{n}.md"));
        fs::write(&path, "x").unwrap();
        ui.open(&path);
    }
    assert!(!ui.rt.state.recent.entries().contains(&ui.note()));
    let mut ui = ui.restart();
    ui.click("pinned-0");
    assert_eq!(ui.open_file(), ui.note());
    assert_eq!(ui.text(), "留めた");
}

#[test]
fn a_pinned_note_that_disappears_comes_back() {
    let mut ui = Ui::with("t");
    ui.click("pin-recent-0");
    // 監視しているのは、開いているメモのフォルダだけ。
    let b = ui.dir.path().join("far/b.md");
    fs::create_dir(ui.dir.path().join("far")).unwrap();
    fs::write(&b, "b").unwrap();
    ui.open(&b);
    fs::remove_file(ui.note()).unwrap();
    // 戻った瞬間には行を動かさない。次に一覧を整えるときに外す。
    ui.rt.window_focus(false);
    ui.rt.window_focus(true);
    // `far` を作ったときの監視の知らせが遅れて届くと、描く前に行が消えるので、描かずに確かめる。
    assert_eq!(ui.rt.state.pinned.len(), 1);
    ui.typed("+");
    ui.wait(1.0);
    assert!(!ui.has("pinned-0"));

    fs::write(ui.note(), "戻った").unwrap();
    ui.typed("+");
    ui.wait(1.0);
    assert!(ui.has("pinned-0") && ui.shown().contains("戻った"));
}

#[test]
fn a_pin_that_cannot_be_saved_is_reported() {
    let mut ui = Ui::with("t");
    fs::create_dir(ui.dir.path().join("cfg/pinned.txt")).unwrap();
    ui.click("pin-recent-0");
    assert!(matches!(ui.rt.state.notice, Some(Notice::PinFailed(_))), "{:?}", ui.rt.state.notice);
    assert!(ui.has("recent-0") && !ui.has("pinned-0"));
}

// ---- サイドバーの開閉 ----

#[test]
fn the_sidebar_closes_and_stays_closed() {
    let mut ui = Ui::with("a");
    ui.command('\\');
    assert!(!ui.has("side"));
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    ui.typed("b");
    assert_eq!(ui.text(), "ab");
    ui.wait(1.0);

    let mut ui = ui.restart();
    assert!(!ui.has("side"), "次の起動でも閉じたまま");
    ui.click("toggle-sidebar");
    assert!(ui.has("side"));
    ui.typed("c");
    assert_eq!(ui.text(), "abc", "ボタンで開いても、続けて書ける");
    ui.wait(1.0);
    assert!(ui.restart().has("side"));
}

#[test]
fn the_sidebar_also_toggles_with_the_yen_key() {
    let mut ui = Ui::with("a");
    ui.command('¥');
    assert!(!ui.has("side"), "日本語配列では、同じ場所のキーが ¥ になる");
}

#[cfg(target_os = "macos")]
#[test]
fn nothing_sits_under_the_window_buttons() {
    let Ui { rt, dir } = Ui::with("a");
    drop(rt);
    let mut ui = Ui::sized(dir, "ja-JP", (420.0, 360.0));
    fs::create_dir(ui.dir.path().join("cfg/pinned.txt")).unwrap();
    ui.click("pin-recent-0");
    assert!(ui.has("notice"));

    let buttons = app::CHROME.traffic_light_rects().unwrap();
    let clear = |ui: &Ui, key: &str| {
        let r = ui.rect(key);
        for b in buttons {
            let apart =
                r[0] >= b[0] + b[2] || b[0] >= r[0] + r[2] || r[1] >= b[1] + b[3] || b[1] >= r[1] + r[3];
            assert!(apart, "{key} {r:?} が {b:?} に重なる");
        }
    };
    for key in ["toggle-sidebar", "today", "notice"] {
        clear(&ui, key);
    }
    ui.click("toggle-sidebar");
    assert!(!ui.has("side"));
    for key in ["toggle-sidebar", "notice", "notice-close", "editor"] {
        clear(&ui, key);
    }
    let (toggle, notice) = (ui.rect("toggle-sidebar"), ui.rect("notice"));
    assert!(toggle[1] + toggle[3] <= notice[1], "知らせは、開閉のボタンの下に出す");
}

// ---- メモの保存先 ----

#[test]
fn the_folder_button_names_the_current_folder() {
    let mut ui = Ui::with("a");
    assert!(ui.shown().contains("メモの保存先を変える…\nnotes"), "{}", ui.shown());
    let long = ui.dir.path().join("とても長い名前の付いたメモの保存先フォルダ 2026");
    fs::create_dir(&long).unwrap();
    ui.click("folder");
    ui.answer_dialog(&long);
    let name = long.file_name().unwrap().to_str().unwrap();
    let row = ui.rect("folder");
    let label = ui.rt.elements().into_iter().find(|e| e.text.as_deref() == Some(name));
    let label = label.expect("選んだフォルダの名前がない").rect;
    assert!(label[0] + label[2] <= row[0] + row[2] && label[1] + label[3] <= row[1] + row[3]);
}

// ---- 右クリックのメニュー ----

impl Ui {
    fn right_click(&mut self, key: &str) {
        let r = self.rect(key);
        let (x, y) = (r[0] + 12.0, r[1] + r[3] / 2.0);
        self.rt.pointer_move(x, y);
        self.rt.secondary_down(x, y);
        self.rt.secondary_up(x, y);
        self.rt.frame(0.0);
    }
    /// 右クリックで出たメニューから選ぶ。
    fn pick(&mut self, key: &str, id: &str) {
        self.right_click(key);
        let menu = self.rt.popup_menu().unwrap_or_else(|| panic!("{key} でメニューが出ない"));
        assert!(menu.find(id).is_some(), "{key} のメニューに {id} がない");
        self.rt.resolve_popup(Some(id)).unwrap();
        self.rt.frame(0.0);
    }
}

#[test]
fn right_click_copies_the_path_or_shows_the_file() {
    let mut ui = Ui::with("合言葉 t");
    let b = ui.notes().join("b.md");
    fs::write(&b, "b").unwrap();
    ui.open(&b);
    let t = ui.note();
    ui.rt.take_path_requests();
    let check = |ui: &mut Ui, key: &str, path: &Path| {
        ui.pick(key, "copy-path");
        let copied = ui.rt.take_copy_request().unwrap_or_else(|| panic!("{key}: コピーされない"));
        assert_eq!(copied.content().text(), path.to_str().unwrap());
        ui.pick(key, "reveal");
        let asked = ui.rt.take_path_requests();
        assert_eq!(asked.len(), 1, "{key}");
        assert_eq!((asked[0].path.as_path(), asked[0].action), (path, rune::PathAction::Reveal));
        assert_eq!(ui.open_file(), b, "{key}: 右クリックでは、メモは切り替わらない");
    };
    check(&mut ui, "recent-1", &t);
    check(&mut ui, "pin-recent-1", &t);
    check(&mut ui, "status", &b);
    ui.click("pin-recent-1");
    check(&mut ui, "pinned-0", &t);
    ui.search("合言葉");
    check(&mut ui, "hit-0", &t);

    ui.right_click("hit-0");
    ui.rt.resolve_popup(None).unwrap();
    assert!(ui.rt.take_copy_request().is_none() && ui.rt.take_path_requests().is_empty());
}

/// 書き始める前のメモは、まだファイルがない。
#[test]
fn a_note_without_a_file_cannot_be_shown() {
    let mut ui = Ui::with("a");
    ui.command('n');
    ui.right_click("status");
    let enabled = |ui: &Ui, id: &str| format!("{:?}", ui.rt.popup_menu().unwrap().find(id).unwrap());
    let (copy, reveal) = (enabled(&ui, "copy-path"), enabled(&ui, "reveal"));
    assert!(copy.contains("enabled: true") && reveal.contains("enabled: false"), "{copy} {reveal}");
}

// ---- 横断検索 ----

impl Ui {
    /// ⇧⌘F で検索欄に入り、`query` を入力して、結果が落ち着くまで待つ。
    fn search(&mut self, query: &str) {
        self.shift_command('f');
        self.typed(query);
        self.settle();
    }
    /// 検索は別のスレッドで動くので、実際の時間で待つ。
    /// 大きな画像の読み込みは、ほかの処理で混んでいると 5 秒近くかかる。
    fn wait_until(&mut self, what: &str, done: impl Fn(&Ui) -> bool) {
        let start = std::time::Instant::now();
        while !done(self) {
            assert!(start.elapsed().as_secs() < 30, "{what} を待ちきれない: {}", self.shown());
            std::thread::sleep(std::time::Duration::from_millis(5));
            self.rt.frame(0.005);
        }
    }
    fn settle(&mut self) {
        self.rt.frame(0.0);
        self.wait_until("検索", |ui| !ui.rt.state.find.is_busy());
        self.rt.frame(0.0);
    }
    fn selected(&self) -> &str {
        let edit = &self.rt.state.edit;
        &edit.text[edit.anchor.min(edit.focus)..edit.anchor.max(edit.focus)]
    }
}

#[test]
fn search_finds_text_across_notes_and_jumps_to_it() {
    let mut ui = Ui::with("いまのメモ");
    let far = ui.notes().join("daily/b.md");
    fs::create_dir(ui.notes().join("daily")).unwrap();
    fs::write(&far, format!("# 遠いメモ\n{}ここに合言葉がある\n{}", "行\n".repeat(199), "行\n".repeat(100)))
        .unwrap();
    ui.shift_command('f');
    assert_eq!(ui.focused().as_deref(), Some("search"));
    ui.typed("合言葉");
    ui.settle();
    assert!(ui.has("hit-0") && !ui.has("hit-1") && !ui.has("recent-0"));
    assert!(ui.shown().contains("遠いメモ") && ui.shown().contains("ここに合言葉がある"));
    assert_eq!(ui.text(), "いまのメモ", "検索の文字は本文に入らない");

    ui.click("hit-0");
    ui.wait(0.5);
    assert_eq!(ui.open_file(), far);
    assert_eq!(ui.selected(), "合言葉");
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    let y = ui.rect("editor")[1] + 200.0 * 27.0;
    assert!((36.0..590.0).contains(&y), "見える位置まで動く: {y}");
    assert!(ui.has("hit-0"), "続けてほかの結果も見られる");
    ui.key(Key::Escape);
    assert!(ui.has("recent-0") && !ui.has("hit-0"), "本文からの Esc でも一覧に戻る");
}

#[test]
fn search_reveals_a_match_in_the_open_note() {
    let mut ui = Ui::with(&format!("{}合言葉\n", "行\n".repeat(200)));
    ui.rt.state.edit.set_selection(0, 0);
    ui.search("合言葉");
    ui.click("hit-0");
    ui.wait(0.5);
    let y = ui.rect("editor")[1] + 200.0 * 27.0;
    assert!((36.0..590.0).contains(&y), "{y}");
    ui.typed("鍵");
    assert!(ui.text().ends_with("行\n鍵\n"), "選んだ語を書き換えられる");
}

#[test]
fn search_sees_what_was_just_typed() {
    let mut ui = Ui::with("a");
    ui.typed("いま書いた合言葉");
    ui.search("合言葉");
    assert!(ui.has("hit-0"), "{}", ui.shown());
}

#[test]
fn search_says_when_nothing_is_found() {
    let mut ui = Ui::with("a");
    ui.search("どこにもない");
    assert!(ui.shown().contains("見つかりません"));
}

#[test]
fn search_opens_a_closed_sidebar() {
    let mut ui = Ui::with("a");
    ui.command('\\');
    ui.shift_command('f');
    assert!(ui.has("side"));
    assert_eq!(ui.focused().as_deref(), Some("search"));
}

#[test]
fn escape_leaves_the_search() {
    let mut ui = Ui::with("a");
    ui.search("a");
    assert!(ui.has("hit-0"));
    ui.key(Key::Escape);
    assert!(ui.has("recent-0") && !ui.has("hit-0"));
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    ui.typed("b");
    assert_eq!(ui.text(), "ab");
}

#[test]
fn composing_in_the_search_box_goes_to_the_input_method() {
    let mut ui = Ui::with("合言葉");
    ui.shift_command('f');
    ui.composing("合言葉");
    ui.wait(0.3);
    assert!(ui.has("recent-0") && !ui.has("hit-0"), "確定するまで検索しない");
    ui.key(Key::Enter);
    ui.key(Key::Escape);
    assert_eq!(ui.focused().as_deref(), Some("search"));
    ui.typed("合言葉");
    ui.settle();
    assert!(ui.has("hit-0"));
    assert_eq!(ui.text(), "合言葉");
}

#[test]
fn only_the_last_query_counts_in_a_search() {
    let mut ui = Ui::with("い\nいろ");
    ui.shift_command('f');
    ui.typed("い");
    ui.typed("ろ");
    ui.settle();
    assert!(ui.has("hit-0") && !ui.has("hit-1"));
}

#[test]
fn a_search_hit_that_moved_or_vanished_still_opens() {
    let mut ui = Ui::with("a");
    let b = ui.notes().join("b.md");
    fs::write(&b, "一\n合言葉\n").unwrap();
    ui.search("合言葉");
    fs::write(&b, "一\n二\n三\n合言葉\n").unwrap();
    ui.click("hit-0");
    assert_eq!((ui.selected(), ui.rt.state.edit.anchor), ("合言葉", "一\n二\n三\n".len()));

    ui.open(&ui.note());
    fs::write(&b, "短い").unwrap();
    ui.click("hit-0");
    assert_eq!(ui.open_file(), b);
    assert_eq!((ui.selected(), ui.rt.state.edit.focus), ("", 0));

    ui.open(&ui.note());
    fs::remove_file(&b).unwrap();
    ui.click("hit-0");
    assert!(matches!(ui.rt.state.notice, Some(Notice::OpenFailed(_))));
    assert_eq!(ui.text(), "a");
}

#[test]
fn body_commands_do_not_touch_the_note_while_searching() {
    let mut ui = Ui::with("a");
    ui.shift_command('f');
    ui.command('b');
    ui.command('i');
    assert_eq!(ui.text(), "a");
    ui.shift_command('v');
    let asked = ui.rt.take_clipboard_read_requests();
    ui.rt.complete_clipboard_read(asked[0].id, ClipboardContent::new("合言葉\n"));
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "a");
    assert_eq!(ui.rt.state.find.query.text, "合言葉");
}

#[test]
fn an_idle_search_asks_for_no_more_frames() {
    let mut ui = Ui::with("a");
    ui.search("a");
    ui.wait(6.0);
    assert!(!ui.rt.state.caret_blinks());
    assert_eq!(ui.rt.state.next_save(), None);
    assert!(!ui.rt.state.find.is_busy());
}

#[test]
fn enter_pressed_before_the_search_ends_still_opens_the_hit() {
    let mut ui = Ui::with("a");
    let b = ui.notes().join("b.md");
    fs::write(&b, "合言葉").unwrap();
    ui.shift_command('f');
    ui.typed("合言葉");
    ui.key(Key::Enter);
    ui.settle();
    assert_eq!(ui.open_file(), b);
    assert_eq!((ui.selected(), ui.focused().as_deref()), ("合言葉", Some("editor")));

    // 言葉を変えたら、前の Enter は忘れる。
    ui.open(&ui.note());
    ui.shift_command('f');
    // 途中で描くと、「合言」の検索が先に終わって開くことがあるので、続けて送る。
    ui.rt.ime(Ime::Commit("合言".into()));
    ui.rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
    ui.rt.ime(Ime::Commit("葉".into()));
    ui.settle();
    assert_eq!(ui.open_file(), ui.note());
}

#[test]
fn a_search_mark_does_not_stay_on_the_wrong_words() {
    let mut ui = Ui::with("合言葉");
    ui.search("合言葉");
    ui.click("hit-0");
    assert!(ui.rt.state.find.jumped.is_some());
    fs::write(ui.note(), "外で足した行\n合言葉").unwrap();
    ui.rt.state.check_disk();
    ui.rt.frame(0.0);
    assert!(ui.text().starts_with("外で"));
    assert_eq!(ui.rt.state.find.jumped, None);
}

#[test]
fn a_new_search_starts_at_the_top_of_its_hits() {
    let mut ui = Ui::with("a");
    for n in 0..60 {
        fs::write(ui.notes().join(format!("{n}.md")), "合言葉").unwrap();
    }
    ui.search("合言");
    let top = ui.rect("hit-0")[1];
    let list = ui.rect("hits");
    ui.rt.wheel(list[0] + 20.0, list[1] + 50.0, -800.0);
    ui.wait(1.0);
    assert!(!ui.has("hit-0") || ui.rect("hit-0")[1] < top - 100.0);
    ui.typed("葉");
    ui.settle();
    ui.wait(0.5);
    assert_eq!(ui.rect("hit-0")[1], top);
}

#[test]
fn a_search_hit_opens_again_after_its_line_was_edited() {
    let mut ui = Ui::with("一\nここに合言葉");
    ui.search("合言葉");
    ui.click("hit-0");
    ui.key(Key::End);
    ui.typed("！");
    ui.click("hit-0");
    assert_eq!((ui.selected(), ui.text()), ("合言葉", "一\nここに合言葉！"));
}

#[test]
fn leaving_the_search_box_ends_its_composition() {
    let mut ui = Ui::with("- a");
    ui.shift_command('f');
    ui.composing("か");
    // メニューから閉じたとき。
    ui.rt.update(|s, _| s.toggle_sidebar());
    assert!(!ui.rt.state.find.query.is_composing());
    ui.wait(0.1);
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "- a\n- ");
}

// ---- メモの中の検索 ----

#[test]
fn find_walks_the_matches_in_the_open_note() {
    let mut ui = Ui::with(&format!("合言葉 1\n{}合言葉 2\n合言葉 3", "行\n".repeat(200)));
    ui.rt.state.edit.set_selection(0, 0);
    ui.command('f');
    assert_eq!(ui.focused().as_deref(), Some("find"));
    ui.typed("合言");
    ui.typed("葉");
    assert!(ui.shown().contains("1 / 3"), "{}", ui.shown());
    assert_eq!((ui.selected(), ui.rt.state.edit.range().0), ("合言葉", 0));
    ui.key(Key::Enter);
    ui.wait(0.5);
    assert!(ui.shown().contains("2 / 3"));
    let y = ui.rect("editor")[1] + 201.0 * 27.0;
    assert!((36.0..590.0).contains(&y), "見える位置まで動く: {y}");
    assert_eq!(ui.focused().as_deref(), Some("find"), "続けて打てる");
    ui.command('g');
    ui.click("find-next");
    assert!(ui.shown().contains("1 / 3"), "最後の次は最初");
    ui.chord(Key::Enter, Mods { shift: true, ..Mods::default() });
    assert!(ui.shown().contains("3 / 3"));
    ui.shift_command('g');
    ui.click("find-previous");
    ui.command('g');
    assert!(ui.shown().contains("2 / 3"));

    ui.key(Key::Escape);
    assert!(!ui.has("find-bar"));
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    ui.typed("鍵");
    assert!(ui.text().contains("\n鍵 2\n"), "見つけた語を書き換えられる");
}

#[test]
fn opening_and_closing_find_leaves_the_note_alone() {
    let mut ui = Ui::with("Memo\nmemo\nx");
    ui.rt.state.edit.set_selection(5, 9);
    ui.command('f');
    assert_eq!(ui.rt.state.within.query.text, "memo", "選んだ文字を探す");
    assert!(ui.shown().contains("2 / 2"));
    ui.typed("どこにもない");
    assert!(ui.shown().contains("見つかりません"));
    ui.key(Key::Enter);
    ui.command('b');
    ui.wait(0.5);
    ui.click("find-close");
    assert!(!ui.has("find-bar"));
    assert_eq!((ui.text(), ui.selected()), ("Memo\nmemo\nx", "memo"));

    ui.rt.state.edit.set_selection(0, 0);
    ui.command('f');
    ui.key(Key::Escape);
    assert_eq!(ui.rt.state.edit.range(), (0, 0), "開いただけでは動かない");
}

#[test]
fn find_waits_for_the_composition() {
    let mut ui = Ui::with("合言葉");
    ui.command('f');
    ui.composing("合言葉");
    ui.key(Key::Enter);
    ui.key(Key::Escape);
    assert_eq!(ui.focused().as_deref(), Some("find"));
    assert_eq!(ui.selected(), "");
    ui.typed("合言葉");
    assert_eq!(ui.selected(), "合言葉");
}

#[test]
fn find_follows_edits_and_closes_with_the_note() {
    let mut ui = Ui::with("鍵\n");
    ui.command('f');
    ui.typed("鍵");
    ui.rt.state.edit.set_selection(4, 4);
    ui.click("editor");
    assert_eq!(ui.focused().as_deref(), Some("editor"));
    ui.typed("鍵と鍵");
    assert!(ui.rect("find-count")[2] > 0.0 && ui.shown().contains("\n3\n"), "{}", ui.shown());
    ui.command('g');
    assert_eq!(ui.focused().as_deref(), Some("editor"), "本文から進めたら、本文に残る");
    assert_eq!(ui.selected(), "鍵");
    ui.command('n');
    assert!(!ui.has("find-bar"));
}

#[test]
fn find_steps_through_table_cells() {
    let mut ui = Ui::with("鍵\n\n| 鍵 | b |\n|---|---|\n| 1 | 鍵と鍵 |\n\n鍵");
    ui.rt.state.edit.set_selection(0, 0);
    let before = ui.text().to_owned();
    ui.command('f');
    ui.typed("鍵");
    for n in 2..=5 {
        ui.key(Key::Enter);
        assert!(ui.shown().contains(&format!("{n} / 5")), "{n}: {}", ui.shown());
        assert_eq!(ui.rt.state.tables.cell.is_some(), n < 5);
        assert_eq!(ui.focused().as_deref(), Some("find"));
    }
    ui.chord(Key::Enter, Mods { shift: true, ..Mods::default() });
    ui.key(Key::Escape);
    assert_eq!(ui.focused().as_deref(), Some("cell-editor"));
    assert_eq!(ui.rt.state.tables.edit.range(), ("鍵と".len(), "鍵と鍵".len()));
    assert_eq!(ui.text(), before);
}

#[test]
fn an_emoji_goes_back_into_the_find_field() {
    let mut ui = Ui::with("a");
    ui.command('f');
    ui.command('e');
    ui.key(Key::Enter);
    assert_eq!(ui.focused().as_deref(), Some("find"));
    assert!(!ui.rt.state.within.query.text.is_empty());
    assert_eq!(ui.text(), "a");
}

// ---- 置換 ----

impl Ui {
    /// `query` を探し、置き換える文字に `new` を入れる。
    fn replacing(&mut self, query: &str, new: &str) {
        self.rt.state.edit.set_selection(0, 0);
        self.command('f');
        self.typed(query);
        self.open_replace();
        assert_eq!(self.focused().as_deref(), Some("replacement"));
        self.typed(new);
        self.wait(0.5);
    }
    fn open_replace(&mut self) {
        if cfg!(target_os = "macos") {
            self.chord(Key::Command('f'), Mods { cmd: true, alt: true, ..Mods::default() });
        } else {
            self.command('h');
        }
    }
    fn command_enter(&mut self) {
        self.chord(Key::Enter, Mods { cmd: true, ..Mods::default() });
    }
}

#[test]
fn replace_goes_one_by_one_and_skips_what_it_wrote() {
    let mut ui = Ui::with("a b a b a");
    ui.replacing("a", "aa");
    ui.key(Key::Enter);
    assert_eq!((ui.text(), ui.rt.state.edit.range()), ("aa b a b a", (5, 6)));
    ui.command('g');
    assert_eq!(ui.focused().as_deref(), Some("replacement"));
    ui.click("replace");
    assert_eq!(ui.text(), "aa b a b aa", "⌘G で飛ばしたところは変えない");
    assert_eq!(ui.focused().as_deref(), Some("replacement"));
    ui.key(Key::Escape);
    ui.command('z');
    assert_eq!(ui.text(), "aa b a b a");
    ui.command('z');
    assert_eq!(ui.text(), "a b a b a");
    ui.command('f');
    assert!(!ui.has("replacement"), "次は検索だけで開く");
}

#[test]
fn replace_all_is_one_undo_and_is_saved() {
    let mut ui = Ui::with("Memo と memo\nMEMO");
    ui.replacing("memo", "メモ");
    ui.command_enter();
    assert_eq!(ui.text(), "メモ と メモ\nメモ");
    assert!(ui.shown().contains("3 件を置換"), "{}", ui.shown());
    ui.command_enter();
    assert_eq!(ui.text(), "メモ と メモ\nメモ");
    ui.wait(1.0);
    assert_eq!(ui.on_disk(), "メモ と メモ\nメモ");
    ui.key(Key::Escape);
    ui.command('z');
    assert_eq!(ui.text(), "Memo と memo\nMEMO");
}

#[test]
fn replace_with_nothing_deletes_the_last_match() {
    let mut ui = Ui::with("xay");
    ui.replacing("a", "");
    ui.click("replace");
    assert_eq!((ui.text(), ui.rt.state.edit.range()), ("xy", (1, 1)));
    ui.click("replace-all");
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "xy");
}

#[test]
fn replace_keeps_tables_whole() {
    let table = "鍵\n\n| 鍵 | b |\n|---|---|\n| 1 | 鍵と鍵 |\n\n鍵";
    let mut ui = Ui::with(table);
    ui.replacing("鍵", "x|y");
    ui.key(Key::Enter);
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "x|y\n\n| x\\|y | b |\n|---|---|\n| 1 | 鍵と鍵 |\n\n鍵");
    assert_eq!(ui.focused().as_deref(), Some("replacement"));
    ui.command_enter();
    assert_eq!(ui.text(), "x|y\n\n| x\\|y | b |\n|---|---|\n| 1 | x\\|yとx\\|y |\n\nx|y");
    ui.key(Key::Escape);
    assert_eq!(ui.focused().as_deref(), Some("cell-editor"));
    for _ in 0..3 {
        ui.command('z');
    }
    assert_eq!(ui.text(), table);
}

#[test]
fn replace_starts_at_the_match_found_in_a_cell() {
    let table = "鍵\n\n| 鍵 | b |\n|---|---|\n| 1 | a\\|鍵と鍵 |\n\n鍵";
    // 見つけたところから数えて、何回「次へ」を押したか。
    for (steps, replaced) in [
        (1, table.replace("| 鍵 |", "| 新 |")),
        (2, table.replace("鍵と鍵", "新と鍵")),
        (3, table.replace("鍵と鍵", "鍵と新")),
    ] {
        let mut ui = Ui::with(table);
        ui.rt.state.edit.set_selection(0, 0);
        ui.command('f');
        ui.typed("鍵");
        for _ in 0..steps {
            ui.key(Key::Enter);
        }
        ui.open_replace();
        assert!(ui.shown().contains(&format!("{} / 5", steps + 1)), "{steps}: {}", ui.shown());
        ui.typed("新");
        ui.key(Key::Enter);
        assert_eq!(ui.text(), replaced, "{steps}: 1 回目の Enter で置き換える");
    }
}

#[test]
fn replace_waits_for_the_composition_and_tab_switches_fields() {
    let mut ui = Ui::with("a");
    ui.replacing("a", "");
    ui.composing("か");
    ui.key(Key::Enter);
    ui.key(Key::Escape);
    assert_eq!((ui.text(), ui.focused().as_deref()), ("a", Some("replacement")));
    ui.typed("か");
    ui.key(Key::Tab);
    assert_eq!(ui.focused().as_deref(), Some("find"));
    ui.key(Key::Tab);
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "か");
    ui.click("toggle-replace");
    assert!(!ui.has("replacement") && ui.has("find-bar"));
}

// ---- 表 ----

const TABLE: &str = "上\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n下";

impl Ui {
    fn cell(&self) -> Option<(usize, usize)> {
        self.rt.state.tables.cell.map(|c| (c.row, c.col))
    }
    fn menu(&mut self, key: &str, id: &str) {
        let r = self.rect(key);
        let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        self.rt.pointer_move(x, y);
        self.rt.secondary_down(x, y);
        self.rt.secondary_up(x, y);
        self.rt.frame(0.0);
        assert!(self.rt.popup_menu().is_some_and(|m| m.find(id).is_some()), "{key} のメニューに {id} がない");
        self.rt.resolve_popup(Some(id)).unwrap();
        self.rt.frame(0.0);
    }
    fn caret(&self) -> usize {
        self.rt.state.edit.focus
    }
}

#[test]
fn cells_are_edited_in_the_drawn_table() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-1");
    assert!(ui.has("table-0"), "罫線つきのまま");
    assert_eq!((ui.focused().as_deref(), ui.cell()), (Some("cell-editor"), Some((1, 1))));
    ui.typed("3|");
    assert_eq!(ui.text(), TABLE.replace("| 2 |", "| 23\\| |"));
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), TABLE.replace("| 2 |", "| 23 |"));
    // 変換中の文字は、確定するまで本文に入れない。
    ui.composing("へん");
    ui.wait(0.5);
    assert_eq!(ui.on_disk(), TABLE.replace("| 2 |", "| 23 |"));
    ui.key(Key::Enter);
    assert_eq!(ui.cell(), Some((1, 1)), "変換の Enter では動かない");
    ui.typed("変");
    ui.wait(0.5);
    assert_eq!(ui.on_disk(), TABLE.replace("| 2 |", "| 23変 |"));
    ui.click("cell-0-0-0");
    ui.typed("!");
    assert!(ui.text().contains("| a! | b |"));
}

#[test]
fn composition_in_a_cell_is_kept_when_leaving() {
    type Leave = fn(&mut Ui);
    let ways: [Leave; 4] = [
        |ui| ui.click("new"),
        |ui| ui.click("cell-0-0-0"),
        |ui| {
            let r = ui.rect("editor");
            ui.click_at(r[0] + 5.0, r[1] + 13.0);
        },
        |ui| {
            ui.rt.request_quit(rune::QuitReason::User);
        },
    ];
    for (n, leave) in ways.into_iter().enumerate() {
        let mut ui = Ui::with(TABLE);
        ui.click("cell-0-1-0");
        ui.composing("あ");
        leave(&mut ui);
        ui.rt.frame(0.0);
        ui.wait(0.5);
        assert_eq!(ui.on_disk(), TABLE.replace("| 1 |", "| 1あ |"), "{n}");
    }
}

#[test]
fn enter_and_tab_move_and_add_rows() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-0-1");
    ui.key(Key::Enter);
    assert_eq!(ui.cell(), Some((1, 1)));
    ui.key(Key::Enter);
    assert_eq!(ui.cell(), Some((2, 1)));
    ui.typed("新");
    assert_eq!(ui.text(), TABLE.replace("| 1 | 2 |", "| 1 | 2 |\n|   | 新 |"));
    ui.key(Key::Tab);
    assert_eq!(ui.cell(), Some((3, 0)), "最後のセルの Tab でも行を足す");
    ui.chord(Key::Tab, Mods { shift: true, ..Mods::default() });
    assert_eq!(ui.cell(), Some((2, 1)));
}

#[test]
fn arrows_go_through_the_table() {
    let mut ui = Ui::with(TABLE);
    ui.rt.state.edit.set_caret(0);
    ui.rt.frame(0.0);
    ui.key(Key::Down);
    assert_eq!(ui.cell(), None);
    ui.key(Key::Down);
    assert_eq!(ui.cell(), Some((0, 0)));
    ui.key(Key::Down);
    assert_eq!(ui.cell(), Some((1, 0)));
    ui.key(Key::Down);
    assert_eq!((ui.cell(), ui.focused().as_deref()), (None, Some("editor")));
    assert_eq!(&ui.text()[ui.caret()..], "\n下");
    ui.key(Key::Up);
    assert_eq!(ui.cell(), Some((1, 0)));
    ui.key(Key::Right);
    ui.key(Key::Right);
    assert_eq!(ui.cell(), Some((1, 1)));
    ui.key(Key::Up);
    ui.key(Key::Up);
    assert_eq!((ui.cell(), ui.caret()), (None, "上\n".len()));
    assert_eq!(ui.text(), TABLE);
}

#[test]
fn the_line_above_a_table_is_not_the_table() {
    // 隠れた表の終わりと前の行末は、入力欄には同じ場所に見える。
    let src = "上の行\n| a |\n|---|\n| 1 |";
    let start = |ui: &mut Ui| {
        ui.rt.state.step_out(0);
        ui.rt.frame(0.0);
    };
    let ways: [fn(&mut Ui); 3] = [
        |ui| {
            let r = ui.rect("editor");
            ui.click_at(r[0] + 300.0, r[1] + 13.0);
        },
        |ui| (0..3).for_each(|_| ui.key(Key::Right)),
        |ui| ui.key(Key::End),
    ];
    for (n, way) in ways.into_iter().enumerate() {
        let mut ui = Ui::with(src);
        start(&mut ui);
        way(&mut ui);
        ui.typed("x");
        assert_eq!(ui.text(), src.replace("上の行", "上の行x"), "{n}");
    }
    // なぞって選んだときも、表は含めない。
    let mut ui = Ui::with(src);
    start(&mut ui);
    let r = ui.rect("editor");
    ui.rt.pointer_move(r[0] + 1.0, r[1] + 13.0);
    ui.rt.pointer_down(r[0] + 1.0, r[1] + 13.0);
    ui.rt.frame(0.0);
    ui.rt.pointer_move(r[0] + 300.0, r[1] + 13.0);
    ui.rt.frame(0.0);
    ui.rt.pointer_up(r[0] + 300.0, r[1] + 13.0);
    ui.rt.frame(0.0);
    ui.typed("x");
    assert_eq!(ui.text(), src.replace("上の行", "x"));
    // 表の下の余白を押すと、表の下の行に出る。
    let mut ui = Ui::with(src);
    start(&mut ui);
    let r = ui.rect("table-0");
    ui.click_at(r[0] + 100.0, r[1] + r[3] + 40.0);
    assert_eq!(ui.cell(), None);
    ui.typed("x");
    assert_eq!(ui.text(), format!("{src}\n\nx"));
}

#[test]
fn text_can_follow_a_table_at_the_end() {
    let src = "| a |\n|---|\n| 1 |";
    let mut ui = Ui::with(src);
    assert_eq!(ui.cell(), Some((1, 0)));
    ui.wait(1.0);
    assert_eq!(ui.on_disk(), src, "開いただけでは書き換えない");
    ui.key(Key::Down);
    ui.typed("続き");
    assert_eq!(ui.text(), format!("{src}\n\n続き"));
    ui.click("cell-0-0-0");
    ui.key(Key::Up);
    ui.typed("前");
    assert_eq!(ui.text(), format!("前\n{src}\n\n続き"));
}

#[test]
fn clicking_below_the_last_table_leaves_it() {
    // 開くと最後のセルにいる。そこからでも、ほかのセルからでも出られる。
    for cell in [None, Some("cell-0-0-0")] {
        let src = "| a |\n|---|\n| 1 |";
        let mut ui = Ui::with(src);
        if let Some(cell) = cell {
            ui.click(cell);
        }
        assert!(ui.cell().is_some());
        let r = ui.rect("table-0");
        ui.click_at(r[0] + 100.0, r[1] + r[3] + 40.0);
        assert_eq!((ui.cell(), ui.focused().as_deref()), (None, Some("editor")));
        ui.typed("続き");
        assert_eq!(ui.text(), format!("{src}\n\n続き"));
        // もう行があれば、足さない。
        ui.click("cell-0-1-0");
        let r = ui.rect("table-0");
        ui.click_at(r[0] + 100.0, r[1] + r[3] + 200.0);
        ui.typed("。");
        assert_eq!(ui.text(), format!("{src}\n\n続き。"));
    }
}

#[test]
fn clicking_the_space_below_the_text_goes_to_its_end() {
    let table = "| a |\n|---|\n| 1 |";
    for (src, after) in [
        ("一行".to_owned(), "一行x".to_owned()),
        (table.to_owned(), format!("{table}\n\nx")),
        (format!("{table}\n"), format!("{table}\nx")),
        // 画面より長いメモは、最後まで送ってから押す。
        (format!("{}{table}", "行\n\n".repeat(60)), format!("{}{table}\n\nx", "行\n\n".repeat(60))),
    ] {
        let mut ui = Ui::with(&src);
        ui.wait(1.0);
        ui.rt.state.step_out(0);
        ui.rt.frame(0.0);
        let page = ui.rect("page");
        ui.rt.wheel(page[0] + 100.0, page[1] + 100.0, -1e5);
        ui.wait(1.0);
        let below = ui.rect("below");
        assert!(below[1] + 5.0 < page[1] + page[3], "見えている {below:?} {page:?}");
        ui.click_at(below[0] + 100.0, page[1] + page[3] - 5.0);
        assert_eq!((ui.cell(), ui.focused().as_deref()), (None, Some("editor")));
        ui.typed("x");
        assert_eq!(ui.text(), after);
    }
}

#[test]
fn pasting_a_table_puts_the_caret_below_it() {
    let table = "## 題\n\n| a | b |\n|---|---|\n| 1 | 2 |";
    // 貼る前の本文とキャレット、続けて書いた後の本文。
    for (before, at, after) in [
        ("", 0, format!("{table}\n\nx")),
        ("上\n\n", "上\n\n".len(), format!("上\n\n{table}\n\nx")),
        ("上\n\n\n\n下", "上\n\n".len(), format!("上\n\n{table}\nx\n下")),
    ] {
        let mut ui = Ui::with(before);
        ui.rt.state.step_out(at);
        ui.rt.frame(0.0);
        ui.rt.paste_content(ClipboardContent::new(table));
        ui.rt.frame(0.0);
        assert_eq!((ui.cell(), ui.focused().as_deref()), (None, Some("editor")), "{before:?}");
        ui.command('z');
        assert_eq!(ui.text(), before, "1 回で元に戻る");
        ui.rt.state.step_out(at);
        ui.rt.frame(0.0);
        ui.rt.paste_content(ClipboardContent::new(table));
        ui.rt.frame(0.0);
        ui.typed("x");
        assert_eq!(ui.text(), after);
    }
}

#[test]
fn a_table_can_be_typed() {
    let mut ui = Ui::with("");
    for c in "| a | b |\n|---|---|".chars() {
        if c == '\n' {
            ui.key(Key::Enter)
        } else {
            ui.typed(&c.to_string())
        }
        assert_eq!(ui.focused().as_deref(), Some("editor"), "書きかけでは移らない");
    }
    ui.key(Key::Enter);
    assert_eq!(ui.cell(), Some((1, 0)));
    ui.typed("x");
    assert_eq!(ui.text(), "| a | b |\n|---|---|\n| x |   |");
}

#[test]
fn deleting_beside_a_table_keeps_it() {
    let src = "上\n| a |\n|---|\n| 1 |\n下";
    let mut ui = Ui::with(src);
    ui.key(Key::Left);
    ui.key(Key::Backspace);
    assert_eq!((ui.text(), ui.cell()), (src, Some((1, 0))));
    let mut ui = Ui::with(src);
    ui.rt.state.edit.set_caret("上".len());
    ui.key(Key::Delete);
    assert_eq!((ui.text(), ui.cell()), (src, Some((0, 0))));
}

#[test]
fn columns_change_from_the_menu() {
    for (key, id, want) in [
        ("cell-0-1-0", "table-add-right", "| a |   | b |\n|---| --- |---|\n| 1 |   | 2 |"),
        ("cell-0-1-0", "table-add-left", "|   | a | b |\n| --- |---|---|\n|   | 1 | 2 |"),
        ("grip-0-0", "table-delete", "| b |\n|---|\n| 2 |"),
        ("cell-0-0-1", "table-align-center", "| a | b |\n|---|:---:|\n| 1 | 2 |"),
        ("cell-0-0-1", "table-move-left", "| b | a |\n|---|---|\n| 2 | 1 |"),
        ("cell-0-1-0", "table-row-delete", "| a | b |\n|---|---|"),
    ] {
        let mut ui = Ui::with(TABLE);
        ui.menu(key, id);
        assert_eq!(ui.text(), format!("上\n\n{want}\n\n下"), "{id}");
        assert!(ui.cell().is_some());
        ui.command('z');
        assert_eq!(ui.text(), TABLE, "{id} を 1 回で取り消す");
    }
    // 編集中のセルでも同じ。
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-1");
    ui.menu("cell-editor", "table-delete");
    assert_eq!(ui.text(), "上\n\n| a |\n|---|\n| 1 |\n\n下");
}

#[test]
fn backspace_deletes_only_a_picked_column() {
    let mut ui = Ui::with(TABLE);
    ui.click("grip-0-1");
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "上\n\n| a |\n|---|\n| 1 |\n\n下");
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "上\n\n|  |\n|---|\n| 1 |\n\n下", "続けて押しても、次は文字を消す");
    let mut ui = Ui::with(TABLE);
    ui.click("grip-0-1");
    ui.key(Key::Escape);
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), TABLE.replace("| b |", "|  |"));
}

#[test]
fn rows_change_from_the_handle() {
    let src = "上\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\n下";
    let (head, one, three) = ("| a | b |\n|---|---|", "| 1 | 2 |", "| 3 | 4 |");
    let blank = "|   |   |";
    for (row, id, rows, next) in [
        (1, "above", vec![blank, one, three], 1),
        (1, "below", vec![one, blank, three], 2),
        (0, "below", vec![blank, one, three], 1),
        (2, "up", vec![three, one], 1),
        (1, "down", vec![three, one], 2),
        (1, "duplicate", vec![one, one, three], 2),
        (1, "delete", vec![three], 1),
        (2, "delete", vec![one], 1),
    ] {
        let mut ui = Ui::with(src);
        ui.menu(&format!("row-grip-0-{row}"), &format!("table-row-{id}"));
        assert_eq!(ui.text(), format!("上\n\n{head}\n{}\n\n下", rows.join("\n")), "{row} {id}");
        assert_eq!(ui.cell(), Some((next, 0)), "{row} {id}");
        ui.command('z');
        assert_eq!(ui.text(), src, "{row} {id} を 1 回で取り消す");
    }
}

#[test]
fn table_rows_still_work_after_the_text_above_grows() {
    let src = "上\n\n| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\n下";
    let mut ui = Ui::with(src);
    ui.rt.state.step_out(0);
    ui.wait(0.1);
    // 行は作り直されず、位置だけがずれる。
    ui.typed("長い文");
    ui.click("cell-0-2-1");
    assert_eq!(ui.cell(), Some((2, 1)));
    ui.typed("!");
    assert_eq!(ui.text(), format!("長い文{}", src.replace("| 4 |", "| 4! |")));
    ui.click("row-grip-0-1");
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "長い文上\n\n| a | b |\n|---|---|\n| 3 | 4! |\n\n下");
}

#[test]
fn backspace_deletes_only_a_picked_row() {
    let mut ui = Ui::with(TABLE);
    ui.click("row-grip-0-1");
    assert_eq!(ui.cell(), Some((1, 0)));
    ui.key(Key::Escape);
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), TABLE.replace("| 1 |", "|  |"), "選ぶのをやめた後は、文字を消す");
    let mut ui = Ui::with(TABLE);
    ui.click("row-grip-0-1");
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "上\n\n| a | b |\n|---|---|\n\n下");
    // 見出しは消せない。
    ui.click("row-grip-0-0");
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "上\n\n| a | b |\n|---|---|\n\n下");
}

#[test]
fn row_handles_sit_left_of_the_table() {
    let ui = Ui::with(TABLE);
    let (grip, cell) = (ui.rect("row-grip-0-1"), ui.rect("cell-0-1-0"));
    assert!(grip[0] + grip[2] <= cell[0] && grip[0] > ui.rect("page")[0], "{grip:?} {cell:?}");
    assert!((grip[1] - cell[1]).abs() < 1.0 && (grip[3] - cell[3]).abs() < 1.0, "{grip:?} {cell:?}");
}

impl Ui {
    fn center(&self, key: &str) -> (f32, f32) {
        let r = self.rect(key);
        (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
    }
    fn grab(&mut self, key: &str) {
        let (x, y) = self.center(key);
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.frame(0.0);
    }
    fn drag_to(&mut self, (x, y): (f32, f32)) {
        self.rt.pointer_move(x, y);
        self.rt.frame(0.0);
    }
    fn release(&mut self, (x, y): (f32, f32)) {
        self.rt.pointer_up(x, y);
        self.rt.frame(0.0);
    }
}

#[test]
fn columns_are_dragged() {
    let mut ui = Ui::with(TABLE);
    let (from, to) = (ui.center("grip-0-0"), ui.center("grip-0-1"));
    ui.grab("grip-0-0");
    assert!(!ui.has("moving-grip") && !ui.has("drop-line"));
    ui.drag_to((from.0 + 20.0, from.1));
    assert!((ui.center("moving-grip").0 - from.0 - 20.0).abs() < 1.0, "つまみがついてくる");
    assert!(!ui.has("drop-line"), "放しても変わらないところでは、線を出さない");
    let to = (to.0, to.1 + 50.0);
    ui.drag_to(to);
    let (line, cell) = (ui.rect("drop-line"), ui.rect("cell-0-1-1"));
    assert!((line[0] + line[2] / 2.0 - cell[0] - cell[2]).abs() < 2.0, "{line:?} {cell:?}");
    assert!(line[3] > cell[3] * 1.5, "線は表の高さいっぱい");
    assert_eq!(ui.text(), TABLE, "放すまでは変えない");
    ui.release(to);
    assert_eq!(ui.text(), "上\n\n| b | a |\n|---|---|\n| 2 | 1 |\n\n下");
    assert!(!ui.has("moving-grip") && !ui.has("drop-line"));
}

#[test]
fn rows_are_dragged() {
    // 高さの違う行があっても、マウスの下の行に入る。
    let (one, two, three) = ("| 1 | x<br>y<br>z |", "| 2 | b |", "| 3 | c |");
    let note = |rows: [&str; 3]| format!("上\n\n| a | b |\n|---|---|\n{}\n\n下", rows.join("\n"));
    let src = note([one, two, three]);
    for (from, over, want, edge) in [
        (1, 3, [two, three, one], 1.0),
        (1, 2, [two, one, three], 1.0),
        (3, 1, [three, one, two], 0.0),
        (3, 2, [one, three, two], 0.0),
        // 見出しの上には動かせない。
        (3, 0, [three, one, two], 0.0),
    ] {
        let mut ui = Ui::with(&src);
        // 別の行をつかんだ後でも、同じように動く。
        ui.click("row-grip-0-2");
        ui.click("row-grip-0-1");
        let to = ui.center(&format!("row-grip-0-{over}"));
        ui.grab(&format!("row-grip-0-{from}"));
        ui.drag_to(to);
        let (line, row) = (ui.rect("drop-line"), ui.rect(&format!("cell-0-{}-0", over.max(1))));
        let at = row[1] + row[3] * edge;
        assert!((line[1] + line[3] / 2.0 - at).abs() < 2.0, "{from} {over}: {line:?} {row:?}");
        assert!(ui.has("moving-grip"));
        assert_eq!(ui.text(), src, "放すまでは変えない");
        ui.release(to);
        assert_eq!(ui.text(), note(want), "{from} {over}");
        assert!(!ui.has("moving-grip") && !ui.has("drop-line"));
        ui.command('z');
        assert_eq!(ui.text(), src, "1 回で取り消す");
    }
}

/// `cargo test --release --test ui -- --ignored row_drag_cost --nocapture`
#[test]
#[ignore = "計測。release で動かす"]
fn row_drag_cost() {
    for n in [20, 100, 1000] {
        let rows: String = (0..n).map(|n| format!("| {n} | これの品目 | それとこれ |\n")).collect();
        let mut ui = Ui::with(&format!("| a | b | c |\n|---|---|---|\n{rows}\n下"));
        let page = ui.rect("page");
        let (x, y) = ui.center("row-grip-0-2");
        ui.grab("row-grip-0-2");
        let frames = |ui: &mut Ui, to: &dyn Fn(usize) -> f32| {
            let mut ms: Vec<_> = (0..40)
                .map(|i| {
                    ui.rt.pointer_move(x, to(i));
                    let t = std::time::Instant::now();
                    ui.rt.frame(1.0 / 60.0);
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            format!("{:.1} ms（最大 {:.1}）", ms[20], ms[39])
        };
        let moved = frames(&mut ui, &|i| y + 10.0 + i as f32 * 3.0);
        let bottom = page[1] + page[3];
        println!("{n} 行: 動かす {moved}、端でスクロール {}", frames(&mut ui, &|_| bottom));
    }
}

#[test]
fn dragging_a_row_to_the_edge_scrolls() {
    let mut rows: Vec<_> = (1..=25).map(|n| format!("| {n} | x |")).collect();
    let note = |rows: &[String]| format!("| a | b |\n|---|---|\n{}\n\n下", rows.join("\n"));
    let mut ui = Ui::with(&note(&rows));
    let page = ui.rect("page");
    let x = ui.center("row-grip-0-2").0;
    // 端を越えて、下の欄の上に出たところ。
    let bottom = page[1] + page[3] + 10.0;
    // 列では動かさない。
    let top = ui.rect("table-0")[1];
    ui.grab("grip-0-0");
    ui.drag_to((x + 200.0, bottom));
    ui.wait(0.5);
    assert_eq!(ui.rect("table-0")[1], top);
    ui.key(Key::Escape);
    ui.release((x, bottom));
    ui.grab("row-grip-0-2");
    ui.drag_to((x, bottom));
    // マウスを止めたままでも、最後まで進む。
    ui.wait(2.0);
    assert!(ui.rect("cell-0-25-0")[1] < page[1] + page[3], "{:?}", ui.rect("cell-0-25-0"));
    let (grip, line) = (ui.center("moving-grip"), ui.rect("drop-line"));
    let last = ui.rect("cell-0-25-0");
    assert!(grip.1 > page[1] && grip.1 < page[1] + page[3], "つまみは見えたまま: {grip:?}");
    assert!((line[1] + 1.5 - last[1] - last[3]).abs() < 2.0, "{line:?} {last:?}");
    // 上の端でも同じ。
    ui.drag_to((x, page[1] - 10.0));
    ui.wait(2.0);
    assert!((ui.rect("table-0")[1] - top).abs() < 1.0, "いちばん上まで戻る");
    ui.drag_to((x, bottom));
    ui.wait(2.0);
    ui.release((x, bottom));
    let moved = rows.remove(1);
    rows.push(moved);
    assert_eq!(ui.text(), note(&rows));
}

#[test]
fn a_row_stays_when_the_drag_is_given_up() {
    let src = "| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n\n下";
    let mut ui = Ui::with(src);
    let (head, two) = (ui.center("row-grip-0-0"), ui.center("row-grip-0-2"));
    ui.grab("row-grip-0-0");
    ui.drag_to(two);
    assert!(!ui.has("moving-grip") && !ui.has("drop-line"), "見出しは動かせない");
    ui.release(two);
    assert_eq!(ui.text(), src);
    ui.grab("row-grip-0-2");
    ui.drag_to(head);
    assert!(ui.has("drop-line"));
    ui.key(Key::Escape);
    assert!(!ui.has("moving-grip") && !ui.has("drop-line"));
    ui.release(head);
    assert_eq!(ui.text(), src, "Escape でやめる");
}

#[test]
fn undo_reaches_through_cells() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-0");
    ui.typed("x");
    ui.click("cell-0-1-1");
    ui.typed("y");
    ui.command('z');
    assert_eq!(ui.text(), TABLE.replace("| 1 |", "| 1x |"));
    ui.command('z');
    assert_eq!(ui.text(), TABLE);
    ui.shift_command('z');
    assert_eq!(ui.text(), TABLE.replace("| 1 |", "| 1x |"));
}

#[test]
fn commands_work_in_a_cell() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-0");
    ui.command('a');
    ui.command('b');
    assert_eq!(ui.text(), TABLE.replace("| 1 |", "| **1** |"));
    ui.rt.paste_content(ClipboardContent::new("p\nq\n"));
    ui.rt.frame(0.0);
    assert!(ui.text().contains("p<br>q") && ui.has("table-0"));
    ui.command('a');
    ui.command('a');
    assert_eq!((ui.cell(), ui.focused().as_deref()), (None, Some("editor")));
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "");
}

#[test]
fn an_outside_change_keeps_the_cell() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-1");
    fs::write(ui.note(), TABLE.replace("| 2 |", "| 5 |")).unwrap();
    ui.rt.window_focus(false);
    ui.rt.window_focus(true);
    ui.wait(0.1);
    ui.typed("6");
    assert!(ui.text().contains("| 56 |") || ui.text().contains("| 65 |"), "{}", ui.text());
}

/// 表の外の行が増えても減っても、書いていたセルの、書いていた場所に戻る。
#[test]
fn a_cell_being_edited_survives_a_merge() {
    for above in ["上\n足した\n\n", ""] {
        let mut ui = Ui::with(TABLE);
        ui.click("cell-0-1-1");
        ui.typed("35");
        ui.key(Key::Left);
        // まだ本文に戻していない文字もある
        ui.rt.state.tables.edit.insert("4");
        ui.outside(&TABLE.replace("上\n\n", above));
        ui.rt.state.check_disk();
        ui.rt.frame(0.0);
        let want = |cell: &str| TABLE.replace("上\n\n", above).replace("| 2 |", &format!("| {cell} |"));
        assert_eq!((ui.text(), &*ui.on_disk()), (&*want("2345"), &*want("2345")));
        assert_eq!((ui.focused().as_deref(), ui.cell()), (Some("cell-editor"), Some((1, 1))));
        ui.typed("!");
        assert_eq!(ui.text(), want("234!5"));
        assert_eq!((ui.files_there(), &ui.rt.state.notice), (vec!["t.md".into()], &None));
    }
}

/// 書いている行より上に、表の行が増えたとき。打ったばかりで、まだ本文に戻していない文字も残る。
#[test]
fn the_cell_follows_its_row() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-1");
    ui.rt.state.tables.edit.insert("3");
    ui.outside(&TABLE.replace("| 1 |", "| 0 | 0 |\n| 1 |"));
    ui.rt.state.check_disk();
    ui.rt.frame(0.0);
    assert_eq!(ui.cell(), Some((2, 1)));
    ui.typed("4");
    assert!(ui.text().contains("| 1 | 234 |"), "{}", ui.text());
}

const MORE_ROWS: &str = "| 0 | 0 |\n| 1 |";

/// 上に行が増えて本文が入れ替わったら、選んだ行も、つかんだ列も、開いたメニューも、前の場所では使わない。
#[test]
fn a_swapped_text_forgets_places_in_the_old_table() {
    for merges in [false, true] {
        let start = || {
            let mut ui = Ui::with(TABLE);
            if merges {
                ui.typed("!");
            }
            ui
        };
        let swap = |ui: &mut Ui, from: &str, to: &str| {
            ui.outside(&TABLE.replace(from, to));
            ui.rt.state.check_disk();
            ui.rt.frame(0.0);
            assert_eq!(ui.text(), ui.on_disk());
            assert_eq!(ui.text().ends_with('!'), merges);
            ui.text().to_owned()
        };

        let mut ui = start();
        ui.click("row-grip-0-1");
        let swapped = swap(&mut ui, "| 1 |", MORE_ROWS);
        assert_eq!(ui.cell(), Some((2, 0)));
        ui.key(Key::Backspace);
        assert_eq!(ui.text(), swapped.replace("| 1 |", "|  |"), "行は消さず、セルの文字を消す");

        let mut ui = start();
        let to = ui.center("grip-0-1");
        ui.grab("grip-0-0");
        ui.drag_to(to);
        let swapped = swap(&mut ui, "| 1 |", MORE_ROWS);
        ui.drag_to((to.0 + 5.0, to.1));
        ui.release(to);
        assert_eq!(ui.text(), swapped);

        for (key, id) in [("row-grip-0-1", "table-row-delete"), ("cell-0-1-1", "table-delete")] {
            let mut ui = start();
            ui.click("cell-0-1-1");
            let (x, y) = ui.center(key);
            ui.rt.pointer_move(x, y);
            ui.rt.secondary_down(x, y);
            ui.rt.secondary_up(x, y);
            ui.rt.frame(0.0);
            assert!(ui.rt.popup_menu().is_some_and(|m| m.find(id).is_some()), "{key}");
            let swapped = swap(&mut ui, "| 1 |", MORE_ROWS);
            ui.rt.resolve_popup(Some(id)).unwrap();
            ui.rt.frame(0.0);
            assert_eq!(ui.text(), swapped, "{key}");
        }
    }
}

// ---- 画像 ----

fn png() -> rune::ClipboardImage {
    rune::ClipboardImage::from_rgba(40, 20, &[200u8; 40 * 20 * 4]).unwrap()
}

/// 2 コマの GIF。
const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\xff\x00\x00\x00\x00\xff!\xff\x0bNETSCAPE2.0\x03\x01\x00\x00\x00!\xf9\x04\x00\x0a\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00!\xf9\x04\x00\x0a\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02L\x01\x00;";

impl Ui {
    fn wait_for(&mut self, key: &str) {
        self.wait_until(key, |ui| ui.has(key));
    }
    /// 読み込んで持っている画像の数。
    fn loaded(&self) -> usize {
        self.rt.state.shown_images().iter().filter(|i| i.is_ready()).count()
    }
}

#[test]
fn pasted_images_are_saved_and_shown() {
    let mut ui = Ui::with("上\n");
    ui.rt.paste_content(ClipboardContent::new("").with_image(png()));
    ui.rt.frame(0.0);
    let name = ui.text().strip_prefix("上\n![[").unwrap().strip_suffix("]]").unwrap().to_owned();
    assert!(name.starts_with("Pasted image ") && name.ends_with(".png"));
    assert_eq!(fs::read(ui.notes().join(&name)).unwrap(), png().png());
    ui.wait_for("image-0");
    let r = ui.rect("image-0");
    assert_eq!((r[2], r[3]), (40.0, 20.0));
    ui.typed("\n下");
    ui.click("image-0");
    assert_eq!(ui.caret(), format!("上\n![[{name}]]").len(), "押すと文を編集できる");
}

#[test]
fn copied_text_wins_over_its_picture() {
    let mut ui = Ui::with("");
    ui.rt.paste_content(ClipboardContent::new("文字").with_image(png()));
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "文字");
    assert_eq!(fs::read_dir(ui.notes()).unwrap().count(), 1);
}

#[test]
fn copied_gif_files_keep_moving() {
    let mut ui = Ui::with("");
    let gif = ui.dir.path().join("動き.gif");
    fs::write(&gif, GIF).unwrap();
    ui.rt.paste_content(ClipboardContent::new("動き.gif").with_files([gif]));
    ui.rt.frame(0.0);
    assert_eq!(ui.text(), "![[動き.gif]]");
    assert_eq!(fs::read(ui.notes().join("動き.gif")).unwrap(), GIF);
    ui.wait_until("GIF を読み込む", |ui| ui.loaded() == 1);
    assert!(ui.rt.state.shown_images().iter().all(rune::Image::is_animated));
}

/// 画面では縮めていても、元の大きさでコピーする。
#[test]
fn images_can_be_copied_from_the_note() {
    let ui = Ui::with("![[a.png|30]]\n\n![[b.gif|40]]\n\n![[c.png]]\n\n下");
    let big = rune::ClipboardImage::from_rgba(2000, 1000, &[200u8; 2000 * 1000 * 4]).unwrap();
    fs::write(ui.notes().join("a.png"), big.png()).unwrap();
    fs::write(ui.notes().join("b.gif"), GIF).unwrap();
    // 大きさは読めるが、中身が壊れている。
    fs::write(ui.notes().join("c.png"), &png().png()[..40]).unwrap();
    let mut ui = ui.restart();
    let clipboard = rune::clipboard::memory();
    ui.rt.use_clipboard(&clipboard);
    let copied = || clipboard.content().and_then(|c| c.image().map(rune::ClipboardImage::size));
    let before = ui.text().to_owned();

    ui.right_click("image-2");
    ui.rt.resolve_popup(Some("copy-image")).unwrap();
    ui.wait_until("失敗の知らせ", |ui| ui.shown().contains("画像をコピーできません"));
    assert_eq!(copied(), None);

    ui.pick("image-0", "copy-image");
    ui.wait_until("PNG のコピー", |_| copied() == Some((2000, 1000)));
    ui.pick("image-1", "copy-image");
    ui.wait_until("GIF のコピー", |_| copied() == Some((1, 1)));
    assert_eq!(ui.text(), before);
}

#[test]
fn images_elsewhere_in_the_folder_are_found() {
    let ui = Ui::with("![[Far.png|20]]\n\n![](https://example.com/a.png)\n![[none.png]]\n下");
    fs::create_dir(ui.notes().join("深い")).unwrap();
    fs::write(ui.notes().join("深い/far.png"), png().png()).unwrap();
    let mut ui = ui.restart();
    ui.wait_for("image-0");
    assert_eq!(ui.rect("image-0")[2], 20.0);
    assert!(!ui.has("image-1") && !ui.has("image-2"), "Web の画像と、ない画像は文のまま");
    // 隠れた行にも、矢印で入れる。
    ui.rt.state.edit.set_caret("![[Far.png|20]]\n".len());
    ui.rt.frame(0.0);
    ui.key(Key::Up);
    assert!(ui.caret() <= "![[Far.png|20]]".len());
}

#[test]
fn only_images_near_the_screen_are_loaded() {
    let names: Vec<String> = (0..12).map(|n| format!("{n}.png")).collect();
    let text: String = names.iter().map(|n| format!("![[{n}]]\n\n")).collect();
    let ui = Ui::with(&format!("上\n\n{text}下"));
    for (n, name) in names.iter().enumerate() {
        let png = rune::ClipboardImage::from_rgba(600, 400, &[n as u8; 600 * 400 * 4]).unwrap();
        fs::write(ui.notes().join(name), png.png()).unwrap();
    }
    let mut ui = ui.restart();
    ui.rt.state.edit.set_caret(0);
    ui.rt.update(|_, tx| tx.scroll_to_instant("page", 0.0, 0.0));
    ui.rt.frame(0.0);
    let tall = ui.rect("editor")[3];
    assert!(tall > 12.0 * 390.0, "読み込む前から場所を取る: {tall}");
    ui.wait_until("上の画像を読み込む", |ui| (1..=3).contains(&ui.loaded()));
    ui.rt.update(|_, tx| tx.scroll_to_instant("page", 0.0, 1.0e6));
    ui.rt.frame(0.0);
    ui.wait(0.1);
    ui.wait_until("下の画像を読み込む", |ui| {
        let shown = ui.rt.state.shown_images();
        (1..=3).contains(&shown.len()) && shown.iter().all(rune::Image::is_ready)
    });
    assert_eq!(ui.rect("editor")[3], tall, "読み込んでも行は動かない");
}

#[test]
fn a_large_image_is_loaded_at_its_shown_width() {
    let ui = Ui::with("![[a.png|300]]\n\n![[b.png]]\n\n下");
    let png = rune::ClipboardImage::from_rgba(2880, 1800, &vec![9; 2880 * 1800 * 4]).unwrap();
    fs::write(ui.notes().join("a.png"), png.png()).unwrap();
    fs::write(ui.notes().join("b.png"), png.png()).unwrap();
    let mut ui = ui.restart();
    let widths = |ui: &Ui| {
        let shown = ui.rt.state.shown_images();
        let mut all: Vec<u32> = shown.iter().filter_map(|i| Some(i.size()?[0])).collect();
        all.sort_unstable();
        all
    };
    ui.wait_until("見えている幅の 2 倍で読み込む", |ui| {
        let shown = ui.rect("image-1")[2] * 2.0;
        matches!(widths(ui)[..], [a, b] if a == 640 && (shown..shown + 320.0).contains(&(b as f32)))
    });
    let narrow = widths(&ui)[1];
    ui.rt.update(|s, _| s.toggle_sidebar());
    ui.rt.frame(0.0);
    assert!(widths(&ui).contains(&narrow), "読み直す間も前の画像を見せる");
    ui.wait_until("広げたら読み直す", |ui| widths(ui)[1] > narrow);
}

#[test]
fn a_broken_image_stays_as_text() {
    let ui = Ui::with("![[a.png]]\n\n下");
    fs::write(ui.notes().join("a.png"), &png().png()[..40]).unwrap();
    let mut ui = ui.restart();
    ui.wait_until("文に戻す", |ui| !ui.has("image-0"));
    assert!(ui.shown().contains("![[a.png]]"));
}

#[test]
fn long_words_wrap_inside_the_cell() {
    let long = "testfsafdsafdsfasfsafasf".repeat(4);
    let mut ui = Ui::with(&format!("| a | b | c |\n|---|---|---|\n| {long} | 2 | 3 |\n\n下"));
    let drawn = ui.rect("cell-0-1-0");
    assert!(drawn[3] > 27.0 * 3.0, "折り返して高くなる: {drawn:?}");
    ui.click("cell-0-1-0");
    assert_eq!(ui.rect("cell-0-1-0"), drawn, "編集中も同じ形");
}

#[test]
fn a_failed_image_save_is_reported() {
    let mut ui = Ui::with("a");
    ui.rt.paste_content(ClipboardContent::new("").with_files([ui.dir.path().join("ない.png")]));
    ui.rt.frame(0.0);
    assert!(matches!(ui.rt.state.notice, Some(Notice::ImageFailed(_))));
    assert_eq!(ui.text(), "a");
}

// ---- 設定 ----

/// 設定の窓だけを、同じ状態で動かす。
fn settings(text: &str) -> Ui {
    let Ui { rt, dir } = Ui::with(text);
    drop(rt);
    let state = State::start(dir.path().join("cfg"), &["ja-JP".to_owned()]);
    let spec = AppSpec::new("settings", (680.0, 700.0), || unreachable!(), app::settings::view);
    let mut rt = App::new(spec).init(move || state).headless_runtime((680.0, 700.0), Env::new(false, 2.0));
    rt.frame(0.0);
    Ui { rt, dir }
}

impl Ui {
    fn choose(&mut self, key: &str, id: &str) {
        self.click(key);
        let menu = self.rt.popup_menu().unwrap_or_else(|| panic!("{key} でメニューが出ない"));
        assert!(menu.find("").is_none(), "空の ID があると、macOS ではメニューが出ない");
        assert!(menu.find(id).is_some(), "{key} のメニューに {id} がない");
        self.rt.resolve_popup(Some(id)).unwrap();
        self.rt.frame(0.0);
    }
    fn saved(&self) -> Config {
        Config::load(&self.cfg()).unwrap()
    }
    fn press_text(&mut self, keys: &str) {
        for c in keys.chars() {
            self.key(Key::Text(c.into()));
        }
    }
}

#[test]
fn settings_apply_at_once_and_are_saved() {
    let mut ui = settings("a");
    ui.choose("language", "en");
    assert!(ui.shown().contains("Notes folder"), "{}", ui.shown());
    assert_eq!(ui.saved().language.as_deref(), Some("en"));
    ui.choose("language", "default");
    assert!(ui.shown().contains("メモのフォルダ"));
    assert_eq!(ui.saved().language, None);

    ui.click("tab-appearance");
    ui.choose("appearance", "dark");
    ui.click("accent-4");
    ui.click("font-size-more");
    ui.click("font-size-more");
    ui.click("font-size-less");
    let saved = ui.saved();
    assert_eq!((saved.appearance, saved.accent, saved.font_size), (Scheme::Dark, 4, 17));

    ui.click("tab-editor");
    for key in ["spellcheck", "pair-brackets", "pair-markdown", "indent-with-tabs"] {
        ui.click(key);
    }
    ui.click("indent-width-less");
    let saved = ui.saved();
    assert!(!(saved.spellcheck || saved.pair_brackets || saved.pair_markdown || saved.indent_with_tabs));
    assert_eq!(saved.indent_width, 3);
    assert_eq!(saved, ui.rt.state.config);
    assert!(saved.folder.is_some(), "ほかの設定は残す");
}

#[test]
fn a_new_version_offers_an_update_only_where_it_can_be_installed() {
    let mut ui = settings("a");
    ui.rt.update(|s, _| {
        s.updates.repository = "https://example.invalid/r".into();
        s.updates.status = Status::Found("9.0.0".into());
    });
    ui.rt.frame(0.0);
    assert!(!ui.has("install") && ui.shown().contains("ダウンロード"), "{}", ui.shown());

    ui.rt.update(|s, _| s.updates.target = Some("/Applications/Memoris.app".into()));
    ui.rt.frame(0.0);
    assert!(ui.has("install") && ui.shown().contains("変更履歴"));

    // 届かない公開先なので、押しても入れ替わらない。
    let app = ui.dir.path().join("Memoris.app");
    ui.rt.update(|s, _| s.updates.target = Some(app));
    ui.click("install");
    assert!(matches!(ui.rt.state.updates.status, Status::Installing(_)));

    ui.rt.update(|s, _| s.updates.status = Status::Installing("9.0.0".into()));
    ui.rt.frame(0.0);
    assert!(!ui.has("install") && !ui.has("check-now"), "更新中は二重に押せない");

    ui.rt.update(|s, _| s.updates.status = Status::NotInstalled("9.0.0".into()));
    ui.rt.frame(0.0);
    assert!(!ui.has("install") && ui.has("releases"), "手で入れる道を残す");
}

/// 新しい版の用意ができた状態。返すのは、今のアプリの中のファイル。
fn ready_to_update(ui: &mut Ui) -> PathBuf {
    let (work, app) = (ui.dir.path().join("work"), ui.dir.path().join("Memoris.app"));
    for (folder, version) in [(&app, "old"), (&work.join("Memoris.app"), "new")] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("version"), version).unwrap();
    }
    let staged = Staged { work, app: app.clone() };
    ui.rt.update(|s, _| {
        s.updates.status = Status::Installing("9.0.0".into());
        s.updates.staged = Some(staged);
    });
    app.join("version")
}

#[test]
fn updating_saves_the_note_and_then_swaps_the_app() {
    let mut ui = Ui::with("a");
    ui.typed("b");
    let version = ready_to_update(&mut ui);
    ui.rt.request_quit(rune::QuitReason::Update);
    assert!(ui.rt.quitted());
    assert_eq!(ui.on_disk(), "ab");
    assert_eq!(fs::read_to_string(version).unwrap(), "new");
}

#[test]
fn going_back_to_an_unsaved_note_cancels_the_update() {
    let mut ui = Ui::with("a");
    fs::remove_dir_all(ui.notes()).unwrap();
    ui.typed("b");
    let version = ready_to_update(&mut ui);
    ui.rt.request_quit(rune::QuitReason::Update);
    ui.rt.frame(0.0);
    ui.click("go-back");
    assert!(!ui.rt.quitted() && ui.text() == "ab");
    assert_eq!(fs::read_to_string(version).unwrap(), "old");
    assert_eq!(ui.rt.state.updates.status, Status::Found("9.0.0".into()));
    assert!(!ui.dir.path().join("work").exists());
}

#[test]
fn a_font_can_be_searched_chosen_and_reset() {
    let mut ui = settings("a");
    let Some(font) = rune::text::installed_families().last().map(|f| f.name().to_owned()) else { return };
    let row = format!("font-{font}");
    type FontOf = fn(&Config) -> &Option<String>;
    let slots: [(&str, FontOf); 3] = [
        ("text-font", |c| &c.text_font),
        ("mono-font", |c| &c.mono_font),
        ("interface-font", |c| &c.interface_font),
    ];
    ui.click("tab-appearance");
    for (slot, of) in slots {
        ui.click(slot);
        assert_eq!(ui.focused().as_deref(), Some("font-search"), "{slot}");
        assert!(!ui.has("font-reset"));
        ui.typed(&font.to_uppercase());
        ui.click(&row);
        assert_eq!(of(&ui.saved()).as_deref(), Some(font.as_str()), "{slot}");
        ui.click("font-reset");
        assert_eq!(*of(&ui.saved()), None, "{slot}");
        ui.typed("そんな書体はない");
        assert!(!ui.has(&row) && ui.shown().contains("見つかりません"));
        ui.click("font-back");
        assert!(ui.has(slot), "元の画面に戻る");
    }
}

/// 数百ある書体のうち、見えているあたりだけを作る。
#[test]
fn the_font_list_builds_only_what_is_near() {
    let mut ui = settings("a");
    let all = rune::text::installed_families();
    if all.len() < 100 {
        return;
    }
    ui.click("tab-appearance");
    ui.click("text-font");
    assert!(ui.has(&format!("font-{}", all[0].name())));
    let built = all.iter().filter(|f| ui.has(&format!("font-{}", f.name()))).count();
    assert!(built < 80, "{built} / {}", all.len());

    let search = ui.rect("font-search");
    for _ in 0..60 {
        ui.rt.wheel(search[0] + 20.0, search[1] + 150.0, -300.0);
        ui.rt.frame(0.016);
    }
    ui.wait(1.0);
    let last = format!("font-{}", all.last().unwrap().name());
    assert!(ui.has(&last), "最後まで送ると、最後の書体が見える");
    let row = ui.rect(&last);
    assert!(row[1] > search[1] && row[1] + row[3] <= 700.0, "{row:?}");
}

/// 読めない設定ファイルは上書きせず、変えられなかったことを知らせる。
#[test]
fn a_broken_settings_file_is_left_alone() {
    let mut ui = settings("a");
    fs::write(ui.cfg(), "folder = \n").unwrap();
    ui.click("tab-editor");
    ui.click("spellcheck");
    assert!(matches!(ui.rt.state.notice, Some(Notice::ConfigNotSaved(_))));
    assert_eq!(fs::read_to_string(ui.cfg()).unwrap(), "folder = \n");
}

#[test]
fn typing_pairs_brackets_and_marks() {
    let mut ui = Ui::with("");
    ui.press_text("(");
    assert_eq!(ui.text(), "()");
    ui.press_text("a) **b**");
    assert_eq!(ui.text(), "(a) **b**");
    ui.press_text(" [");
    ui.key(Key::Backspace);
    assert_eq!(ui.text(), "(a) **b** ");
    ui.command('z');
    assert_eq!(ui.text(), "(a) **b** []", "1 回で戻る");
    ui.rt.state.config.pair_brackets = false;
    ui.press_text("(");
    assert_eq!(ui.text(), "(a) **b** [(]");
}

#[test]
fn three_backticks_open_a_code_block() {
    let mut ui = Ui::with("");
    ui.press_text("```");
    assert_eq!(ui.text(), "```\n```");
    ui.command('z');
    assert_eq!(ui.text(), "``", "1 回で戻る");
    ui.press_text("`");
    ui.typed("rust");
    ui.key(Key::Enter);
    ui.typed("x");
    assert_eq!(ui.text(), "```rust\nx\n```");
}

/// 日本語入力を通した文字は、キーではなく確定した文として届く。
#[test]
fn text_from_an_input_method_pairs_too() {
    for commits in [&["`", "`", "`"][..], &["```"], &["``", "`"]] {
        let mut ui = Ui::with("");
        for c in commits {
            ui.composing(c);
            ui.typed(c);
        }
        assert_eq!(ui.text(), "```\n```", "{commits:?}");
        ui.key(Key::Enter);
        ui.typed("x");
        assert_eq!(ui.text(), "```\nx\n```", "{commits:?}");
    }
    let mut ui = Ui::with("");
    ui.typed("(");
    assert_eq!(ui.text(), "()");
    ui.typed("字");
    ui.typed(")");
    assert_eq!(ui.text(), "(字)");

    let mut ui = Ui::with("```\nx\n");
    ui.typed("```");
    assert_eq!(ui.text(), "```\nx\n```", "囲みを閉じるときは足さない");

    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-0");
    ui.typed("(");
    assert!(ui.text().contains("()"), "{}", ui.text());
}

#[test]
fn a_cell_does_not_open_a_code_block() {
    let mut ui = Ui::with(TABLE);
    let lines = ui.text().lines().count();
    ui.click("cell-0-1-0");
    ui.command('a');
    ui.key(Key::Backspace);
    ui.press_text("```");
    assert_eq!(ui.text().lines().count(), lines, "{}", ui.text());
}

#[test]
fn pairs_leave_input_methods_alone() {
    let mut ui = Ui::with("");
    ui.composing("か");
    ui.key(Key::Text("(".into()));
    assert!(!ui.text().contains(')'), "{}", ui.text());
}

#[test]
fn cells_pair_too() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-0");
    ui.press_text("(");
    assert!(ui.text().contains("()"), "{}", ui.text());
}

#[test]
fn tab_uses_spaces_when_asked() {
    let mut ui = Ui::with("- a");
    ui.rt.state.config.indent_with_tabs = false;
    ui.rt.state.config.indent_width = 3;
    ui.key(Key::Tab);
    assert_eq!(ui.text(), "   - a");
    ui.chord(Key::Tab, Mods { shift: true, ..Mods::default() });
    assert_eq!(ui.text(), "- a");
}

#[test]
fn the_text_size_follows_the_setting() {
    let mut ui = Ui::with(&"行\n".repeat(40));
    let before = ui.rect("editor")[3];
    ui.rt.state.config.font_size = 32;
    ui.rt.frame(0.0);
    ui.click("editor");
    assert!(ui.rect("editor")[3] > before * 1.8);
}

#[test]
fn an_emoji_goes_where_the_caret_was() {
    let mut ui = Ui::with("ab");
    ui.key(Key::Left);
    ui.command('e');
    ui.wait(0.1);
    assert_eq!(ui.focused().as_deref(), Some("emoji-search"));
    ui.typed("すし");
    assert_eq!(ui.text(), "ab", "検索の文字は本文に入らない");
    ui.key(Key::Enter);
    ui.wait(0.5);
    assert_eq!(ui.text(), "a🍣b");
    assert!(!ui.has("emoji-card"));
    ui.typed("c");
    assert_eq!(ui.text(), "a🍣cb", "続けて書ける");

    // 最近使ったものが先頭に出る。
    ui.wait(1.0);
    let mut ui = ui.restart();
    ui.command('e');
    assert!(ui.shown().contains("最近使った絵文字"));
    ui.click("emoji-0");
    assert_eq!(ui.text(), "a🍣cb🍣");
}

#[test]
fn an_emoji_goes_into_a_cell_and_the_search_box() {
    let mut ui = Ui::with(TABLE);
    ui.click("cell-0-1-0");
    ui.command('e');
    ui.typed("寿司");
    ui.key(Key::Enter);
    assert!(ui.text().lines().nth(4).unwrap().contains("🍣"), "{}", ui.text());

    let mut ui = Ui::with("a");
    ui.shift_command('f');
    ui.command('e');
    ui.typed("寿司");
    ui.key(Key::Enter);
    assert_eq!(ui.rt.state.find.query.text, "🍣");
    assert_eq!(ui.text(), "a");
    ui.typed("x");
    assert_eq!(ui.rt.state.find.query.text, "🍣x");
}

#[test]
fn arrows_move_through_the_emoji() {
    let mut ui = Ui::with("");
    ui.command('e');
    ui.key(Key::Right);
    ui.key(Key::Down);
    assert_eq!(ui.shown().lines().last(), Some("溶けている顔"), "2 行目の 2 つ目");
    ui.key(Key::Up);
    ui.key(Key::Left);
    ui.key(Key::Left);
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "😀");
    ui.command('e');
    for _ in 0..40 {
        ui.key(Key::Down);
    }
    ui.wait(0.5);
    let (card, name) = (ui.rect("emoji-list"), ui.rect("emoji-row-42"));
    assert!(name[1] >= card[1] && name[1] + name[3] <= card[1] + card[3] + 0.5, "{card:?} {name:?}");
}

#[test]
fn a_tab_shows_its_emoji() {
    let mut ui = Ui::with("");
    ui.command('e');
    ui.click("emoji-tab-8");
    ui.wait(0.1);
    assert!(ui.shown().contains("🏁"), "{}", ui.shown());
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "🏁");
}

#[test]
fn emoji_search_waits_for_the_composition() {
    let mut ui = Ui::with("");
    ui.command('e');
    ui.composing("すｓ");
    assert!(ui.has("emoji-0"), "変換中は、一覧を変えない");
    ui.key(Key::Enter);
    assert!(ui.has("emoji-card") && ui.text().is_empty(), "変換を確定する Enter では入れない");
}

#[test]
fn popups_close_and_give_the_caret_back() {
    type Close = fn(&mut Ui);
    let ways: [(&str, Close); 3] =
        [("Esc", |ui| ui.key(Key::Escape)), ("同じキー", |_| {}), ("外を押す", |ui| ui.click_at(300.0, 4.0))];
    for (key, card) in [('e', "emoji-card"), ('/', "shortcuts-card")] {
        for (name, close) in ways {
            let mut ui = Ui::with("a");
            ui.command(key);
            ui.wait(0.5);
            assert!(ui.has(card), "{name}");
            if name == "同じキー" {
                ui.command(key);
            }
            close(&mut ui);
            ui.wait(0.5);
            assert!(!ui.has(card), "{card} {name}");
            ui.typed("b");
            assert_eq!(ui.text(), "ab", "{card} {name}");
        }
    }
}

#[test]
fn the_help_button_lists_the_keys() {
    let mut ui = Ui::with("a");
    ui.click("shortcuts");
    ui.wait(0.5);
    let shown = ui.shown();
    for want in ["キーボードショートカット", "今日のノート", "絵文字を選ぶ"] {
        assert!(shown.contains(want), "{shown}");
    }
    let (card, button) = (ui.rect("shortcuts-card"), ui.rect("shortcuts"));
    assert!(card[1] >= 0.0 && card[1] + card[3] <= button[1], "{card:?} {button:?}");
    assert!(card[3] > 400.0, "一覧がつぶれない: {card:?}");
    assert!(button[0] > 850.0 && button[1] > 600.0, "右下にある: {button:?}");
    ui.command('e');
    assert!(ui.has("emoji-card") && !ui.has("shortcuts-card"));
    ui.command('n');
    assert!(!ui.has("emoji-card") && ui.open_file() != ui.note(), "ほかのキーは、閉じてから動く");
}

#[test]
fn popups_fit_in_the_smallest_window() {
    for (key, card) in [('e', "emoji-card"), ('/', "shortcuts-card")] {
        let Ui { rt, dir } = Ui::with(&"行\n".repeat(30));
        drop(rt);
        let mut ui = Ui::sized(dir, "ja-JP", (420.0, 360.0));
        ui.command(key);
        ui.wait(0.5);
        let r = ui.rect(card);
        assert!(r[0] >= 0.0 && r[1] >= 0.0 && r[0] + r[2] <= 420.0 && r[1] + r[3] <= 360.0, "{card} {r:?}");
        let list = ui.rect(if key == 'e' { "emoji-list" } else { "shortcut-list" });
        assert!(list[3] > 100.0 && list[1] + list[3] <= r[1] + r[3], "枠からはみ出ない: {list:?} {r:?}");
        let (status, button) = (ui.rect("status"), ui.rect("shortcuts"));
        assert!(status[0] + status[2] <= button[0], "{status:?} {button:?}");
    }
}

#[test]
fn first_run_has_no_popups() {
    let mut ui = Ui::first_run();
    ui.command('e');
    ui.command('/');
    assert!(!ui.has("emoji-card") && !ui.has("shortcuts-card"));
}

// ---- 手前に表示 ----

#[test]
fn floating_is_switched_by_key_and_right_click_and_remembered() {
    let mut ui = Ui::with("a");
    assert!(!ui.saved().float_on_top);
    ui.shift_command('t');
    assert!(ui.rt.state.config.float_on_top && ui.saved().float_on_top);
    assert_eq!(ui.text(), "a", "キーは本文に入らない");

    let mut ui = ui.restart();
    for (key, on) in [("editor", false), ("title-bar", true), ("side-title-bar", false)] {
        ui.right_click(key);
        let item = format!("{:?}", ui.rt.popup_menu().unwrap().find("float-on-top").unwrap());
        assert!(item.contains(&format!("checked: {}", !on)), "{key}: 今の状態に印がつく: {item}");
        ui.rt.resolve_popup(Some("float-on-top")).unwrap();
        ui.rt.frame(0.0);
        assert_eq!((ui.rt.state.config.float_on_top, ui.saved().float_on_top), (on, on), "{key}");
    }
}

// ---- メモを探して開く ----

impl Ui {
    fn go_to(&mut self, query: &str) {
        self.command('o');
        if !query.is_empty() {
            self.typed(query);
        }
        self.wait_until("一覧", |ui| !ui.rt.state.is_listing());
        self.rt.frame(0.0);
    }
}

#[test]
fn command_o_finds_notes_by_title_folder_and_name() {
    let mut ui = Ui::with("# 最初");
    fs::create_dir(ui.notes().join("仕事")).unwrap();
    let work = ui.notes().join("仕事/2026-12-24.md");
    fs::write(&work, "# 議事録 Alpha\n本文").unwrap();
    for query in ["alpha", "仕事", "2026-12-24", "議事　仕事"] {
        ui.open(&ui.note());
        ui.go_to(query);
        assert!(ui.shown().contains("議事録 Alpha"), "{query}");
        ui.key(Key::Enter);
        assert_eq!(ui.open_file(), work, "{query}");
        assert!(!ui.has("switcher-card"));
        assert_eq!(ui.focused().as_deref(), Some("editor"));
    }
    // 言葉がなければ、前のメモに戻れる。
    ui.go_to("");
    ui.key(Key::Enter);
    assert_eq!(ui.open_file(), ui.note());
    // 本文だけにある語では見つけない。
    ui.go_to("本文");
    assert!(ui.has("switcher-0") && !ui.has("switcher-1"), "作る行だけになる");
    ui.key(Key::Escape);
    assert!(!ui.has("switcher-card"));
    assert_eq!(ui.focused().as_deref(), Some("editor"));
}

#[test]
fn a_name_that_does_not_exist_makes_a_note() {
    let mut ui = Ui::with("# 買い物");
    ui.go_to("買い");
    assert!(ui.shown().contains("新しく作る"));
    ui.key(Key::Down);
    ui.key(Key::Enter);
    assert_eq!(ui.text(), "# 買い\n");
    assert_eq!(ui.open_file(), ui.notes().join("買い.md"));
    assert_eq!(fs::read_to_string(ui.open_file()).unwrap(), "# 買い\n", "すぐにファイルにする");
    ui.typed("卵");
    assert_eq!(ui.text(), "# 買い\n卵");

    ui.go_to("買い物");
    // 文字で探すと、前に閉じた一覧の、消えていく途中の行も見つかる。
    assert!(ui.has("switcher-0") && !ui.has("switcher-1"), "同じ題名があれば、作る行は出さない");
    ui.chord(Key::Enter, Mods { shift: true, ..Mods::default() });
    assert_eq!(ui.text(), "# 買い物\n", "Shift+Enter なら作る");
    assert_ne!(ui.open_file(), ui.note());
}

#[test]
fn enter_before_the_list_arrives_does_not_make_a_duplicate() {
    let mut ui = Ui::with("a");
    let b = ui.notes().join("b.md");
    fs::write(&b, "# 遠い").unwrap();
    ui.command('o');
    ui.typed("遠い");
    ui.key(Key::Enter);
    ui.wait_until("一覧", |ui| !ui.rt.state.is_listing());
    ui.rt.frame(0.0);
    assert_eq!(ui.open_file(), b);
    assert_eq!(fs::read_dir(ui.notes()).unwrap().count(), 2);
}

#[test]
fn a_composed_name_waits_for_the_commit() {
    let mut ui = Ui::with("a");
    ui.command('o');
    ui.composing("にほん");
    ui.key(Key::Enter);
    assert!(ui.has("switcher-card"), "変換の Enter では作らない");
    ui.command('o');
    ui.typed("日本");
    ui.command('o');
    assert!(!ui.has("switcher-card"), "もう一度で閉じる");
    assert_eq!(ui.text(), "a");
}

#[test]
fn back_and_forward_follow_the_notes_seen() {
    let mut ui = Ui::with("a");
    let [a, b, c] = ["t.md", "b.md", "c.md"].map(|n| ui.notes().join(n));
    let go = |ui: &mut Ui, key| ui.chord(key, Mods { cmd: true, alt: true, ..Mods::default() });
    for path in [&b, &c] {
        fs::write(path, "字").unwrap();
        ui.open(path);
    }
    ui.command('n');
    // 何も書かなかった新しいメモには、進めない。
    for (key, want) in [
        (Key::Left, &c),
        (Key::Right, &c),
        (Key::Left, &b),
        (Key::Left, &a),
        (Key::Left, &a),
        (Key::Right, &b),
        (Key::Right, &c),
        (Key::Right, &c),
    ] {
        go(&mut ui, key.clone());
        assert_eq!(ui.open_file(), want, "{key:?}");
    }
    // 消えたメモは飛ばす。書きかけは保存してから移る。
    fs::remove_file(&b).unwrap();
    ui.typed("!");
    go(&mut ui, Key::Left);
    assert_eq!(ui.open_file(), a);
    assert_eq!(fs::read_to_string(&c).unwrap(), "字!");
    // 別のメモを開いたら、進む先はなくなる。
    ui.command('n');
    ui.typed("新");
    let new = ui.open_file().to_owned();
    go(&mut ui, Key::Right);
    assert_eq!(ui.open_file(), new);
}

// 同期。サーバー、鍵の保管場所、時計は、すべて手元の代わりのもの。

const URL: &str = "https://memo.example.com";

fn key(c: char) -> String {
    c.to_string().repeat(64)
}

/// サーバーまでの道と、鍵の保管場所。`Clone` は同じものを指す。
#[derive(Clone)]
struct Cloud {
    server: FakeServer,
    road: Arc<Mutex<Road>>,
}

struct Road {
    /// この種類の要求を、`open` まで待たせる。None の中身は、どの要求も。
    shut: Option<Option<Method>>,
    /// 待っている要求がある。
    is_waiting: bool,
    /// やめろと言われても、待ち続ける。
    is_deaf: bool,
    /// 要求のたびに、スレッドごと終わってしまう。
    is_deadly: bool,
    /// サーバーの代わりに、いつもこの状態で答える。
    status: Option<u16>,
    /// つながらなかったときに、curl を調べると分かること。
    curl: Option<CurlProblem>,
    /// 通信を始めた回数。同期の 1 回と、つなぐときの 1 回ごとに増える。
    rounds: usize,
    /// 通信を終えた回数。
    ended: usize,
    requests: usize,
    accounts: Vec<Account>,
    key: Option<String>,
    /// 鍵の読み、書き、消しの失敗。
    failures: [Option<io::ErrorKind>; 3],
    key_calls: Vec<(&'static str, thread::ThreadId)>,
    time: SystemTime,
}

struct Line(Cloud, Cancel);

impl Drop for Line {
    fn drop(&mut self) {
        self.0.road().ended += 1;
    }
}

impl Transport for Line {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        let Line(cloud, cancel) = self;
        let one = |request: &Request| {
            cloud.road().requests += 1;
            loop {
                let mut road = cloud.road();
                if cancel.is_cancelled() && !road.is_deaf {
                    return Err(Offline);
                }
                match road.shut {
                    Some(method) if method.is_none_or(|method| method == request.method) => {
                        road.is_waiting = true;
                    }
                    _ => break,
                }
                drop(road);
                thread::sleep(Duration::from_millis(1));
            }
            if cloud.road().is_deadly {
                std::panic::resume_unwind(Box::new("スレッドの終わり"));
            }
            match cloud.road().status {
                Some(0) => Err(Offline),
                Some(429) => Ok(Response { status: 429, headers: vec![], body: vec![] }),
                Some(status) => {
                    let headers = vec![("Memoris-Api".into(), "1".into())];
                    let body = br#"{"error":"unauthorized"}"#.to_vec();
                    Ok(Response { status, headers, body })
                }
                None => self.0.server.send(std::slice::from_ref(request)).remove(0),
            }
        };
        requests.iter().map(one).collect()
    }

    fn curl_problem(&self) -> Option<CurlProblem> {
        self.0.road().curl
    }
}

impl Keys for Cloud {
    fn load(&self, _: &Path) -> io::Result<Option<String>> {
        self.key_call("load", 0).map(|road| road.key.clone())
    }
    fn load_or_make(&self, _: &Path) -> io::Result<String> {
        // 壊れた鍵は、作り直す
        let mut road = self.road();
        if road.failures[0] == Some(io::ErrorKind::InvalidData) {
            (road.failures[0], road.key) = (None, None);
        }
        drop(road);
        let mut road = self.key_call("make", 0)?;
        Ok(road.key.get_or_insert_with(memoris::sync::new_key).clone())
    }
    fn save(&self, _: &Path, key: &str) -> io::Result<()> {
        self.key_call("save", 1).map(|mut road| road.key = Some(key.to_owned()))
    }
    fn forget(&self, _: &Path) -> io::Result<()> {
        self.key_call("forget", 2).map(|mut road| road.key = None)
    }
}

impl Cloud {
    fn new() -> Cloud {
        let road = Road {
            shut: None,
            is_waiting: false,
            is_deaf: false,
            curl: None,
            is_deadly: false,
            status: None,
            rounds: 0,
            ended: 0,
            requests: 0,
            accounts: vec![],
            key: Some(key('a')),
            failures: [None; 3],
            key_calls: vec![],
            // 2027-01-15 08:00:00 UTC
            time: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
        };
        Cloud { server: FakeServer::default(), road: Arc::new(Mutex::new(road)) }
    }

    fn road(&self) -> MutexGuard<'_, Road> {
        self.road.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn key_call(&self, name: &'static str, n: usize) -> io::Result<MutexGuard<'_, Road>> {
        let mut road = self.road();
        road.key_calls.push((name, thread::current().id()));
        match road.failures[n] {
            Some(kind) => Err(io::Error::new(kind, "使えない")),
            None => Ok(road),
        }
    }

    fn key_calls(&self) -> Vec<&'static str> {
        self.road().key_calls.iter().map(|(name, _)| *name).collect()
    }

    fn outside(&self) -> Outside {
        let (line, time) = (self.clone(), self.clone());
        let transport = move |account: &Account, cancel: &Cancel| -> Box<dyn Transport> {
            let mut road = line.road();
            road.rounds += 1;
            road.accounts.push(account.clone());
            Box::new(Line(line.clone(), cancel.clone()))
        };
        Outside {
            transport: Arc::new(transport),
            keys: Arc::new(self.clone()),
            time: Arc::new(move || time.road().time),
        }
    }

    fn rounds(&self) -> usize {
        self.road().rounds
    }

    fn is_idle(&self) -> bool {
        let road = self.road();
        road.ended == road.rounds
    }

    fn shut(&self, method: Option<Method>) {
        let mut road = self.road();
        (road.shut, road.is_waiting) = (Some(method), false);
    }

    fn open(&self) {
        self.road().shut = None;
    }

    fn text(&self, path: &str) -> Option<String> {
        self.server.body(path).map(|body| String::from_utf8(body).unwrap())
    }

    fn seq(&self, path: &str) -> u64 {
        self.server
            .rows()
            .into_iter()
            .find(|row| row.path.eq_ignore_ascii_case(path))
            .map_or(0, |row| row.seq)
    }

    /// ほかの端末が書く。
    fn put(&self, path: &str, body: impl AsRef<[u8]>) {
        self.put_dated(path, body, None);
    }

    /// ほかの端末が、`modified` に書いたことにする。
    fn put_dated(&self, path: &str, body: impl AsRef<[u8]>, modified: Option<u64>) {
        let body = body.as_ref().to_vec();
        let hash = rune_sha::hex_lower(&rune_sha::sha256(&body));
        let upload = Upload { path: path.into(), base: self.seq(path), hash, modified, body };
        Remote::new(self.server.clone()).put(vec![upload]).remove(0).unwrap();
    }

    /// ほかの端末が消す。
    fn delete(&self, path: &str) {
        Remote::new(self.server.clone()).delete(&[(path.into(), self.seq(path))]).remove(0).unwrap();
    }

    /// ほかの端末が題名を直し、名前も変わる。本物の端末と同じ順と印で送る。
    fn rename(&self, old: &str, new: &str, body: &str) {
        let hash = rune_sha::hex_lower(&rune_sha::sha256(&self.server.body(old).unwrap()));
        self.put(new, body);
        self.put(old, mark_text(old, &memoris::sync::key(new), &hash));
        self.delete(old);
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 30, "{what} を待ちきれない");
        thread::sleep(Duration::from_millis(1));
    }
}

impl Ui {
    /// つないである状態で起動したところ。まだ 1 度も同期していない。
    fn connected(text: &str, cloud: &Cloud) -> Ui {
        let dir = Ui::files(text);
        Config::set_sync_url(&dir.path().join("cfg/config.toml"), Some(URL)).unwrap();
        Ui::start_with(dir, cloud)
    }
    /// 起動の後の同期まで済んだところ。
    fn synced(text: &str, cloud: &Cloud) -> Ui {
        let mut ui = Ui::connected(text, cloud);
        ui.wait(2.1);
        ui.finish_round();
        assert_eq!(ui.phase(), &Phase::Ready);
        ui
    }
    /// 同期を使っていないが、使い始めれば `cloud` につながる。
    fn unconnected(text: &str, cloud: &Cloud) -> Ui {
        Ui::start_with(Ui::files(text), cloud)
    }
    fn restart_with(self, cloud: &Cloud) -> Ui {
        let Ui { rt, dir } = self;
        drop(rt);
        Ui::start_with(dir, cloud)
    }
    fn start_with(dir: TempDir, cloud: &Cloud) -> Ui {
        Ui::sized_with(dir, cloud, (900.0, 640.0))
    }
    fn sized_with(dir: TempDir, cloud: &Cloud, size: (f32, f32)) -> Ui {
        let mut state = State::start(dir.path().join("cfg"), &["ja-JP".to_owned()]);
        state.syncing.outside = cloud.outside();
        Ui::run(dir, state, size)
    }
    fn phase(&self) -> &Phase {
        &self.rt.state.syncing.phase
    }
    /// 時計を進めずに、画面を動かす。
    fn poll(&mut self) {
        self.rt.update(|_, _| {});
        self.rt.frame(0.0);
    }
    /// 頼んだことが裏で済み、画面に届くまで待つ。画面の時計は進めない。
    fn finish_round(&mut self) {
        let start = Instant::now();
        while self.rt.state.syncing.is_busy() {
            assert!(start.elapsed().as_secs() < 30, "同期が終わらない: {:?}", self.phase());
            thread::sleep(Duration::from_millis(1));
            self.poll();
        }
    }
    fn sync_now(&mut self) {
        self.rt.update(|s, _| s.sync_now());
        self.poll();
        self.finish_round();
    }
    fn focus(&mut self, focused: bool) {
        self.rt.window_focus(focused);
        self.poll();
    }
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.notes())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

fn account(c: char) -> Account {
    Account { url: URL.into(), key: key(c) }
}

/// 使わない人には、スレッドもファイルも、起きる理由も増やさない。
#[test]
fn sync_that_is_off_does_nothing() {
    let cloud = Cloud::new();
    let mut ui = Ui::unconnected("a", &cloud);
    let files = |ui: &Ui| {
        let mut names: Vec<_> =
            fs::read_dir(ui.dir.path().join("cfg")).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before = files(&ui);
    // 初めの 5 秒は、キャレットの点滅が止まるのを待つだけ。同期の 2 秒では起きない
    ui.wait(1.0);
    assert_eq!(ui.rt.next_wake().map(|d| d.as_secs_f64().round()), Some(4.0));
    ui.wait(9.0);
    assert_eq!(ui.rt.next_wake(), None);
    ui.typed("b");
    ui.wait(6.0);
    assert_eq!((ui.on_disk().as_str(), ui.rt.next_wake()), ("ab", None));
    ui.focus(false);
    ui.focus(true);
    ui.rt.update(|s, _| s.sync_now());
    ui.wait(100.0);
    assert!(!ui.rt.state.syncing.has_thread() && !ui.rt.state.syncing.is_busy());
    assert_eq!((ui.phase(), cloud.rounds(), cloud.key_calls()), (&Phase::Off, 0, vec![]));
    assert_eq!(files(&ui), before);
    ui.typed("c");
    ui.rt.request_quit(rune::QuitReason::User);
    assert_eq!(ui.rt.quit_cleanup_status(), rune::QuitCleanupStatus::Completed);
    assert_eq!((ui.on_disk().as_str(), cloud.rounds()), ("abc", 0));
}

/// 鍵を読むことも、窓を出すのを待たせない。
#[test]
fn sync_starts_two_seconds_after_the_launch() {
    let cloud = Cloud::new();
    let mut ui = Ui::connected("a", &cloud);
    // 起動してすぐに前に出たのは、戻ったのではない
    ui.focus(false);
    ui.focus(true);
    ui.wait(1.9);
    assert!(!ui.rt.state.syncing.has_thread());
    assert_eq!((cloud.rounds(), cloud.key_calls()), (0, vec![]));
    ui.wait(0.2);
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.text("t.md").as_deref()), (&Phase::Ready, Some("a")));
    assert!(ui.rt.state.syncing.last.is_some() && ui.rt.state.syncing.usage.is_some());
    ui.sync_now();
    assert_eq!(cloud.key_calls(), ["load"], "鍵は 1 度だけ読む");
    assert_ne!(cloud.road().key_calls[0].1, thread::current().id(), "画面のスレッドで読まない");
}

#[test]
fn a_saved_note_is_sent_after_three_seconds() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    ui.typed("b");
    ui.wait(0.31);
    assert_eq!(ui.on_disk(), "ab");
    ui.wait(2.9);
    assert_eq!((cloud.rounds(), ui.phase()), (1, &Phase::Ready));
    ui.wait(0.2);
    ui.finish_round();
    assert_eq!((cloud.rounds(), cloud.text("t.md").as_deref()), (2, Some("ab")));
}

#[test]
fn changes_are_fetched_only_while_the_window_is_in_front() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.put("t.md", "a2");
    ui.wait(59.0);
    assert_eq!((cloud.rounds(), ui.text()), (1, "a"));
    ui.wait(1.5);
    ui.finish_round();
    assert_eq!((cloud.rounds(), ui.text()), (2, "a2"));

    ui.focus(false);
    cloud.put("t.md", "a3");
    ui.wait(200.0);
    assert_eq!((cloud.rounds(), ui.on_disk().as_str(), ui.rt.next_wake()), (2, "a2", None));
    ui.focus(true);
    ui.finish_round();
    assert_eq!((cloud.rounds(), ui.text()), (3, "a3"));
}

/// 窓を離れたときの保存は、裏でも送る。送り終えたら、何もしない。
#[test]
fn text_saved_on_leaving_the_window_is_sent_from_the_background() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    ui.typed("b");
    cloud.road().status = Some(0);
    ui.focus(false);
    ui.wait(3.1);
    ui.finish_round();
    assert_eq!((cloud.rounds(), ui.phase()), (2, &Phase::Stopped(Stopped::Offline)));
    cloud.road().status = None;
    ui.wait(5.1);
    ui.finish_round();
    assert_eq!(cloud.text("t.md").as_deref(), Some("ab"));
    ui.wait(500.0);
    assert_eq!((cloud.rounds(), ui.rt.next_wake()), (3, None));
}

/// curl がないか古いなら、そう出す。直れば、つながらなかったときと同じように、自分で続ける。
#[test]
fn a_missing_or_old_curl_is_named_and_tried_again() {
    for (why, short, want) in [
        (CurlProblem::Missing, "curl がありません", "curl 7.75 以降をインストール"),
        (CurlProblem::TooOld, "curl が古すぎます", "7.75 以降に更新"),
    ] {
        let cloud = Cloud::new();
        // 初めてつなぐとき。理由は欄の下に出す
        (cloud.road().status, cloud.road().curl) = (Some(0), Some(why));
        let mut ui = Ui::unconnected("a", &cloud);
        open_sync_page(&mut ui);
        ui.rt.update(|s, _| s.connect(account('a')));
        ui.finish_round();
        assert!(has_in_settings(&mut ui, "sync-failure"));
        let shown = settings_text(&mut ui);
        assert!(shown.contains(want), "{shown}");

        cloud.road().status = None;
        let mut ui = Ui::synced("a", &cloud);
        cloud.road().status = Some(0);
        ui.sync_now();
        assert_eq!(ui.phase(), &Phase::Stopped(Stopped::Curl(why)));
        assert!(ui.shown().contains(short), "{}", ui.shown());
        let rounds = cloud.rounds();
        ui.wait(4.5);
        assert_eq!(cloud.rounds(), rounds);
        cloud.road().status = None;
        ui.wait(0.55);
        ui.finish_round();
        assert_eq!((cloud.rounds(), ui.phase()), (rounds + 1, &Phase::Ready));
    }
}

#[test]
fn a_lost_connection_is_retried_less_and_less_often() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().status = Some(0);
    ui.sync_now();
    let mut rounds = cloud.rounds();
    for seconds in [5.0, 10.0, 20.0, 40.0, 80.0, 160.0, 300.0, 300.0] {
        // 答えが届いた時刻から数えるので、少しだけ早まることがある
        ui.wait(seconds - 0.5);
        assert_eq!(cloud.rounds(), rounds, "{seconds}");
        ui.wait(0.55);
        ui.finish_round();
        rounds += 1;
        assert_eq!(cloud.rounds(), rounds, "{seconds}");
    }
    // 保存しても、早くはならない
    ui.typed("b");
    ui.wait(10.0);
    assert_eq!(cloud.rounds(), rounds);
    ui.focus(false);
    ui.focus(true);
    ui.finish_round();
    assert_eq!(cloud.rounds(), rounds + 1, "窓に戻れば、すぐに試す");
    cloud.road().status = None;
    ui.sync_now();
    assert_eq!((ui.phase(), cloud.text("t.md").as_deref()), (&Phase::Ready, Some("ab")));
    cloud.road().status = Some(0);
    ui.sync_now();
    rounds = cloud.rounds();
    ui.wait(5.1);
    ui.finish_round();
    assert_eq!(cloud.rounds(), rounds + 1, "うまくいけば、5 秒に戻る");
}

#[test]
fn a_daily_limit_waits_for_midnight() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().status = Some(429);
    ui.sync_now();
    let rounds = cloud.rounds();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::DailyLimit));
    ui.typed("b");
    ui.focus(false);
    ui.focus(true);
    ui.wait(400.0);
    assert_eq!(cloud.rounds(), rounds);
    // 08:00 から 16 時間後。その間、時計を見に起きることもない
    let wake = ui.rt.next_wake().unwrap().as_secs_f64();
    assert!(wake > 15.8 * 3600.0 && wake <= 16.0 * 3600.0, "{wake}");
    // パソコンが眠っている間に、日が変わった
    cloud.road().status = None;
    cloud.road().time += Duration::from_secs(16 * 3600);
    ui.poll();
    ui.finish_round();
    assert_eq!((cloud.rounds(), ui.phase()), (rounds + 1, &Phase::Ready));
}

/// いっぱいのサーバーに、同じ大きなメモを毎分送り続けない。その間も、入るものは送る。
#[test]
fn a_full_server_is_asked_again_only_by_the_person() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    fs::write(ui.notes().join("large.md"), "a large note").unwrap();
    // Windows では、`\` は区切りなので、この名前のファイルは作れない
    #[cfg(unix)]
    fs::write(ui.notes().join("bad\\name.md"), "").unwrap();
    cloud.server.leave_room(Some(3));
    ui.sync_now();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::Full));
    #[cfg(unix)]
    assert_eq!(ui.rt.state.syncing.skipped.len(), 1, "いっぱいでも、同期していないファイルが分かる");
    // 状態と変更を聞くだけ
    let requests = cloud.road().requests;
    ui.wait(60.5);
    ui.finish_round();
    assert_eq!((cloud.road().requests, ui.phase()), (requests + 2, &Phase::Stopped(Stopped::Full)));
    ui.typed("b");
    ui.wait(4.0);
    ui.finish_round();
    assert_eq!(cloud.text("t.md").as_deref(), Some("ab"));
    // 空きができたことは、使う人が知っている
    cloud.server.leave_room(None);
    ui.wait(60.5);
    ui.finish_round();
    assert_eq!(cloud.text("large.md"), None);
    ui.sync_now();
    assert_eq!((ui.phase(), cloud.text("large.md").is_some()), (&Phase::Ready, true));
}

/// 大きなメモが 1 つ入らないだけなら、終了するときに、書いたばかりの文章は送る。送るものがなければ、待たない。
#[test]
fn quitting_sends_what_fits_on_a_full_server() {
    for writes in [true, false] {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        fs::write(ui.notes().join("large.md"), "a large note").unwrap();
        cloud.server.leave_room(Some(3));
        ui.typed("b");
        ui.wait(4.0);
        ui.finish_round();
        assert_eq!(ui.phase(), &Phase::Stopped(Stopped::Full));
        let rounds = cloud.rounds();
        if writes {
            ui.typed("c");
        }
        ui.rt.request_quit(rune::QuitReason::User);
        wait_for("終了", || {
            ui.rt.frame(0.0);
            ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed
        });
        assert_eq!(cloud.rounds(), rounds + usize::from(writes));
        assert_eq!(cloud.text("t.md").as_deref(), Some(if writes { "abc" } else { "ab" }));
    }
}

#[test]
fn a_refused_key_waits_for_the_person() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().status = Some(401);
    ui.sync_now();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::Unauthorized));
    let rounds = cloud.rounds();
    ui.typed("b");
    ui.focus(false);
    ui.focus(true);
    ui.wait(400.0);
    assert_eq!((cloud.rounds(), ui.rt.next_wake()), (rounds, None));
    cloud.road().status = None;
    ui.sync_now();
    assert_eq!((ui.phase(), cloud.text("t.md").as_deref()), (&Phase::Ready, Some("ab")));
}

/// 同期の間に何度頼まれても、終わってからもう 1 度だけ行う。窓に戻ったので、その後にもう 1 度確かめる。
#[test]
fn a_trigger_during_a_round_leads_to_one_more() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    for _ in 0..3 {
        ui.focus(false);
        ui.focus(true);
        ui.rt.update(|s, _| s.sync_now());
        ui.poll();
    }
    assert_eq!(cloud.rounds(), 2);
    cloud.open();
    ui.finish_round();
    ui.wait(1.0);
    ui.finish_round();
    assert_eq!(cloud.rounds(), 3);
    for _ in 0..3 {
        ui.wait(10.0);
        ui.finish_round();
        assert_eq!(cloud.rounds(), 4);
    }
}

#[test]
fn an_edit_from_another_device_arrives_in_the_open_note() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("一行目\n二行目", &cloud);
    ui.rt.state.edit.set_caret("一行目".len());
    cloud.put("t.md", "一行目\n二行目\n三行目");
    ui.sync_now();
    assert_eq!((ui.text(), ui.caret()), ("一行目\n二行目\n三行目", "一行目".len()));
    assert_eq!(ui.rt.state.notice, None);

    // 受け取る間に変換を始めたら、確定するまで変えない
    cloud.put("t.md", "次");
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    ui.composing("へん");
    // 始まる前は、もう終わったように見える
    wait_for("要求", || cloud.road().is_waiting);
    cloud.open();
    wait_for("同期の終わり", || cloud.is_idle());
    assert_eq!(ui.on_disk(), "次");
    // 答えは、通信を終えてすぐに届く
    for _ in 0..50 {
        thread::sleep(Duration::from_millis(1));
        ui.wait(0.05);
    }
    assert!(ui.rt.state.edit.is_composing() && ui.text().starts_with("一行目"));
    assert_eq!(ui.phase(), &Phase::Syncing, "表示も変えない");
    ui.rt.ime(Ime::Preedit(String::new(), None, vec![]));
    ui.poll();
    ui.finish_round();
    assert_eq!((ui.text(), ui.rt.state.notice.is_none()), ("次", true));
}

/// 両方で直したら、手元の内容は控えに残し、今ある知らせを出す。
#[test]
fn edits_on_both_sides_leave_a_copy_and_a_notice() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("元", &cloud);
    ui.typed("+手元");
    cloud.put("t.md", "ほか");
    ui.wait(3.5);
    ui.finish_round();
    assert_eq!(ui.text(), "ほか");
    let Some(Notice::SyncConflict(copy)) = &ui.rt.state.notice else { panic!("{:?}", ui.rt.state.notice) };
    assert_eq!(fs::read_to_string(copy).unwrap(), "元+手元");
    assert_eq!(ui.rt.state.recent.entries(), [ui.note(), copy.clone()]);
    // ほかのアプリのせいにせず、控えのある場所と名前を言う
    let (shown, name) = (ui.shown(), copy.file_name().unwrap().to_string_lossy().into_owned());
    assert!(shown.contains("同期が競合しました") && shown.contains("同じフォルダ"), "{shown}");
    assert!(shown.contains(&name) && !shown.contains("ほかのアプリ"), "{shown}");
}

/// 消されたことに気づく前でも、離れるときに作り直さない。同期の途中でも同じ。
#[test]
fn a_note_removed_elsewhere_is_not_written_back() {
    type Leave = fn(&mut Ui);
    let ways: [(&str, Leave); 4] = [
        ("new", |ui| ui.command('n')),
        ("open", |ui| ui.rt.state.open_path(&ui.notes().join("b.md"))),
        ("close", |ui| _ = ui.rt.request_close()),
        ("quit", |ui| _ = ui.rt.request_quit(rune::QuitReason::User)),
    ];
    for (name, leave) in ways {
        for is_running in [false, true] {
            let cloud = Cloud::new();
            let mut ui = Ui::synced("残る", &cloud);
            // 送るものを作って、外した後の要求で止められるようにする
            fs::write(ui.notes().join("b.md"), "b").unwrap();
            cloud.delete("t.md");
            let note = ui.note();
            if is_running {
                cloud.shut(Some(Method::Put));
                ui.rt.update(|s, _| s.sync_now());
                ui.poll();
                wait_for("削除", || cloud.road().is_waiting);
                assert!(!note.exists());
            } else {
                ui.sync_now();
                assert_eq!(ui.rt.state.notice, Some(Notice::RemovedElsewhere));
                assert_eq!(ui.text(), "残る", "本文は出したまま");
                assert!(ui.shown().contains("ほかの端末で消されました"));
            }
            leave(&mut ui);
            cloud.open();
            ui.wait(1.0);
            assert!(!note.exists(), "{name} {is_running}");
            drop(ui.rt);
            assert_eq!(cloud.text("t.md"), None, "{name} {is_running}");
        }
    }
}

#[test]
fn typing_in_a_note_removed_elsewhere_makes_it_again() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("残る", &cloud);
    cloud.delete("t.md");
    ui.sync_now();
    assert_eq!(ui.names(), Vec::<String>::new());
    ui.click("notice-close");
    ui.click("editor");
    ui.typed("!");
    ui.wait(4.0);
    ui.finish_round();
    assert_eq!((ui.on_disk().as_str(), &ui.rt.state.notice), ("残る!", &None));
    assert_eq!(cloud.text("t.md").as_deref(), Some("残る!"));

    // また消されれば、また知らせる
    cloud.delete("t.md");
    ui.sync_now();
    assert_eq!(ui.rt.state.notice, Some(Notice::RemovedElsewhere));
    // 戻ってきたら、知らせは消える。その後に外で消されたのなら、ふつうの削除
    cloud.put("t.md", "残る!");
    ui.sync_now();
    assert_eq!((ui.on_disk().as_str(), &ui.rt.state.notice), ("残る!", &None));
    fs::remove_file(ui.note()).unwrap();
    ui.rt.state.check_disk();
    assert_eq!(ui.rt.state.notice, Some(Notice::Deleted));
}

/// 外される前に打って、まだ保存していない文章は、消された後も残す。
#[test]
fn text_typed_just_before_the_removal_is_kept() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.delete("t.md");
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    ui.typed("b");
    let note = ui.note();
    assert_eq!(ui.on_disk(), "a", "まだ保存していない");
    cloud.open();
    wait_for("削除", || !note.exists());
    ui.finish_round();
    assert_eq!((ui.on_disk().as_str(), ui.text(), &ui.rt.state.notice), ("ab", "ab", &None));
    ui.wait(4.0);
    ui.finish_round();
    assert_eq!(cloud.text("t.md").as_deref(), Some("ab"));
}

/// ほかの端末で題名を直したメモは、開いたまま新しい名前に付いていく。
#[test]
fn the_open_note_follows_a_title_from_another_device() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("# t\n卵", &cloud);
    let (old, new) = (ui.note(), ui.notes().join("買い物.md"));
    ui.rt.state.toggle_pin(&old);
    cloud.rename("t.md", "買い物.md", "# 買い物\n卵");
    ui.sync_now();
    assert_eq!((ui.open_file(), ui.text(), &ui.rt.state.notice), (&*new, "# 買い物\n卵", &None));
    assert_eq!(ui.rt.state.pins.entries(), std::slice::from_ref(&new));
    assert_eq!(ui.rt.state.pinned, [(new.clone(), "買い物".to_owned())]);
    assert_eq!(ui.rt.state.recent.entries(), std::slice::from_ref(&new));
    let end = ui.text().len();
    ui.rt.state.edit.set_caret(end);
    ui.typed("と牛乳");
    ui.wait(1.0);
    assert_eq!((ui.names(), ui.read("買い物.md")), (vec!["買い物.md".into()], "# 買い物\n卵と牛乳".into()));

    // この端末で題名を直しても、また名前が合う。
    ui.retitle("晩ごはん");
    ui.leave_title();
    assert_eq!(
        (ui.names(), ui.read("晩ごはん.md")),
        (vec!["晩ごはん.md".into()], "# 晩ごはん\n卵と牛乳".into())
    );
    ui.sync_now();
    assert_eq!(cloud.text("晩ごはん.md").as_deref(), Some("# 晩ごはん\n卵と牛乳"));
    assert_eq!((cloud.text("買い物.md"), cloud.text("t.md")), (None, None));
}

/// 続けて 2 度変わっても、番号の付いた名前からでも、最後の名前に付いていく。
#[test]
fn the_open_note_follows_two_titles_at_once() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("# t\n卵", &cloud);
    ui.retitle("無題 1");
    ui.leave_title();
    ui.sync_now();
    assert_eq!(ui.open_file(), ui.notes().join("無題 1.md"));
    cloud.rename("無題 1.md", "買い物.md", "# 買い物\n卵");
    cloud.rename("買い物.md", "晩ごはん.md", "# 晩ごはん\n卵");
    ui.sync_now();
    let new = ui.notes().join("晩ごはん.md");
    assert_eq!((ui.open_file(), ui.text(), &ui.rt.state.notice), (&*new, "# 晩ごはん\n卵", &None));
    assert_eq!((ui.names(), ui.rt.state.recent.entries()), (vec!["晩ごはん.md".into()], &[new][..]));
}

/// 開いていないメモも、同じ行のまま新しい名前になり、戻るでも開ける。
#[test]
fn closed_notes_follow_a_title_from_another_device() {
    let cloud = Cloud::new();
    let mut ui = Ui::connected("# t\n卵", &cloud);
    let at = |ui: &Ui, name: &str| ui.notes().join(name);
    for name in ["b", "c", "d"] {
        fs::write(at(&ui, &format!("{name}.md")), format!("# {name}\n{name}")).unwrap();
        ui.open(&at(&ui, &format!("{name}.md")));
    }
    for name in ["b.md", "t.md"] {
        ui.rt.state.toggle_pin(&at(&ui, name));
    }
    ui.sync_now();
    cloud.rename("b.md", "会議.md", "# 会議\nb");
    cloud.rename("c.md", "買い物.md", "# 買い物\nc");
    ui.sync_now();
    let rows = |rows: &[(PathBuf, String)]| {
        let row = |(path, title): &(PathBuf, String)| {
            (path.file_name().unwrap().to_string_lossy().into_owned(), title.clone())
        };
        rows.iter().map(row).collect::<Vec<_>>()
    };
    let want = |rows: &[(&str, &str)]| {
        rows.iter().map(|(name, title)| (name.to_string(), title.to_string())).collect::<Vec<_>>()
    };
    assert_eq!(rows(&ui.rt.state.pinned), want(&[("会議.md", "会議"), ("t.md", "t")]));
    assert_eq!(rows(&ui.rt.state.titles), want(&[("d.md", "d"), ("買い物.md", "買い物")]));
    let recent = ["d.md", "買い物.md", "会議.md", "t.md"].map(|name| at(&ui, name));
    assert_eq!((ui.rt.state.recent.entries(), &ui.rt.state.notice), (&recent[..], &None));
    // 次の起動のためにも、覚えてある。
    let pins = fs::read_to_string(ui.dir.path().join("cfg/pinned.txt")).unwrap();
    assert!(pins.contains("会議.md") && !pins.contains("b.md"), "{pins}");
    for name in ["買い物.md", "会議.md", "t.md"] {
        ui.rt.state.travel(false);
        assert_eq!(ui.open_file(), at(&ui, name));
    }
}

/// 名前が変わる前に打って、まだ保存していない文章も、届いた文章も残す。
#[test]
fn typing_while_the_name_changes_loses_nothing() {
    // 新しい名前のファイルが、手元にない、別の文章である、画面と同じ文章である
    for there in [None, Some("# 買い物\n別"), Some("# t\n卵")] {
        // 名前が変わってから書くまでの間に保存しても、すべて済んでから保存しても
        for saves_between in [false, true] {
            let cloud = Cloud::new();
            let mut ui = Ui::synced("# t\n卵", &cloud);
            if let Some(there) = there {
                cloud.put("買い物.md", there);
                ui.sync_now();
            }
            cloud.rename("t.md", "買い物.md", "# 買い物\n届いた");
            ui.typed("打った");
            assert_eq!(ui.on_disk(), "# t\n卵", "まだ保存していない");
            if saves_between {
                cloud.shut(None);
                ui.rt.update(|s, _| s.sync_now());
                ui.poll();
                wait_for("要求", || cloud.road().is_waiting);
                let (note, cloud) = (ui.note(), cloud.clone());
                cloud.open();
                wait_for("名前", || !note.exists());
                ui.rt.state.save_now();
            }
            ui.sync_now();
            // 届いてから、しばらくたった
            set_age(&ui.notes().join("買い物.md"), true);
            ui.wait(4.0);
            ui.finish_round();
            ui.sync_now();
            let texts: Vec<_> = ui.names().iter().map(|name| ui.read(name)).collect();
            let case = format!("{there:?} {saves_between} {:?} {texts:?}", ui.names());
            assert!(texts.iter().any(|text| text.contains("打った")), "{case}");
            assert!(texts.iter().any(|text| text == "# 買い物\n届いた"), "{case}");
            assert!(!ui.note().exists() && ui.names().len() == 2, "{case}");
            assert_eq!(ui.open_file(), ui.notes().join("買い物.md"), "{case}");
            assert_eq!(ui.text(), ui.read("買い物.md"), "{case}");
            assert!(
                matches!(ui.rt.state.notice, Some(Notice::Conflict(_) | Notice::SyncConflict(_))),
                "{case}"
            );
        }
    }
}

/// 新しい名前のファイルがもう手元にあれば、前のファイルは外れ、そちらを開く。
#[test]
fn the_open_note_follows_to_a_file_that_is_already_here() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("# t\n卵", &cloud);
    let new = ui.notes().join("買い物.md");
    cloud.put("買い物.md", "# 買い物\n前からある");
    ui.sync_now();
    ui.rt.state.toggle_pin(&ui.note());
    cloud.rename("t.md", "買い物.md", "# 買い物\n前からある");
    ui.sync_now();
    assert_eq!((ui.open_file(), ui.text()), (&*new, "# 買い物\n前からある"));
    assert_eq!((ui.names(), &ui.rt.state.notice), (vec!["買い物.md".into()], &None));
    assert_eq!(ui.rt.state.pinned, [(new.clone(), "買い物".to_owned())]);
    assert_eq!(ui.rt.state.recent.entries(), [new]);
}

/// この端末で直した題名は、ほかの端末にも名前の変更として伝わる。
#[test]
fn a_title_changed_here_moves_the_note_there() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("# t\n卵", &cloud);
    ui.retitle("買い物");
    ui.leave_title();
    let renames = ui.dir.path().join("cfg/renames.txt");
    assert!(renames.exists());
    ui.sync_now();
    assert_eq!(cloud.text("買い物.md").as_deref(), Some("# 買い物\n卵"));
    assert_eq!((cloud.text("t.md"), renames.exists()), (None, false));
    assert_eq!((ui.names(), &ui.rt.state.notice), (vec!["買い物.md".into()], &None));
}

/// 監視していないフォルダのメモと画像も、届いたら画面に出る。
#[test]
fn notes_and_pictures_in_other_folders_are_shown_when_they_arrive() {
    let cloud = Cloud::new();
    let ui = Ui::connected("![[p/a.png]]\n\n下", &cloud);
    let far = ui.notes().join("far/b.md");
    fs::create_dir(ui.notes().join("far")).unwrap();
    fs::write(&far, "前の題").unwrap();
    let mut ui = ui.restart_with(&cloud);
    ui.rt.state.open_path(&far);
    ui.rt.state.open_path(&ui.note());
    ui.wait(2.1);
    ui.finish_round();
    assert!(ui.shown().contains("前の題") && !ui.has("image-0"));
    cloud.put("far/b.md", "次の題");
    cloud.put("p/a.png", png().png());
    ui.sync_now();
    assert!(ui.shown().contains("次の題"), "{}", ui.shown());
    ui.wait_for("image-0");
    cloud.delete("far/b.md");
    ui.sync_now();
    assert!(!ui.shown().contains("次の題"));
}

/// 名前の大文字と小文字だけが変わったら、開いているメモも新しい名前になる。
#[test]
fn the_open_note_follows_a_new_spelling() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let old = ui.note();
    ui.rt.state.toggle_pin(&old);
    cloud.put("T.md", "a");
    ui.sync_now();
    let new = ui.notes().join("T.md");
    assert_eq!((ui.open_file(), ui.names()), (new.as_path(), vec!["T.md".to_owned()]));
    assert_eq!((ui.rt.state.recent.entries(), ui.rt.state.pins.entries()), (&[new.clone()][..], &[new][..]));
    ui.typed("b");
    ui.wait(4.0);
    ui.finish_round();
    assert_eq!((ui.names(), cloud.text("T.md").as_deref()), (vec!["T.md".to_owned()], Some("ab")));
    assert_eq!(ui.rt.state.notice, None);
}

/// 別のフォルダのメモを混ぜない。つなぎ直せば、新しいフォルダで始める。
#[test]
fn another_folder_stops_sync_until_connecting_again() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let requests = cloud.road().requests;
    let other = ui.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("o.md"), "o").unwrap();
    ui.rt.update(|s, _| s.use_folder(&other));
    ui.poll();
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::FolderChanged));
    ui.wait(200.0);
    ui.focus(false);
    ui.focus(true);
    ui.wait(1.0);
    assert_eq!((cloud.road().requests, ui.phase()), (requests, &Phase::Stopped(Stopped::FolderChanged)));

    let again = ui.rt.state.syncing.account().unwrap().clone();
    ui.rt.update(|s, _| s.connect(again));
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Ready);
    assert_eq!(fs::read_to_string(other.join("t.md")).unwrap(), "a");
    assert_eq!(cloud.text("o.md").as_deref(), Some("o"));
    assert_eq!(ui.names(), ["t.md"], "前のフォルダには触らない");
}

#[test]
fn connecting_checks_the_server_first_and_syncs_at_once() {
    let cloud = Cloud::new();
    cloud.road().key = None;
    let mut ui = Ui::unconnected("a", &cloud);
    cloud.shut(None);
    ui.rt.update(|s, _| s.connect(account('b')));
    ui.poll();
    assert_eq!(ui.phase(), &Phase::Connecting);
    wait_for("要求", || cloud.road().is_waiting);
    assert_eq!((cloud.key_calls(), ui.saved().sync_url), (vec![], None));
    // 押し直しても、2 つにはならない
    ui.rt.update(|s, _| s.connect(account('c')));
    cloud.open();
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.text("t.md").as_deref()), (&Phase::Ready, Some("a")));
    assert_eq!((ui.saved().sync_url.as_deref(), cloud.road().key.clone()), (Some(URL), Some(key('b'))));
    assert_eq!(ui.rt.state.config, ui.saved());
    assert!(cloud.road().accounts.iter().all(|used| *used == account('b')));
    let me = thread::current().id();
    assert!(cloud.road().key_calls.iter().all(|(_, thread)| *thread != me));
}

/// つなげなければ、理由を出し、前の接続と設定はそのまま使う。
#[test]
fn a_failed_connection_changes_nothing() {
    let other = || Account { url: "https://other.example.com".into(), key: key('b') };
    type Break = fn(&Ui, &Cloud);
    let ways: [(&str, Break); 3] = [
        ("鍵が違います", |_, cloud| cloud.road().status = Some(401)),
        ("断られました", |_, cloud| cloud.road().failures[1] = Some(io::ErrorKind::PermissionDenied)),
        // 設定ファイルが壊れていて、書けない
        ("設定ファイルに保存できません", |ui, _| {
            fs::write(ui.cfg(), "folder =\n").unwrap();
        }),
    ];
    for (want, ruin) in ways {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        let before = fs::read_to_string(ui.cfg()).unwrap();
        ruin(&ui, &cloud);
        ui.rt.update(|s, _| s.connect(other()));
        ui.finish_round();
        assert_eq!(ui.phase(), &Phase::Ready, "{want}: 前の接続は止まっていない");
        if !want.contains("設定") {
            assert_eq!(fs::read_to_string(ui.cfg()).unwrap(), before);
        }
        open_sync_page(&mut ui);
        let shown = settings_text(&mut ui);
        assert!(shown.contains(want), "{want}: {shown}");
        assert_eq!(cloud.road().key, Some(key('a')), "{want}");
        assert_eq!(ui.rt.state.config.sync_url.as_deref(), Some(URL));
        fs::write(ui.cfg(), before).unwrap();
        (cloud.road().status, cloud.road().failures) = (None, [None; 3]);
        cloud.put("t.md", "a2");
        ui.wait(60.1);
        ui.finish_round();
        assert_eq!((ui.phase(), ui.text()), (&Phase::Ready, "a2"), "{want}");
        assert!(cloud.road().accounts.last() == Some(&account('a')));
    }

    // 初めてつなぐときなら、スレッドも残さない
    let cloud = Cloud::new();
    cloud.road().status = Some(0);
    let mut ui = Ui::unconnected("a", &cloud);
    ui.rt.update(|s, _| s.connect(other()));
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::NotConnected(NotConnected::Server(Stopped::Offline)));
    ui.wait(400.0);
    assert!(!ui.rt.state.syncing.has_thread());
    assert_eq!((cloud.rounds(), cloud.key_calls(), ui.saved().sync_url), (1, vec![], None));
}

/// 読むたびに OS が許可を求めることがあるので、頼まれるまで読み直さない。
#[test]
fn a_key_that_cannot_be_read_is_asked_for_once() {
    for (failure, want) in [
        (Some(io::ErrorKind::PermissionDenied), KeyProblem::Denied),
        (Some(io::ErrorKind::InvalidData), KeyProblem::Damaged),
        (Some(io::ErrorKind::Unsupported), KeyProblem::Unavailable("使えない".into())),
        (None, KeyProblem::Missing),
    ] {
        let cloud = Cloud::new();
        cloud.road().failures[0] = failure;
        cloud.road().key = None;
        let mut ui = Ui::connected("a", &cloud);
        ui.wait(2.1);
        ui.finish_round();
        assert_eq!(ui.phase(), &Phase::NoKey(want));
        ui.typed("b");
        ui.focus(false);
        ui.focus(true);
        ui.wait(400.0);
        assert_eq!((cloud.key_calls(), cloud.rounds(), ui.rt.next_wake()), (vec!["load"], 0, None));
        (cloud.road().failures[0], cloud.road().key) = (None, Some(key('a')));
        ui.sync_now();
        assert_eq!((ui.phase(), cloud.text("t.md").as_deref()), (&Phase::Ready, Some("ab")));
    }
}

#[test]
fn disconnecting_forgets_the_key_and_keeps_the_notes() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    // 答えを待っている同期も、すぐにやめる
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    ui.rt.update(|s, _| s.disconnect());
    assert_eq!(ui.phase(), &Phase::Off);
    ui.finish_round();
    assert!(!ui.rt.state.syncing.has_thread());
    assert_eq!((cloud.road().key.clone(), ui.saved().sync_url, &ui.rt.state.notice), (None, None, &None));
    assert_eq!((ui.on_disk().as_str(), cloud.text("t.md").as_deref()), ("a", Some("a")));
    assert!(ui.dir.path().join("cfg/sync.json").exists());
    cloud.open();
    let rounds = cloud.rounds();
    ui.typed("b");
    ui.wait(100.0);
    assert_eq!((cloud.rounds(), ui.rt.next_wake()), (rounds, None));

    // 続けてつなぎ直しても、後から鍵が消えることはない
    ui.rt.update(|s, _| {
        s.connect(account('b'));
        s.disconnect();
        s.connect(account('c'));
    });
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.road().key.clone()), (&Phase::Ready, Some(key('c'))));
    assert_eq!(ui.saved().sync_url.as_deref(), Some(URL));
}

#[test]
fn a_key_that_may_remain_is_reported() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().failures[2] = Some(io::ErrorKind::Other);
    ui.rt.update(|s, _| s.disconnect());
    ui.finish_round();
    assert_eq!(ui.rt.state.notice, Some(Notice::KeyNotForgotten("使えない".into())));
    assert_eq!((ui.phase(), ui.saved().sync_url), (&Phase::Off, None));
    assert!(ui.shown().contains("鍵がこの端末に残っているかもしれません"));
}

/// 3 件のメモを同期し終え、フォルダの中がすべて消えたところ。
fn all_gone(cloud: &Cloud) -> Ui {
    let ui = Ui::connected("t", cloud);
    fs::write(ui.notes().join("b.md"), "b").unwrap();
    fs::write(ui.notes().join("c.md"), "c").unwrap();
    let mut ui = ui.restart_with(cloud);
    ui.wait(2.1);
    ui.finish_round();
    for name in ui.names() {
        fs::remove_file(ui.notes().join(name)).unwrap();
    }
    ui.sync_now();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::ManyGone(3)));
    assert_eq!(ui.rt.state.syncing.question(), Some(3));
    assert!(ui.shown().contains("3 件") && cloud.text("b.md").is_some());
    ui
}

#[test]
fn many_missing_notes_are_deleted_or_restored_as_chosen() {
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    ui.wait(400.0);
    assert_eq!(cloud.server.rows().iter().filter(|row| row.deleted).count(), 0);
    ui.click("restore-from-server");
    ui.finish_round();
    assert_eq!(
        (ui.phase(), ui.names()),
        (&Phase::Ready, ["b.md", "c.md", "t.md"].map(String::from).to_vec())
    );
    assert_eq!(ui.rt.state.notice, None);

    // 答えは 1 回だけ。また消えたら、また尋ねる
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    ui.click("delete-everywhere");
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.text("b.md"), cloud.text("c.md")), (&Phase::Ready, None, None));
    assert!(!ui.has("delete-everywhere"));

    // 尋ねた後に消えたものは、答えに入らない
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    let asked = ui.rt.state.syncing.gone.clone();
    assert_eq!(asked.len(), 3);
    let fewer = asked.into_iter().take(2).collect();
    ui.rt.update(|s, _| s.answer_many_gone(Answer::DeleteEverywhere(fewer)));
    ui.poll();
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.text("b.md").is_some()), (&Phase::Stopped(Stopped::ManyGone(3)), true));
}

/// アプリの中で消したメモは、すべてでも、尋ねずにほかの端末からも消す。戻せば、また届く。
#[test]
fn notes_deleted_in_the_app_leave_the_server_without_a_question() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let folder = ui.notes();
    fs::write(folder.join("b.md"), "b").unwrap();
    ui.sync_now();
    for name in ["b.md", "t.md"] {
        ui.rt.update(|s, _| s.delete_note(&folder.join(name)));
    }
    ui.sync_now();
    assert_eq!((ui.phase(), ui.has("many-gone")), (&Phase::Ready, false));
    assert_eq!((cloud.text("t.md"), cloud.text("b.md")), (None, None));
    ui.rt.update(|s, _| s.undo_delete());
    ui.sync_now();
    ui.sync_now();
    assert_eq!((cloud.text("t.md").as_deref(), cloud.text("b.md")), (Some("a"), None));
    assert!(folder.join("t.md").exists());
}

/// 書き換えでなく削除として届けば、ほかの端末は 30 日の控えを残す。
#[test]
fn todays_note_deleted_in_the_app_is_deleted_on_the_server() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let day = jiff::ZonedDateTime::now().date();
    let (name, file) = (format!("daily/{day}.md"), ui.notes().join(format!("daily/{day}.md")));
    ui.rt.update(|s, _| s.open_today(day));
    ui.rt.ime(Ime::Commit("今日".into()));
    ui.poll();
    ui.rt.update(|s, _| s.flush());
    ui.sync_now();
    assert!(cloud.text(&name).unwrap().contains("今日"));
    ui.rt.update(|s, _| s.delete_note(&file));
    ui.sync_now();
    assert_eq!((ui.phase(), cloud.text(&name)), (&Phase::Ready, None));
    ui.rt.update(|s, _| s.undo_delete());
    ui.sync_now();
    ui.sync_now();
    assert!(cloud.text(&name).unwrap().contains("今日"));
}

/// PC では Finder などで消せるので、出さない。
#[test]
fn a_long_press_does_nothing_on_a_pc() {
    let mut ui = Ui::with("a");
    let r = ui.rect("recent-0");
    ui.rt.pointer_move(r[0] + 20.0, r[1] + 10.0);
    ui.rt.pointer_down(r[0] + 20.0, r[1] + 10.0);
    ui.wait(1.0);
    ui.rt.pointer_up(r[0] + 20.0, r[1] + 10.0);
    ui.wait(0.1);
    assert!(!ui.has("delete"));
}

/// つながらない間は、尋ねずに「つながらない」と出す。その間の答えは、つながったときに、尋ねたものにだけ使う。
#[test]
fn an_answer_given_offline_is_used_once_online() {
    for (covers_all, restores) in [(true, false), (false, false), (true, true)] {
        let cloud = Cloud::new();
        let mut ui = all_gone(&cloud);
        let mut asked = ui.rt.state.syncing.gone.clone();
        cloud.road().status = Some(0);
        if !covers_all {
            asked.pop_first();
        }
        let answer = if restores { Answer::RestoreFromServer } else { Answer::DeleteEverywhere(asked) };
        ui.rt.update(|s, _| s.answer_many_gone(answer));
        ui.poll();
        ui.finish_round();
        assert_eq!((ui.phase(), ui.has("many-gone")), (&Phase::Stopped(Stopped::Offline), false));
        assert_eq!(cloud.server.rows().iter().filter(|row| row.deleted).count(), 0);
        ui.sync_now();
        cloud.road().status = None;
        ui.sync_now();
        if !covers_all {
            assert_eq!(ui.rt.state.syncing.question(), Some(3));
            assert!(cloud.text("b.md").is_some() && cloud.text("c.md").is_some());
            continue;
        }
        assert_eq!((ui.phase(), ui.has("many-gone")), (&Phase::Ready, false));
        assert_eq!(
            (cloud.text("b.md").is_some(), ui.names().len()),
            (restores, if restores { 3 } else { 0 })
        );
    }
}

/// 尋ねている間につながらなくなっても、つながれば、また尋ねる。
#[test]
fn the_question_about_missing_notes_comes_back_after_being_offline() {
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    cloud.road().status = Some(0);
    ui.sync_now();
    assert_eq!((ui.phase(), ui.has("many-gone")), (&Phase::Stopped(Stopped::Offline), false));
    cloud.road().status = None;
    ui.sync_now();
    assert_eq!(ui.rt.state.syncing.question(), Some(3));
    ui.click("delete-everywhere");
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.text("b.md")), (&Phase::Ready, None));
}

/// 尋ねている間に離れても、開いているメモは失わない。
#[test]
fn leaving_while_asked_about_missing_notes_keeps_the_open_one() {
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    ui.command('n');
    assert_eq!(ui.on_disk(), "t");
    assert_eq!(ui.rt.state.syncing.question(), Some(3));
}

#[test]
fn the_question_about_missing_notes_fits_in_the_smallest_window() {
    for language in memoris::i18n::Lang::ALL {
        let Ui { rt, dir } = Ui::with("a");
        drop(rt);
        let mut ui = Ui::sized(dir, language.code(), (420.0, 360.0));
        ui.rt.update(|s, _| {
            s.toggle_sidebar();
            s.syncing.phase = Phase::Stopped(Stopped::ManyGone(1234));
            s.ask_many_gone();
        });
        ui.rt.frame(0.0);
        for button in ["restore-from-server", "delete-everywhere", "many-gone-close"] {
            let r = ui.rect(button);
            assert!(r[0] >= 0.0 && r[0] + r[2] <= 420.0, "{language:?} {button} {r:?}");
        }
    }
}

/// 終了するときは、まだ送っていないものを送ってから終わる。
#[test]
fn quitting_sends_what_was_just_written() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    ui.typed("b");
    ui.rt.request_quit(rune::QuitReason::User);
    assert_eq!(ui.on_disk(), "ab");
    wait_for("終了", || {
        ui.rt.frame(0.0);
        ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed
    });
    assert_eq!(cloud.text("t.md").as_deref(), Some("ab"));

    // 送るものがなければ、少しも待たない
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    ui.rt.request_quit(rune::QuitReason::User);
    assert_eq!(ui.rt.quit_cleanup_status(), rune::QuitCleanupStatus::Completed);
    assert_eq!(cloud.rounds(), 1);

    // 送れないと分かっているときも同じ
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().status = Some(401);
    ui.sync_now();
    ui.typed("b");
    ui.rt.request_quit(rune::QuitReason::User);
    assert_eq!(ui.rt.quit_cleanup_status(), rune::QuitCleanupStatus::Completed);
    assert_eq!((cloud.rounds(), ui.on_disk().as_str()), (2, "ab"));
}

/// 答えない相手でも、やめろと言われて聞かない通信でも、2 秒で終わる。
#[test]
fn quitting_waits_two_seconds_at_most() {
    for is_deaf in [false, true] {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        cloud.shut(None);
        cloud.road().is_deaf = is_deaf;
        ui.typed("b");
        let start = Instant::now();
        ui.rt.request_quit(rune::QuitReason::User);
        let blocked = start.elapsed();
        assert!(blocked < Duration::from_millis(500), "画面を止めない: {blocked:?}");
        wait_for("終了", || {
            ui.rt.frame(0.0);
            ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed
        });
        let time = start.elapsed();
        assert!(time > Duration::from_millis(1500) && time < Duration::from_secs(3), "{time:?}");
        assert_eq!(ui.on_disk(), "ab");
        cloud.road().is_deaf = false;
    }
}

/// すべてのメモが消え、送った削除がサーバーに届くまで、端末の側の様子を `now` で変えられるところ。
fn delete_everywhere(cloud: &Cloud, ui: &mut Ui) {
    ui.click("delete-everywhere");
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.text("t.md")), (&Phase::Ready, None));
}

/// 開いているメモも含めて、すべての端末から消すと答えた。離れても、作り直さない。
#[test]
fn the_open_note_deleted_everywhere_does_not_come_back() {
    type Leave = fn(&mut Ui);
    let ways: [(&str, Leave); 4] = [
        ("new", |ui| ui.command('n')),
        ("save", |ui| ui.command('s')),
        ("close", |ui| _ = ui.rt.request_close()),
        ("quit", |ui| _ = ui.rt.request_quit(rune::QuitReason::User)),
    ];
    for (name, leave) in ways {
        for is_early in [false, true] {
            let cloud = Cloud::new();
            let mut ui = all_gone(&cloud);
            if is_early {
                // 削除を送り終える前に離れる
                cloud.shut(Some(Method::Delete));
                ui.click("delete-everywhere");
                wait_for("削除", || cloud.road().is_waiting);
            } else {
                delete_everywhere(&cloud, &mut ui);
                ui.rt.state.check_disk();
                assert_eq!((ui.text(), &ui.rt.state.notice), ("t", &None), "本文は出したまま");
            }
            leave(&mut ui);
            cloud.open();
            ui.wait(1.0);
            assert!(!ui.note().exists(), "{name} {is_early}");
            drop(ui.rt);
            wait_for("通信の終わり", || cloud.is_idle());
            assert_eq!(cloud.text("t.md"), None, "{name} {is_early}");
        }
    }

    // 書きかけがあれば、ふつうの編集。答えた後に書いたときも同じ
    for is_before in [true, false] {
        let cloud = Cloud::new();
        let mut ui = all_gone(&cloud);
        if is_before {
            ui.typed("!");
        }
        ui.click("delete-everywhere");
        if is_before {
            ui.rt.state.check_disk();
            assert_eq!(ui.rt.state.notice, Some(Notice::Deleted), "書きかけのメモは、消えたままにしない");
        } else {
            ui.click("editor");
            ui.typed("!");
        }
        ui.command('n');
        ui.wait(4.0);
        ui.finish_round();
        assert_eq!((ui.on_disk().as_str(), cloud.text("t.md").as_deref()), ("t!", Some("t!")), "{is_before}");
        assert_eq!(cloud.text("b.md"), None);
    }

    // サーバーから戻すなら、開いているメモも戻る。待たずに離れても同じ
    for is_early in [false, true] {
        let cloud = Cloud::new();
        let mut ui = all_gone(&cloud);
        ui.click("restore-from-server");
        if is_early {
            ui.command('n');
        }
        ui.finish_round();
        ui.wait(6.0);
        ui.finish_round();
        assert_eq!(ui.names(), ["b.md", "c.md", "t.md"], "{is_early}");
        assert_eq!((ui.on_disk().as_str(), &ui.rt.state.notice), ("t", &None));
    }
}

/// 問いは、ほかの知らせに隠されず、ほかの知らせも隠さない。閉じても、また出せる。
#[test]
fn the_question_about_missing_notes_stays_until_it_is_answered() {
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    ui.rt.state.check_disk();
    ui.rt.frame(0.0);
    assert_eq!(ui.rt.state.notice, Some(Notice::Deleted));
    assert!(ui.has("many-gone") && ui.has("notice"), "両方とも出る");
    ui.click("notice-close");
    assert!(ui.has("many-gone") && !ui.has("notice"));
    ui.rt.state.notice = Some(Notice::PinFailed("x".into()));
    ui.command('n');
    assert!(ui.has("delete-everywhere"));

    ui.click("many-gone-close");
    assert!(!ui.has("many-gone"));
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::ManyGone(3)), "止まったまま");
    ui.rt.update(|s, _| s.ask_many_gone());
    ui.rt.frame(0.0);
    assert!(ui.has("many-gone"));
    ui.click("many-gone-close");
    ui.sync_now();
    assert!(ui.has("many-gone"), "また止まったら、また尋ねる");
    // つなぎ替えに失敗しても、忘れない
    cloud.road().status = Some(401);
    ui.rt.update(|s, _| s.connect(account('b')));
    ui.finish_round();
    assert!(ui.has("many-gone"));
    ui.click("many-gone-close");
    cloud.road().status = None;
    ui.wait(60.1);
    ui.finish_round();
    assert!(ui.has("many-gone"));
}

/// 終了の間にできた控えも、次の起動で知らせる。
#[test]
fn a_copy_made_while_quitting_is_reported_at_the_next_launch() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("元", &cloud);
    cloud.put("t.md", "ほか");
    ui.typed("+手元");
    ui.rt.request_quit(rune::QuitReason::User);
    wait_for("終了", || {
        ui.rt.frame(0.0);
        ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed
    });
    assert_eq!(ui.on_disk(), "ほか");
    let mut ui = ui.restart_with(&cloud);
    ui.poll();
    let Some(Notice::SyncConflict(copy)) = &ui.rt.state.notice else { panic!("{:?}", ui.rt.state.notice) };
    let copy = copy.clone();
    assert_eq!(fs::read_to_string(&copy).unwrap(), "元+手元");
    assert_eq!(ui.rt.state.recent.entries(), [ui.note(), copy]);
    assert_eq!((ui.open_file(), ui.text()), (ui.note().as_path(), "ほか"));
    // 1 度知らせたら、もう知らせない
    let mut ui = ui.restart_with(&cloud);
    ui.poll();
    assert_eq!(ui.rt.state.notice, None);
}

/// 終了の間にほかの端末から届いた名前にも、ピン留めと最近のメモが付いていき、次の起動で同じメモを開く。
#[test]
fn a_rename_received_while_quitting_is_followed_at_the_next_launch() {
    for is_open in [false, true] {
        // 本物では、終了を待つ間に画面が動くとは限らない。動いても、同じ記録になる
        for pumps in [false, true] {
            let cloud = Cloud::new();
            let mut ui = Ui::connected("# t\n卵", &cloud);
            let [b, c, new] = ["b.md", "c.md", "会議.md"].map(|name| ui.notes().join(name));
            fs::write(&b, "# b\nb").unwrap();
            fs::write(&c, "# c\nc").unwrap();
            ui.open(&b);
            ui.rt.state.toggle_pin(&b);
            ui.open(&c);
            ui.sync_now();
            cloud.rename("b.md", "会議.md", "# 会議\nb");
            // 送るものがあると、終了する前に 1 回同期する
            ui.typed("+");
            if is_open {
                ui.open(&b);
            }
            ui.rt.request_quit(rune::QuitReason::User);
            let start = Instant::now();
            let pins = ui.dir.path().join("cfg/pinned.txt");
            // 動かさなければ終わったことが分からないので、待つ長さを決めて、記録だけを見る
            wait_for("終了", || {
                if pumps {
                    ui.rt.frame(0.0);
                    return ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed;
                }
                let is_followed = fs::read_to_string(&pins).unwrap().contains("会議.md");
                is_followed || start.elapsed() > Duration::from_secs(3)
            });
            assert!(new.exists() && !b.exists());
            let ui = ui.restart_with(&cloud);
            let case = format!("{is_open} {pumps}");
            assert_eq!(ui.rt.state.pins.entries(), std::slice::from_ref(&new), "{case}");
            assert_eq!(ui.rt.state.pinned, [(new.clone(), "会議".to_owned())], "{case}");
            let recent = if is_open { [new.clone(), c, ui.note()] } else { [c, new.clone(), ui.note()] };
            assert_eq!(ui.rt.state.recent.entries(), recent, "{case}");
            assert_eq!(ui.open_file(), recent[0], "{case}");
        }
    }
}

/// 途中でやめた回の控えも知らせる。ほかの知らせがあれば、閉じるまで待つ。
#[test]
fn a_copy_made_in_a_cancelled_round_is_reported() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("元", &cloud);
    cloud.put("t.md", "ほか");
    fs::write(ui.note(), "手元").unwrap();
    cloud.shut(Some(Method::Put));
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    // 控えを作って、送るところ
    wait_for("要求", || cloud.road().is_waiting);
    ui.rt.state.notice = Some(Notice::PinFailed("x".into()));
    ui.rt.update(|s, _| s.disconnect());
    cloud.open();
    ui.finish_round();
    ui.poll();
    assert_eq!(ui.rt.state.notice, Some(Notice::PinFailed("x".into())));
    ui.click("notice-close");
    ui.poll();
    assert!(matches!(ui.rt.state.notice, Some(Notice::SyncConflict(_))), "{:?}", ui.rt.state.notice);
}

/// 送っていないものがなければ、受け取っている途中でも、待たずに終わる。
#[test]
fn quitting_does_not_wait_for_changes_to_arrive() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    let start = Instant::now();
    ui.rt.request_quit(rune::QuitReason::User);
    wait_for("終了", || {
        ui.rt.frame(0.0);
        ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed
    });
    assert!(start.elapsed() < Duration::from_millis(700), "{:?}", start.elapsed());

    // 鍵を消すことは、済むまで待つ
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    ui.rt.update(|s, _| s.disconnect());
    ui.rt.request_quit(rune::QuitReason::User);
    wait_for("終了", || {
        ui.rt.frame(0.0);
        ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed
    });
    assert_eq!((cloud.road().key.clone(), ui.saved().sync_url), (None, None));
}

/// どの欄で変換していても、開いているメモは変わらない。
#[test]
fn composing_in_any_field_keeps_the_open_note() {
    type Open = fn(&mut Ui);
    let ways: [(&str, Open); 4] = [
        ("search", |ui| ui.chord(Key::Command('f'), Mods { cmd: true, shift: true, ..Mods::default() })),
        ("find", |ui| ui.command('f')),
        ("switcher", |ui| ui.command('o')),
        ("emoji", |ui| ui.rt.update(|s, tx| s.toggle_emoji(tx))),
    ];
    for (name, open) in ways {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        open(&mut ui);
        ui.poll();
        ui.composing("へん");
        assert!(!ui.rt.state.edit.is_composing() && ui.focused().as_deref() != Some("editor"), "{name}");
        // 同期が書いても、ほかのアプリが書いても
        fs::write(ui.note(), "b").unwrap();
        ui.rt.state.check_disk();
        ui.wait(3.0);
        assert_eq!(ui.text(), "a", "{name}");
        cloud.put("t.md", "c");
        ui.rt.update(|s, _| s.sync_now());
        ui.wait(3.0);
        assert_eq!((ui.text(), cloud.rounds()), ("a", 1), "{name}");
        ui.rt.ime(Ime::Preedit(String::new(), None, vec![]));
        ui.wait(0.1);
        ui.finish_round();
        assert_ne!(ui.text(), "a", "{name}");
    }
}

type Act = fn(&mut Ui);
/// 変換できる、本体の窓の欄と、そこに移る操作。
const FIELDS: [(&str, Act); 7] = [
    ("editor", |ui| {
        let r = ui.rect("editor");
        ui.click_at(r[0] + 20.0, r[1] + 13.0);
    }),
    ("cell", |ui| ui.click("cell-0-1-1")),
    ("search", |ui| ui.shift_command('f')),
    ("find", |ui| ui.command('f')),
    ("replacement", |ui| {
        ui.rt.update(|s, _| {
            s.start_within();
            s.within.query = rune::TextEdit::new("上");
            s.start_replacing();
        });
        ui.poll();
    }),
    ("switcher", |ui| ui.command('o')),
    ("emoji", |ui| ui.rt.update(|s, tx| s.toggle_emoji(tx))),
];

impl Ui {
    /// 今フォーカスのある欄の変換を取りやめれば、同期が動くか。隠れた欄に変換が残っていれば、動かない。
    fn syncs_after_composing(&mut self, cloud: &Cloud) -> bool {
        self.rt.ime(Ime::Preedit(String::new(), None, vec![]));
        self.poll();
        self.finish_round();
        let before = cloud.rounds();
        self.sync_now();
        cloud.rounds() > before
    }
}

/// 変換したまま欄が隠れても、同期は止まらない。
#[test]
fn a_field_that_goes_away_while_composing_does_not_stop_sync() {
    let ways: [(&str, Act); 16] = [
        ("search", |ui| ui.shift_command('f')),
        ("find", |ui| ui.command('f')),
        ("switcher", |ui| ui.command('o')),
        ("close popup", |ui| ui.rt.update(|s, _| s.close_popup())),
        ("sidebar", |ui| ui.rt.update(|s, _| s.toggle_sidebar())),
        ("end search", |ui| ui.rt.update(|s, _| s.end_search())),
        ("end find", |ui| ui.rt.update(|s, _| s.end_within())),
        ("hide replacement", |ui| {
            if ui.has("toggle-replace") {
                ui.click("toggle-replace");
            }
        }),
        ("new", |ui| ui.command('n')),
        ("escape", |ui| ui.key(Key::Escape)),
        ("delete lines", |ui| ui.rt.update(|s, _| s.delete_lines())),
        ("delete row", |ui| ui.menu("row-grip-0-1", "table-row-delete")),
        ("replaced outside", |ui| {
            fs::write(ui.note(), "表がない").unwrap();
            ui.rt.state.check_disk();
        }),
        ("settings", |ui| ui.rt.update(|s, tx| s.open_settings(tx))),
        ("blur", |ui| ui.focus(false)),
        ("cannot quit", |ui| {
            // 控えも作れず、終了してよいか尋ねる
            ui.rt.update(|s, _| s.edit.insert("x"));
            let (notes, away) = (ui.notes(), ui.notes().with_file_name("away"));
            fs::rename(&notes, &away).unwrap();
            ui.rt.request_quit(rune::QuitReason::User);
            ui.rt.frame(0.0);
            fs::rename(&away, &notes).unwrap();
            assert!(ui.has("quit-question"));
            ui.click("go-back");
        }),
    ];
    let stuck_ways = |field: &'static str, open: Act| {
        let mut stuck = vec![];
        for (way, act) in ways {
            // 一覧が出ている間は、下のものを押せない
            if matches!(field, "switcher" | "emoji") && way == "delete row" {
                continue;
            }
            let cloud = Cloud::new();
            let mut ui = Ui::synced(TABLE, &cloud);
            open(&mut ui);
            ui.poll();
            ui.composing("へん");
            let before = cloud.rounds();
            ui.rt.update(|s, _| s.sync_now());
            ui.poll();
            assert_eq!(cloud.rounds(), before, "{field}: 変換している");
            act(&mut ui);
            ui.poll();
            if !ui.syncs_after_composing(&cloud) {
                stuck.push((field, way));
            }
        }
        stuck
    };
    thread::scope(|scope| {
        let all = FIELDS.map(|(field, open)| scope.spawn(move || stuck_ways(field, open)));
        let stuck: Vec<_> = all.into_iter().flat_map(|one| one.join().unwrap()).collect();
        assert_eq!(stuck, []);
    });
}

/// 設定の窓を、書体の名前を変換したまま閉じても、同期は止まらない。
#[test]
fn closing_the_settings_while_composing_does_not_stop_sync() {
    type Close = fn(&mut Ui);
    let ways: [(&str, Close); 5] = [
        ("button", |ui| _ = ui.rt.request_close_window("settings")),
        ("key", |ui| {
            in_settings(ui, &mut |rt| {
                rt.key(KeyEvent { key: Key::Command('w'), mods: Mods { cmd: true, ..Mods::default() } });
            });
        }),
        ("tab", |ui| in_settings(ui, &mut |rt| press(rt, "tab-editor"))),
        ("back", |ui| in_settings(ui, &mut |rt| press(rt, "font-back"))),
        ("escape", |ui| {
            // 1 度目は変換を取りやめるだけで、窓も一覧も閉じない
            in_settings(ui, &mut |rt| rt.ime(Ime::Preedit(String::new(), None, vec![])));
            in_settings(ui, &mut |rt| rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() }));
        }),
    ];
    for (way, close) in ways {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        ui.rt.update(|s, tx| s.open_settings(tx));
        ui.poll();
        in_settings(&mut ui, &mut |rt| press(rt, "tab-appearance"));
        in_settings(&mut ui, &mut |rt| press(rt, "text-font"));
        in_settings(&mut ui, &mut |rt| rt.ime(Ime::Preedit("へん".into(), Some((6, 6)), vec![])));
        ui.rt.update(|s, _| s.sync_now());
        ui.poll();
        assert_eq!(cloud.rounds(), 1, "{way}: 変換している");
        close(&mut ui);
        ui.poll();
        ui.poll();
        let mut is_open = false;
        ui.rt.with_window("settings", |_: &mut Runtime<State>| is_open = true);
        assert_eq!(is_open, matches!(way, "tab" | "back" | "escape"), "{way}");
        ui.finish_round();
        ui.sync_now();
        assert!(cloud.rounds() > 1, "{way}");
    }
}

fn in_settings(ui: &mut Ui, act: &mut dyn FnMut(&mut Runtime<State>)) {
    ui.rt.with_window("settings", |rt: &mut Runtime<State>| {
        rt.frame(0.0);
        act(rt);
        rt.frame(0.0);
    });
    ui.poll();
}

/// 設定の窓に出ている文字すべて。
fn settings_text(ui: &mut Ui) -> String {
    let mut shown = String::new();
    in_settings(ui, &mut |rt| {
        shown = rt.elements().iter().filter_map(|e| e.text.clone()).collect::<Vec<_>>().join("\n");
    });
    shown
}

fn has_in_settings(ui: &mut Ui, key: &str) -> bool {
    let mut found = false;
    in_settings(ui, &mut |rt| {
        found = rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key));
    });
    found
}

/// 設定の窓を「同期」で開く。
fn open_sync_page(ui: &mut Ui) {
    ui.rt.update(|s, tx| s.open_settings(tx));
    ui.poll();
    in_settings(ui, &mut |rt| press(rt, "tab-sync"));
}

/// 設定の窓のものを、見えるところまで送ってから押す。
fn tap(ui: &mut Ui, key: &str) {
    in_settings(ui, &mut |rt| {
        // 出たり消えたりした行が、動き終わるまで待つ
        for _ in 0..30 {
            rt.frame(0.016);
        }
        for n in 0..60 {
            let found = rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
            // 遠くにあるものは、まだ作られていない。下まで探したら、上に戻る
            let middle = found.map_or(if n < 30 { 1000.0 } else { 0.0 }, |e| e.rect[1] + e.rect[3] / 2.0);
            if (20.0..520.0).contains(&middle) {
                break;
            }
            rt.wheel(400.0, 300.0, if middle < 20.0 { 60.0 } else { -60.0 });
            for _ in 0..30 {
                rt.frame(0.016);
            }
        }
        press(rt, key);
    });
}

/// 欄の中身を、`text` に替える。
fn fill_url(ui: &mut Ui, text: &str) {
    tap(ui, "sync-url");
    in_settings(ui, &mut |rt| {
        rt.key(KeyEvent { key: Key::Command('a'), mods: Mods { cmd: true, ..Mods::default() } });
        rt.ime(Ime::Commit(text.into()));
    });
}

/// 「接続コードを貼り付け」を押し、クリップボードに `text` があったことにする。
fn paste_code(ui: &mut Ui, text: &str) {
    tap(ui, "paste-code");
    in_settings(ui, &mut |rt| {
        let asked = rt.take_clipboard_read_requests();
        assert_eq!(asked.len(), 1);
        rt.complete_clipboard_read(asked[0].id, ClipboardContent::new(text));
    });
}

/// 押すたびに同じ鍵をコピーし、用意のページを開く。始めたときの鍵で、URL を入れればつながる。
#[test]
fn starting_sync_makes_one_key_and_opens_the_deploy_page() {
    const DEPLOY: &str =
        "https://deploy.workers.cloudflare.com/?url=https://github.com/izu12ki/Memoris/tree/main/cloudflare";
    let cloud = Cloud::new();
    cloud.road().key = None;
    let mut ui = Ui::unconnected("a", &cloud);
    open_sync_page(&mut ui);
    let shown = settings_text(&mut ui);
    for want in [
        "Cloudflare の中では、メモは暗号化されません",
        "iCloud Drive や Dropbox で同期しているフォルダでは使わないでください",
    ] {
        assert!(shown.contains(want), "{shown}");
    }
    let mut keys = vec![];
    for _ in 0..2 {
        tap(&mut ui, "sync-start");
        ui.finish_round();
        let copied = ui.rt.take_copy_request().expect("鍵をコピーする");
        assert!(copied.is_secret(), "履歴に残さない");
        assert_eq!(ui.rt.take_url_requests(), [DEPLOY]);
        keys.push(copied.content().text().to_owned());
        assert!(!ui.rt.state.syncing.has_thread(), "つなぐまで、スレッドを残さない");
    }
    assert!(keys[0].len() == 64 && keys[0] == keys[1]);
    assert_eq!(cloud.road().key.as_ref(), Some(&keys[0]));
    assert!(settings_text(&mut ui).contains("MEMORIS_KEY"), "貼り付ける場所を伝える");
    assert_eq!((ui.phase(), cloud.rounds(), ui.saved().sync_url), (&Phase::Off, 0, None));

    // 開き直した後でも、同じ鍵でつながる
    let mut ui = ui.restart_with(&cloud);
    open_sync_page(&mut ui);
    fill_url(&mut ui, &format!(" {URL}/v1 "));
    tap(&mut ui, "sync-connect");
    ui.finish_round();
    assert_eq!((ui.phase(), ui.saved().sync_url.as_deref()), (&Phase::Ready, Some(URL)));
    assert!(cloud.road().accounts.iter().all(|used| used.key == keys[0]));
    assert!(has_in_settings(&mut ui, "sync-now") && !has_in_settings(&mut ui, "sync-start"));

    tap(&mut ui, "copy-code");
    let mut copied = None;
    in_settings(&mut ui, &mut |rt| copied = rt.take_copy_request());
    let copied = copied.expect("接続コードをコピーする");
    assert!(copied.is_secret());
    assert_eq!(copied.content().text(), Account { url: URL.into(), key: keys[0].clone() }.code());
    assert!(settings_text(&mut ui).contains("これを持つ人は、メモを読み書きできます"));
}

/// 持つ人はメモを読み書きできるので、頼んだときだけ、見ている間だけ出す。
#[test]
fn the_qr_code_is_shown_only_when_asked() {
    let mut ui = Ui::synced("a", &Cloud::new());
    open_sync_page(&mut ui);
    assert!(!has_in_settings(&mut ui, "sync-qr"));
    tap(&mut ui, "show-qr");
    assert!(has_in_settings(&mut ui, "sync-qr"));
    let shown = settings_text(&mut ui);
    assert!(shown.contains("スマホのカメラ") && shown.contains("「接続コードを貼り付け」"), "{shown}");
    tap(&mut ui, "show-qr");
    assert!(!has_in_settings(&mut ui, "sync-qr"), "もう一度押すと消える");

    let leaves: [Leave; 3] = [
        ("ほかのページ", |ui| {
            in_settings(ui, &mut |rt| press(rt, "tab-general"));
            in_settings(ui, &mut |rt| press(rt, "tab-sync"));
        }),
        ("閉じる", |ui| {
            ui.rt.request_close_window("settings");
            ui.poll();
            open_sync_page(ui);
        }),
        ("つなぎ直す", |ui| {
            ui.rt.update(|s, _| s.connect(Account { url: URL.into(), key: "b".repeat(64) }));
            ui.finish_round();
        }),
    ];
    for (name, leave) in leaves {
        tap(&mut ui, "show-qr");
        assert!(has_in_settings(&mut ui, "sync-qr"), "{name}");
        leave(&mut ui);
        assert!(!has_in_settings(&mut ui, "sync-qr"), "{name}");
    }
}

#[test]
fn the_r2_page_can_be_opened_first() {
    let mut ui = Ui::unconnected("a", &Cloud::new());
    open_sync_page(&mut ui);
    tap(&mut ui, "open-r2");
    in_settings(&mut ui, &mut |rt| {
        assert_eq!(rt.take_url_requests(), ["https://dash.cloudflare.com/?to=/:account/r2/overview"]);
    });
}

/// 鍵を保管できなければ、コピーも、ページを開くこともしない。
#[test]
fn a_key_that_cannot_be_kept_is_not_handed_out() {
    let cloud = Cloud::new();
    cloud.road().failures[0] = Some(io::ErrorKind::PermissionDenied);
    let mut ui = Ui::unconnected("a", &cloud);
    open_sync_page(&mut ui);
    tap(&mut ui, "sync-start");
    ui.finish_round();
    assert!(ui.rt.take_copy_request().is_none() && ui.rt.take_url_requests().is_empty());
    assert!(settings_text(&mut ui).contains("断られました"));
    assert!(!ui.rt.state.syncing.has_thread());
}

/// 理由は、直し始めるか、つながるまで、欄の下に残る。
#[test]
fn a_wrong_address_or_key_is_explained_below_the_field() {
    let cloud = Cloud::new();
    let mut ui = Ui::unconnected("a", &cloud);
    open_sync_page(&mut ui);
    for (typed, want) in [
        ("https://dash.cloudflare.com/x", "管理画面"),
        ("http://memo.example.com", "https://"),
        ("メモ", "URL として読めません"),
        ("  ", "URL として読めません"),
    ] {
        fill_url(&mut ui, typed);
        tap(&mut ui, "sync-connect");
        ui.finish_round();
        let shown = settings_text(&mut ui);
        assert!(shown.contains(want), "{typed}: {shown}");
        in_settings(&mut ui, &mut |rt| {
            let below =
                |key: &str| rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect;
            assert!(below("sync-failure")[1] >= below("sync-url")[1] + below("sync-url")[3]);
        });
        fill_url(&mut ui, "x");
        assert!(!has_in_settings(&mut ui, "sync-failure"), "{typed}: 直し始めたら消す");
    }
    assert_eq!((ui.phase(), cloud.rounds()), (&Phase::Off, 0), "サーバーには聞かない");

    for (status, want) in [(401, "鍵が違います"), (0, "つながりません")] {
        cloud.road().status = Some(status);
        fill_url(&mut ui, URL);
        tap(&mut ui, "sync-connect");
        ui.finish_round();
        let shown = settings_text(&mut ui);
        assert!(shown.contains(want), "{shown}");
        assert_eq!(ui.saved().sync_url, None);
    }

    // このページにあるボタンだけを案内する
    cloud.road().status = Some(401);
    tap(&mut ui, "sync-connect");
    ui.finish_round();
    let shown = settings_text(&mut ui);
    assert!(shown.contains("「同期を始める」を押し") && !shown.contains("鍵をコピー」"), "{shown}");

    // 鍵を作っていなければ、そう伝える
    (cloud.road().status, cloud.road().key) = (None, None);
    tap(&mut ui, "sync-connect");
    ui.finish_round();
    assert!(settings_text(&mut ui).contains("先に「同期を始める」"));
}

/// 前の接続がある間も、つなげなかった理由は、次の同期で消えない。
#[test]
fn the_reason_outlives_the_next_round_of_the_old_connection() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    open_sync_page(&mut ui);
    tap(&mut ui, "sync-reconnect");
    cloud.road().status = Some(401);
    paste_code(&mut ui, &account('b').code());
    ui.finish_round();
    cloud.road().status = None;
    assert!(settings_text(&mut ui).contains("鍵が違います"));
    ui.wait(60.1);
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Ready);
    assert!(settings_text(&mut ui).contains("鍵が違います"));
    // 直している間に、欄は消えない
    fill_url(&mut ui, "x");
    assert!(has_in_settings(&mut ui, "sync-url") && !has_in_settings(&mut ui, "sync-failure"));
}

/// 新しい接続に失敗しても、前の接続の様子は変わらない。
#[test]
fn a_failed_reconnect_does_not_look_like_a_stop() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    open_sync_page(&mut ui);
    tap(&mut ui, "sync-reconnect");
    cloud.road().status = Some(401);
    cloud.shut(None);
    paste_code(&mut ui, &account('b').code());
    assert_eq!(ui.phase(), &Phase::Connecting);
    assert!(ui.shown().contains("/ 10 GB"), "{}", ui.shown());
    cloud.open();
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Ready);
    assert!(ui.shown().contains("/ 10 GB"), "{}", ui.shown());
    assert!(has_in_settings(&mut ui, "sync-failure") && !has_in_settings(&mut ui, "sync-problem"));

    // 案内のとおりに Worker の鍵を直せば、コードにあった URL へ「つなぐ」だけでつながる
    cloud.road().status = None;
    tap(&mut ui, "sync-connect");
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.road().key.clone()), (&Phase::Ready, Some(key('a'))));
    assert!(!has_in_settings(&mut ui, "sync-failure"));
}

/// 前の接続が止まっていたら、その理由もそのまま残る。
#[test]
fn a_failed_reconnect_keeps_why_the_old_connection_stopped() {
    // 鍵を読めないとき。また読むと、OS に許可を求められるので、待っても変わらない
    let cloud = Cloud::new();
    cloud.road().failures[0] = Some(io::ErrorKind::PermissionDenied);
    let mut ui = Ui::connected("a", &cloud);
    ui.wait(2.1);
    ui.finish_round();
    open_sync_page(&mut ui);
    tap(&mut ui, "sync-reconnect");
    cloud.road().status = Some(0);
    paste_code(&mut ui, &account('b').code());
    ui.finish_round();
    fill_url(&mut ui, "x");
    ui.wait(100.0);
    assert_eq!((ui.phase(), cloud.key_calls()), (&Phase::NoKey(KeyProblem::Denied), vec!["load"]));
    assert!(has_in_settings(&mut ui, "sync-problem") && ui.shown().contains("鍵を読めません"));

    // たくさんなくなったことを尋ねているとき
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    cloud.road().status = Some(401);
    ui.rt.update(|s, _| s.connect(account('b')));
    ui.finish_round();
    assert!(matches!(ui.phase(), Phase::Stopped(Stopped::ManyGone(_))) && ui.has("many-gone"));
}

/// 設定の窓のボタンを押して、すぐにコピーされた鍵と、開いたページの数。
fn handed(ui: &mut Ui, button: &str) -> (Option<String>, usize) {
    tap(ui, button);
    let mut found = (None, 0);
    in_settings(ui, &mut |rt| {
        let copied = rt.take_copy_request().inspect(|copied| assert!(copied.is_secret()));
        found = (copied.map(|copied| copied.content().text().to_owned()), rt.take_url_requests().len());
    });
    found
}

/// 「鍵をコピー」と「用意のページを開く」は、今の鍵を渡すだけで、している同期も接続も変えない。
#[test]
fn the_key_in_use_can_be_copied_again() {
    for (button, opens) in [("copy-key", 0), ("set-up-again", 1)] {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        open_sync_page(&mut ui);
        assert!(!has_in_settings(&mut ui, button));
        tap(&mut ui, "sync-reconnect");
        assert!(settings_text(&mut ui).contains("鍵を持つ人は、メモを読み書きできます"));
        let before = fs::read_to_string(ui.cfg()).unwrap();
        ui.typed("b");
        ui.wait(0.4);
        cloud.shut(Some(Method::Put));
        ui.rt.update(|s, _| s.sync_now());
        ui.poll();
        wait_for("要求", || cloud.road().is_waiting);
        // している同期が済むのを待たない
        assert_eq!(handed(&mut ui, button), (Some(key('a')), opens));
        assert_eq!(ui.phase(), &Phase::Syncing, "{button}");
        cloud.open();
        ui.finish_round();
        assert_eq!((ui.phase(), cloud.rounds()), (&Phase::Ready, 2), "{button}");
        assert_eq!((cloud.text("t.md").as_deref(), cloud.road().key.clone()), (Some("ab"), Some(key('a'))));
        assert_eq!(fs::read_to_string(ui.cfg()).unwrap(), before);
        assert!(has_in_settings(&mut ui, "sync-copied") && ui.rt.state.syncing.has_thread());
        ui.sync_now();
        assert_eq!((ui.phase(), cloud.rounds()), (&Phase::Ready, 3));

        // 保管した鍵が壊れても、使えている鍵を替えない
        cloud.road().failures[0] = Some(io::ErrorKind::InvalidData);
        assert_eq!(handed(&mut ui, button).0, Some(key('a')));
    }
}

/// つなぎ直すか、やめたら、待っていた鍵は渡さない。
#[test]
fn a_key_asked_for_before_stopping_is_not_handed_out() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    open_sync_page(&mut ui);
    tap(&mut ui, "sync-reconnect");
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    tap(&mut ui, "copy-key");
    tap(&mut ui, "sync-stop");
    cloud.open();
    ui.finish_round();
    assert!(ui.rt.take_copy_request().is_none());
    assert_eq!((ui.phase(), cloud.road().key.clone()), (&Phase::Off, None));
}

/// 壊れたか、なくした鍵は、新しくできる。Worker の鍵を替えるまでは止まるだけで、メモは消えない。
#[test]
fn a_lost_key_is_replaced_without_losing_notes() {
    for failure in [Some(io::ErrorKind::InvalidData), None] {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        cloud.put("other.md", "o");
        ui.sync_now();
        (cloud.road().failures[0], cloud.road().key) = (failure, None);
        let mut ui = ui.restart_with(&cloud);
        ui.typed("b");
        ui.wait(2.1);
        ui.finish_round();
        assert!(matches!(ui.phase(), Phase::NoKey(KeyProblem::Damaged | KeyProblem::Missing)));
        open_sync_page(&mut ui);
        // Worker の鍵は、まだ前のまま
        cloud.road().status = Some(401);
        tap(&mut ui, "copy-key");
        ui.finish_round();
        let new = ui.rt.take_copy_request().expect("新しい鍵").content().text().to_owned();
        assert!(new.len() == 64 && new != key('a'));
        assert_eq!(ui.phase(), &Phase::Stopped(Stopped::Unauthorized));
        assert!(settings_text(&mut ui).contains("鍵が違います") && has_in_settings(&mut ui, "sync-copied"));
        ui.wait(400.0);
        assert_eq!(ui.names(), ["other.md", "t.md"]);
        assert_eq!(
            (cloud.text("t.md").as_deref(), cloud.text("other.md").as_deref()),
            (Some("a"), Some("o"))
        );
        // もう 1 度押しても、同じ鍵
        assert_eq!(handed(&mut ui, "copy-key").0.as_ref(), Some(&new));

        cloud.road().status = None;
        tap(&mut ui, "sync-now");
        ui.finish_round();
        assert_eq!((ui.phase(), ui.names()), (&Phase::Ready, vec!["other.md".into(), "t.md".into()]));
        assert_eq!(
            (cloud.text("t.md").as_deref(), cloud.text("other.md").as_deref()),
            (Some("ab"), Some("o"))
        );
        assert_eq!(cloud.road().accounts.last().unwrap().key, new);
    }
}

/// 断られたときや、鍵があるかもしれないときは、新しい鍵にしない。
#[test]
fn a_key_that_may_exist_is_not_replaced() {
    for failure in [io::ErrorKind::PermissionDenied, io::ErrorKind::Other] {
        let cloud = Cloud::new();
        cloud.road().failures[0] = Some(failure);
        let mut ui = Ui::connected("a", &cloud);
        ui.wait(2.1);
        ui.finish_round();
        let before = ui.phase().clone();
        open_sync_page(&mut ui);
        tap(&mut ui, "sync-reconnect");
        tap(&mut ui, "set-up-again");
        ui.finish_round();
        assert!(ui.rt.take_copy_request().is_none() && ui.rt.take_url_requests().is_empty());
        assert!(has_in_settings(&mut ui, "sync-not-started"));
        assert_eq!((ui.phase(), cloud.rounds()), (&before, 0));
        assert_eq!(cloud.road().key, Some(key('a')));
        // 許可すれば、前の鍵のまま続く
        cloud.road().failures[0] = None;
        tap(&mut ui, "copy-key");
        ui.finish_round();
        assert_eq!(ui.rt.take_copy_request().unwrap().content().text(), key('a'));
        assert_eq!(ui.phase(), &Phase::Ready);
    }
}

/// 鍵のことで止まったら、案内にあるボタンは、どの言語でも、初めから画面にある。
#[test]
fn the_buttons_named_for_a_key_problem_are_on_the_page() {
    let mut ui = Ui::synced("a", &Cloud::new());
    open_sync_page(&mut ui);
    for language in memoris::i18n::Lang::ALL {
        ui.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(language.code().into())));
        let w = &language.words().sync;
        for phase in [
            Phase::Stopped(Stopped::Unauthorized),
            Phase::Stopped(Stopped::Misconfigured),
            Phase::NoKey(KeyProblem::Damaged),
            Phase::NoKey(KeyProblem::Missing),
        ] {
            ui.rt.update(|s, _| s.syncing.phase = phase.clone());
            in_settings(&mut ui, &mut |rt| {
                let all = rt.elements();
                let said = all.iter().find(|e| e.key.as_deref() == Some("sync-problem")).unwrap();
                let said = said.text.as_ref().unwrap();
                assert!(!said.contains("。 ") && !said.contains('{'), "{language:?} {said}");
                for (key, name) in
                    [("paste-code", w.paste_code), ("copy-key", w.copy_key), ("sync-now", w.now)]
                {
                    assert!(said.contains(name), "{language:?} {phase:?} {said}");
                    assert!(all.iter().any(|e| e.key.as_deref() == Some(key)), "{phase:?} {key}");
                    assert!(all.iter().any(|e| e.text.as_deref() == Some(name)), "{phase:?} {name}");
                }
            });
        }
    }
}

/// 写したときに入る空白と改行は無視する。URL の欄に貼っても、つながる。
#[test]
fn a_connection_code_connects_another_device() {
    let code = account('b').code();
    let (head, tail) = code.split_at(30);
    let spaced = format!("\r\n  {head}\n{tail} \n");
    for by_button in [true, false] {
        let cloud = Cloud::new();
        cloud.road().key = None;
        let mut ui = Ui::unconnected("a", &cloud);
        open_sync_page(&mut ui);
        paste_code(&mut ui, "ほかの文章");
        assert!(settings_text(&mut ui).contains("接続コードがありません"));
        assert_eq!((ui.phase(), cloud.rounds()), (&Phase::Off, 0));
        cloud.shut(None);
        if by_button {
            paste_code(&mut ui, &spaced);
        } else {
            fill_url(&mut ui, &spaced);
            tap(&mut ui, "sync-connect");
        }
        wait_for("要求", || cloud.road().is_waiting);
        // 押し直しても、何も増えない
        tap(&mut ui, "sync-connect");
        in_settings(&mut ui, &mut |rt| {
            let start = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("sync-start"));
            assert!(start.unwrap().disabled, "つないでいる間は、鍵を渡さない");
        });
        tap(&mut ui, "sync-start");
        cloud.open();
        ui.finish_round();
        assert_eq!((ui.phase(), cloud.road().key.clone()), (&Phase::Ready, Some(key('b'))));
        assert!(cloud.road().accounts.iter().all(|used| *used == account('b')));
        assert!(ui.rt.take_copy_request().is_none() && ui.rt.take_url_requests().is_empty());
    }
}

/// 同期を使わない人の画面には、何も足さない。
#[test]
fn the_usage_is_shown_only_while_syncing() {
    let mut ui = Ui::unconnected("a", &Cloud::new());
    assert!(!ui.has("sync-usage"));
    open_sync_page(&mut ui);
    assert!(!ui.has("sync-usage") && !ui.rt.state.syncing.has_thread());

    let mut ui = Ui::synced("a", &Cloud::new());
    assert!(ui.shown().contains("メモ 1 MB 未満 / 1 GB · 画像 1 MB 未満 / 10 GB"), "{}", ui.shown());
    let (status, usage, help) = (ui.rect("status"), ui.rect("sync-usage"), ui.rect("shortcuts"));
    assert!(status[0] + status[2] <= usage[0] && usage[0] + usage[2] <= help[0], "{usage:?} {help:?}");
    ui.click("sync-usage");
    assert!(settings_text(&mut ui).contains("Memoris の分だけの数字です"), "「同期」が開く");
}

/// ほかの端末で作ったり直したりしたメモは、開いたことがなくても、新しい順に一覧に出る。開いているメモは一番上のまま。
#[test]
fn notes_from_other_devices_are_listed() {
    let titles = |ui: &Ui| ui.rt.state.titles.iter().map(|(_, title)| title.clone()).collect::<Vec<_>>();
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    assert_eq!(titles(&ui), ["a"]);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64;
    cloud.put_dated("古い.md", "# 古い", Some(now - 60_000));
    cloud.put_dated("sub/新しい.md", "# 新しい", Some(now - 30_000));
    cloud.put("絵.png", "png");
    ui.sync_now();
    assert_eq!(titles(&ui), ["a", "新しい", "古い"]);
    assert!(ui.shown().contains("新しい"));
    // 直したメモは上がり、題名も新しくなる
    cloud.put_dated("古い.md", "# 直した", Some(now - 10_000));
    ui.sync_now();
    assert_eq!(titles(&ui), ["a", "直した", "新しい"]);
    // 消したメモは出さない
    cloud.delete("sub/新しい.md");
    ui.sync_now();
    assert_eq!(titles(&ui), ["a", "直した"]);
    // 開き直しても残り、開いていたメモから始まる
    let ui = ui.restart_with(&cloud);
    assert_eq!(titles(&ui), ["a", "直した"]);
    assert_eq!(ui.rt.state.doc.as_ref().unwrap().text, "a");
}

/// たくさん送っている途中でも、届いたメモは一覧に出る。そこで終了しても、次の起動で残っている。
#[test]
fn arrived_notes_are_listed_before_the_rest_is_sent() {
    let titles = |ui: &Ui| ui.rt.state.titles.iter().map(|(_, title)| title.clone()).collect::<Vec<_>>();
    let cloud = Cloud::new();
    cloud.put("new.md", "# 届いた");
    let mut ui = Ui::connected("a", &cloud);
    cloud.shut(Some(Method::Put));
    ui.wait(2.1);
    wait_for("要求", || cloud.road().is_waiting);
    ui.poll();
    assert_eq!(ui.phase(), &Phase::Syncing);
    assert_eq!(titles(&ui), ["a", "届いた"]);
    let ui = ui.restart_with(&cloud);
    assert_eq!(titles(&ui), ["a", "届いた"]);
    cloud.open();
}

/// 日時の名前のメモを標準の大きさの窓で開いても、どの言語でも、使用量と保存の状態が両方見える。
#[test]
fn the_usage_is_shown_in_every_language_at_the_usual_size() {
    let mut ui = Ui::synced("a", &Cloud::new());
    ui.rt.update(|s, _| {
        s.syncing.phase = Phase::Ready;
        let doc = s.doc.as_mut().unwrap();
        doc.path = doc.path.with_file_name("2026-12-29 192344.md");
    });
    for language in memoris::i18n::Lang::ALL {
        for (notes, images) in [(0, 0), (123_000_000, 1_200_000_000)] {
            ui.rt.update(|s, tx| {
                s.configure(tx, |c| c.language = Some(language.code().into()));
                s.syncing.usage = Some(memoris::sync::Usage { notes, images });
            });
            ui.rt.frame(0.0);
            assert!(ui.has("sync-usage"), "{language:?} {notes}");
            let line = ui.rt.elements().into_iter().find(|e| e.key.as_deref() == Some("status"));
            let words = line.unwrap().text.unwrap();
            let whole = rune::text::measure(&words, &[], rune::tok::type_::LABEL, None).0;
            let (status, usage) = (ui.rect("status"), ui.rect("sync-usage"));
            let phase = ui.phase();
            assert!(
                status[2] >= whole - 1.0,
                "{language:?} {phase:?}: 「{words}」が切れている {status:?} {whole}"
            );
            assert!(status[0] + status[2] <= usage[0], "{language:?} {status:?} {usage:?}");
        }
    }
}

/// 同期していないファイルがあれば、使用量の色で知らせ、押すと、その一覧を開く。
#[test]
fn skipped_files_change_the_colour_of_the_usage() {
    let mut ui = Ui::synced("a", &Cloud::new());
    let color = |ui: &mut Ui| {
        ui.rt.frame(0.0);
        let shown = ui
            .rt
            .elements()
            .into_iter()
            .find(|e| e.text.as_ref().is_some_and(|text| text.contains("/ 10 GB")));
        shown.unwrap().text_color
    };
    let usual = color(&mut ui);
    ui.rt.update(|s, _| s.syncing.skipped.extend([("a\\b.md".into(), Skip::BadName)]));
    let warned = color(&mut ui);
    assert_ne!(warned, usual);
    let usage = memoris::sync::Usage { notes: 900_000_000, images: 5 };
    ui.rt.update(|s, _| s.syncing.usage = Some(usage));
    assert_eq!(color(&mut ui), warned, "いっぱいに近いときと同じ色");
    ui.click("sync-usage");
    assert!(settings_text(&mut ui).contains("a\\b.md"));
}

/// 開けなかったことは、押したところの設定の窓にも出す。どの言語でも、ページのアドレスが分かる。
#[test]
fn what_could_not_be_opened_is_said_in_the_settings_too() {
    let mut ui = Ui::synced("a", &Cloud::new());
    open_sync_page(&mut ui);
    for language in memoris::i18n::Lang::ALL {
        ui.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(language.code().into())));
        for (notice, want) in [
            (Notice::PageNotOpened("https://example.com/x".into()), "https://example.com/x"),
            (Notice::OpenFailed("理由".into()), "理由"),
        ] {
            ui.rt.update(|s, _| s.notice = Some(notice));
            assert!(settings_text(&mut ui).contains(want) && ui.shown().contains(want), "{language:?}");
        }
    }
}

/// 「つなぎ直す」を押しても、「同期をやめる」は動かない。2 回押しても、誤ってやめない。
#[test]
fn stop_syncing_stays_in_its_place() {
    let mut ui = Ui::synced("a", &Cloud::new());
    open_sync_page(&mut ui);
    let place = |ui: &mut Ui, key: &str| {
        let mut rect = None;
        in_settings(ui, &mut |rt| {
            // 上から見たところ
            (0..60).for_each(|_| rt.wheel(400.0, 300.0, 60.0));
            (0..30).for_each(|_| _ = rt.frame(0.016));
            rect = rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect);
        });
        rect.unwrap()
    };
    let (stop, reconnect) = (place(&mut ui, "sync-stop"), place(&mut ui, "sync-reconnect"));
    assert!(stop[1] + stop[3] <= reconnect[1], "{stop:?} {reconnect:?}");
    tap(&mut ui, "sync-reconnect");
    assert!(has_in_settings(&mut ui, "copy-key"));
    assert_eq!(place(&mut ui, "sync-stop"), stop);
}

/// 狭くても、使用量は短くして出す。ファイル名まで切れるときだけ省く。止まっていることは、いつでも分かる。
#[test]
fn the_usage_gives_way_to_the_file_name() {
    let cloud = Cloud::new();
    let mut ui = Ui::sized_with(Ui::synced("a", &cloud).dir, &cloud, (420.0, 360.0));
    let usage = memoris::sync::Usage { notes: 900_000_000, images: 5 };
    ui.rt.update(|s, _| {
        s.toggle_sidebar();
        s.syncing.phase = Phase::Ready;
        s.syncing.usage = Some(usage);
    });
    ui.rt.frame(0.0);
    // 文字の幅は、入っている書体で変わる
    let name = rune::text::measure("t.md", &[], rune::tok::type_::LABEL, None).0;
    assert!(ui.shown().contains("メモ 900 MB · 画像 < 1 MB"), "{}", ui.shown());
    let (status, usage) = (ui.rect("status"), ui.rect("sync-usage"));
    assert!(status[2] >= name && status[0] + status[2] <= usage[0], "{status:?} {usage:?}");
    let rename = |ui: &mut Ui, to: &str| {
        ui.rt.update(|s, _| {
            let doc = s.doc.as_mut().unwrap();
            doc.path = doc.path.with_file_name(to);
        });
        ui.rt.frame(0.0);
    };
    rename(&mut ui, &format!("{}.md", "長い名前".repeat(8)));
    assert!(!ui.has("sync-usage"), "{}", ui.shown());
    // 同期していないファイルがあることも、狭くても分かる
    ui.rt.update(|s, _| s.syncing.skipped.extend([("big.md".into(), Skip::TooLarge)]));
    ui.rt.frame(0.0);
    assert!(ui.has("sync-usage"));
    rename(&mut ui, "t.md");
    for sidebar in [false, true] {
        ui.rt.update(|s, _| s.syncing.phase = Phase::Stopped(Stopped::Unauthorized));
        ui.rt.frame(0.0);
        let (status, stopped, help) = (ui.rect("status"), ui.rect("sync-usage"), ui.rect("shortcuts"));
        assert!(status[2] >= name && status[0] + status[2] <= stopped[0], "{sidebar} {status:?} {stopped:?}");
        assert!(stopped[0] + stopped[2] <= help[0] && help[0] + help[2] <= 420.0, "{stopped:?} {help:?}");
        ui.rt.update(|s, _| s.toggle_sidebar());
    }
}

/// 止まった理由を短く出し、やり直している間も点滅させない。
#[test]
fn the_status_says_why_sync_stopped() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().status = Some(0);
    ui.sync_now();
    assert!(ui.shown().contains("オフライン") && !ui.shown().contains("/ 10 GB"), "{}", ui.shown());
    cloud.road().status = None;
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    assert_eq!(ui.phase(), &Phase::Syncing);
    assert!(ui.shown().contains("オフライン"));
    cloud.open();
    ui.finish_round();
    assert!(ui.shown().contains("/ 10 GB"));
    cloud.road().status = Some(401);
    ui.sync_now();
    ui.click("sync-usage");
    let shown = settings_text(&mut ui);
    assert!(shown.contains("鍵が違います") && shown.contains("MEMORIS_KEY"), "{shown}");
}

/// 閉じた問いは、右下から出し直せる。
#[test]
fn pressing_the_status_asks_about_missing_notes_again() {
    let cloud = Cloud::new();
    let mut ui = all_gone(&cloud);
    let shown = ui.shown();
    assert!(shown.contains("削除を反映する") && shown.contains("サーバーから戻す"), "{shown}");
    ui.click("many-gone-close");
    ui.click("sync-usage");
    assert!(ui.has("many-gone"));
    assert!(ui.rt.shared_window_keys().is_empty(), "設定は開かない");
}

/// 理由ごとに、何が起きたかと、次にすることを出す。どの言語でも空にしない。
#[test]
fn every_way_to_stop_has_words() {
    let problem = || KeyProblem::Unavailable("使えない".into());
    let stops = || {
        [
            Stopped::Offline,
            Stopped::Curl(CurlProblem::Missing),
            Stopped::Curl(CurlProblem::TooOld),
            Stopped::Unauthorized,
            Stopped::Misconfigured,
            Stopped::NewerServer,
            Stopped::DailyLimit,
            Stopped::Full,
            Stopped::FolderMissing,
            Stopped::FolderChanged,
            Stopped::SettingsInside,
            Stopped::ManyGone(3),
            Stopped::Disk("理由".into()),
            Stopped::Server(500),
        ]
    };
    let mut phases: Vec<Phase> = stops().into_iter().map(Phase::Stopped).collect();
    phases.push(Phase::Broken);
    for why in [problem(), KeyProblem::Denied, KeyProblem::Damaged, KeyProblem::Missing] {
        phases.push(Phase::NoKey(why));
    }
    let mut ui = Ui::synced("a", &Cloud::new());
    open_sync_page(&mut ui);
    for language in memoris::i18n::Lang::ALL {
        ui.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(language.code().into())));
        let mut said = vec![];
        for phase in &phases {
            ui.rt.update(|s, _| s.syncing.phase = phase.clone());
            let mut found = None;
            in_settings(&mut ui, &mut |rt| {
                let all = rt.elements();
                found =
                    all.into_iter().find(|e| e.key.as_deref() == Some("sync-problem")).and_then(|e| e.text);
            });
            let text = found.unwrap_or_else(|| panic!("{language:?} {phase:?}"));
            assert!(text.chars().count() > 10 && !text.contains('{'), "{language:?} {text}");
            assert!(!said.contains(&text), "{language:?}: 同じ文 {text}");
            said.push(text);
            assert!(ui.has("sync-usage"), "右下にも出す {phase:?}");
        }
    }
}

/// フォルダを変えて止まったら、そのフォルダで続けると決められる。
#[test]
fn a_changed_folder_can_be_confirmed() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let other = ui.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    ui.rt.update(|s, _| s.use_folder(&other));
    ui.poll();
    ui.finish_round();
    open_sync_page(&mut ui);
    // できなかった理由は、ボタンのそばに出す。ボタンも、止まった理由も残す
    cloud.road().status = Some(0);
    tap(&mut ui, "sync-this-folder");
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::FolderChanged));
    assert!(has_in_settings(&mut ui, "sync-problem") && !has_in_settings(&mut ui, "sync-url"));
    in_settings(&mut ui, &mut |rt| {
        let rect = |key: &str| rt.elements().iter().find(|e| e.key.as_deref() == Some(key)).unwrap().rect;
        let (button, why) = (rect("sync-this-folder"), rect("sync-failure"));
        assert!((0.0..20.0).contains(&(why[1] - button[1] - button[3])), "{button:?} {why:?}");
    });
    // 鍵が違ったのなら、案内したボタンも出し、押した後も残す
    cloud.road().status = Some(401);
    tap(&mut ui, "sync-this-folder");
    ui.finish_round();
    assert!(settings_text(&mut ui).contains("「このフォルダで同期する」を押して"));
    assert_eq!(handed(&mut ui, "copy-key").0, Some(key('a')));
    assert!(has_in_settings(&mut ui, "copy-key") && has_in_settings(&mut ui, "sync-copied"));
    cloud.road().status = None;
    tap(&mut ui, "sync-this-folder");
    ui.finish_round();
    assert_eq!((ui.phase(), fs::read_to_string(other.join("t.md")).unwrap()), (&Phase::Ready, "a".into()));
    assert!(!has_in_settings(&mut ui, "sync-this-folder"));
}

/// 前の鍵を読めないまま、別の鍵にはつなげない。先にやめるよう伝える。
#[test]
fn an_unreadable_old_key_asks_to_stop_first() {
    let cloud = Cloud::new();
    cloud.road().failures[0] = Some(io::ErrorKind::PermissionDenied);
    let mut ui = Ui::connected("a", &cloud);
    ui.wait(2.1);
    ui.finish_round();
    open_sync_page(&mut ui);
    tap(&mut ui, "sync-reconnect");
    paste_code(&mut ui, &account('b').code());
    ui.finish_round();
    let shown = settings_text(&mut ui);
    assert!(shown.contains("「同期をやめる」を押してから"), "{shown}");
    tap(&mut ui, "sync-stop");
    ui.finish_round();
    assert!(has_in_settings(&mut ui, "sync-start"));
    paste_code(&mut ui, &account('b').code());
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.road().key.clone()), (&Phase::Ready, Some(key('b'))));
}

#[test]
fn files_that_are_not_synced_are_listed_with_the_reason() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    open_sync_page(&mut ui);
    assert!(!has_in_settings(&mut ui, "sync-skipped"));
    for n in 0..7 {
        let file = fs::File::create(ui.notes().join(format!("big{n}.md"))).unwrap();
        file.set_len(memoris::sync::MAX_NOTE_BYTES + 1).unwrap();
    }
    ui.sync_now();
    let shown = settings_text(&mut ui);
    assert!(shown.contains("7 件") && shown.contains("big0.md") && shown.contains("大きすぎます"), "{shown}");
    assert!(!shown.contains("big6.md") && shown.contains("ほか 2 件"), "長くしない: {shown}");
}

/// ほかの端末で消したメモの置き場所は、まだなくても開ける。
#[test]
fn the_folder_of_removed_notes_opens() {
    let mut ui = Ui::synced("a", &Cloud::new());
    open_sync_page(&mut ui);
    tap(&mut ui, "open-removed");
    let removed = ui.dir.path().join("cfg/removed");
    in_settings(&mut ui, &mut |rt| {
        let asked = rt.take_path_requests();
        assert_eq!((asked.len(), asked[0].path.as_path()), (1, removed.as_path()));
    });
    assert!(removed.is_dir());
}

/// URL を変換したまま欄が消えても、同期は止まらない。
#[test]
fn leaving_the_address_while_composing_does_not_stop_sync() {
    let ways: [(&str, Act); 4] = [
        ("tab", |ui| in_settings(ui, &mut |rt| press(rt, "tab-editor"))),
        ("close", |ui| _ = ui.rt.request_close_window("settings")),
        ("stop reconnecting", |ui| tap(ui, "sync-reconnect")),
        ("sidebar button", |ui| {
            ui.rt.update(|s, tx| {
                s.settings_tab = app::settings::Tab::General;
                s.open_settings(tx);
            });
        }),
    ];
    for (way, leave) in ways {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("a", &cloud);
        open_sync_page(&mut ui);
        tap(&mut ui, "sync-reconnect");
        tap(&mut ui, "sync-url");
        in_settings(&mut ui, &mut |rt| rt.ime(Ime::Preedit("へん".into(), Some((6, 6)), vec![])));
        let before = cloud.rounds();
        ui.rt.update(|s, _| s.sync_now());
        ui.poll();
        assert_eq!(cloud.rounds(), before, "{way}: 変換している");
        leave(&mut ui);
        ui.poll();
        ui.poll();
        ui.finish_round();
        ui.sync_now();
        assert!(cloud.rounds() > before, "{way}");
    }
}

/// どの言語でも、いちばん狭い設定の窓から、ボタンも文もはみ出さない。
#[test]
fn the_sync_page_fits_in_the_smallest_window() {
    for stopped in [None, Some(Stopped::FolderChanged), Some(Stopped::Unauthorized)] {
        let Ui { rt, dir } = Ui::with("a");
        drop(rt);
        let mut state = State::start(dir.path().join("cfg"), &["ja-JP".to_owned()]);
        state.settings_tab = app::settings::Tab::Sync;
        if let Some(why) = stopped {
            state.config.sync_url = Some(URL.into());
            state.syncing.phase = Phase::Stopped(why);
            state.syncing.usage = Some(memoris::sync::Usage { notes: 900_000_000, images: 9_100_000_000 });
        }
        let size = (520.0, 360.0);
        let spec = AppSpec::new("settings", size, || unreachable!(), app::settings::view);
        let mut rt = App::new(spec).init(move || state).headless_runtime(size, Env::new(false, 2.0));
        for language in memoris::i18n::Lang::ALL {
            rt.update(|s, tx| s.configure(tx, |c| c.language = Some(language.code().into())));
            rt.frame(0.0);
            for e in rt.elements().iter().filter(|e| e.role == "button" || e.text.is_some()) {
                let r = e.rect;
                assert!(r[0] >= 0.0 && r[0] + r[2] <= size.0, "{language:?} {:?} {:?} {r:?}", e.key, e.text);
                // 幅が足りないと、文字だけが枠の外にはみ出す
                for word in e.text.iter().flat_map(|t| t.split_whitespace()).filter(|w| w.is_ascii()) {
                    let width = rune::text::measure(word, &[], rune::tok::type_::LABEL, None).0;
                    assert!(width <= r[2] + 1.0, "{language:?} {word} {r:?}");
                }
            }
        }
    }
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let found = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
    let r = found.unwrap_or_else(|| panic!("{key} がない")).rect;
    let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
}

/// 知らせる前に終わり、次の起動でメモのフォルダがなくても、戻ったときに知らせる。
#[test]
fn a_copy_is_reported_when_the_missing_folder_is_back() {
    for restarts in [false, true] {
        let cloud = Cloud::new();
        let mut ui = Ui::synced("元", &cloud);
        cloud.put("t.md", "ほか");
        ui.typed("+手元");
        ui.rt.request_quit(rune::QuitReason::User);
        wait_for("終了", || {
            ui.rt.frame(0.0);
            ui.rt.quit_cleanup_status() == rune::QuitCleanupStatus::Completed
        });
        let (notes, away) = (ui.notes(), ui.dir.path().join("away"));
        fs::rename(&notes, &away).unwrap();
        let mut ui = ui.restart_with(&cloud);
        ui.wait(2.1);
        ui.finish_round();
        assert!(!matches!(ui.rt.state.notice, Some(Notice::SyncConflict(_))));
        assert!(!notes.exists());
        fs::rename(&away, &notes).unwrap();
        if restarts {
            ui = ui.restart_with(&cloud);
        } else {
            ui.sync_now();
        }
        ui.poll();
        if matches!(ui.rt.state.notice, Some(Notice::FolderMissing(_))) {
            ui.click("notice-close");
            ui.poll();
        }
        let Some(Notice::SyncConflict(copy)) = &ui.rt.state.notice else {
            panic!("{:?}", ui.rt.state.notice)
        };
        let copy = copy.clone();
        assert_eq!(fs::read_to_string(&copy).unwrap(), "元+手元");
        assert!(ui.rt.state.recent.entries().contains(&copy));
        assert!(!ui.dir.path().join("cfg/copies.txt").exists(), "1 度だけ知らせる");
    }
}

/// なくなった控えを、いつまでも覚えていない。
#[test]
fn copies_that_are_gone_are_forgotten() {
    let cloud = Cloud::new();
    let ui = Ui::synced("a", &cloud);
    let list = ui.dir.path().join("cfg/copies.txt");
    let gone =
        [ui.notes().join("gone.md"), ui.notes().join("sub/gone.md"), ui.dir.path().join("old/gone.md")];
    let text: String = gone.iter().map(|copy| format!("{}\n", copy.display())).collect();
    fs::write(&list, text).unwrap();
    let mut ui = ui.restart_with(&cloud);
    ui.poll();
    assert_eq!((list.exists(), &ui.rt.state.notice), (false, &None));
}

/// つなげなかった後も、途中でやめた送信を、裏でやり直す。
#[test]
fn text_is_sent_after_a_failed_connection_in_the_background() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    ui.typed("b");
    cloud.shut(Some(Method::Put));
    ui.focus(false);
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    ui.rt.update(|s, _| s.connect(account('b')));
    cloud.road().status = Some(401);
    ui.finish_round();
    // やめた回の前の様子に戻る
    assert_eq!(ui.phase(), &Phase::Ready);
    open_sync_page(&mut ui);
    assert!(settings_text(&mut ui).contains("鍵が違います"));
    cloud.open();
    cloud.road().status = None;
    assert!(ui.rt.next_wake().is_some());
    ui.wait(61.0);
    ui.finish_round();
    assert_eq!(cloud.text("t.md").as_deref(), Some("ab"));
}

/// 同期のスレッドが終わってしまっても、止まったままにならない。
#[test]
fn sync_goes_on_after_its_thread_dies() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().is_deadly = true;
    ui.sync_now();
    assert_eq!(ui.phase(), &Phase::Broken);
    assert!(!ui.rt.state.syncing.has_thread());
    // 間をあけて試し続ける
    ui.wait(5.1);
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.rounds()), (&Phase::Broken, 3));
    ui.rt.update(|s, _| s.connect(account('b')));
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Broken);
    open_sync_page(&mut ui);
    assert!(has_in_settings(&mut ui, "sync-failure"), "つなげなかったことも出す");
    assert_eq!(ui.saved().sync_url.as_deref(), Some(URL));
    cloud.road().is_deadly = false;
    ui.typed("b");
    ui.wait(0.4);
    ui.sync_now();
    assert_eq!((ui.phase(), cloud.text("t.md").as_deref()), (&Phase::Ready, Some("ab")));

    // 同期の途中で終わってしまうところに、やめると頼む
    cloud.road().is_deadly = true;
    cloud.shut(None);
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    ui.rt.update(|s, _| s.disconnect());
    cloud.open();
    ui.finish_round();
    assert_eq!((ui.phase(), ui.saved().sync_url), (&Phase::Off, None));
    let notice = &ui.rt.state.notice;
    assert!(cloud.road().key.is_none() || matches!(notice, Some(Notice::KeyNotForgotten(_))), "{notice:?}");
}

/// 前の鍵を読めないなら、上書きしない。後で設定を書けなくても、前の接続に戻せるようにする。
#[test]
fn an_unreadable_old_key_is_not_replaced() {
    let cloud = Cloud::new();
    cloud.road().failures[0] = Some(io::ErrorKind::PermissionDenied);
    let mut ui = Ui::connected("a", &cloud);
    ui.wait(2.1);
    ui.finish_round();
    ui.rt.update(|s, _| s.connect(account('b')));
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::NoKey(KeyProblem::Denied));
    assert_eq!(cloud.road().key, Some(key('a')));
    // 壊れた鍵は、もう使えないので替える
    cloud.road().failures[0] = Some(io::ErrorKind::InvalidData);
    ui.rt.update(|s, _| s.connect(account('b')));
    ui.finish_round();
    assert_eq!((ui.phase(), cloud.road().key.clone()), (&Phase::Ready, Some(key('b'))));
}

#[test]
fn both_failures_of_disconnecting_are_shown() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    cloud.road().failures[2] = Some(io::ErrorKind::Other);
    fs::write(ui.cfg(), "folder =\n").unwrap();
    ui.rt.update(|s, _| s.disconnect());
    ui.finish_round();
    let shown = ui.shown();
    let words = memoris::i18n::Lang::Ja.words();
    assert!(shown.contains(words.config_not_saved) && shown.contains(words.key_not_forgotten), "{shown}");
}

/// 設定の窓も、アプリの窓。移っても、戻ったことにはならない。
#[test]
fn the_settings_window_counts_as_in_front() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    ui.rt.update(|s, tx| s.open_settings(tx));
    ui.rt.frame(0.0);
    ui.rt.window_focus(false);
    ui.rt.with_window("settings", |rt: &mut Runtime<_>| rt.window_focus(true));
    ui.wait(1.0);
    assert_eq!(cloud.rounds(), 1, "移っただけ");
    cloud.put("t.md", "b");
    ui.wait(60.0);
    ui.finish_round();
    assert_eq!((cloud.rounds(), ui.text()), (2, "b"), "設定の窓が前にあっても受け取る");
}

/// 同期の記録や外したファイルを、メモとして送らない。
#[test]
fn settings_inside_the_notes_folder_stop_sync() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let requests = cloud.road().requests;
    let above = ui.dir.path().to_owned();
    ui.rt.update(|s, _| s.use_folder(&above));
    ui.poll();
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::SettingsInside));
    let again = account('a');
    ui.rt.update(|s, _| s.connect(again));
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::SettingsInside));
    assert_eq!(cloud.road().requests, requests);
}

// ---- 今ある日時の名前を、まとめて題名に合わせる ----

impl Ui {
    /// 設定の窓を「一般」で開き、日時の名前のメモを探し終えるまで待つ。
    fn open_dated(&mut self) {
        self.rt.update(|s, tx| s.open_settings(tx));
        self.finish_dated();
    }
    fn finish_dated(&mut self) {
        wait_for("日時の名前", || {
            self.poll();
            !self.rt.state.is_looking_for_dated()
        });
    }
    fn write_notes(&self, notes: &[(&str, &str)]) {
        for (name, text) in notes {
            let path = self.notes().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }
}

const DATED: [(&str, &str); 3] = [
    ("2026-12-22 153045.md", "# 買い物\n卵"),
    ("2026-12-23 100000.md", "# 買い物\n牛乳"),
    ("sub/2026-12-24 100000.md", "# 旅行\n"),
];

#[test]
fn dated_names_are_changed_only_after_confirming() {
    let mut ui = Ui::named("2026-12-22 153045.md", "# 買い物\n卵");
    ui.write_notes(&DATED);
    ui.write_notes(&[("memo.md", "# 題")]);
    let trip = ui.notes().join("sub/2026-12-24 100000.md");
    ui.rt.update(|s, _| s.toggle_pin(&trip));
    ui.rt.update(|s, tx| s.open_settings(tx));
    ui.open_dated();
    let before = ui.files_there();
    let shown = settings_text(&mut ui);
    assert!(shown.contains("日時のファイル名"), "{shown}");
    assert!(shown.contains("題名に合わせて名前を変える（3 件）"), "{shown}");

    tap(&mut ui, "rename-dated");
    let shown = settings_text(&mut ui);
    for text in [
        "2026-12-22 153045.md",
        "買い物.md",
        "2026-12-23 100000.md",
        "買い物 2.md",
        "2026-12-24 100000.md",
        "旅行.md",
        "名前を変える",
        "やめる",
    ] {
        assert!(shown.contains(text), "{text}: {shown}");
    }
    assert!(!shown.contains("memo.md"), "{shown}");
    // やめ方は 3 つ。どれも何も変えず、窓も閉じない
    let ways: [fn(&mut Ui); 3] = [
        |ui| tap(ui, "rename-cancel"),
        |ui| {
            in_settings(ui, &mut |rt| {
                rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
            });
        },
        |ui| {
            tap(ui, "tab-editor");
            tap(ui, "tab-general");
        },
    ];
    for leave in ways {
        assert!(has_in_settings(&mut ui, "rename-all"));
        leave(&mut ui);
        assert!(!has_in_settings(&mut ui, "rename-all"));
        assert_eq!(ui.files_there(), before);
        tap(&mut ui, "rename-dated");
    }

    tap(&mut ui, "rename-all");
    ui.finish_dated();
    assert_eq!(ui.files_there(), ["memo.md", "買い物 2.md", "買い物.md"]);
    let texts = ["買い物.md", "買い物 2.md", "sub/旅行.md"].map(|name| ui.read(name));
    assert_eq!(texts, DATED.map(|(_, text)| text));
    assert_eq!(ui.open_file(), ui.notes().join("買い物.md"));
    let trip = ui.notes().join("sub").join("旅行.md");
    assert_eq!(ui.rt.state.pinned, [(trip.clone(), "旅行".to_owned())]);
    let pins = fs::read_to_string(ui.dir.path().join("cfg/pinned.txt")).unwrap();
    assert_eq!(pins, format!("{}\n", trip.display()));
    assert!(!has_in_settings(&mut ui, "rename-dated") && !has_in_settings(&mut ui, "rename-all"));
    assert!(!ui.dir.path().join("cfg/renames.txt").exists(), "同期していなければ覚えない");
    assert_eq!(ui.rt.state.notice, None);

    // 続けて書いても、前の名前のファイルはできず、題名にも付いていく
    ui.typed("！");
    ui.retitle("朝食");
    ui.leave_title();
    assert_eq!(ui.files_there(), ["memo.md", "朝食.md", "買い物 2.md"]);
    assert_eq!(ui.read("朝食.md"), "# 朝食\n卵！");
}

#[test]
fn renaming_many_notes_does_not_ask_about_missing_ones() {
    let cloud = Cloud::new();
    let dir = Ui::files("");
    let notes = dir.path().join("notes");
    fs::remove_file(notes.join("t.md")).unwrap();
    for n in 10..22 {
        fs::write(notes.join(format!("2026-12-{n} 100000.md")), format!("# メモ{n}\n")).unwrap();
    }
    Config::set_sync_url(&dir.path().join("cfg/config.toml"), Some(URL)).unwrap();
    let mut ui = Ui::start_with(dir, &cloud);
    ui.sync_now();
    let live = || {
        let mut paths: Vec<_> =
            cloud.server.rows().into_iter().filter(|row| !row.deleted).map(|row| row.path).collect();
        paths.sort();
        paths
    };
    assert_eq!((live().len(), live()[0].as_str()), (12, "2026-12-10 100000.md"));

    ui.open_dated();
    tap(&mut ui, "rename-dated");
    tap(&mut ui, "rename-all");
    ui.finish_dated();
    ui.finish_round();
    ui.sync_now();
    assert_eq!(ui.phase(), &Phase::Ready);
    let want: Vec<_> = (10..22).map(|n| format!("メモ{n}.md")).collect();
    assert_eq!((ui.names(), live()), (want.clone(), want));
}

/// 一覧を見ている間に変わったものは飛ばし、ある名前には重ねず、ほかは変える。
#[test]
fn a_list_that_got_old_overwrites_nothing() {
    let mut ui = Ui::with("a");
    ui.write_notes(&[
        ("2026-12-20 100000.md", "# 題が変わる 2"),
        ("2026-12-21 100000.md", "# 取られる"),
        ("2026-12-22 100000.md", "# 消える"),
        ("2026-12-23 100000.md", "# 残る"),
    ]);
    ui.open_dated();
    tap(&mut ui, "rename-dated");
    // 名前だけでは、番号を付けたものと見分けられない題名
    ui.write_notes(&[("2026-12-20 100000.md", "# 題が変わる"), ("取られる.md", "ほかのメモ")]);
    fs::remove_file(ui.notes().join("2026-12-22 100000.md")).unwrap();
    tap(&mut ui, "rename-all");
    ui.finish_dated();
    let want = ["2026-12-20 100000.md", "2026-12-21 100000.md", "t.md", "取られる.md", "残る.md"];
    assert_eq!(ui.files_there(), want);
    assert_eq!((ui.read("取られる.md"), ui.rt.state.notice.is_none()), ("ほかのメモ".into(), true));
    // 残ったものは、今の題名と空いている名前で、もう 1 度見せる
    tap(&mut ui, "rename-dated");
    let shown = settings_text(&mut ui);
    assert!(shown.contains("取られる 2.md") && shown.contains("題が変わる.md"), "{shown}");
}

/// 変えられないメモがあっても、ほかは続け、設定の窓でも知らせる。
#[cfg(unix)]
#[test]
fn one_note_that_cannot_be_renamed_does_not_stop_the_rest() {
    let cloud = Cloud::new();
    let mut ui = Ui::connected("a", &cloud);
    ui.write_notes(&[("a/2026-12-20 100000.md", "# 変わらない"), ("b/2026-12-21 100000.md", "# 変わる")]);
    ui.open_dated();
    tap(&mut ui, "rename-dated");
    set_mode(&ui.notes().join("a"), 0o555);
    let is_root = fs::write(ui.notes().join("a/x"), "").is_ok();
    tap(&mut ui, "rename-all");
    set_mode(&ui.notes().join("a"), 0o755);
    if is_root {
        return;
    }
    assert!(matches!(ui.rt.state.notice, Some(Notice::RenameFailed(_))), "{:?}", ui.rt.state.notice);
    assert!(ui.notes().join("a/2026-12-20 100000.md").exists() && ui.notes().join("b/変わる.md").exists());
    let renames = fs::read_to_string(ui.dir.path().join("cfg/renames.txt")).unwrap();
    assert_eq!(renames, "b/2026-12-21 100000.md\tb/変わる.md\n", "変えたものだけを覚える");
    let failed = "ファイルの名前を変えられません";
    assert!(settings_text(&mut ui).contains(failed));

    // うまくいけば、知らせも消える
    ui.finish_dated();
    tap(&mut ui, "rename-dated");
    tap(&mut ui, "rename-all");
    assert!(ui.notes().join("a/変わらない.md").exists());
    assert_eq!(ui.rt.state.notice, None);
}

/// まとめて変えられなかった知らせも、競合や保存の失敗の知らせを消さない。
#[cfg(unix)]
#[test]
fn a_failed_bulk_rename_keeps_a_more_important_notice() {
    for notice in [Some(Notice::Conflict as fn(PathBuf) -> Notice), Some(Notice::SyncConflict), None] {
        let notice = || notice.map(|notice| notice("控え.md".into()));
        let mut ui = Ui::with("a");
        ui.write_notes(&[("a/2026-12-20 100000.md", "# 変わらない")]);
        ui.open_dated();
        let fails_to_save = notice().is_none();
        if fails_to_save {
            ui.typed("書きかけ");
            ui.block_saving();
        }
        ui.rt.state.notice = notice();
        set_mode(&ui.notes().join("a"), 0o555);
        let is_root = fs::write(ui.notes().join("a/x"), "").is_ok();
        ui.rt.update(|s, _| s.rename_dated());
        set_mode(&ui.notes().join("a"), 0o755);
        if is_root {
            return;
        }
        assert!(ui.notes().join("a/2026-12-20 100000.md").exists());
        if fails_to_save {
            assert!(matches!(ui.rt.state.notice, Some(Notice::SaveFailed(_))), "{:?}", ui.rt.state.notice);
        } else {
            assert_eq!(ui.rt.state.notice, notice());
        }
    }
}

/// キーだけでやめても、押したボタンに戻る。隣の「今すぐ確認」を押してしまわない。
#[test]
fn leaving_the_list_of_dated_names_focuses_its_button() {
    let focused = |ui: &mut Ui| {
        let mut key = None;
        in_settings(ui, &mut |rt| key = rt.elements().into_iter().find(|e| e.focused).and_then(|e| e.key));
        key
    };
    for key in [Key::Text(" ".into()), Key::Escape] {
        let mut ui = Ui::with("a");
        ui.write_notes(&DATED);
        ui.open_dated();
        tap(&mut ui, "rename-dated");
        assert_eq!(focused(&mut ui).as_deref(), Some("rename-cancel"));
        in_settings(&mut ui, &mut |rt| {
            rt.key(KeyEvent { key: key.clone(), mods: Mods::default() });
        });
        assert!(!has_in_settings(&mut ui, "rename-all"));
        assert_eq!(focused(&mut ui).as_deref(), Some("rename-dated"), "{key:?}");
    }
}

/// 開いているメモの書きかけと変換中の文字は、名前を変える前に保存する。題名を直していたら、その題名にする。
#[test]
fn unsaved_text_is_kept_when_names_change() {
    for (title, want) in [("", "買い物.md"), ("献立", "献立.md")] {
        let mut ui = Ui::named("2026-12-22 153045.md", "# 買い物\n卵");
        ui.write_notes(&[("2026-12-23 100000.md", "# 旅行")]);
        ui.open_dated();
        tap(&mut ui, "rename-dated");
        if title.is_empty() {
            ui.typed("と牛乳");
            ui.composing("ぱん");
        } else {
            ui.retitle(title);
        }
        ui.rt.update(|s, _| s.rename_dated());
        ui.finish_dated();
        assert_eq!(ui.files_there(), ["旅行.md", want], "{title}");
        let text = if title.is_empty() { "# 買い物\n卵と牛乳ぱん" } else { "# 献立\n卵" };
        assert_eq!((ui.read(want).as_str(), ui.text()), (text, text));
        assert_eq!((ui.open_file(), &ui.rt.state.notice), (ui.notes().join(want).as_path(), &None));
        ui.wait(1.0);
        assert_eq!(ui.files_there(), ["旅行.md", want], "後の保存で、前の名前が戻らない");
    }
}

/// 保存できない書きかけがあれば、そのメモの名前は変えない。
#[test]
fn a_note_that_cannot_be_saved_keeps_its_dated_name() {
    let mut ui = Ui::named("2026-12-22 153045.md", "# 買い物\n卵");
    ui.write_notes(&[("2026-12-23 100000.md", "# 旅行")]);
    ui.open_dated();
    tap(&mut ui, "rename-dated");
    ui.typed("と牛乳");
    // 外で変わって読めず、保存できない。題名のある先頭だけは読める
    let mut outside = format!("# 買い物\n{}", "外".repeat(2000)).into_bytes();
    outside.push(0xff);
    fs::write(ui.open_file(), outside).unwrap();
    ui.rt.update(|s, _| s.rename_dated());
    ui.finish_dated();
    let files = ui.files_there();
    assert!(files.contains(&"2026-12-22 153045.md".into()) && files.contains(&"旅行.md".into()), "{files:?}");
    assert!(ui.text().contains("卵と牛乳"));
}

/// リンクされたフォルダから開いていても、同じメモだと分かり、その後は題名にも付いていく。
#[cfg(unix)]
#[test]
fn an_open_note_is_followed_however_its_path_is_spelled() {
    let mut ui = Ui::with("a");
    ui.write_notes(&[("2026-12-22 153045.md", "# 買い物\n卵")]);
    let link = ui.dir.path().join("link");
    std::os::unix::fs::symlink(ui.notes(), &link).unwrap();
    ui.open(&link.join("2026-12-22 153045.md"));
    ui.typed("と牛乳");
    ui.open_dated();
    tap(&mut ui, "rename-dated");
    tap(&mut ui, "rename-all");
    ui.finish_dated();
    assert_eq!(ui.open_file(), ui.notes().join("買い物.md"));
    ui.retitle("献立");
    ui.leave_title();
    assert_eq!(ui.files_there(), ["t.md", "献立.md"]);
    assert_eq!((ui.read("献立.md").as_str(), &ui.rt.state.notice), ("# 献立\n卵と牛乳", &None));
}

/// まだファイルのない新しいメモは、使うつもりだった名前を取られたら、空いている名前にする。
#[test]
fn a_new_note_makes_way_for_a_renamed_one() {
    let mut ui = Ui::named("2026-12-22 153045.md", "# 無題 1\n卵");
    ui.write_notes(&[("2026-12-23 100000.md", "# 旅行")]);
    ui.command('n');
    let title = ui.text().to_owned();
    assert_eq!(title, "# 無題 2");
    ui.write_notes(&[("2026-12-24 100000.md", "# 無題 2\n前からある")]);
    ui.open_dated();
    tap(&mut ui, "rename-dated");
    tap(&mut ui, "rename-all");
    ui.finish_dated();
    assert_eq!(ui.files_there(), ["旅行.md", "無題 1.md", "無題 2.md"]);
    ui.key(Key::End);
    ui.key(Key::Enter);
    ui.typed("新しい");
    ui.wait(1.0);
    assert_eq!(ui.read("無題 2.md"), "# 無題 2\n前からある");
    assert!(ui.open_file() != ui.notes().join("無題 2.md"));
    assert!(fs::read_to_string(ui.open_file()).unwrap().contains("新しい"));
}

/// メモのフォルダを変えたら、前のフォルダの一覧は出さない。
#[test]
fn dated_names_follow_the_notes_folder() {
    let mut ui = Ui::with("a");
    ui.write_notes(&DATED);
    let other = ui.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("2026-12-25 100000.md"), "# 別").unwrap();
    ui.open_dated();
    tap(&mut ui, "rename-dated");
    ui.rt.update(|s, _| s.use_folder(&other));
    assert!(!has_in_settings(&mut ui, "rename-all"));
    ui.finish_dated();
    assert!(settings_text(&mut ui).contains("（1 件）"));
}

/// 長い一覧は、見えているあたりだけを作る。まとめて変えるのにかかる時間も出す。
#[test]
fn many_dated_notes_are_listed_and_renamed_at_once() {
    const COUNT: usize = 2000;
    let cloud = Cloud::new();
    let mut ui = Ui::connected("a", &cloud);
    let day = |n: usize| format!("2026-{:02}-{:02} {:06}.md", n / 200 + 1, n % 20 + 1, n % 200 / 20 * 5);
    for n in 0..COUNT {
        fs::write(ui.notes().join(day(n)), format!("# メモ {n:04}\n{}", "本文\n".repeat(50))).unwrap();
    }
    for n in 0..20 {
        let path = ui.notes().join(day(n * 100));
        ui.rt.update(|s, _| s.toggle_pin(&path));
    }
    let start = Instant::now();
    ui.open_dated();
    let looked = start.elapsed();
    tap(&mut ui, "rename-dated");
    let mut built = 0;
    in_settings(&mut ui, &mut |rt| {
        let is_row = |key: &str| key.starts_with("dated-row-");
        built = rt.elements().iter().filter(|e| e.key.as_deref().is_some_and(is_row)).count();
    });
    assert!((1..80).contains(&built), "{built}");
    let start = Instant::now();
    ui.rt.update(|s, _| s.rename_dated());
    let renamed = start.elapsed();
    println!("{COUNT} 件: 探す {looked:?}、名前を変える {renamed:?}");
    ui.finish_dated();
    assert_eq!(ui.names().len(), COUNT + 1);
    assert!(ui.names().iter().all(|name| !name.starts_with("2026")));
    assert!(ui.rt.state.pinned.iter().all(|(path, _)| path.is_file()) && ui.rt.state.pinned.len() == 20);
    let renames = fs::read_to_string(ui.dir.path().join("cfg/renames.txt")).unwrap();
    assert_eq!(renames.lines().count(), COUNT);
}

/// 取っておいた元の中身。置き場所がなければ None。
fn bases(ui: &Ui) -> Option<Vec<String>> {
    let files = fs::read_dir(ui.dir.path().join("cfg/bases")).ok()?;
    let mut texts: Vec<_> = files.map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect();
    texts.sort();
    Some(texts)
}

/// 打って、自動保存されるまで待つ。
fn type_and_save(ui: &mut Ui, text: &str) {
    ui.typed(text);
    ui.wait(0.4);
    assert_eq!(ui.on_disk(), ui.text());
}

/// 自動保存のたびには取らない。同期の後と、起動の後の、初めの 1 回だけ。
#[test]
fn the_text_before_the_first_edit_is_kept() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a\n", &cloud);
    assert_eq!(bases(&ui), None, "書き換えるまでは、何も置かない");
    for letter in ["b", "c", "d"] {
        type_and_save(&mut ui, letter);
    }
    assert_eq!(bases(&ui).unwrap(), ["a\n"]);
    ui.sync_now();
    for letter in ["e", "f"] {
        type_and_save(&mut ui, letter);
    }
    assert_eq!(bases(&ui).unwrap(), ["a\n", "a\nbcd"]);

    // 送り終える前に終了しても、サーバーと合わせた中身は残っている
    cloud.road().status = Some(0);
    let mut ui = ui.restart_with(&cloud);
    for letter in ["g", "h"] {
        type_and_save(&mut ui, letter);
    }
    assert_eq!(bases(&ui).unwrap(), ["a\n", "a\nbcd", "a\nbcdef"]);
}

/// どの保存の中身を送ったのかは、画面には分からない。
#[test]
fn every_save_during_a_sync_keeps_the_text_before_it() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    type_and_save(&mut ui, "b");
    cloud.shut(Some(Method::Put));
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    type_and_save(&mut ui, "c");
    type_and_save(&mut ui, "d");
    assert_eq!(bases(&ui).unwrap(), ["a", "ab", "abc"]);
    cloud.open();
    ui.finish_round();
    // 途中の保存で取っていても、終わった後の初めの保存では、また取る
    type_and_save(&mut ui, "e");
    type_and_save(&mut ui, "f");
    assert_eq!(bases(&ui).unwrap(), ["a", "ab", "abc", "abcd"]);
}

/// 同期の途中でつなぎ直しても、前の回が送った中身が残っている。
#[test]
fn a_save_while_connecting_again_keeps_the_text_before_it() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    type_and_save(&mut ui, "b");
    cloud.shut(Some(Method::Put));
    cloud.road().is_deaf = true;
    ui.rt.update(|s, _| s.sync_now());
    ui.poll();
    wait_for("要求", || cloud.road().is_waiting);
    ui.rt.update(|s, _| s.connect(account('b')));
    type_and_save(&mut ui, "c");
    cloud.open();
    ui.finish_round();
    assert_eq!(bases(&ui).unwrap(), ["a", "ab"], "同じフォルダにつなぎ直しても、消さない");
    type_and_save(&mut ui, "d");
    assert_eq!(bases(&ui).unwrap(), ["a", "ab", "abc"]);
}

#[test]
fn nothing_is_kept_without_sync() {
    let cloud = Cloud::new();
    let mut ui = Ui::unconnected("a", &cloud);
    type_and_save(&mut ui, "b");
    type_and_save(&mut ui, "c");
    assert_eq!(bases(&ui), None);
}

/// 同期しないファイルの中身を、設定フォルダに写さない。
#[test]
fn nothing_is_kept_of_a_file_that_is_not_synced() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let outside = ui.dir.path().join("outside.md");
    let other_kind = ui.notes().join("t.txt");
    for file in [outside, other_kind] {
        fs::write(&file, "x").unwrap();
        ui.rt.update(|s, _| s.open_path(&file));
        ui.typed("y");
        ui.wait(0.4);
        assert_eq!(fs::read_to_string(&file).unwrap(), "xy");
        assert_eq!(bases(&ui), None, "{file:?}");
    }
}

/// 取っておけなくても、まとめられずに控えになるだけ。
#[test]
fn a_note_is_saved_even_if_its_base_cannot_be() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    let blocker = ui.dir.path().join("cfg/bases");
    fs::write(&blocker, "x").unwrap();
    type_and_save(&mut ui, "b");
    type_and_save(&mut ui, "c");
    assert_eq!((ui.on_disk().as_str(), &ui.rt.state.notice), ("abc", &None));
    assert_eq!(fs::read_to_string(&blocker).unwrap(), "x");
    // 取れなかったことは覚えておき、置けるようになれば取る
    fs::remove_file(&blocker).unwrap();
    type_and_save(&mut ui, "d");
    assert_eq!(bases(&ui).unwrap(), ["abc"]);
}

#[test]
fn stopping_sync_removes_the_bases() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    type_and_save(&mut ui, "b");
    assert_eq!(bases(&ui).unwrap(), ["a"]);
    ui.rt.update(|s, _| s.disconnect());
    type_and_save(&mut ui, "c");
    ui.finish_round();
    type_and_save(&mut ui, "d");
    assert_eq!(bases(&ui), None);
}

/// 前のフォルダのメモの中身は、もう使わない。
#[test]
fn connecting_another_folder_removes_the_bases() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a", &cloud);
    type_and_save(&mut ui, "b");
    assert_eq!(bases(&ui).unwrap(), ["a"]);
    let other = ui.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    ui.rt.update(|s, _| s.use_folder(&other));
    ui.poll();
    ui.finish_round();
    assert_eq!(ui.phase(), &Phase::Stopped(Stopped::FolderChanged));
    ui.rt.update(|s, _| s.connect(account('a')));
    ui.finish_round();
    assert_eq!((ui.phase(), bases(&ui)), (&Phase::Ready, None));
}

/// まとめる前にディスクにあったものも、次に同期がまとめるときの元になる。
#[test]
fn the_text_before_a_merge_is_kept() {
    let cloud = Cloud::new();
    let mut ui = Ui::synced("a\nb\n", &cloud);
    ui.typed("c");
    ui.outside("A\nb\n");
    ui.rt.state.check_disk();
    assert_eq!((ui.on_disk().as_str(), &ui.rt.state.notice), ("A\nb\nc", &None));
    assert_eq!(bases(&ui).unwrap(), ["A\nb\n"]);
}
