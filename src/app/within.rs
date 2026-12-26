//! 開いているメモの中の検索。本文の上に出す欄と、見つかったところの行き来。
use super::sidebar;
use super::state::State;
use crate::{markdown, store};
use rune::tok::{self, type_};
use rune::{Color, El, Icon, Key, KeyEvent, TextEdit, Tx, col, icon, row, text, text_input};
use std::ops::Range;

pub(super) const FIELD: &str = "find";
pub(super) const REPLACEMENT: &str = "replacement";

static PREVIOUS: Icon = Icon {
    name: "memo-previous",
    view: 16.0,
    body: r#"<path d="M4 10L8 6L12 10" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static NEXT: Icon = Icon {
    name: "memo-next",
    view: 16.0,
    body: r#"<path d="M4 6L8 10L12 6" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static REPLACE: Icon = Icon {
    name: "memo-replace",
    view: 16.0,
    body: r#"<path d="M3 5.5H12.5M10 3L12.5 5.5L10 8M13 10.5H3.5M6 8L3.5 10.5L6 13" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
static CLOSE: Icon = Icon {
    name: "memo-close",
    view: 16.0,
    body: r#"<path d="M4.5 4.5L11.5 11.5M11.5 4.5L4.5 11.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

pub struct Within {
    pub open: bool,
    pub query: TextEdit,
    /// 置換の欄も出している。
    pub replacing: bool,
    pub replacement: TextEdit,
    /// 直前の「すべて置換」で変えた数。
    replaced: Option<usize>,
    /// 最後に探した言葉と、そのときの本文。
    asked: String,
    seen: String,
    found: Vec<Range<usize>>,
    /// 今いるところ。`found` の番号。
    current: Option<usize>,
    /// 言葉を打つ間、ここから後ろで最初のところに移る。
    origin: usize,
}

impl Default for Within {
    fn default() -> Self {
        Within {
            open: false,
            query: TextEdit::new(""),
            replacing: false,
            replacement: TextEdit::new(""),
            replaced: None,
            asked: String::new(),
            seen: String::new(),
            found: vec![],
            current: None,
            origin: 0,
        }
    }
}

impl Within {
    /// `text` で目立たせるところ。今いるところなら true。本文が変わって探し直す前なら、何もない。
    pub(super) fn marks(&self, text: &str) -> impl Iterator<Item = (Range<usize>, bool)> {
        let found = if self.open && self.seen == text { &self.found[..] } else { &[] };
        found.iter().enumerate().map(|(n, r)| (r.clone(), self.current == Some(n)))
    }

    /// 探している言葉。閉じていれば空。
    pub(super) fn word(&self) -> &str {
        if self.open { &self.asked } else { "" }
    }
}

impl State {
    /// 検索の欄に移る。1 行の中で選んでいれば、その文字を探す。
    pub fn start_within(&mut self) {
        if self.doc.is_none() {
            return;
        }
        self.finish_typing();
        self.find.query.finish_composition();
        let in_body = self.edit.focused || self.tables.edit.focused;
        let edit = if self.tables.cell.is_some() { &self.tables.edit } else { &self.edit };
        let (from, to) = edit.range();
        let picked = &edit.text[from..to];
        if in_body && !picked.is_empty() && !picked.contains('\n') {
            self.within.query = TextEdit::new(picked);
        }
        self.edit.focused = false;
        self.tables.edit.focused = false;
        self.find.query.focused = false;
        let within = &mut self.within;
        within.open = true;
        within.origin = self.edit.range().0;
        within.query.finish_composition();
        within.replacement.finish_composition();
        within.replacement.focused = false;
        within.replaced = None;
        within.query.focused = true;
        within.query.set_selection(0, within.query.text.len());
        // 開いただけでは、キャレットを動かさない。
        within.asked.clone_from(&within.query.text);
        self.count_matches();
        self.stirred();
    }

    /// 置換の欄も出す。探す言葉があれば、置き換える文字から打てるようにする。
    pub fn start_replacing(&mut self) {
        if self.doc.is_none() {
            return;
        }
        self.start_within();
        self.within.replacing = true;
        if !self.within.query.text.is_empty() {
            self.switch_field();
        }
    }

    fn toggle_replacing(&mut self) {
        if self.within.replacing {
            self.start_within();
            self.within.replacing = false;
        } else {
            self.start_replacing();
        }
    }

    /// 探す言葉と、置き換える文字の欄を行き来する。
    fn switch_field(&mut self) {
        let Within { query, replacement, .. } = &mut self.within;
        let (from, to) = if query.focused { (query, replacement) } else { (replacement, query) };
        from.finish_composition();
        from.focused = false;
        to.focused = true;
        to.set_selection(0, to.text.len());
    }

    /// 欄を閉じて、見つけたところから書けるようにする。
    pub fn end_within(&mut self) {
        self.within.open = false;
        self.within.replacing = false;
        self.focus_editor();
        self.stirred();
    }

    /// 今の本文から探し直す。
    fn count_matches(&mut self) {
        let within = &mut self.within;
        within.seen.clone_from(&self.edit.text);
        within.found = store::matches(&within.seen, &within.asked);
        self.within.current = self.selected_match();
    }

    /// 今選んでいるところが、見つかったもののどれか。`found` の番号。
    fn selected_match(&self) -> Option<usize> {
        let (text, found) = (&self.edit.text, &self.within.found);
        let Some(cell) = self.tables.cell else {
            let (from, to) = self.edit.range();
            return found.iter().position(|r| *r == (from..to));
        };
        // セルの中では、選んでいるところはセルの入力欄にある。
        let source = markdown::cell_source(text, cell)?;
        let (from, to) = self.tables.edit.range();
        let at = |at, caret| markdown::cell_at(text, at) == Some((cell, caret));
        let first = found.partition_point(|r| r.start < source.start);
        let mut inside = found[first..].iter().take_while(|r| r.end <= source.end);
        inside.position(|r| at(r.start, from) && at(r.end, to)).map(|n| first + n)
    }

    /// 言葉か本文が変わっていれば探す。変換中の言葉は、確定するまで待つ。
    pub(super) fn look_within(&mut self, tx: &mut Tx) -> bool {
        let within = &mut self.within;
        if !within.open {
            return false;
        }
        let asked = !within.query.is_composing() && within.query.text != within.asked;
        if asked {
            within.asked.clone_from(&within.query.text);
            within.replaced = None;
        } else if within.seen == self.edit.text {
            return false;
        }
        self.count_matches();
        if asked && !self.within.found.is_empty() {
            let origin = self.within.origin;
            let next = self.within.found.iter().position(|r| r.start >= origin);
            self.go_to_match(next.unwrap_or(0), tx);
        }
        true
    }

    /// 次か前のところに移る。端まで来たら、反対の端に回る。欄が閉じていれば、開くだけ。
    pub fn step_match(&mut self, forward: bool, tx: &mut Tx) {
        if !self.within.open {
            return self.start_within();
        }
        self.finish_typing();
        self.look_within(tx);
        self.within.replaced = None;
        let found = &self.within.found;
        let Some(last) = found.len().checked_sub(1) else { return };
        let (from, to) = self.edit.range();
        let next = match self.within.current.filter(|&n| self.is_at(&found[n])) {
            Some(n) if forward => {
                if n == last {
                    0
                } else {
                    n + 1
                }
            }
            Some(n) => n.checked_sub(1).unwrap_or(last),
            // 本文でキャレットを動かした後は、そこから探す。
            None if forward => found.iter().position(|r| r.start >= from).unwrap_or(0),
            None => found.iter().rposition(|r| r.end <= to).unwrap_or(last),
        };
        self.go_to_match(next, tx);
        self.within.origin = self.within.found[next].start;
    }

    /// 本文のキャレットが、まだ `range` のところにあるか。
    fn is_at(&self, range: &Range<usize>) -> bool {
        match self.tables.cell {
            Some(cell) => markdown::cell_at(&self.edit.text, range.start).is_some_and(|(c, _)| c == cell),
            None => self.edit.range() == (range.start, range.end),
        }
    }

    /// 見つけたところを選んで見せる。本文で書いていたのでなければ、欄で打ち続けられる。
    fn go_to_match(&mut self, n: usize, tx: &mut Tx) {
        let Some(range) = self.within.found.get(n).cloned() else { return };
        self.find.jumped = None;
        let key = if self.select_quietly(range) { "cell-editor" } else { "match" };
        self.within.current = Some(n);
        tx.scroll_center_in_instant("page", key);
    }

    /// `select_found` と同じ。欄で打っていたなら、その欄に残る。
    fn select_quietly(&mut self, range: Range<usize>) -> bool {
        let in_body = self.edit.focused || self.tables.edit.focused;
        let in_replacement = self.within.replacement.focused;
        let in_cell = self.select_found(range);
        if !in_body {
            self.edit.focused = false;
            self.tables.edit.focused = false;
            self.within.query.focused = !in_replacement;
            self.within.replacement.focused = in_replacement;
        }
        self.stirred();
        in_cell
    }

    /// 置き換える前に、打ちかけの文字を確定し、今の本文で探し直す。言葉が変わっていたら false。
    fn ready_to_replace(&mut self, tx: &mut Tx) -> bool {
        self.finish_typing();
        self.within.query.finish_composition();
        self.within.replacement.finish_composition();
        let fresh = self.within.query.text != self.within.asked;
        self.look_within(tx);
        self.within.replaced = None;
        !fresh
    }

    /// 今いるところを置き換えて、次に移る。まだどこにもいなければ、移るだけ。
    pub fn replace_match(&mut self, tx: &mut Tx) {
        if !self.ready_to_replace(tx) {
            return;
        }
        let found = &self.within.found;
        let Some(range) = self.within.current.map(|n| found[n].clone()).filter(|r| self.is_at(r)) else {
            return self.step_match(true, tx);
        };
        let end = self.replace_found(&[range]);
        // 置き換えた文字の中は、もう探さない。
        match self.within.found.iter().position(|r| r.start >= end) {
            Some(next) => self.go_to_match(next, tx),
            None if self.within.found.is_empty() => {
                self.select_quietly(end..end);
            }
            None => self.go_to_match(0, tx),
        }
        self.within.origin = end;
    }

    /// 見つかったところを、すべて置き換える。1 回の取り消しで戻る。
    pub fn replace_all(&mut self, tx: &mut Tx) {
        // 言葉を打ってすぐでも、今の言葉で置き換える。
        self.ready_to_replace(tx);
        let found = self.within.found.clone();
        let Some(first) = found.first() else { return };
        self.replace_found(&found);
        self.select_quietly(first.start..first.start);
        self.within.origin = first.start;
        self.within.replaced = Some(found.len());
    }

    /// `found` を置き換えて探し直し、最後に置き換えた文字の終わりを返す。
    fn replace_found(&mut self, found: &[Range<usize>]) -> usize {
        let (Some(first), Some(last)) = (found.first(), found.last()) else { return 0 };
        let text = &self.edit.text;
        let new = &self.within.replacement.text;
        // セルに `|` をそのまま書くと、列が増えてしまう。
        let tables =
            if new.contains('|') { markdown::style(text, usize::MAX..usize::MAX).tables } else { vec![] };
        let escaped = markdown::escape_cell(new);
        let mut insert = String::new();
        let mut at = first.start;
        for r in found {
            insert.push_str(&text[at..r.start]);
            // 区切りも含めて探したなら、区切りも含めて置き換える。
            let in_cell = !text[r.clone()].contains('|') && tables.iter().any(|t| t.range.contains(&r.start));
            insert.push_str(if in_cell { &escaped } else { new });
            at = r.end;
        }
        let end = first.start + insert.len();
        let range = first.start..last.end;
        // 本文が変わるので、セルの写しは捨てて入り直す。
        self.tables.cell = None;
        self.apply(markdown::Edit { range, insert, select: end..end });
        self.count_matches();
        end
    }

    fn within_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.stirred();
        let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt);
        if self.within.query.is_composing() {
            return false;
        }
        if ev.key == Key::Tab && plain && self.within.replacing {
            self.switch_field();
            return true;
        }
        if ev.key != Key::Enter || !plain {
            return false;
        }
        // まだ探していない言葉なら、その最初のところで止まる。
        let fresh = self.within.query.text != self.within.asked;
        self.look_within(tx);
        if !fresh {
            self.step_match(!ev.mods.shift, tx);
        }
        true
    }

    fn replacement_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.stirred();
        if self.within.replacement.is_composing() || ev.mods.alt {
            return false;
        }
        match ev.key {
            Key::Tab if !ev.mods.cmd && !ev.mods.ctrl => self.switch_field(),
            Key::Enter if ev.mods.shift => return false,
            Key::Enter if ev.mods.cmd => self.replace_all(tx),
            Key::Enter if !ev.mods.ctrl => self.replace_match(tx),
            _ => return false,
        }
        true
    }

    /// ボタンを押しても、欄で打ち続けられるようにする。
    fn focus_replacement(&mut self) {
        self.finish_typing();
        self.edit.focused = false;
        self.tables.edit.focused = false;
        self.within.query.focused = false;
        self.within.replacement.focused = true;
    }
}

