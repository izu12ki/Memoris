//! スマホの設定のページ。項目は PC の設定の窓と同じもので、スマホで効くものだけを出す。
use super::settings::{Tab, appearance, editing, framed, item, language, page, words};
use super::settings_sync;
use super::sidebar::{FINGER, button, touch, touch_field};
use super::state::State;
use super::trash;
use super::update::VERSION;
use super::view::{hidden, inside};
use crate::store::is_new_daily_name;
use rune::tok::{self, type_};
use rune::{Cx, El, TextEdit, Tx, col, row, text, text_input};
use std::path::{Component, Path};

/// 今日のノートのフォルダの名前を打つ欄。
pub(super) struct DailyField {
    edit: TextEdit,
    /// 使えない名前だった。
    is_refused: bool,
}

impl DailyField {
    pub(super) fn new(name: &str) -> DailyField {
        DailyField { edit: TextEdit::new(name), is_refused: false }
    }

    pub(super) fn is_composing(&self) -> bool {
        self.edit.is_composing()
    }
}

impl State {
    /// 打った名前に決める。使えない名前なら、前のまま。
    pub(super) fn set_daily(&mut self, tx: &mut Tx) {
        let field = &mut self.daily_field;
        field.edit.finish_composition();
        let name = field.edit.text.trim();
        if name == self.config.daily {
            field.is_refused = false;
            return;
        }
        field.is_refused = !is_new_daily_name(name);
        if field.is_refused {
            return;
        }
        let name = tidy(name);
        self.daily_field = DailyField::new(&name);
        self.configure(tx, |c| c.daily = name);
    }
}

/// `./a//b/` を `a/b` にする。メモのフォルダそのものなら `.`。
fn tidy(name: &str) -> String {
    let parts = Path::new(name).components().filter_map(|part| match part {
        Component::Normal(part) => part.to_str(),
        _ => None,
    });
    let name = parts.collect::<Vec<_>>().join("/");
    if name.is_empty() { ".".to_owned() } else { name }
}

pub(super) fn view(s: &State, cx: &mut Cx<State>, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    if let Some(open) = &s.trash {
        return inside(trash::view(s, open, dark), hidden(s, cx), t.bg);
    }
    let back = touch(button("settings-back", &format!("‹  {}", w.settings_title), false, dark), s)
        .label(w.close)
        .on_press(|_: &mut State, tx: &mut Tx| tx.close_window());
    // ドイツ語などでは、1 行に並ばない
    let mut tabs = row().w_full().flex_wrap().px(16.0).gap(4.0);
    for (key, label, tab) in [
        ("tab-general", w.general, Tab::General),
        ("tab-appearance", w.appearance, Tab::Appearance),
        ("tab-editor", w.editor, Tab::Editor),
        ("tab-sync", w.sync.tab, Tab::Sync),
    ] {
        let is_on = s.settings_tab == tab;
        tabs = tabs.child(touch(button(key, label, is_on, dark), s).min_w(FINGER).justify_center().on_press(
            move |s: &mut State| {
                s.settings_tab = tab;
                s.choosing = None;
            },
        ));
    }
    let rows = match s.settings_tab {
        Tab::Appearance => appearance(s, dark),
        Tab::Editor => editing(s, dark),
        Tab::Sync => settings_sync::rows(s, dark),
        Tab::General => vec![
            item(&format!("{} {VERSION}", w.version), "", row(), dark),
            language(s, dark),
            daily_folder(s, dark),
            deleted_notes(s, dark),
        ],
    };
    let page = page(s, rows, dark).w_full().min_h(0.0).padding(16.0);
    let top = row().w_full().h(48.0).px(6.0).center_y().child(back);
    inside(col().w_full().child(top).child(tabs).child(page), hidden(s, cx), t.bg)
}

fn deleted_notes(s: &State, dark: bool) -> El {
    let w = s.words();
    let open = touch(framed("open-trash", w.open_file, dark), s).on_press(State::open_trash);
    item(w.deleted_notes, w.deleted_notes_detail, open, dark)
}

fn daily_folder(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let input = text_input(&s.daily_field.edit, type_::BODY)
        .key("daily-folder")
        .label(w.daily_folder)
        .single_line()
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.daily_field.edit)
        .on_input_change(|s: &mut State, _| {
            s.stirred();
            s.daily_field.is_refused = false;
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .on_submit(State::set_daily)
        .on_focus_change(|s: &mut State, is_focused, tx: &mut Tx| {
            if !is_focused {
                s.set_daily(tx);
            }
        })
        .caret_blink(s.caret_blinks());
    let field = row().w_full().h(FINGER).px(10.0).center_y().radius(6.0).fill(t.text.alpha(0.06));
    let mut block = col()
        .w_full()
        .py(12.0)
        .gap(8.0)
        .child(words(w.daily_folder, w.daily_folder_detail, dark))
        .child(field.child(touch_field(input, s)));
    if s.daily_field.is_refused {
        let why = text(w.bad_daily_folder).key("daily-refused").role("alert").font(type_::LABEL);
        block = block.child(why.color(t.text).wrap());
    }
    block
}
