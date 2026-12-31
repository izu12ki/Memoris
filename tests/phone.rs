//! スマホの配置を、窓を出さずに確かめる。
use memoris::app::phone::{Place, STAYS};
use memoris::app::sync::{Keys, Outside, Phase};
use memoris::app::{self, Notice, State, Status};
use memoris::store::Config;
use memoris::sync::fake::FakeServer;
use memoris::sync::{Account, Cancel, Offline, Remote, Request, Response, Stopped, Transport, Upload};
use rune::{App, AppSpec, BackGestureEvent, Env, Ime, Key, KeyEvent, Mods, Runtime};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use std::{fs, io};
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
    fn path(&self, key: &str) -> String {
        let found = self.rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
        found.unwrap_or_else(|| panic!("{key} がない")).path.to_string()
    }
    fn is_focused(&self, key: &str) -> bool {
        self.rt.elements().iter().any(|e| e.focused && e.key.as_deref() == Some(key))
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
    /// 別のスレッドの答えで `key` が出るまで待つ。
    fn wait_for(&mut self, key: &str) {
        for _ in 0..500 {
            if self.has(key) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
            self.wait(0.05);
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
        phone.wait_for("hit-0");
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
    phone.rt.update(|s, _| s.notice = Some(Notice::ImageFailed("テスト".into())));
    phone.rt.frame(0.0);
    check(&phone, &["notice-close"]);
    phone.tap("notice-close");
    phone.tap("toggle-sidebar");
    let keys = ["toggle-sidebar", "today", "new", "open", "settings", "recent-0", "pin-recent-0"];
    check(&phone, &keys);
    let pin = phone.rect("pin-recent-0");
    assert!(pin[2] >= FINGER && pin[0] + pin[2] <= 412.0 && pin[0] > 300.0, "{pin:?}");
    phone.tap("pin-recent-0");
    assert_eq!(phone.state().pinned.len(), 1);
    assert!(phone.has("side"));
    phone.tap("open");
    phone.wait_for("switcher-0");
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

/// 横に向けてキーボードを出しても、書いている行が見える。知らせが出ていても同じ。
#[test]
fn a_low_screen_still_shows_the_line_being_written() {
    for (size, keyboard) in [((915.0, 412.0), 220.0), ((915.0, 412.0), 280.0), ((800.0, 360.0), 230.0)] {
        for has_notice in [false, true] {
            let mut phone = Phone::sized(tempfile::tempdir().unwrap(), size);
            phone.typed(&"長いノート\n".repeat(60));
            phone.rt.update(|s, _| {
                s.notice = has_notice.then(|| Notice::ImageFailed("とても長い理由".repeat(30)))
            });
            phone.rt.set_keyboard_inset(keyboard);
            phone.wait(1.0);
            let (page, editor) = (phone.span("page"), phone.span("editor"));
            let at = format!("{size:?} {keyboard} {page:?} {editor:?}");
            assert!(
                page.0 >= BARS[0] && page.1 <= size.1 - keyboard + 0.5 && page.1 - page.0 >= 27.0,
                "{at}"
            );
            assert!(editor.1 <= page.1 + 1.0 && editor.1 - 20.0 >= page.0, "{at}");
            assert_eq!(phone.has("notice"), has_notice, "{at}");
            assert!(phone.is_focused("editor"), "{at}");
            phone.typed("続き");
            assert!(phone.text().ends_with("続き"), "{at}");
            let path = phone.path("editor");
            phone.rt.set_keyboard_inset(0.0);
            phone.wait(0.5);
            assert_eq!(phone.path("editor"), path, "入力欄が作り直されると、閉じたキーボードがまた出る");
            assert!(phone.has("toggle-sidebar") && phone.has("status"), "キーボードを閉じたら戻る: {at}");
        }
    }
}

/// 書いている途中で知らせが出ても、入力欄は作り直さない。
#[test]
fn a_notice_does_not_disturb_writing() {
    let mut phone = Phone::start();
    let path = phone.path("editor");
    phone.rt.update(|s, _| s.notice = Some(Notice::ImageFailed("x".to_owned())));
    phone.wait(0.5);
    assert!(phone.has("notice") && phone.is_focused("editor"));
    assert_eq!(phone.path("editor"), path);
}

/// 画面を分けて低くなっただけなら、一覧を開けるようにしておく。
#[test]
fn a_low_window_without_the_keyboard_keeps_its_buttons() {
    let phone = Phone::sized(tempfile::tempdir().unwrap(), (412.0, 220.0));
    assert!(phone.has("toggle-sidebar") && phone.has("status"));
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

/// Android 13 からは、閉じるものがあると先に知らせておかないと、戻るボタンがアプリに届かない。
#[test]
fn android_is_told_that_the_list_can_be_closed() {
    let mut phone = Phone::start();
    let back = |phone: &mut Phone| {
        let used = phone.rt.back_gesture(BackGestureEvent::Committed);
        phone.wait(0.5);
        used
    };
    assert!(!back(&mut phone));
    phone.tap("toggle-sidebar");
    assert!(back(&mut phone) && !phone.has("side"));
    assert!(!back(&mut phone));
    phone.rt.update(|s, _| s.start_within());
    phone.wait(0.1);
    assert!(back(&mut phone) && !phone.has("find-bar"));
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

const SECOND: Duration = Duration::from_secs(1);

impl Phone {
    /// `ほか.md` を `text` にして開き、`caret` から書いている。
    fn writing(text: &str, caret: usize) -> Phone {
        let mut phone = Phone::start();
        let other = phone.other();
        fs::write(&other, text).unwrap();
        phone.rt.update(|s, _| {
            s.open_path(&other);
            s.edit.set_caret(caret);
            s.edit.focused = true;
        });
        phone.wait(0.1);
        phone
    }
    fn other(&self) -> PathBuf {
        self.folder().join("ほか.md")
    }
    fn open_file(&self) -> &Path {
        &self.state().doc.as_ref().unwrap().path
    }
    fn leave(&mut self, now: SystemTime) {
        self.rt.update(|s, _| s.left(now));
        self.rt.frame(0.0);
    }
    fn come_back(&mut self, now: SystemTime) {
        self.rt.update(|s, _| s.came_back(now));
        self.rt.frame(0.0);
    }
    /// Android がアプリを終わらせた後に、もう一度開く。
    fn killed(self) -> Phone {
        let Phone { rt, dir } = self;
        drop(rt);
        Phone::start_in(dir)
    }
    /// 今日のノートの末尾から書ける。
    fn is_at_the_end_of_today(&self) -> bool {
        let today = format!("{}.md", jiff::ZonedDateTime::now().date());
        let edit = &self.state().edit;
        self.open_file() == self.folder().join("daily").join(today)
            && edit.range() == (edit.text.len(), edit.text.len())
            && edit.focused
    }
}

#[test]
fn a_short_break_keeps_the_place() {
    for away in [SECOND, STAYS - SECOND, STAYS] {
        let mut phone = Phone::writing("ほか\n\n本文", 8);
        let now = SystemTime::now();
        phone.leave(now);
        phone.come_back(now + away);
        assert_eq!(phone.open_file(), phone.other(), "{away:?}");
        assert_eq!((phone.state().edit.focus, phone.state().edit.focused), (8, true));
    }
}

#[test]
fn a_long_break_starts_todays_note() {
    let mut phone = Phone::writing("ほか\n\n本文", 14);
    phone.typed("の続き");
    phone.tap("toggle-sidebar");
    let now = SystemTime::now();
    phone.leave(now);
    phone.come_back(now + STAYS + SECOND);
    assert!(phone.is_at_the_end_of_today() && phone.has("editor"));
    assert_eq!(fs::read_to_string(phone.other()).unwrap(), "ほか\n\n本文の続き");
}

/// 今日のノートを途中まで読んでいても、戻ったら末尾から書ける。小窓も閉じる。
#[test]
fn a_long_break_in_todays_note_goes_to_its_end() {
    let mut phone = Phone::start();
    phone.typed("今日のこと");
    phone.rt.update(|s, _| s.edit.set_caret(2));
    phone.tap("shortcuts");
    let now = SystemTime::now();
    phone.leave(now);
    phone.come_back(now + STAYS + SECOND);
    assert!(phone.is_at_the_end_of_today() && !phone.has("shortcuts-card"));
    assert!(phone.text().ends_with("今日のこと"));
}

#[test]
fn the_place_survives_the_app_being_ended() {
    let mut phone = Phone::writing("ほか\n\n本文", 8);
    phone.leave(SystemTime::now());
    let mut phone = phone.killed();
    assert_eq!(phone.open_file(), phone.other());
    assert_eq!((phone.state().edit.focus, phone.state().edit.focused), (8, true));
    // 読んでいただけなら、キーボードは出さない。
    phone.rt.update(|s, _| s.edit.focused = false);
    phone.leave(SystemTime::now());
    let phone = phone.killed();
    assert_eq!(phone.open_file(), phone.other());
    assert!(!phone.state().edit.focused);
}

/// 表のセルに書いていたなら、同じセルから書ける。
#[test]
fn the_place_in_a_table_survives_too() {
    let text = "ほか\n\n| a | b |\n| - | - |\n| c | 本文 |\n";
    let mut phone = Phone::writing(text, 0);
    phone.rt.update(|s, _| {
        s.edit.set_caret(text.find("本文").unwrap());
        s.enter_table_at_caret();
    });
    phone.wait(0.1);
    phone.leave(SystemTime::now());
    let mut phone = phone.killed();
    phone.wait(0.1);
    phone.typed("★");
    assert!(phone.text().contains("| c | ★本文 |"), "{}", phone.text());
}

#[test]
fn a_new_day_starts_a_new_note() {
    let mut phone = Phone::start();
    let yesterday = phone.folder().join("daily/2001-01-01.md");
    fs::write(&yesterday, "# 2001-01-01\n\n昨日").unwrap();
    phone.rt.update(|s, _| s.open_path(&yesterday));
    phone.leave(SystemTime::now() - STAYS - SECOND);
    assert!(phone.killed().is_at_the_end_of_today());
}

#[test]
fn a_bad_place_is_ignored() {
    let now = SystemTime::now();
    let place =
        |phone: &Phone, at, note: &str| Place { at, note: phone.folder().join(note), caret: 0, writes: true };
    for (name, bytes) in [("空", &b""[..]), ("途中まで", b"12"), ("文字でない", &[0xff, 0xfe])] {
        let phone = Phone::writing("ほか", 0);
        fs::write(phone.dir.path().join("cfg/place"), bytes).unwrap();
        assert!(phone.killed().is_at_the_end_of_today(), "{name}");
    }
    for (at, note) in
        [(now, "ない.md"), (now + Duration::from_secs(3600), "ほか.md"), (now, "../外.md"), (now, ".")]
    {
        let phone = Phone::writing("ほか", 0);
        fs::write(phone.dir.path().join("外.md"), "外").unwrap();
        place(&phone, at, note).save(&phone.dir.path().join("cfg/place")).unwrap();
        let phone = phone.killed();
        assert!(phone.is_at_the_end_of_today(), "{note}");
        assert_eq!(phone.state().notice, None, "{note}");
    }
}

#[test]
fn a_caret_past_the_end_goes_to_the_end() {
    for (caret, want) in [(100, 14), (9, 8)] {
        let phone = Phone::writing("ほか\n\n本文", 0);
        let place = Place { at: SystemTime::now(), note: phone.other(), caret, writes: true };
        place.save(&phone.dir.path().join("cfg/place")).unwrap();
        let phone = phone.killed();
        assert_eq!(phone.open_file(), phone.other());
        assert_eq!(phone.state().edit.focus, want, "{caret}");
    }
}

#[test]
fn text_being_converted_is_saved_when_leaving() {
    let mut phone = Phone::writing("ほか\n\n本文", 14);
    phone.rt.ime(Ime::Preedit("へんかん".into(), Some((12, 12)), vec![]));
    phone.rt.frame(0.0);
    phone.leave(SystemTime::now());
    assert_eq!(fs::read_to_string(phone.other()).unwrap(), "ほか\n\n本文へんかん");
    // 変換を終わらせる知らせが後から来ても、二重にならない。
    phone.rt.ime(Ime::Preedit(String::new(), None, vec![]));
    phone.wait(1.0);
    phone.leave(SystemTime::now());
    assert_eq!(fs::read_to_string(phone.other()).unwrap(), "ほか\n\n本文へんかん");
}

#[test]
fn converting_text_is_not_interrupted() {
    let mut phone = Phone::writing("ほか\n\n本文", 14);
    let now = SystemTime::now();
    phone.leave(now);
    phone.rt.ime(Ime::Preedit("へん".into(), Some((6, 6)), vec![]));
    phone.rt.frame(0.0);
    phone.come_back(now + STAYS + SECOND);
    assert_eq!(phone.open_file(), phone.other());
    assert!(phone.state().edit.is_composing());
}

/// 設定は本文に重なるページなので、開いている間は、アプリを離れたことにしない。
#[test]
fn the_settings_page_is_not_leaving() {
    let mut phone = Phone::writing("ほか\n\n本文", 8);
    let now = SystemTime::now();
    phone.rt.update(|s, tx| s.open_settings(tx));
    phone.rt.frame(0.0);
    phone.leave(now);
    phone.rt.request_close_window("settings");
    phone.rt.frame(0.0);
    phone.come_back(now + STAYS + SECOND);
    assert_eq!(phone.open_file(), phone.other());
}

/// 保存できないメモからは移らない。書いていた場所も変えない。
#[cfg(unix)]
#[test]
fn a_note_that_cannot_be_saved_is_not_left() {
    let mut phone = Phone::writing("ほか\n\n本文", 8);
    phone.typed("★");
    fs::remove_file(phone.other()).unwrap();
    let mode = |phone: &Phone, mode| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(phone.folder(), fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(&phone, 0o500);
    let now = SystemTime::now();
    phone.leave(now);
    phone.come_back(now + STAYS + SECOND);
    mode(&phone, 0o700);
    assert_eq!(phone.text(), "ほか\n\n★本文");
    assert_eq!(phone.state().edit.focus, 11);
    assert!(matches!(phone.state().notice, Some(Notice::SaveFailed(_))));
}

/// 今日のノートが表で終わっていても、戻っただけでは書き換えない。
#[test]
fn coming_back_does_not_change_a_note_that_ends_with_a_table() {
    let mut phone = Phone::start();
    let text = "# 今日\n\n| a | b |\n| - | - |\n| c | d |";
    let today = phone.open_file().to_owned();
    fs::write(&today, text).unwrap();
    phone.wait(0.1);
    let now = SystemTime::now();
    phone.leave(now);
    phone.rt.update(|s, _| s.open_path(&today));
    phone.come_back(now + STAYS + SECOND);
    phone.wait(1.0);
    phone.leave(now);
    assert_eq!(fs::read_to_string(today).unwrap(), text);
}

/// 設定のページだけを、同じ状態で動かす。
fn settings(width: f32) -> Phone {
    let dir = tempfile::tempdir().unwrap();
    let state = State::start_phone(dir.path().join("cfg"), dir.path().join("memo"), &["ja-JP".to_owned()]);
    let size = (width, 780.0);
    let spec = AppSpec::new("settings", size, || unreachable!(), app::settings::view);
    let mut rt = App::new(spec).init(move || state).headless_runtime(size, Env::new(false, 2.0));
    rt.set_safe_area(BARS);
    rt.frame(0.0);
    Phone { rt, dir }
}

const LANGS: [&str; 9] = ["en", "ja", "zh-Hans", "zh-Hant", "ko", "es", "fr", "de", "pt-BR"];
const TABS: [&str; 4] = ["tab-general", "tab-appearance", "tab-editor", "tab-sync"];

impl Phone {
    /// 中心から `dx`、`dy` ずれたところを押す。
    fn tap_near(&mut self, key: &str, dx: f32, dy: f32) {
        let r = self.rect(key);
        let (x, y) = (r[0] + r[2] / 2.0 + dx, r[1] + r[3] / 2.0 + dy);
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.wait(0.3);
    }
    fn saved(&self) -> Config {
        Config::load(&self.dir.path().join("cfg/config.toml")).unwrap()
    }
    /// 今日のノートのフォルダの名前を、`name` に打ち直して確定する。
    fn name_daily(&mut self, name: &str) {
        self.tap("daily-folder");
        self.rt.key(KeyEvent { key: Key::Command('a'), mods: Mods { cmd: true, ..Mods::default() } });
        if name.is_empty() {
            self.rt.key(KeyEvent { key: Key::Backspace, mods: Mods::default() });
        } else {
            self.typed(name);
        }
        self.rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
        self.wait(0.1);
    }
}

#[test]
fn settings_fit_a_phone() {
    for lang in LANGS {
        let mut phone = settings(360.0);
        phone.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(lang.to_owned())));
        phone.wait(0.1);
        let tops = TABS.map(|tab| phone.rect(tab)[1]);
        // 1 行に入らない言葉でも、2 行まで
        assert!(tops[0] >= BARS[0] && tops[3] <= tops[0] + 50.0, "{lang} {tops:?}");
        for tab in TABS {
            phone.tap(tab);
            for e in phone.rt.elements() {
                let [x, y, w, h] = e.rect;
                assert!(x >= 0.0 && x + w <= 360.5, "{lang} {tab} {:?} {:?} {:?}", e.key, e.text, e.rect);
                let is_button = e.role == "button" && e.key.is_some();
                assert!(!is_button || h >= FINGER, "{lang} {tab} {:?} {h} {y}", e.key);
            }
        }
    }
}

/// 小さく見える部品も、指の幅で押せる。
#[test]
fn small_settings_can_be_pressed_with_a_finger() {
    let mut phone = settings(360.0);
    phone.tap("tab-editor");
    let before = phone.state().config.spellcheck;
    phone.tap_near("spellcheck", 0.0, 20.0);
    assert_ne!(phone.state().config.spellcheck, before);
    phone.tap_near("spellcheck", 0.0, -20.0);
    assert_eq!(phone.state().config.spellcheck, before);
    phone.tap("tab-appearance");
    phone.tap_near("accent-2", 0.0, 20.0);
    assert_eq!(phone.state().config.accent, 2);
}

#[test]
fn settings_show_only_what_works_on_a_phone() {
    let mut phone = settings(412.0);
    let mut seen = vec![];
    let mut shown = String::new();
    for tab in TABS {
        phone.tap(tab);
        seen.extend(phone.rt.elements().into_iter().filter_map(|e| e.key.map(|key| key.to_string())));
        shown += &phone.shown();
    }
    let has = |key: &str| seen.iter().any(|k| k == key);
    for key in
        ["language", "daily-folder", "appearance", "accent-0", "font-size", "spellcheck", "settings-back"]
    {
        assert!(has(key), "{key} がない");
    }
    for key in [
        "change-folder",
        "open-file",
        "install",
        "text-font",
        "mono-font",
        "interface-font",
        "indent-with-tabs",
        "indent-width",
    ] {
        assert!(!has(key), "{key} がある");
    }
    assert!(shown.contains(env!("CARGO_PKG_VERSION")));
}

/// 新しい版があるときの、設定のページ。ダウンロードのページを開くだけで、自分では入れ替えない。
#[test]
fn a_new_version_leads_to_the_download_page() {
    for lang in LANGS {
        let mut phone = settings(360.0);
        phone.rt.update(|s, tx| {
            s.configure(tx, |c| c.language = Some(lang.to_owned()));
            s.updates.repository = "https://example.invalid/r".into();
            s.updates.status = Status::Found("10.20.30".into());
        });
        phone.wait(0.5);
        let w = phone.state().words();
        let shown = phone.shown();
        assert!(shown.contains("10.20.30") && shown.contains(w.download), "{lang}: {shown}");
        assert!(!phone.has("install"));
        for key in ["check-now", "releases", "check-updates"] {
            let [x, _, width, height] = phone.rect(key);
            assert!(x >= 0.0 && x + width <= 360.5, "{lang} {key}");
            assert!(key == "check-updates" || height >= FINGER, "{lang} {key} {height}");
        }
    }
}

#[test]
fn the_check_for_updates_can_be_turned_off() {
    let mut phone = settings(412.0);
    phone.rt.update(|s, _| s.updates.repository = "https://example.invalid/r".into());
    phone.wait(0.1);
    assert!(phone.state().config.check_updates);
    phone.tap("check-updates");
    assert!(!phone.saved().check_updates);
}

/// 一覧の知らせから、設定の「一般」に移る。
#[test]
fn the_list_tells_about_a_new_version() {
    let mut phone = Phone::start();
    phone.rt.update(|s, _| s.updates.status = Status::Found("10.20.30".into()));
    phone.tap("toggle-sidebar");
    assert!(phone.shown().contains("10.20.30"));
    assert!(phone.rect("update")[3] >= FINGER);
    phone.tap("update");
    let mut is_open = false;
    phone.rt.with_window("settings", |_: &mut Runtime<State>| is_open = true);
    assert!(is_open);
}

#[test]
fn the_daily_folder_can_be_changed() {
    let mut phone = settings(412.0);
    let before = phone.open_file().to_owned();
    phone.name_daily("日記");
    assert_eq!(phone.saved().daily, "日記");
    let today = jiff::ZonedDateTime::now().date();
    phone.rt.update(|s, _| s.open_today(today));
    assert_eq!(phone.open_file(), phone.folder().join(format!("日記/{today}.md")));
    assert!(before.is_file() && before.starts_with(phone.folder().join("daily")));
}

/// Enter を押さずに欄を離れても、確定する。
#[test]
fn leaving_the_field_sets_the_daily_folder() {
    let mut phone = settings(412.0);
    phone.tap("daily-folder");
    phone.typed("2");
    assert_eq!(phone.state().config.daily, "daily");
    phone.tap("tab-editor");
    assert_eq!(phone.saved().daily, "daily2");
}

#[test]
fn a_bad_daily_folder_is_refused() {
    let mut phone = settings(412.0);
    for bad in ["", "  ", "../x", "/x", ".x", "a/.x", "a\\b", "a:b"] {
        phone.name_daily(bad);
        assert_eq!(phone.state().config.daily, "daily", "{bad:?}");
        assert!(phone.shown().contains(phone.state().words().bad_daily_folder), "{bad:?}");
    }
    phone.name_daily("メモ/日記/");
    assert_eq!(phone.state().config.daily, "メモ/日記");
    assert!(!phone.shown().contains(phone.state().words().bad_daily_folder));
}

/// キーボードを出しても、打っている欄が見える。
#[test]
fn the_field_stays_above_the_keyboard() {
    let mut phone = settings(360.0);
    phone.tap("daily-folder");
    phone.rt.set_keyboard_inset(420.0);
    phone.wait(0.5);
    let field = phone.span("daily-folder");
    assert!(field.0 >= BARS[0] && field.1 <= 780.0 - 420.0, "{field:?}");
}

/// 欄の端を押しても、打てる。
#[test]
fn fields_can_be_pressed_at_their_edges() {
    let mut phone = settings(360.0);
    phone.tap_near("daily-folder", 0.0, 18.0);
    assert!(phone.rt.has_focus());
    let mut phone = Phone::start();
    phone.tap("toggle-sidebar");
    phone.tap_near("search", 0.0, 18.0);
    assert!(phone.rt.has_focus());
}

/// Rune は、スマホでは OS のメニューを出さない。選択肢は、ページの中に並べる。
#[test]
fn settings_with_choices_can_be_changed() {
    let mut phone = settings(360.0);
    phone.tap("language");
    assert!(phone.rt.popup_menu().is_none());
    assert!(!phone.is_focused("daily-folder"), "下の欄に移って、キーボードが出ないように");
    for lang in ["default", "ja", "en", "fr"] {
        let (top, bottom) = phone.span(&format!("language-{lang}"));
        assert!(bottom - top >= FINGER, "{lang} {top} {bottom}");
    }
    phone.tap("language-en");
    assert_eq!(phone.saved().language.as_deref(), Some("en"));
    assert!(!phone.has("language-en"), "選んだら閉じる");
    assert!(!phone.is_focused("daily-folder"), "選んだ後も移らない");
    phone.tap("language");
    phone.tap("language-default");
    assert_eq!(phone.saved().language, None);

    phone.tap("tab-appearance");
    phone.tap("appearance");
    phone.tap("appearance-dark");
    assert_eq!(phone.saved().appearance.name(), "dark");
}

/// もう一度押すか、ほかのページに移ると、選ばずに閉じる。
#[test]
fn choices_can_be_closed_without_choosing() {
    let mut phone = settings(360.0);
    phone.tap("language");
    assert!(phone.has("language-en"));
    phone.tap("language");
    assert!(!phone.has("language-en"));
    phone.tap("language");
    phone.tap("tab-editor");
    phone.tap("tab-general");
    assert!(!phone.has("language-en"));
    assert_eq!(phone.state().config.language, None);
}

/// 知らせは、出てすぐに押しても閉じられる。
#[test]
fn a_notice_can_be_closed_right_away() {
    let mut phone = Phone::start();
    phone.rt.update(|s, _| s.notice = Some(Notice::ImageFailed("x".to_owned())));
    phone.rt.frame(0.0);
    phone.tap("notice-close");
    assert!(!phone.has("notice"));
}

/// 今日のノートが題名だけなら、行を足して、題名の下から書けるようにする。
#[test]
fn a_note_with_only_its_title_starts_below_it() {
    let today = jiff::ZonedDateTime::now().date();
    for text in [format!("# {today}"), format!("# {today}\n"), format!("# {today}\n\n")] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(format!("memo/daily/{today}.md"));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, &text).unwrap();
        let mut phone = Phone::start_in(dir);
        assert!(phone.is_at_the_end_of_today(), "{text:?}");
        phone.typed("あ");
        assert_eq!(phone.text(), format!("# {today}\n\nあ"), "{text:?}");
    }
}

/// 題名にカーソルを置いたままでも、開き直したり戻ったりしたら、題名の下から書ける。
#[test]
fn an_unwritten_note_never_leaves_the_caret_in_its_title() {
    let in_title = || {
        let mut phone = Phone::start();
        phone.rt.update(|s, _| s.edit.set_caret(4));
        phone.wait(0.1);
        phone
    };
    let mut phone = in_title();
    phone.tap("toggle-sidebar");
    phone.tap("today");
    assert!(phone.is_at_the_end_of_today(), "一覧から開く");

    let mut phone = in_title();
    let now = SystemTime::now();
    phone.leave(now);
    phone.come_back(now + SECOND);
    assert!(phone.is_at_the_end_of_today(), "すぐに戻る");

    let mut phone = in_title();
    phone.leave(SystemTime::now());
    assert!(phone.killed().is_at_the_end_of_today(), "終わらされた後に開く");
}

/// 本文があるノートと、ほかのメモでは、題名に置いたカーソルを動かさない。
#[test]
fn the_caret_stays_in_the_title_of_a_written_note() {
    let mut phone = Phone::start();
    phone.typed("書いた");
    phone.rt.update(|s, _| s.edit.set_caret(4));
    let now = SystemTime::now();
    phone.leave(now);
    phone.come_back(now + SECOND);
    assert_eq!(phone.state().edit.focus, 4);

    let mut phone = Phone::writing("# ほか", 5);
    phone.leave(now);
    phone.come_back(now + SECOND);
    assert_eq!((phone.text(), phone.state().edit.focus), ("# ほか", 5));
}

impl Phone {
    /// 長押しする。
    fn hold(&mut self, key: &str) {
        let r = self.rect(key);
        self.rt.pointer_move(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        self.rt.pointer_down(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        self.wait(0.7);
        self.rt.pointer_up(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        self.wait(0.5);
    }
    /// 一覧を開いて、`title` のメモを長押しで消す。
    fn delete(&mut self, title: &str) {
        if !self.has("side") {
            self.tap("toggle-sidebar");
        }
        self.hold(&self.row_of(title));
        self.tap("delete");
    }
    fn titles(&self) -> Vec<&str> {
        self.state().titles.iter().map(|(_, title)| title.as_str()).collect()
    }
    fn today(&self) -> PathBuf {
        self.folder().join(format!("daily/{}.md", jiff::ZonedDateTime::now().date()))
    }
    /// `removed` にあるすべての中身。
    fn removed(&self) -> Vec<String> {
        let mut folders = vec![self.dir.path().join("cfg/removed")];
        let mut texts = vec![];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else {
                    texts.push(fs::read_to_string(entry.path()).unwrap());
                }
            }
        }
        texts
    }
}

#[test]
fn a_note_is_deleted_from_the_list_and_brought_back() {
    let mut phone = Phone::with_another();
    phone.tap("toggle-sidebar");
    assert!(!phone.has("delete"));
    phone.hold(&phone.row_of("ほか"));
    assert!(phone.has("side") && phone.has("delete"));
    let [_, _, width, height] = phone.rect("delete");
    assert!(width >= FINGER && height >= FINGER);
    phone.tap("delete");
    assert!(phone.has("side") && phone.has("note-deleted") && !phone.has("delete"));
    assert!(!phone.other().exists() && !phone.titles().contains(&"ほか"));
    assert_eq!(phone.removed(), ["ほか\n\n本文"]);
    // 開いているメモは、そのまま
    assert_eq!(phone.open_file(), phone.today());
    phone.tap("undo-delete");
    assert!(phone.has("side") && !phone.has("note-deleted"));
    assert_eq!(fs::read_to_string(phone.other()).unwrap(), "ほか\n\n本文");
    assert!(phone.titles().contains(&"ほか") && phone.removed().is_empty());
}

#[test]
fn a_pinned_note_comes_back_pinned() {
    let mut phone = Phone::with_another();
    let other = phone.other();
    phone.rt.update(|s, _| s.toggle_pin(&other));
    phone.tap("toggle-sidebar");
    phone.hold("pinned-0");
    phone.tap("delete");
    assert!(!phone.has("pinned-0"));
    phone.tap("undo-delete");
    assert!(phone.has("pinned-0"));
}

/// 戻るボタンでも、ほかのメモを押しても、「消す」をしまう。
#[test]
fn delete_is_put_away_without_deleting() {
    let mut phone = Phone::with_another();
    phone.tap("toggle-sidebar");
    phone.hold(&phone.row_of("ほか"));
    assert!(phone.back() && phone.has("side") && !phone.has("delete"));
    assert!(phone.back() && !phone.has("side"));
    phone.tap("toggle-sidebar");
    phone.hold(&phone.row_of("ほか"));
    let today = phone.row_of(phone.titles().into_iter().find(|title| *title != "ほか").unwrap());
    phone.tap(&today);
    phone.tap("toggle-sidebar");
    assert!(!phone.has("delete") && phone.other().exists());
}

#[test]
fn the_open_note_is_saved_before_it_is_deleted() {
    let mut phone = Phone::writing("ほか\n\n本文", "ほか\n\n本文".len());
    phone.rt.ime(Ime::Preedit("へんかん".into(), Some((12, 12)), vec![]));
    phone.rt.frame(0.0);
    phone.rt.update(|s, _| s.delete_note(&s.doc.as_ref().unwrap().path.clone()));
    phone.wait(0.5);
    assert_eq!(phone.removed(), ["ほか\n\n本文へんかん"]);
    assert!(!phone.other().exists());
    assert_eq!(phone.open_file(), phone.today());
    assert!(!phone.state().edit.focused);
    // 離れても、元の場所に作り直さない
    phone.leave(SystemTime::now());
    phone.wait(6.0);
    assert!(!phone.other().exists() && phone.state().notice.is_none());
}

#[cfg(unix)]
#[test]
fn a_note_that_cannot_be_saved_is_not_deleted() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut phone = Phone::writing("ほか\n\n本文", 8);
    let mode = |phone: &Phone, mode| {
        fs::set_permissions(phone.folder(), fs::Permissions::from_mode(mode)).unwrap();
    };
    phone.typed("★");
    fs::set_permissions(phone.other(), fs::Permissions::from_mode(0o400)).unwrap();
    mode(&phone, 0o500);
    phone.delete("ほか");
    mode(&phone, 0o700);
    assert_eq!(phone.text(), "ほか\n\n★本文");
    assert!(phone.other().exists() && phone.removed().is_empty() && !phone.has("note-deleted"));
    assert!(matches!(phone.state().notice, Some(Notice::SaveFailed(_))), "{:?}", phone.state().notice);
}

/// 保存はできているが、移せない。
#[cfg(unix)]
#[test]
fn a_note_that_cannot_be_put_away_stays() {
    let mut phone = Phone::with_another();
    fs::write(phone.dir.path().join("cfg/removed"), "").unwrap();
    phone.delete("ほか");
    assert!(phone.other().exists() && phone.titles().contains(&"ほか") && !phone.has("note-deleted"));
    assert!(matches!(phone.state().notice, Some(Notice::NotDeleted(_))));
}

/// 空の今日のノートを作り直すと、同期では消したことにならないので、新しいメモに移る。
#[test]
fn todays_note_is_gone_until_it_is_brought_back() {
    let mut phone = Phone::with_another();
    let (today, text) = (phone.today(), phone.text().to_owned());
    let title = phone.titles().into_iter().find(|title| *title != "ほか").unwrap().to_owned();
    phone.delete(&title);
    assert_eq!(phone.titles(), ["ほか"]);
    phone.wait(6.0);
    assert!(!today.exists() && phone.open_file() != today && phone.has("side"));
    phone.tap("undo-delete");
    assert!(phone.has("side"));
    assert_eq!((phone.open_file(), phone.text()), (&*today, &*text));
    assert_eq!(fs::read_to_string(&today).unwrap(), text);
}

/// 後で開いてできた空の今日のノートとは入れ替え、何か書いていたら、どちらも残す。
#[test]
fn a_daily_note_replaces_only_an_unwritten_one() {
    let day = jiff::ZonedDateTime::now().date();
    for (now, name) in [("", format!("{day}.md")), ("新しい", format!("{day} 2.md"))] {
        let mut phone = deleted_notes(&[(&format!("daily/{day} (removed 2126-12-28 153045).md"), "前の")]);
        fs::write(phone.today(), format!("# {day}\n\n{now}")).unwrap();
        phone.rt.update(|s, _| s.check_disk());
        phone.tap("trash-0");
        phone.tap("restore");
        let read = |name: &str| fs::read_to_string(phone.today().with_file_name(name)).unwrap();
        assert_eq!(read(&name), "前の");
        assert!(now.is_empty() || read(&format!("{day}.md")).contains(now));
    }
}

#[test]
fn a_search_result_can_be_deleted() {
    let mut phone = Phone::with_another();
    phone.tap("toggle-sidebar");
    phone.tap("search");
    phone.typed("本文");
    phone.wait_for("hit-0");
    phone.hold("hit-0");
    assert!(phone.has("delete"));
    // 「消す」、検索、一覧の順に閉じる
    assert!(phone.back() && phone.has("hit-0") && !phone.has("delete"));
    phone.hold("hit-0");
    phone.tap("delete");
    assert!(!phone.has("hit-0") && !phone.other().exists());
    phone.tap("undo-delete");
    phone.wait_for("hit-0");
    assert!(phone.has("hit-0"));
}

/// 同期していなくても、30 日で片付ける。
#[test]
fn old_deleted_notes_are_cleaned_without_syncing() {
    let dir = tempfile::tempdir().unwrap();
    let removed = dir.path().join("cfg/removed");
    fs::create_dir_all(&removed).unwrap();
    let (old, new) = (removed.join("a (removed 2020-01-01 000000).md"), {
        let now = jiff::ZonedDateTime::now().strftime("%Y-%m-%d %H%M%S").to_string();
        removed.join(format!("b (removed {now}).md"))
    });
    fs::write(&old, "").unwrap();
    fs::write(&new, "").unwrap();
    let _phone = Phone::start_in(dir);
    for _ in 0..500 {
        if !old.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!old.exists() && new.exists());
}

/// 設定の「消したメモ」を開く。`notes` は、`removed` の中の名前と中身。
fn deleted_notes(notes: &[(&str, &str)]) -> Phone {
    let mut phone = settings(360.0);
    for (name, text) in notes {
        let file = phone.dir.path().join("cfg/removed").join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    phone.tap("open-trash");
    phone
}

const MEETING: (&str, &str) = ("仕事/会議 (removed 2126-12-28 153045).md", "# 会議の題\n\n決めたこと");

#[test]
fn a_deleted_note_is_read_and_restored_in_settings() {
    let mut phone = deleted_notes(&[MEETING, ("空 (removed 2126-12-27 000000).md", "")]);
    let shown = phone.shown();
    assert!(shown.contains("会議の題") && shown.contains("2126-12-28"), "{shown}");
    // 題名がなければ、消す前のファイルの名前
    assert!(shown.contains("空") && !shown.contains("removed"), "{shown}");
    assert!(phone.rect("trash-0")[3] >= FINGER);
    phone.tap("trash-0");
    assert!(phone.shown().contains("決めたこと"));
    phone.tap("restore");
    assert_eq!(fs::read_to_string(phone.folder().join("仕事/会議.md")).unwrap(), MEETING.1);
    assert!(phone.has("trash-0") && !phone.has("trash-1") && !phone.has("restore"));
    phone.tap("trash-0");
    phone.tap("restore");
    assert!(phone.shown().contains("消したメモはありません"));
}

#[test]
fn restoring_keeps_a_note_with_the_same_name() {
    let mut phone = deleted_notes(&[MEETING]);
    fs::create_dir_all(phone.folder().join("仕事")).unwrap();
    fs::write(phone.folder().join("仕事/会議.md"), "今の").unwrap();
    phone.tap("trash-0");
    phone.tap("restore");
    let read = |name: &str| fs::read_to_string(phone.folder().join("仕事").join(name)).unwrap();
    assert_eq!((read("会議.md").as_str(), read("会議 2.md").as_str()), ("今の", MEETING.1));
}

#[test]
fn back_leaves_deleted_notes_one_page_at_a_time() {
    let mut phone = deleted_notes(&[MEETING]);
    phone.tap("trash-0");
    phone.tap("settings-back");
    assert!(phone.has("trash-0") && !phone.has("restore"));
    phone.tap("settings-back");
    assert!(phone.has("open-trash") && !phone.has("trash-0"));
}

#[test]
fn a_note_that_cannot_be_restored_is_reported() {
    let mut phone = deleted_notes(&[MEETING]);
    phone.tap("trash-0");
    fs::remove_file(phone.dir.path().join("cfg/removed").join(MEETING.0)).unwrap();
    phone.tap("restore");
    assert!(phone.shown().contains("メモを戻せません") && !phone.has("trash-0"));
}

#[test]
fn deleted_notes_fit_a_phone_in_every_language() {
    let long = "とても長い題名".repeat(20);
    let mut phone = deleted_notes(&[MEETING, ("b (removed 2126-12-27 000000).md", &long)]);
    for lang in LANGS {
        phone.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(lang.to_owned())));
        phone.wait(0.1);
        for (page, next) in [("list", "trash-1"), ("note", "settings-back"), ("list", "settings-back")] {
            for e in phone.rt.elements() {
                let [x, _, w, h] = e.rect;
                assert!(x >= 0.0 && x + w <= 360.5, "{lang} {page} {:?} {:?} {:?}", e.key, e.text, e.rect);
                let is_button = e.role == "button" && e.key.is_some();
                assert!(!is_button || h >= FINGER, "{lang} {page} {:?} {h}", e.key);
            }
            phone.tap(next);
        }
        phone.rt.update(|s, tx| s.open_trash(tx));
        phone.wait(0.1);
    }
}

/// 本物の代わりのサーバーと、スマホの鍵の保管場所。
#[derive(Clone)]
struct Cloud {
    server: FakeServer,
    key: Arc<Mutex<Option<String>>>,
    /// サーバーが返す状態。None なら、ふつうに答える。
    status: Arc<Mutex<Option<u16>>>,
    /// 通信を始めた回数。
    rounds: Arc<Mutex<usize>>,
}

struct Line(Cloud);

impl Transport for Line {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        match *self.0.status.lock().unwrap() {
            None => self.0.server.send(requests),
            Some(0) => requests.iter().map(|_| Err(Offline)).collect(),
            Some(status) => {
                let headers = vec![("Memoris-Api".into(), "1".into())];
                let body = br#"{"error":"unauthorized"}"#.to_vec();
                requests
                    .iter()
                    .map(|_| Ok(Response { status, headers: headers.clone(), body: body.clone() }))
                    .collect()
            }
        }
    }
}

