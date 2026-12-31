//! Rune の画面。
mod editor;
mod emoji;
mod find;
mod fonts;
mod images;
mod install;
mod keys;
mod naming;
pub mod phone;
mod phone_settings;
mod popup;
mod qr;
mod renaming;
pub mod settings;
mod settings_sync;
mod sidebar;
mod state;
mod switcher;
pub mod sync;
mod table;
mod trash;
mod update;
mod view;
mod watch;
mod within;

pub use install::Staged;
pub use state::{Notice, State};
pub use update::Status;

use crate::store::config_dir;
use rune::{App, AppSpec, Chrome, CloseResponse, QuitResponse, WindowOptions};
use std::time::SystemTime;

/// macOS の窓の枠。信号ボタンを上端の帯（`sidebar::BAR`）の中央に置き、帯の中のボタンを押せるようにする。
pub const CHROME: Chrome =
    Chrome { full_size_content: true, traffic_lights: Some((13.0, 11.0)), drag_regions: true };

/// 窓を出す前のアプリ。テストはこれを画面なしで動かす。
pub fn app(mut state: State) -> App<State> {
    let spec =
        AppSpec::new("Memoris", (900.0, 640.0), || unreachable!("init below supplies the state"), view::view);
    let app = App::new(AppSpec {
        min_size: Some((420.0, 360.0)),
        poll: Some(State::tick),
        setup: Some(|s, wake| s.start_watching(wake)),
        families: families(&state),
        ..spec
    });
    let handle = app.handle();
    state.set_handle(handle.clone());
    let floating = state.config.float_on_top;
    // PC では、リンクを受け取らない。
    let app = if state.is_phone { app.on_open_url(|s, link, tx| s.scanned(link, tx)) } else { app };
    keys::menus(state.lang, floating)
        .into_iter()
        .fold(app, App::menu_item)
        .window_options(WindowOptions::default().always_on_top(floating))
        .chrome(CHROME)
        // `on_ready` は 1 つしか持てず、`run` が計測に使う。
        .on_window(move |window| {
            let window = window.clone();
            handle.update(move |s, _| s.set_window(window));
        })
        .init(move || state)
        .on_key_capture(keys::capture)
        .on_focus(|s, focused, tx| {
            // 裏にある間は、GIF を止めて CPU を使わない。
            tx.set_animated_images_paused(!focused);
            if focused {
                s.returned();
                if s.is_phone {
                    s.came_back(SystemTime::now());
                }
            } else if s.is_phone {
                s.left(SystemTime::now());
            } else {
                s.flush();
            }
            s.sync_focus(sync::Window::Main, focused);
        })
        .on_quit_request(|s, _| if s.may_quit() { QuitResponse::Quit } else { QuitResponse::Defer })
        .on_close_request(|s, _| if s.may_quit() { CloseResponse::Close } else { CloseResponse::Defer })
        .on_quit(|s, _| {
            s.while_leaving(State::flush);
            s.updates.put_in_place();
            if rune::session_ending() {
                // OS は待ってくれないので、片付けの `on_quit_cleanup` は呼ばれない。
                s.stop_sync();
            }
        })
        .on_quit_cleanup(sync::LAST_CHANCE, |s, cleanup, _| s.finish_sync(cleanup))
        .on_close(|s, _| {
            s.while_leaving(State::flush);
            s.close_settings();
        })
}

/// 起動のときに 1 度だけ渡す書体。
fn families(state: &State) -> (&'static str, &'static str) {
    if state.config.interface_font.is_none() && state.config.mono_font.is_none() {
        return (editor::SANS, editor::MONO);
    }
    let (sans, mono) = state.families();
    (sans.leak(), mono.leak())
}

/// 設定を読み、窓を出すだけになったアプリ。`scripts/measure-use` も使う。
pub fn start() -> App<State> {
    // 本物の保管場所は、アプリを起動したときだけ使う。
    crate::sync::use_system_store();
    let languages = rune::system_languages();
    let state = settings::with_updates(State::start(config_dir(), &languages));
    // 伝えないと、かなのない行の漢字が中国語の字形になる。
    rune::text::set_language(state.lang.han(&languages));
    app(state)
}

/// アプリの中だけの場所に置く。ほかのアプリからは見えず、アプリを消すと一緒に消える。
#[cfg(target_os = "android")]
pub(crate) fn start_on_android() {
    crate::sync::use_system_store();
    let Some(files) = rune::android::files_dir() else {
        // ほかの場所に書くと、次に開いたときに見つからない。
        panic!("Android gave no folder for the app's files");
    };
    let languages = rune::system_languages();
    let state =
        settings::with_updates(State::start_phone(files.join("config"), files.join("memo"), &languages));
    rune::text::set_language(state.lang.han(&languages));
    app(state).run();
}

pub fn run() {
    start()
        .on_ready(|_| {
            // 起動時間の計測用。
            if std::env::var_os("MEMORIS_TIMING").is_some() {
                use std::io::Write as _;
                let now =
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                let _ = writeln!(std::io::stdout(), "ready {}", now.as_secs_f64());
            }
        })
        .run();
}
