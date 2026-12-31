//! サイドバーの組み立て。
use super::keys::Command;
use super::settings::{FLOAT, Tab};
use super::state::State;
use super::trash::Picked;
use super::update::Status;
use rune::tok::{self, type_};
use rune::{
    Color, El, Icon, PointerPress, PopupItem, PopupMenu, ScrollSpec, Span, Tx, col, icon, rich, row, text,
    text_input,
};
use std::ops::Range;
use std::path::{Path, PathBuf};

const COMMAND: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
const TODAY_KEY: &str = if cfg!(target_os = "macos") { "⇧⌘D" } else { "Ctrl+Shift+D" };
const SEARCH_KEY: &str = if cfg!(target_os = "macos") { "⇧⌘F" } else { "Ctrl+Shift+F" };

/// 上端の帯の高さ。
const BAR: f32 = 36.0;
/// スマホの、上端の帯の高さ。
const PHONE_BAR: f32 = 48.0;
/// 指で押せる高さ。
pub(super) const FINGER: f32 = 44.0;
/// サイドバーの幅。
pub(super) const SIDE: f32 = 210.0;
const BAR_KEY: &str = "title-bar";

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
                .truncate(),
        )
}

/// スマホでは、指で押せる大きさにする。
pub(super) fn touch(el: El, s: &State) -> El {
    if s.is_phone { el.h(FINGER).min_w(FINGER) } else { el }
}

/// 枠の高さいっぱいを押しても、1 行の入力欄に入れるようにする。
pub(super) fn touch_field(el: El, s: &State) -> El {
    if s.is_phone { el.hit_slop_xy(10.0, 14.0) } else { el }
}

/// 右クリックで、ファイルのメニューを出す。スマホには、メモのファイルを見せる場所がない。
pub fn with_file_menu(el: El, path: &Path, s: &State) -> El {
    if s.is_phone {
        return el;
    }
    let path = path.to_owned();
    el.on_secondary_press(move |s: &mut State, press: PointerPress, tx: &mut Tx| {
        let (w, path) = (s.words(), path.clone());
        let menu = PopupMenu::new()
            .item(PopupItem::new("copy-path", w.copy_path))
            .item(PopupItem::new("reveal", w.reveal).enabled(path.exists()));
        tx.popup_menu(menu, press, move |s: &mut State, picked, tx| match picked {
            Some("copy-path") => tx.copy(path.display().to_string()),
            Some("reveal") => s.reveal(&path, tx),
            _ => {}
        });
    })
}

/// スマホで長押ししたら、その行に「消す」を出す。
fn deletable(el: El, path: &Path, hit: Option<usize>, s: &State) -> El {
    if !s.is_phone {
        return el;
    }
    let path = path.to_owned();
    el.on_long_press(move |s: &mut State, _, _| s.picked = Some(Picked { path: path.clone(), hit }))
}

/// 長押しした行の「消す」。
fn delete_button(path: &Path, hit: Option<usize>, s: &State, dark: bool) -> Option<El> {
    s.picked.as_ref().filter(|picked| picked.path == path && picked.hit == hit)?;
    let (t, path) = (tok::theme(dark), path.to_owned());
    let button = touch(button("delete", s.words().delete, true, dark), s).min_w(FINGER).justify_center();
    Some(button.border(1.0, t.text_secondary.alpha(0.3)).on_press(move |s: &mut State| s.delete_note(&path)))
}

/// 窓の上端の帯。つかんで窓を動かせる。`toggle` は信号ボタンの右端で、あればその右に開閉のボタンを置く。
pub fn bar(s: &State, toggle: Option<f32>, dark: bool) -> El {
    let t = tok::theme(dark);
    let button = row()
        .key("toggle-sidebar")
        .role("button")
        .label(s.words().toggle_sidebar)
        .center()
        .radius(6.0)
        .hover(t.hover)
        .child(icon(&SIDEBAR, 16.0).color(t.text_secondary))
        .on_press(State::toggle_sidebar);
    if s.is_phone {
        // 絵が、本文の左端にそろう。
        let bar = row().key(BAR_KEY).w_full().h(PHONE_BAR).center_y().pl(4.0);
        return if toggle.is_some() { bar.child(button.size(48.0, FINGER)) } else { bar };
    }
    let bar = row().key(BAR_KEY).w_full().h(BAR).center_y().window_drag().on_secondary_press(
        |s: &mut State, press: PointerPress, tx: &mut Tx| {
            tx.popup_menu(PopupMenu::new().item(s.float_item()), press, |s: &mut State, picked, tx| {
                if picked == Some(FLOAT) {
                    s.toggle_float(tx);
                }
            });
        },
    );
    let Some(inset) = toggle else { return bar };
    bar.pl(inset.max(4.0) + 8.0).child(button.size(28.0, 26.0))
}

