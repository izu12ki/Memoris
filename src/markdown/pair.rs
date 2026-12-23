//! 括弧、引用符、Markdown の記号の対。打った文字に合わせて、閉じる側を足したり飛ばしたりする。
use super::edit::Edit;
use super::style::{in_code_block, open_fence, prefix};
use std::ops::Range;

/// どの対を扱うか。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pairs {
    pub brackets: bool,
    pub markdown: bool,
}

const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

fn is_quote(c: char) -> bool {
    matches!(c, '"' | '\'')
}

fn is_mark(c: char) -> bool {
    matches!(c, '*' | '_' | '~' | '=' | '`')
}

/// 前後に置き、間にキャレットか選択を残す。
fn around(src: &str, sel: Range<usize>, open: &str, close: &str) -> Edit {
    let insert = format!("{open}{}{close}", &src[sel.clone()]);
    let start = sel.start + open.len();
    Edit { select: start..start + sel.len(), range: sel, insert }
}

/// 閉じる記号を打たずに、その後ろへ進む。
fn skip(at: usize) -> Edit {
    Edit { range: at..at, insert: String::new(), select: at + 1..at + 1 }
}

/// キャレットの前と後ろの、同じ行の文字。
fn line_around(src: &str, at: usize) -> (&str, &str) {
    let start = src[..at].rfind('\n').map_or(0, |n| n + 1);
    let end = src[at..].find('\n').map_or(src.len(), |n| at + n);
    (&src[start..at], &src[at..end])
}

/// `c` を打ったときの編集。None なら、そのまま入力する。
pub fn typed(src: &str, sel: Range<usize>, c: char, on: Pairs) -> Option<Edit> {
    let opens = BRACKETS.iter().find(|(open, _)| *open == c).map(|p| p.1);
    let closes = BRACKETS.iter().find(|(_, close)| *close == c).map(|p| p.0);
    let bracket = on.brackets && (opens.is_some() || closes.is_some() || is_quote(c));
    let mark = on.markdown && is_mark(c);
    if !sel.is_empty() {
        let close = opens.unwrap_or(c);
        let wraps = (bracket && closes.is_none()) || (mark && !in_code_block(src, sel.start));
        return wraps.then(|| around(src, sel, &c.to_string(), &close.to_string()));
    }
    let at = sel.start;
    let (head, tail) = line_around(src, at);
    if c == ' ' && on.markdown {
        // `* ` の箇条書きや `2 * 3` で、余った記号を残さない。
        return empty_marks(head, tail).map(|(_, n)| Edit {
            range: at..at + n,
            insert: " ".into(),
            select: at + 1..at + 1,
        });
    }
    let count = |c: char| head.chars().chain(tail.chars()).filter(|x| *x == c).count();
    // 閉じる側をすぐ後ろに足してよいか。文字の前では足さない。
    let open_space = tail.chars().next().is_none_or(|n| {
        n.is_whitespace()
            || is_mark(n)
            || is_quote(n)
            || matches!(n, ')' | ']' | '}' | '|' | ',' | '.' | ':' | ';' | '!' | '?')
            || matches!(n, '、' | '。' | '）' | '」' | '』' | '】' | '！' | '？')
    });
    let after_word = head.ends_with(|p: char| p.is_ascii_alphanumeric());
    if bracket {
        if let Some(open) = closes {
            return (tail.starts_with(c) && count(open) <= count(c)).then(|| skip(at));
        }
        if let Some(close) = opens {
            return open_space.then(|| around(src, sel, &c.to_string(), &close.to_string()));
        }
        if tail.starts_with(c) && count(c).is_multiple_of(2) {
            return Some(skip(at));
        }
        let fresh = open_space && !after_word && !head.ends_with([c, '\\']);
        return fresh.then(|| around(src, sel, &c.to_string(), &c.to_string()));
    }
    if !mark || in_code_block(src, at) {
        return None;
    }
    let (before, after) = (run(head.chars().rev(), c), run(tail.chars(), c));
    let max = if matches!(c, '*' | '_') { 3 } else { 2 };
    if open_run(&head[..head.len() - before], c) || (c == '`' && before > 0) {
        return (after > 0).then(|| skip(at));
    }
    let doubles = matches!(c, '~' | '=');
    let one = c.to_string();
    match (before, after) {
        // `~` と `=` は 1 つではただの文字。2 つ目で対にする。
        (0, _) if doubles => None,
        (1, 0) if doubles && open_space && head.len() > 1 => Some(around(src, sel, &one, &one.repeat(2))),
        (0, 0) if open_space && !after_word && !head.ends_with('\\') => Some(around(src, sel, &one, &one)),
        (n, m) if n > 0 && n == m && n < max => Some(around(src, sel, &one, &one)),
        _ => None,
    }
}

