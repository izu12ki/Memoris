//! 罫線つきの表。セルの中の入力欄、列のつまみ、右クリックのメニュー。
//!
//! 本文（`State::edit`）が元で、入力欄にあるのは編集中のセルの写し。書いたらすぐ本文に戻す。
use super::editor::{HIGHLIGHT, found_mark, mono};
use super::state::State;
use crate::markdown::{self, Align, Cell, Style, Table, TableEdit};
use crate::store;
use rune::tok;
use rune::{
    ClipboardContent, Color, Cursor, Drag, El, FieldMenuContext, InputCause, Key, KeyEvent, Live, Phase,
    PointerPress, PopupItem, PopupMenu, Span, TextEdit, TextStyle, Tx, col, el, memo, rich, row, text_input,
};
use std::ops::Range;

pub struct Tables {
    /// 編集中のセル。
    pub cell: Option<Cell>,
    pub edit: TextEdit,
    /// 本文に戻し終えた文字。
    seen: String,
    /// 選んだ列か行と、その表の始まり。
    picked: Option<(usize, Line)>,
    drag: Option<Moving>,
    /// 行をつかんでいる間の、表の画面での位置。0 番目は表全体、ほかはその行のすぐ上の罫線。
    edges: Vec<Live<[f32; 4]>>,
    /// マウスの下のセル（表の番号、行、列）と、その中の位置。
    hover: Option<((usize, usize, usize), usize)>,
    /// キャレットが動く前の位置と向き。動いた後に、表に入ったかを確かめる。
    moved: Option<(usize, Move)>,
    /// マウスで選んでいる間。
    by_mouse: Option<Move>,
    /// 本文の最後にある表や画像の、下端。
    pub(super) bottom: f32,
}

/// 本文のキャレットを動かしたもの。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Move {
    Up,
    Down,
    Left,
    Right,
    /// 行や本文の端への移動と、選びながらの移動。
    Jump,
    /// `below` は、本文の最後の表や画像より下を押した。
    Mouse {
        below: bool,
    },
    Undo,
}

/// 表の列か行。見出しの行は 0。
#[derive(Debug, Clone, Copy, PartialEq, Hash)]
enum Line {
    Column(usize),
    Row(usize),
}

/// ドラッグで動かしている列か行。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Moving {
    table: usize,
    from: Line,
    /// 放したときに入る場所。
    to: usize,
    /// つまみを元の場所からずらす長さ。
    by: f32,
}

impl Moving {
    /// 差し込む境目。放しても変わらなければ None。
    fn gap(self) -> Option<Line> {
        let gap = |from: usize| (self.to != from).then_some(self.to + usize::from(self.to > from));
        match self.from {
            Line::Column(from) => gap(from).map(Line::Column),
            Line::Row(from) => gap(from).map(Line::Row),
        }
    }
}

/// 文を隠して、罫線や絵で見せているところ。`row` は表の最後の行。画像なら None。
struct Block {
    start: usize,
    end: usize,
    row: Option<usize>,
}

enum Goal {
    Stay,
    Caret(usize),
    Cell(Cell, usize),
    /// この位置から始まる表の、下の行。
    Below(usize),
}

impl Default for Tables {
    fn default() -> Self {
        Tables {
            cell: None,
            edit: TextEdit::new(""),
            seen: String::new(),
            picked: None,
            drag: None,
            edges: vec![],
            hover: None,
            moved: None,
            by_mouse: None,
            bottom: 0.0,
        }
    }
}

impl Tables {
    pub(super) fn unpick(&mut self) {
        self.picked = None;
        self.drag = None;
    }
}

impl State {
    /// 本文かセルで、変換しているか。
    pub(super) fn is_composing(&self) -> bool {
        self.edit.is_composing() || self.tables.edit.is_composing()
    }

    /// 変換中の文字を確定し、セルの文字を本文に戻す。
    pub(super) fn finish_typing(&mut self) {
        self.edit.finish_composition();
        self.tables.edit.finish_composition();
        self.sync_cell();
    }

    /// セルに書いた文字を、本文に戻す。
    pub(super) fn sync_cell(&mut self) {
        let Some(cell) = self.tables.cell.filter(|_| self.tables.edit.text != self.tables.seen) else {
            return;
        };
        self.tables.seen.clone_from(&self.tables.edit.text);
        let Some(e) = markdown::set_cell(&self.edit.text, cell, &self.tables.edit.text) else { return };
        let (anchor, focus) = (self.edit.anchor, self.edit.focus);
        let (end, old) = (e.range.end, self.edit.text.len());
        self.edit.set_selection(e.range.start, e.range.end);
        self.edit.insert(&e.insert);
        if self.edit.focused {
            // もう本文を押した後なら、そのキャレットを残す。
            let new = self.edit.text.len();
            let shift = |at: usize| if at >= end { at + new - old } else { at };
            self.edit.set_selection(shift(anchor), shift(focus));
        }
        self.touched();
    }

    /// セルに入る。`caret` は `cell_value` の文字での位置。
    pub(super) fn enter_cell(&mut self, cell: Cell, caret: usize) -> bool {
        self.finish_typing();
        let Some(value) = markdown::cell_value(&self.edit.text, cell) else { return false };
        if let Some(source) = markdown::cell_source(&self.edit.text, cell) {
            self.edit.set_caret(source.start);
        }
        self.tables.edit = TextEdit::new(value.clone());
        self.tables.edit.set_caret(caret.min(value.len()));
        self.tables.seen = value;
        self.tables.cell = Some(cell);
        self.tables.moved = None;
        self.focus_editor();
        self.stirred();
        true
    }

    /// 表の外に出る。
    pub(super) fn leave_table(&mut self) {
        self.finish_typing();
        self.tables.cell = None;
        self.tables.unpick();
    }

    /// 表の外の `at` に移る。
    pub fn step_out(&mut self, at: usize) {
        self.leave_table();
        self.edit.set_caret(at);
        self.focus_editor();
        self.stirred();
    }

