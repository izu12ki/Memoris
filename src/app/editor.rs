//! 入力欄。Markdown の見た目と、Enter・Tab・チェックの扱い。
use super::state::State;
use crate::markdown::{self, Align, Edit, Glyph, Lead, Style, Table};
use rune::text::content_widths;
use rune::tok;
use rune::{
    ClipboardContent, Color, El, InputPress, Key, KeyEvent, LineFill, LineLayout, Span, SpanStyle,
    TextHighlight, TextStyle, Tx, col, el, rich, row, text_input,
};
use std::collections::HashMap;
use std::ops::Range;

const HEADING: [f32; 6] = [28.0, 23.0, 20.0, 18.0, 17.0, 16.0];

pub fn editor(s: &State, dark: bool) -> El {
    let t = tok::theme(dark);
    let accent = tok::accent(0, dark);
    let (quiet, code) = (t.text_secondary.alpha(0.6), t.text.alpha(0.06));
    let styled = s.styled();
    let (mut spans, mut fills, mut strikes): (Vec<Span>, Vec<LineFill>, Vec<_>) = (vec![], vec![], vec![]);
    for (r, style) in styled.styles {
        let span = Span::new(r.start, r.end);
        match style {
            Style::Heading(n) => spans.push(span.bold().size(HEADING[usize::from(n) - 1])),
            Style::Bold => spans.push(span.bold()),
            Style::Italic => spans.push(span.italic()),
            Style::Strike => strikes.push((r.start, r.end, None)),
            Style::Code => {
                spans.push(span.bg(code, 3.0));
                spans.extend(mono(&s.edit.text, r));
            }
            Style::Link => spans.push(span.color(accent).underline(accent)),
            Style::Marker => spans.push(span.color(quiet)),
            Style::Quote => {
                spans.push(span.color(t.text_secondary));
                fill_lines(&mut fills, LineFill::new(r.start, r.end).left_bar(3.0, accent));
            }
            Style::CodeBlock => {
                spans.extend(mono(&s.edit.text, r.clone()));
                fill_lines(&mut fills, LineFill::new(r.start, r.end).bg(code));
            }
            Style::Done => {
                spans.push(span.color(t.text_secondary));
                strikes.push((r.start, r.end, None));
            }
            Style::Highlight => spans.push(span.bg(HIGHLIGHT, 1.0)),
            Style::Tag => spans.push(span.color(accent).bg(accent.alpha(0.12), 3.0)),
        }
    }
    let (mut marks, mut gaps): (Vec<TextHighlight>, Vec<SpanStyle>) = (vec![], vec![]);
    for (r, glyph) in &styled.glyphs {
        if let Glyph::Task(done) = *glyph {
            let clear = t.text.alpha(0.0);
            let (bg, ring, check) =
                if done { (accent, accent, Color::WHITE) } else { (clear, t.text.alpha(0.35), clear) };
            spans.push(Span::new(r.start, r.end).size(BOX).color(check).bold());
            marks.push(TextHighlight::new(r.clone(), bg).ring(ring, 1.25).radius(4.0).pad(BOX_PAD).vpad(0.0));
            // 四角の後の空白を広げる。
            gaps.push(SpanStyle::new(r.end, r.end + 1).letter_spacing(BOX_GAP));
        }
    }
    marks.extend(s.find.jumped.clone().map(|r| TextHighlight::new(r, accent.alpha(0.25)).key("found")));
    let glyphs = styled.glyphs.iter().map(|(r, g)| (r.clone(), drawn(*g)));
    // 引用の `> ` は消さずに透明にし、左の線と本文の間を空ける。
    let (quotes, hidden): (Vec<_>, Vec<_>) =
        styled.hidden.into_iter().partition(|r| s.edit.text[r.clone()].trim_start().starts_with('>'));
    spans.extend(quotes.into_iter().map(|r| Span::new(r.start, r.end).color(t.text.alpha(0.0))));
    let mut body = TextStyle::new(16.0, 400.0);
    body.line_height = 27.0;
    let layouts = line_layouts(&s.edit.text, &styled.leads, body);
    let mut input = text_input(&s.edit, body)
        .key("editor")
        .label(s.words().body)
        .w_full()
        .min_h(400.0)
        .color(t.text)
        .return_inserts_newline(true)
        .spans(spans)
        .strikes(strikes)
        .line_fills(fills)
        .conceal(hidden)
        .replace_ranges(glyphs)
        .line_layouts(layouts)
        .span_styles(gaps)
        .text_highlights(marks)
        .on_edit(|s: &mut State| &mut s.edit)
        .on_input_change(|s: &mut State, _| s.touched())
        // キャレットの行が変わったら、記号の表示を変えるために描き直す。
        .on_input_selection(|s: &mut State, _| s.stirred())
        .caret_blink(s.caret_blinks())
        .on_input_key(|s: &mut State, ev, _: &mut Tx| s.edit_key(ev))
        .on_input_press(|s: &mut State, press, tx: &mut Tx| s.press(press, tx))
        .on_input_paste(|s: &mut State, content, _: &mut Tx| s.paste(content));
    for at in styled.rules {
        // 行の下端に置き、行の中央まで持ち上げる。
        let line = el().w_full().h(1.0).fill(t.text.alpha(0.18)).offset(0.0, -body.line_height / 2.0);
        input = input.line_widget(at, 1.0, line);
    }
    for (n, table) in styled.tables.iter().enumerate() {
        let at = table.range.start.saturating_sub(1);
        input = input.line_widget_auto(at, grid(&s.edit.text, table, n, body, dark));
    }
    input
}

