//! 元の中身と、そこから別々に書き換えた 2 つから、両方の変更が入った 1 つを作る。ファイルには触らない。
//! 迷うところは、まとめずに None にする。そのときは控えが残るので、文章は消えない。
use super::document::{decode, encode};
use super::names::heading;
use crate::sync::MAX_NOTE_BYTES;
use rune_unicode::floor_grapheme_boundary;
use std::collections::HashSet;
use std::ops::Range;

/// 足した行と消した行が、合わせてこれより多ければ比べない。時間は、この 2 乗で増える。
const MAX_EDITS: usize = 1000;

/// 2 つに分かれる前の中身。
pub(crate) enum Base<'a> {
    Known(&'a [u8]),
    /// 作ったときの中身から推し量った、デイリーノートのもの。
    Guessed(&'a [u8]),
}

/// ほかのアプリが書いている途中で終わったかもしれないのは、どちらか。どこまで疑うかも違う。
#[derive(Clone, Copy)]
pub(crate) enum Doubtful {
    /// 開いているメモの、外で変わったファイル（`first`）。終わりの行がないだけでも、まとめない（`is_cut`）。
    First,
    /// 同期が見つけた、手元のファイル（`second`）。空か、行の途中で切れているときだけ、まとめない（`is_cut_in_line`）。
    /// 終わりの行がないだけなら、消したとみなす。ふつうの直し方で、片方だけが変わったときにも、そのまま送っている。
    Second,
    /// どちらも、Memoris が書き終えたもの。
    Neither,
}

/// 1 つのメモを別々に書き換えた 2 つを、まとめてよければまとめる。控えに回すなら None。
/// `is_daily` なら、名前を使い直さないので、中身がほとんど入れ替わっていても、同じメモとみなす。
pub(crate) fn merge_note(
    base: Base,
    first: &[u8],
    second: &[u8],
    is_daily: bool,
    doubtful: Doubtful,
) -> Option<Vec<u8>> {
    let (Base::Known(text) | Base::Guessed(text)) = base;
    let is_unfinished = match doubtful {
        Doubtful::First => is_cut(text, first),
        Doubtful::Second => is_cut_in_line(text, second),
        Doubtful::Neither => false,
    };
    if is_unfinished || !is_daily && !(is_same_note(text, first) && is_same_note(text, second)) {
        return None;
    }
    let merged = match base {
        Base::Known(_) => merge(text, first, second),
        Base::Guessed(_) => merge_guessed(text, first, second),
    };
    merged.filter(|text| text.len() as u64 <= MAX_NOTE_BYTES)
}

/// `base` を別々に書き換えた 2 つを、行ごとにまとめる。まとめられなければ None。
/// `first` は先に届いていたほう。同じ場所に足した行は上に置き、改行コードと BOM もこちらに合わせる。
fn merge(base: &[u8], first: &[u8], second: &[u8]) -> Option<Vec<u8>> {
    combine(base, first, second, false)
}

/// `base` が、推し量った元の中身のとき。両方が同じ行を足していれば、前に同期した文章が
/// 両方に入っているとみて、None にする。まとめると、同じ文章が 2 回入る。
fn merge_guessed(base: &[u8], first: &[u8], second: &[u8]) -> Option<Vec<u8>> {
    combine(base, first, second, true)
}

/// `other` は、`base` を書き換えた同じメモか。同じ名前を使い直した、別のメモかもしれないとき。
/// 題名と空行を除いた元の行の、半分以上が残っていれば同じとみなす。題名は、別のメモでも `# 無題 1` のように
/// 同じになるので数えない。数える行がなければ false。新しい `無題 1` は、題名だけのうちに同期され、
/// その後で名前を使い直されることが多い。迷えば false で、控えが残る。
fn is_same_note(base: &[u8], other: &[u8]) -> bool {
    let (Some((base, ..)), Some((other, ..))) = (decode(base), decode(other)) else { return false };
    let title = heading(&base).map(|found| base[..found.line.start].matches('\n').count());
    let (base, other) = (lines(&base).0, lines(&other).0);
    let Some(changes) = diff(&base, &other) else { return false };
    let counted = |at: &usize| Some(*at) != title && !is_blank(base[*at]);
    let all = (0..base.len()).filter(counted).count();
    let changed = changes.into_iter().flat_map(|change| change.old).filter(counted).count();
    all > 0 && changed * 2 <= all
}

/// `other` は、`base` のメモをほかのアプリが書いている途中で、終わりがまだないものかもしれないか。
/// まとめると、まだ書かれていない行を、消したことにしてしまう。迷えば true で、控えが残る。
pub(super) fn is_cut(base: &[u8], other: &[u8]) -> bool {
    // CRLF の間で切れていると、改行コードの違いで、すべての行が違って見える。
    let other = other.strip_suffix(b"\r").unwrap_or(other);
    let (Some((base, ..)), Some((other, ..))) = (decode(base), decode(other)) else { return false };
    if other.is_empty() {
        return !base.is_empty();
    }
    let ((base, base_end), (other, other_end)) = (lines(&base), lines(&other));
    let Some(changes) = diff(&base, &other) else { return false };
    // 終わりの行が同じなら、その改行がまだないこともある。
    let lacks_newline = base_end && !other_end;
    let Some(change) = changes.last() else { return lacks_newline };
    let (gone, new) = (&base[change.old.clone()], &other[change.new.clone()]);
    let tail = &base[change.old.end..];
    if !tail.is_empty() {
        // 残ったように見える終わりの行は、消えた範囲にある、同じ行のほうかもしれない。
        let is_shorter = new.len() < gone.len();
        return lacks_newline || is_shorter && change.old.clone().any(|at| base[at..].starts_with(tail));
    }
    let Some(last) = new.last().filter(|_| new.len() >= gone.len()) else { return true };
    // 行の途中で切れている。空行はどの行の始まりでもあるので、同じ順番の行とだけ比べる。
    let replaced = if last.is_empty() { gone.get(new.len() - 1..).unwrap_or_default() } else { gone };
    replaced.iter().any(|line| line.len() > last.len() && line.starts_with(last))
}

/// 空か、空白と改行だけか。
pub(crate) fn is_empty_note(body: &[u8]) -> bool {
    decode(body).is_some_and(|(text, ..)| is_blank(&text))
}

/// `other` は空か、`base` の行の途中で切れているか。終わりの行がまるごとないだけなら false。迷えば true で、控えが残る。
fn is_cut_in_line(base: &[u8], other: &[u8]) -> bool {
    let (Some((base, crlf, _)), Some((text, ..))) = (decode(base), decode(other)) else { return false };
    if is_blank(&text) || crlf && other.ends_with(b"\r") {
        return true;
    }
    let ((base, _), (other, other_end)) = (lines(&base), lines(&text));
    let Some(changes) = diff(&base, &other) else { return false };
    let Some(change) = changes.last().filter(|_| !other_end) else { return false };
    let begins = |line: &str, last: &str| line.len() > last.len() && line.starts_with(last);
    match base[change.old.end..].split_last() {
        // 残ったように見える終わりの行は、消えた範囲の行の、始まりだけかもしれない
        Some((last, above)) => change.old.clone().any(|at| {
            let end = at + above.len();
            base[at..end] == *above && begins(base[end], last)
        }),
        None => {
            let (gone, new) = (&base[change.old.clone()], &other[change.new.clone()]);
            new.last().is_some_and(|last| gone.iter().any(|line| begins(line, last)))
        }
    }
}

/// `old` の位置 `at`（バイト）が、`new` のどこに当たるか。行が残っていれば、その行の同じ列。
/// 絵文字などの、1 つに見える文字の途中と、改行の `\r` の後ろにはしない。
pub(crate) fn follow(old: &str, new: &str, at: usize) -> usize {
    let at = at.min(old.len());
    let (old_lines, new_lines): (Vec<_>, Vec<_>) = (old.split('\n').collect(), new.split('\n').collect());
    let Some(changes) = diff(&old_lines, &new_lines) else { return floor_grapheme_boundary(new, at) };

    let before = &old.as_bytes()[..at];
    let line = before.iter().filter(|b| **b == b'\n').count();
    let column = at - before.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
    let (line, column) = match changes.iter().rfind(|c| c.old.start <= line) {
        // 行がなくなった。次の行の先頭にする。
        Some(c) if c.old.contains(&line) && c.new.is_empty() => (c.new.start, 0),
        // 書き換えられた。その中の、同じ順番の行にする。
        Some(c) if c.old.contains(&line) => ((c.new.start + line - c.old.start).min(c.new.end - 1), column),
        Some(c) => (c.new.end + line - c.old.end, column),
        None => (line, column),
    };
    let Some(text) = new_lines.get(line) else { return new.len() };
    let start: usize = new_lines[..line].iter().map(|l| l.len() + 1).sum();
    start + floor_grapheme_boundary(text.strip_suffix('\r').unwrap_or(text), column)
}

/// 元の行の `old` を、新しい行の `new` に変えた。足しただけなら `old` が、消しただけなら `new` が空。
struct Change {
    old: Range<usize>,
    new: Range<usize>,
}

fn combine(base: &[u8], first: &[u8], second: &[u8], guessed: bool) -> Option<Vec<u8>> {
    let (base, ..) = decode(base)?;
    let (first, crlf, bom) = decode(first)?;
    let (second, ..) = decode(second)?;
    let (base, base_end) = lines(&base);
    let (first, first_end) = lines(&first);
    let (second, second_end) = lines(&second);
    let sides = [&first, &second];

    let mut changes = Vec::new();
    for (side, new) in sides.iter().enumerate() {
        changes.extend(diff(&base, new)?.into_iter().map(|change| (side, change)));
    }
    // 同じ場所なら、足しただけの変更が先になる。
    changes.sort_by_key(|(_, c)| (c.old.start, c.old.end));

    let mut out: Vec<&str> = Vec::new();
    // それぞれが足した行。両方が足して 1 回にまとめたものは除く。
    let mut added: [Vec<&str>; 2] = Default::default();
    // 元の行を、どこまで `out` に移したか。
    let mut done = 0;
    let mut rest = &changes[..];
    while let Some((_, change)) = rest.first() {
        // 重なる変更を 1 つの組にする。隣り合うだけなら、別の組。
        let mut old = change.old.clone();
        let mut len = 1;
        while let Some((_, next)) = rest.get(len)
            && (next.old.start < old.end || next.old == old)
        {
            old.end = old.end.max(next.old.end);
            len += 1;
        }
        let (group, later) = rest.split_at(len);
        rest = later;
        out.extend(&base[done..old.start]);
        done = old.end;

        // 片方の中の変更どうしは重ならないので、1 つだけなら、片方だけの変更。
        if let [(side, change)] = group {
            let new = &sides[*side][change.new.clone()];
            out.extend(new);
            added[*side].extend(new);
            continue;
        }
        let one = rewritten(&base, &first, &old, group, 0);
        let two = rewritten(&base, &second, &old, group, 1);
        if one == two {
            out.extend(one);
        } else if base[old].iter().all(|line| is_blank(line)) {
            let (head, tail) = shared_ends(&one, &two);
            let (one_end, two_end) = (one.len() - tail, two.len() - tail);
            out.extend(&one[..one_end]);
            out.extend(&two[head..]);
            added[0].extend(&one[head..one_end]);
            added[1].extend(&two[head..two_end]);
        } else {
            return None;
        }
    }
    out.extend(&base[done..]);

    if guessed {
        let [one, two] = added.map(|lines| {
            // 改行コードが混ざっていると、行の終わりに `\r` が残る。それだけの違いは、同じ行とみなす。
            let plain = lines.into_iter().map(|line| line.strip_suffix('\r').unwrap_or(line));
            plain.filter(|line| !is_blank(line)).collect::<HashSet<_>>()
        });
        if !one.is_disjoint(&two) {
            return None;
        }
    }
    let mut text = out.join("\n");
    // 両方で違う行を消して、何も残らないことがある。
    if !out.is_empty() && if first_end == base_end { second_end } else { first_end } {
        text.push('\n');
    }
    Some(encode(&text, crlf, bom))
}

/// 行と、最後に改行があったか。改行の有無だけで、最後の行を違う行とみなさないように分ける。
fn lines(text: &str) -> (Vec<&str>, bool) {
    let body = text.strip_suffix('\n');
    (body.unwrap_or(text).split('\n').collect(), body.is_some())
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// 元の `old` の範囲が、片方（`side`）でどうなったか。変えていない行は、元のまま入る。
fn rewritten<'a>(
    base: &[&'a str],
    new: &[&'a str],
    old: &Range<usize>,
    group: &[(usize, Change)],
    side: usize,
) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut done = old.start;
    for (_, change) in group.iter().filter(|(of, _)| *of == side) {
        out.extend(&base[done..change.old.start]);
        out.extend(&new[change.new.clone()]);
        done = change.old.end;
    }
    out.extend(&base[done..old.end]);
    out
}

/// 先頭と末尾に続く、同じ行の数。同じ行を両方では数えない。
fn shared_ends(a: &[&str], b: &[&str]) -> (usize, usize) {
    let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let tail = a[head..].iter().rev().zip(b[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    (head, tail)
}

/// `old` を `new` にする、いちばん少ない変更（Myers の方法）。前から順に並び、間には必ず同じ行がある。
/// 探しても、違いが `MAX_EDITS` を超えるなら None。
fn diff(old: &[&str], new: &[&str]) -> Option<Vec<Change>> {
    let (head, tail) = shared_ends(old, new);
    let (old, new) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    // 足しただけか、消しただけなら、探さなくても分かる。長い文章を貼り付けても、まとめられる。
    if old.is_empty() || new.is_empty() {
        let change = Change { old: head..head + old.len(), new: head..head + new.len() };
        return Some(if old.len() == new.len() { Vec::new() } else { vec![change] });
    }
    if old.len().abs_diff(new.len()) > MAX_EDITS {
        return None;
    }

    // `reached[d][i]` は、`d` 回の変更（うち `i` 回が消す変更）で、`old` の何行目まで進めるか。
    // `new` で進んだ行数は、そこから `i` を引いて、足した回数 `d - i` を加えたもの。
    let mut reached: Vec<Vec<usize>> = Vec::new();
    'search: loop {
        let d = reached.len();
        if d > MAX_EDITS {
            return None;
        }
        let mut row = Vec::with_capacity(d + 1);
        for i in 0..=d {
            let mut x = reached.last().map_or(0, |last| step(last, i).0);
            while let (Some(a), Some(b)) = (old.get(x), new.get(x + d - 2 * i))
                && a == b
            {
                x += 1;
            }
            row.push(x);
            if x == old.len() && x + d - 2 * i == new.len() {
                reached.push(row);
                break 'search;
            }
        }
        reached.push(row);
    }

    // 終わりから逆にたどる。
    let mut changes: Vec<Change> = Vec::new();
    let (mut x, mut y) = (old.len(), new.len());
    for d in (1..reached.len()).rev() {
        let i = (x + d - y) / 2;
        let (to, removes) = step(&reached[d - 1], i);
        let end = (to, to + d - 2 * i);
        (x, y) = if removes { (end.0 - 1, end.1) } else { (end.0, end.1 - 1) };
        match changes.last_mut() {
            Some(next) if (next.old.start, next.new.start) == end => {
                (next.old.start, next.new.start) = (x, y);
            }
            _ => changes.push(Change { old: x..end.0, new: y..end.1 }),
        }
    }
    changes.reverse();
    for range in changes.iter_mut().flat_map(|c| [&mut c.old, &mut c.new]) {
        *range = range.start + head..range.end + head;
    }
    Some(changes)
}

/// 1 つ少ない変更で進めた場所 `last` から、もう 1 回変えて、消した行を `i` 行にする。
/// `old` の何行目まで進むかと、その 1 回が消す変更か。
fn step(last: &[usize], i: usize) -> (usize, bool) {
    match (i.checked_sub(1).map(|i| last[i] + 1), last.get(i)) {
        (Some(remove), Some(&add)) if remove <= add => (add, false),
        (Some(remove), _) => (remove, true),
        (None, add) => (add.copied().unwrap_or(0), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// 改行を `|` で書く。
    fn merged(base: &str, first: &str, second: &str) -> Option<String> {
        let bytes = |text: &str| text.replace('|', "\n").into_bytes();
        let out = merge(&bytes(base), &bytes(first), &bytes(second))?;
        Some(String::from_utf8(out).unwrap().replace('\n', "|"))
    }

    #[test]
    fn follows_the_table() {
        for (base, first, second, expected) in [
            ("a|b|c|", "A|b|c|", "a|b|C|", Some("A|b|C|")), // 別々の行
            ("a|b|c|", "b|c|", "a|b|c|d|", Some("b|c|d|")), // 消した行と足した行
            ("a|b|", "a|x|b|", "a|x|b|", Some("a|x|b|")),   // 同じ変更
            ("a|", "a|1|", "a|2|", Some("a|1|2|")),         // 同じ場所に足した
            ("a|b|", "a|x|", "a|y|", None),                 // 同じ行を直した
            ("a|b|", "a|", "a|B|", None),                   // 消した行を直した
            ("a|b|c|d|", "a|d|", "a|b|x|c|d|", None),       // 消した範囲の途中に足した
            ("- [ ] a|", "- [x] a|", "- [ ] a|- b|", Some("- [x] a|- b|")), // 隣り合う行
            ("# d||", "# d||- A", "# d||- B", Some("# d||- A|- B")), // 今日のノート
            ("# d||", "# d||- A|", "# d||- B", Some("# d||- A|- B")), // 最後の改行だけが違う
            ("a||b|", "a|x|b|", "a|y|b|", Some("a|x|y|b|")), // 空行に書いた
            ("a|", "a|1|2|", "a|1|3|", Some("a|1|2|3|")),   // 足した行の先頭が同じ
            ("a|", "a|1|3|", "a|2|3|", Some("a|1|2|3|")),   // 足した行の末尾が同じ
            ("a|b|", "a|B|", "a|x|b|", Some("a|x|B|")),     // 直した行のすぐ上に足した
            ("a| |b|", "a|x|b|", "a|y|b|", Some("a|x|y|b|")), // 空白だけの行に書いた
            ("a|b|", "b|", "a|", Some("")),                 // 別々に消して、何も残らない
            ("a", "a|b", "a|c", Some("a|b|c")),
            ("", "a", "b", Some("a|b")),
        ] {
            assert_eq!(merged(base, first, second).as_deref(), expected, "{base} / {first} / {second}");
        }
    }

    /// 改行を `|` で書く。同期は、行の途中で切れたものだけを疑う。
    #[test]
    fn only_a_text_cut_in_a_line_is_doubted_by_sync() {
        let is_cut = |base: &str, other: &str| {
            let bytes = |text: &str| text.replace('|', "\n").into_bytes();
            is_cut_in_line(&bytes(base), &bytes(other))
        };
        for (base, other, expected) in [
            ("one|two|three|", "", true),
            ("one|two|three|", "|  |", true),
            ("one|two|three|", "one|two|thr", true),
            ("one|two|three|", "one|t", true),
            ("one|two|three|", "ONE|two|thr", true), // 上も直している
            ("one|two|three", "one|two|thr", true),
            ("a|ab|x|a", "a|a", true), // 終わりの行と同じに見えても、2 行目の途中
            ("one|two|three|", "one|two", false), // 改行だけがない
            ("one|two|three|", "one|two|", false),
            ("one|two|three|", "one|two|thr|", false), // 改行まで書いてあれば、直したもの
            ("one|two|three|", "one|two|three|fo", false), // 足した行の途中かは、分からない
            ("one|two|three|", "one|two|3", false),
        ] {
            assert_eq!(is_cut(base, other), expected, "{base} / {other}");
        }
        // CRLF の間
        assert!(is_cut_in_line(b"one\r\ntwo\r\n", b"one\r"));
        assert!(!is_cut_in_line(b"one\r\ntwo\r\n", b"one\r\n"));
    }

    #[test]
    fn the_line_endings_of_the_first_are_kept() {
        let out = merge(b"a\nb\n", b"\xef\xbb\xbfa\r\nb\r\n1\r\n", b"A\nb\n").unwrap();
        assert_eq!(out, b"\xef\xbb\xbfA\r\nb\r\n1\r\n");
    }

    #[test]
    fn what_is_not_text_is_not_merged() {
        assert_eq!(merge(b"a", b"\xff", b"b"), None);
    }

    #[test]
    fn a_note_that_keeps_half_its_lines_is_the_same() {
        for (base, other, expected) in [
            ("a|b|c|d|", "a|b|X|Y|", true),  // ちょうど半分
            ("a|b|c|d|", "a|X|Y|Z|", false), // 半分に足りない
            ("a|b|c|", "a|X|Y|", false),
            ("a|b|c|", "X|b|c|1|2|3|4|", true), // 足した行は数えない
            ("a|", "a|b", true),
            ("a|", "b|", false),
            ("# t||a|", "# t||b|", false), // 残ったのは題名と空行だけ
            ("# t||a|", "# u||a|", true),  // 題名を直した
            ("# t||a|b|", "# t||a|", true),
            ("---|k: 1|---|# t|a|", "---|k: 1|---|# t|b|", true), // 題名の前にも行がある
            ("a|# t|b|", "X|# t|Y|", false), // 途中の見出しは題名ではないが、半分に足りない
            ("a|# t|", "X|# t|", true),
            ("# t||", "# t||b|", false), // 題名だけでは、同じメモか分からない
            ("# t|", "# t|", false),
            ("", "b|", false),
            (" |", " |b|", false),
        ] {
            let bytes = |text: &str| text.replace('|', "\n").into_bytes();
            assert_eq!(is_same_note(&bytes(base), &bytes(other)), expected, "{base} / {other}");
        }
        assert!(is_same_note(b"a\nb\n", b"\xef\xbb\xbfa\r\nb\r\n"), "改行コードと BOM だけの違い");
        assert!(!is_same_note(b"a", b"\xff") && !is_same_note(b"\xff", b"a"));
        let [old, new] = ["a", "b"].map(|word| format!("{}x\n", numbered(word, MAX_EDITS)));
        assert!(!is_same_note(old.as_bytes(), new.as_bytes()), "比べきれない");
    }

    #[test]
    fn a_guess_does_not_repeat_text_both_sides_have() {
        // ほかのアプリが B を X に変え、もう 1 台が E を足した
        assert_eq!(merge_guessed(b"# d\n\n", b"# d\n\nA\nB\nC\nE\n", b"# d\n\nA\nX\nC\n"), None);
        assert_eq!(merge_guessed(b"# d\n\n", b"# d\n\nA\n", b"# d\n\nB\n").unwrap(), b"# d\n\nA\nB\n");
        assert_eq!(merge_guessed(b"# d\n\n", b"# d\n\nA\nB\n", b"# d\n\nA\n").unwrap(), b"# d\n\nA\nB\n");
    }

    #[test]
    fn a_guess_compares_lines_added_in_different_places() {
        // 片方は空行に書き、もう片方はその下に足した
        assert_eq!(merge_guessed(b"# d\n\n", b"# d\n- A\n", b"# d\n\n- A\n"), None);
        // 改行コードが混ざっていても、同じ行と分かる
        assert_eq!(merge_guessed(b"# d\n\n", b"# d\r\n\r\nA\r\nB\n", b"# d\n\nA\n"), None);
        assert_eq!(merge_guessed(b"# d\n\n", b"# d\n\nA\n", b"# d\r\n\r\nA\r\nB\n"), None);
        // 同じなのが空行だけなら、まとめる
        let out = merge_guessed(b"# d\n\n", b"# d\n\nA\n\nB\n", b"# d\n\nC\n\nD\n");
        assert_eq!(out.unwrap(), b"# d\n\nA\n\nB\nC\n\nD\n");
    }

    /// `word` に番号を付けた行を、`count` 行。
    fn numbered(word: &str, count: usize) -> String {
        (0..count).map(|n| format!("{word}{n}\n")).collect()
    }

    #[test]
    fn too_many_edits_are_given_up() {
        // 書き換えた行は、消した行と足した行の両方に数える
        for (added, fits) in [(MAX_EDITS / 2, true), (MAX_EDITS / 2 + 1, false)] {
            let old = numbered("a", MAX_EDITS / 2);
            let new = numbered("b", added);
            let out = merge(
                format!("{old}x\ny\n").as_bytes(),
                format!("{new}x\ny\n").as_bytes(),
                format!("{old}x\nY\n").as_bytes(),
            );
            assert_eq!(out, fits.then(|| format!("{new}x\nY\n").into_bytes()));
        }
    }

    #[test]
    fn a_long_paste_is_merged() {
        let paste = numbered("p", 1500);
        let pasted = format!("a\n{paste}b\nc\n");
        let out = merge(b"a\nb\nc\n", pasted.as_bytes(), b"a\nb\nC\n").unwrap();
        assert_eq!(out, format!("a\n{paste}b\nC\n").into_bytes());
        // 長く消したときも同じ
        let out = merge(pasted.as_bytes(), b"a\nb\nc\n", format!("a\n{paste}b\nC\n").as_bytes());
        assert_eq!(out.unwrap(), b"a\nb\nC\n");
    }

    #[test]
    fn a_rewritten_long_note_is_given_up() {
        let [a, b, c] = ["a", "b", "c"].map(|word| numbered(word, 20_000));
        assert_eq!(merge(a.as_bytes(), b.as_bytes(), c.as_bytes()), None);
    }

    #[test]
    fn the_caret_stays_on_its_line() {
        let old = "# d\n\n- 牛乳\n";
        let new = "# d\n\n- A\n- 牛乳\n";
        let at = old.find('乳').unwrap();
        assert_eq!(follow(old, new, at), new.find('乳').unwrap());
        assert_eq!(follow(old, new, old.len()), new.len());
        // 行がなくなれば、その場所の近く。文字の途中にはしない
        assert!(new.is_char_boundary(follow("あい", "う", 3)));
    }

    #[test]
    fn the_caret_stays_near_a_line_that_is_gone() {
        assert_eq!(follow("a\nbb\nc", "a\nc", 3), 2); // 次の行の先頭
        assert_eq!(follow("a\nbb", "a", 4), 1); // 後ろに行がなければ、最後
        assert_eq!(follow("a\nbb\nc", "a\nxyz\nc", 3), 3); // 直した行の、同じ列
    }

    #[test]
    fn the_caret_is_never_inside_a_character() {
        // 書き換えられた行の同じ列が、つないだ絵文字の途中か、改行の中になる
        assert_eq!(follow("abcdef\nz", "x👩‍🚀y\nz", 6), 1);
        assert_eq!(follow("abcdef\r\nz\n", "abc\r\nz\n", 5), 3);
        // 比べきれないほど違うとき
        let long = "👩‍🚀".repeat(3) + &"\nx".repeat(MAX_EDITS + 1);
        assert_eq!(follow("abcdef", &long, 6), 0);
    }

    /// ほかのアプリの書きかけを、どこで切れていても見分ける。
    #[test]
    fn a_text_cut_anywhere_is_noticed() {
        for newline in ["\n", "\r\n"] {
            let base = "# d\n\n- a\n\n- b\n\n- cc\n";
            let edited = [base.to_owned(), base.replace("- a", "- a2"), base.replace("# d", "# e\nf")];
            let base = base.replace('\n', newline);
            for theirs in edited.map(|text| text.replace('\n', newline)) {
                for end in 0..theirs.len() {
                    assert!(is_cut(base.as_bytes(), &theirs.as_bytes()[..end]), "{:?}", &theirs[..end]);
                }
                assert!(!is_cut(base.as_bytes(), theirs.as_bytes()), "{theirs:?}");
            }
        }
    }

    #[test]
    fn an_ordinary_edit_is_not_a_cut() {
        for (base, other) in [
            ("- [ ] a\n- [ ] b\n", "- [ ] a\n- [x] b\n"),
            ("- [ ] a\n- [ ] b\n", "- [ ] a\n- [x] b\n\n"),
            ("- [ ] a\n- [ ] b\n", "- [ ] a\n- [ ] b\n- c\n"),
            ("- [ ] a\n- [ ] b\n", "- [ ] a\n- [ ] b\n- c"),
            ("a\nb\nc\n", "a\nc\n"), // 途中の行を消した
            ("a\na\n", "b\na\n"),
            ("# d\n\n", "# d\n\n- a"),
            ("a", "a\n"),
            ("", "a"),
        ] {
            assert!(!is_cut(base.as_bytes(), other.as_bytes()), "{base:?} {other:?}");
        }
    }

    /// 種から決まる、でたらめな数。
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let n = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let n = (n ^ n >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
            ((n ^ n >> 31) % sides as u64) as usize
        }

        /// よくある行か、毎回違う目印。
        fn line(&mut self, marks: &mut usize) -> String {
            *marks += 1;
            match self.roll(8) {
                n @ 0..5 => ["", "a", "b", "c", "- [ ] x"][n].to_owned(),
                _ => format!("<{marks}>"),
            }
        }

        fn edited(&mut self, base: &[String], marks: &mut usize) -> Vec<String> {
            let mut lines = base.to_vec();
            for _ in 0..self.roll(4) {
                let at = self.roll(lines.len() + 1);
                let end = lines.len().min(at + self.roll(3));
                let new: Vec<_> = (0..self.roll(3)).map(|_| self.line(marks)).collect();
                lines.splice(at..end, new);
            }
            lines
        }

        fn text(&mut self, lines: &[String]) -> String {
            lines.join("\n") + ["", "\n"][self.roll(2)]
        }
    }

    #[test]
    fn nothing_written_disappears() {
        let (mut dice, mut marks, mut done) = (Dice(1), 0, 0);
        for _ in 0..20_000 {
            let base: Vec<_> = (0..dice.roll(7)).map(|_| dice.line(&mut marks)).collect();
            let sides = [dice.edited(&base, &mut marks), dice.edited(&base, &mut marks)];
            let [base, first, second] = [&base, &sides[0], &sides[1]].map(|lines| dice.text(lines));
            let run = || merge(base.as_bytes(), first.as_bytes(), second.as_bytes());
            let out = run();
            assert_eq!(out, run());
            // 片方だけが変えたなら、その中身のまま
            assert_eq!(merge(base.as_bytes(), first.as_bytes(), base.as_bytes()).unwrap(), first.as_bytes());
            assert_eq!(
                merge(base.as_bytes(), base.as_bytes(), second.as_bytes()).unwrap(),
                second.as_bytes()
            );
            let Some(out) = out else { continue };
            done += 1;
            let out = String::from_utf8(out).unwrap();
            let kept: BTreeSet<_> = out.lines().collect();
            let count = |text: &str, line: &str| text.lines().filter(|l| *l == line).count();
            for line in [&base, &first, &second].iter().flat_map(|text| text.lines()) {
                let [was, one, two] = [&base, &first, &second].map(|text| count(text, line));
                // どちらかが足したか、どちらも消していない
                if !line.trim().is_empty() && (one > was || two > was || one == was && two == was) {
                    assert!(kept.contains(line), "{line}: {base:?} / {first:?} / {second:?} → {out:?}");
                }
            }
        }
        // ほとんどが控えになっては、確かめたことにならない
        assert!((5_000..19_000).contains(&done), "{done}");
    }
}
