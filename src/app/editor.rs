//! 入力欄。Markdown の見た目と、Enter・Tab・チェックの扱い。
use super::state::State;
use crate::markdown::{self, Edit, Style};
use rune::tok;
use rune::{
    ClipboardContent, El, InputPress, Key, KeyEvent, LineFill, Span, TextHighlight, TextStyle, Tx, text_input,
};
use std::ops::Range;

const HEADING: [f32; 6] = [28.0, 23.0, 20.0, 18.0, 17.0, 16.0];

pub fn editor(s: &State, dark: bool) -> El {
    let t = tok::theme(dark);
    let accent = tok::accent(0, dark);
    let (quiet, code) = (t.text_secondary.alpha(0.6), t.text.alpha(0.06));
    let styled = s.styled();
    let (mut spans, mut fills, mut strikes) = (vec![], vec![], vec![]);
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
                fills.push(LineFill::new(r.start, r.end).left_bar(3.0, accent));
            }
            Style::CodeBlock => {
                spans.extend(mono(&s.edit.text, r.clone()));
                fills.push(LineFill::new(r.start, r.end).bg(code));
            }
            Style::Done => {
                spans.push(span.color(t.text_secondary));
                strikes.push((r.start, r.end, None));
            }
        }
    }
    // 引用の `> ` は消さずに透明にし、左の線と本文の間を空ける。
    let (quotes, hidden): (Vec<_>, Vec<_>) =
        styled.hidden.into_iter().partition(|r| s.edit.text[r.clone()].trim_start().starts_with('>'));
    spans.extend(quotes.into_iter().map(|r| Span::new(r.start, r.end).color(t.text.alpha(0.0))));
    let mut body = TextStyle::new(16.0, 400.0);
    body.line_height = 27.0;
    text_input(&s.edit, body)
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
        .text_highlights(
            s.find.jumped.clone().map(|r| TextHighlight::new(r, accent.alpha(0.25)).key("found")),
        )
        .on_edit(|s: &mut State| &mut s.edit)
        .on_input_change(|s: &mut State, _| s.touched())
        // キャレットの行が変わったら、記号の表示を変えるために描き直す。
        .on_input_selection(|s: &mut State, _| s.stirred())
        .caret_blink(s.caret_blinks())
        .on_input_key(|s: &mut State, ev, _: &mut Tx| s.edit_key(ev))
        .on_input_press(|s: &mut State, press, tx: &mut Tx| s.press(press, tx))
        .on_input_paste(|s: &mut State, content, _: &mut Tx| s.paste(content))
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