const HIGHLIGHT: Color = Color { r: 1.0, g: 0.82, b: 0.1, a: 0.4 };
/// チェックの四角の文字の大きさ。
const BOX: f32 = 13.0;
/// 四角が文字より外に出る幅と、本文との間。
const BOX_PAD: f32 = 2.0;
const BOX_GAP: f32 = 5.0;
/// 字下げ 1 桁の幅。
const INDENT: f32 = 10.0;

fn drawn(glyph: Glyph) -> &'static str {
    match glyph {
        Glyph::Bullet => "•",
        // 空の四角も、透明な ✓ で同じ大きさにする。
        Glyph::Task(_) => "✓",
        Glyph::Blank => " ",
    }
}

/// 続きの行なら 1 つの塗りにまとめ、行ごとに角が丸くならないようにする。
fn fill_lines(fills: &mut Vec<LineFill>, next: LineFill) {
    match fills.iter_mut().rev().find(|f| f.bg_color() == next.bg_color() && f.left_bar == next.left_bar) {
        Some(last) if last.end as usize + 1 == next.range().start => last.end = next.end,
        _ => fills.push(next),
    }
}

/// 字下げと、折り返した行の位置。
fn line_layouts(text: &str, leads: &[Lead], body: TextStyle) -> Vec<LineLayout> {
    let mut widths: HashMap<&str, f32> = HashMap::new();
    // 行末の空白は幅に入らないので、後ろに 1 文字置いて測る。
    let full = |s: &str| content_widths(&format!("{s}|"), &[], body).1;
    let mut width = |s| *widths.entry(s).or_insert_with(|| full(s) - full(""));
    let check = content_widths("✓", &[Span::new(0, "✓".len()).size(BOX).bold()], body).1;
    let mut out = vec![LineLayout::default(); leads.last().map_or(0, |l| l.line + 1)];
    for lead in leads {
        let marker = match lead.glyph {
            Some(Glyph::Bullet) => width("• "),
            Some(_) => {
                // 番号つきなら `1. ` の後に四角がくる。
                let number = text[lead.marker.clone()].split('[').next().unwrap_or_default();
                let number =
                    if number.ends_with(". ") || number.ends_with(") ") { width(number) } else { 0.0 };
                number + check + width(" ") + BOX_GAP
            }
            None => width(&text[lead.marker.clone()]),
        };
        let overhang = if matches!(lead.glyph, Some(Glyph::Task(_))) { BOX_PAD } else { 0.0 };
        let first = lead.indent as f32 * INDENT + overhang;
        let wrap = first + width(&text[lead.quote.clone()]) + marker;
        out[lead.line] = LineLayout { first_line_x: first, wrap_x: wrap, nowrap: false };
    }
    out
}