    /// 本文より下の余白を押した。本文の最後に移る。表で終わっていれば、その下に出る。
    pub(super) fn press_below(&mut self) {
        self.finish_typing();
        match last_table(&self.edit.text) {
            Some(table) => self.step_after(table),
            None => self.step_out(self.edit.text.len()),
        }
    }

    /// キャレットが表の中にあれば、そのセルに入る。
    pub fn enter_table_at_caret(&mut self) {
        let at = self.edit.focus;
        if self.edit.anchor == at
            && let Some((cell, caret)) = markdown::cell_at(&self.edit.text, at)
        {
            self.enter_cell(cell, caret);
        }
    }

    /// 本文の `at` に、`by` の長さの文字を足した。その後ろを指す位置をずらす。
    pub(super) fn shift_tables(&mut self, at: usize, by: usize) {
        if let Some(cell) = &mut self.tables.cell {
            if cell.table >= at {
                cell.table += by;
            }
        } else if let Some((from, _)) = &mut self.tables.moved
            && *from >= at
        {
            *from += by;
        }
    }

    /// 本文が `old` から入れ替わった後、同じセルに戻る。なくなっていれば、表の外に出る。
    pub(super) fn reload_cell(&mut self, old: &str) {
        let Some(cell) = self.tables.cell.take() else { return };
        let (caret, focused) = (self.tables.edit.focus, self.tables.edit.focused);
        // 上に行が増えると、表の始まりも、表の中の何行目かも変わる。
        let row = markdown::cell_source(old, Cell { col: 0, ..cell }).map(|source| source.start);
        let found =
            row.and_then(|at| markdown::cell_at(&self.edit.text, store::follow(old, &self.edit.text, at)));
        if found.is_some_and(|(found, _)| self.enter_cell(Cell { col: cell.col, ..found }, caret)) {
            self.tables.edit.focused = focused;
        } else {
            self.edit.focused = focused;
        }
    }

    /// 本文でのキーやクリックの前に、位置を覚える。
    pub(super) fn caret_will_move(&mut self, by: Move) {
        self.tables.moved = Some((self.edit.focus, by));
    }

    /// マウスでの選択が始まる。続けて動かす間も、`selection_moved` で追う。
    pub(super) fn pressed(&mut self, y: f32) {
        let by = Move::Mouse { below: y > self.tables.bottom };
        self.tables.by_mouse = Some(by);
        self.caret_will_move(by);
    }

    pub(super) fn selection_moved(&mut self) {
        if let (Some(by), None) = (self.tables.by_mouse, self.tables.moved) {
            // 今の位置はもう動いた後なので、元の位置は選択の始まりにする。
            self.tables.moved = Some((self.edit.anchor, by));
        }
        self.stirred();
    }

    pub(super) fn key_pressed(&mut self) {
        self.tables.by_mouse = None;
    }

    /// 描く前に呼ばれる。フォーカスとキャレットの動きに合わせて、セルに出入りする。
    pub(super) fn follow_caret(&mut self) -> bool {
        self.sync_cell();
        if self.tables.cell.is_some() && self.edit.focused {
            self.leave_table();
        }
        let Some((from, by)) = self.tables.moved.take() else { return false };
        if let Some(cell) = self.tables.cell {
            return self.leave_row(cell, from, by);
        }
        if !self.edit.focused || self.edit.is_composing() {
            return false;
        }
        let (at, picking) = (self.edit.focus, self.edit.anchor != self.edit.focus);
        match self.resolve(from, at, by, picking) {
            Goal::Stay => false,
            Goal::Caret(to) => {
                let anchor = if picking { self.edit.anchor } else { to };
                self.edit.set_selection(anchor, to);
                to != at
            }
            Goal::Cell(cell, caret) => self.enter_cell(cell, caret),
            Goal::Below(table) => {
                self.step_after(table);
                true
            }
        }
    }

    /// `from` から `at` に動いたキャレットを、見えている場所に合わせる。
    ///
    /// 表と、画像だけの行は、前の行の改行から隠れている。前の行末とその終わりは同じ場所に見え、
    /// 入力欄は終わりのほうにキャレットを置くので、そのまま書くと表の中に入ってしまう。
    fn resolve(&self, from: usize, at: usize, by: Move, picking: bool) -> Goal {
        let text = &self.edit.text;
        let inside = |at| match markdown::cell_at(text, at) {
            Some((cell, caret)) if !picking => Goal::Cell(cell, caret),
            _ => Goal::Stay,
        };
        if by == Move::Undo {
            return inside(at);
        }
        // 本文の最後の表より下を押した。今その表の中にいても、外に出る。
        if by == (Move::Mouse { below: true })
            && !picking
            && let Some(table) = last_table(text)
        {
            return Goal::Below(table);
        }
        let blocks = self.hidden_blocks(from);
        let enter = |b: &Block, down: bool| match b {
            _ if picking => Goal::Stay,
            Block { row: Some(row), .. } => {
                Goal::Cell(Cell { table: b.start, row: if down { 0 } else { *row }, col: 0 }, 0)
            }
            _ => Goal::Caret(if down { b.start } else { b.end }),
        };
        let line_end = |at: usize| text[at..].find('\n').map_or(text.len(), |n| at + n);
        let (up, down) = (matches!(by, Move::Up | Move::Left), matches!(by, Move::Down | Move::Right));
        // 端で動かなかったときは、隣の行を見る。
        let to = match at == from {
            true if down && line_end(from) < text.len() => line_end(from) + 1,
            true if up => text[..from].rfind('\n').unwrap_or(from),
            _ => at,
        };
        let Some(last) = blocks.iter().rposition(|b| b.start <= to && to <= b.end) else {
            // 隠れたところを飛び越したら、手前で止まる。
            let (low, high) = (from.min(to), from.max(to));
            let mut between = blocks
                .iter()
                .filter(|b| low < b.start && b.end < high || b.start == 0 && low == 0 && b.end < high);
            return match between.next() {
                Some(first) if down => enter(first, true),
                Some(first) if up => enter(between.next_back().unwrap_or(first), false),
                _ => inside(at),
            };
        };
        // 続けて隠れているものの、最初まで戻る。
        let mut first = last;
        while first > 0 && blocks[first - 1].end + 1 == blocks[first].start {
            first -= 1;
        }
        let Some(above) = blocks[first].start.checked_sub(1) else {
            return if up || by == (Move::Mouse { below: true }) {
                enter(&blocks[last], false)
            } else {
                enter(&blocks[first], true)
            };
        };
        let beside = from <= above && line_end(from) == above;
        let at_end = blocks[last].end == text.len();
        match by {
            _ if from > blocks[last].end && up => enter(&blocks[last], false),
            Move::Down if beside => enter(&blocks[first], true),
            Move::Right if from == above => enter(&blocks[first], true),
            Move::Mouse { below: true } if at_end => enter(&blocks[last], false),
            Move::Jump if at_end && !beside => enter(&blocks[last], false),
            // Shift で選びながら進んだときは、隠れたところも含める。
            Move::Jump if picking && from == above => Goal::Stay,
            _ => Goal::Caret(above),
        }
    }