impl Keys for Cloud {
    fn load(&self, _: &Path) -> io::Result<Option<String>> {
        Ok(self.key.lock().unwrap().clone())
    }
    fn load_or_make(&self, _: &Path) -> io::Result<String> {
        panic!("スマホでは鍵を作らない")
    }
    fn save(&self, _: &Path, key: &str) -> io::Result<()> {
        *self.key.lock().unwrap() = Some(key.to_owned());
        Ok(())
    }
    fn forget(&self, _: &Path) -> io::Result<()> {
        *self.key.lock().unwrap() = None;
        Ok(())
    }
}

const SERVER: &str = "https://memoris.example.workers.dev";

impl Cloud {
    fn new() -> Cloud {
        Cloud {
            server: FakeServer::default(),
            key: Arc::default(),
            status: Arc::default(),
            rounds: Arc::default(),
        }
    }

    fn outside(&self) -> Outside {
        let line = self.clone();
        let transport = move |_: &Account, _: &Cancel| -> Box<dyn Transport> {
            *line.rounds.lock().unwrap() += 1;
            Box::new(Line(line.clone()))
        };
        Outside {
            transport: Arc::new(transport),
            keys: Arc::new(self.clone()),
            time: Arc::new(SystemTime::now),
        }
    }

    fn code() -> String {
        Account { url: SERVER.into(), key: "a".repeat(64) }.code()
    }

