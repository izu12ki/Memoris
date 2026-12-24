//! 外から貼る HTML と、外へ渡す HTML。

use htmd::element_handler::{HandlerResult, Handlers};
use htmd::options::{BulletListMarker, Options};
use htmd::{Element, HtmlToMarkdown};
use markup5ever_rcdom::{Node, NodeData};
use pulldown_cmark::{CowStr, Event, Parser, Tag};
use std::borrow::Cow;
use std::rc::Rc;

use super::style::prefix;

/// これがなければ書式のない貼り付けとみなし、文字をそのまま使う。
const FORMATTED: [&str; 22] = [
    "<h1",
    "<h2",
    "<h3",
    "<h4",
    "<h5",
    "<h6",
    "<li",
    "<a ",
    "<b>",
    "<b ",
    "<strong",
    "<em",
    "<i>",
    "<i ",
    "<table",
    "<code",
    "<pre",
    "<blockquote",
    "<del",
    "<s>",
    "<s ",
    "<strike",
];

/// 貼り付けで実際に入れる文字。書式があれば Markdown に直す。
pub fn paste_text(plain: &str, html: Option<&str>, in_code: bool) -> String {
    let converted =
        html.filter(|_| !in_code).and_then(|html| from_html(&with_header_rows(plain, &lower_tags(html))?));
    match converted {
        Some(md) if !is_source(plain, &md) => unescape(&md),
        _ => plain.to_owned(),
    }
}

/// メールやチャットに渡す HTML。1 つの改行も改行として見せる。
pub fn to_html(markdown: &str) -> String {
    use pulldown_cmark::Options as P;
    let options = P::ENABLE_TABLES | P::ENABLE_STRIKETHROUGH | P::ENABLE_TASKLISTS;
    let events = Parser::new_ext(markdown, options).map(|e| match e {
        Event::SoftBreak => Event::HardBreak,
        Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            Event::Start(Tag::Link { link_type, dest_url: safe(dest_url), title, id })
        }
        Event::Start(Tag::Image { link_type, dest_url, title, id }) => {
            Event::Start(Tag::Image { link_type, dest_url: safe(dest_url), title, id })
        }
        e => e,
    });
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events);
    out
}

fn safe(url: CowStr) -> CowStr {
    let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
    match scheme.as_deref() {
        None | Some("http" | "https" | "mailto") => url,
        Some(_) => "".into(),
    }
}

/// 古いメールソフトなどの `<B>` を `<b>` にそろえる。
fn lower_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_name = false;
    for c in html.chars() {
        in_name = c == '<' || in_name && (c == '/' || c.is_ascii_alphanumeric());
        out.push(if in_name { c.to_ascii_lowercase() } else { c });
    }
    out
}

/// 表計算の表には見出しの行がなく、そのままでは表にならない。最初の行を見出しにする。
/// 1 列だけなら、文字のまま貼るほうがよいので None。
fn with_header_rows<'a>(plain: &str, html: &'a str) -> Option<Cow<'a, str>> {
    if !html.contains("<table") || html.contains("<th") {
        return Some(html.into());
    }
    // 画面の配置に使われている表と区別する。セルの区切りは、文字のほうではタブになる。
    if !plain.contains('\t') {
        let sheet = html.contains("google-sheets-html-origin") || html.contains("office:excel");
        return (!sheet).then_some(html.into());
    }
    let mut parts = html.split("<table");
    let mut out = parts.next()?.to_owned();
    for part in parts {
        let end = part.find("</tr>").unwrap_or(0);
        let (first, rest) = part.split_at(end);
        out += "<table";
        out += &first.replace("<td", "<th").replace("</td>", "</th>");
        out += rest;
    }
    Some(out.into())
}

/// 変換で付いた `\` のうち、外しても意味が変わらないものを外す。プロンプトや識別子をそのまま残すため。
fn unescape(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut fenced = false;
    for line in md.split_inclusive('\n') {
        let fence = line.trim_start().starts_with("```");
        if fence || fenced {
            fenced ^= fence;
            out += line;
        } else {
            unescape_line(line, &mut out);
        }
    }
    out
}