    /// 罫線や絵にして、文を隠しているところ。`from` のあるところは、文が見えていたので除く。
    fn hidden_blocks(&self, from: usize) -> Vec<Block> {
        let styled = markdown::style(&self.edit.text, usize::MAX..usize::MAX);
        let tables = styled.tables.iter().map(|t| Block {
            start: t.range.start,
            end: t.range.end,
            row: Some(t.rows.len() - 1),
        });
        let images = styled.embeds.iter().filter(|e| e.alone && self.image_file(e).is_some());
        let images = images.map(|e| Block { start: e.line.start, end: e.line.end, row: None });
        let mut blocks: Vec<_> =
            tables.chain(images).filter(|b| !(b.start..=b.end).contains(&from)).collect();
        blocks.sort_by_key(|b| b.start);
        blocks.dedup_by_key(|b| b.start);
        blocks
    }

    /// ↑ や ↓ でセルの中の行を動けなかったら、上や下のセルに移る。
    fn leave_row(&mut self, cell: Cell, from: usize, by: Move) -> bool {
        let edit = &self.tables.edit;
        let at = edit.focus;
        let stuck = match by {
            Move::Up => at == from || at == 0,
            Move::Down => at == from || at == edit.text.len(),
            _ => false,
        };
        if !stuck || edit.anchor != at || edit.is_composing() {
            return false;
        }
        match by {
            Move::Up if cell.row == 0 => self.step_before(cell),
            Move::Up => {
                self.enter_cell(Cell { row: cell.row - 1, ..cell }, from);
            }
            _ => {
                if !self.enter_cell(Cell { row: cell.row + 1, ..cell }, from) {
                    self.step_after(cell.table);
                }
            }
        }
        true
    }

    /// 表の上の行に出る。表が本文の先頭にあれば、行を足す。
    fn step_before(&mut self, cell: Cell) {
        self.finish_typing();
        if cell.table == 0 {
            self.apply(markdown::Edit { range: 0..0, insert: "\n".into(), select: 0..0 });
        }
        self.step_out(cell.table.saturating_sub(1));
    }

    /// 表の下の行に出る。表が本文の最後にあれば、行を足す。
    pub(super) fn step_after(&mut self, table: usize) {
        self.finish_typing();
        let text = &self.edit.text;
        let Some(end) = table_end(text, table) else { return };
        if end == text.len() {
            self.apply(markdown::Edit { range: end..end, insert: "\n\n".into(), select: end..end });
            return self.step_out(end + 2);
        }
        self.step_out(end + 1);
    }

