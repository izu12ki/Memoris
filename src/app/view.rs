//! 画面の組み立て。
use super::editor::editor;
use super::popup::help_button;
use super::settings_sync;
use super::sidebar::{FINGER, SIDE, bar, button, sidebar, touch, with_file_menu};
use super::state::{Notice, State};
use super::table::GUTTER;
use super::within::find_bar;
use crate::i18n::Words;
use crate::store::default_folder;
use crate::sync::Answer;
use rune::tok::{self, type_};
use rune::{BackGestureEvent, Color, Cx, DragAutoScroll, El, ScrollSpec, Tx, col, el, row, text};
use std::path::Path;

/// スマホで、上下の帯を出しても本文を読める高さ。
const ROOM_FOR_BARS: f32 = 200.0;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.dark(cx.system_dark());
    let t = tok::theme(dark);
    let side = s.doc.is_some() && s.sidebar_open;
    let hidden = hidden(s, cx);
    let [top, right, bottom, left] = hidden;
    // 横に向けてキーボードを出したときなど。書いている行を見せるために、上下の帯をしまう。
    let is_low = s.is_phone && cx.keyboard_inset() > 0.0 && cx.window_height() - top - bottom < ROOM_FOR_BARS;
    let notice = s.notice.as_ref().map(|notice| banner(s, notice, is_low, dark));
    let question = s.syncing.question().filter(|_| !is_low).map(|count| many_gone(s, count, dark));
    let deleted = s.undo.as_ref().filter(|_| !is_low).map(|_| note_deleted(s, dark));
    let strips = notice.into_iter().chain(question).chain(deleted).collect();
    let mut root = row().w_full().h_full().fill(t.bg);
    if s.is_phone && side {
        root = root.child(sidebar(s, 0.0, strips, dark));
    } else {
        let main = match &s.doc {
            Some(_) => {
                page(s, cx.window_width() - left - right - if side { SIDE } else { 0.0 }, is_low, dark)
            }
            // フォルダを作れなかった。選び直せないので、知らせだけを出す。
            None if s.is_phone => el().grow(1.0),
            None => welcome(s, dark),
        };
        if side {
            root = root.child(sidebar(s, cx.titlebar_inset(), vec![], dark));
        }
        let toggle = s.doc.is_some() && !side;
        let top = (!is_low).then(|| bar(s, toggle.then(|| cx.titlebar_inset()), dark));
        root = root.child(col().grow(1.0).min_w(0.0).h_full().children(top).children(strips).child(main));
    }
    if let Some(popup) = &s.popup {
        root = root.child(popup.view(s, cx.window_height() - top - bottom, dark));
    }
    if s.holds_row() {
        // 端を越えて、下の欄や上の帯までマウスが出ても、続けて動かす。
        root = root.hit().wheel_scrolls("page");
    }
    if s.quitting {
        root = root.child(quit_question(s, dark));
    }
    if !s.is_phone {
        return root;
    }
    if s.can_go_back() {
        // Android 13 からは、閉じるものがあると知らせておかないと、戻るボタンが届かない。
        root = root.on_back_gesture(|s: &mut State, gesture, _| {
            gesture == BackGestureEvent::Committed && s.go_back()
        });
    }
    inside(root, hidden, if side { t.card } else { t.bg })
}

/// OS の帯とキーボードに隠れるところ。上、右、下、左。
pub(super) fn hidden(s: &State, cx: &mut Cx<State>) -> [f32; 4] {
    if !s.is_phone {
        return [0.0; 4];
    }
    let [top, right, bottom, left] = cx.safe_area();
    [top, right, bottom.max(cx.keyboard_inset()), left]
}

