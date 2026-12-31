//! ショートカットとメニュー。
use super::state::State;
use crate::i18n::Lang;
use rune::{Key, KeyEvent, MenuItem, Tx};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Today,
    New,
    GoToNote,
    Open,
    ChooseFolder,
    Settings,
    CopyRich,
    PastePlain,
    Bold,
    Italic,
    ToggleSidebar,
    FloatOnTop,
    Search,
    Find,
    FindNext,
    FindPrevious,
    Replace,
    Emoji,
    Shortcuts,
    Task,
    Link,
    Indent,
    Outdent,
    DeleteLines,
    Save,
    Back,
    Forward,
}

impl Command {
    fn of(ev: &KeyEvent) -> Option<Command> {
        use Command::{
            Back, Bold, CopyRich, DeleteLines, Emoji, Find, FindNext, FindPrevious, FloatOnTop, Forward,
            GoToNote, Indent, Italic, Link, New, Open, Outdent, PastePlain, Replace, Save, Search, Settings,
            Shortcuts, Task, Today, ToggleSidebar,
        };
        let plain = [
            ('d', DeleteLines),
            ('n', New),
            ('o', GoToNote),
            (',', Settings),
            ('b', Bold),
            ('i', Italic),
            ('e', Emoji),
            ('f', Find),
            ('g', FindNext),
            ('/', Shortcuts),
            ('l', Task),
            ('k', Link),
            (']', Indent),
            ('[', Outdent),
            ('s', Save),
            ('\\', ToggleSidebar),
            // 日本語配列では、同じ場所のキーが ¥ になる。
            ('¥', ToggleSidebar),
        ];
        let shifted = [
            ('c', CopyRich),
            ('v', PastePlain),
            ('f', Search),
            ('g', FindPrevious),
            ('t', FloatOnTop),
            ('d', Today),
            ('o', Open),
            ('k', DeleteLines),
        ];
        // macOS の ⌘H はアプリを隠すキーなので、置換は ⌥⌘F にする。
        let replaces = if cfg!(target_os = "macos") {
            ev.is_command('f') && ev.mods.alt && !ev.mods.shift
        } else {
            ev.is_command('h') && !ev.mods.alt && !ev.mods.shift
        };
        if replaces {
            return Some(Replace);
        }
        if ev.mods.cmd && ev.mods.alt && !ev.mods.shift {
            match ev.key {
                Key::Left => return Some(Back),
                Key::Right => return Some(Forward),
                _ => {}
            }
        }
        let table: &[(char, Command)] = match (ev.mods.alt, ev.mods.shift) {
            (true, _) => return None,
            (_, true) => &shifted,
            _ => &plain,
        };
        table.iter().find_map(|&(c, command)| ev.is_command(c).then_some(command))
    }

    pub fn run(self, s: &mut State, tx: &mut Tx) {
        let now = super::state::now();
        match self {
            Command::Today => s.open_today(now.date()),
            Command::New => s.new_note(),
            Command::GoToNote => s.toggle_switcher(tx),
            Command::Open => s.ask_for_file(tx),
            Command::ChooseFolder => s.ask_for_folder(tx),
            Command::Settings => s.open_settings(tx),
            Command::CopyRich => s.copy_rich(tx),
            Command::PastePlain => s.paste_plain(tx),
            Command::Bold => s.wrap("**"),
            Command::Italic => s.wrap("*"),
            Command::ToggleSidebar => s.toggle_sidebar(),
            Command::FloatOnTop => s.toggle_float(tx),
            Command::Search => s.start_search(),
            Command::Find => s.start_within(),
            Command::Replace => s.start_replacing(),
            Command::FindNext => s.step_match(true, tx),
            Command::FindPrevious => s.step_match(false, tx),
            Command::Emoji => s.toggle_emoji(tx),
            Command::Shortcuts => s.toggle_shortcuts(),
            Command::Task => s.toggle_tasks(),
            Command::Link => s.make_link(),
            Command::Indent => s.indent_lines(false),
            Command::Outdent => s.indent_lines(true),
            Command::DeleteLines => s.delete_lines(),
            // 変換中の文字は、確定してから自動で保存される。
            Command::Save if s.is_composing() => {}
            Command::Save => s.save_now(),
            Command::Back => s.travel(false),
            Command::Forward => s.travel(true),
        }
    }
}

