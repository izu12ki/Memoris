//! 本文の上に開くもの。絵文字の一覧、キーの一覧、メモを探す一覧。
use super::emoji::{self, Picker};
use super::keys::Command;
use super::sidebar::FINGER;
use super::state::State;
use super::switcher::{self, Switcher};
use super::within;
use rune::tok::{self, type_};
use rune::{Align, Color, El, Icon, Key, KeyEvent, ScrollSpec, Side, TextEdit, Tx, col, el, icon, row, text};

const HELP: &str = "shortcuts";

static QUESTION: Icon = Icon {
    name: "memo-help",
    view: 16.0,
    body: r#"<path d="M14 8A6 6 0 1 1 2 8A6 6 0 0 1 14 8ZM6.3 6.4A1.75 1.75 0 1 1 8.7 8C8.2 8.25 8 8.5 8 9.1M8 11.2V11.25" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub struct Popup {
    pub(super) kind: Kind,
    /// 開く前に打っていた、検索の欄。閉じたらそこに戻る。
    from: Option<Field>,
}

#[derive(Clone, Copy)]
enum Field {
    Search,
    Within,
    Replacement,
}

pub(super) enum Kind {
    Emoji(Box<Picker>),
    Shortcuts,
    Switcher(Box<Switcher>),
}

impl Popup {
    /// 探す言葉の欄。
    pub(super) fn query(&self) -> Option<&TextEdit> {
        match &self.kind {
            Kind::Emoji(picker) => Some(&picker.query),
            Kind::Switcher(switcher) => Some(&switcher.query),
            Kind::Shortcuts => None,
        }
    }

    pub(super) fn view(&self, s: &State, window: f32, dark: bool) -> El {
        match &self.kind {
            Kind::Emoji(picker) => emoji::view(s, picker, window, dark),
            Kind::Shortcuts => shortcuts(s, window, dark),
            Kind::Switcher(switcher) => switcher::view(s, switcher, window, dark),
        }
    }
}

impl State {
    pub fn toggle_emoji(&mut self, tx: &mut Tx) {
        if self.doc.is_none() {
            return;
        }
        if matches!(&self.popup, Some(Popup { kind: Kind::Emoji(_), .. })) {
            return self.close_popup();
        }
        let caret = ["editor", "cell-editor", "search", within::FIELD, within::REPLACEMENT];
        let caret = caret.into_iter().find_map(|key| tx.input_caret(key));
        let picker = Picker::open(caret, &self.emoji_file(), self.lang);
        self.open_popup(Kind::Emoji(Box::new(picker)));
        tx.focus(emoji::SEARCH, false);
    }

    pub fn toggle_shortcuts(&mut self) {
        if matches!(&self.popup, Some(Popup { kind: Kind::Shortcuts, .. })) {
            self.close_popup();
        } else if self.doc.is_some() {
            self.open_popup(Kind::Shortcuts);
        }
    }

    pub(super) fn open_popup(&mut self, kind: Kind) {
        self.close_popup();
        let from = if self.find.query.focused {
            Some(Field::Search)
        } else {
            let replacement = self.within.replacement.focused.then_some(Field::Replacement);
            self.within.query.focused.then_some(Field::Within).or(replacement)
        };
        self.finish_typing();
        self.find.query.finish_composition();
        self.stop_writing();
        self.find.query.focused = false;
        self.within.query.finish_composition();
        self.within.query.focused = false;
        self.within.replacement.finish_composition();
        self.within.replacement.focused = false;
        self.popup = Some(Popup { kind, from });
        self.stirred();
    }

    /// 閉じて、開く前に書いていたところに戻る。
    pub fn close_popup(&mut self) {
        let Some(popup) = self.popup.take() else { return };
        self.focus_editor();
        if self.is_phone {
            // ボタンを押したときに、キーボードは閉じている。
            self.stop_writing();
        }
        if let Some(field) = popup.from {
            self.stop_writing();
            match field {
                Field::Search => self.find.query.focused = true,
                Field::Within => self.within.query.focused = true,
                Field::Replacement => self.within.replacement.focused = true,
            }
        }
        self.stirred();
    }

