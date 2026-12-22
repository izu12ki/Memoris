//! 本文は書き換えず、装飾する範囲と、カーソルのない行で隠す記号の範囲を返す。
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    Heading(u8),
    Bold,
    Italic,
    Strike,
    Code,
    Link,
    /// 薄く見せる記号。
    Marker,
    Quote,
    CodeBlock,
    /// 済んだチェックの文章。
    Done,
}

/// 範囲はバイト位置で、開始位置の昇順。
#[derive(Debug, Default)]
pub struct Styled {
    pub styles: Vec<(Range<usize>, Style)>,
    pub hidden: Vec<Range<usize>>,
}

/// `active` は選択範囲。触れている行では記号を見せる。
pub fn style(src: &str, active: Range<usize>) -> Styled {
    let mut out = Walker::default();
    for (line, kind) in lines(src) {
        let shown = active.start <= line.end && active.end >= line.start;
        match kind {
            Kind::Verbatim => {}
            Kind::Fence(quote) | Kind::Code(quote) => {
                let body = line.start + quote..line.end;
                if quote > 0 {
                    out.styles.push((line.clone(), Style::Quote));
                    out.mark(line.start..body.start, shown);
                }
                out.styles.push((body.clone(), Style::CodeBlock));
                if matches!(kind, Kind::Fence(_)) {
                    out.styles.push((body, Style::Marker));
                }
            }
            Kind::Text => out.line(src, line, shown),
        }
    }
    out.styles.sort_by_key(|(r, _)| r.start);
    out.hidden.sort_by_key(|r| r.start);
    Styled { styles: out.styles, hidden: out.hidden }
}

/// `at` にあるリンクの行き先。開いてよい種類だけ。
pub fn link_at(src: &str, at: usize) -> Option<&str> {
    let line = text_line(src, at)?;
    let mut out = Walker::default();
    out.line(src, line, true);
    let (_, url) = out.links.into_iter().find(|(r, _)| r.contains(&at))?;
    let url = src[url].split_whitespace().next()?;
    let scheme = url.split_once(':')?.0.to_ascii_lowercase();
    ["http", "https", "mailto"].contains(&scheme.as_str()).then_some(url)
}

/// 囲みコードの中か。囲みの行も含む。
pub fn in_code_block(src: &str, at: usize) -> bool {
    line_at(src, at).is_some_and(|(_, k)| matches!(k, Kind::Fence(_) | Kind::Code(_)))
}

/// `at` を含む `[ ]` や `[x]` の範囲。
pub fn task_box_at(src: &str, at: usize) -> Option<Range<usize>> {
    let line = text_line(src, at)?;
    let task = line.start + prefix(&src[line]).task?;
    (task..task + 3).contains(&at).then_some(task..task + 3)
}

/// `at` のある行。囲みコードや表の中なら None。
fn text_line(src: &str, at: usize) -> Option<Range<usize>> {
    line_at(src, at).filter(|(_, k)| *k == Kind::Text).map(|(l, _)| l)
}

pub(super) fn line_at(src: &str, at: usize) -> Option<(Range<usize>, Kind)> {
    lines(src).find(|(l, _)| at <= l.end)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Text,
    /// 先頭の設定と表。書いたまま見せる。
    Verbatim,
    /// 囲みコード。数は、引用の中にあるときの `> ` の長さ。
    Fence(usize),
    Code(usize),
}