    /// セルの入力欄のキー。true なら、入力欄には渡さない。
    pub(super) fn cell_key(&mut self, ev: &KeyEvent) -> bool {
        let Some(cell) = self.tables.cell.filter(|_| !self.is_composing()) else { return false };
        let edit = &self.tables.edit;
        let (caret, end, empty) = (edit.focus, edit.text.len(), edit.anchor == edit.focus);
        if ev.is_command('z') {
            self.sync_cell();
            if ev.mods.shift {
                self.edit.redo()
            } else {
                self.edit.undo()
            }
            self.touched();
            self.tables.cell = None;
            self.focus_editor();
            self.enter_table_at_caret();
            return true;
        }
        if ev.is_command('a') && !ev.mods.shift && edit.range() == (0, end) {
            // もう全部選んでいる。本文に広げる。
            self.step_out(cell.table);
            if !self.select_body() {
                self.edit.set_selection(0, self.edit.text.len());
            }
            return true;
        }
        if let Some(e) = self.paired(&self.tables.edit, ev, false) {
            super::editor::replace(&mut self.tables.edit, e);
            self.sync_cell();
            return true;
        }
        if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
            return ev.key == Key::Enter;
        }
        match ev.key {
            Key::Enter if ev.mods.shift => {
                self.tables.edit.insert("<br>");
                self.sync_cell();
            }
            Key::Enter => {
                let below = Cell { row: cell.row + 1, ..cell };
                if !self.enter_cell(below, usize::MAX) {
                    self.change_table(below, TableEdit::AddRow(below.row));
                }
            }
            Key::Tab if ev.mods.shift => {
                self.step_left(cell);
            }
            Key::Tab => {
                if !self.step_right(cell, usize::MAX) {
                    let below = Cell { row: cell.row + 1, col: 0, ..cell };
                    self.change_table(below, TableEdit::AddRow(below.row));
                }
            }
            _ if ev.mods.shift => return false,
            Key::Left if empty && caret == 0 => {
                if !self.step_left(cell) {
                    self.step_before(cell);
                }
            }
            Key::Right if empty && caret == end => {
                if !self.step_right(cell, 0) {
                    self.step_after(cell.table);
                }
            }
            Key::Up | Key::Down => {
                self.tables.moved = Some((caret, if ev.key == Key::Up { Move::Up } else { Move::Down }));
                return false;
            }
            _ => return false,
        }
        true
    }

    fn step_left(&mut self, cell: Cell) -> bool {
        if cell.col > 0 {
            return self.enter_cell(Cell { col: cell.col - 1, ..cell }, usize::MAX);
        }
        let last = self.columns(cell.table).saturating_sub(1);
        cell.row > 0 && self.enter_cell(Cell { row: cell.row - 1, col: last, ..cell }, usize::MAX)
    }

    fn step_right(&mut self, cell: Cell, caret: usize) -> bool {
        self.enter_cell(Cell { col: cell.col + 1, ..cell }, caret)
            || self.enter_cell(Cell { row: cell.row + 1, col: 0, ..cell }, caret)
    }

    fn columns(&self, table: usize) -> usize {
        let there =
            |col: &usize| markdown::cell_source(&self.edit.text, Cell { table, row: 0, col: *col }).is_some();
        (0..).take_while(there).count()
    }

    /// 行や列を変えて、`next` のセルに入る。なければ、その左か上に入る。
    pub(super) fn change_table(&mut self, next: Cell, edit: TableEdit) {
        self.finish_typing();
        let Some(e) = markdown::edit_table(&self.edit.text, next.table, edit) else { return };
        self.apply(e);
        let left = Cell { col: next.col.saturating_sub(1), ..next };
        let above = Cell { row: next.row.saturating_sub(1), ..next };
        if !(self.enter_cell(next, usize::MAX)
            || self.enter_cell(left, usize::MAX)
            || self.enter_cell(above, usize::MAX))
        {
            self.step_out(next.table);
        }
    }

    /// 列を選ぶ。続けて Backspace を押すと消える。
    fn pick_column(&mut self, table: usize, col: usize) {
        if self.enter_cell(Cell { table, row: 0, col }, usize::MAX) {
            self.tables.picked = Some((table, Line::Column(col)));
        }
    }

    /// 行を選ぶ。続けて Backspace を押すと消える。
    fn pick_row(&mut self, table: usize, row: usize) {
        if self.enter_cell(Cell { table, row, col: 0 }, usize::MAX) {
            self.tables.picked = Some((table, Line::Row(row)));
        }
    }

    /// 列や行を選んでいるときのキー。true なら、ほかには渡さない。
    pub(super) fn picked_key(&mut self, ev: &KeyEvent) -> bool {
        let Some((table, line)) = self.tables.picked.take() else { return false };
        match ev.key {
            Key::Backspace | Key::Delete => {
                match line {
                    Line::Column(col) => {
                        self.change_table(Cell { table, row: 0, col }, TableEdit::DeleteColumn(col));
                    }
                    Line::Row(row) => {
                        self.change_table(Cell { table, row, col: 0 }, TableEdit::DeleteRow(row));
                    }
                }
                true
            }
            Key::Escape => true,
            _ => false,
        }
    }

    fn drag_column(&mut self, table: usize, col: usize, columns: usize, drag: &Drag) {
        if drag.phase == Phase::Down {
            return self.pick_column(table, col);
        }
        // 動かしている間に選ぶのをやめていたら、入れ替えない。
        let Some((_, Line::Column(_))) = self.tables.picked else { return self.tables.drag = None };
        // 列の幅はどれも同じで、間に 1 の罫線がある。
        let step = drag.w + 1.0;
        let last = columns.saturating_sub(1) as f32;
        let to = (col as f32 + drag.x / step).floor().clamp(0.0, last) as usize;
        let by = (drag.x - drag.start_x).clamp(-(col as f32) * step, (last - col as f32) * step);
        self.drag_line(Moving { table, from: Line::Column(col), to, by }, drag.dx, drag);
    }

    /// 動かせる行のつまみを押している間か。
    pub(super) fn holds_row(&self) -> bool {
        !self.tables.edges.is_empty()
    }

    fn drag_row(&mut self, (n, row): (usize, usize), drag: &Drag) {
        if drag.phase == Phase::Down {
            let Some((cell, _)) = self.cell_in((n, row, 0)) else { return };
            // 見出しは動かせない。
            let rows = self.styled().tables.get(n).filter(|_| row > 0).map_or(0, |t| t.rows.len());
            self.tables.edges = (0..rows).map(|_| Live::new([0.0; 4])).collect();
            return self.pick_row(cell.table, row);
        }
        let edges: Vec<_> = self.tables.edges.iter().map(Live::get).collect();
        if drag.phase == Phase::Up {
            self.tables.edges.clear();
        }
        // 動かしている間に選ぶのをやめていたら、入れ替えない。
        let Some((table, Line::Row(_))) = self.tables.picked else { return self.tables.drag = None };
        let (Some(all), Some(first)) = (edges.first(), edges.get(1)) else { return };
        // まだ描いていなければ、位置がわからない。
        if all[3] == 0.0 {
            return;
        }
        let y = drag.window_point()[1];
        let to = edges[1..].iter().filter(|e| e[1] <= y).count().max(1);
        let top = y - drag.y;
        let (up, down) = (first[1] + 1.0 - top, all[1] + all[3] - top - drag.h);
        let by = (drag.y - drag.start_y).clamp(up.min(0.0), down.max(0.0));
        self.drag_line(Moving { table, from: Line::Row(row), to, by }, drag.dy, drag);
    }

    /// `far` は、つかんでから動いた長さ。少しだけなら、押しただけとみなす。
    fn drag_line(&mut self, moving: Moving, far: f32, drag: &Drag) {
        if drag.phase == Phase::Move {
            if far.abs() > 4.0 || self.tables.drag.is_some() {
                self.tables.drag = Some(moving);
            }
            return;
        }
        if self.tables.drag.take().is_none() || drag.cancelled || moving.gap().is_none() {
            return;
        }
        let Moving { table, from, to, .. } = moving;
        let picked = match from {
            Line::Column(from) => {
                self.change_table(Cell { table, row: 0, col: to }, TableEdit::MoveColumn { from, to });
                Line::Column(to)
            }
            Line::Row(from) => {
                self.change_table(Cell { table, row: to, col: 0 }, TableEdit::MoveRow { from, to });
                Line::Row(to)
            }
        };
        self.tables.picked = Some((table, picked));
    }

    fn paste_in_cell(&mut self, content: &ClipboardContent) -> bool {
        let text = self.paste_image(content).unwrap_or_else(|| {
            let rich = markdown::paste_text(content.text(), content.html(), false);
            // 表や段落は、セルの中には書けない。
            if rich.trim().contains('\n') { content.text().to_owned() } else { rich }
        });
        self.insert_in_cell(&text);
        true
    }

    pub(super) fn insert_in_cell(&mut self, text: &str) {
        let text = text.trim().replace("\r\n", "\n").replace('\n', "<br>");
        self.tables.edit.finish_composition();
        self.tables.edit.undo_group(|edit| edit.insert(&text));
        self.sync_cell();
    }

    /// 表のメニューの項目を足す。
    fn table_menu(&self, menu: PopupMenu, cell: Cell) -> PopupMenu {
        let w = self.words();
        let (columns, body) = (self.columns(cell.table), cell.row > 0);
        let item = |id: &str, title: &str| PopupItem::new(format!("table-{id}"), title);
        menu.item(item("sort-up", w.sort_up))
            .item(item("sort-down", w.sort_down))
            .separator()
            .item(item("add-left", w.add_left))
            .item(item("add-right", w.add_right))
            .separator()
            .item(item("move-left", w.move_left).enabled(cell.col > 0))
            .item(item("move-right", w.move_right).enabled(cell.col + 1 < columns))
            .separator()
            .item(item("align-left", w.align_left))
            .item(item("align-center", w.align_center))
            .item(item("align-right", w.align_right))
            .separator()
            .item(item("duplicate", w.duplicate_column))
            .item(item("delete", w.delete_column))
            .separator()
            .item(item("row-above", w.add_above).enabled(body))
            .item(item("row-below", w.add_below))
            .item(item("row-delete", w.delete_row).enabled(body))
    }

    /// 行のメニュー。見出しは、下に足すことだけできる。
    fn row_menu(&self, cell: Cell) -> PopupMenu {
        let w = self.words();
        let body = cell.row > 0;
        let below = Cell { row: cell.row + 1, ..cell };
        let last = markdown::cell_source(&self.edit.text, below).is_none();
        let item = |id: &str, title: &str| PopupItem::new(format!("table-row-{id}"), title);
        PopupMenu::new()
            .item(item("above", w.add_above).enabled(body))
            .item(item("below", w.add_below))
            .separator()
            .item(item("up", w.move_up).enabled(cell.row > 1))
            .item(item("down", w.move_down).enabled(body && !last))
            .separator()
            .item(item("duplicate", w.duplicate_row).enabled(body))
            .item(item("delete", w.delete_row).enabled(body))
    }

    /// `swaps` は、メニューを作ったときの `State::swaps`。その後で本文が入れ替わっていれば、何もしない。
    fn table_menu_picked(&mut self, cell: Cell, swaps: u64, id: &str) {
        if swaps != self.swaps {
            return;
        }
        let Cell { row, col, .. } = cell;
        let at = |row, col| Cell { row, col, ..cell };
        let (next, edit) = match id.strip_prefix("table-").unwrap_or_default() {
            "sort-up" => (cell, TableEdit::SortColumn { col, descending: false }),
            "sort-down" => (cell, TableEdit::SortColumn { col, descending: true }),
            "add-left" => (cell, TableEdit::AddColumn(col)),
            "add-right" => (at(row, col + 1), TableEdit::AddColumn(col + 1)),
            "move-left" if col > 0 => (at(row, col - 1), TableEdit::MoveColumn { from: col, to: col - 1 }),
            "move-right" => (at(row, col + 1), TableEdit::MoveColumn { from: col, to: col + 1 }),
            "align-left" => (cell, TableEdit::AlignColumn(col, Align::Left)),
            "align-center" => (cell, TableEdit::AlignColumn(col, Align::Center)),
            "align-right" => (cell, TableEdit::AlignColumn(col, Align::Right)),
            "duplicate" => (at(row, col + 1), TableEdit::DuplicateColumn(col)),
            "delete" => (cell, TableEdit::DeleteColumn(col)),
            "row-above" => (cell, TableEdit::AddRow(row)),
            "row-below" => (at(row + 1, col), TableEdit::AddRow(row + 1)),
            "row-up" if row > 1 => (at(row - 1, col), TableEdit::MoveRow { from: row, to: row - 1 }),
            "row-down" => (at(row + 1, col), TableEdit::MoveRow { from: row, to: row + 1 }),
            "row-duplicate" => (at(row + 1, col), TableEdit::DuplicateRow(row)),
            "row-delete" => (cell, TableEdit::DeleteRow(row)),
            _ => return,
        };
        self.change_table(next, edit);
    }

    fn open_table_menu(&mut self, menu: PopupMenu, cell: Cell, press: PointerPress, tx: &mut Tx) {
        let swaps = self.swaps;
        tx.popup_menu(menu, press, move |s: &mut State, id, _| {
            if let Some(id) = id {
                s.table_menu_picked(cell, swaps, id);
            }
        });
    }
}

