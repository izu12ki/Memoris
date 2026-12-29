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
    Highlight,
    Tag,
}

/// 原文の代わりに描くもの。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Glyph {
    Bullet,
    Task(bool),
    /// 隠したコードの囲み。行の高さと背景は残す。
    Blank,
}

/// 行頭の記号の後ろに、折り返した行をそろえるための情報。
#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    /// 0 から数えた行番号。
    pub line: usize,
    pub quote: Range<usize>,
    /// 記号と、その後の空白。引用だけなら空。
    pub marker: Range<usize>,
    /// 原文の代わりに描いているもの。
    pub glyph: Option<Glyph>,
}

#[derive(Debug, Clone, Copy, PartialEq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Lead {
    /// 隠した字下げの桁数。`tab` はタブの幅。
    pub fn indent(&self, src: &str, tab: usize) -> usize {
        src[self.quote.end..self.marker.start]
            .chars()
            .fold(0, |n, c| if c == '\t' { n / tab * tab + tab } else { n + 1 })
    }
}

/// 罫線つきで見せる表。セルは本文の範囲。最初の行が見出し。
#[derive(Debug, PartialEq)]
pub struct Table {
    pub range: Range<usize>,
    pub aligns: Vec<Align>,
    pub rows: Vec<Vec<Range<usize>>>,
}

/// 画像の埋め込み。`![[名前|幅]]` か `![説明|幅](場所)`。
#[derive(Debug, Clone, PartialEq)]
pub struct Embed {
    pub range: Range<usize>,
    /// 改行を除いた、行全体。
    pub line: Range<usize>,
    /// ファイルの場所か名前。
    pub target: String,
    pub width: Option<f32>,
    /// 行に画像しかない。
    pub alone: bool,
    /// キャレットのある行。記号も見せる。
    pub shown: bool,
}

/// 範囲はバイト位置で、開始位置の昇順。
#[derive(Debug, Default)]
pub struct Styled {
    pub styles: Vec<(Range<usize>, Style)>,
    pub hidden: Vec<Range<usize>>,
    pub glyphs: Vec<(Range<usize>, Glyph)>,
    pub leads: Vec<Lead>,
    /// 横線にする行の先頭。
    pub rules: Vec<usize>,
    pub tables: Vec<Table>,
    pub embeds: Vec<Embed>,
}

/// `active` は選択範囲。触れている行では記号を見せる。箇条書きとチェックは、記号に触れたときだけ見せる。
pub fn style(src: &str, active: Range<usize>) -> Styled {
    let mut out = Walker::default();
    let lines: Vec<_> = lines(src).collect();
    let touches = |r: &Range<usize>| active.start <= r.end && active.end >= r.start;
    let mut n = 0;
    while let Some((line, kind)) = lines.get(n).cloned() {
        let end = n + block_len(&lines[n..]);
        let block = line.start..lines[end - 1].0.end;
        match kind {
            Kind::Verbatim => {}
            Kind::Table => {
                // 表の一部だけに触れているときは、書きかけなので原文のまま見せる。
                let inside = block.start <= active.start && active.end <= block.end;
                let part = active.is_empty() || active != block;
                if !(inside && part)
                    && let Some(table) = table(src, &lines[n..end])
                {
                    // 前の行の改行から隠し、空の行を残さない。
                    out.hidden.push(block.start.saturating_sub(1)..block.end);
                    out.tables.push(table);
                }
            }
            Kind::Fence(_) | Kind::Code(_) => {
                for (line, kind) in &lines[n..end] {
                    let (Kind::Fence(quote) | Kind::Code(quote)) = *kind else { continue };
                    let body = line.start + quote..line.end;
                    if quote > 0 {
                        out.styles.push((line.clone(), Style::Quote));
                        out.mark(line.start..body.start, touches(line));
                    }
                    out.styles.push((body.clone(), Style::CodeBlock));
                    if matches!(kind, Kind::Fence(_)) {
                        if !touches(&block) {
                            out.glyphs.push((body.clone(), Glyph::Blank));
                        }
                        out.styles.push((body, Style::Marker));
                    }
                }
            }
            Kind::Text => {
                let after_text = n > 0 && lines[n - 1].1 == Kind::Text && {
                    let above = src[lines[n - 1].0.clone()].trim();
                    !above.is_empty() && !is_rule(above) && !above.starts_with('#')
                };
                let text = src[line.clone()].trim();
                // 文章のすぐ下の `---` は、見出しの記法でもあるので線にしない。
                if is_rule(text) && !(after_text && text.starts_with('-')) {
                    if touches(&line) {
                        out.styles.push((line, Style::Marker));
                    } else {
                        out.glyphs.push((line.clone(), Glyph::Blank));
                        out.rules.push(line.start);
                    }
                } else {
                    out.lead(src, n, &line, &active);
                    out.line(src, line.clone(), touches(&line));
                }
            }
        }
        n = end;
    }
    out.styles.sort_by_key(|(r, _)| r.start);
    out.hidden.sort_by_key(|r| r.start);
    Styled {
        styles: out.styles,
        hidden: out.hidden,
        glyphs: out.glyphs,
        leads: out.leads,
        rules: out.rules,
        tables: out.tables,
        embeds: out.embeds,
    }
}

