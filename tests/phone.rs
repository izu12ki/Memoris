//! スマホの配置を、窓を出さずに確かめる。
use memoris::app::{self, Notice, State};
use rune::{Env, Ime, Key, KeyEvent, Mods, Runtime};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

/// ステータスバーと、下の帯の高さ。
const BARS: [f32; 4] = [32.0, 0.0, 24.0, 0.0];

struct Phone {
    rt: Runtime<State>,
    dir: TempDir,
}

impl Phone {
    /// 設定もメモもない、初めての起動。
    fn start() -> Phone {
        Phone::start_in(tempfile::tempdir().unwrap())
    }
    fn start_in(dir: TempDir) -> Phone {
        Phone::sized(dir, (412.0, 915.0))
    }
    fn sized(dir: TempDir, size: (f32, f32)) -> Phone {
        let (config, folder) = (dir.path().join("cfg"), dir.path().join("memo"));
        let state = State::start_phone(config, folder, &["ja-JP".to_owned()]);
        let mut rt = app::app(state).headless_runtime(size, Env::new(false, 2.0));
        rt.verify_memos(rune::memo::MemoVerifyMode::STRICT);
        rt.set_safe_area(BARS);
        rt.frame(0.0);
        Phone { rt, dir }
    }

    fn state(&self) -> &State {
        &self.rt.state
    }
    fn folder(&self) -> PathBuf {
        self.dir.path().join("memo")
    }
    fn text(&self) -> &str {
        &self.rt.state.edit.text
    }
    fn has(&self, key: &str) -> bool {
        self.rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key))
    }
    fn typed(&mut self, s: &str) {
        self.rt.ime(Ime::Commit(s.into()));
        self.rt.frame(0.0);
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
    fn rect(&self, key: &str) -> [f32; 4] {
        let found = self.rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("{key} がない")).rect
    }
    /// 上端と下端。
    fn span(&self, key: &str) -> (f32, f32) {
        let r = self.rect(key);
        (r[1], r[1] + r[3])
    }
    fn tap(&mut self, key: &str) {
        let r = self.rect(key);
        self.rt.pointer_move(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        self.rt.pointer_down(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        self.rt.pointer_up(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        self.wait(0.5);
    }
    /// 戻るボタン。アプリの中で使ったら true。
    fn back(&mut self) -> bool {
        self.rt.core_mut().take_key_consumed();
        self.rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
        self.wait(0.5);
        self.rt.core_mut().take_key_consumed()
    }
    fn wait(&mut self, seconds: f64) {
        for _ in 0..(seconds / 0.05).ceil() as usize {
            self.rt.frame(0.05);
        }
    }
    /// 今日のノートのほかに、`ほか.md` が一覧にある。
    fn with_another() -> Phone {
        let mut phone = Phone::start();
        let other = phone.folder().join("ほか.md");
        fs::write(&other, "ほか\n\n本文").unwrap();
        phone.rt.update(|s, _| s.open_path(&other));
        phone.rt.update(|s, _| s.open_today(jiff::ZonedDateTime::now().date()));
        phone.typed("今日");
        phone.wait(1.0);
        phone
    }
    /// 一覧の中で、`title` のメモを押すところ。
    fn row_of(&self, title: &str) -> String {
        let n = self.state().titles.iter().position(|(_, t)| t == title);
        format!("recent-{}", n.unwrap_or_else(|| panic!("{title} がない: {:?}", self.state().titles)))
    }
}

/// 押せるところの高さの下限。
const FINGER: f32 = 44.0;

#[test]
fn starts_at_the_end_of_todays_note() {
    let mut phone = Phone::start();
    let path = &phone.state().doc.as_ref().unwrap().path;
    assert!(path.starts_with(phone.folder().join("daily")), "{path:?}");
    assert_eq!(phone.state().edit.focus, phone.text().len());
    assert!(phone.state().edit.focused);
    assert!(!phone.has("use-default") && phone.has("editor"));
    phone.typed("あ");
    assert!(phone.text().ends_with("\n\nあ"), "{:?}", phone.text());
}

/// 前に開いていたメモより、今日のノートを先にする。
#[test]
fn starts_in_todays_note_even_after_another_note() {
    let mut phone = Phone::start();
    let other = phone.folder().join("ほか.md");
    fs::write(&other, "ほか").unwrap();
    phone.rt.update(|s, _| s.open_path(&other));
    assert_eq!(phone.text(), "ほか");
    let Phone { rt, dir } = phone;
    drop(rt);
    let phone = Phone::start_in(dir);
    assert!(phone.state().doc.as_ref().unwrap().path.starts_with(phone.folder().join("daily")));
}

/// 設定のファイルにほかの場所が書いてあっても、決まった場所を使う。書き換えもしない。
#[test]
fn the_folder_in_the_settings_file_is_not_used() {
    let dir = tempfile::tempdir().unwrap();
    let (other, file) = (dir.path().join("other"), dir.path().join("cfg/config.toml"));
    fs::create_dir(&other).unwrap();
    fs::create_dir(dir.path().join("cfg")).unwrap();
    let config = format!("folder = {:?}\n", other.to_str().unwrap());
    fs::write(&file, &config).unwrap();
    let phone = Phone::start_in(dir);
    assert_eq!(phone.state().config.folder, Some(phone.folder()));
    assert_eq!(fs::read_dir(other).unwrap().count(), 0);
    assert_eq!(fs::read_to_string(file).unwrap(), config);
}

/// 更新の確認は、通信のしかたが違うので、まだしない。
#[test]
fn updates_are_not_looked_for() {
    assert!(!Phone::start().state().config.check_updates);
}

#[test]
fn a_folder_that_cannot_be_made_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("memo"), "ファイル").unwrap();
    let phone = Phone::start_in(dir);
    assert_eq!(phone.state().notice, Some(Notice::FolderMissing(phone.folder())));
    assert!(phone.state().doc.is_none());
}