/// 本文が表で終わっていれば、その表の始まり。
pub(super) fn last_table(text: &str) -> Option<usize> {
    let styled = markdown::style(text, usize::MAX..usize::MAX);
    styled.tables.last().filter(|t| t.range.end == text.len()).map(|t| t.range.start)
}

/// 表の最後の行の終わり。
fn table_end(text: &str, table: usize) -> Option<usize> {
    let styled = markdown::style(text, usize::MAX..usize::MAX);
    styled.tables.iter().find(|t| t.range.start == table).map(|t| t.range.end)
}

/// つまみの太さ。
const GRIP: f32 = 13.0;
/// 本文の左の、行のつまみを出すところ。入力欄の左の余白にもなる。
pub(super) const GUTTER: f32 = GRIP + 1.0;

/// 罫線つきの表。`marks` は、本文で見つかったところ。前から並んでいる。
///
/// 何百行もある表を 1 文字ごとに作り直すと遅いので、表も行も、変わるまで前のものを使う。
/// 作るときに見たものは、どれも `memo` の版に入れる。入れ忘れると、古い表示や動きが残る。
pub(super) fn grid(
    s: &State,
    table: &Table,
    n: usize,
    marks: &[(Range<usize>, bool)],
    body: TextStyle,
    dark: bool,
) -> El {
    let start = table.range.start;
    let found = within(marks, &table.range);
    let build = || draw_grid(s, table, n, found, body, dark);
    if s.tables.cell.is_some_and(|c| c.table == start) {
        return build();
    }
    let (from, to) = s.edit.range();
    let selected = s.tables.cell.is_none() && from < to && from <= start && table.range.end <= to;
    let picked = s.tables.picked.filter(|p| p.0 == start);
    let moving = s.tables.drag.filter(|d| d.table == start);
    let last = table.range.end == s.edit.text.len();
    let version = (
        (&s.edit.text[table.range.clone()], start, last),
        (selected, picked, moving.map(|m| (m.from, m.to, m.by.to_bits())), found),
        (body, dark, s.accent(dark)),
    );
    memo(format!("table-{n}"), version, build)
}