/// 先頭の行から続く、1 つの表や囲みコードの行数。
pub(super) fn block_len(lines: &[(Range<usize>, Kind)]) -> usize {
    let same = |f: fn(&Kind) -> bool| lines.iter().take_while(|(_, k)| f(k)).count();
    match lines[0].1 {
        Kind::Table => same(|k| *k == Kind::Table),
        Kind::Fence(_) => {
            let code = lines[1..].iter().take_while(|(_, k)| matches!(k, Kind::Code(_))).count();
            let closed = lines.get(code + 1).is_some_and(|(_, k)| matches!(k, Kind::Fence(_)));
            1 + code + usize::from(closed)
        }
        _ => 1,
    }
}

/// `---`、`***`、`___`。間に空白があってもよい。
fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first @ ('-' | '*' | '_')) = marks.next() else { return false };
    let mut more = 0;
    marks.all(|c| {
        more += 1;
        c == first
    }) && more >= 2
}

/// 見出しと区切りの行がそろっていれば、表として読む。
fn table(src: &str, lines: &[(Range<usize>, Kind)]) -> Option<Table> {
    let (head, rule) = (&lines.first()?.0, &src[lines.get(1)?.0.clone()]);
    let columns = cell_ranges(&src[head.clone()]).len();
    if !is_table_rule(rule) || cells(rule).count() != columns {
        return None;
    }
    let aligns = cells(rule).map(|c| match (c.starts_with(':'), c.ends_with(':')) {
        (true, true) => Align::Center,
        (false, true) => Align::Right,
        _ => Align::Left,
    });
    let row = |line: &Range<usize>| {
        let mut row: Vec<_> = cell_ranges(&src[line.clone()])
            .into_iter()
            .map(|c| line.start + c.start..line.start + c.end)
            .collect();
        row.resize(columns, line.end..line.end);
        row
    };
    Some(Table {
        range: head.start..lines.last()?.0.end,
        aligns: aligns.collect(),
        rows: std::iter::once(head).chain(lines[2..].iter().map(|(l, _)| l)).map(row).collect(),
    })
}

/// 表のセルの装飾。記号は隠す。位置は `cell` の中のバイト数。
/// `shown` なら、記号を隠さずに薄く見せる。
pub fn style_cell(cell: &str, shown: bool) -> Styled {
    let mut out = Walker::default();
    out.inline(cell, 0..cell.len(), shown);
    out.hidden.extend(cell.match_indices("\\|").map(|(n, _)| n..n + 1));
    out.hidden.sort_by_key(|r| r.start);
    Styled { styles: out.styles, hidden: out.hidden, ..Styled::default() }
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

/// 閉じていない囲みコードの、始まりの行。
pub(super) fn open_fence(src: &str) -> Option<&str> {
    let mut open = None;
    for (line, kind) in lines(src) {
        open = match kind {
            Kind::Fence(quote) if open.is_none() => Some(&src[line.start + quote..line.end]),
            Kind::Code(_) => open,
            _ => None,
        };
    }
    open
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
    /// 先頭の設定。書いたまま見せる。
    Verbatim,
    Table,
    /// 囲みコード。数は、引用の中にあるときの `> ` の長さ。
    Fence(usize),
    Code(usize),
}

/// 行ごとの範囲（改行は含まない）と種類。
pub(super) fn lines(src: &str) -> impl Iterator<Item = (Range<usize>, Kind)> {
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
            Kind::Table
        } else {
            Kind::Text
        };
        Some((start..end, kind))
    })
}