    fn rounds(&self) -> usize {
        *self.rounds.lock().unwrap()
    }

    fn text(&self, path: &str) -> Option<String> {
        self.server.body(path).map(|body| String::from_utf8(body).unwrap())
    }

    /// PC が書く。
    fn put(&self, path: &str, body: &str) {
        let row = self.server.rows().into_iter().find(|row| row.path == path);
        let upload = Upload {
            path: path.into(),
            base: row.map_or(0, |row| row.seq),
            hash: rune_sha::hex_lower(&rune_sha::sha256(body.as_bytes())),
            modified: None,
            body: body.into(),
        };
        Remote::new(self.server.clone()).put(vec![upload]).remove(0).unwrap();
    }

    /// つないだことのあるスマホで、アプリを開く。
    fn state(&self, dir: &TempDir) -> State {
        let (config, folder) = (dir.path().join("cfg"), dir.path().join("memo"));
        if self.key.lock().unwrap().is_some() {
            fs::create_dir_all(&config).unwrap();
            let file = config.join("config.toml");
            Config::set_sync_url(&file, Some(SERVER)).unwrap();
        }
        let mut state = State::start_phone(config, folder, &["ja-JP".to_owned()]);
        state.syncing.outside = self.outside();
        state
    }

    fn open(&self, dir: TempDir) -> Phone {
        self.open_wide(dir, 412.0)
    }

