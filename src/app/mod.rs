//! Rune の画面。
mod editor;
mod keys;
mod state;
mod view;
mod watch;

pub use state::{Notice, State};

use crate::store::config_dir;
use rune::{App, AppSpec, CloseResponse, QuitResponse};

/// 窓を出す前のアプリ。テストはこれを画面なしで動かす。
pub fn app(state: State) -> App<State> {
    let spec =
        AppSpec::new("memo", (900.0, 640.0), || unreachable!("init below supplies the state"), view::view);
    let app = App::new(AppSpec {
        min_size: Some((420.0, 280.0)),
        poll: Some(State::tick),
        setup: Some(|s, wake| s.start_watching(move || wake())),
        ..spec
    });
    keys::menus(app, state.lang)
        .init(move || state)
        .on_key_capture(keys::capture)
        .on_focus(|s, focused, _| {
            if focused {
                s.stirred();
                s.check_disk();
            } else {
                s.flush();
            }
        })
        .on_quit_request(|s, _| if s.may_quit() { QuitResponse::Quit } else { QuitResponse::Defer })
        .on_close_request(|s, _| if s.may_quit() { CloseResponse::Close } else { CloseResponse::Defer })
        .on_quit(|s, _| s.flush())
        .on_close(|s, _| s.flush())
}

pub fn run() {
    let state = State::start(config_dir(), &rune::system_languages());
    app(state)
        .on_ready(|_| {
            // 起動時間の計測用。
            if std::env::var_os("MEMO_TIMING").is_some() {
                use std::io::Write as _;
                let now =
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                let _ = writeln!(std::io::stdout(), "ready {}", now.as_secs_f64());
            }
        })
        .run();
}