fn unescape_line(line: &str, out: &mut String) {
    let begin = out.len();
    let mut at = 0;
    while let Some(c) = line[at..].chars().next() {
        let rest = &line[at + c.len_utf8()..];
        if c == '`' {
            // コードの中の `\` は、もともと書かれていた文字。
            let ticks = line[at..].len() - line[at..].trim_start_matches('`').len();
            let mark = &line[at..at + ticks];
            let end = line[at + ticks..].find(mark).map_or(at + ticks, |n| at + ticks + n + ticks);
            out.push_str(&line[at..end]);
            at = end;
            continue;
        }
        let Some(mark) = rest.chars().next().filter(|m| c == '\\' && m.is_ascii_punctuation()) else {
            out.push(c);
            at += c.len_utf8();
            continue;
        };
        if needed(&out[begin..], mark, &rest[1..]) {
            out.push('\\');
        }
        out.push(mark);
        at += 2;
    }
}

/// `before` と `after` の間の `mark` に `\` が要るか。迷うものは残す。
fn needed(before: &str, mark: char, after: &str) -> bool {
    let next = after.chars().next();
    let previous = before.chars().next_back();
    let space = |c: Option<char>| c.is_none_or(char::is_whitespace);
    // 行の先頭か、引用や箇条書きの記号の直後。
    let leads = before.chars().all(|c| c.is_whitespace() || "->+*.".contains(c) || c.is_ascii_digit());
    match mark {
        '<' => false,
        '\\' => next.is_some_and(|c| c.is_ascii_punctuation()),
        '_' => !(previous.is_some_and(char::is_alphanumeric) && next.is_some_and(char::is_alphanumeric)),
        '*' => leads || !(space(previous) && space(next)),
        // `[x]` がチェックになる場所と、リンクの文字の中。
        '[' => leads || previous == Some('['),
        ']' => next.is_some_and(|c| "(]:".contains(c)),
        // `**#` は見出しにならない。
        '#' => leads && space(previous) && space(after.trim_start_matches('#').chars().next()),
        '-' | '+' => leads && (space(next) || next == Some('-')),
        '.' => leads && space(next),
        '~' => leads || next == Some('~') || previous == Some('~'),
        '>' | '=' => leads,
        _ => true,
    }
}

/// 貼られた文字が、Markdown の原文やコードそのものか。直すと `\#` のような余分な記号が付く。
fn is_source(plain: &str, md: &str) -> bool {
    // 記号ごとに照らす。表示された箇条書きは、文字のほうでは行頭の `- ` が落ち、`# 1` が見出しに見える。
    // 直した側で行頭に来ないなら、項目や太字の中の文字であって、見出しの記号ではない。
    let leads = |text: &str, marks: &[&str]| text.lines().any(|l| marks.iter().any(|m| l.starts_with(m)));
    let source = leads(md, &["\\#"]) && leads(plain, &["# ", "## ", "### "])
        || leads(md, &["\\-"]) && leads(plain, &["- "])
        || leads(md, &["\\>"]) && leads(plain, &["> "])
        || md.contains("\\`") && plain.contains('`')
        || md.contains("\\*\\*") && plain.contains("**")
        || md.contains("\\[") && plain.contains("](");
    // コードだけを選んでコピーしたとき。
    let only_code = md.starts_with("```") && md.ends_with("```") && md.matches("```").count() == 2
        || md.strip_prefix('`').and_then(|m| m.strip_suffix('`')) == Some(plain.trim());
    // チェックボックスは HTML では形がまちまちで、失われやすい。
    let tasks = plain.lines().any(|l| prefix(l).task.is_some());
    source || only_code || tasks
}