    fn open_wide(&self, dir: TempDir, width: f32) -> Phone {
        let app = app::app(self.state(&dir));
        let mut rt = app.headless_runtime((width, 915.0), Env::new(false, 2.0));
        rt.verify_memos(rune::memo::MemoVerifyMode::STRICT);
        rt.set_safe_area(BARS);
        rt.frame(0.0);
        Phone { rt, dir }
    }

    fn connected() -> Cloud {
        let cloud = Cloud::new();
        *cloud.key.lock().unwrap() = Some("a".repeat(64));
        cloud
    }

    fn start(&self) -> Phone {
        self.open(tempfile::tempdir().unwrap())
    }
}

impl Phone {
    /// 別のスレッドの同期が進むのを待つ。
    fn until(&mut self, what: &str, done: impl Fn(&Phone) -> bool) {
        for _ in 0..1000 {
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
            self.wait(0.05);
        }
        panic!("{what}: {:?} {:?}", self.state().syncing.phase, self.text());
    }

    /// 始まっている同期が終わるのを待つ。
    fn settle(&mut self) {
        self.until("同期が終わらない", |phone| {
            !phone.state().syncing.is_busy() && phone.state().syncing.phase != Phase::Syncing
        });
    }
}

/// 設定の「同期」のページだけを、同じ状態で動かす。
fn sync_page(cloud: &Cloud, width: f32) -> Phone {
    let dir = tempfile::tempdir().unwrap();
    let state = cloud.state(&dir);
    let spec = AppSpec::new("settings", (width, 780.0), || unreachable!(), app::settings::view);
    let spec = AppSpec { poll: Some(State::tick), ..spec };
    let app = App::new(spec).init(move || state);
    let mut rt = app.headless_runtime((width, 780.0), Env::new(false, 2.0));
    rt.set_safe_area(BARS);
    rt.frame(0.0);
    let mut phone = Phone { rt, dir };
    phone.tap("tab-sync");
    phone
}