/// 本文の上の欄。
pub(super) fn find_bar(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let within = &s.within;
    let input = text_input(&within.query, type_::LABEL)
        .key(FIELD)
        .label(w.find)
        .single_line()
        .placeholder(w.find, t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.within.query)
        .on_input_change(|s: &mut State, tx| {
            s.stirred();
            s.look_within(tx);
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .on_input_key(|s: &mut State, ev, tx: &mut Tx| s.within_key(ev, tx))
        .caret_blink(s.caret_blinks());
    let count = match (within.found.len(), within.current) {
        _ if within.replaced.is_some() => format!("{}{}", within.replaced.unwrap_or_default(), w.replaced),
        _ if within.asked.is_empty() => String::new(),
        (0, _) => w.no_hits.to_owned(),
        (all, Some(n)) => format!("{} / {all}", n + 1),
        (all, None) => all.to_string(),
    };
    let count = text(count).key("find-count").font(type_::LABEL).color(t.text_secondary);
    let button = |key: &str, label: &str, shape: &'static Icon| {
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .help(label.to_owned())
            .size(26.0, 26.0)
            .center()
            .radius(6.0)
            .hover(t.hover)
            .child(icon(shape, 16.0).color(t.text_secondary))
    };
    let field = || {
        let field = row().grow(1.0).min_w(0.0).h(30.0).px(10.0).gap(8.0).center_y().radius(6.0);
        field.fill(t.text.alpha(0.06))
    };
    // 2 段のとき、欄の右端をそろえる。
    let side = || {
        let side = row().gap(2.0).center_y();
        if within.replacing { side.w(170.0) } else { side }
    };
    let line = || row().w_full().gap(4.0).center_y();
    let buttons = side()
        .child(
            button("find-previous", w.find_previous, &PREVIOUS)
                .on_press(|s: &mut State, tx: &mut Tx| s.step_match(false, tx)),
        )
        .child(
            button("find-next", w.find_next, &NEXT)
                .on_press(|s: &mut State, tx: &mut Tx| s.step_match(true, tx)),
        )
        .child(
            button("toggle-replace", w.replace_in_note, &REPLACE)
                .fill(if within.replacing { t.press } else { Color { a: 0.0, ..t.bg } })
                .on_press(State::toggle_replacing),
        )
        .child(button("find-close", w.close, &CLOSE).on_press(State::end_within));
    let bar = col().key("find-bar").w_full().pl(38.0).pr(48.0).pb(6.0).gap(4.0);
    let bar = bar.child(line().child(field().child(input).child(count)).child(buttons));
    if !within.replacing {
        return bar;
    }
    let input = text_input(&within.replacement, type_::LABEL)
        .key(REPLACEMENT)
        .label(w.replacement)
        .single_line()
        .placeholder(w.replacement, t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.within.replacement)
        .on_input_change(|s: &mut State, _| s.stirred())
        .on_input_selection(|s: &mut State, _| s.stirred())
        .on_input_key(|s: &mut State, ev, tx: &mut Tx| s.replacement_key(ev, tx))
        .caret_blink(s.caret_blinks());
    let buttons = side()
        .child(sidebar::button("replace", w.replace, false, dark).on_press(|s: &mut State, tx: &mut Tx| {
            s.focus_replacement();
            s.replace_match(tx);
        }))
        .child(sidebar::button("replace-all", w.replace_all, false, dark).on_press(
            |s: &mut State, tx: &mut Tx| {
                s.focus_replacement();
                s.replace_all(tx);
            },
        ));
    bar.child(line().child(field().child(input)).child(buttons))
}
