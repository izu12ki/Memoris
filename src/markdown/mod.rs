//! Markdown の装飾、変換、編集。画面には依存しない。
mod convert;
mod edit;
mod style;

pub use convert::{paste_text, to_html};
pub use edit::{Edit, enter, indent, toggle_task, toggle_tasks, wrap};
pub use style::{
    Align, Glyph, Lead, Style, Styled, Table, body_start, in_code_block, link_at, settings_end, style,
    style_cell, task_box_at,
};
