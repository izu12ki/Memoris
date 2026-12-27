//! 入力欄。Markdown の見た目と、Enter・Tab・チェックの扱い。
use super::images::picture;
use super::settings::FLOAT;
use super::state::State;
use super::table::{GUTTER, Move, grid, last_table};
use crate::markdown::{self, Edit, Glyph, Lead, Pairs, Style};
use crate::store;
use rune::text::content_widths;
use rune::tok;
use rune::{
    ClipboardContent, Color, El, Family, FieldMenuContext, InputCause, InputPress, Key, KeyEvent, LineFill,
    LineLayout, Mods, Span, SpanStyle, TextEdit, TextHighlight, TextStyle, Tx, el, text_input,
};
use std::collections::HashMap;
use std::num::NonZeroU8;
use std::ops::Range;

/// 書体を選んでいないときの、画面と等幅の書体。
pub(super) const SANS: &str = "Inter";
pub(super) const MONO: &str = "ui-monospace";
const CHECK_FONT: &str = SANS;
/// 本文の大きさに対する、見出しの大きさ。
const HEADING: [f32; 6] = [1.75, 1.4375, 1.25, 1.125, 1.0625, 1.0];

pub fn editor(s: &State, dark: bool) -> El {
    let t = tok::theme(dark);
    let accent = s.accent(dark);
    let (quiet, code) = (t.text_secondary.alpha(0.6), t.text.alpha(0.06));
    let styled = s.styled();
    let size = f32::from(s.config.font_size);
    let mut body = TextStyle::new(size, 400.0);
    body.line_height = (size * 27.0 / 16.0).round();
    if let Some(name) = &s.config.text_font {
        body = body.family(Family::intern(&css_family(name, SANS)));
    }
    let tab = usize::from(s.config.indent_width);
    // 綴りを確かめない範囲。コードや URL は、辞書にない語ばかりになる。
    let mut skip = vec![];
    let (mut spans, mut fills, mut strikes): (Vec<Span>, Vec<LineFill>, Vec<_>) = (vec![], vec![], vec![]);
    for (r, style) in styled.styles {
        let span = Span::new(r.start, r.end);
        match style {
            Style::Heading(n) => spans.push(span.bold().size(size * HEADING[usize::from(n) - 1])),
            Style::Bold => spans.push(span.bold()),
            Style::Italic => spans.push(span.italic()),
            Style::Strike => strikes.push((r.start, r.end, None)),
            Style::Code => {
                skip.push(r.clone());
                spans.push(span.bg(code, 3.0));
                spans.extend(mono(&s.edit.text, r));
            }
            Style::Link => {
                if s.edit.text[r.clone()].contains("://") {
                    skip.push(r);
                }
                spans.push(span.color(accent).underline(accent));
            }
            Style::Marker => {
                skip.push(r);
                spans.push(span.color(quiet));
            }
            Style::Quote => {
                spans.push(span.color(t.text_secondary));
                fill_lines(&mut fills, LineFill::new(r.start, r.end).left_bar(3.0, accent));
            }
            Style::CodeBlock => {
                skip.push(r.clone());
                spans.extend(mono(&s.edit.text, r.clone()));
                fill_lines(&mut fills, LineFill::new(r.start, r.end).bg(code));
            }
            Style::Done => {
                spans.push(span.color(t.text_secondary));
                strikes.push((r.start, r.end, None));
            }
            Style::Highlight => spans.push(span.bg(HIGHLIGHT, 1.0)),
            Style::Tag => {
                skip.push(r);
                spans.push(span.color(accent).bg(accent.alpha(0.12), 3.0));
            }
        }
    }
    let (mut marks, mut gaps): (Vec<TextHighlight>, Vec<SpanStyle>) = (vec![], vec![]);
    for (r, glyph) in &styled.glyphs {
        if let Glyph::Task(done) = *glyph {
            let clear = t.text.alpha(0.0);
            let (bg, ring, check) =
                if done { (accent, accent, Color::WHITE) } else { (clear, t.text.alpha(0.35), clear) };
            spans.push(Span::new(r.start, r.end).size(size * BOX).color(check).bold());
            marks.push(TextHighlight::new(r.clone(), bg).ring(ring, 1.25).radius(4.0).pad(BOX_PAD).vpad(0.0));
            // 本文の書体によっては ✓ が全角の幅になり、四角が横長になる。
            gaps.push(SpanStyle::new(r.start, r.end).family(Family::Named(CHECK_FONT)));
            // 四角の後の空白を広げる。
            gaps.push(SpanStyle::new(r.end, r.end + 1).letter_spacing(BOX_GAP));
        }
    }
    marks.extend(s.find.jumped.clone().map(|r| TextHighlight::new(r, accent.alpha(0.25)).key("found")));
    let found: Vec<_> = s.within.marks(&s.edit.text).collect();
    marks.extend(found.iter().map(|(r, current)| {
        let mark = found_mark(r.clone(), *current, accent);
        if *current { mark.key("match") } else { mark }
    }));
    let glyphs = styled.glyphs.iter().map(|(r, g)| (r.clone(), drawn(*g)));
    // 描ける画像だけ、埋め込みの文を隠す。画像だけの行は、前の行の改行から隠して空の行を残さない。
    let mut hidden = styled.hidden;
    let mut blocks = vec![];
    let pictures = s.pictures(&styled.embeds);
    for (n, (embed, shown)) in styled.embeds.iter().zip(&pictures).enumerate() {
        let Some(shown) = shown else { continue };
        let at = match embed {
            e if e.shown => e.line.end,
            e if e.alone => {
                let line = e.line.start.saturating_sub(1)..e.line.end;
                let at = line.start;
                if !hidden.contains(&line) {
                    hidden.push(line);
                }
                at
            }
            e => {
                hidden.push(e.range.clone());
                e.line.end
            }
        };
        blocks.push((at, picture(shown, embed, n, embed.line.end == s.edit.text.len(), t.text.alpha(0.06))));
    }
    hidden.sort_by_key(|r| r.start);
    // 引用の `> ` は消さずに透明にし、左の線と本文の間を空ける。
    let (quotes, hidden): (Vec<_>, Vec<_>) =
        hidden.into_iter().partition(|r| s.edit.text[r.clone()].trim_start().starts_with('>'));
    spans.extend(quotes.into_iter().map(|r| Span::new(r.start, r.end).color(t.text.alpha(0.0))));
    let layouts = line_layouts(&s.edit.text, &styled.leads, body, tab);
    gaps.extend(tab_gaps(&s.edit.text, &skip, body, tab));
    gaps.sort_by_key(SpanStyle::start);
    let mut input = text_input(&s.edit, body)
        .key("editor")
        .spellcheck(s.checks_spelling())
        .spellcheck_skip(skip)
        .mono_tab_columns(NonZeroU8::new(s.config.indent_width).unwrap_or(NonZeroU8::MIN))
        .label(s.words().body)
        .w_full()
        .min_h(400.0)
        .pl(GUTTER)
        .color(t.text)
        .return_inserts_newline(true)
        // Rune は、装飾を足すたびに全体を並べ直す。位置の対応を何度も作らせないよう、
        // 隠すものと置き換えるものを最初に、いちばん多い `spans` を最後に渡す。
        .conceal(hidden)
        .replace_ranges(glyphs)
        .strikes(strikes)
        .line_fills(fills)
        .line_layouts(layouts)
        .span_styles(gaps)
        .text_highlights(marks)
        .on_edit(|s: &mut State| &mut s.edit)
        .on_input_change(|s: &mut State, tx| {
            s.touched();
            if tx.input_cause() == Some(InputCause::ImeCommit)
                && let Some(e) = s.paired_commit(&s.edit, true)
            {
                s.apply(e);
            }
        })
        // キャレットの行が変わったら、記号の表示を変えるために描き直す。
        .on_input_selection(|s: &mut State, _| s.selection_moved())
        .caret_blink(s.caret_blinks())
        .on_input_key(|s: &mut State, ev, tx: &mut Tx| s.edit_key(ev, tx))
        .on_input_press(|s: &mut State, press, tx: &mut Tx| s.press(press, tx))
        .on_input_paste(|s: &mut State, content, _: &mut Tx| s.paste(content))
        .field_menu(
            |s: &mut State, _: &FieldMenuContext, menu| menu.separator().item(s.float_item()),
            |s: &mut State, id, _: &FieldMenuContext, tx: &mut Tx| {
                if id == FLOAT {
                    s.toggle_float(tx);
                }
            },
        );
    for at in styled.rules {
        // 行の下端に置き、行の中央まで持ち上げる。
        let line = el().w_full().h(1.0).fill(t.text.alpha(0.18)).offset(0.0, -body.line_height / 2.0);
        input = input.line_widget(at, 1.0, line);
    }
    for (n, table) in styled.tables.iter().enumerate() {
        let at = table.range.start.saturating_sub(1);
        blocks.push((at, grid(s, table, n, &found, body, dark)));
    }
    // 続けて並ぶものは、足した順に積まれる。
    blocks.sort_by_key(|(at, _)| *at);
    for (at, block) in blocks {
        input = input.line_widget_auto(at, block);
    }
    input.spans(spans)
}

