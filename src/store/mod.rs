//! ファイルと設定。画面には依存しない。
mod autosave;
mod config;
mod digest;
mod document;
mod images;
mod merge;
mod names;
mod notes;
mod search;

pub use autosave::Autosave;
pub use config::{
    ACCENTS, Config, FONT_SIZES, INDENT_WIDTHS, Scheme, config_dir, default_folder, is_new_daily_name,
};
pub use document::{DiskState, Document, OpenError, SaveOutcome, link_target};
pub(crate) use document::{
    MergeOptions, Replacement, conflict_path, fit_name, is_beside, replace_own, wait_for_disk, writing,
    writing_after_others,
};
#[cfg(test)]
pub(crate) use document::{held, is_waiting, is_writing};
pub use images::{
    IMAGE_EXTENSIONS, ImageIndex, copy_image, find_image, image_size, index_images, is_image, nearest_image,
    save_image,
};
pub(crate) use merge::{Base, Doubtful, follow, is_empty_note, merge_note};
pub use names::{DatedNote, Heading, dated_notes, heading, is_dated, is_named_after, path_for, stem_for};
pub(crate) use names::{Listing, is_device, name_key, title_on_disk};
pub use notes::{HEADING, Pins, Recent, daily_note, name, named_note, new_note, title, untitled};
pub(crate) use notes::{daily_start, read_paths, write_paths};
pub(crate) use search::Stamp;
pub use search::{Found, Hit, Searcher, list_notes, matches};