fn from_html(html: &str) -> Option<String> {
    let block = ["<p", "<li", "<h1", "<h2", "<h3"].iter().any(|t| html.contains(t));
    let from_code_editor = !block && (html.contains("white-space: pre") || html.contains("white-space:pre"));
    let css = html.to_ascii_lowercase().replace(": ", ":");
    let styled = ["font-weight:700", "font-weight:bold", "font-style:italic", "line-through"]
        .iter()
        .any(|t| css.contains(t));
    if from_code_editor || !(FORMATTED.iter().any(|t| html.contains(t)) || styled) {
        return None;
    }
    let md = HtmlToMarkdown::builder()
        .options(Options {
            bullet_list_marker: BulletListMarker::Dash,
            ul_bullet_spacing: 1,
            ol_number_spacing: 1,
            ..Options::default()
        })
        .skip_tags(vec!["script", "style", "meta", "title", "head"])
        .add_handler(vec!["b", "strong", "i", "em", "del", "s", "strike", "span"], emphasis)
        .add_handler(vec!["input"], checkbox)
        .add_handler(vec!["li"], task_item)
        .build()
        .convert(html)
        .ok()?;
    let md = md.trim();
    (!md.is_empty()).then(|| md.to_owned())
}

fn attr(node: &Node, name: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else { return None };
    attrs.borrow().iter().find(|a| &*a.name.local == name).map(|a| a.value.to_string())
}

fn is_checkbox(node: &Node) -> bool {
    tag(node) == "input" && attr(node, "type").is_some_and(|t| t.eq_ignore_ascii_case("checkbox"))
}

fn task_mark(checked: bool) -> &'static str {
    if checked { "[x] " } else { "[ ] " }
}

/// 箇条書きの先頭のチェックボックスは、`task_item` で書く。ほかは捨てる。
fn checkbox(_: &dyn Handlers, _: Element) -> Option<HandlerResult> {
    None
}

/// 箇条書きの項目。チェックボックスは部品のほか、属性だけで示すものもある（Google ドキュメントなど）。
fn task_item(handlers: &dyn Handlers, element: Element) -> Option<HandlerResult> {
    let checked = match own_checkbox(element.node) {
        Some(input) => Some(attr(&input, "checked").is_some()),
        None if attr(element.node, "role").as_deref() == Some("checkbox") => {
            Some(attr(element.node, "aria-checked").as_deref() == Some("true"))
        }
        None => attr(element.node, "data-task").map(|t| !t.trim().is_empty()),
    };
    let mut item = handlers.fallback(element)?;
    if let Some(checked) = checked {
        let lead = item.content.len() - item.content.trim_start().len();
        let bullet = if item.content[lead..].starts_with("- ") { 2 } else { 0 };
        item.content.insert_str(lead + bullet, task_mark(checked));
    }
    Some(item)
}

/// 項目自身のチェックボックス。入れ子の項目のものは含めない。
fn own_checkbox(node: &Node) -> Option<Rc<Node>> {
    node.children.borrow().iter().find_map(|c| match tag(c) {
        "ul" | "ol" => None,
        _ if is_checkbox(c) => Some(c.clone()),
        _ => own_checkbox(c),
    })
}

/// 太字、斜体、取り消し線の記号。
const MARKS: [&str; 3] = ["~~", "**", "*"];

/// 書式を、タグだけでなく見た目の指定でも決める。Google ドキュメントは全体を細字の `<b>` で包む。
fn emphasis(handlers: &dyn Handlers, element: Element) -> Option<HandlerResult> {
    let inner = handlers.walk_children(element.node);
    let text = inner.content.trim();
    let mut given = given(element.node);
    if text.is_empty() || text.contains("\n\n") || has_block(element.node) {
        return Some(inner);
    }
    let mut node = element.node.clone();
    while let Some(outer) = parent(&node) {
        if ["pre", "code"].contains(&tag(&outer)) {
            return Some(inner);
        }
        // 外側ですでに付くものは重ねない。
        let outside = self::given(&outer);
        if outside.contains(&true) && !has_block(&outer) {
            given = std::array::from_fn(|n| given[n] && !outside[n]);
        }
        node = outer;
    }
    let marks: Vec<&str> = MARKS.into_iter().zip(given).filter_map(|(m, on)| on.then_some(m)).collect();
    let closing: String = marks.iter().rev().copied().collect();
    let lead = inner.content.len() - inner.content.trim_start().len();
    let (before, after) = (&inner.content[..lead], &inner.content[lead + text.len()..]);
    Some(format!("{before}{}{text}{closing}{after}", marks.concat()).into())
}

