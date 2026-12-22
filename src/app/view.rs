//! 画面の組み立て。
use super::editor::editor;
use super::keys::Command;
use super::state::{Notice, State};
use crate::store::default_folder;
use rune::tok::{self, type_};
use rune::{Color, Cx, El, ScrollSpec, Tx, col, row, text};

const COMMAND: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let t = tok::theme(dark);
    let main = match &s.doc {
        Some(_) => page(s, dark),
        None => welcome(s, dark),
    };
    let mut right = col().grow(1.0).min_w(0.0).h_full();
    if let Some(notice) = &s.notice {
        right = right.child(banner(s, notice, dark));
    }
    let mut root = row().w_full().h_full().fill(t.bg);
    if s.doc.is_some() {
        root = root.child(sidebar(s, dark));
    }
    root = root.child(right.child(main));
    if s.quitting {
        root = root.child(quit_question(s, dark));
    }
    root
}

/// 保存できないまま終了するかの確認。
fn quit_question(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let reason = match &s.notice {
        Some(Notice::SaveFailed(e)) => e.clone(),
        _ => w.save_failed.to_owned(),
    };
    let framed = |b: El| b.focusable(true).border(1.0, t.text_secondary.alpha(0.3));
    let question = col()
        .key("quit-question")
        .role("alertdialog")
        .label(w.quit_title)
        .modal_tx(false, |s: &mut State, tx: &mut Tx| s.keep_editing(tx))
        .center()
        .gap(12.0)
        .padding(24.0)
        .radius(10.0)
        .fill(t.card)
        .border(1.0, t.text_secondary.alpha(0.3))
        .child(text(w.quit_title).font(type_::TITLE).color(t.text))
        .child(text(reason).font(type_::LABEL).color(t.text_secondary).wrap())
        .child(
            row()
                .gap(10.0)
                .child(
                    framed(button("go-back", w.go_back, true, dark))
                        .autofocus()
                        .default_button()
                        .on_press(|s: &mut State, tx: &mut Tx| s.keep_editing(tx)),
                )
                .child(
                    framed(button("quit-anyway", w.quit_anyway, false, dark))
                        .on_press(|s: &mut State, tx: &mut Tx| s.quit_anyway(tx)),
                ),
        );
    row().absolute(0.0, 0.0).w_full().h_full().center().fill(t.bg.alpha(0.7)).child(question)
}

fn button(key: impl Into<String>, label: &str, on: bool, dark: bool) -> El {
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

fn sidebar(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let command = |key: &str, label: &str, shortcut: &str, command: Command| {
        let label =
            if shortcut.is_empty() { label.to_owned() } else { format!("{label}  {COMMAND}{shortcut}") };
        button(key, &label, false, dark)
            .w_full()
            .on_press(move |s: &mut State, tx: &mut Tx| command.run(s, tx))
    };
    let current = s.doc.as_ref().map(|d| &d.path);
    let mut list = col().key("recent").w_full().grow(1.0).min_h(0.0).gap(2.0).scroll(ScrollSpec::default());
    for (n, (path, title)) in s.recent.entries().iter().zip(&s.titles).enumerate() {
        let open = path.clone();
        let item = button(format!("recent-{n}"), title, Some(path) == current, dark);
        list = list.child(item.w_full().on_press(move |s: &mut State| s.open_path(&open)));
    }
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
        .child(text(w.recent).font(type_::LABEL).color(t.text_secondary).px(10.0).pt(14.0).pb(4.0))
        .child(list)
        .child(command("folder", w.choose_folder, "", Command::ChooseFolder))
        .child(command("settings", w.settings, "", Command::Settings))
}

fn page(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let name = s.doc.as_ref().and_then(|d| d.path.file_name()).unwrap_or_default().to_string_lossy();
    let saved = if s.is_saved() { w.saved } else { w.unsaved };
    let status = format!("{name}  ·  {} {}  ·  {saved}", s.edit.text.chars().count(), w.characters);
    let scroll =
        col().key("page").grow(1.0).min_h(0.0).w_full().px(48.0).py(28.0).scroll(ScrollSpec::default());
    col().grow(1.0).min_h(0.0).w_full().child(scroll.child(editor(s, dark))).child(
        row()
            .w_full()
            .h(26.0)
            .px(48.0)
            .center_y()
            .child(text(status).key("status").font(type_::LABEL).color(t.text_secondary).max_lines(1)),
    )
}

/// フォルダを選ぶ画面。
fn welcome(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let framed = |b: El| b.focusable(true).border(1.0, t.text_secondary.alpha(0.3));
    col()
        .grow(1.0)
        .w_full()
        .center()
        .gap(14.0)
        .padding(32.0)
        .child(text(w.welcome).font(type_::TITLE).color(t.text))
        .child(text(w.welcome_detail).font(type_::LABEL).color(t.text_secondary).wrap())
        .child(text(default_folder().display().to_string()).font(type_::LABEL).color(t.text).wrap())
        .child(
            row()
                .gap(10.0)
                .child(
                    framed(button("use-default", w.use_folder, true, dark))
                        .default_button()
                        .on_press(State::use_default_folder),
                )
                .child(
                    framed(button("choose-folder", w.choose_other, false, dark))
                        .on_press(|s: &mut State, tx: &mut Tx| s.ask_for_folder(tx)),
                ),
        )
}

fn banner(s: &State, notice: &Notice, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let with = |message: &str, detail: &str| format!("{message}（{detail}）");
    let message = match notice {
        Notice::SaveFailed(e) => with(w.save_failed, e),
        Notice::OpenFailed(e) => with(w.open_failed, e),
        Notice::NotUtf8 => w.not_utf8.to_owned(),
        Notice::Conflict(copy) => with(w.conflict, &copy.file_name().unwrap_or_default().to_string_lossy()),
        Notice::Deleted => w.deleted.to_owned(),
        Notice::FolderMissing(folder) => with(w.folder_missing, &folder.display().to_string()),
        Notice::ConfigError(e) => with(w.config_error, e),
    };
    row()
        .key("notice")
        .role("alert")
        .w_full()
        .px(48.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .fill(t.press)
        .child(text(message).font(type_::LABEL).color(t.text).wrap().grow(1.0).min_w(0.0))
        .child(button("notice-close", w.close, false, dark).on_press(|s: &mut State| s.notice = None))
}