    /// 開いている間のキー。ほかのショートカットは、閉じてから動かす。
    pub(super) fn popup_key(&mut self, ev: &KeyEvent, command: Option<Command>, tx: &mut Tx) -> bool {
        let Some(popup) = &self.popup else { return false };
        if popup.query().is_some_and(TextEdit::is_composing) {
            return false;
        }
        match command {
            // 同じキーなら、閉じるだけになる。
            Some(command @ (Command::Emoji | Command::Shortcuts | Command::GoToNote)) => {
                command.run(self, tx)
            }
            Some(command) => {
                self.close_popup();
                command.run(self, tx);
            }
            None if ev.key == Key::Escape => self.close_popup(),
            None => return false,
        }
        true
    }
}

/// 右下の、キーの一覧を出すボタン。
pub(super) fn help_button(s: &State, dark: bool) -> El {
    let t = tok::theme(dark);
    let w = s.words();
    let button = row().key(HELP).role("button");
    let button = if s.is_phone {
        button.label(w.writing).size(FINGER, FINGER)
    } else {
        button.label(w.shortcuts).help(format!("{}  {}", w.shortcuts, keys("⌘/"))).size(26.0, 26.0)
    };
    button
        .center()
        .radius(6.0)
        .hover(t.hover)
        .child(icon(&QUESTION, 16.0).color(t.text_secondary))
        .on_press(State::toggle_shortcuts)
}

/// 開くものに共通の枠。外を押すと閉じる。
pub(super) fn card(key: &str, label: &str, dark: bool) -> El {
    let t = tok::theme(dark);
    col()
        .key(key.to_owned())
        .role("dialog")
        .label(label.to_owned())
        .modal(true, State::close_popup)
        .radius(10.0)
        .fill(t.card)
        .border(1.0, t.text_secondary.alpha(0.3))
        .shadow(6.0, 24.0, Color::BLACK.alpha(0.2))
}

/// キーの一覧。スマホでは、書き方の一覧。
fn shortcuts(s: &State, window: f32, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let (title, lines) =
        if s.is_phone { (w.writing, &w.writing_list[..]) } else { (w.shortcuts, &w.shortcut_list[..]) };
    let mut list = col()
        .key("shortcut-list")
        .w_full()
        // 題名と、下のボタンの分を除いた高さ。
        .max_h(window - 100.0)
        .min_h(0.0)
        .px(16.0)
        .pb(10.0)
        .scroll(ScrollSpec::default());
    for (n, (chord, action)) in lines.iter().enumerate() {
        if n > 0 {
            list = list.child(el().w_full().h(1.0).fill(t.separator));
        }
        let chord = text(keys(chord)).font(type_::LABEL).color(t.text).wrap();
        let action = text(*action).font(type_::LABEL).color(t.text_secondary).wrap().grow(1.0).min_w(0.0);
        list = list.child(
            row().w_full().py(6.0).gap(12.0).center_y().child(row().w(112.0).child(chord)).child(action),
        );
    }
    let card = card("shortcuts-card", title, dark);
    let title = text(title).font(type_::BODY).color(t.text);
    card.w(400.0).child(row().w_full().px(16.0).pt(14.0).pb(8.0).child(title)).child(list).anchored_fit(
        HELP,
        Side::Top,
        Align::End,
        6.0,
    )
}

/// macOS でなければ、キーの記号を名前にする。
fn keys(chord: &str) -> String {
    if cfg!(target_os = "macos") {
        return chord.to_owned();
    }
    chord
        .replace("⌘ + ", "Ctrl + ")
        .replace("⌘-", "Ctrl-")
        // Windows と Linux では、置換は Ctrl+H が標準。
        .replace("⌥⌘F", "Ctrl+H")
        .replace("⇧⌘", "Ctrl+Shift+")
        .replace("⌥⌘", "Ctrl+Alt+")
        .replace('⌥', "Alt+")
        .replace('⌘', "Ctrl+")
        .replace('⇧', "Shift+")
}