/// この要素が付ける書式。順は `MARKS` と同じ。
fn given(node: &Node) -> [bool; 3] {
    let NodeData::Element { attrs, .. } = &node.data else { return [false; 3] };
    let css: String = attrs
        .borrow()
        .iter()
        .filter(|a| &*a.name.local == "style")
        .flat_map(|a| a.value.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_ascii_lowercase()))
        .collect();
    let value =
        |name: &str| css.split(';').filter_map(|d| d.strip_prefix(name)?.strip_prefix(':')).next_back();
    let tag = tag(node);
    let strike = ["text-decoration", "text-decoration-line"]
        .iter()
        .any(|name| value(name).is_some_and(|v| v.contains("line-through")));
    [
        strike || ["del", "s", "strike"].contains(&tag),
        value("font-weight").map_or(["b", "strong"].contains(&tag), |v| {
            ["bold", "bolder", "600", "700", "800", "900"].contains(&v)
        }),
        value("font-style").map_or(["i", "em"].contains(&tag), |v| v == "italic" || v.starts_with("oblique")),
    ]
}

fn tag(node: &Node) -> &str {
    if let NodeData::Element { name, .. } = &node.data { &name.local } else { "" }
}

fn parent(node: &Node) -> Option<Rc<Node>> {
    let up = node.parent.take();
    let found = up.as_ref().and_then(|p| p.upgrade());
    node.parent.set(up);
    found
}

