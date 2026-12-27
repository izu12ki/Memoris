//! 絵文字の一覧。開いている間だけデータを広げ、見えている行だけを描く。
use super::popup::{Kind, Popup, card};
use super::state::State;
use crate::i18n::Lang;
use rune::tok::{self, type_};
use rune::{
    Align, Color, El, GrowthSpec, Icon, Key, KeyEvent, ScrollSpec, Side, TextEdit, TextStyle, Tx, col, el,
    icon, row, text, text_input,
};
use std::fs;
use std::ops::Range;
use std::path::Path;

/// `scripts/emoji.py` が作る。
const DATA: &str = include_str!("../../assets/emoji.tsv");

/// 英語と日本語以外の、名前と探すための語。行の並びは `DATA` と同じ。
fn local_data(lang: Lang) -> Option<&'static str> {
    Some(match lang {
        Lang::En | Lang::Ja => return None,
        Lang::ZhHans => include_str!("../../assets/emoji/zh_hans.tsv"),
        Lang::ZhHant => include_str!("../../assets/emoji/zh_hant.tsv"),
        Lang::Ko => include_str!("../../assets/emoji/ko.tsv"),
        Lang::Es => include_str!("../../assets/emoji/es.tsv"),
        Lang::Fr => include_str!("../../assets/emoji/fr.tsv"),
        Lang::De => include_str!("../../assets/emoji/de.tsv"),
        Lang::PtBr => include_str!("../../assets/emoji/pt_br.tsv"),
    })
}

pub(super) const SEARCH: &str = "emoji-search";
const LIST: &str = "emoji-list";
const COLUMNS: usize = 9;
/// 絵文字 1 つの幅と、行の高さ。見出しの行も同じ高さにする。
const CELL: f32 = 36.0;
const PAD: f32 = 10.0;
const HEIGHT: f32 = 400.0;
/// キャレットの隣に置くのに要る高さ。
const ROOM: f32 = 300.0;
/// 最近使ったものを覚える数。2 行分。
const RECENT: usize = COLUMNS * 2;

#[derive(Clone, Copy)]
struct Emoji {
    glyph: &'static str,
    /// 画面の言語での名前。
    name: &'static str,
    /// `fold` した英語と日本語の、名前と探すための語。`|` で区切ってある。
    words: &'static str,
    /// 画面の言語での同じもの。英語と日本語では空。
    local: &'static str,
}

impl Emoji {
    fn has(self, word: &str) -> bool {
        self.words.contains(word) || self.local.contains(word)
    }

    fn is_called(self, word: &str) -> bool {
        self.words.split('|').chain(self.local.split('|')).any(|w| w == word)
    }
}

enum Row {
    /// 分類の見出し。
    Group(usize),
    /// `Picker::shown` の範囲。
    Cells(Range<usize>),
}

pub(super) struct Picker {
    pub(super) query: TextEdit,
    /// 最後に探した言葉。
    asked: String,
    /// 開いたときのキャレット。ここに重ねないように出す。
    caret: Option<[f32; 4]>,
    /// 最近使ったものと、`DATA` の分類。
    groups: Vec<Vec<Emoji>>,
    /// 見えている順の絵文字と、その分類。
    shown: Vec<(Emoji, usize)>,
    rows: Vec<Row>,
    /// 選んでいるもの。`shown` の位置。
    at: usize,
}

impl Picker {
    pub(super) fn open(caret: Option<[f32; 4]>, recent: &Path, lang: Lang) -> Picker {
        let mut groups = vec![vec![]];
        let mut local = local_data(lang).map(str::lines);
        for line in DATA.lines() {
            let local = local.as_mut().and_then(Iterator::next);
            if line == "=" || groups.len() == 1 {
                groups.push(vec![]);
            }
            groups.last_mut().expect("最近使ったものの分がある").extend(parse(line, local, lang));
        }
        let used = fs::read_to_string(recent).unwrap_or_default();
        let find = |glyph: &str| groups.iter().flatten().find(|e: &&Emoji| e.glyph == glyph).copied();
        groups[0] = used.lines().filter_map(find).take(RECENT).collect();
        let mut picker = Picker {
            query: field(),
            asked: String::new(),
            caret,
            groups,
            shown: vec![],
            rows: vec![],
            at: 0,
        };
        picker.list();
        picker
    }