/// どこにフォーカスがあっても先に受ける。true なら入力欄には渡さない。
pub fn capture(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.quitting {
        return false;
    }
    if s.popup.is_some() {
        return s.popup_key(ev, Command::of(ev), tx);
    }
    if !s.is_composing() && s.picked_key(ev) {
        return true;
    }
    match Command::of(ev) {
        Some(command) => {
            command.run(s, tx);
            true
        }
        // Rune の入力欄は Esc でフォーカスを外し、続きの入力が失われる。
        None if ev.key != Key::Escape || !s.takes_key(ev) => false,
        None if s.is_phone => s.go_back(),
        None => {
            if s.within.open && !s.find.query.focused {
                s.end_within();
            } else if s.find.is_on() || s.find.query.focused {
                s.end_search();
            }
            true
        }
    }
}

/// macOS のメニュー。キーは `capture` が先に受けるので、ここでは表示が主になる。
pub fn menus(lang: Lang, floating: bool) -> Vec<MenuItem<State>> {
    if !cfg!(target_os = "macos") {
        return vec![];
    }
    let w = lang.words();
    let item = |menu: &str, title: &str, keys: &str, action: fn(&mut State, &mut Tx)| {
        let item = MenuItem::new(title, action).menu(menu).keys_first();
        match keys.parse() {
            Ok(shortcut) => item.key_equivalent(shortcut),
            Err(_) => item,
        }
    };
    vec![
        item(w.menu_file, w.today, "mod+shift+d", |s, tx| Command::Today.run(s, tx)),
        item(w.menu_file, w.new_note, "mod+n", |s, tx| Command::New.run(s, tx)),
        item(w.menu_file, w.open, "mod+o", |s, tx| Command::GoToNote.run(s, tx)),
        item(w.menu_file, w.open_other, "mod+shift+o", |s, tx| Command::Open.run(s, tx)),
        item(w.menu_file, w.choose_folder, "", |s, tx| Command::ChooseFolder.run(s, tx)),
        item(w.menu_file, w.settings, "mod+,", |s, tx| Command::Settings.run(s, tx)),
        item(w.menu_view, w.go_back_note, "mod+alt+left", |s, tx| Command::Back.run(s, tx)),
        item(w.menu_view, w.go_forward, "mod+alt+right", |s, tx| Command::Forward.run(s, tx)),
        item(w.menu_view, w.find, "mod+f", |s, tx| Command::Find.run(s, tx)),
        item(w.menu_view, w.find_next, "mod+g", |s, tx| Command::FindNext.run(s, tx)),
        item(w.menu_view, w.find_previous, "mod+shift+g", |s, tx| Command::FindPrevious.run(s, tx)),
        item(w.menu_view, w.replace_in_note, "mod+alt+f", |s, tx| Command::Replace.run(s, tx)),
        item(w.menu_view, w.search, "mod+shift+f", |s, tx| Command::Search.run(s, tx)),
        item(w.menu_view, w.toggle_sidebar, "mod+\\", |s, tx| Command::ToggleSidebar.run(s, tx)),
        item(w.menu_view, w.shortcuts, "mod+/", |s, tx| Command::Shortcuts.run(s, tx)),
        item(w.menu_format, w.bold, "mod+b", |s, tx| Command::Bold.run(s, tx)),
        item(w.menu_format, w.italic, "mod+i", |s, tx| Command::Italic.run(s, tx)),
        item(w.menu_format, w.link, "mod+k", |s, tx| Command::Link.run(s, tx)),
        item(w.menu_format, w.task, "mod+l", |s, tx| Command::Task.run(s, tx)),
        item(w.menu_format, w.delete_line, "mod+d", |s, tx| Command::DeleteLines.run(s, tx)),
        item(w.menu_format, w.copy_rich, "mod+shift+c", |s, tx| Command::CopyRich.run(s, tx)),
        item(w.menu_format, w.paste_plain, "mod+shift+v", |s, tx| Command::PastePlain.run(s, tx)),
        item(w.menu_format, w.emoji, "mod+e", |s, tx| Command::Emoji.run(s, tx)),
        // OS が用意する「ウインドウ」メニューの、「閉じる」の次に置く。
        item("Window", w.float_on_top, "mod+shift+t", |s, tx| Command::FloatOnTop.run(s, tx))
            .after("performClose:")
            .checked(floating),
    ]
}
