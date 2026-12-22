//! サイドバーの組み立て。
use super::keys::Command;
use super::state::State;
use rune::tok::{self, type_};
use rune::{Color, El, Icon, ScrollSpec, Tx, col, icon, row, text};
use std::path::PathBuf;

const COMMAND: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };

/// 上端の帯の高さ。
const BAR: f32 = 36.0;

static SIDEBAR: Icon = Icon {
    name: "memo-sidebar",
    view: 16.0,
    body: r#"<path d="M3.5 3H12.5A1.5 1.5 0 0 1 14 4.5V11.5A1.5 1.5 0 0 1 12.5 13H3.5A1.5 1.5 0 0 1 2 11.5V4.5A1.5 1.5 0 0 1 3.5 3ZM6.5 3V13" stroke="currentColor" stroke-width="1.2" stroke-linejoin="round" fill="none"/>"#,
};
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

/// 窓の上端の帯。つかんで窓を動かせる。`toggle` は信号ボタンの右端で、あればその右に開閉のボタンを置く。
pub fn bar(s: &State, toggle: Option<f32>, dark: bool) -> El {
    let t = tok::theme(dark);
    let bar = row().w_full().h(BAR).center_y().window_drag();
    let Some(inset) = toggle else { return bar };
    bar.pl(inset.max(4.0) + 8.0).child(
        row()
            .key("toggle-sidebar")
            .role("button")
            .label(s.words().toggle_sidebar)
            .size(28.0, 26.0)
            .center()
            .radius(6.0)
            .hover(t.hover)
            .child(icon(&SIDEBAR, 16.0).color(t.text_secondary))
            .on_press(State::toggle_sidebar),
    )
}

pub fn sidebar(s: &State, inset: f32, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let command = |key: &str, label: &str, shortcut: &str, command: Command| {
        let label =
            if shortcut.is_empty() { label.to_owned() } else { format!("{label}  {COMMAND}{shortcut}") };
        button(key, &label, false, dark)
            .w_full()
            .on_press(move |s: &mut State, tx: &mut Tx| command.run(s, tx))
    };
    let body = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(12.0)
        .pb(12.0)
        .gap(2.0)
        .child(command("today", w.today, "D", Command::Today))
        .child(command("new", w.new_note, "N", Command::New))
        .child(command("open", w.open, "O", Command::Open))
        .child(lists(s, dark))
        .child(command("folder", w.choose_folder, "", Command::ChooseFolder))
        .child(command("settings", w.settings, "", Command::Settings));
    col().key("side").w(210.0).h_full().fill(t.card).child(bar(s, Some(inset), dark)).child(body)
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
