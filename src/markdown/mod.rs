//! Markdown の装飾、変換、編集。画面には依存しない。
mod convert;
mod edit;
mod style;

pub use convert::{paste_text, to_html};
pub use edit::{Edit, enter, indent, toggle_task, wrap};
pub use style::{Style, Styled, in_code_block, link_at, settings_end, style, task_box_at};
