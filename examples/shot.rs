//! 窓を出さずに画面を画像にする。開発用。
//! 例: `MEMO_CONFIG_DIR=… cargo run --example shot -- --snap out.png --settle`
fn main() {
    memo::app::run();
}