/// `marks` のうち、`range` の中から始まるもの。
fn within<'a>(marks: &'a [(Range<usize>, bool)], range: &Range<usize>) -> &'a [(Range<usize>, bool)] {
    let from = marks.partition_point(|(r, _)| r.start < range.start);
    let to = marks.partition_point(|(r, _)| r.start < range.end);
    &marks[from..to.max(from)]
}

fn draw_grid(
    s: &State,
    table: &Table,
    n: usize,
    found: &[(Range<usize>, bool)],
    body: TextStyle,
    dark: bool,
) -> El {
    let (t, accent) = (tok::theme(dark), s.accent(dark));
    let text = &s.edit.text;
    let line = t.text.alpha(0.15);
    let start = table.range.start;
    let columns = table.aligns.len();
    let picked = s.tables.picked.filter(|p| p.0 == start).map(|p| p.1);
    let column = |x| picked == Some(Line::Column(x));
    let moving = s.tables.drag.filter(|d| d.table == start);
    let gap = moving.and_then(Moving::gap);
    // 行をつかんでいる間は、行の境目の位置を書き留める。
    let edges = if matches!(picked, Some(Line::Row(_))) { &s.tables.edges[..] } else { &[] };
    let (from, to) = s.edit.range();
    let selected = s.tables.cell.is_none() && from < to && from <= start && table.range.end <= to;

    let mut grips = row().w_full().h(GRIP);
    for x in 0..columns {
        if x > 0 {
            grips = grips.child(el().w(1.0));
        }
        let by = moving.filter(|m| m.from == Line::Column(x)).map(|m| m.by);
        grips = grips.child(grip(start, x, columns, n, (column(x), by), (t, accent)));
    }
    let mut rows = col().w_full().border(1.0, line).radius(6.0);
    if selected {
        rows = rows.fill(accent.alpha(0.18));
    }
    if let Some(edge) = edges.first() {
        rows = rows.drawn_rect_into(edge);
    }
    for (y, cells) in table.rows.iter().enumerate() {
        if y > 0 {
            let mut rule = col().w_full().h(1.0).fill(line);
            if let Some(edge) = edges.get(y) {
                rule = rule.drawn_rect_into(edge);
            }
            if gap == Some(Line::Row(y)) {
                rule = rule.child(drop_line(accent).pin(Some(0.0), Some(-1.0), Some(0.0), Some(-1.0)));
            }
            rows = rows.child(rule);
        }
        let (Some(first), Some(end)) = (cells.first(), cells.last()) else { continue };
        let range = first.start..end.end;
        // 上で文字を打つと位置がずれる。それだけで全部の行を作り直さないよう、行の始まりから数える。
        let from = range.start;
        let shift = |r: &Range<usize>| r.start - from..r.end - from;
        let cells: Vec<_> = cells.iter().map(shift).collect();
        let found = within(found, &(from..range.end + 1));
        let found: Vec<_> = found.iter().map(|(r, current)| (shift(r), *current)).collect();
        let source = &text[range];
        let build = || draw_row(s, table, (n, y), source, &cells, &found, body, dark);
        rows = rows.child(if s.tables.cell.is_some_and(|c| c.table == start && c.row == y) {
            build()
        } else {
            let picked = picked.filter(|p| matches!(p, Line::Column(_)) || *p == Line::Row(y));
            let by = moving.filter(|m| m.from == Line::Row(y)).map(|m| m.by.to_bits());
            let version = (source, &cells, &table.aligns, picked, by, &found, (body, dark, accent));
            memo(format!("row-{n}-{y}"), version, build)
        });
    }
    match gap {
        Some(Line::Column(x)) => {
            // 列の間の罫線の上に、表の上から下まで引く。
            let at = x as f32 / columns as f32;
            let line = drop_line(accent).w(3.0).offset(if x == 0 { -1.0 } else { -2.0 }, 0.0);
            rows = rows.child(line.pin_frac(Some(at), Some(0.0), None, Some(0.0)));
        }
        Some(Line::Row(y)) if y == table.rows.len() => {
            rows = rows.child(drop_line(accent).h(3.0).pin(Some(0.0), None, Some(0.0), Some(-1.0)));
        }
        _ => {}
    }
    let last = table.range.end == text.len();
    col()
        .key(format!("table-{n}"))
        .on_layout(move |s: &mut State, r| {
            if last {
                s.tables.bottom = r[1] + r[3];
            }
        })
        .w_full()
        .pb(4.0)
        .hover_group()
        .child(grips)
        .child(rows)
}