/// 段落などを含むか。Markdown の強調は、段落をまたげない。
fn has_block(node: &Node) -> bool {
    const BLOCKS: [&str; 14] =
        ["p", "div", "li", "ul", "ol", "table", "pre", "blockquote", "h1", "h2", "h3", "h4", "h5", "h6"];
    node.children.borrow().iter().any(|c| BLOCKS.contains(&tag(c)) || has_block(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rich_html_becomes_markdown() {
        let html = "<meta charset='utf-8'><h2>議事録</h2><p><strong>重要</strong>: <a href=\"https://example.com\">資料</a></p><ul><li>一つ</li><li>二つ</li></ul>";
        assert_eq!(
            paste_text("議事録", Some(html), false),
            "## 議事録\n\n**重要**: [資料](https://example.com)\n\n- 一つ\n- 二つ"
        );
    }

    #[test]
    fn html_without_formatting_uses_plain_text() {
        assert_eq!(
            paste_text(" plain\n", Some("<meta charset='utf-8'><span>plain</span>"), false),
            " plain\n"
        );
        assert_eq!(paste_text("a", None, false), "a");
        assert_eq!(paste_text("a", Some("<p></p>"), false), "a");
    }

    #[test]
    fn plain_text_that_is_already_markdown_wins() {
        let plain = "# 題\n- a";
        assert_eq!(paste_text(plain, Some("<p># 題</p><p>- a</p>"), false), plain);
        let bold = "これは **太字**";
        assert_eq!(paste_text(bold, Some("<p>これは **太字**</p>"), false), bold);
        assert_eq!(
            paste_text("- a", Some("<ul><li><b>a</b></li></ul>"), false),
            "- **a**",
            "書式があれば HTML"
        );
    }

    #[test]
    fn markdown_source_with_a_stray_link_stays_as_written() {
        let plain = "## 手順\n**重要** x.jp";
        let html = "<p>## 手順</p><p>**重要** <a href=\"https://x.jp\">x.jp</a></p>";
        assert_eq!(paste_text(plain, Some(html), false), plain);
        assert_eq!(paste_text("a = 1\nb", Some("<pre><code>a = 1\nb</code></pre>"), false), "a = 1\nb");
    }

    #[test]
    fn a_hash_inside_rendered_text_is_not_markdown_source() {
        // ブラウザーが渡す文字には箇条書きの記号がなく、`# 1` が行の先頭に来る。
        let plain = "論点\n\n# 1 誰が送るか：API [1]\n子\n# 2 画面：PG025";
        let html = "<p><strong>論点</strong></p><ul><li><strong># 1 誰が送るか</strong>：API [1]<ul><li>子</li></ul></li><li><strong># 2 画面</strong>：PG025</li></ul>";
        assert_eq!(
            paste_text(plain, Some(html), false),
            "**論点**\n\n- **# 1 誰が送るか**：API [1]\n  - 子\n- **# 2 画面**：PG025"
        );
        assert_eq!(
            paste_text("# 1 題\n文", Some("<p><b># 1 題</b></p><p>文</p>"), false),
            "**# 1 題**\n\n文"
        );
    }

    #[test]
    fn checkboxes_survive_pasting() {
        let source = "- [ ] **a**（論点 # 29）";
        let html = "<ul><li><input type=\"checkbox\"> <strong>a</strong>（論点 # 29）</li></ul>";
        assert_eq!(paste_text(source, Some(html), false), source);
        for (html, want) in [
            (html, source),
            ("<ul><li><input type=checkbox checked><p><b>a</b></p></li></ul>", "- [x] **a**"),
            (
                "<ul><li><label><input type=checkbox> a</label><ul><li><input type=checkbox checked>b</li><li>c</li></ul></li></ul>",
                "- [ ] a\n  - [x] b\n  - c",
            ),
            ("<ul><li>a<ul><li><input type=checkbox>b</li></ul></li></ul>", "- a\n  - [ ] b"),
            ("<ol><li><input type=checkbox>a</li></ol>", "1. [ ] a"),
            (
                "<ul><li role=checkbox aria-checked=true>a</li><li role=checkbox aria-checked=false>b</li></ul>",
                "- [x] a\n- [ ] b",
            ),
            ("<ul><li data-task=\"x\">a</li></ul>", "- [x] a"),
            ("<p><b>a</b> <input type=checkbox> b</p>", "**a** b"),
        ] {
            assert_eq!(paste_text("a", Some(html), false), want, "{html}");
        }
    }

    #[test]
    fn code_editor_html_uses_plain_text() {
        let html = "<meta charset='utf-8'><div style=\"font-family: Menlo;white-space: pre;\"><div><span style=\"color: #0000ff;\">let</span><span> a = 1;</span></div><b>x</b></div>";
        assert_eq!(paste_text("let a = 1;\n  *p", Some(html), false), "let a = 1;\n  *p");
    }

    #[test]
    fn inside_a_code_block_stays_plain() {
        assert_eq!(paste_text("a", Some("<p><b>a</b></p>"), true), "a");
    }

    #[test]
    fn google_docs_wrapper_is_not_bold() {
        let html = "<meta charset='utf-8'><b style=\"font-weight:normal;\" id=\"docs-internal-guid-1\"><p dir=\"ltr\"><span style=\"font-weight:400\">本文 </span><span style=\"font-weight:700\">強調</span></p><p>次</p></b>";
        assert_eq!(paste_text("本文 強調\n次", Some(html), false), "本文 **強調**\n\n次");
    }

    #[test]
    fn scripts_and_styles_are_dropped() {
        let html = "<style>p{color:red}</style><script>alert(1)</script><title>t</title><p><b>a</b></p>";
        assert_eq!(paste_text("a", Some(html), false), "**a**");
    }

    #[test]
    fn html_keeps_single_line_breaks() {
        let html = to_html("一行目\n二行目\n\n次");
        assert_eq!(html.matches("<br").count(), 1, "{html}");
        assert_eq!(html.matches("<p>").count(), 2, "{html}");
        let html = to_html("**太** ~~消~~\n\n- [x] a\n\n|a|\n|-|\n|b|");
        for tag in ["<strong>太</strong>", "<del>消</del>", "checkbox", "<table>"] {
            assert!(html.contains(tag), "{tag}: {html}");
        }
    }

    #[test]
    fn raw_html_is_escaped_when_copied() {
        for src in ["<script>x</script>", "a <img src=x onerror=y> b"] {
            let html = to_html(src);
            assert!(html.contains("&lt;") && !html.contains("<script") && !html.contains("<img"), "{html}");
        }
        assert!(!to_html("[a](javascript:alert(1))").contains("javascript:"));
    }

    #[test]
    fn spreadsheet_cells_become_a_table() {
        let html = "<google-sheets-html-origin><table><colgroup><col></colgroup><tbody><tr><td>名前</td><td>数</td></tr><tr><td>りんご</td><td>3</td></tr></tbody></table>";
        let got = paste_text("名前\t数\nりんご\t3", Some(html), false);
        let rows: Vec<String> = got.lines().map(|l| l.replace(' ', "")).collect();
        assert_eq!((rows.len(), rows[0].as_str(), rows[2].as_str()), (3, "|名前|数|", "|りんご|3|"), "{got}");
        let one =
            "<google-sheets-html-origin><table><tbody><tr><td>a</td></tr><tr><td>b</td></tr></tbody></table>";
        assert_eq!(paste_text("a\nb", Some(one), false), "a\nb", "1 列なら文字のまま");
    }

    #[test]
    fn prose_gets_no_needless_backslashes() {
        let paste = |inner: &str| paste_text("x", Some(&format!("<p><b>太</b> {inner}</p>")), false);
        for (html, text) in [
            ("foo_bar_baz", "foo_bar_baz"),
            ("2 * 3 * 4 と 2*3", "2 * 3 * 4 と 2\\*3"),
            ("出典 [1] と [2]。", "出典 [1] と [2]。"),
            ("&lt;context&gt;", "<context>"),
            ("C:\\new", "C:\\new"),
            ("<i>a</i>- b", "*a*- b"),
        ] {
            assert_eq!(paste(html), format!("**太** {text}"));
        }
        assert_eq!(paste("2*3"), "**太** 2\\*3", "強調になりうるので残す");
        // 外すと意味が変わるものは残す。
        assert_eq!(paste("*強くない*"), "**太** \\*強くない\\*");
        assert_eq!(paste("[a](b)"), "**太** [a\\](b)");
        let lines = "<p># 見出しではない</p><p>- 項目ではない</p><p>1. 番号ではない</p><p><b>a</b></p>";
        assert_eq!(
            paste_text("x", Some(lines), false),
            "\\# 見出しではない\n\n\\- 項目ではない\n\n1\\. 番号ではない\n\n**a**"
        );
        let code = "<p><b>a</b> <code>x\\_y</code></p><pre><code>p\\_q\n</code></pre>";
        let got = paste_text("x", Some(code), false);
        assert!(got.contains("`x\\_y`") && got.contains("p\\_q"), "コードは変えない: {got}");
    }

    #[test]
    fn styles_given_by_css_or_nested_tags_become_one_mark() {
        for (html, want) in [
            ("<p><b><span style=\"font-weight:700\">x</span> y</b></p>", "**x y**"),
            ("<p><strong><em><b>x</b></em></strong></p>", "***x***"),
            ("<p>a <span style=\"font-style:italic\">b</span> c</p>", "a *b* c"),
            ("<p><em><span style=\"font-style: italic;\">b</span></em></p>", "*b*"),
            ("<p><span style=\"font-weight:700;font-style:italic\">b</span></p>", "***b***"),
            ("<p>a <s>b</s> <strike>c</strike> <del>d</del></p>", "a ~~b~~ ~~c~~ ~~d~~"),
            ("<p>a <span style=\"text-decoration:line-through\">b</span></p>", "a ~~b~~"),
            ("<P>a <B>b</B> <I>c</I></P>", "a **b** *c*"),
            ("<UL><LI>a</LI></UL>", "- a"),
            (
                "<p><b>a</b></p><pre><code><span style=\"font-weight:700\">let</span> x</code></pre>",
                "**a**\n\n```\nlet x\n```",
            ),
            ("<b><p>a</p><p><b>b</b></p></b>", "a\n\n**b**"),
        ] {
            assert_eq!(paste_text("x", Some(html), false), want, "{html}");
        }
    }
}