impl Phone {
    /// `text` をコピーしてから、「接続コードを貼り付け」を押す。
    fn paste_code(&mut self, text: &str) {
        self.tap("paste-code");
        let asked = self.rt.take_clipboard_read_requests();
        self.rt.complete_clipboard_read(asked[0].id, rune::ClipboardContent::new(text));
        self.wait(0.05);
    }
}

#[test]
fn connects_with_a_pasted_code() {
    let cloud = Cloud::new();
    cloud.put("PC.md", "PC で書いた");
    let mut phone = sync_page(&cloud, 412.0);
    let shown = phone.shown();
    // 始める前に、知っておくこと
    for words in ["接続コードをコピー", "アプリを消したときに", "画像もすべて", "暗号化されません"]
    {
        assert!(shown.contains(words), "{words}: {shown}");
    }
    assert!(!shown.contains('{'), "{shown}");
    phone.paste_code("買い物");
    assert!(phone.shown().contains("クリップボードに接続コードがありません"));
    phone.paste_code(&Cloud::code());
    let file = phone.folder().join("PC.md");
    phone.until("届かない", |_| file.exists());
    phone.settle();
    assert_eq!(phone.saved().sync_url.as_deref(), Some(SERVER));
    let shown = phone.shown();
    assert!(phone.has("sync-now") && !phone.has("paste-code") && shown.contains("最後の同期"), "{shown}");
    assert!(!shown.contains("アプリを消したときに"), "{shown}");
}

