//! ファイルと設定。画面には依存しない。
mod document;

pub use document::{DiskState, Document, OpenError, SaveOutcome};