/// 行頭で 3 つ目の `` ` `` を打ったら、囲みコードの終わりも入れる。キャレットは始まりの行に残り、
/// 言語の名前を書くか、Enter で中に入れる。
pub fn fence(src: &str, sel: Range<usize>, c: char, on: Pairs) -> Option<Edit> {
    if c != '`' || !on.markdown || !sel.is_empty() {
        return None;
    }
    let at = sel.start;
    let (head, tail) = line_around(src, at);
    let lead = head.strip_suffix("``")?;
    let blank = lead[prefix(head).quote.min(lead.len())..].trim().is_empty();
    // すぐ下からコードが続き、終わりだけが残っているなら、足さない。離れた所の閉じ忘れは関係ない。
    let code_below = src[at..].lines().nth(1).is_some_and(|l| !l.trim().is_empty());
    let ends_below = || open_fence(src).is_some_and(|l| l.trim().chars().all(|c| c == '`'));
    if !blank || !tail.trim().is_empty() || in_code_block(src, at) || (code_below && ends_below()) {
        return None;
    }
    let newline = if tail.ends_with('\r') { "\r\n" } else { "\n" };
    Some(Edit { range: sel, insert: format!("`{newline}{lead}```"), select: at + 1..at + 1 })
}

/// 中が空の対の間で Backspace を押したら、両側を消す。
pub fn erase(src: &str, sel: Range<usize>, on: Pairs) -> Option<Edit> {
    if !sel.is_empty() {
        return None;
    }
    let at = sel.start;
    let (head, tail) = line_around(src, at);
    let (before, after) = (head.chars().next_back()?, tail.chars().next()?);
    let brackets = BRACKETS.contains(&(before, after)) || (is_quote(before) && before == after);
    let marks = || on.markdown && empty_marks(head, tail).is_some() && !in_code_block(src, at);
    ((on.brackets && brackets) || marks()).then(|| Edit {
        range: at - 1..at + 1,
        insert: String::new(),
        select: at - 1..at - 1,
    })
}

fn run(chars: impl Iterator<Item = char>, c: char) -> usize {
    chars.take_while(|x| *x == c).count()
}

/// キャレットの両側が、同じ数の同じ記号で、中が空か。
fn empty_marks(head: &str, tail: &str) -> Option<(char, usize)> {
    let c = head.chars().next_back().filter(|c| is_mark(*c))?;
    let n = run(head.chars().rev(), c);
    (n == run(tail.chars(), c) && !open_run(&head[..head.len() - n], c)).then_some((c, n))
}