/// メモの中の検索で見つかったところ。
pub(super) fn found_mark(r: Range<usize>, current: bool, accent: Color) -> TextHighlight {
    TextHighlight::new(r, accent.alpha(if current { 0.5 } else { 0.2 }))
}

pub(super) const HIGHLIGHT: Color = Color { r: 1.0, g: 0.82, b: 0.1, a: 0.4 };
/// チェックの四角の、本文に対する文字の大きさ。
const BOX: f32 = 13.0 / 16.0;
/// 四角が文字より外に出る幅と、本文との間。
const BOX_PAD: f32 = 2.0;
const BOX_GAP: f32 = 5.0;
/// 字下げ 1 桁の、本文の大きさに対する幅。
const INDENT: f32 = 10.0 / 16.0;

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
fn line_layouts(text: &str, leads: &[Lead], body: TextStyle, tab: usize) -> Vec<LineLayout> {
    let mut widths: HashMap<&str, f32> = HashMap::new();
    // 行末の空白は幅に入らないので、後ろに 1 文字置いて測る。
    let full = |s: &str| content_widths(&format!("{s}|"), &[], body).1;
    let mut width = |s| *widths.entry(s).or_insert_with(|| full(s) - full(""));
    let check = content_widths(
        "✓",
        &[Span::new(0, "✓".len()).size(body.size * BOX).bold()],
        body.family(Family::Named(CHECK_FONT)),
    )
    .1;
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
        let first = lead.indent(text, tab) as f32 * INDENT * body.size + overhang;
        let wrap = first + width(&text[lead.quote.clone()]) + marker;
        out[lead.line] = LineLayout { first_line_x: first, wrap_x: wrap, nowrap: false };
    }
    out
}