impl Phone {
    /// 設定だけを描く。Android では、設定を開いている間、下のメモは描かれず、`poll` も呼ばれない。
    fn on_settings<R>(&mut self, f: impl FnOnce(&mut Runtime<State>) -> R) -> R {
        let mut answer = None;
        self.rt.with_window("settings", |rt: &mut Runtime<State>| answer = Some(f(rt)));
        answer.expect("設定が開いていない")
    }

    /// 設定だけを描いて、`seconds` 秒進める。
    fn stay_in_settings(&mut self, seconds: f64) {
        self.on_settings(|rt| {
            for _ in 0..(seconds / 0.05).ceil() as usize {
                rt.frame(0.05);
            }
        });
    }

    fn open_settings(&mut self) {
        self.rt.update(|s, tx| s.open_settings(tx));
        self.stay_in_settings(0.05);
    }
}

/// 設定を開いたままでも、つながり、届き、「今すぐ同期」が効く。
#[test]
fn sync_goes_on_while_settings_cover_the_note() {
    let cloud = Cloud::new();
    cloud.put("PC.md", "PC で書いた");
    let mut phone = cloud.start();
    phone.wait(100.0);
    phone.open_settings();
    phone.on_settings(|rt| rt.update(|s, _| s.connect(Account { url: SERVER.into(), key: "a".repeat(64) })));
    let until = |phone: &mut Phone, what: &str, done: &dyn Fn(&Phone) -> bool| {
        for _ in 0..1000 {
            if done(phone) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
            phone.stay_in_settings(0.05);
        }
        panic!("{what}: {:?}", phone.state().syncing.phase);
    };
    let first = phone.folder().join("PC.md");
    until(&mut phone, "つながらない", &|_| first.exists());
    until(&mut phone, "終わらない", &|phone| !phone.state().syncing.is_busy());
    cloud.put("後から.md", "PC で書いた");
    phone.on_settings(|rt| rt.update(|s, _| s.sync_now()));
    let second = phone.folder().join("後から.md");
    until(&mut phone, "今すぐ同期が効かない", &|_| second.exists());
}

/// 設定のページの時計は 0 から始まる。メモの時計と混ぜても、保存を待たせない。
#[test]
fn saving_is_not_put_off_by_opening_or_closing_settings() {
    let mut phone = Phone::writing("本文", 6);
    phone.wait(100.0);
    let file = phone.open_file().to_owned();
    phone.typed("一");
    phone.rt.frame(0.0);
    phone.open_settings();
    phone.stay_in_settings(5.0);
    assert!(fs::read_to_string(&file).unwrap().contains('一'), "開いている間に保存しない");
    phone.stay_in_settings(300.0);
    phone.rt.request_close_window("settings");
    phone.typed("二");
    phone.wait(5.0);
    assert!(fs::read_to_string(&file).unwrap().contains('二'), "閉じた後に保存しない");
}

impl Phone {
    /// カメラで QR コードを読み取った。
    fn scan(&mut self, link: &str) {
        self.rt.update(|s, tx| s.scanned(link, tx));
        self.rt.frame(0.05);
        self.stay_in_settings(0.3);
    }
    /// 設定に出ている文字すべて。
    fn in_settings(&mut self) -> String {
        self.on_settings(|rt| {
            rt.elements()
                .iter()
                .filter_map(|e| e.text.clone().map(|t| t.to_string()))
                .collect::<Vec<_>>()
                .join("\n")
        })
    }
    fn settings_have(&mut self, key: &str) -> bool {
        self.on_settings(|rt| rt.elements().iter().any(|e| !e.exiting && e.key.as_deref() == Some(key)))
    }
    fn tap_settings(&mut self, key: &str) {
        self.on_settings(|rt| {
            let found = rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(key));
            let r = found.unwrap_or_else(|| panic!("{key} がない")).rect;
            let (x, y) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
        });
        self.stay_in_settings(0.3);
    }
}

fn code(url: &str) -> String {
    Account { url: url.into(), key: "a".repeat(64) }.code()
}

/// ほかのアプリやページも、リンクを開かせられる。押すまで、何も送らない。
#[test]
fn a_link_connects_only_after_asking() {
    let cloud = Cloud::new();
    cloud.put("PC.md", "PC で書いた");
    let mut phone = cloud.start();
    phone.scan(&Cloud::code());
    let shown = phone.in_settings();
    for words in ["このサーバーにつなぎますか", SERVER, "自分の PC に出した QR コード"]
    {
        assert!(shown.contains(words), "{words}: {shown}");
    }
    assert!(!shown.contains(&"a".repeat(64)) && !shown.contains("替わります"), "{shown}");
    phone.stay_in_settings(5.0);
    assert_eq!((cloud.rounds(), phone.saved().sync_url), (0, None));

    phone.tap_settings("offer-dismiss");
    assert!(!phone.settings_have("sync-offer"));
    assert_eq!((cloud.rounds(), phone.saved().sync_url), (0, None));

    phone.scan(&Cloud::code());
    phone.tap_settings("offer-connect");
    let file = phone.folder().join("PC.md");
    phone.until("届かない", |_| file.exists());
    phone.settle();
    assert_eq!(phone.saved().sync_url.as_deref(), Some(SERVER));
    phone.stay_in_settings(0.3);
    assert!(!phone.settings_have("sync-offer") && phone.settings_have("sync-now"));
}

#[test]
fn a_link_says_when_it_replaces_a_server() {
    let cloud = Cloud::connected();
    let mut phone = cloud.start();
    phone.wait(3.0);
    phone.settle();
    phone.scan(&code("https://other.example.workers.dev"));
    let shown = phone.in_settings();
    assert!(shown.contains("https://other.example.workers.dev"), "{shown}");
    assert!(shown.contains(&format!("{SERVER} から替わります")), "{shown}");
    phone.tap_settings("offer-connect");
    phone.until("替わらない", |phone| {
        phone.saved().sync_url.as_deref() == Some("https://other.example.workers.dev")
    });
}

