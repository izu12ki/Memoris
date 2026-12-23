//! Enter、Tab、太字、チェックの編集。1 つの置き換えとして返し、取り消しも 1 回で戻る。
use super::style::{Kind, line_at, lines, prefix, task_box_at};
use std::ops::Range;

/// `range` を `insert` に置き換え、`select` を選ぶ。`select` は置き換えた後の位置。
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    pub range: Range<usize>,
    pub insert: String,
    pub select: Range<usize>,
}

/// 箇条書きなどを続ける。None なら普通の改行。
pub fn enter(src: &str, sel: Range<usize>) -> Option<Edit> {
    if !sel.is_empty() {
        return None;
    }
    // 改行が混ざったファイルでは `\r` も本文にある。その前で改行し、行の改行をそろえる。
    let inside_crlf = src[..sel.start].ends_with('\r') && src[sel.start..].starts_with('\n');
    let at = sel.start - usize::from(inside_crlf);
    let (line, kind) = line_at(src, at)?;
    let text = &src[line.clone()];
    let crlf = text.ends_with('\r') && line.end < src.len();
    let text = if crlf { &text[..text.len() - 1] } else { text };
    let newline = if crlf { "\r\n" } else { "\n" };
    let insert = |more: &str| {
        let caret = at + newline.len() + more.len();
        Some(Edit { range: at..at, insert: format!("{newline}{more}"), select: caret..caret })
    };
    let ordinary = if crlf { insert("") } else { None };
    let p = match kind {
        Kind::Text => prefix(text),
        Kind::Fence(quote) | Kind::Code(quote) if quote > 0 && at >= line.start + quote => {
            return insert(&text[..quote]);
        }
        _ => return ordinary,
    };
    if p.content == 0 || at < line.start + p.content {
        return ordinary;
    }
    if text[p.content..].trim().is_empty() {
        let range = line.start..line.start + text.len();
        return Some(Edit { range, insert: String::new(), select: line.start..line.start });
    }
    let mut more = text[..p.quote].to_owned();
    if let Some(b) = p.bullet {
        more += &text[p.quote..b.start];
        let bullet = &text[b];
        match bullet[..bullet.len() - 1].parse::<u32>() {
            Ok(n) => more += &format!("{}{}", n + 1, &bullet[bullet.len() - 1..]),
            Err(_) => more += bullet,
        }
        more += if p.task.is_some() { " [ ] " } else { " " };
    }
    insert(&more)
}

/// 選んだ行の先頭に `unit`（タブか空白）を足す。`out` なら 1 段減らす。`width` は 1 段の空白の数。
pub fn indent(src: &str, sel: Range<usize>, out: bool, unit: &str, width: usize) -> Edit {
    let start = src[..sel.start].rfind('\n').map_or(0, |n| n + 1);
    // 次の行の頭まで選んでいるだけなら、その行は含めない。
    let last = if sel.end > sel.start && src[..sel.end].ends_with('\n') { sel.end - 1 } else { sel.end };
    let end = src[last..].find('\n').map_or(src.len(), |n| last + n);
    if sel.is_empty() && !out && prefix(&src[start..end]).bullet.is_none() {
        let caret = sel.start + unit.len();
        return Edit { range: sel, insert: unit.into(), select: caret..caret };
    }
    let mut insert = String::new();
    let mut first = 0;
    let mut at = start;
    for (n, line) in src[start..end].split('\n').enumerate() {
        if n > 0 {
            insert.push('\n');
        }
        let above = &src[..at];
        at += line.len() + 1;
        let cut = match line.as_bytes() {
            _ if !out => 0,
            [b'\t', ..] => 1,
            _ => outdent(above, line, width),
        };
        let add = if out || line.is_empty() { "" } else { unit };
        if n == 0 {
            first = add.len() as isize - cut as isize;
        }
        insert += add;
        insert += &line[cut..];
    }
    let grown = insert.len() as isize - (end - start) as isize;
    // 行頭からの選択は、行頭のままにする。
    let at_line_start = sel.start == start && !sel.is_empty();
    let from = if at_line_start { start } else { sel.start.saturating_add_signed(first).max(start) };
    let to = if sel.is_empty() { from } else { sel.end.saturating_add_signed(grown).max(from) };
    Edit { range: start..end, insert, select: from..to }
}

/// 減らす空白の数。`width` より浅い字下げで書かれたメモでも 1 段ずつ戻るよう、上の行にそろえる。
fn outdent(above: &str, line: &str, width: usize) -> usize {
    let spaces = |l: &str| l.len() - l.trim_start_matches(' ').len();
    let now = spaces(line);
    let shallower = above.lines().rev().filter(|l| !l.trim().is_empty()).map(spaces).find(|n| *n < now);
    now.min(width).min(now - shallower.unwrap_or(0))
}