/// 行ごとの範囲（改行は含まない）と種類。
fn lines(src: &str) -> impl Iterator<Item = (Range<usize>, Kind)> {
    let front = front_matter_end(src);
    let mut next = Some(0);
    let mut fence: Option<(char, usize, bool)> = None;
    let mut table = false;
    std::iter::from_fn(move || {
        let start = next?;
        let end = src[start..].find('\n').map_or(src.len(), |n| start + n);
        next = (end < src.len()).then_some(end + 1);
        let quote = prefix(&src[start..end]).quote;
        // 引用が終われば、その中のコードも終わる。
        fence = fence.filter(|(_, _, quoted)| !quoted || quote > 0);
        let quote = if fence.is_some_and(|(_, _, quoted)| !quoted) { 0 } else { quote };
        let line = src[start + quote..end].trim();
        let header = !table && quote == 0 && line.contains('|') && {
            let below = src[next.unwrap_or(src.len())..].lines().next().unwrap_or_default();
            is_table_rule(below) && cells(below).count() == cells(line).count()
        };
        table = quote == 0 && line.contains('|') && (table || header || line.starts_with('|'));
        let kind = if start < front {
            Kind::Verbatim
        } else if let Some((mark, len, _)) = fence {
            if line.len() >= len && line.chars().all(|c| c == mark) {
                fence = None;
                Kind::Fence(quote)
            } else {
                Kind::Code(quote)
            }
        } else if let Some(mark @ ('`' | '~')) = line.chars().next()
            && let len = line.chars().take_while(|c| *c == mark).count()
            && len >= 3
            && !line[len..].contains('`')
        {
            fence = Some((mark, len, quote > 0));
            Kind::Fence(quote)
        } else if table {
            Kind::Verbatim
        } else {
            Kind::Text
        };
        Some((start..end, kind))
    })
}

fn cells(row: &str) -> impl Iterator<Item = &str> {
    let row = row.trim();
    row.strip_prefix('|').unwrap_or(row).trim_end_matches('|').split('|').map(str::trim)
}

/// 表の見出しの下の、`--- | :-:` のような行か。
fn is_table_rule(line: &str) -> bool {
    let rule = |cell: &str| {
        let dashes = cell.strip_prefix(':').unwrap_or(cell);
        let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
        !dashes.is_empty() && dashes.bytes().all(|b| b == b'-')
    };
    line.contains('|') && cells(line).all(rule)
}

/// 先頭の設定の長さ。区切り線に挟まれただけの文章なら 0。
pub fn settings_end(src: &str) -> usize {
    let end = front_matter_end(src);
    let key = |l: &str| {
        l.split_once(':').is_some_and(|(k, v)| !k.is_empty() && (v.is_empty() || v.starts_with(' ')))
    };
    let mut inside =
        src[..end].lines().map(str::trim_end).filter(|l| !l.is_empty() && *l != "---").peekable();
    let settings = inside.peek().is_some_and(|l| key(l) || l.starts_with('#'))
        && inside.all(|l| key(l) || l.starts_with([' ', '\t', '-', '#']));
    if settings { end } else { 0 }
}

/// 先頭の `---` から次の `---` までの長さ。なければ 0。
fn front_matter_end(src: &str) -> usize {
    let mut at = 0;
    for (n, line) in src.split_inclusive('\n').enumerate() {
        let rule = line.trim_end() == "---";
        if n == 0 && !rule {
            return 0;
        }
        at += line.len();
        if n > 0 && rule {
            return at;
        }
    }
    0
}

/// 行頭の記号。位置はすべて行頭からのバイト数。
pub(super) struct Prefix {
    /// 引用の `> ` の終わり。
    pub quote: usize,
    /// 箇条書きの記号（`-` や `1.`）。
    pub bullet: Option<Range<usize>>,
    /// チェックの `[`。
    pub task: Option<usize>,
    pub content: usize,
}