#[test]
fn the_list_and_the_note_take_turns() {
    let mut phone = Phone::with_another();
    assert!(phone.has("editor") && !phone.has("side"));
    phone.tap("toggle-sidebar");
    assert_eq!(phone.rect("side")[2], 412.0);
    assert!(!phone.has("editor"));
    phone.tap(&phone.row_of("ほか"));
    assert!(phone.has("editor") && !phone.has("side"));
    assert_eq!(phone.text(), "ほか\n\n本文");
}

/// 開いているメモを一覧で押しても、本文に戻る。
#[test]
fn the_open_note_can_be_chosen_from_the_list() {
    let mut phone = Phone::with_another();
    let text = phone.text().to_owned();
    phone.tap("toggle-sidebar");
    phone.tap("recent-0");
    assert!(phone.has("editor") && !phone.has("side"));
    assert_eq!(phone.text(), text);
}

/// 一覧で起きたことも、一覧を閉じなくても分かる。
#[test]
fn a_note_that_cannot_be_opened_is_reported_on_the_list() {
    let mut phone = Phone::with_another();
    fs::write(phone.folder().join("ほか.md"), [0xff, 0xfe, 0x41]).unwrap();
    phone.tap("toggle-sidebar");
    phone.tap(&phone.row_of("ほか"));
    assert_eq!(phone.state().notice, Some(Notice::NotUtf8));
    assert!(phone.has("side") && phone.has("notice"));
}

/// PC の版と設定のフォルダを共有しなくても、開いたままの一覧から始めない。
#[test]
fn the_list_is_closed_when_starting_again() {
    let mut phone = Phone::start();
    phone.tap("toggle-sidebar");
    let Phone { rt, dir } = phone;
    drop(rt);
    assert!(!dir.path().join("cfg/sidebar-closed").exists());
    assert!(!Phone::start_in(dir).has("side"));
}

#[test]
fn the_keyboard_comes_up_only_to_write() {
    let mut phone = Phone::with_another();
    let writes = |phone: &Phone| phone.state().edit.focused;
    assert!(writes(&phone));
    phone.tap("toggle-sidebar");
    assert!(!writes(&phone), "一覧");
    phone.tap(&phone.row_of("ほか"));
    assert!(!writes(&phone), "ほかのメモ");
    phone.tap("shortcuts");
    phone.back();
    assert!(!writes(&phone), "小窓を閉じた後");
    phone.tap("editor");
    assert!(writes(&phone), "本文を押した");
    for key in ["new", "today"] {
        phone.tap("toggle-sidebar");
        phone.tap(key);
        assert!(writes(&phone), "{key}");
    }
}

/// 検索で見つけた場所は、印を付けて見せるだけにする。
#[test]
fn a_search_result_is_shown_without_the_keyboard() {
    for (text, word) in [("ほか\n\n探す言葉", "探す"), ("ほか\n\n| a | b |\n| - | - |\n| 探す | c |", "探す")]
    {
        let mut phone = Phone::with_another();
        fs::write(phone.folder().join("ほか.md"), text).unwrap();
        phone.tap("toggle-sidebar");
        phone.tap("search");
        phone.typed(word);
        for _ in 0..100 {
            if phone.has("hit-0") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            phone.wait(0.05);
        }
        assert!(phone.rect("hit-0")[3] >= FINGER);
        phone.tap("hit-0");
        assert!(phone.has("page") && !phone.has("side"));
        let state = phone.state();
        assert_eq!(state.edit.text, text);
        assert!(!state.edit.focused, "{text}");
        assert!(!phone.rt.has_focus(), "{text}");
        // 一覧に戻れば、結果が残っている。戻るボタンは、検索、一覧の順に閉じる。
        phone.tap("toggle-sidebar");
        assert!(phone.has("hit-0"));
        assert!(phone.back() && phone.has("side") && !phone.has("hits"));
        assert!(phone.back() && !phone.has("side"));
        assert!(!phone.back());
    }
}

