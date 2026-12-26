//! 表の編集。セルの書き換えと、行や列の操作。触れない行や列の書き方は変えない。
use super::edit::Edit;
use super::style::{Align, Kind, block_len, cells, is_table_rule, lines, slot_ranges};
use std::cmp::Ordering;
use std::ops::Range;

/// 表の中の場所。`table` は表の始まり、`row` は見出しを 0 とした行。
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Cell {
    pub table: usize,
    pub row: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TableEdit {
    /// この番号の列の前に、空の列を足す。
    AddColumn(usize),
    DeleteColumn(usize),
    DuplicateColumn(usize),
    MoveColumn {
        from: usize,
        to: usize,
    },
    AlignColumn(usize, Align),
    SortColumn {
        col: usize,
        descending: bool,
    },
    /// この番号の行の前に、空の行を足す。見出しの前には足せない。
    AddRow(usize),
    DeleteRow(usize),
    DuplicateRow(usize),
    /// 見出しは動かせず、見出しの上にも動かせない。
    MoveRow {
        from: usize,
        to: usize,
    },
}

/// 表の行。`lines` の 0 番目は見出し、1 番目は区切り。
struct Block {
    range: Range<usize>,
    lines: Vec<Range<usize>>,
    columns: usize,
}

impl Block {
    fn line(&self, row: usize) -> Option<&Range<usize>> {
        self.lines.get(if row == 0 { 0 } else { row + 1 })
    }
    fn rows(&self) -> usize {
        self.lines.len() - 1
    }
}

fn blocks(src: &str) -> Vec<Block> {
    let lines: Vec<_> = lines(src).collect();
    let mut out = vec![];
    let mut n = 0;
    while n < lines.len() {
        let end = n + block_len(&lines[n..]);
        if lines[n].1 == Kind::Table && end - n >= 2 {
            let block: Vec<_> = lines[n..end].iter().map(|(l, _)| l.clone()).collect();
            let columns = slot_ranges(&src[block[0].clone()]).len();
            let rule = &src[block[1].clone()];
            if is_table_rule(rule) && cells(rule).count() == columns {
                out.push(Block { range: block[0].start..block[end - n - 1].end, lines: block, columns });
            }
        }
        n = end;
    }
    out
}

fn block(src: &str, table: usize) -> Option<Block> {
    blocks(src).into_iter().find(|b| b.range.start == table)
}

/// `at` のあるセルと、その中の位置（`cell_value` の文字で数える）。
pub fn cell_at(src: &str, at: usize) -> Option<(Cell, usize)> {
    let b = blocks(src).into_iter().find(|b| b.range.start <= at && at <= b.range.end)?;
    let line = b.lines.iter().position(|l| at <= l.end)?;
    let text = &src[b.lines[line].clone()];
    let inside = at - b.lines[line].start;
    let slots = slot_ranges(text);
    let col = slots.iter().position(|s| inside <= s.end).unwrap_or(slots.len()).min(b.columns - 1);
    let row = line.saturating_sub(1);
    let caret = slots.get(col).filter(|_| line != 1).map_or(0, |s| {
        let raw = &text[s.clone()];
        let lead = raw.len() - raw.trim_start().len();
        let raw = raw.trim();
        unescape(&raw[..inside.saturating_sub(s.start + lead).min(raw.len())]).len()
    });
    Some((Cell { table: b.range.start, row, col }, caret))
}

/// 編集するときの文字。`\|` は `|` に戻す。セルがなければ None、行が短いだけなら空。
pub fn cell_value(src: &str, cell: Cell) -> Option<String> {
    Some(unescape(src[cell_source(src, cell)?].trim()))
}

/// 区切りの間の、セルの範囲。行が短くて書かれていなければ、行の終わり。
pub fn cell_source(src: &str, cell: Cell) -> Option<Range<usize>> {
    let b = block(src, cell.table)?;
    let line = b.line(cell.row).filter(|_| cell.col < b.columns)?;
    let slot = slot_ranges(&src[line.clone()]).into_iter().nth(cell.col);
    Some(slot.map_or(line.end..line.end, |s| line.start + s.start..line.start + s.end))
}

/// セルを書き換える。変わらなければ None。
pub fn set_cell(src: &str, cell: Cell, value: &str) -> Option<Edit> {
    if cell_value(src, cell)?.as_str() == value.trim() {
        return None;
    }
    let b = block(src, cell.table)?;
    let line = b.line(cell.row)?.clone();
    let value = escape(value.trim());
    if let Some(s) = slot_ranges(&src[line.clone()]).into_iter().nth(cell.col) {
        let slot = line.start + s.start..line.start + s.end;
        // 前後の空白は残す。空のセルは空白だけなので、1 つずつにする。
        let raw = &src[slot.clone()];
        let (lead, pad) = match raw.trim() {
            "" => (1, 1),
            _ => (raw.len() - raw.trim_start().len(), raw.len() - raw.trim_end().len()),
        };
        let (lead, pad) = (lead.max(1), pad.max(1));
        let insert = format!("{}{value}{}", " ".repeat(lead), " ".repeat(pad));
        return Some(narrowed(src, slot, insert));
    }
    // 足りないセルを補う。
    let mut row = Row::read(&src[line.clone()]);
    row.fill(b.columns, "   ");
    row.slots[cell.col] = format!(" {value} ");
    Some(narrowed(src, line, row.write()))
}

/// 変わったところだけの置き換えにする。続けて打った文字を、まとめて取り消せる。
fn narrowed(src: &str, range: Range<usize>, insert: String) -> Edit {
    let old = &src[range.clone()];
    let same = |a: &mut dyn Iterator<Item = (char, char)>| {
        a.take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum::<usize>()
    };
    let head = same(&mut old.chars().zip(insert.chars()));
    let tail = same(&mut old[head..].chars().rev().zip(insert[head..].chars().rev()));
    let range = range.start + head..range.end - tail;
    let insert = insert[head..insert.len() - tail].to_owned();
    let caret = range.start + insert.len();
    Edit { range, insert, select: caret..caret }
}

/// 表の行や列を変える。できない操作なら None。
pub fn edit_table(src: &str, table: usize, edit: TableEdit) -> Option<Edit> {
    let b = block(src, table)?;
    let columns = b.columns;
    let known = |col: usize| (col < columns).then_some(());
    let mut rows: Vec<Row> = b.lines.iter().map(|l| Row::read(&src[l.clone()])).collect();
    let crlf = src[b.lines[0].clone()].ends_with('\r');
    for (n, row) in rows.iter_mut().enumerate() {
        row.fill(columns, if n == 1 { " --- " } else { "   " });
    }
    match edit {
        TableEdit::AddColumn(at) => {
            for (n, row) in rows.iter_mut().enumerate().filter(|_| at <= columns) {
                row.slots.insert(at, if n == 1 { " --- " } else { "   " }.to_owned());
            }
        }
        TableEdit::DeleteColumn(col) => {
            known(col)?;
            if columns == 1 {
                return Some(Edit {
                    select: b.range.start..b.range.start,
                    range: b.range,
                    insert: String::new(),
                });
            }
            rows.iter_mut().for_each(|row| drop(row.slots.remove(col)));
        }
        TableEdit::DuplicateColumn(col) => {
            known(col)?;
            rows.iter_mut().for_each(|row| row.slots.insert(col, row.slots[col].clone()));
        }
        TableEdit::MoveColumn { from, to } => {
            known(from).and(known(to)).filter(|()| from != to)?;
            for row in &mut rows {
                let slot = row.slots.remove(from);
                row.slots.insert(to, slot);
            }
        }
        TableEdit::AlignColumn(col, align) => {
            known(col)?;
            let slot = &mut rows[1].slots[col];
            let width = slot.trim().len();
            let rule = match align {
                Align::Left => format!(":{}", "-".repeat(width.max(4) - 1)),
                Align::Center => format!(":{}:", "-".repeat(width.max(5) - 2)),
                Align::Right => format!("{}:", "-".repeat(width.max(4) - 1)),
            };
            *slot = slot.replace(slot.trim(), &rule);
        }
        TableEdit::SortColumn { col, descending } => {
            known(col)?;
            let key = |row: &Row| unescape(row.slots[col].trim());
            rows[2..].sort_by(|a, b| {
                let (a, b) = (key(a), key(b));
                // 空のセルは、どちらの向きでも最後に置く。
                a.is_empty().cmp(&b.is_empty()).then_with(|| {
                    let order = natural(&a, &b);
                    if descending { order.reverse() } else { order }
                })
            });
        }
        TableEdit::AddRow(at) => {
            if at == 0 || at > b.rows() {
                return None;
            }
            let mut row = Row { lead: rows[0].lead.clone(), slots: vec![], trail: String::new() };
            row.fill(columns, "   ");
            rows.insert(at + 1, row);
        }
        TableEdit::DeleteRow(at) => {
            if at == 0 || at >= b.rows() {
                return None;
            }
            rows.remove(at + 1);
        }
        TableEdit::DuplicateRow(at) => {
            if at == 0 || at >= b.rows() {
                return None;
            }
            rows.insert(at + 1, rows[at + 1].clone());
        }
        TableEdit::MoveRow { from, to } => {
            let body = 1..b.rows();
            if from == to || !body.contains(&from) || !body.contains(&to) {
                return None;
            }
            let row = rows.remove(from + 1);
            rows.insert(to + 1, row);
        }
    }
    let mut insert = rows.iter().map(Row::write).collect::<Vec<_>>().join(if crlf { "\r\n" } else { "\n" });
    if src[b.range.clone()].ends_with('\r') {
        insert.push('\r');
    }
    Some(Edit { select: b.range.start..b.range.start, range: b.range, insert })
}

/// 1 行を、前後の空白とセルに分けたもの。
#[derive(Clone)]
struct Row {
    lead: String,
    slots: Vec<String>,
    trail: String,
}

impl Row {
    fn read(line: &str) -> Row {
        let body = line.trim();
        let lead = line.len() - line.trim_start().len();
        Row {
            lead: line[..lead].to_owned(),
            slots: slot_ranges(body).into_iter().map(|s| body[s].to_owned()).collect(),
            trail: line[lead + body.len()..].trim_end_matches('\r').to_owned(),
        }
    }
    fn fill(&mut self, columns: usize, blank: &str) {
        while self.slots.len() < columns {
            self.slots.push(blank.to_owned());
        }
    }
    fn write(&self) -> String {
        let mut out = format!("{}|", self.lead);
        for slot in &self.slots {
            out += slot;
            // 最後の `\` が、区切りを打ち消さないようにする。
            out += if slot.ends_with('\\') { " |" } else { "|" };
        }
        out + &self.trail
    }
}

fn unescape(raw: &str) -> String {
    raw.replace("\\|", "|")
}

/// セルに書ける形にする。改行は `<br>` にする。
pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut slashes = 0;
    for c in value.replace("\r\n", "\n").chars() {
        match c {
            '|' if slashes % 2 == 0 => out.push_str("\\|"),
            '\n' | '\r' => out.push_str("<br>"),
            c => out.push(c),
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
    }
    out
}

/// 数字は大きさで、ほかは大文字と小文字を区別せずに比べる。
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.trim(), b.trim());
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        let (n, m) = (digits(a), digits(b));
        let (order, step) = if n > 0 && m > 0 {
            let (p, q) = (a[..n].trim_start_matches('0'), b[..m].trim_start_matches('0'));
            (p.len().cmp(&q.len()).then_with(|| p.cmp(q)), (n, m))
        } else {
            (x.to_lowercase().cmp(y.to_lowercase()), (x.len_utf8(), y.len_utf8()))
        };
        if order != Ordering::Equal {
            return order;
        }
        (a, b) = (&a[step.0..], &b[step.1..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "上\n\n| 順 | PR |\n|---|:-:|\n| 1 | a\\|b |\n| 2 |\n\n下";

    fn applied(src: &str, e: Edit) -> String {
        let mut out = src.to_owned();
        out.replace_range(e.range, &e.insert);
        out
    }
    fn table() -> usize {
        T.find("| 順").unwrap()
    }
    fn cell(row: usize, col: usize) -> Cell {
        Cell { table: table(), row, col }
    }
    fn edited(src: &str, edit: TableEdit) -> String {
        let at = src.find('|').unwrap();
        applied(src, edit_table(src, at, edit).unwrap())
    }

    #[test]
    fn cells_are_read_and_written() {
        assert_eq!(cell_value(T, cell(1, 1)).as_deref(), Some("a|b"));
        assert_eq!(cell_value(T, cell(2, 1)).as_deref(), Some(""), "短い行");
        assert_eq!(cell_value(T, cell(3, 0)), None);
        assert_eq!(cell_value(T, cell(0, 2)), None);
        for (row, col, value, from, to) in [
            (1, 0, "10", "| 1 |", "| 10 |"),
            (1, 0, "", "| 1 |", "|  |"),
            (1, 1, "x|y\nz", "a\\|b", "x\\|y<br>z"),
            (1, 1, "a\\", "a\\|b", "a\\"),
            (2, 1, "あ", "| 2 |", "| 2 | あ |"),
        ] {
            let out = applied(T, set_cell(T, cell(row, col), value).unwrap());
            assert_eq!(out, T.replace(from, to), "{value}");
            assert_eq!(cell_value(&out, cell(row, col)).unwrap(), value.replace('\n', "<br>"));
        }
        assert_eq!(set_cell(T, cell(1, 0), "1 "), None, "後ろの空白だけなら変えない");
    }

    #[test]
    fn typing_changes_only_the_typed_characters() {
        let e = set_cell(T, cell(1, 0), "12").unwrap();
        assert_eq!((e.insert.as_str(), e.range.len()), ("2", 0));
    }

    #[test]
    fn carets_map_to_cells() {
        let at = |s: &str| T.find(s).unwrap();
        assert_eq!(cell_at(T, at("b |")), Some((cell(1, 1), 2)));
        assert_eq!(cell_at(T, at("PR")), Some((cell(0, 1), 0)));
        assert_eq!(cell_at(T, 0), None);
        let end = at("\n\n下");
        assert_eq!(cell_at(T, end), Some((cell(2, 1), 0)));
    }

    #[test]
    fn columns_change_and_the_rest_stays() {
        let src = "| a  | b |\n|----|---|\n| 1  | 2 |";
        for (edit, want) in [
            (TableEdit::AddColumn(1), "| a  |   | b |\n|----| --- |---|\n| 1  |   | 2 |"),
            (TableEdit::AddColumn(2), "| a  | b |   |\n|----|---| --- |\n| 1  | 2 |   |"),
            (TableEdit::DeleteColumn(0), "| b |\n|---|\n| 2 |"),
            (TableEdit::DuplicateColumn(1), "| a  | b | b |\n|----|---|---|\n| 1  | 2 | 2 |"),
            (TableEdit::MoveColumn { from: 0, to: 1 }, "| b | a  |\n|---|----|\n| 2 | 1  |"),
            (TableEdit::AlignColumn(0, Align::Center), "| a  | b |\n|:---:|---|\n| 1  | 2 |"),
            (TableEdit::AlignColumn(1, Align::Right), "| a  | b |\n|----|---:|\n| 1  | 2 |"),
            (TableEdit::AddRow(1), "| a  | b |\n|----|---|\n|   |   |\n| 1  | 2 |"),
            (TableEdit::AddRow(2), "| a  | b |\n|----|---|\n| 1  | 2 |\n|   |   |"),
            (TableEdit::DeleteRow(1), "| a  | b |\n|----|---|"),
        ] {
            assert_eq!(edited(src, edit), want, "{edit:?}");
        }
        for edit in [
            TableEdit::DeleteRow(0),
            TableEdit::AddRow(0),
            TableEdit::DeleteColumn(2),
            TableEdit::MoveColumn { from: 1, to: 2 },
        ] {
            assert_eq!(edit_table(src, 0, edit), None, "{edit:?}");
        }
        assert_eq!(edited("x\n\n| a |\n|---|\n| 1 |", TableEdit::DeleteColumn(0)), "x\n\n");
    }

    #[test]
    fn loose_tables_stay_tables() {
        let src = "a | b\n--- | ---\n1 | 2 | 3\n4 | ";
        let out = applied(src, edit_table(src, 0, TableEdit::MoveColumn { from: 0, to: 1 }).unwrap());
        assert_eq!(out, "| b|a |\n| ---|--- |\n| 2 |1 | 3|\n|   |4 | ");
        assert_eq!(blocks(&out)[0].rows(), 3);
        let crlf = "| a |\r\n|---|\r\n| 1 |";
        assert_eq!(edited(crlf, TableEdit::AddRow(2)), "| a |\r\n|---|\r\n| 1 |\r\n|   |");
    }

    #[test]
    fn sorts_by_number_then_text() {
        let src = "| a |\n|---|\n| 10 |\n|  |\n| 9 |\n| b |\n| A |";
        let sort = |descending| edited(src, TableEdit::SortColumn { col: 0, descending });
        assert_eq!(sort(false), "| a |\n|---|\n| 9 |\n| 10 |\n| A |\n| b |\n|  |");
        assert_eq!(sort(true), "| a |\n|---|\n| b |\n| A |\n| 10 |\n| 9 |\n|  |");
    }
}