/// もうつながっているコードなら、問わずに今の様子を見せる。
#[test]
fn a_link_to_the_same_server_asks_nothing() {
    let cloud = Cloud::connected();
    let mut phone = cloud.start();
    phone.wait(3.0);
    phone.settle();
    phone.scan(&Cloud::code());
    assert!(!phone.settings_have("sync-offer") && phone.settings_have("sync-now"));

    // 鍵が替わっていれば、同じサーバーでも問う
    let new = Account { url: SERVER.into(), key: "b".repeat(64) };
    phone.scan(&new.code());
    let shown = phone.in_settings();
    assert!(phone.settings_have("sync-offer") && !shown.contains("替わります"), "{shown}");
}

#[test]
fn a_broken_link_is_explained() {
    let cloud = Cloud::new();
    let mut phone = cloud.start();
    let whole = Cloud::code();
    let links =
        [&whole[..whole.len() - 1], "memoris-sync:", "memoris-sync:hello", &code("http://example.com")];
    for link in links {
        phone.scan(link);
        let shown = phone.in_settings();
        assert!(!phone.settings_have("sync-offer"), "{link}");
        assert!(
            shown.contains("接続コードとして読めません") && shown.contains("「スマホをつなぐ」"),
            "{shown}"
        );
    }
    // 読み直せたら、前の失敗は消える
    phone.scan(&whole);
    assert!(!phone.in_settings().contains("接続コードとして読めません"));
    assert_eq!(cloud.rounds(), 0);
}

/// 消したメモや、ほかのページを見ていても、問いが見える。閉じたら、問いも消える。
#[test]
fn a_link_is_seen_over_other_settings() {
    let mut phone = Cloud::new().start();
    phone.open_settings();
    phone.on_settings(|rt| rt.update(|s, tx| s.open_trash(tx)));
    phone.stay_in_settings(0.3);
    phone.scan(&Cloud::code());
    assert!(phone.settings_have("sync-offer"));
    phone.rt.request_close_window("settings");
    phone.wait(0.3);
    phone.open_settings();
    phone.stay_in_settings(0.3);
    assert!(!phone.settings_have("sync-offer"));
}

/// 変換しているところにリンクが来ても、書いた文は残り、つながる。離れたあとに変換が始まることもある。
#[test]
fn a_link_does_not_lose_text_being_converted() {
    let cloud = Cloud::new();
    cloud.put("PC.md", "PC で書いた");
    let mut phone = cloud.start();
    let file = phone.open_file().to_owned();
    phone.leave(SystemTime::now());
    phone.rt.ime(Ime::Preedit("かいぎ".into(), Some((9, 9)), vec![]));
    phone.rt.frame(0.0);
    phone.come_back(SystemTime::now());
    assert!(phone.state().edit.is_composing());
    phone.scan(&Cloud::code());
    phone.tap_settings("offer-connect");
    let theirs = phone.folder().join("PC.md");
    phone.until("つながらない", |_| theirs.exists());
    phone.settle();
    assert!(fs::read_to_string(file).unwrap().contains("かいぎ"));
    assert!(phone.text().contains("かいぎ"));
}

#[test]
fn the_question_about_a_link_fits_a_phone_in_every_language() {
    let cloud = Cloud::connected();
    let long = format!("https://{}.example.workers.dev", "memoris-notes".repeat(4));
    let mut phone = sync_page(&cloud, 360.0);
    phone.settle();
    for lang in LANGS {
        phone.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(lang.to_owned())));
        for link in [code(&long), "memoris-sync:?".to_owned()] {
            phone.rt.update(|s, tx| s.scanned(&link, tx));
            phone.wait(0.3);
            let shown = phone.shown();
            assert!(!shown.contains('{'), "{lang} {shown}");
            for e in phone.rt.elements() {
                let [x, _, w, h] = e.rect;
                assert!(x >= 0.0 && x + w <= 360.5, "{lang} {:?} {:?} {:?}", e.key, e.text, e.rect);
                let is_button = e.role == "button" && e.key.is_some();
                assert!(!is_button || h >= FINGER && w >= FINGER, "{lang} {:?} {w} {h}", e.key);
            }
        }
    }
}

/// スマホにないものを、出さない。
#[test]
fn the_sync_page_offers_nothing_a_phone_cannot_do() {
    let mut keys = vec![];
    let mut look = |phone: &Phone| {
        keys.extend(phone.rt.elements().into_iter().filter_map(|e| e.key.map(|key| key.to_string())));
    };
    look(&sync_page(&Cloud::new(), 412.0));
    let mut phone = sync_page(&Cloud::connected(), 412.0);
    phone.settle();
    look(&phone);
    phone.tap("sync-reconnect");
    look(&phone);
    for key in ["paste-code", "sync-now", "copy-code", "sync-stop", "sync-reconnect"] {
        assert!(keys.iter().any(|k| k == key), "{key} がない");
    }
    for key in [
        "sync-start",
        "open-r2",
        "copy-key",
        "set-up-again",
        "open-removed",
        "sync-url",
        "sync-connect",
        "show-qr",
    ] {
        assert!(!keys.iter().any(|k| k == key), "{key} がある");
    }
}

/// PC で鍵を替えたら、接続コードを貼り直してもらう。
#[test]
fn a_changed_key_asks_for_the_code_again() {
    let cloud = Cloud::connected();
    let mut phone = sync_page(&cloud, 412.0);
    phone.settle();
    *cloud.status.lock().unwrap() = Some(401);
    phone.tap("sync-now");
    phone.until("止まらない", |phone| {
        phone.state().syncing.phase == Phase::Stopped(Stopped::Unauthorized)
    });
    phone.wait(0.1);
    let shown = phone.shown();
    assert!(shown.contains("鍵が違います。同期している端末で") && phone.has("paste-code"), "{shown}");
    assert!(!shown.contains("鍵をコピー") && !shown.contains("MEMORIS_KEY"), "{shown}");
    phone.paste_code(&Cloud::code());
    phone.settle();
    let shown = phone.shown();
    assert!(!shown.contains("鍵をコピー") && !shown.contains("MEMORIS_KEY"), "{shown}");
    *cloud.status.lock().unwrap() = None;
    phone.paste_code(&Cloud::code());
    phone.settle();
    phone.until("直らない", |phone| phone.state().syncing.phase == Phase::Ready);
    phone.wait(0.1);
    assert!(!phone.has("paste-code"));
}

/// 鍵が端末から消えていても、作れとは言わない。
#[test]
fn a_lost_key_asks_for_the_code_again() {
    let cloud = Cloud::connected();
    let mut phone = sync_page(&cloud, 412.0);
    // 初めての同期は、起動の 2 秒後
    *cloud.key.lock().unwrap() = None;
    phone.until("止まらない", |phone| matches!(phone.state().syncing.phase, Phase::NoKey(_)));
    phone.wait(0.1);
    let shown = phone.shown();
    assert!(shown.contains("同期している端末で") && !shown.contains("新しい鍵"), "{shown}");
    assert!(phone.has("paste-code"));
}

#[test]
fn every_sync_button_is_large_enough_in_every_language() {
    let cloud = Cloud::connected();
    let mut connected = sync_page(&cloud, 360.0);
    connected.settle();
    connected.tap("sync-reconnect");
    let mut wrong = sync_page(&cloud, 360.0);
    wrong.settle();
    *cloud.status.lock().unwrap() = Some(401);
    wrong.tap("sync-now");
    wrong.settle();
    for (name, mut phone) in [("off", sync_page(&Cloud::new(), 360.0)), ("on", connected), ("wrong", wrong)] {
        for lang in LANGS {
            phone.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(lang.to_owned())));
            phone.wait(0.1);
            assert!(!phone.shown().contains('{'), "{lang} {name} {}", phone.shown());
            for e in phone.rt.elements() {
                let [x, _, w, h] = e.rect;
                assert!(x >= 0.0 && x + w <= 360.5, "{lang} {name} {:?} {:?} {:?}", e.key, e.text, e.rect);
                let is_button = e.role == "button" && e.key.is_some();
                assert!(!is_button || h >= FINGER && w >= FINGER, "{lang} {name} {:?} {w} {h}", e.key);
            }
        }
    }
}