pub(super) fn prefix(line: &str) -> Prefix {
    let indent = |at: usize| at + line[at..].len() - line[at..].trim_start_matches([' ', '\t']).len();
    let mut quote = 0;
    while line[indent(quote)..].starts_with('>') {
        quote = indent(quote) + 1;
        quote += usize::from(line[quote..].starts_with(' '));
    }
    let mut p = Prefix { quote, bullet: None, task: None, content: quote };
    let start = indent(quote);
    let rest = &line[start..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let len = match rest[digits..].chars().next() {
        Some('-' | '*' | '+') if digits == 0 => 1,
        Some('.' | ')') if (1..=9).contains(&digits) => digits + 1,
        _ => return p,
    };
    if rest[len..].starts_with(' ') {
        p.bullet = Some(start..start + len);
        p.content = start + len + 1;
        if ["[ ] ", "[x] ", "[X] "].iter().any(|b| line[p.content..].starts_with(b)) {
            p.task = Some(p.content);
            p.content += 4;
        }
    }
    p
}

#[derive(Default)]
struct Walker {
    styles: Vec<(Range<usize>, Style)>,
    hidden: Vec<Range<usize>>,
    /// リンク全体と、行き先の範囲。
    links: Vec<(Range<usize>, Range<usize>)>,
}

impl Walker {
    fn mark(&mut self, r: Range<usize>, shown: bool) {
        if shown { self.styles.push((r, Style::Marker)) } else { self.hidden.push(r) }
    }

    fn line(&mut self, src: &str, line: Range<usize>, shown: bool) {
        let text = &src[line.clone()];
        let p = prefix(text);
        let at = |n: usize| line.start + n;
        if p.quote > 0 {
            self.styles.push((line.clone(), Style::Quote));
            self.mark(at(0)..at(p.quote), shown);
        }
        if let Some(bullet) = p.bullet {
            let end = p.task.map_or(bullet.end, |t| t + 3);
            self.styles.push((at(bullet.start)..at(end), Style::Marker));
            if p.task.is_some_and(|t| !text[t..].starts_with("[ ]")) && p.content < text.len() {
                self.styles.push((at(p.content)..line.end, Style::Done));
            }
        }
        let mut from = p.content;
        let body = text[from..].trim_start();
        let level = body.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&level) && body[level..].starts_with(' ') {
            from = text.len() - body.len();
            self.styles.push((at(from)..line.end, Style::Heading(level as u8)));
            self.mark(at(from)..at(from + level + 1), shown);
            from += level + 1;
        }
        self.inline(src, at(from)..line.end, shown);
    }

    fn inline(&mut self, src: &str, r: Range<usize>, shown: bool) {
        // 対になる記号がもうないと分かったら、長い行で探し直さない。
        let mut unmatched: Vec<&str> = Vec::new();
        let mut i = r.start;
        while let Some(c) = src[i..r.end].chars().next() {
            let rest = &src[i..r.end];
            let run = rest.chars().take_while(|x| *x == c).count();
            let before = src[r.start..i].chars().next_back();
            let step = match c {
                '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
                '`' if !unmatched.contains(&&rest[..run]) => {
                    match rest[run..].find(&rest[..run]).filter(|n| *n > 0) {
                        Some(n) => {
                            self.mark(i..i + run, shown);
                            self.styles.push((i + run..i + run + n, Style::Code));
                            self.mark(i + run + n..i + 2 * run + n, shown);
                            2 * run + n
                        }
                        None => {
                            unmatched.push(&rest[..run]);
                            run
                        }
                    }
                }
                '!' if rest[1..].starts_with('[') => 1 + link(&rest[1..]).map_or(0, |(_, url)| url.end + 1),
                '[' if run > 1 => rest.find("]]").map_or(run, |n| n + 2),
                '[' if !unmatched.contains(&"[") => match link(rest) {
                    Some((text, url)) => {
                        let end = i + url.end + 1;
                        self.links.push((i..end, i + url.start..i + url.end));
                        self.mark(i..i + 1, shown);
                        self.styles.push((i + 1..i + text.end, Style::Link));
                        self.inline(src, i + 1..i + text.end, shown);
                        self.mark(i + text.end..end, shown);
                        end - i
                    }
                    None => {
                        if !rest.contains("](") {
                            unmatched.push("[");
                        }
                        1
                    }
                },
                'h' if !before.is_some_and(char::is_alphanumeric) => match bare_url(rest) {
                    0 => 1,
                    n => {
                        self.links.push((i..i + n, i..i + n));
                        self.styles.push((i..i + n, Style::Link));
                        n
                    }
                },
                '*' | '_' | '~' => {
                    let d = run.min(2);
                    let mark = &rest[..d];
                    let word = c == '_' && before.is_some_and(char::is_alphanumeric);
                    let opens = run <= 3 && !(c == '~' && run != 2) && !word;
                    let opens = opens && rest[run..].chars().next().is_some_and(|x| !x.is_whitespace());
                    if !opens || unmatched.contains(&mark) {
                        run
                    } else if let Some(n) = closing(&rest[d..], c, d) {
                        let (a, b) = (i + d, i + d + n);
                        let kind = match (c, d) {
                            ('~', _) => Style::Strike,
                            (_, 2) => Style::Bold,
                            _ => Style::Italic,
                        };
                        self.mark(i..a, shown);
                        self.styles.push((a..b, kind));
                        self.inline(src, a..b, shown);
                        self.mark(b..b + d, shown);
                        n + 2 * d
                    } else {
                        unmatched.push(mark);
                        run
                    }
                }
                _ => c.len_utf8(),
            };
            i += step;
        }
    }
}