/// `mark`（`**` か `*`）で囲む。すでに囲まれていれば外す。
pub fn wrap(src: &str, sel: Range<usize>, mark: &str) -> Edit {
    let picked = &src[sel.clone()];
    let mut sel = sel;
    if !picked.trim().is_empty() {
        sel.start += picked.len() - picked.trim_start().len();
        sel.end = sel.start + picked.trim().len();
        // 記号ごと選んでいれば、中身だけを見る。
        let text = &src[sel.clone()];
        let stars = (text.len() - text.trim_start_matches('*').len())
            .min(text.len() - text.trim_end_matches('*').len());
        if stars * 2 < text.len() {
            sel = sel.start + stars..sel.end - stars;
        }
    }
    let before = src[..sel.start].len() - src[..sel.start].trim_end_matches('*').len();
    let after = src[sel.end..].len() - src[sel.end..].trim_start_matches('*').len();
    let around = before.min(after);
    let n = mark.len();
    let inner = src[sel.clone()].to_owned();
    if if n == 2 { around >= 2 } else { around % 2 == 1 } {
        let select = sel.start - n..sel.end - n;
        return Edit { range: sel.start - n..sel.end + n, insert: inner, select };
    }
    Edit { insert: format!("{mark}{inner}{mark}"), select: sel.start + n..sel.end + n, range: sel }
}

/// `at` にあるチェックを切り替える。
pub fn toggle_task(src: &str, at: usize) -> Option<Edit> {
    let inside = task_box_at(src, at)?.start + 1;
    let insert = if src[inside..].starts_with(' ') { "x" } else { " " };
    Some(Edit { range: inside..inside + 1, insert: insert.into(), select: at..at })
}