/// 罫線つきの表。セルを押すと、そこにキャレットを置いて原文を見せる。
fn grid(text: &str, table: &Table, n: usize, body: TextStyle, dark: bool) -> El {
    let t = tok::theme(dark);
    let line = t.text.alpha(0.15);
    let mut rows = col().key(format!("table-{n}")).w_full().my(4.0).border(1.0, line).radius(6.0);
    for (y, cells) in table.rows.iter().enumerate() {
        let mut r = row().w_full();
        if y > 0 {
            rows = rows.child(el().w_full().h(1.0).fill(line));
        }
        for (x, cell) in cells.iter().enumerate() {
            if x > 0 {
                r = r.child(el().w(1.0).self_stretch().fill(line));
            }
            let align = match table.aligns[x] {
                Align::Left => rune::Align::Start,
                Align::Center => rune::Align::Center,
                Align::Right => rune::Align::End,
            };
            let at = cell.end;
            let content = cell_text(&text[cell.clone()], y == 0, body, dark).w_full().align(align);
            r = r.child(
                col()
                    .key(format!("cell-{n}-{y}-{x}"))
                    .grow(1.0)
                    .flex_basis(0.0)
                    .min_w(0.0)
                    .px(10.0)
                    .py(4.0)
                    .child(content)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        s.edit.finish_composition();
                        s.edit.set_caret(at.min(s.edit.text.len()));
                        s.stirred();
                        tx.focus("editor", false);
                    }),
            );
        }
        rows = rows.child(r);
    }
    rows
}

fn cell_text(cell: &str, head: bool, body: TextStyle, dark: bool) -> El {
    let (t, accent) = (tok::theme(dark), tok::accent(0, dark));
    let styled = markdown::style_cell(cell);
    let (mut spans, mut strikes) = (vec![], vec![]);
    if head {
        spans.push(Span::new(0, cell.len()).bold());
    }
    for (r, style) in styled.styles {
        let span = Span::new(r.start, r.end);
        match style {
            Style::Bold => spans.push(span.bold()),
            Style::Italic => spans.push(span.italic()),
            Style::Strike => strikes.push((r.start, r.end, None)),
            Style::Code => {
                spans.push(span.bg(t.text.alpha(0.06), 3.0));
                spans.extend(mono(cell, r));
            }
            Style::Link => spans.push(span.color(accent).underline(accent)),
            Style::Highlight => spans.push(span.bg(HIGHLIGHT, 1.0)),
            Style::Tag => spans.push(span.color(accent).bg(accent.alpha(0.12), 3.0)),
            _ => {}
        }
    }
    rich(cell.to_owned(), spans).font(body).color(t.text).wrap().strikes(strikes).conceal(styled.hidden)
}

/// 等幅にする範囲。日本語などは字間が空いてしまうため、ASCII の部分だけにする。
fn mono(text: &str, r: Range<usize>) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut from = r.start;
    for part in text[r].split_inclusive(|c: char| !c.is_ascii()) {
        let ascii = part.trim_end_matches(|c: char| !c.is_ascii()).len();
        if ascii > 0 {
            spans.push(Span::new(from, from + ascii).mono());
        }
        from += part.len();
    }
    spans
}

impl State {
    pub fn styled(&self) -> markdown::Styled {
        markdown::style(&self.edit.text, self.selection())
    }