/// 答えるまで同期が止まるので、細い画面でも、どの言葉でも押せる。
#[test]
fn the_question_about_many_missing_notes_can_be_answered() {
    for (answer, left) in [("restore-from-server", 20), ("delete-everywhere", 5)] {
        let cloud = Cloud::connected();
        for n in 0..20 {
            cloud.put(&format!("m{n}.md"), &format!("本文 {n}"));
        }
        let mut phone = cloud.open_wide(tempfile::tempdir().unwrap(), 360.0);
        let note = |phone: &Phone, n: usize| phone.folder().join(format!("m{n}.md"));
        phone.until("届かない", |phone| (0..20).all(|n| note(phone, n).exists()));
        phone.settle();
        for n in 0..15 {
            fs::remove_file(note(&phone, n)).unwrap();
        }
        phone.rt.update(|s, _| s.sync_now());
        phone.until("尋ねない", |phone| phone.has("many-gone"));
        phone.settle();
        for lang in LANGS {
            phone.rt.update(|s, tx| s.configure(tx, |c| c.language = Some(lang.to_owned())));
            phone.wait(0.1);
            assert!(phone.shown().contains("15"), "{lang} {}", phone.shown());
            for key in ["restore-from-server", "delete-everywhere", "many-gone-close"] {
                let [x, y, w, h] = phone.rect(key);
                assert!(x >= 0.0 && x + w <= 360.5 && y + h <= 915.0, "{lang} {key} {x} {y} {w} {h}");
                assert!(w >= FINGER && h >= FINGER, "{lang} {key} {w} {h}");
            }
        }
        phone.tap(answer);
        let on_server = |cloud: &Cloud| (0..20).filter(|n| cloud.text(&format!("m{n}.md")).is_some()).count();
        phone.until("答えても続かない", |phone| {
            let here = (0..20).filter(|&n| note(phone, n).exists()).count();
            (here, on_server(&cloud)) == (left, left)
        });
        phone.settle();
        assert!(!phone.has("many-gone") && phone.state().syncing.phase == Phase::Ready);
    }
}

fn today() -> String {
    format!("daily/{}.md", jiff::ZonedDateTime::now().date())
}

/// PC の今日のノート。
fn pc_today() -> String {
    format!("# {}\n\n- 会議\n- 買い物\n", jiff::ZonedDateTime::now().date())
}

impl Phone {
    /// 控えも含めた、メモのファイルの数。
    fn count(&self) -> usize {
        fn count(folder: &Path) -> usize {
            let all = fs::read_dir(folder).unwrap().map(|e| e.unwrap().path());
            all.map(|path| if path.is_dir() { count(&path) } else { 1 }).sum()
        }
        count(&self.folder())
    }
}

/// 開いた直後の、題名しかない今日のノートは、PC の分に置き換わり、その末尾から書ける。
#[test]
fn todays_note_from_the_pc_opens_at_its_end() {
    for is_later in [false, true] {
        let cloud = Cloud::connected();
        if is_later {
            cloud.put("別.md", "別");
        } else {
            cloud.put(&today(), &pc_today());
        }
        let mut phone = cloud.start();
        phone.until("始まらない", |phone| phone.state().syncing.last.is_some());
        if is_later {
            // 開いたままにしている間に、PC で書き始めた
            cloud.put(&today(), &pc_today());
            phone.rt.update(|s, _| s.sync_now());
        }
        phone.until("届かない", |phone| phone.text() == pc_today());
        phone.settle();
        assert_eq!(phone.state().edit.focus, phone.text().len(), "{is_later}");
        assert!(phone.state().edit.focused);
        assert_eq!(phone.state().notice, None);
        assert_eq!((phone.count(), cloud.text(&today())), (1 + usize::from(is_later), Some(pc_today())));
        // 続けて届いても、まだ書いていなければ末尾のまま
        cloud.put(&today(), &(pc_today() + "- 電話\n"));
        phone.rt.update(|s, _| s.sync_now());
        phone.until("届かない", |phone| phone.text().ends_with("電話\n"));
        assert_eq!(phone.state().edit.focus, phone.text().len());
        phone.typed("あ");
        phone.wait(2.0);
        phone.rt.update(|s, _| s.sync_now());
        phone.until("送らない", |_| cloud.text(&today()).unwrap().ends_with("電話\nあ"));
    }
}

/// 30 分過ぎて戻ったときも、末尾から始まる。
#[test]
fn coming_back_later_starts_at_the_end_of_the_note_from_the_pc() {
    let cloud = Cloud::connected();
    let mut phone = cloud.start();
    phone.until("始まらない", |phone| phone.state().syncing.last.is_some());
    phone.typed("スマホ\n");
    phone.wait(5.0);
    phone.settle();
    phone.until("送らない", |_| cloud.text(&today()).is_some_and(|text| text.ends_with("スマホ\n")));
    let now = SystemTime::now();
    phone.leave(now);
    let written = cloud.text(&today()).unwrap() + "PC\n";
    cloud.put(&today(), &written);
    phone.come_back(now + STAYS + SECOND);
    phone.rt.update(|s, _| s.sync_now());
    phone.until("届かない", |phone| phone.text() == written);
    assert_eq!(phone.state().edit.focus, written.len());
}

/// 書いている途中に届いても、書いているところは動かない。
#[test]
fn text_from_the_pc_does_not_move_the_line_being_written() {
    let cloud = Cloud::connected();
    cloud.put(&today(), &pc_today());
    let mut phone = cloud.start();
    phone.until("届かない", |phone| phone.text() == pc_today());
    phone.settle();
    phone.typed("書きかけ");
    phone.wait(1.0);
    let title = pc_today().replace("- 会議", "- 朝\n- 会議") + "- 夜\n";
    cloud.put(&today(), &title);
    phone.rt.update(|s, _| s.sync_now());
    phone.until("届かない", |phone| phone.text().contains("- 朝") && phone.text().contains("- 夜"));
    let (before, after) = phone.text().split_at(phone.state().edit.focus);
    assert!(before.ends_with("書きかけ") && !after.contains("書きかけ"), "{before:?} {after:?}");
    phone.typed("の続き");
    assert!(phone.text().contains("書きかけの続き"), "{:?}", phone.text());
    // 先頭に戻って読んでいるときも、末尾に飛ばさない
    phone.rt.update(|s, _| s.edit.set_caret(0));
    phone.wait(5.0);
    phone.settle();
    cloud.put(&today(), &(cloud.text(&today()).unwrap() + "- 夜中\n"));
    phone.rt.update(|s, _| s.sync_now());
    phone.until("届かない", |phone| phone.text().contains("夜中"));
    assert_eq!(phone.state().edit.focus, 0);
}

/// 離れるとすぐに送り、裏では何もせず、戻るとすぐに受け取る。
#[test]
fn leaving_sends_at_once() {
    let cloud = Cloud::connected();
    let mut phone = cloud.start();
    phone.until("始まらない", |phone| phone.state().syncing.last.is_some());
    phone.settle();
    phone.typed("すぐに");
    let before = cloud.rounds();
    phone.rt.window_focus(false);
    phone.until("送らない", |_| cloud.text(&today()).is_some_and(|text| text.ends_with("すぐに")));
    phone.settle();
    let after = cloud.rounds();
    assert!(after > before);
    for _ in 0..100 {
        phone.rt.frame(2.0);
    }
    assert_eq!(cloud.rounds(), after, "裏では同期しない");
    cloud.put("PC.md", "PC");
    phone.rt.window_focus(true);
    let file = phone.folder().join("PC.md");
    phone.until("受け取らない", |_| file.exists());
}

/// つながらないまま離れても、文章は端末に残り、つながると送られる。
#[test]
fn text_written_offline_is_sent_later() {
    let cloud = Cloud::connected();
    *cloud.status.lock().unwrap() = Some(0);
    let mut phone = cloud.start();
    phone.typed("圏外");
    phone.rt.window_focus(false);
    phone.wait(5.0);
    phone.settle();
    let file = phone.folder().join(today());
    assert!(fs::read_to_string(&file).unwrap().ends_with("圏外"));
    // アプリが終わらせられた後に、つながった
    let Phone { dir, .. } = phone;
    *cloud.status.lock().unwrap() = None;
    let mut phone = cloud.open(dir);
    phone.until("送らない", |_| cloud.text(&today()).is_some_and(|text| text.ends_with("圏外")));
    assert!(phone.text().ends_with("圏外"));
}

/// 外で変わったばかりのメモは、少し待ってからまとめる。待っている間に離れて、終わらせられても、文章は残る。
#[test]
fn leaving_keeps_text_that_waits_to_be_merged() {
    let mut phone = Phone::start();
    phone.typed("- はじめ\n");
    phone.wait(2.0);
    let file = phone.open_file().to_owned();
    phone.typed("- スマホで書いた\n");
    let outside = fs::read_to_string(&file).unwrap() + "- 外で書いた\n";
    fs::write(&file, outside).unwrap();
    let now = SystemTime::now();
    let everything = |phone: &Phone| {
        fn read(folder: &Path, all: &mut String) {
            for path in fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()) {
                if path.is_dir() {
                    read(&path, all);
                } else {
                    all.push_str(&fs::read_to_string(&path).unwrap_or_default());
                }
            }
        }
        let mut all = String::new();
        read(phone.dir.path(), &mut all);
        all
    };
    phone.leave(now);
    let all = everything(&phone);
    assert!(all.contains("スマホで書いた") && all.contains("外で書いた"), "{all}");
    // 何度離れても、控えは増えない
    let count = phone.count();
    for _ in 0..3 {
        phone.come_back(now + SECOND);
        phone.leave(now);
    }
    assert_eq!(phone.count(), count);
}
