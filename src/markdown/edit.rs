//! Enter、Tab、太字、チェックの編集。1 つの置き換えとして返し、取り消しも 1 回で戻る。
use super::style::{prefix, task_box_at, text_line};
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
    let line = text_line(src, sel.start)?;
    let text = &src[line.clone()];
    let p = prefix(text);
    if p.content == 0 || sel.start < line.start + p.content {
        return None;
    }
    if text[p.content..].trim().is_empty() {
        return Some(Edit { range: line.clone(), insert: String::new(), select: line.start..line.start });
    }
    let mut insert = format!("\n{}", &text[..p.quote]);
    if let Some(b) = p.bullet {
        insert += &text[p.quote..b.start];
        let bullet = &text[b];
        match bullet[..bullet.len() - 1].parse::<u32>() {
            Ok(n) => insert += &format!("{}{}", n + 1, &bullet[bullet.len() - 1..]),
            Err(_) => insert += bullet,
        }
        insert += if p.task.is_some() { " [ ] " } else { " " };
    }
    let caret = sel.start + insert.len();
    Some(Edit { range: sel, insert, select: caret..caret })
}

/// 選んだ行の字下げを増やす。`out` なら減らす。
pub fn indent(src: &str, sel: Range<usize>, out: bool) -> Edit {
    let start = src[..sel.start].rfind('\n').map_or(0, |n| n + 1);
    // 次の行の頭まで選んでいるだけなら、その行は含めない。
    let last = if sel.end > sel.start && src[..sel.end].ends_with('\n') { sel.end - 1 } else { sel.end };
    let end = src[last..].find('\n').map_or(src.len(), |n| last + n);
    if sel.is_empty() && !out && prefix(&src[start..end]).bullet.is_none() {
        return Edit { range: sel.clone(), insert: "  ".into(), select: sel.start + 2..sel.start + 2 };
    }
    let mut insert = String::new();
    let mut first = 0;
    for (n, line) in src[start..end].split('\n').enumerate() {
        if n > 0 {
            insert.push('\n');
        }
        let cut = match line.as_bytes() {
            _ if !out => 0,
            [b'\t', ..] | [b' '] => 1,
            [b' ', b' ', ..] => 2,
            [b' ', ..] => 1,
            _ => 0,
        };
        let add = if out || line.is_empty() { "" } else { "  " };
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
        show(&src, &indent(&src, sel, out))
    }
    fn on_wrap(s: &str, mark: &str) -> String {
        let (src, sel) = parse(s);
        show(&src, &wrap(&src, sel, mark))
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
}
