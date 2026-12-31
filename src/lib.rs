//! 小さくて速い Markdown のメモ帳。
pub mod app;
pub mod i18n;
pub mod markdown;
pub mod store;
pub mod sync;

#[cfg(target_os = "android")]
rune::android_main!(app::start_on_android);