    /// 言葉に合うものを並べ直す。言葉がなければ、分類ごとにすべて出す。
    fn list(&mut self) {
        self.at = 0;
        self.rows.clear();
        self.shown.clear();
        let query = fold(&self.asked);
        let words: Vec<&str> = query.split_whitespace().collect();
        if words.is_empty() {
            for (n, group) in self.groups.iter().enumerate().filter(|(_, group)| !group.is_empty()) {
                self.rows.push(Row::Group(n));
                let from = self.shown.len();
                self.shown.extend(group.iter().map(|e| (*e, n)));
                cells(&mut self.rows, from..self.shown.len());
            }
            return;
        }
        // 最近使ったものは、ほかの分類にもある。
        let all = self.groups.iter().enumerate().skip(1).flat_map(|(n, g)| g.iter().map(move |e| (*e, n)));
        self.shown.extend(all.filter(|(e, _)| words.iter().all(|w| e.has(w))));
        // 語がそのまま一致するものを先に出す。
        self.shown.sort_by_key(|(e, _)| !e.is_called(query.trim()));
        cells(&mut self.rows, 0..self.shown.len());
    }

    /// 選んでいるものがある行。
    fn row(&self) -> Option<usize> {
        self.rows.iter().position(|r| matches!(r, Row::Cells(r) if r.contains(&self.at)))
    }

    /// 上下の行の、同じ列に移る。見出しは飛ばす。
    fn step(&mut self, down: bool) {
        let Some(now) = self.row() else { return };
        let Row::Cells(here) = &self.rows[now] else { return };
        let column = self.at - here.start;
        let to_cells = |r: &Row| if let Row::Cells(r) = r { Some(r.clone()) } else { None };
        let next = if down {
            self.rows[now + 1..].iter().find_map(to_cells)
        } else {
            self.rows[..now].iter().rev().find_map(to_cells)
        };
        if let Some(next) = next {
            self.at = (next.start + column).min(next.end - 1);
        }
    }

    /// 選んでいるものが見えるようにする。
    fn reveal(&self, tx: &mut Tx) {
        match self.row() {
            // 見出しも一緒に見せる。
            Some(1) => tx.scroll_to_instant(LIST, 0.0, 0.0),
            Some(row) => tx.scroll_into_view_in(LIST, format!("emoji-row-{row}")),
            None => {}
        }
    }
}

/// 書ける状態の、空の検索欄。
fn field() -> TextEdit {
    let mut edit = TextEdit::new("");
    edit.focused = true;
    edit
}

/// `local` は `local_data` の同じ行。
fn parse(line: &'static str, local: Option<&'static str>, lang: Lang) -> Option<Emoji> {
    let mut part = line.split('\t');
    let (glyph, en, ja, words) = (part.next()?, part.next()?, part.next()?, part.next()?);
    let (name, local) = match local {
        Some(local) => local.split_once('\t')?,
        None => (if lang == Lang::Ja { ja } else { en }, ""),
    };
    Some(Emoji { glyph, name, words, local })
}

fn cells(rows: &mut Vec<Row>, all: Range<usize>) {
    rows.extend(all.clone().step_by(COLUMNS).map(|from| Row::Cells(from..(from + COLUMNS).min(all.end))));
}

/// 大文字と小文字、ひらがなとカタカナを区別せずに探す。`scripts/emoji.py` の fold と同じ。
pub(super) fn fold(s: &str) -> String {
    let katakana = |c| match c {
        'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
        // 日本語入力のままでも、空白で区切れるようにする。
        '\u{3000}' => ' ',
        _ => c,
    };
    s.to_lowercase().chars().map(katakana).collect()
}

impl State {
    pub(super) fn picker(&mut self) -> Option<&mut Picker> {
        match &mut self.popup {
            Some(Popup { kind: Kind::Emoji(picker), .. }) => Some(picker),
            _ => None,
        }
    }