/// `strips` は、上端の帯のすぐ下に出す知らせ。
pub fn sidebar(s: &State, inset: f32, strips: Vec<El>, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let command = |key: &str, label: &str, shortcut: &str, command: Command| {
        let label =
            if shortcut.is_empty() || s.is_phone { label.to_owned() } else { format!("{label}  {shortcut}") };
        touch(button(key, &label, false, dark), s)
            .w_full()
            .on_press(move |s: &mut State, tx: &mut Tx| command.run(s, tx))
    };
    let mut body = col().w_full().grow(1.0).min_h(0.0).px(12.0).pb(12.0).gap(2.0).child(search_box(s, dark));
    body = if s.find.is_on() {
        body.child(hits(s, dark))
    } else {
        body.child(command("today", w.today, TODAY_KEY, Command::Today))
            .child(command("new", w.new_note, &format!("{COMMAND}N"), Command::New))
            .child(command("open", w.open, &format!("{COMMAND}O"), Command::GoToNote))
            .child(lists(s, dark))
            // スマホでは、メモの場所は決まっている。
            .children((!s.is_phone).then(|| folder_button(s, dark)))
            .children(update_button(s, dark))
            .child(command("settings", w.settings, "", Command::Settings))
    };
    let side = col().key("side").h_full();
    (if s.is_phone { side.w_full() } else { side.w(SIDE) })
        .fill(t.card)
        .child(bar(s, Some(inset), dark).key("side-title-bar"))
        .children(strips)
        .child(body)
}

/// 新しい版があるときだけ出す。
fn update_button(s: &State, dark: bool) -> Option<El> {
    let (Status::Found(version) | Status::Installing(version) | Status::NotInstalled(version)) =
        &s.updates.status
    else {
        return None;
    };
    let open = |s: &mut State, tx: &mut Tx| {
        s.settings_tab = Tab::General;
        s.open_settings(tx);
    };
    let label = format!("{} {version}", s.words().new_version);
    Some(touch(button("update", &label, true, dark), s).w_full().on_press(open))
}

/// 保存先を変えるボタン。今のフォルダの名前を添え、場所の全体はマウスを乗せると出す。
fn folder_button(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let line = |label: String, color: Color| text(label).font(type_::LABEL).color(color).truncate();
    let button = col()
        .key("folder")
        .role("button")
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(3.0)
        .radius(6.0)
        .hover(t.hover)
        .child(line(w.choose_folder.to_owned(), t.text_secondary))
        .on_press(|s: &mut State, tx: &mut Tx| Command::ChooseFolder.run(s, tx));
    let Some(folder) = &s.config.folder else { return button };
    let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().into_owned();
    button
        .label(format!("{} {name}", w.choose_folder))
        .help(folder.display().to_string())
        .child(line(name, t.text))
}