    /// アプリが先に受けるキーか。変換中は、どれも日本語入力に渡す。
    pub fn takes_key(&self, ev: &KeyEvent) -> bool {
        let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt);
        plain
            && !self.quitting
            && !self.edit.is_composing()
            && !self.find.query.is_composing()
            && matches!(ev.key, Key::Escape | Key::Enter | Key::Tab)
    }

    fn edit_key(&mut self, ev: &KeyEvent) -> bool {
        if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
            if self.edit.is_composing() {
                return false;
            }
            if let Some(e) = markdown::toggle_tasks(&self.edit.text, self.selection()) {
                let (anchor, focus) = (self.edit.anchor, self.edit.focus);
                self.apply(e);
                self.edit.set_selection(anchor, focus);
            }
            return true;
        }
        if ev.is_command('a') && !ev.mods.shift && !ev.mods.alt && !self.edit.is_composing() {
            return self.select_body();
        }
        if !self.takes_key(ev) || self.edit.secondary_carets().next().is_some() {
            return false;
        }
        let selection = self.selection();
        let edit = match ev.key {
            Key::Enter if !ev.mods.shift => markdown::enter(&self.edit.text, selection),
            Key::Tab => Some(markdown::indent(&self.edit.text, selection, ev.mods.shift)),
            _ => None,
        };
        edit.map(|e| self.apply(e)).is_some()
    }

    /// 題名を除いて選ぶ。題名がなければ false を返し、入力欄に全体を選ばせる。
    /// 本文だけを選んだ状態でもう一度押したときも、題名まで広げる。
    fn select_body(&mut self) -> bool {
        let Some(start) = markdown::body_start(&self.edit.text) else { return false };
        let body = start..self.edit.text.len();
        if !body.is_empty() && self.selection() == body {
            return false;
        }
        self.edit.set_selection(body.start, body.end);
        self.stirred();
        true
    }

    fn selection(&self) -> Range<usize> {
        let (a, b) = (self.edit.anchor, self.edit.focus);
        a.min(b)..a.max(b)
    }

    /// 書式つきなら Markdown に直して入れる。文字がないもの（画像など）は入力欄に任せる。
    fn paste(&mut self, content: &ClipboardContent) -> bool {
        let in_code = markdown::in_code_block(&self.edit.text, self.selection().start);
        self.insert(&markdown::paste_text(content.text(), content.html(), in_code))
    }

    fn insert(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        self.edit.finish_composition();
        self.edit.undo_group(|edit| edit.insert(text));
        self.touched();
        true
    }

    pub fn paste_plain(&mut self, tx: &mut Tx) {
        tx.read_clipboard(|s: &mut State, content, _| {
            if s.find.query.focused {
                let words: Vec<&str> = content.text().split_whitespace().collect();
                s.find.query.insert(&words.join(" "));
                s.look(false);
            } else if s.doc.is_some() {
                s.insert(content.text());
            }
        });
    }

    /// 選んだ範囲を、Markdown の文字と HTML の両方で渡す。選んでいなければ全文。
    pub fn copy_rich(&self, tx: &mut Tx) {
        let range = self.selection();
        let range = if range.is_empty() { 0..self.edit.text.len() } else { range };
        let start = range.start;
        let source = &self.edit.text[range];
        if !source.is_empty() {
            // 先頭の設定は、読む人には要らない。設定だけを選んでいれば、そのまま渡す。
            let settings = markdown::settings_end(&self.edit.text).saturating_sub(start);
            let body = source.get(settings..).filter(|b| !b.trim().is_empty()).unwrap_or(source);
            tx.copy_rich(ClipboardContent::new(source).with_html(markdown::to_html(body)));
        }
    }

    pub fn wrap(&mut self, mark: &str) {
        if self.doc.is_some() && !self.find.query.focused {
            self.apply(markdown::wrap(&self.edit.text, self.selection(), mark));
        }
    }

    /// 1 回の取り消しで戻る編集。
    pub fn apply(&mut self, e: Edit) {
        self.edit.undo_group(|edit| {
            edit.set_selection(e.range.start, e.range.end);
            edit.insert(&e.insert);
        });
        self.edit.set_selection(e.select.start, e.select.end);
        self.touched();
    }

    /// true なら、キャレットを動かさない。
    fn press(&mut self, press: &InputPress, tx: &mut Tx) -> bool {
        let Some(at) = press.glyph_offset() else { return false };
        if press.mods().cmd {
            // 開いてよい種類のリンクだけ。開けなくても編集には影響しない。
            return markdown::link_at(&self.edit.text, at).is_some_and(|url| tx.open_url(url).is_ok());
        }
        let Some(e) = markdown::toggle_task(&self.edit.text, at) else { return false };
        self.edit.finish_composition();
        let (anchor, focus) = (self.edit.anchor, self.edit.focus);
        self.apply(e);
        self.edit.set_selection(anchor, focus);
        true
    }
}