/// 強調を閉じる記号の位置。`text` は開く記号の次から。
fn closing(text: &str, mark: char, len: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if c == '\\' {
            at += 1 + text[at + 1..].chars().next().map_or(0, char::len_utf8);
            continue;
        }
        if c != mark {
            at += c.len_utf8();
            continue;
        }
        let run = text[at..].chars().take_while(|x| *x == mark).count();
        let after_space = text[..at].chars().next_back().is_none_or(char::is_whitespace);
        let in_word = mark == '_' && text[at + run..].chars().next().is_some_and(char::is_alphanumeric);
        // 3 つ並ぶときは、内側の強調が先に閉じる。
        if !after_space && !in_word && (run == len || run == 3) {
            return Some(at + run - len);
        }
        at += run;
    }
    None
}

/// `[文字](行き先)` の、文字と行き先の範囲。
fn link(rest: &str) -> Option<(Range<usize>, Range<usize>)> {
    let close = rest.find(']').filter(|n| *n > 1)?;
    if rest[1..close].contains('[') || !rest[close + 1..].starts_with('(') {
        return None;
    }
    let start = close + 2;
    let mut depth = 0;
    for (n, c) in rest[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some((1..close, start..start + n)),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// 裸の URL の長さ。URL でなければ 0。
fn bare_url(rest: &str) -> usize {
    let Some(scheme) = ["https://", "http://"].into_iter().find(|s| rest.starts_with(s)) else { return 0 };
    let stop = |c: char| c.is_whitespace() || "<>\"'`、。，．「」『』（）【】".contains(c);
    let mut url = &rest[..rest.find(stop).unwrap_or(rest.len())];
    while let Some(c) = url.chars().next_back() {
        let extra = c == ')' && url.matches(')').count() > url.matches('(').count();
        if !(".,;:!?*_~".contains(c) || extra) {
            break;
        }
        url = &url[..url.len() - 1];
    }
    if url.len() > scheme.len() { url.len() } else { 0 }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)] // 範囲 1 つの一覧と比べるため
mod tests {
    use super::*;

    /// 指定した種類の装飾が付いた文字列。
    fn styled(src: &str, want: Style) -> Vec<&str> {
        style(src, usize::MAX..usize::MAX)
            .styles
            .into_iter()
            .filter(|(_, s)| *s == want)
            .map(|(r, _)| &src[r])
            .collect()
    }
    /// 記号を隠した後に見える文字列。
    fn visible(src: &str) -> String {
        let mut out = src.to_owned();
        for r in style(src, usize::MAX..usize::MAX).hidden.into_iter().rev() {
            out.replace_range(r, "");
        }
        out
    }

    #[test]
    fn hides_markers_away_from_the_caret() {
        let src = "# 見出し\nこれは**太字**です";
        let b = src.find("**").unwrap();
        assert_eq!(style(src, 0..0).hidden, [b..b + 2, b + 8..b + 10]);
        assert_eq!(style(src, src.len()..src.len()).hidden, [0..2]);
    }

    #[test]
    fn shows_markers_on_every_selected_line() {
        let src = "**a**\n**b**\n**c**";
        assert!(style(src, 2..14).hidden.is_empty());
        assert_eq!(style(src, 2..8).hidden.len(), 2);
    }

    #[test]
    fn styles_each_supported_form() {
        for n in 1..=6 {
            let src = format!("{} 題", "#".repeat(n));
            assert_eq!(styled(&src, Style::Heading(n as u8)), [&src]);
            assert_eq!(visible(&src), "題");
        }
        assert!(styled("####### 題", Style::Heading(6)).is_empty());
        assert!(styled("#タグ", Style::Heading(1)).is_empty());
        for (src, kind, text) in [
            ("a **b** c", Style::Bold, "b"),
            ("a __b__ c", Style::Bold, "b"),
            ("a *b* c", Style::Italic, "b"),
            ("a _b_ c", Style::Italic, "b"),
            ("a ~~b~~ c", Style::Strike, "b"),
            ("a `b` c", Style::Code, "b"),
            ("a [b](https://x.jp/a_(b)) c", Style::Link, "b"),
        ] {
            assert_eq!(styled(src, kind), [text], "{src}");
            assert_eq!(visible(src), "a b c", "{src}");
        }
        assert_eq!(visible("***両方***"), "両方");
        assert_eq!(styled("***両方***", Style::Bold), ["*両方*"]);
        assert_eq!(styled("***両方***", Style::Italic), ["両方"]);
        assert_eq!(visible("*a **b** c*"), "a b c");
        assert_eq!(styled("見て https://x.jp/a_b_c 。", Style::Link), ["https://x.jp/a_b_c"]);
        for (src, mark) in [
            ("- a", "-"),
            ("* a", "*"),
            ("  + a", "+"),
            ("1. a", "1."),
            ("- [ ] a", "- [ ]"),
            ("- [x] a", "- [x]"),
        ] {
            assert_eq!(styled(src, Style::Marker), [mark], "{src}");
            assert_eq!(visible(src), src, "一覧の記号は隠さない");
        }
        assert_eq!(styled("- [x] 済み", Style::Done), ["済み"]);
        assert_eq!(styled("> 引用", Style::Quote), ["> 引用"]);
        assert_eq!(visible("> 引用"), "引用");
        assert_eq!(styled("```\na\n```\nb", Style::CodeBlock), ["```", "a", "```"]);
    }

    #[test]
    fn code_is_left_alone() {
        for src in ["```\n**a**\n# b\n```", "~~~\n**a**\n```\n**b**\n~~~", "`**x**`は", "```\n**閉じない**\n"]
        {
            let shown = visible(src);
            assert!(shown.contains("**"), "{src} → {shown}");
            assert!(styled(src, Style::Bold).is_empty(), "{src}");
        }
        assert!(in_code_block("a\n```\nb\n```\nc", 7));
        assert!(!in_code_block("a\n```\nb\n```\nc", 0));
        assert!(!in_code_block("a\n```\nb\n```\nc", 13));
        assert!(in_code_block("```\n", 4), "閉じる前の次の行");
    }

    #[test]
    fn front_matter_tables_and_wikilinks_stay_as_written() {
        for src in [
            "---\n# コメント\ntags:\n- a\n---",
            "| **a** | b |\n|---|---|",
            "[[リンク|**別名**]]",
            "![図](a.png)",
        ] {
            let s = style(src, usize::MAX..usize::MAX);
            assert!(s.hidden.is_empty() && s.styles.is_empty(), "{src}: {s:?}");
        }
        assert_eq!(visible("---\na: 1\n---\n# 題"), "---\na: 1\n---\n題");
        assert_eq!(visible("---\n# 閉じていない"), "---\n閉じていない");
    }

    #[test]
    fn arithmetic_and_snake_case_are_not_emphasis() {
        for src in ["2 * 3 * 4", "a_b_c", r"\*x\*", "**", "****", "* ", "[a](", "a ** b ** c"] {
            assert_eq!(visible(src), src);
        }
    }

    #[test]
    fn ranges_are_on_character_boundaries() {
        let src = "# 👨‍👩‍👧 **が\u{3099}** `é` [🗾](https://x.jp)\n- [x] *👍🏽*\\";
        for at in 0..=src.len() {
            let s = style(src, at..at);
            for r in s.styles.iter().map(|(r, _)| r).chain(&s.hidden) {
                assert!(
                    src.is_char_boundary(r.start) && src.is_char_boundary(r.end) && r.start < r.end,
                    "{r:?}"
                );
            }
            assert!(s.hidden.windows(2).all(|w| w[0].end <= w[1].start));
            let _ = (link_at(src, at), in_code_block(src, at), task_box_at(src, at));
        }
    }

    #[test]
    fn only_safe_links_open() {
        for (src, want) in [
            ("[a](https://x.jp/(1))", Some("https://x.jp/(1)")),
            ("[a](HTTP://x.jp)", Some("HTTP://x.jp")),
            ("[a](mailto:a@x.jp)", Some("mailto:a@x.jp")),
            ("[a](https://x.jp \"題\")", Some("https://x.jp")),
            ("[a](file:///etc/passwd)", None),
            ("[a](javascript:alert(1))", None),
            ("[a](note.md)", None),
            ("`[a](https://x.jp)`", None),
        ] {
            assert_eq!(link_at(src, 1), want, "{src}");
        }
        let bare = "見て https://x.jp/a。";
        assert_eq!(link_at(bare, bare.find("x.jp").unwrap()), Some("https://x.jp/a"));
        assert_eq!(link_at(bare, 0), None);
    }

    #[test]
    fn finds_the_task_box() {
        let src = "a\n  - [ ] b";
        assert_eq!(task_box_at(src, 7), Some(6..9));
        assert_eq!(task_box_at(src, 10), None);
        assert_eq!(task_box_at("[ ] a", 1), None);
        assert_eq!(task_box_at("```\n- [ ] a\n```", 7), None);
    }

    /// 1 行が長くても、対応しない記号の探し直しで固まらない。
    #[test]
    fn a_long_line_of_unmatched_marks_is_quick() {
        let src = "[*a `_".repeat(50_000);
        let t = std::time::Instant::now();
        style(&src, 0..0);
        assert!(t.elapsed().as_secs() < 5, "{:?}", t.elapsed());
    }

    #[test]
    fn quotes_need_no_space_and_may_hold_code() {
        assert_eq!(styled(">a\n>\n> b", Style::Quote), [">a", ">", "> b"]);
        assert_eq!(visible(">**a**"), "a");
        let src = "> ```\n> **a**\n> ```\n> **b**";
        assert_eq!(styled(src, Style::Bold), ["b"]);
        assert_eq!(styled(src, Style::CodeBlock), ["```", "**a**", "```"]);
        assert_eq!(styled(src, Style::Quote).len(), 4);
        assert!(in_code_block(src, 10));
        // 引用が終われば、閉じていないコードも終わる。
        assert_eq!(styled("> ```\n> a\n**b**", Style::Bold), ["b"]);
        assert_eq!(styled("```\n> a\n```", Style::Quote), [""; 0]);
    }

    #[test]
    fn tables_without_a_leading_bar_stay_as_written() {
        let src = "**見出し** | b\n--- | :-:\n**1** | 2\n\n**後** | x";
        assert_eq!(styled(src, Style::Bold), ["後"]);
        // 区切りの行がなければ、ただの文章。
        assert_eq!(styled("**a** | b\nc", Style::Bold), ["a"]);
        assert_eq!(styled("**a**\n---", Style::Bold), ["a"]);
        assert_eq!(styled("**a** | b\n---", Style::Bold), ["a"]);
    }
}