    /// 言葉が変わっていれば探す。変換中は待つ。
    pub(super) fn look_for_emoji(&mut self, tx: &mut Tx) -> bool {
        let Some(picker) = self.picker() else { return false };
        if picker.query.is_composing() || picker.query.text == picker.asked {
            return false;
        }
        picker.asked.clone_from(&picker.query.text);
        picker.list();
        tx.scroll_to_instant(LIST, 0.0, 0.0);
        true
    }

    fn emoji_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.stirred();
        self.look_for_emoji(tx);
        let Some(picker) = self.picker() else { return false };
        if picker.query.is_composing() || ev.mods != rune::Mods::default() {
            return false;
        }
        match ev.key {
            Key::Left => picker.at = picker.at.saturating_sub(1),
            Key::Right => picker.at = (picker.at + 1).min(picker.shown.len().saturating_sub(1)),
            Key::Up => picker.step(false),
            Key::Down => picker.step(true),
            Key::Enter => {
                if let Some((emoji, _)) = picker.shown.get(picker.at).copied() {
                    self.insert_emoji(emoji.glyph);
                }
                return true;
            }
            _ => return false,
        }
        picker.reveal(tx);
        true
    }

    /// 閉じて、開く前に書いていたところに入れる。
    fn insert_emoji(&mut self, glyph: &str) {
        self.remember_emoji(glyph);
        self.close_popup();
        if let Some(field) = self.field() {
            field.insert(glyph);
            self.look(false);
        } else if self.tables.cell.is_some() {
            self.insert_in_cell(glyph);
        } else {
            self.insert(glyph);
        }
    }

    /// 最近使った順に残す。残せなくても、入力はできる。
    fn remember_emoji(&mut self, glyph: &str) {
        let file = self.emoji_file();
        let Some(picker) = self.picker() else { return };
        let old = picker.groups[0].iter().map(|e| e.glyph).filter(|g| *g != glyph);
        let used: String = std::iter::once(glyph).chain(old).take(RECENT).map(|g| format!("{g}\n")).collect();
        if let Some(folder) = file.parent() {
            let _ = fs::create_dir_all(folder);
        }
        let _ = fs::write(file, used);
    }

    fn show_group(&mut self, group: usize, tx: &mut Tx) {
        let Some(picker) = self.picker() else { return };
        picker.query = field();
        picker.asked.clear();
        picker.list();
        picker.at = picker.shown.iter().position(|(_, g)| *g == group).unwrap_or(0);
        let row = picker.row().unwrap_or(1) - 1;
        tx.scroll_to_instant(LIST, 0.0, row as f32 * CELL);
        tx.focus(SEARCH, false);
        self.stirred();
    }
}

