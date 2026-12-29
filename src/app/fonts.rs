//! 設定の窓の、書体を選ぶ画面。名前で絞り込み、それぞれの書体で見せる。
use super::editor::{SANS, css_family};
use super::sidebar::button;
use super::state::State;
use crate::i18n::Words;
use crate::store::Config;
use rune::tok::{self, type_};
use rune::{El, Family, GrowthSpec, ScrollSpec, TextEdit, TextStyle, Tx, col, row, text, text_input};

const SEARCH: &str = "font-search";
const ROW: f32 = 36.0;

/// 書体を選べるところ。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slot {
    Text,
    Mono,
    Interface,
}

impl Slot {
    pub fn of(self, c: &mut Config) -> &mut Option<String> {
        match self {
            Slot::Text => &mut c.text_font,
            Slot::Mono => &mut c.mono_font,
            Slot::Interface => &mut c.interface_font,
        }
    }

    fn now(self, c: &Config) -> Option<&str> {
        match self {
            Slot::Text => &c.text_font,
            Slot::Mono => &c.mono_font,
            Slot::Interface => &c.interface_font,
        }
        .as_deref()
    }

    fn title(self, w: &Words) -> &'static str {
        match self {
            Slot::Text => w.text_font,
            Slot::Mono => w.mono_font,
            Slot::Interface => w.interface_font,
        }
    }
}

/// 開いている画面。
pub struct FontPage {
    pub slot: Slot,
    query: TextEdit,
    /// 絞り込んだ名前。
    names: Vec<&'static str>,
}

impl FontPage {
    pub(super) fn is_composing(&self) -> bool {
        self.query.is_composing()
    }

    pub(super) fn finish_typing(&mut self) {
        self.query.finish_composition();
    }

    fn look(&mut self) {
        let query = self.query.text.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut found: Vec<_> = rune::text::installed_families()
            .iter()
            .filter(|f| {
                let name = f.name().to_lowercase();
                words.iter().all(|w| name.contains(w))
            })
            .collect();
        if self.slot == Slot::Mono {
            // 等幅と名乗らない等幅の書体もあるので、残りも後ろに並べる。
            found.sort_by_key(|f| !f.monospace());
        }
        self.names = found.into_iter().map(|f| f.name()).collect();
    }
}

impl State {
    /// 書体の一覧を読むのは、この画面を開くときだけ。
    pub(super) fn open_fonts(&mut self, slot: Slot, tx: &mut Tx) {
        let mut page = FontPage { slot, query: TextEdit::default(), names: vec![] };
        page.look();
        self.fonts = Some(page);
        self.stirred();
        tx.focus(SEARCH, false);
    }

    fn set_font(&mut self, name: Option<String>, tx: &mut Tx) {
        if let Some(slot) = self.fonts.as_ref().map(|p| p.slot) {
            self.configure(tx, |c| *slot.of(c) = name);
        }
    }
}

pub(super) fn view(s: &State, page: &FontPage, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let back = button("font-back", "‹", false, dark)
        .label(w.back)
        .focusable(true)
        .on_press(|s: &mut State| s.fonts = None);
    let title = text(page.slot.title(w)).font(type_::BODY).color(t.text);
    let now = page.slot.now(&s.config);
    let current = text(format!("{}: {}", w.current_font, now.unwrap_or(w.default_font)))
        .font(type_::LABEL)
        .color(t.text_secondary)
        .truncate();
    let mut status =
        row().w_full().h(30.0).gap(16.0).center_y().child(row().grow(1.0).min_w(0.0).child(current));
    if now.is_some() {
        let reset = button("font-reset", w.use_default_font, true, dark)
            .focusable(true)
            .on_press(|s: &mut State, tx: &mut Tx| s.set_font(None, tx));
        status = status.child(reset);
    }
    let field = text_input(&page.query, type_::BODY)
        .key(SEARCH)
        .label(w.font_name)
        .single_line()
        .placeholder(w.font_name, t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.fonts.as_mut().expect("入力欄は、画面があるときだけある").query)
        .on_input_change(|s: &mut State, _| {
            s.stirred();
            if let Some(page) = &mut s.fonts {
                page.look();
            }
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .caret_blink(s.caret_blinks());
    let field = row().w_full().h(34.0).px(10.0).center_y().radius(6.0).fill(t.text.alpha(0.06)).child(field);
    let list = if page.names.is_empty() {
        text(w.no_fonts).font(type_::LABEL).color(t.text_secondary).px(10.0).py(8.0)
    } else {
        // 見えている行だけを作るので、書体のファイルも見えた分しか読まない。
        let name = |s: &State, n: usize| s.fonts.as_ref().and_then(|p| p.names.get(n)).copied().unwrap_or("");
        col().key("fonts").w_full().growth(GrowthSpec::default()).virtual_rows(
            page.names.len(),
            ROW,
            move |s: &State, n| format!("font-{}", name(s, n)).into(),
            move |s: &State, n| font_row(s, name(s, n), dark),
        )
    };
    let scroll = col()
        // 絞り込んだら、上から見せる。
        .key(format!("font-list-{}", page.query.text))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(list);
    let card = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(field)
        .child(scroll);
    col()
        .key("page-fonts")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(24.0)
        .gap(12.0)
        .child(row().w_full().gap(4.0).center_y().child(back).child(title))
        .child(status)
        .child(card)
}

fn font_row(s: &State, name: &'static str, dark: bool) -> El {
    let t = tok::theme(dark);
    let on = s.fonts.as_ref().is_some_and(|p| p.slot.now(&s.config) == Some(name));
    let style = TextStyle::new(15.0, 400.0).family(Family::intern(&css_family(name, SANS)));
    let mut item = row()
        .role("radio")
        .label(name)
        .checked(on)
        .focusable(true)
        .w_full()
        .h(ROW)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(6.0)
        .hover(t.hover)
        .child(row().grow(1.0).min_w(0.0).child(text(name).font(style).color(t.text).truncate()))
        .on_press(move |s: &mut State, tx: &mut Tx| s.set_font(Some(name.to_owned()), tx));
    if on {
        item = item.fill(t.press).child(text("✓").font(type_::BODY).color(s.accent(dark)));
    }
    item
}