/// 選んだ行のチェックをまとめて切り替える。1 つでも空きがあれば、すべてに付ける。
pub fn toggle_tasks(src: &str, sel: Range<usize>) -> Option<Edit> {
    let start = src[..sel.start].rfind('\n').map_or(0, |n| n + 1);
    // 次の行の頭まで選んでいるだけなら、その行は含めない。
    let last = if sel.end > sel.start && src[..sel.end].ends_with('\n') { sel.end - 1 } else { sel.end };
    let inside: Vec<usize> = lines(src)
        .skip_while(|(l, _)| l.end < start)
        .take_while(|(l, _)| l.start <= last)
        .filter(|(_, k)| *k == Kind::Text)
        .filter_map(|(l, _)| Some(l.start + prefix(&src[l]).task? + 1))
        .collect();
    let (first, end) = (*inside.first()?, inside.last()? + 1);
    let mark = if inside.iter().any(|n| src[*n..].starts_with(' ')) { "x" } else { " " };
    let mut insert = src[first..end].to_owned();
    for n in inside {
        insert.replace_range(n - first..n - first + 1, mark);
    }
    Some(Edit { range: first..end, insert, select: sel })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` がキャレット、2 つあれば選択範囲。
    fn parse(s: &str) -> (String, Range<usize>) {
        let a = s.find('|').unwrap();
        let rest = s[a + 1..].find('|').map_or(a, |b| a + b);
        (s.replace('|', ""), a..rest)
    }
    fn show(src: &str, e: &Edit) -> String {
        let mut out = src.to_owned();
        out.replace_range(e.range.clone(), &e.insert);
        if !e.select.is_empty() {
            out.insert(e.select.end, '|');
        }
        out.insert(e.select.start, '|');
        out
    }
    fn on_enter(s: &str) -> Option<String> {
        let (src, sel) = parse(s);
        enter(&src, sel).map(|e| show(&src, &e))
    }
    fn on_tab(s: &str, out: bool) -> String {
        let (src, sel) = parse(s);
        show(&src, &indent(&src, sel, out, "  ", 2))
    }
    fn on_wrap(s: &str, mark: &str) -> String {
        let (src, sel) = parse(s);
        show(&src, &wrap(&src, sel, mark))
    }

    #[test]
    fn toggles_every_selected_task() {
        for (from, to) in [
            ("- [ ] a|", Some("- [x] a|")),
            ("|- [x] a", Some("|- [ ] a")),
            ("1. [ ] あ|", Some("1. [x] あ|")),
            ("|- [ ] a\n字\n  - [x] b|\n- [ ] c", Some("|- [x] a\n字\n  - [x] b|\n- [ ] c")),
            ("|- [x] a\n|- [x] b", Some("|- [ ] a\n|- [x] b")),
            ("- a|", None),
            ("- [ ] a\n|", None),
            ("```\n- [ ] a|\n```", None),
        ] {
            let (src, sel) = parse(from);
            assert_eq!(toggle_tasks(&src, sel).map(|e| show(&src, &e)).as_deref(), to, "{from}");
        }
    }

    #[test]
    fn enter_continues_lists() {
        for (from, to) in [
            ("- a|", "- a\n- |"),
            ("- a|b", "- a\n- |b"),
            ("  * a|", "  * a\n  * |"),
            ("9. a|", "9. a\n10. |"),
            ("1) a|", "1) a\n2) |"),
            ("- [x] a|", "- [x] a\n- [ ] |"),
            ("> a|", "> a\n> |"),
            ("> - a|", "> - a\n> - |"),
            ("前\n- あ|\n後", "前\n- あ\n- |\n後"),
        ] {
            assert_eq!(on_enter(from).as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn enter_on_an_empty_item_ends_the_list() {
        for (from, to) in [("- a\n- |", "- a\n|"), ("- [ ] |\nb", "|\nb"), ("> |", "|"), ("1. |", "|")] {
            assert_eq!(on_enter(from).as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn enter_elsewhere_is_ordinary() {
        for s in ["a|", "|", "|- a", "-| a", "- |a|", "```\n- a|\n```", "---\n- a|\n---", "**a|**"] {
            assert_eq!(on_enter(s), None, "{s}");
        }
    }

    #[test]
    fn tab_indents_items_and_selected_lines() {
        for (from, out, to) in [
            ("- a|", false, "  - a|"),
            ("1. |a", false, "  1. |a"),
            ("a|b", false, "a  |b"),
            ("  - a|", true, "- a|"),
            (" - a|", true, "- a|"),
            ("|- a", true, "|- a"),
            ("  |- a", true, "|- a"),
            ("\t- a|", true, "- a|"),
            ("|a\nb|\nc", false, "|  a\n  b|\nc"),
            ("|a\n|b", false, "|  a\n|b"),
            ("|  a\n  b|", true, "|a\nb|"),
            ("|a\n\nb|", false, "|  a\n\n  b|"),
        ] {
            assert_eq!(on_tab(from, out), to, "{from}");
        }
    }

    #[test]
    fn indents_with_tabs_or_the_chosen_width() {
        for (from, out, unit, to) in [
            ("- a|", false, "\t", "\t- a|"),
            ("a|b", false, "\t", "a\t|b"),
            ("|a\nb|", false, "\t", "|\ta\n\tb|"),
            ("\t\t- a|", true, "\t", "\t- a|"),
            ("- a|", false, "    ", "    - a|"),
            ("- a\n    - b|", true, "\t", "- a\n- b|"),
            ("- a\n  - b\n    - c|", true, "\t", "- a\n  - b\n  - c|"),
        ] {
            let (src, sel) = parse(from);
            assert_eq!(show(&src, &indent(&src, sel, out, unit, 4)), to, "{from:?}");
        }
    }

    #[test]
    fn wrap_toggles() {
        for (from, mark, to) in [
            ("|太字|", "**", "**|太字|**"),
            ("**|太字|**", "**", "|太字|"),
            ("|**太字**|", "**", "|太字|"),
            ("a|", "**", "a**|**"),
            ("a**|**", "**", "a|"),
            ("|a|", "*", "*|a|*"),
            ("*|a|*", "*", "|a|"),
            ("**|a|**", "*", "***|a|***"),
            ("***|a|***", "*", "**|a|**"),
            ("***|a|***", "**", "*|a|*"),
            ("| a |", "**", " **|a|** "),
        ] {
            assert_eq!(on_wrap(from, mark), to, "{from} {mark}");
        }
    }

    #[test]
    fn toggle_task_flips_the_box() {
        let flip = |s: &str, at| {
            toggle_task(s, at).map(|e| {
                let mut out = s.to_owned();
                out.replace_range(e.range, &e.insert);
                out
            })
        };
        assert_eq!(flip("- [ ] a", 3).as_deref(), Some("- [x] a"));
        assert_eq!(flip("- [x] a", 3).as_deref(), Some("- [ ] a"));
        assert_eq!(flip("- [X] a", 3).as_deref(), Some("- [ ] a"));
        assert_eq!(flip("- [ ] a", 6), None);
    }

    #[test]
    fn enter_in_a_quoted_code_block_stays_in_the_quote() {
        for (from, to) in
            [("> ```\n> a|\n> ```", "> ```\n> a\n> |\n> ```"), ("> ```|", "> ```\n> |"), (">a|", ">a\n>|")]
        {
            assert_eq!(on_enter(from).as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn enter_keeps_the_newlines_of_the_line() {
        for (from, to) in [
            ("- a|\r\n- b\nc", "- a\r\n- |\r\n- b\nc"),
            ("- a\r|\n- b\nc", "- a\r\n- |\r\n- b\nc"),
            ("- |\r\nb\nc", "|\r\nb\nc"),
            ("a|b\r\nc\nd", "a\r\n|b\r\nc\nd"),
            ("```\r\na|\r\n```\n", "```\r\na\r\n|\r\n```\n"),
        ] {
            assert_eq!(on_enter(from).as_deref(), Some(to), "{from:?}");
        }
        assert_eq!(on_enter("a\r\nb|\nc"), None);
    }
}