/// `head` の中に、まだ閉じていない `c` の並びがあるか。
fn open_run(head: &str, c: char) -> bool {
    let mut open = 0;
    let mut rest = head;
    while let Some(at) = rest.find(c) {
        let n = run(rest[at..].chars(), c);
        // 行頭の `* ` は箇条書き。`2 * 3` のような記号も、対の始まりではない。
        let alone = rest[at + n..].starts_with(' ') && (at == 0 || rest[..at].ends_with(' '));
        if open == 0 && !alone {
            open = n;
        } else if n >= open {
            open = 0;
        }
        rest = &rest[at + n..];
    }
    open > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Pairs = Pairs { brackets: true, markdown: true };

    /// `|` がキャレット、2 つあれば選択範囲。`keys` の `<` は Backspace。
    fn press(src: &str, keys: &str, on: Pairs) -> String {
        let a = src.find('|').unwrap();
        let b = src[a + 1..].find('|').map_or(a, |b| a + b);
        let (mut text, mut sel) = (src.replace('|', ""), a..b);
        for c in keys.chars() {
            let edit = match c {
                '<' => erase(&text, sel.clone(), on),
                _ => fence(&text, sel.clone(), c, on).or_else(|| typed(&text, sel.clone(), c, on)),
            };
            let plain = |sel: Range<usize>| match c {
                '<' => Edit {
                    range: sel.start - 1..sel.end,
                    insert: String::new(),
                    select: sel.start - 1..sel.start - 1,
                },
                _ => {
                    let at = sel.start + c.len_utf8();
                    Edit { range: sel, insert: c.into(), select: at..at }
                }
            };
            let e = edit.unwrap_or_else(|| plain(sel));
            text.replace_range(e.range, &e.insert);
            sel = e.select;
        }
        if !sel.is_empty() {
            text.insert(sel.end, '|');
        }
        text.insert(sel.start, '|');
        text
    }

    #[test]
    fn brackets_and_quotes() {
        for (from, keys, to) in [
            ("|", "(", "(|)"),
            ("|", "(a)", "(a)|"),
            ("|", "((a))", "((a))|"),
            ("((a|)", ")", "((a)|)"),
            ("|", "[[a]]", "[[a]]|"),
            ("|a", "(", "(|a"),
            ("|字|", "(", "(|字|)"),
            ("前|。", "[", "前[|]。"),
            ("|", "\"a\"", "\"a\"|"),
            ("don|", "'", "don'|"),
            ("|a b|", "\"", "\"|a b|\""),
            ("|", "(<", "|"),
            ("(a|)", "<", "(|)"),
        ] {
            assert_eq!(press(from, keys, ON), to, "{from} {keys}");
        }
    }

    #[test]
    fn markdown_marks() {
        for (from, keys, to) in [
            ("これは|", "**太字**", "これは**太字**|"),
            ("|", "*a*", "*a*|"),
            ("|", "***a***", "***a***|"),
            ("**a** |", "**b**", "**a** **b**|"),
            ("|", "* a", "* a|"),
            ("* a |", "*b*", "* a *b*|"),
            ("2 |", "* 3", "2 * 3|"),
            ("|", "`a`", "`a`|"),
            ("|", "_a_", "_a_|"),
            ("snake|", "_case", "snake_case|"),
            ("x |", "= 1", "x = 1|"),
            ("x |", "==a==", "x ==a==|"),
            ("x |", "~~a~~", "x ~~a~~|"),
            ("|a|", "*", "*|a|*"),
            ("|a|", "**", "**|a|**"),
            ("|a|", "==", "==|a|=="),
            ("|", "**<<", "|"),
            ("```\n|\n```", "*", "```\n*|\n```"),
        ] {
            assert_eq!(press(from, keys, ON), to, "{from} {keys}");
        }
    }

    #[test]
    fn a_fence_brings_its_end() {
        for (from, to) in [
            ("|", "```|\n```"),
            ("前\n|\n後", "前\n```|\n```\n後"),
            ("  |", "  ```|\n  ```"),
            ("> |", "> ```|\n> ```"),
            ("|\r\n後", "```|\r\n```\r\n後"),
            ("|\n```rust\nx\n```", "```|\n```\n```rust\nx\n```"),
            // 離れた所に閉じ忘れがある。
            ("|\n\n文\n```", "```|\n```\n\n文\n```"),
            ("|\n文\n```rust", "```|\n```\n文\n```rust"),
            // 終わりがもうある。
            ("|\nx\n```", "```|\nx\n```"),
            ("```\nx\n|", "```\nx\n```|"),
            ("文 |", "文 ```|"),
        ] {
            assert_eq!(press(from, "```", ON), to, "{from}");
        }
        assert_eq!(press("|", "```", Pairs { markdown: false, ..ON }), "```|");
        assert_eq!(press("|", "```rust", ON), "```rust|\n```");
    }

    #[test]
    fn each_kind_can_be_off() {
        let brackets = Pairs { markdown: false, ..ON };
        let markdown = Pairs { brackets: false, ..ON };
        assert_eq!(press("|", "(*", brackets), "(*|)");
        assert_eq!(press("|", "(", markdown), "(|");
        assert_eq!(press("|", "*", markdown), "*|*");
        assert_eq!(press("*|*", "<", brackets), "|*");
        assert_eq!(press("(|)", "<", markdown), "|)");
    }
}