fn search_box(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let hint = if s.is_phone { w.search.to_owned() } else { format!("{}  {SEARCH_KEY}", w.search) };
    let field = text_input(&s.find.query, type_::LABEL)
        .key("search")
        .label(w.search)
        .single_line()
        .placeholder(hint, t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.find.query)
        .on_input_change(|s: &mut State, _| {
            s.stirred();
            s.look(false);
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .on_submit(|s: &mut State, tx: &mut Tx| s.open_first_hit(tx))
        .caret_blink(s.caret_blinks());
    touch(row().h(30.0), s)
        .w_full()
        .px(10.0)
        .mb(6.0)
        .center_y()
        .radius(6.0)
        .fill(t.text.alpha(0.06))
        .child(touch_field(field, s))
}

/// 検索の結果。同じメモの行は、題名の下にまとめる。
fn hits(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let mut list = col().key("hits").w_full().grow(1.0).min_h(0.0).gap(2.0).scroll(ScrollSpec::default());
    let Some(found) = &s.find.found else { return list };
    let note = |message: &str| {
        text(message.to_owned()).font(type_::LABEL).color(t.text_secondary).wrap().px(10.0).py(8.0)
    };
    if found.hits.is_empty() {
        return list.child(note(w.no_hits));
    }
    let mut last = None;
    for (n, hit) in found.hits.iter().enumerate() {
        let mut item = col()
            .key(format!("hit-{n}"))
            .role("button")
            .w_full()
            .px(10.0)
            .py(5.0)
            .gap(3.0)
            .radius(6.0)
            .hover(t.hover)
            .min_h(if s.is_phone { FINGER } else { 0.0 })
            .on_press(move |s: &mut State, tx: &mut Tx| s.open_hit(n, tx));
        if last.replace(&hit.path) != Some(&hit.path) {
            item = item.child(text(hit.title.clone()).font(type_::LABEL).color(t.text).truncate());
        }
        let (line, at) = excerpt(&hit.text, &hit.range);
        let mark = Span::new(at.start, at.end).color(t.text).bold();
        let line = rich(line, vec![mark]).font(type_::LABEL).color(t.text_secondary).truncate();
        let item = deletable(item.child(line), &hit.path, Some(n), s);
        list = list.child(match delete_button(&hit.path, Some(n), s, dark) {
            Some(delete) => row().w_full().gap(4.0).center_y().child(item.grow(1.0).min_w(0.0)).child(delete),
            None => with_file_menu(item, &hit.path, s),
        });
    }
    if found.more { list.child(note(w.more_hits)) } else { list }
}

/// 狭い一覧でも見つかった語が見えるよう、行の途中から切り出す。
fn excerpt(line: &str, at: &Range<usize>) -> (String, Range<usize>) {
    let indent = line.len() - line.trim_start().len();
    let near = line[..at.start].char_indices().rev().nth(5).map_or(0, |(i, _)| i);
    let from = near.max(indent).min(at.start);
    let to = line[at.end..].char_indices().nth(60).map_or(line.len(), |(i, _)| at.end + i);
    let head = if from > indent { "…" } else { "" };
    let shift = |i: usize| i - from + head.len();
    (format!("{head}{}", &line[from..to]), shift(at.start)..shift(at.end))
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
    let title_button =
        button(format!("{kind}-{n}"), title, current, dark).on_press(move |s: &mut State| s.open_path(&open));
    let pin_button = row()
        .key(format!("pin-{kind}-{n}"))
        .role("button")
        .label(format!("{} {title}", if pinned { w.unpin } else { w.pin }))
        .center()
        .radius(5.0)
        .hover(t.hover)
        .child(mark)
        .on_press(move |s: &mut State| s.toggle_pin(&pin));
    if s.is_phone {
        // マウスを乗せられないので、ピンはいつも見せる。
        let title_button = deletable(title_button, path, None, s);
        return row()
            .w_full()
            .h(FINGER)
            .child(title_button.h(FINGER).grow(1.0).min_w(0.0))
            .child(delete_button(path, None, s, dark).unwrap_or(pin_button.size(FINGER, FINGER)));
    }
    with_file_menu(row(), path, s).w_full().h(30.0).hover_group().child(title_button.w_full().pr(30.0)).child(
        pin_button.absolute(158.0, 3.0).size(24.0, 24.0).group_opacity(if pinned { 1.0 } else { 0.0 }, 1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpt_keeps_the_match_in_view() {
        for (line, word, want) in [
            ("短い検索の行", "検索", "短い検索の行"),
            ("    字下げの検索", "検索", "字下げの検索"),
            ("ここまでがとても長い前置きで、検索が後ろにある", "検索", "…い前置きで、検索が後ろにある"),
            ("  a", " ", "  a"),
        ] {
            let at = line.find(word).unwrap();
            let (got, range) = excerpt(line, &(at..at + word.len()));
            assert_eq!(got, want);
            assert_eq!(&got[range], word);
        }
        let long = format!("検索{}", "あ".repeat(5000));
        assert_eq!(excerpt(&long, &(0..6)).0.chars().count(), 62);
    }
}
