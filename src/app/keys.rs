//! ショートカットとメニュー。
use super::state::State;
use crate::i18n::Lang;
use rune::{App, Key, KeyEvent, MenuItem, Tx};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Today,
    New,
    Open,
    ChooseFolder,
    Settings,
}

impl Command {
    fn of(ev: &KeyEvent) -> Option<Command> {
        if ev.mods.alt || ev.mods.shift {
            return None;
        }
        [('d', Command::Today), ('n', Command::New), ('o', Command::Open), (',', Command::Settings)]
            .into_iter()
            .find_map(|(c, command)| ev.is_command(c).then_some(command))
    }

    pub fn run(self, s: &mut State, tx: &mut Tx) {
        let now = chrono::Local::now().naive_local();
        match self {
            Command::Today => s.open_today(now.date()),
            Command::New => s.new_note(now),
            Command::Open => s.ask_for_file(tx),
            Command::ChooseFolder => s.ask_for_folder(tx),
            Command::Settings => s.open_settings(tx),
        }
    }
}

/// どこにフォーカスがあっても先に受ける。true なら入力欄には渡さない。
pub fn capture(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match Command::of(ev) {
        Some(command) => {
            command.run(s, tx);
            true
        }
        // Rune の入力欄は Esc でフォーカスを外し、続きの入力が失われる。
        None => ev.key == Key::Escape && s.takes_key(ev),
    }
}

/// macOS のメニュー。キーは `capture` が先に受けるので、ここでは表示が主になる。
pub fn menus(app: App<State>, lang: Lang) -> App<State> {
    if !cfg!(target_os = "macos") {
        return app;
    }
    let w = lang.words();
    let item = |menu: &str, title: &str, keys: &str, action: fn(&mut State, &mut Tx)| {
        let item = MenuItem::new(title, action).menu(menu).keys_first();
        match keys.parse() {
            Ok(shortcut) => item.key_equivalent(shortcut),
            Err(_) => item,
        }
    };
    app.menu_item(item(w.menu_file, w.today, "mod+d", |s, tx| Command::Today.run(s, tx)))
        .menu_item(item(w.menu_file, w.new_note, "mod+n", |s, tx| Command::New.run(s, tx)))
        .menu_item(item(w.menu_file, w.open, "mod+o", |s, tx| Command::Open.run(s, tx)))
        .menu_item(item(w.menu_file, w.choose_folder, "", |s, tx| Command::ChooseFolder.run(s, tx)))
        .menu_item(item(w.menu_file, w.settings, "mod+,", |s, tx| Command::Settings.run(s, tx)))
}