/// 等幅でない文字の中のタブは空白 1 つの幅になるので、字下げと同じ幅まで広げる。
fn tab_gaps(text: &str, code: &[Range<usize>], body: TextStyle, tab: usize) -> Vec<SpanStyle> {
    let mut gap = None;
    let tabs = text.match_indices('\t').map(|(at, _)| at).filter(|at| !code.iter().any(|r| r.contains(at)));
    tabs.map(|at| {
        let gap = *gap.get_or_insert_with(|| {
            let space = content_widths("| |", &[], body).1 - content_widths("||", &[], body).1;
            (tab as f32 * INDENT * body.size - space).max(0.0)
        });
        SpanStyle::new(at, at + 1).letter_spacing(gap)
    })
    .collect()
}

/// 等幅にする範囲。日本語などは字間が空いてしまうため、ASCII の部分だけにする。
pub(super) fn mono(text: &str, r: Range<usize>) -> Vec<Span> {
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
        // セルを編集している間は、本文のキャレットは見えない。
        let nowhere = usize::MAX..usize::MAX;
        let active = if self.tables.cell.is_some() { nowhere } else { self.selection() };
        markdown::style(&self.edit.text, active)
    }

    /// アプリが先に受けるキーか。変換中は、どれも日本語入力に渡す。
    pub fn takes_key(&self, ev: &KeyEvent) -> bool {
        let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt);
        plain
            && !self.quitting
            && !self.is_composing()
            && !self.find.query.is_composing()
            && !self.within.query.is_composing()
            && !self.within.replacement.is_composing()
            && matches!(ev.key, Key::Escape | Key::Enter | Key::Tab)
    }

    fn edit_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.key_pressed();
        if ev.key == Key::Enter && ev.mods == (Mods { alt: true, ..Mods::default() }) && self.open_link(tx) {
            return true;
        }
        if !self.edit.is_composing() {
            // 前の動きがまだなら、先に位置を直す。
            self.follow_caret();
            if self.tables.cell.is_some() {
                return self.cell_key(ev);
            }
            let plain = !(ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.shift);
            match ev.key {
                Key::Up if plain => self.caret_will_move(Move::Up),
                Key::Down if plain => self.caret_will_move(Move::Down),
                Key::Left if plain => self.caret_will_move(Move::Left),
                Key::Right if plain => self.caret_will_move(Move::Right),
                Key::Up | Key::Down | Key::Left | Key::Right => self.caret_will_move(Move::Jump),
                Key::Home | Key::End | Key::PageUp | Key::PageDown => self.caret_will_move(Move::Jump),
                _ if ev.is_command('z') => self.caret_will_move(Move::Undo),
                Key::Backspace | Key::Delete | Key::Enter if plain && self.edit_beside_table(&ev.key) => {
                    return true;
                }
                _ => {}
            }
        }
        if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
            if self.edit.is_composing() {
                return false;
            }
            self.change_tasks(markdown::cycle_tasks);
            return true;
        }
        if ev.is_command('a') && !ev.mods.shift && !ev.mods.alt && !self.edit.is_composing() {
            return self.select_body();
        }
        if (ev.is_command('c') || ev.is_command('x')) && !ev.mods.shift && !ev.mods.alt {
            return self.copy_line(ev.is_command('x'), tx);
        }
        if let Some(e) = self.paired(&self.edit, ev, true) {
            self.apply(e);
            return true;
        }
        if !self.takes_key(ev) || self.edit.secondary_carets().next().is_some() {
            return false;
        }
        // 見出しを変えずに本文へ進む。選んだままだと、改行が見出しを消す。
        if ev.key == Key::Enter && self.starter_selected() {
            let end = self.edit.text.len();
            self.edit.set_selection(end, end);
        }
        if ev.key == Key::Tab && !ev.mods.shift && self.leave_title() {
            return true;
        }
        let selection = self.selection();
        let edit = match ev.key {
            Key::Enter if !ev.mods.shift => markdown::enter(&self.edit.text, selection),
            Key::Tab => {
                let (unit, width) = self.indent_unit();
                Some(markdown::indent(&self.edit.text, selection, ev.mods.shift, &unit, width))
            }
            _ => None,
        };
        edit.map(|e| self.apply(e)).is_some()
    }

    fn indent_unit(&self) -> (String, usize) {
        let width = usize::from(self.config.indent_width);
        (if self.config.indent_with_tabs { "\t".to_owned() } else { " ".repeat(width) }, width)
    }

    /// 本文の行を変えるキーを使えるか。検索の欄や表の中、変換中は使わない。
    fn edits_lines(&mut self) -> bool {
        self.doc.is_some()
            && self.field().is_none()
            && self.tables.cell.is_none()
            && !self.is_composing()
            && self.edit.secondary_carets().next().is_none()
    }

    /// 行をチェックにし、もう一度で済みにする。
    pub fn toggle_tasks(&mut self) {
        self.change_tasks(markdown::toggle_tasks);
    }

    fn change_tasks(&mut self, change: fn(&str, Range<usize>) -> Option<Edit>) {
        if !self.edits_lines() {
            return;
        }
        // 新しいメモでは、見出しでなく、その下から書き始める。
        if self.starter_selected() {
            let end = self.edit.text.len();
            self.edit.set_selection(end, end);
            self.insert("\n");
        }
        if let Some(e) = change(&self.edit.text, self.selection()) {
            self.apply(e);
        }
    }

    pub fn delete_lines(&mut self) {
        if self.edits_lines() {
            self.apply(markdown::delete_lines(&self.edit.text, self.selection()));
            self.enter_table_at_caret();
        }
    }

    pub fn indent_lines(&mut self, out: bool) {
        if self.edits_lines() {
            let (unit, width) = self.indent_unit();
            self.apply(markdown::indent_lines(&self.edit.text, self.selection(), out, &unit, width));
        }
    }

    pub fn make_link(&mut self) {
        if self.is_composing() || self.field().is_some() {
            return;
        }
        if self.tables.cell.is_some() {
            let (from, to) = self.tables.edit.range();
            let e = markdown::link(&self.tables.edit.text, from..to);
            replace(&mut self.tables.edit, e);
            self.sync_cell();
        } else if self.doc.is_some() {
            self.apply(markdown::link(&self.edit.text, self.selection()));
        }
    }

    /// 何も選んでいなければ、行ごと写す。`cut` なら消す。選んでいれば false を返し、入力欄に任せる。
    fn copy_line(&mut self, cut: bool, tx: &mut Tx) -> bool {
        if !self.edits_lines() || !self.selection().is_empty() || self.edit.text.is_empty() {
            return false;
        }
        let (_, line) = markdown::whole_line(&self.edit.text, self.edit.focus);
        tx.copy(line.clone());
        self.copied_line = Some(line);
        if cut {
            self.delete_lines();
        }
        true
    }

    /// キャレットのあるリンクを開く。リンクがなければ false。
    fn open_link(&self, tx: &mut Tx) -> bool {
        let edit = if self.tables.cell.is_some() { &self.tables.edit } else { &self.edit };
        let at = edit.focus;
        // リンクのすぐ後ろにいるときも開く。
        let before = edit.text[..at].char_indices().next_back().map(|(n, _)| n);
        let url = [Some(at), before].into_iter().flatten().find_map(|at| markdown::link_at(&edit.text, at));
        url.is_some_and(|url| tx.open_url(url).is_ok())
    }

    /// 括弧や記号の対に合わせた編集。None なら、そのまま入力する。`blocks` なら囲みコードも作る。
    pub(super) fn paired(&self, edit: &TextEdit, ev: &KeyEvent, blocks: bool) -> Option<Edit> {
        let on = self.pairs();
        if edit.is_composing() || edit.secondary_carets().next().is_some() {
            return None;
        }
        let (from, to) = edit.range();
        match &ev.key {
            Key::Text(typed) if !ev.is_command_chord() => {
                let mut typed = typed.chars();
                let c = typed.next().filter(|_| typed.next().is_none())?;
                pair(&edit.text, from..to, c, on, blocks)
            }
            Key::Backspace if ev.mods == Mods::default() => markdown::erase(&edit.text, from..to, on),
            _ => None,
        }
    }

    /// 日本語入力などが確定した文の、最後の文字に合わせた編集。確定した文字は、キーとしては届かない。
    pub(super) fn paired_commit(&self, edit: &TextEdit, blocks: bool) -> Option<Edit> {
        let (at, to) = edit.range();
        if at != to || edit.is_composing() || edit.secondary_carets().next().is_some() {
            return None;
        }
        let c = edit.text[..at].chars().next_back()?;
        // 打つ前の文で考えて、もう入っているその文字ごと置き換える。
        let from = at - c.len_utf8();
        let before = format!("{}{}", &edit.text[..from], &edit.text[at..]);
        let mut e = pair(&before, from..from, c, self.pairs(), blocks)?;
        e.range.end += c.len_utf8();
        Some(e)
    }

    fn pairs(&self) -> Pairs {
        Pairs { brackets: self.config.pair_brackets, markdown: self.config.pair_markdown }
    }

    /// 表のすぐ隣での Backspace と Delete は、表を壊さずにセルに入る。書きかけの表の最後での Enter は、行を足す。
    fn edit_beside_table(&mut self, key: &Key) -> bool {
        let (text, sel) = (&self.edit.text, self.selection());
        let at = sel.start;
        let inside = markdown::cell_at(text, at);
        if !sel.is_empty() || self.edit.secondary_carets().next().is_some() {
            return false;
        }
        match (key, inside) {
            (Key::Enter, Some((cell, _))) => {
                let ends = markdown::cell_at(text, at + 1).is_none() && !text[..at].ends_with('\n');
                let below = markdown::Cell { row: cell.row + 1, col: 0, ..cell };
                let last = markdown::cell_source(text, below).is_none();
                if ends && last {
                    self.change_table(below, markdown::TableEdit::AddRow(below.row));
                }
                ends && last
            }
            (Key::Backspace, None) if text[..at].ends_with('\n') => {
                let Some((cell, caret)) = markdown::cell_at(text, at - 1) else { return false };
                if text[at..].is_empty() || text[at..].starts_with(['\n', '\r']) {
                    self.apply(Edit { range: at - 1..at, insert: String::new(), select: at - 1..at - 1 });
                }
                self.enter_cell(cell, caret)
            }
            (Key::Delete, None) if text[at..].starts_with('\n') => {
                let Some((cell, _)) = markdown::cell_at(text, at + 1) else { return false };
                self.enter_cell(cell, 0)
            }
            _ => false,
        }
    }

    /// 題名を除いて選ぶ。題名がなければ false を返し、入力欄に全体を選ばせる。
    /// 本文だけを選んだ状態でもう一度押したときも、題名まで広げる。
    pub(super) fn select_body(&mut self) -> bool {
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

    /// 新しいメモの見出しが、作ったときのまま選ばれているか。
    fn starter_selected(&self) -> bool {
        let text = &self.edit.text;
        self.doc.as_ref().and_then(store::Document::starter) == Some(text)
            && self.selection() == (store::HEADING.len()..text.len())
    }

    /// 題名の行にいれば、本文の始まりに移る。本文がなければ、次の行を作る。
    fn leave_title(&mut self) -> bool {
        let (text, sel) = (&self.edit.text, self.selection());
        let start = text[..sel.start].rfind('\n').map_or(0, |n| n + 1);
        let end = text[sel.start..].find('\n').map_or(text.len(), |n| sel.start + n);
        let in_title = sel.end <= end
            && text[start..end].trim_start().starts_with("# ")
            && markdown::body_start(&text[..end]) == Some(end);
        if !in_title {
            return false;
        }
        if end == text.len() {
            self.edit.set_selection(end, end);
            return self.insert("\n");
        }
        let body = markdown::body_start(text).unwrap_or(end + 1);
        self.edit.set_selection(body, body);
        self.enter_table_at_caret();
        self.stirred();
        true
    }

    /// 新しいメモに文章を貼るときは、1 行目が見出しにならないよう、見出しの行ごと置き換える。
    fn make_way_for(&mut self, text: &str) {
        let text = text.trim();
        if self.starter_selected() && (text.contains('\n') || text.starts_with('#')) {
            self.edit.set_selection(0, self.edit.text.len());
        }
    }

    /// 書式つきなら Markdown に直し、画像なら保存して埋め込む。
    fn paste(&mut self, content: &ClipboardContent) -> bool {
        if let Some(embeds) = self.paste_image(content) {
            self.insert(&embeds);
            return true;
        }
        if self.selection().is_empty() && self.copied_line.as_deref() == Some(content.text()) {
            let (line, _) = markdown::whole_line(&self.edit.text, self.edit.focus);
            let (insert, caret) = (content.text().to_owned(), self.edit.focus + content.text().len());
            self.apply(Edit { range: line..line, insert, select: caret..caret });
            return true;
        }
        let in_code = markdown::in_code_block(&self.edit.text, self.selection().start);
        let mut text = markdown::paste_text(content.text(), content.html(), in_code);
        // 表で終わっていれば、続きを書けるように、表の下の行に出る。
        let table = last_table(&text).filter(|_| !in_code);
        if table.is_some() && self.selection().end == self.edit.text.len() {
            text.push_str("\n\n");
        }
        self.make_way_for(&text);
        let from = self.selection().start;
        let pasted = self.insert(&text);
        if let Some(cell) = self.tables.cell
            && table.is_some_and(|at| from + at == cell.table)
        {
            self.step_after(cell.table);
        }
        pasted
    }

    pub(super) fn insert(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        self.edit.finish_composition();
        self.edit.undo_group(|edit| edit.insert(text));
        self.touched();
        self.enter_table_at_caret();
        true
    }

    pub fn paste_plain(&mut self, tx: &mut Tx) {
        tx.read_clipboard(|s: &mut State, content, _| {
            if let Some(field) = s.field() {
                let words: Vec<&str> = content.text().split_whitespace().collect();
                field.insert(&words.join(" "));
                s.look(false);
            } else if s.tables.cell.is_some() {
                s.insert_in_cell(content.text());
            } else if s.doc.is_some() {
                s.make_way_for(content.text());
                s.insert(content.text());
            }
        });
    }

    /// 選んだ範囲を、Markdown の文字と HTML の両方で渡す。選んでいなければ全文。
    pub fn copy_rich(&self, tx: &mut Tx) {
        let (from, to) = self.tables.edit.range();
        if self.tables.cell.is_some() && from < to {
            let source = &self.tables.edit.text[from..to];
            return tx.copy_rich(ClipboardContent::new(source).with_html(markdown::to_html(source)));
        }
        let range = self.selection();
        let range =
            if range.is_empty() || self.tables.cell.is_some() { 0..self.edit.text.len() } else { range };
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
        if self.field().is_some() {
            return;
        }
        if self.tables.cell.is_some() {
            let (from, to) = self.tables.edit.range();
            let e = markdown::wrap(&self.tables.edit.text, from..to, mark);
            replace(&mut self.tables.edit, e);
            self.sync_cell();
        } else if self.doc.is_some() {
            self.apply(markdown::wrap(&self.edit.text, self.selection(), mark));
        }
    }

    /// 1 回の取り消しで戻る編集。
    pub fn apply(&mut self, e: Edit) {
        replace(&mut self.edit, e);
        self.touched();
    }

    /// true なら、キャレットを動かさない。
    fn press(&mut self, press: &InputPress, tx: &mut Tx) -> bool {
        self.leave_table();
        self.pressed(press.point().y);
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

/// `name` を先に試し、ない文字は `rest` で出す。
fn pair(src: &str, sel: Range<usize>, c: char, on: Pairs, blocks: bool) -> Option<Edit> {
    let fence = blocks.then(|| markdown::fence(src, sel.clone(), c, on)).flatten();
    fence.or_else(|| markdown::typed(src, sel, c, on))
}

pub(super) fn css_family(name: &str, rest: &str) -> String {
    format!("\"{}\", {rest}", name.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(super) fn replace(edit: &mut TextEdit, e: Edit) {
    if e.range.is_empty() && e.insert.is_empty() {
        return edit.set_selection(e.select.start, e.select.end);
    }
    edit.undo_group(|edit| {
        edit.set_selection(e.range.start, e.range.end);
        edit.insert(&e.insert);
    });
    edit.set_selection(e.select.start, e.select.end);
}