#[test]
fn everything_to_press_is_tall_enough() {
    let mut phone = Phone::with_another();
    let check = |phone: &Phone, keys: &[&str]| {
        for key in keys {
            let r = phone.rect(key);
            assert!(r[3] >= FINGER, "{key} {r:?}");
        }
    };
    check(&phone, &["toggle-sidebar", "shortcuts"]);
    phone.rt.update(|s, _| s.notice = Some(Notice::Deleted));
    phone.rt.frame(0.0);
    check(&phone, &["notice-close"]);
    phone.tap("toggle-sidebar");
    let keys = ["toggle-sidebar", "today", "new", "open", "settings", "recent-0", "pin-recent-0"];
    check(&phone, &keys);
    let pin = phone.rect("pin-recent-0");
    assert!(pin[2] >= FINGER && pin[0] + pin[2] <= 412.0 && pin[0] > 300.0, "{pin:?}");
    phone.tap("pin-recent-0");
    assert_eq!(phone.state().pinned.len(), 1);
    assert!(phone.has("side"));
    phone.tap("open");
    check(&phone, &["switcher-0"]);
}

#[test]
fn nothing_hides_under_the_system_bars_or_the_keyboard() {
    let mut phone = Phone::start();
    let bottom = |phone: &Phone| phone.span("shortcuts").1;
    assert!(phone.span("toggle-sidebar").0 >= BARS[0]);
    assert!(bottom(&phone) <= 915.0 - BARS[2] && bottom(&phone) > 850.0);
    phone.rt.set_keyboard_inset(300.0);
    phone.wait(0.5);
    // キーボードの高さには、下の帯も入っている。
    assert!(bottom(&phone) <= 615.0 && bottom(&phone) > 600.0, "{}", bottom(&phone));
    phone.tap("shortcuts");
    let card = phone.rect("shortcuts-card");
    assert!(card[0] >= 0.0 && card[0] + card[2] <= 412.0, "{card:?}");
    assert!(card[1] >= BARS[0] && card[1] + card[3] <= 615.0, "{card:?}");
    phone.back();
    phone.rt.set_keyboard_inset(0.0);
    phone.wait(0.5);
    phone.tap("toggle-sidebar");
    assert!(phone.span("toggle-sidebar").0 >= BARS[0]);
    assert!(phone.span("settings").1 <= 915.0 - BARS[2]);
}

/// 横に向けてキーボードを出しても、書いている行が見える。
#[test]
fn a_low_screen_still_shows_the_line_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut phone = Phone::sized(dir, (915.0, 412.0));
    phone.typed(&"長いノート\n".repeat(60));
    phone.rt.set_keyboard_inset(220.0);
    phone.wait(1.0);
    let (page, editor) = (phone.span("page"), phone.span("editor"));
    assert!(page.1 - page.0 >= 27.0, "{page:?}");
    assert!(editor.1 <= page.1 + 1.0 && editor.1 - 20.0 >= page.0, "{page:?} {editor:?}");
}

#[test]
fn back_closes_what_is_open_one_at_a_time() {
    let mut phone = Phone::start();
    phone.tap("toggle-sidebar");
    phone.tap("open");
    assert!(phone.has("switcher-card") && phone.has("side"));
    assert!(phone.back() && !phone.has("switcher-card") && phone.has("side"));
    assert!(phone.back() && !phone.has("side") && phone.has("editor"));
    assert!(!phone.back(), "アプリを離れる");
}

#[test]
fn pc_only_things_are_not_shown() {
    let mut phone = Phone::with_another();
    phone.tap("toggle-sidebar");
    assert!(phone.has("today") && !phone.has("folder"));
    let shown = phone.shown();
    assert!(!shown.contains('⌘') && !shown.contains("Ctrl"), "{shown}");
    for key in ["side-title-bar", "recent-0"] {
        let r = phone.rect(key);
        phone.rt.secondary_down(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        phone.rt.secondary_up(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        phone.rt.frame(0.0);
        assert!(phone.rt.popup_menu().is_none(), "{key}");
    }
}

#[test]
fn help_shows_how_to_write() {
    let mut phone = Phone::start();
    phone.tap("shortcuts");
    let (shown, words) = (phone.shown(), phone.state().words());
    for (mark, meaning) in words.writing_list {
        assert!(shown.contains(mark) && shown.contains(meaning), "{mark} {shown}");
    }
    assert!(shown.contains(words.writing) && !shown.contains(words.shortcuts));
    assert!(!shown.contains(words.shortcut_list[0].0));
}

/// 今日のノートを読めなくても、書けるようにして、理由も知らせる。
#[test]
fn a_broken_note_for_today_does_not_leave_a_blank_screen() {
    let dir = tempfile::tempdir().unwrap();
    let day = dir.path().join("memo/daily").join(format!("{}.md", jiff::ZonedDateTime::now().date()));
    fs::create_dir_all(day.parent().unwrap()).unwrap();
    fs::write(&day, [0xff, 0xfe, 0x41]).unwrap();
    let phone = Phone::start_in(dir);
    assert!(phone.has("editor") && phone.has("notice"));
    assert_eq!(phone.state().notice, Some(Notice::NotUtf8));
    assert_eq!(fs::read(day).unwrap(), [0xff, 0xfe, 0x41]);
}
