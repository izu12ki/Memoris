//! スマホの配置を、窓を出さずに確かめる。
use memoris::app::{self, Notice, State};
use rune::{Env, Ime, Runtime};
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
}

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