/// `hidden` の内側に `page` を置き、外側は `fill` で塗る。
pub(super) fn inside(page: El, [top, right, bottom, left]: [f32; 4], fill: Color) -> El {
    col().w_full().h_full().pt(top).pr(right).pb(bottom).pl(left).fill(fill).child(page.grow(1.0).min_h(0.0))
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

/// `width` は、サイドバーを除いた幅。
fn page(s: &State, width: f32, is_low: bool, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let name = s.doc.as_ref().and_then(|d| d.path.file_name()).unwrap_or_default().to_string_lossy();
    let saved = if s.is_saved() { w.saved } else { w.unsaved };
    let status = format!("{name}  ·  {} {}  ·  {saved}", s.edit.text.chars().count(), w.characters);
    let (margin, height, help) = if s.is_phone { (20.0, FINGER, FINGER) } else { (48.0, 30.0, 26.0) };
    // 両端の余白と、「?」と、その間の空き
    let room = width - margin - 8.0 - help - 3.0 * 12.0;
    let sync = settings_sync::status(s, room, &name, &status, dark);
    let mut status =
        text(status).key("status").font(type_::LABEL).color(t.text_secondary).truncate().min_w(0.0);
    if let Some(doc) = &s.doc {
        status = with_file_menu(status, &doc.path, s);
    }
    // 行をつかんで上か下の端に寄せたら、続きを見せる。動かし始めてからでは、間に合わない。
    let edge = DragAutoScroll::default().on_pointer_drag(s.holds_row());
    let scroll = col()
        .key("page")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .pl(margin - GUTTER)
        .pr(margin)
        .pt(6.0)
        .scroll(ScrollSpec::default())
        .scroll_drag_auto_scroll(edge);
    // 本文より下の余白。押すと、本文の最後に移る。
    let below = el().key("below").w_full().grow(1.0).min_h(28.0).on_press(State::press_below);
    // 名前がないと、上に帯や知らせが増減するたびに入力欄が作り直され、閉じたキーボードがまた出る。
    let mut page = col().grow(1.0).min_h(0.0).w_full();
    if s.is_phone {
        page = page.key("main");
    }
    if s.within.open {
        page = page.child(find_bar(s, dark));
    }
    let page = page.child(scroll.child(editor(s, dark)).child(below));
    if is_low {
        return page;
    }
    page.child(
        row()
            .w_full()
            .h(height)
            .pl(margin)
            .pr(8.0)
            .gap(12.0)
            .center_y()
            .child(status)
            .child(el().grow(1.0))
            .children(sync)
            .child(help_button(s, dark)),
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

impl Notice {
    pub(super) fn message(&self, w: &Words) -> String {
        let name = |copy: &Path| copy.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match self {
            Notice::SaveFailed(e) => with(w.save_failed, e),
            Notice::RenameFailed(e) => with(w.rename_failed, e),
            Notice::OpenFailed(e) => with(w.open_failed, e),
            Notice::PageNotOpened(url) => format!("{} {url}", w.page_not_opened),
            Notice::NotUtf8 => w.not_utf8.to_owned(),
            Notice::Conflict(copy) => with(w.conflict, &name(copy)),
            Notice::Kept(copy) => with(w.kept, &name(copy)),
            Notice::SyncConflict(copy) => with(w.sync_conflict, &name(copy)),
            Notice::Deleted => w.deleted.to_owned(),
            Notice::NotDeleted(e) => with(w.not_deleted, e),
            Notice::NotRestored(e) => with(w.not_restored, e),
            Notice::FolderMissing(folder) => with(w.folder_missing, &folder.display().to_string()),
            Notice::ConfigError(e) => with(w.config_error, e),
            Notice::ConfigNotSaved(e) => with(w.config_not_saved, e),
            Notice::PinFailed(e) => with(w.pin_failed, e),
            Notice::ImageFailed(e) => with(w.image_failed, e),
            Notice::ImageNotCopied(e) => with(w.image_not_copied, e),
            Notice::RemovedElsewhere => w.removed_elsewhere.to_owned(),
            Notice::KeyNotForgotten(e) => with(w.key_not_forgotten, e),
            Notice::NotDisconnected { url, key } => {
                format!("{} {}", with(w.config_not_saved, url), with(w.key_not_forgotten, key))
            }
        }
    }
}

/// 文の後に、OS の言葉やファイル名を添える。
pub(super) fn with(message: &str, detail: &str) -> String {
    format!("{message}（{detail}）")
}

/// `is_low` なら、1 行に収める。
fn banner(s: &State, notice: &Notice, is_low: bool, dark: bool) -> El {
    let w = s.words();
    let close = touch(button("notice-close", w.close, false, dark), s).on_press(State::dismiss);
    strip(s, "notice", notice.message(w), is_low, close, dark)
}

/// 本文の上に出す、閉じられる 1 行。
fn strip(s: &State, key: &'static str, message: String, is_low: bool, close: El, dark: bool) -> El {
    let t = tok::theme(dark);
    let message = text(message).font(type_::LABEL).color(t.text).grow(1.0).min_w(0.0);
    let message = if is_low { message.truncate() } else { message.wrap() };
    let line = row().w_full().gap(12.0).center_y().child(message).child(close);
    col()
        .key(key)
        .role("alert")
        .w_full()
        .px(if s.is_phone { 20.0 } else { 48.0 })
        .py(if is_low { 0.0 } else { 8.0 })
        .gap(8.0)
        .fill(t.press)
        .child(line)
}

/// 消したばかりのメモを、元に戻せるようにする。ほかの知らせとは別に出すので、互いに隠さない。
fn note_deleted(s: &State, dark: bool) -> El {
    let w = s.words();
    let undo = touch(button("undo-delete", w.undo, true, dark), s).on_press(State::undo_delete);
    let close =
        touch(button("note-deleted-close", w.close, false, dark), s).on_press(|s: &mut State| s.undo = None);
    let buttons = row().gap(4.0).child(undo).child(close);
    strip(s, "note-deleted", w.note_deleted.to_owned(), false, buttons, dark)
}

/// 消えたメモをどうするかの問い。ほかの知らせとは別に出すので、互いに隠さない。
fn many_gone(s: &State, count: usize, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let choice = |key: &'static str, label: &str, answer: Answer| {
        touch(button(key, label, false, dark), s)
            .focusable(true)
            .border(1.0, t.text_secondary.alpha(0.3))
            .on_press(move |s: &mut State| s.answer_many_gone(answer.clone()))
    };
    // 尋ねたときのものだけを渡す。その後に消えたものは、もう一度尋ねる。
    let delete = Answer::DeleteEverywhere(s.syncing.gone.clone());
    let answers = row()
        .w_full()
        .flex_wrap()
        .gap(10.0)
        .child(choice("restore-from-server", w.restore_from_server, Answer::RestoreFromServer))
        .child(choice("delete-everywhere", w.delete_everywhere, delete));
    let close = touch(button("many-gone-close", w.close, false, dark), s).on_press(State::close_question);
    strip(s, "many-gone", w.many_gone.replace("{n}", &count.to_string()), false, close, dark).child(answers)
}