/// `n` 番目の表の `y` 行目。`cells` と `found` は、`source` での範囲。
///
/// 本文での位置は、変わっても作り直さないので、押したときなどの動きでは使わない。
#[allow(clippy::too_many_arguments)]
fn draw_row(
    s: &State,
    table: &Table,
    (n, y): (usize, usize),
    source: &str,
    cells: &[Range<usize>],
    found: &[(Range<usize>, bool)],
    body: TextStyle,
    dark: bool,
) -> El {
    let (t, accent) = (tok::theme(dark), s.accent(dark));
    let start = table.range.start;
    let picked = s.tables.picked.filter(|p| p.0 == start).map(|p| p.1);
    let moving = s.tables.drag.filter(|d| d.table == start && d.from == Line::Row(y));
    let lit = picked == Some(Line::Row(y));
    // つまみは、表の左の余白に出す。そこにマウスを移しても消えないよう、行と同じ組にする。
    let group = format!("row-{n}-{y}");
    let grip = row_grip(y, n, (lit, moving.map(|m| m.by)), (t, accent));
    let gutter = row().w(GUTTER).grow(1.0).offset(-GUTTER, 0.0).child(grip);
    let gutter = gutter.hover_group_shared(group.as_str());
    // `memo` の名前と同じキー。編集中だけ `memo` を通らなくても、同じ行のままにする。
    let mut r = row().key(group.clone()).w_full().hover_group_shared(group.as_str());
    r = r.child(col().w(0.0).self_stretch().child(gutter));
    for (x, range) in cells.iter().enumerate() {
        if x > 0 {
            r = r.child(el().w(1.0).self_stretch().fill(t.text.alpha(0.15)));
        }
        let align = match table.aligns[x] {
            Align::Left => rune::Align::Start,
            Align::Center => rune::Align::Center,
            Align::Right => rune::Align::End,
        };
        let cell = Cell { table: start, row: y, col: x };
        let active = s.tables.cell == Some(cell);
        let content = if active {
            cell_input(s, cell, body, dark)
        } else {
            let from = range.start;
            let inside = found.iter().filter(|(r, _)| from <= r.start && r.end <= range.end);
            let inside =
                inside.map(|(r, current)| found_mark(r.start - from..r.end - from, *current, accent));
            cell_text(&source[range.clone()], y == 0, body, (t, accent))
                .text_highlights(inside)
                .on_hover_offset(move |s: &mut State, at, _| s.tables.hover = at.map(|at| ((n, y, x), at)))
        };
        let mut area = col()
            .key(format!("cell-{n}-{y}-{x}"))
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .px(10.0)
            .py(4.0)
            // 入力欄との入れ替わりを、フェードさせない。大きな表では、消える途中の要素があると描画も遅い。
            .instant_changes()
            .child(content.w_full().align(align));
        if picked == Some(Line::Column(x)) || lit {
            area = area.fill(accent.alpha(0.1));
        }
        // 選んだ列や行は、1 つの色で見せる。
        if active && picked.is_none() {
            area = area.fill(t.text.alpha(0.06));
        }
        r = r.child(area.on_press(move |s: &mut State| s.press_cell((n, y, x))).on_secondary_press(
            move |s: &mut State, press: PointerPress, tx: &mut Tx| {
                let Some((cell, _)) = s.cell_in((n, y, x)) else { return };
                s.enter_cell(cell, usize::MAX);
                s.open_table_menu(s.table_menu(PopupMenu::new(), cell), cell, press, tx);
            },
        ));
    }
    r
}

impl State {
    /// 画面の `n` 番目の表の、`y` 行 `x` 列のセルと、本文での範囲。
    fn cell_in(&self, (n, y, x): (usize, usize, usize)) -> Option<(Cell, Range<usize>)> {
        let table = self.styled().tables.into_iter().nth(n)?;
        let source = table.rows.get(y)?.get(x)?.clone();
        Some((Cell { table: table.range.start, row: y, col: x }, source))
    }

    /// 押した文字のところにキャレットを置く。文字がなければ、セルの最後に置く。
    fn press_cell(&mut self, at: (usize, usize, usize)) {
        let Some((cell, source)) = self.cell_in(at) else { return };
        if self.tables.cell == Some(cell) {
            return self.focus_editor();
        }
        let hover = self.tables.hover.filter(|h| h.0 == at).map(|h| source.start + h.1);
        let caret = hover
            .filter(|&at| at <= source.end)
            .and_then(|at| markdown::cell_at(&self.edit.text, at))
            .map_or(usize::MAX, |(_, n)| n);
        self.tables.unpick();
        self.enter_cell(cell, caret);
    }
}

/// 放すと入るところの線。
fn drop_line(accent: Color) -> El {
    el().key("drop-line").fill(accent).raise().instant_changes()
}

/// つまみの点と色。`by` は、つかんで動かしている間のずれ。
///
/// 押されたところは動かさず、見た目だけをマウスに合わせてずらす。
fn grip_face(dots: El, lit: bool, by: Option<(f32, f32)>, accent: Color) -> El {
    let mut face = row().w_full().h_full().center().child(dots).instant_changes();
    if lit {
        face = face.fill(accent).radius(4.0);
    }
    match by {
        Some((x, y)) => face.key("moving-grip").offset(x, y).raise(),
        None => face,
    }
}

