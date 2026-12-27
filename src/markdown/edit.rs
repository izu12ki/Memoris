//! Enter、Tab、太字、チェックの編集。1 つの置き換えとして返し、取り消しも 1 回で戻る。
use super::style::{Kind, Prefix, line_at, lines, prefix, task_box_at};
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
/// 箇条書きでない行で何も選んでいなければ、キャレットの場所に足す。
pub fn indent(src: &str, sel: Range<usize>, out: bool, unit: &str, width: usize) -> Edit {
    if sel.is_empty() && !out && prefix(&src[picked_lines(src, &sel)]).bullet.is_none() {
        let caret = sel.start + unit.len();
        return Edit { range: sel, insert: unit.into(), select: caret..caret };
    }
    indent_lines(src, sel, out, unit, width)
}

/// どんな行でも、行頭で字下げする。
pub fn indent_lines(src: &str, sel: Range<usize>, out: bool, unit: &str, width: usize) -> Edit {
    let Range { start, end } = picked_lines(src, &sel);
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

/// 選んだ行のチェックをまとめて切り替える。四角のない行があれば足し、空きがあればすべてに付け、なければ外す。
/// 囲みコードと表の行は変えない。
pub fn toggle_tasks(src: &str, sel: Range<usize>) -> Option<Edit> {
    change_tasks(src, sel, false)
}

/// 文章、箇条書き、空きの四角、済みの四角、箇条書きの順に進める。複数の行は、いちばん手前のものにそろえて進める。
pub fn cycle_tasks(src: &str, sel: Range<usize>) -> Option<Edit> {
    change_tasks(src, sel, true)
}

fn change_tasks(src: &str, sel: Range<usize>, cycle: bool) -> Option<Edit> {
    let picked = picked_lines(src, &sel);
    let mut rows: Vec<(usize, &str, Prefix)> = lines(src)
        .skip_while(|(l, _)| l.end < picked.start)
        .take_while(|(l, _)| l.start <= picked.end)
        .filter(|(_, k)| *k == Kind::Text)
        .map(|(l, _)| (l.start, &src[l.clone()], prefix(&src[l])))
        .collect();
    // 1 行だけなら、空の行からも書き始められるようにする。
    if rows.len() > 1 {
        rows.retain(|(_, line, p)| !line[p.quote..].trim().is_empty());
    }
    let any = |test: &dyn Fn(&str, &Prefix) -> bool| rows.iter().any(|(_, line, p)| test(line, p));
    let bullets = cycle && any(&|_, p| p.bullet.is_none());
    let boxes = !bullets && any(&|_, p| p.task.is_none());
    let empty = any(&|line, p| p.task.is_some_and(|at| line[at..].starts_with("[ ]")));
    let mut edits: Vec<(Range<usize>, &str)> = vec![];
    for (start, line, p) in &rows {
        let indent = line[p.quote..].len() - line[p.quote..].trim_start_matches([' ', '\t']).len();
        let (range, add) = match (&p.bullet, p.task) {
            (None, _) => (p.quote + indent..p.quote + indent, if bullets { "- " } else { "- [ ] " }),
            (Some(_), None) if boxes => (p.content..p.content, "[ ] "),
            (Some(_), Some(at)) if bullets || (cycle && !boxes && !empty) => (at..at + 4, ""),
            (Some(_), Some(at)) if !boxes => (at + 1..at + 2, if empty { "x" } else { " " }),
            _ => continue,
        };
        edits.push((start + range.start..start + range.end, add));
    }
    let range = edits.first()?.0.start..edits.last()?.0.end;
    let mut insert = String::new();
    let mut at = range.start;
    for (r, add) in &edits {
        insert += &src[at..r.start];
        insert += add;
        at = r.end;
    }
    // 行頭からの選択は、行頭のままにする。
    let moved = |to: usize| {
        edits.iter().rev().fold(to, |to, (r, add)| match to {
            _ if to < r.start || (to == r.start && !sel.is_empty()) => to,
            _ if to >= r.end => to - r.len() + add.len(),
            _ => r.start + add.len().min(to - r.start),
        })
    };
    let select = moved(sel.start)..moved(sel.end);
    Some(Edit { range, insert, select })
}

/// 選んだ行の範囲。最後の改行は含まない。次の行の頭まで選んでいるだけなら、その行は含めない。
fn picked_lines(src: &str, sel: &Range<usize>) -> Range<usize> {
    let start = src[..sel.start].rfind('\n').map_or(0, |n| n + 1);
    let last = if sel.end > sel.start && src[..sel.end].ends_with('\n') { sel.end - 1 } else { sel.end };
    start..src[last..].find('\n').map_or(src.len(), |n| last + n)
}

/// キャレットのある行。最後が改行で終わっていなくても、改行を付けて返す。
pub fn whole_line(src: &str, at: usize) -> (usize, String) {
    let line = picked_lines(src, &(at..at));
    (line.start, format!("{}\n", &src[line]))
}

/// 選んだ行を消す。キャレットは、次の行の同じ桁に置く。
pub fn delete_lines(src: &str, sel: Range<usize>) -> Edit {
    let picked = picked_lines(src, &sel);
    let column = src[picked.start..sel.start].chars().count();
    let (range, line) = if picked.end < src.len() {
        (picked.start..picked.end + 1, picked.end + 1)
    } else {
        // 最後の行なら、前の行の改行ごと消して、前の行に移る。
        let above = src[..picked.start].strip_suffix('\n').unwrap_or_default();
        let above = above.strip_suffix('\r').unwrap_or(above);
        (above.len()..src.len(), above.rfind('\n').map_or(0, |n| n + 1))
    };
    let rest = if picked.end < src.len() { &src[line..] } else { &src[line..range.start] };
    let rest = rest.split(['\r', '\n']).next().unwrap_or_default();
    let caret = rest.char_indices().nth(column).map_or(rest.len(), |(n, _)| n);
    let caret = if picked.end < src.len() { range.start + caret } else { line + caret };
    Edit { range, insert: String::new(), select: caret..caret }
}

/// リンクにする。選んだものが文字なら行き先を、行き先なら文字を、続けて打てるようにする。
pub fn link(src: &str, sel: Range<usize>) -> Edit {
    let picked = &src[sel.clone()];
    let from = sel.start + picked.len() - picked.trim_start().len();
    let picked = picked.trim();
    let range = if picked.is_empty() { sel } else { from..from + picked.len() };
    let is_url = ["http://", "https://", "mailto:"].iter().any(|s| picked.starts_with(s))
        && !picked.contains(char::is_whitespace);
    let (insert, caret) = if is_url {
        (format!("[]({picked})"), 1)
    } else if picked.is_empty() {
        ("[]()".to_owned(), 1)
    } else {
        (format!("[{picked}]()"), picked.len() + 3)
    };
    let caret = range.start + caret;
    Edit { range, insert, select: caret..caret }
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
    fn deletes_lines_and_keeps_the_column() {
        for (from, to) in [
            ("あい|う\nかきく\nさ", "かき|く\nさ"),
            ("あいう|\nか", "か|"),
            ("a\nb|", "a|"),
            ("a\r\nbc|", "a|"),
            ("a|\r\nb\r\n", "b|\r\n"),
            ("a|", "|"),
            ("|", "|"),
            ("a\n|", "|a"),
            ("a\nb|b\nc\n|d", "a\nd|"),
        ] {
            let (src, sel) = parse(from);
            assert_eq!(show(&src, &delete_lines(&src, sel)), to, "{from:?}");
        }
    }

    #[test]
    fn makes_a_link_and_waits_for_the_missing_part() {
        for (from, to) in [
            ("a|", "a[|]()"),
            ("|文字|", "[文字](|)"),
            ("|文字 |b", "[文字](|) b"),
            ("|https://x.jp|", "[|](https://x.jp)"),
        ] {
            let (src, sel) = parse(from);
            assert_eq!(show(&src, &link(&src, sel)), to, "{from:?}");
        }
    }

    #[test]
    fn indents_a_whole_line_from_its_middle() {
        let (src, sel) = parse("あ\nい|う");
        assert_eq!(show(&src, &indent_lines(&src, sel, false, "  ", 2)), "あ\n  い|う");
    }

    #[test]
    fn cycles_through_bullets_and_tasks() {
        for (from, to) in [
            ("牛|乳", "- 牛|乳"),
            ("- 牛|乳", "- [ ] 牛|乳"),
            ("- [ ] 牛|乳", "- [x] 牛|乳"),
            ("- [x] 牛|乳", "- 牛|乳"),
            ("- [|x] 牛乳", "- |牛乳"),
            ("  1. [X] a|", "  1. a|"),
            ("> a|", "> - a|"),
            ("|", "- |"),
            ("|a\n\n- [x] b\n- c|", "|- a\n\n- b\n- c|"),
            ("|- a\n- [x] b|", "|- [ ] a\n- [x] b|"),
            ("|- [ ] a\n- [x] b|", "|- [x] a\n- [x] b|"),
            ("|- [x] a\n- [x] b|", "|- a\n- b|"),
        ] {
            let (src, sel) = parse(from);
            assert_eq!(cycle_tasks(&src, sel).map(|e| show(&src, &e)).as_deref(), Some(to), "{from}");
        }
        assert_eq!(cycle_tasks("```\na\n```", 4..4), None);
    }

    #[test]
    fn toggles_every_selected_task() {
        for (from, to) in [
            ("- [ ] a|", Some("- [x] a|")),
            ("|- [x] a", Some("|- [ ] a")),
            ("1. [ ] あ|", Some("1. [x] あ|")),
            ("|- [ ] a\n  - [x] b|\n- [ ] c", Some("|- [x] a\n  - [x] b|\n- [ ] c")),
            ("|- [x] a\n\n  字\n- b|", Some("|- [x] a\n\n  - [ ] 字\n- [ ] b|")),
            ("|- [x] a\n|- [x] b", Some("|- [ ] a\n|- [x] b")),
            ("- a|", Some("- [ ] a|")),
            ("1. a|", Some("1. [ ] a|")),
            ("牛|乳", Some("- [ ] 牛|乳")),
            ("|牛乳", Some("- [ ] |牛乳")),
            ("> 引用|", Some("> - [ ] 引用|")),
            ("- [ ] a\n|", Some("- [ ] a\n- [ ] |")),
            ("|", Some("- [ ] |")),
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
