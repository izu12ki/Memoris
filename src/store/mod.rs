//! ファイルと設定。画面には依存しない。
mod autosave;
mod config;
mod document;
mod notes;
mod search;

pub use autosave::Autosave;
pub use config::{Config, config_dir, default_folder};
pub use document::{DiskState, Document, OpenError, SaveOutcome, link_target};
pub use notes::{Pins, Recent, daily_note, new_note, title};
pub use search::{Found, Hit, search};
