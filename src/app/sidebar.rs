//! サイドバーの組み立て。
use super::keys::Command;
use super::state::State;
use rune::tok::{self, type_};
use rune::{Color, El, Icon, ScrollSpec, Tx, col, icon, row, text};
use std::path::PathBuf;

const COMMAND: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };

static PIN: Icon = Icon {
    name: "memo-pin",
    view: 16.0,
    body: r#"<path d="M5.5 2.5H10.5M6.5 2.5V7L4.5 9.5H11.5L9.5 7V2.5M8 9.5V13.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static PINNED: Icon = Icon {
    name: "memo-pinned",
    view: 16.0,
    body: r#"<path d="M5.5 2.5H10.5M6.5 2.5V7L4.5 9.5H11.5L9.5 7V2.5ZM8 9.5V13.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="currentColor"/>"#,
};

pub fn button(key: impl Into<String>, label: &str, on: bool, dark: bool) -> El {
    let t = tok::theme(dark);
    row()
        .key(key.into())
        .role("button")
        .h(30.0)
        .px(10.0)
        .center_y()
        .radius(6.0)
        .fill(if on { t.press } else { Color { a: 0.0, ..t.bg } })
        .hover(t.hover)
        .child(
            text(label.to_owned())
                .font(type_::LABEL)
                .color(if on { t.text } else { t.text_secondary })
                .max_lines(1),
        )
}

pub fn sidebar(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let command = |key: &str, label: &str, shortcut: &str, command: Command| {
        let label =
            if shortcut.is_empty() { label.to_owned() } else { format!("{label}  {COMMAND}{shortcut}") };
        button(key, &label, false, dark)
            .w_full()
            .on_press(move |s: &mut State, tx: &mut Tx| command.run(s, tx))
    };
    col()
        .key("side")
        .w(210.0)
        .h_full()
        .padding(12.0)
        .gap(2.0)
        .fill(t.card)
        .child(command("today", w.today, "D", Command::Today))
        .child(command("new", w.new_note, "N", Command::New))
        .child(command("open", w.open, "O", Command::Open))
        .child(lists(s, dark))
        .child(command("folder", w.choose_folder, "", Command::ChooseFolder))
        .child(command("settings", w.settings, "", Command::Settings))
}

/// ピン留めと、最近開いたファイル。
fn lists(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let mut list = col().key("lists").w_full().grow(1.0).min_h(0.0).gap(2.0).scroll(ScrollSpec::default());
    for (kind, heading, notes) in [("pinned", w.pinned, &s.pinned), ("recent", w.recent, &s.titles)] {
        if kind == "pinned" && notes.is_empty() {
            continue;
        }
        list = list.child(text(heading).font(type_::LABEL).color(t.text_secondary).px(10.0).pt(14.0).pb(4.0));
        for (n, note) in notes.iter().enumerate() {
            list = list.child(note_row(s, kind, n, note, dark));
        }
    }
    list
}

/// メモの行。右端のピンで、ピン留めを付け外しする。
fn note_row(s: &State, kind: &str, n: usize, (path, title): &(PathBuf, String), dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let current = s.doc.as_ref().is_some_and(|d| d.path == *path);
    let pinned = kind == "pinned";
    let (open, pin) = (path.clone(), path.clone());
    let mark = icon(if pinned { &PINNED } else { &PIN }, 14.0).color(t.text_secondary);
    row()
        .w_full()
        .h(30.0)
        .hover_group()
        .child(
            button(format!("{kind}-{n}"), title, current, dark)
                .w_full()
                .pr(30.0)
                .on_press(move |s: &mut State| s.open_path(&open)),
        )
        .child(
            row()
                .key(format!("pin-{kind}-{n}"))
                .role("button")
                .label(format!("{} {title}", if pinned { w.unpin } else { w.pin }))
                .absolute(158.0, 3.0)
                .size(24.0, 24.0)
                .center()
                .radius(5.0)
                .hover(t.hover)
                .group_opacity(if pinned { 1.0 } else { 0.0 }, 1.0)
                .child(mark)
                .on_press(move |s: &mut State| s.toggle_pin(&pin)),
        )
}