pub(super) fn cells(row: &str) -> impl Iterator<Item = &str> {
    cell_ranges(row).into_iter().map(|r| &row[r])
}

/// セルの中身の範囲。前後の空白は除く。
fn cell_ranges(row: &str) -> Vec<Range<usize>> {
    let trim = |r: Range<usize>| {
        let text = &row[r.clone()];
        let from = r.start + text.len() - text.trim_start().len();
        from..from + text.trim().len()
    };
    slot_ranges(row).into_iter().map(trim).collect()
}

/// 区切りの `|` に挟まれた範囲。`\|` では区切らない。
pub(super) fn slot_ranges(row: &str) -> Vec<Range<usize>> {
    let mut start = row.len() - row.trim_start().len();
    let end = row.trim_end().len().max(start);
    if row[start..end].starts_with('|') {
        start += 1;
    }
    let mut out = Vec::new();
    let mut escaped = false;
    for (n, b) in row.bytes().enumerate().take(end).skip(start) {
        if b == b'|' && !escaped {
            out.push(start..n);
            start = n + 1;
        }
        escaped = b == b'\\' && !escaped;
    }
    if start < end || row[..end].is_empty() {
        out.push(start..end);
    }
    out
}

/// 表の見出しの下の、`--- | :-:` のような行か。
pub(super) fn is_table_rule(line: &str) -> bool {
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

/// 題名（最初の行の `# 見出し`）の後の、本文の始まり。題名がなければ None。
pub fn body_start(src: &str) -> Option<usize> {
    let title = title_line(src)?;
    Some(src[title..].find('\n').map_or(src.len(), |n| line_from(src, title + n + 1)))
}

/// 題名の行の始まり。題名がなければ None。
pub fn title_line(src: &str) -> Option<usize> {
    let title = line_from(src, front_matter_end(src));
    src[title..].trim_start_matches(blank).starts_with("# ").then_some(title)
}

fn blank(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// `at` から空行を飛ばした、次の行の始まり。
fn line_from(src: &str, at: usize) -> usize {
    let text = at + src[at..].len() - src[at..].trim_start_matches(blank).len();
    src[at..text].rfind('\n').map_or(at, |n| at + n + 1)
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
    glyphs: Vec<(Range<usize>, Glyph)>,
    leads: Vec<Lead>,
    rules: Vec<usize>,
    tables: Vec<Table>,
    embeds: Vec<Embed>,
}

impl Walker {
    /// 行頭の記号を、点や四角に置き換える。`n` は行番号。
    fn lead(&mut self, src: &str, n: usize, line: &Range<usize>, active: &Range<usize>) {
        let text = &src[line.clone()];
        let p = prefix(text);
        let at = |n: usize| line.start + n;
        let quote = at(0)..at(p.quote);
        let Some(bullet) = p.bullet else {
            if p.quote > 0 {
                let marker = quote.end..quote.end;
                self.leads.push(Lead { line: n, quote, marker, glyph: None });
            }
            return;
        };
        if bullet.start > p.quote {
            self.hidden.push(at(p.quote)..at(bullet.start));
        }
        let end = at(p.task.map_or(bullet.end, |t| t + 3));
        let touched = [active.start, active.end].iter().any(|a| (at(p.quote)..=end).contains(a));
        let glyph = match p.task {
            _ if touched => None,
            Some(t) => {
                let glyph = Glyph::Task(!text[t..].starts_with("[ ]"));
                // 番号つきのチェックは、番号を残す。
                if bullet.len() == 1 {
                    self.hidden.push(at(bullet.start)..at(t));
                }
                self.glyphs.push((at(t)..at(t + 3), glyph));
                Some(glyph)
            }
            None if bullet.len() == 1 => {
                self.glyphs.push((at(bullet.start)..at(bullet.end), Glyph::Bullet));
                Some(Glyph::Bullet)
            }
            None => None,
        };
        let marker = at(bullet.start)..at(p.content);
        self.leads.push(Lead { line: n, quote, marker, glyph });
    }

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
        let first = self.embeds.len();
        self.inline(src, at(from)..line.end, shown);
        let embeds = &mut self.embeds[first..];
        if embeds.is_empty() {
            return;
        }
        let ink = |r: &Range<usize>| src[r.clone()].chars().filter(|c| !c.is_whitespace()).count();
        let alone = ink(&line) == embeds.iter().map(|e| ink(&e.range)).sum::<usize>();
        for e in embeds {
            e.line = line.clone();
            e.alone = alone;
        }
    }

    /// `alt` は `![説明](場所)` の説明。`![[…]]` なら None。
    fn embed(&mut self, r: &Range<usize>, range: Range<usize>, target: &str, alt: Option<&str>, shown: bool) {
        let (name, note) = match alt {
            Some(alt) => (target, alt.rsplit_once('|').map(|(_, size)| size)),
            None => target.split_once('|').map_or((target, None), |(name, size)| (name, Some(size))),
        };
        // `300x200` は幅だけを使う。縦横の比は画像に合わせる。
        let width = note.and_then(|n| n.trim().split('x').next()?.parse().ok()).filter(|w| *w >= 1.0);
        let target = if alt.is_some() { image_path(name) } else { name.trim().to_owned() };
        let embed = Embed {
            range,
            line: r.clone(),
            target,
            width: width.map(|w: f32| w.min(4000.0)),
            alone: false,
            shown,
        };
        self.embeds.push(embed);
    }

    fn inline(&mut self, src: &str, r: Range<usize>, shown: bool) {
        // 対になる記号がもうないと分かったら、長い行で探し直さない。
        let mut unmatched: Vec<&str> = Vec::new();
        let mut i = r.start;
        while let Some(plain) = src[i..r.end].bytes().position(may_mark) {
            i += plain;
            let rest = &src[i..r.end];
            let Some(c) = rest.chars().next() else { break };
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
                '!' if rest.starts_with("![[") => match rest.find("]]") {
                    Some(n) => {
                        self.embed(&r, i..i + n + 2, &rest[3..n], None, shown);
                        n + 2
                    }
                    None => 3,
                },
                '!' if rest[1..].starts_with('[') => match image(rest) {
                    Some((alt, url)) => {
                        let end = url.end + 1;
                        self.embed(&r, i..i + end, &rest[url], Some(&rest[alt]), shown);
                        end
                    }
                    None => 1,
                },
                '[' if run > 1 => match rest.find("]]").filter(|n| run == 2 && *n > 2) {
                    Some(n) => {
                        // `[[行き先|別名]]` は別名だけを見せる。表の中では `\|` と書く。
                        let name = rest[2..n].find('|').map_or(2, |bar| bar + 3);
                        let name = if name < n { name } else { 2 };
                        self.mark(i..i + name, shown);
                        self.styles.push((i + name..i + n, Style::Link));
                        self.mark(i + n..i + n + 2, shown);
                        n + 2
                    }
                    None => run,
                },
                '#' if before.is_none_or(char::is_whitespace) => match tag(rest) {
                    0 => run,
                    n => {
                        self.styles.push((i..i + n, Style::Tag));
                        n
                    }
                },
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
                '*' | '_' | '~' | '=' => {
                    let d = run.min(2);
                    let mark = &rest[..d];
                    let word = c == '_' && before.is_some_and(char::is_alphanumeric);
                    let opens = run <= 3 && !(matches!(c, '~' | '=') && run != 2) && !word;
                    let opens = opens && rest[run..].chars().next().is_some_and(|x| !x.is_whitespace());
                    if !opens || unmatched.contains(&mark) {
                        run
                    } else if let Some(n) = closing(&rest[d..], c, d) {
                        let (a, b) = (i + d, i + d + n);
                        let kind = match (c, d) {
                            ('~', _) => Style::Strike,
                            ('=', _) => Style::Highlight,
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

/// `inline` で意味を持つことがある文字か。ほかの文字は、まとめて読み飛ばす。
fn may_mark(b: u8) -> bool {
    matches!(b, b'\\' | b'`' | b'!' | b'[' | b'#' | b'h' | b'*' | b'_' | b'~' | b'=')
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

/// `![説明](場所)` の、説明と場所の範囲。説明はなくてもよい。
fn image(rest: &str) -> Option<(Range<usize>, Range<usize>)> {
    let close = rest.find("](").filter(|n| !rest[2..*n].contains(['[', ']']))?;
    let end = closing_paren(&rest[close + 2..])?;
    Some((2..close, close + 2..close + 2 + end))
}

/// `![](…)` の場所。`<>` と後ろの題名を外し、`%20` などを戻す。
fn image_path(url: &str) -> String {
    let url = url.trim();
    let url = match url.strip_prefix('<').and_then(|u| u.split_once('>')) {
        Some((path, _)) => return path.to_owned(),
        None => url.find(" \"").or_else(|| url.find(" '")).map_or(url, |n| url[..n].trim_end()),
    };
    let hex = |b: Option<&u8>| b.and_then(|b| char::from(*b).to_digit(16));
    let bytes = url.as_bytes();
    let (mut out, mut n) = (Vec::with_capacity(bytes.len()), 0);
    while n < bytes.len() {
        match (bytes[n], hex(bytes.get(n + 1)), hex(bytes.get(n + 2))) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                n += 3;
            }
            (b, ..) => {
                out.push(b);
                n += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| url.to_owned())
}

/// `(` の次から見て、対になる `)` の位置。
fn closing_paren(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (n, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(n),
            ')' => depth -= 1,
            _ => {}
        }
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
    Some((1..close, start..start + closing_paren(&rest[start..])?))
}

/// `#タグ` の長さ。数字だけのものはタグではない。
fn tag(rest: &str) -> usize {
    let name = rest[1..].find(|c: char| !(c.is_alphanumeric() || "_-/".contains(c)));
    let name = &rest[1..name.map_or(rest.len(), |n| n + 1)];
    if name.chars().any(|c| !c.is_ascii_digit()) { name.len() + 1 } else { 0 }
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
    fn reads_image_embeds() {
        for (src, target, width, alone) in [
            ("![[a b.png]]", "a b.png", None, true),
            ("![[a.png|300]]", "a.png", Some(300.0), true),
            ("![[a.png|300x200]]", "a.png", Some(300.0), true),
            ("![[a.png|説明]]", "a.png", None, true),
            ("字 ![](img/a%20b.gif)", "img/a b.gif", None, false),
            ("![説明|120](a(1).png \"題\")", "a(1).png", Some(120.0), true),
            ("![x](<a b.png>)", "a b.png", None, true),
            ("- ![[a.png]]", "a.png", None, false),
        ] {
            let e = style(src, usize::MAX..usize::MAX).embeds;
            assert_eq!(e.len(), 1, "{src}");
            assert_eq!((e[0].target.as_str(), e[0].width, e[0].alone), (target, width, alone), "{src}");
            assert_eq!(e[0].line, 0..src.len());
        }
        let two = style("![[a.png]] ![[b.png]]", 0..0).embeds;
        assert!(two.len() == 2 && two.iter().all(|e| e.alone && e.shown));
        assert!(style("`![[a.png]]`\n```\n![[a.png]]\n```", 0..0).embeds.is_empty());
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
        }
        assert_eq!(styled("- [x] 済み", Style::Done), ["済み"]);
        assert_eq!(styled("> 引用", Style::Quote), ["> 引用"]);
        assert_eq!(visible("> 引用"), "引用");
        assert_eq!(styled("```\na\n```\nb", Style::CodeBlock), ["```", "a", "```"]);
    }

    const AWAY: Range<usize> = usize::MAX..usize::MAX;

    #[test]
    fn list_marks_become_glyphs_until_touched() {
        let src = "  - a\n- [ ] b\n1. [x] c\n2. d";
        let s = style(src, AWAY);
        let glyphs: Vec<_> = s.glyphs.iter().map(|(r, g)| (&src[r.clone()], *g)).collect();
        assert_eq!(glyphs, [("-", Glyph::Bullet), ("[ ]", Glyph::Task(false)), ("[x]", Glyph::Task(true))]);
        assert_eq!(visible(src), "- a\n[ ] b\n1. [x] c\n2. d");
        assert_eq!(
            s.leads.iter().map(|l| (l.line, l.indent(src, 4))).collect::<Vec<_>>(),
            [(0, 2), (1, 0), (2, 0), (3, 0)]
        );
        let b = src.find('b').unwrap();
        assert_eq!(style(src, b..b).glyphs.len(), 3, "本文にキャレットがあっても点や四角のまま");
        assert_eq!(style(src, b - 1..b - 1).glyphs.len(), 2, "記号に触れたら原文");
    }

    #[test]
    fn code_fences_and_rules_hide_away_from_the_caret() {
        let src = "a\n\n---\n```\nb\n```\nc\n---";
        let blank = |at: Range<usize>| style(src, at).glyphs.len();
        assert_eq!(style(src, AWAY).rules, [3], "文章のすぐ下は線にしない");
        assert_eq!(blank(AWAY), 3);
        let b = src.find('b').unwrap();
        assert_eq!(blank(b..b), 1, "コードの中では囲みを見せる");
        assert!(style(src, 4..4).rules.is_empty());
    }

    #[test]
    fn tables_are_read_into_cells() {
        let src = "前\n| a | b |\n|:-:|--:|\n| [[x\\|y]] | |\n| 1 |\n後";
        let s = style(src, 0..0);
        let t = &s.tables[0];
        assert_eq!(t.aligns, [Align::Center, Align::Right]);
        let rows: Vec<Vec<&str>> =
            t.rows.iter().map(|r| r.iter().map(|c| &src[c.clone()]).collect()).collect();
        assert_eq!(rows, [["a", "b"], ["[[x\\|y]]", ""], ["1", ""]]);
        assert_eq!(visible(src), "前\n後");
        assert!(style(src, t.range.start..t.range.start).tables.is_empty(), "触れたら原文");
        for src in ["| a |", "|", "||", "| a | b |\n|---|", "|\n|-|\n|"] {
            style(src, AWAY);
        }
    }

    #[test]
    fn highlights_wikilinks_and_tags() {
        assert_eq!(styled("a ==b== c", Style::Highlight), ["b"]);
        assert_eq!(visible("a == b と x==y"), "a == b と x==y");
        assert_eq!(visible("[[a]] [[b|c]] [[]] [[d|]]"), "a c [[]] d|");
        assert_eq!(styled("#タグ a#b #29 # 9 #x/y。`#z`", Style::Tag), ["#タグ", "#x/y"]);
    }

    #[test]
    fn the_body_starts_after_the_title() {
        for (src, body) in [
            ("# 題\n本文", Some("本文")),
            ("\n# 題\r\n\r\n  - a\n", Some("  - a\n")),
            ("---\na: 1\n---\n\n# 題\n\n本文", Some("本文")),
            ("\u{feff}# 題\n本文", Some("本文")),
            ("# 題", Some("")),
            ("# 題\n\n", Some("")),
            ("本文\n# 途中", None),
            ("## 節\n本文", None),
            ("#タグ\n本文", None),
            ("", None),
        ] {
            assert_eq!(body_start(src).map(|n| &src[n..]), body, "{src:?}");
        }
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
    fn front_matter_and_images_stay_as_written() {
        for src in ["---\n# コメント\ntags:\n- a\n---", "![図](a.png)", "![[図.png]]"] {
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
        let src = "# 👨‍👩‍👧 **が\u{3099}** `é` [🗾](https://x.jp)\n- [x] *👍🏽*\\\n　| é |\n|---|\n| [[🗾\\|が]] |\n\n　---\n==あ== #タグ";
        for at in 0..=src.len() {
            let s = style(src, at..at);
            for r in s.styles.iter().map(|(r, _)| r).chain(&s.hidden).chain(s.glyphs.iter().map(|(r, _)| r)) {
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
    fn tables_need_a_rule_under_the_header() {
        let src = "**見出し** | b\n--- | :-:\n**1** | 2\n\n**後** | x";
        assert_eq!(styled(src, Style::Bold), ["後"]);
        // 区切りの行がなければ、ただの文章。
        assert_eq!(styled("**a** | b\nc", Style::Bold), ["a"]);
        assert_eq!(styled("**a**\n---", Style::Bold), ["a"]);
        assert_eq!(styled("**a** | b\n---", Style::Bold), ["a"]);
    }
}