/// 列の上のつまみ。押すと列を選び、つかんで動かすと入れ替わる。
fn grip(
    table: usize,
    x: usize,
    columns: usize,
    n: usize,
    (lit, by): (bool, Option<f32>),
    (t, accent): (tok::Theme, Color),
) -> El {
    let color = if lit { Color::WHITE } else { t.text_secondary };
    let mut dots = row().gap(2.0);
    for _ in 0..3 {
        let dot = || el().size(2.0, 2.0).radius(1.0).fill(color);
        dots = dots.child(col().gap(2.0).child(dot()).child(dot()));
    }
    let grip = row()
        .key(format!("grip-{n}-{x}"))
        .grow(1.0)
        .flex_basis(0.0)
        .h_full()
        .child(grip_face(dots, lit, by.map(|by| (by, 0.0)), accent))
        .cursor(if by.is_some() { Cursor::Grabbing } else { Cursor::Grab })
        .on_drag(move |s: &mut State, drag, _| s.drag_column(table, x, columns, drag))
        .on_secondary_press(move |s: &mut State, press: PointerPress, tx: &mut Tx| {
            s.pick_column(table, x);
            let cell = Cell { table, row: 0, col: x };
            s.open_table_menu(s.table_menu(PopupMenu::new(), cell), cell, press, tx);
        });
    if lit { grip } else { grip.group_opacity(0.0, 1.0) }
}

/// 行の左のつまみ。押すと行を選び、つかんで動かすと入れ替わる。見出しは動かせない。
fn row_grip(y: usize, n: usize, (lit, by): (bool, Option<f32>), (t, accent): (tok::Theme, Color)) -> El {
    let color = if lit { Color::WHITE } else { t.text_secondary };
    let mut dots = col().gap(2.0);
    for _ in 0..3 {
        let dot = || el().size(2.0, 2.0).radius(1.0).fill(color);
        dots = dots.child(row().gap(2.0).child(dot()).child(dot()));
    }
    let mut grip = row()
        .key(format!("row-grip-{n}-{y}"))
        .w(GRIP)
        .self_stretch()
        .child(grip_face(dots, lit, by.map(|by| (0.0, by)), accent))
        .on_drag(move |s: &mut State, drag, _| s.drag_row((n, y), drag))
        .on_secondary_press(move |s: &mut State, press: PointerPress, tx: &mut Tx| {
            let Some((cell, _)) = s.cell_in((n, y, 0)) else { return };
            s.pick_row(cell.table, y);
            s.open_table_menu(s.row_menu(cell), cell, press, tx);
        });
    if y > 0 {
        grip = grip.cursor(if by.is_some() { Cursor::Grabbing } else { Cursor::Grab });
    }
    if lit { grip } else { grip.group_opacity(0.0, 1.0) }
}

/// 編集中のセル。記号も見せる。
fn cell_input(s: &State, cell: Cell, body: TextStyle, dark: bool) -> El {
    let (swaps, colors) = (s.swaps, (tok::theme(dark), s.accent(dark)));
    let (spans, strikes, _) = dress(&s.tables.edit.text, cell.row == 0, true, colors);
    // 今いるところは、選んである。
    let current = s.tables.edit.range();
    let found = store::matches(&s.tables.edit.text, s.within.word());
    let found = found.into_iter().map(|r| found_mark(r.clone(), current == (r.start, r.end), colors.1));
    text_input(&s.tables.edit, body)
        .text_highlights(found)
        .key("cell-editor")
        .spellcheck(s.checks_spelling())
        // 長い URL なども、セルの幅で折り返す。
        .wrap_anywhere()
        .label(s.words().cell)
        .color(tok::theme(dark).text)
        .spans(spans)
        .strikes(strikes)
        .on_edit(|s: &mut State| &mut s.tables.edit)
        .on_input_change(|s: &mut State, tx| {
            s.tables.unpick();
            if tx.input_cause() == Some(InputCause::ImeCommit)
                && let Some(e) = s.paired_commit(&s.tables.edit, false)
            {
                super::editor::replace(&mut s.tables.edit, e);
            }
            s.sync_cell();
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .caret_blink(s.caret_blinks())
        .on_input_key(|s: &mut State, ev, _: &mut Tx| s.cell_key(ev))
        .on_input_paste(|s: &mut State, content, _: &mut Tx| s.paste_in_cell(content))
        .field_menu(
            move |s: &mut State, _: &FieldMenuContext, menu| s.table_menu(menu.separator(), cell),
            move |s: &mut State, id, _: &FieldMenuContext, _: &mut Tx| s.table_menu_picked(cell, swaps, id),
        )
}

fn cell_text(cell: &str, head: bool, body: TextStyle, colors: (tok::Theme, Color)) -> El {
    let (spans, strikes, hidden) = dress(cell, head, false, colors);
    rich(cell.to_owned(), spans)
        .font(body)
        .color(colors.0.text)
        .wrap_anywhere()
        .strikes(strikes)
        .conceal(hidden)
}

type Strikes = Vec<(usize, usize, Option<Color>)>;

/// セルの文字の飾り。`shown` なら、記号を隠さずに薄く見せる。
fn dress(
    cell: &str,
    head: bool,
    shown: bool,
    (t, accent): (tok::Theme, Color),
) -> (Vec<Span>, Strikes, Vec<Range<usize>>) {
    let styled = markdown::style_cell(cell, shown);
    let (mut spans, mut strikes) = (vec![], vec![]);
    if head {
        spans.push(Span::new(0, cell.len()).bold());
    }
    for (r, style) in styled.styles {
        let span = Span::new(r.start, r.end);
        match style {
            Style::Bold => spans.push(span.bold()),
            Style::Italic => spans.push(span.italic()),
            Style::Strike => strikes.push((r.start, r.end, None)),
            Style::Code => {
                spans.push(span.bg(t.text.alpha(0.06), 3.0));
                spans.extend(mono(cell, r));
            }
            Style::Link => spans.push(span.color(accent).underline(accent)),
            Style::Highlight => spans.push(span.bg(HIGHLIGHT, 1.0)),
            Style::Tag => spans.push(span.color(accent).bg(accent.alpha(0.12), 3.0)),
            Style::Marker => spans.push(span.color(t.text_secondary.alpha(0.6))),
            _ => {}
        }
    }
    (spans, strikes, styled.hidden)
}
