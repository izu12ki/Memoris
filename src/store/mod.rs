//! ファイルと設定。画面には依存しない。
mod autosave;
mod config;
mod digest;
mod document;
mod images;
mod notes;
mod search;

pub use autosave::Autosave;
pub use config::{ACCENTS, Config, FONT_SIZES, INDENT_WIDTHS, Scheme, config_dir, default_folder};
pub(crate) use document::replace;
pub use document::{DiskState, Document, OpenError, SaveOutcome, link_target};
pub use images::{
    IMAGE_EXTENSIONS, ImageIndex, copy_image, find_image, image_size, index_images, is_image, nearest_image,
    save_image,
};
pub use notes::{HEADING, Pins, Recent, daily_note, name, named_note, new_note, title, untitled};
pub(crate) use search::Stamp;
pub use search::{Found, Hit, Searcher, list_notes, matches};
