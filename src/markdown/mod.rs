//! Markdown の装飾、変換、編集。画面には依存しない。
mod convert;
mod edit;
mod pair;
mod style;
mod table;

pub use convert::{paste_text, to_html};
pub use edit::{
    Edit, cycle_tasks, delete_lines, enter, indent, indent_lines, link, toggle_task, toggle_tasks,
    whole_line, wrap,
};
pub use pair::{Pairs, erase, fence, typed};
pub use style::{
    Align, Embed, Glyph, Lead, Style, Styled, Table, body_start, in_code_block, link_at, settings_end, style,
    style_cell, task_box_at, title_line,
};
pub use table::{
    Cell, TableEdit, cell_at, cell_source, cell_value, edit_table, escape as escape_cell, set_cell,
};