/// `window` は窓の高さ。
pub(super) fn view(s: &State, picker: &Picker, window: f32, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let now = picker.shown.get(picker.at).copied();
    let mut tabs = row().w_full().px(PAD).pt(6.0);
    for (n, name) in w.emoji_groups.into_iter().enumerate() {
        let on = picker.asked.is_empty() && now.is_some_and(|(_, group)| group == n);
        let color = if on { s.accent(dark) } else { t.text_secondary };
        let line = el().w(20.0).h(2.0).radius(1.0).fill(if on { color } else { color.alpha(0.0) });
        tabs = tabs.child(
            col()
                .key(format!("emoji-tab-{n}"))
                .role("tab")
                .label(name)
                .help(name)
                .a11y_selected(on)
                .disabled(picker.groups[n].is_empty())
                .size(CELL, 30.0)
                .center()
                .gap(4.0)
                .radius(6.0)
                .hover(t.hover)
                .child(icon(&TABS[n], 16.0).color(color))
                .child(line)
                .on_press(move |s: &mut State, tx: &mut Tx| s.show_group(n, tx)),
        );
    }
    let field = text_input(&picker.query, type_::BODY)
        .key(SEARCH)
        .label(w.emoji_search)
        .single_line()
        .placeholder(w.emoji_search, t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.picker().expect("入力欄は、一覧があるときだけある").query)
        .on_input_change(|s: &mut State, tx: &mut Tx| {
            s.stirred();
            s.look_for_emoji(tx);
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .on_input_key(State::emoji_key)
        .caret_blink(s.caret_blinks());
    let field = row().w_full().h(32.0).px(10.0).center_y().radius(6.0).fill(t.text.alpha(0.06)).child(field);
    let list = if picker.shown.is_empty() {
        text(w.no_emoji).font(type_::LABEL).color(t.text_secondary).px(PAD).py(8.0)
    } else {
        col().key("emoji-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
            picker.rows.len(),
            CELL,
            |_: &State, n| format!("emoji-row-{n}").into(),
            move |s: &State, n| emoji_row(s, n, dark),
        )
    };
    let scroll =
        col().key(LIST).w_full().grow(1.0).min_h(0.0).px(PAD).scroll(ScrollSpec::default()).child(list);
    let mut status = row().w_full().h(40.0).px(PAD + 4.0).gap(10.0).center_y();
    if let Some((emoji, _)) = now {
        status = status.child(glyph(emoji, t.text)).child(
            text(emoji.name)
                .key("emoji-name")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    }
    let line = || el().w_full().h(1.0).fill(t.separator);
    let card = card("emoji-card", w.emoji_search, dark)
        .w(CELL * COLUMNS as f32 + PAD * 2.0)
        .child(tabs)
        .child(line())
        .child(row().w_full().px(PAD).py(8.0).child(field))
        .child(scroll)
        .child(line())
        .child(status);
    // キャレットの上下に置く。狭いか、キャレットが見えていなければ、窓の中央に置く。
    let room = |[_, y, _, h]: &[f32; 4]| *y >= 0.0 && y + h <= window && y.max(window - y - h) >= ROOM;
    match picker.caret.filter(room) {
        Some(caret) => card.h(HEIGHT).anchored_rect_fit(caret, Side::Bottom, Align::Start, 6.0),
        None => {
            let card = card.h(HEIGHT.min(window - 16.0));
            row().absolute(0.0, 0.0).w_full().h_full().center().child(card)
        }
    }
}

fn emoji_row(s: &State, n: usize, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let line = row().w_full().h(CELL).center_y();
    let Some(Popup { kind: Kind::Emoji(picker), .. }) = &s.popup else { return line };
    let range = match picker.rows.get(n) {
        Some(Row::Cells(range)) => range.clone(),
        Some(Row::Group(group)) => {
            let name = text(w.emoji_groups[*group]).font(type_::LABEL).color(t.text_secondary);
            return line.px(4.0).child(name);
        }
        None => return line,
    };
    line.children(range.map(|at| {
        let (emoji, _) = picker.shown[at];
        let on = at == picker.at;
        row()
            .key(format!("emoji-{at}"))
            .role("button")
            .label(emoji.name)
            .help(emoji.name)
            .size(CELL, CELL)
            .center()
            .radius(6.0)
            .fill(if on { t.press } else { t.press.alpha(0.0) })
            .hover(t.hover)
            .child(glyph(emoji, t.text))
            .on_press(move |s: &mut State| s.insert_emoji(emoji.glyph))
    }))
}

/// macOS では、キスとカップルの一部が 2 文字分の幅になる。絵は左の 1 文字分に収まるので、幅をそろえる。
fn glyph(emoji: Emoji, color: Color) -> El {
    const SIZE: f32 = 22.0;
    let glyph = text(emoji.glyph).font(TextStyle::new(SIZE, 400.0)).color(color);
    if cfg!(target_os = "macos") { row().w(SIZE).child(glyph) } else { glyph }
}

const fn tab(name: &'static str, body: &'static str) -> Icon {
    Icon { name, view: 16.0, body }
}

/// 分類の印。並びは `Words::emoji_groups` と同じ。
static TABS: [Icon; 9] = [
    tab(
        "memo-emoji-recent",
        r#"<path d="M14 8A6 6 0 1 1 2 8A6 6 0 0 1 14 8ZM8 4.5V8L10.5 9.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-people",
        r#"<path d="M14 8A6 6 0 1 1 2 8A6 6 0 0 1 14 8ZM5.5 9.5C6.5 11.3 9.5 11.3 10.5 9.5M6 6.2V6.4M10 6.2V6.4" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-nature",
        r#"<path d="M13.5 2.5C7 2.5 3 5 3 9.5C3 11.5 4.5 13 6.5 13C11 13 13.5 9 13.5 2.5ZM2.5 13.5L9 7" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-food",
        r#"<path d="M8 5C6 3.8 3 4.6 3 8C3 11 5 14 6.5 14C7.2 14 7.5 13.6 8 13.6C8.5 13.6 8.8 14 9.5 14C11 14 13 11 13 8C13 4.6 10 3.8 8 5ZM8 5C8 3.5 8.8 2.3 10 2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-activity",
        r#"<path d="M14 8A6 6 0 1 1 2 8A6 6 0 0 1 14 8ZM2 8H14M8 2V14M3.8 3.8C6.2 6 6.2 10 3.8 12.2M12.2 3.8C9.8 6 9.8 10 12.2 12.2" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-travel",
        r#"<path d="M2.5 11.5V8.5L4 4.5H12L13.5 8.5V11.5ZM2.5 8.5H13.5M4 11.5V13M12 11.5V13M5 10H5.1M11 10H11.1" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-objects",
        r#"<path d="M6 11.5C6 9.8 4 9 4 6A4 4 0 0 1 12 6C12 9 10 9.8 10 11.5ZM6.5 14H9.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-symbols",
        r#"<path d="M6 2.5L4.5 13.5M11.5 2.5L10 13.5M3 6H13.5M2.5 10H13" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
    tab(
        "memo-emoji-flags",
        r#"<path d="M3.5 14V2.5C6.5 1 9.5 4 12.5 2.5V9C9.5 10.5 6.5 7.5 3.5 9" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn found(lang: Lang, query: &str) -> Vec<&'static str> {
        let mut picker = Picker::open(None, Path::new(""), lang);
        picker.asked = query.into();
        picker.list();
        picker.shown.iter().map(|(e, _)| e.glyph).collect()
    }

    #[test]
    fn every_line_of_the_data_is_read() {
        let lines = DATA.lines().filter(|l| *l != "=").count();
        for lang in Lang::ALL {
            let picker = Picker::open(None, Path::new(""), lang);
            assert_eq!(picker.groups.len(), TABS.len());
            assert_eq!(picker.shown.len(), lines, "{lang:?}");
            assert!(picker.groups[1..].iter().all(|g| g.len() > 50));
            // 分類の区切りが同じ行にあれば、並びもそろっている。
            if let Some(local) = local_data(lang) {
                assert_eq!(local.lines().count(), DATA.lines().count());
                assert!(local.lines().zip(DATA.lines()).all(|(a, b)| (a == "=") == (b == "=")), "{lang:?}");
            }
        }
        assert!(!DATA.contains("\u{200d}➡"), "右向きの絵文字は、macOS で空白になる");
        assert!(lines > 1800);
    }

    #[test]
    fn finds_in_both_languages_with_exact_words_first() {
        for (query, want) in
            [("サムズアップ", "👍"), ("さむずあっぷ", "👍"), ("Thumbs　UP", "👍"), ("寿司", "🍣")]
        {
            for lang in Lang::ALL {
                assert_eq!(found(lang, query).first(), Some(&want), "{lang:?} {query}");
            }
        }
        assert_eq!(found(Lang::En, "cat")[..1], ["😺"]);
        assert!(found(Lang::Ja, "そんなものはない").is_empty());
    }

    #[test]
    fn finds_in_the_display_language() {
        for (lang, query, want) in [
            (Lang::ZhHans, "寿司", "🍣"),
            (Lang::ZhHant, "壽司", "🍣"),
            (Lang::Ko, "초밥", "🍣"),
            (Lang::Es, "corazón", "❤️"),
            // アクセント記号を省いても見つかる。
            (Lang::Es, "corazon", "❤️"),
            (Lang::Fr, "cœur", "❤️"),
            (Lang::De, "Herz", "❤️"),
            (Lang::PtBr, "coracao", "❤️"),
        ] {
            assert!(found(lang, query).contains(&want), "{lang:?} {query}");
        }
    }
}
