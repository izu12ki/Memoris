//! ファイルと設定。画面には依存しない。
mod autosave;
mod config;
mod document;
mod notes;

pub use autosave::Autosave;
pub use config::{Config, config_dir, default_folder};
pub use document::{DiskState, Document, OpenError, SaveOutcome, link_target};
pub use notes::{Recent, daily_note, new_note, title};
