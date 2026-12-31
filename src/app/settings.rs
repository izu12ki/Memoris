//! 設定の窓。変えたものはすぐに効き、`config.toml` に残る。
use super::editor::{MONO, SANS, css_family};
use super::fonts::{self, Slot};
use super::install;
use super::keys::{self, Command};
use super::phone_settings::{self, DailyField};
use super::renaming;
use super::settings_sync;
use super::sidebar::{FINGER, button, touch};
use super::state::{Notice, State};
use super::sync::Window;
use super::update::{REPOSITORY, Status, VERSION};
use crate::i18n::Lang;
use crate::store::{Config, FONT_SIZES, INDENT_WIDTHS, Scheme};
use rune::tok::{self, type_};
use rune::{
    AppHandle, Chrome, Color, ColorScheme, Cx, El, Key, KeyEvent, PopupItem, PopupMenu, ScrollSpec,
    SharedWindowSpec, Tx, WindowHandle, WindowOptions, col, el, row, text,
};
use std::ops::RangeInclusive;
use std::time::Duration;

const KEY: &str = "settings";
const SIZE: (f32, f32) = (680.0, 540.0);
/// ふつうの題名の帯。本体の窓と違い、中身を信号ボタンの下に敷かない。
const CHROME: Chrome = Chrome { full_size_content: false, traffic_lights: None, drag_regions: false };
/// 選んでいないことを表す、メニューの項目の名前。空だと、macOS がメニューを出さない。
const DEFAULT: &str = "default";
pub(super) const FLOAT: &str = "float-on-top";

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Tab {
    #[default]
    General,
    Appearance,
    Editor,
    Sync,
}

impl State {
    pub fn open_settings(&mut self, tx: &mut Tx) {
        if self.settings.as_ref().is_some_and(|w| !w.is_closed()) {
            return tx.focus_window(KEY);
        }
        self.fonts = None;
        self.choosing = None;
        self.trash = None;
        self.daily_field = DailyField::new(&self.config.daily);
        self.look_for_dated();
        let title = self.words().settings_title;
        let spec = SharedWindowSpec::new(KEY, title, SIZE, view)
            .chrome(CHROME)
            // 手前に出した本体の窓に隠れないようにする。
            .options(WindowOptions::default().always_on_top(self.config.float_on_top))
            .min_size((520.0, 360.0))
            .on_key(on_key)
            .on_focus(|s: &mut State, focused, _| s.sync_focus(Window::Settings, focused))
            .on_close(|s: &mut State, tx| {
                // 打つ欄は、スマホにだけある。
                if s.is_phone {
                    s.set_daily(tx);
                    // Android の Rune は、閉じても「閉じた」と記録しない。持ったままだと、二度と開けない。
                    s.settings = None;
                    s.trash = None;
                }
                // 変換したまま閉じても、変換中のままにしない。
                // Rune は窓を片付けるときにも入力欄を使うので、`fonts` は次に開くまで捨てない
                if let Some(page) = &mut s.fonts {
                    page.finish_typing();
                }
                s.sync_page.finish_typing();
                s.dated.close();
                s.sync_focus(Window::Settings, false);
            });
        let spec = if self.is_phone { spec.poll(State::settings_tick) } else { spec };
        self.settings = Some(tx.open_shared_window(spec));
    }

    /// 本体の窓と一緒に閉じる。
    pub(super) fn close_settings(&mut self) {
        if let Some(window) = self.settings.take() {
            window.close();
        }
    }

    pub(super) fn set_handle(&mut self, handle: AppHandle<State>) {
        handle.set_color_scheme(scheme(self.config.appearance));
        self.handle = Some(handle);
    }

    pub(super) fn dark(&self, system: bool) -> bool {
        match self.config.appearance {
            Scheme::System => system,
            Scheme::Light => false,
            Scheme::Dark => true,
        }
    }

    pub(super) fn accent(&self, dark: bool) -> Color {
        tok::accent(self.config.accent, dark)
    }

    /// 画面と等幅の書体。
    pub(super) fn families(&self) -> (String, String) {
        let family = |name: &Option<String>, rest: &str| {
            name.as_ref().map_or_else(|| rest.to_owned(), |name| css_family(name, rest))
        };
        (family(&self.config.interface_font, SANS), family(&self.config.mono_font, MONO))
    }

    /// 設定を変えて、すぐに効かせ、ファイルに残す。
    pub fn configure(&mut self, tx: &mut Tx, change: impl FnOnce(&mut Config)) {
        let old = self.config.clone();
        change(&mut self.config);
        if self.config == old {
            return;
        }
        if self.config.appearance != old.appearance
            && let Some(handle) = &self.handle
        {
            handle.set_color_scheme(scheme(self.config.appearance));
        }
        if (&self.config.interface_font, &self.config.mono_font) != (&old.interface_font, &old.mono_font) {
            let (sans, mono) = self.families();
            tx.set_font_families(sans, mono);
        }
        if self.config.language != old.language {
            self.change_language();
        }
        if self.config.float_on_top != old.float_on_top {
            for window in [&self.window, &self.settings].into_iter().flatten() {
                window.set_always_on_top(self.config.float_on_top);
            }
            self.refresh_menu();
        }
        match self.config.save_changes(&old, &self.config_file()) {
            Ok(()) if matches!(self.notice, Some(Notice::ConfigNotSaved(_))) => self.notice = None,
            Ok(()) => {}
            Err(e) => self.notice = Some(Notice::ConfigNotSaved(e.to_string())),
        }
    }

    fn change_language(&mut self) {
        self.lang =
            self.config.language.as_ref().map_or_else(|| Lang::pick(&self.languages), |l| Lang::pick(&[l]));
        rune::text::set_language(self.lang.han(&self.languages));
        if let Some(doc) = &mut self.doc {
            doc.conflict_label = self.lang.words().conflict_label;
        }
        self.refresh_menu();
    }

    fn refresh_menu(&self) {
        if let Some(handle) = &self.handle {
            // メニューのない OS では失敗するが、困ることはない。
            let _ = handle.set_menu(keys::menus(self.lang, self.config.float_on_top));
        }
    }

    pub(super) fn set_window(&mut self, window: WindowHandle) {
        // 用意ができる前に切り替えていても、今の設定に合わせる。
        window.set_always_on_top(self.config.float_on_top);
        self.window = Some(window);
    }

    /// ほかのアプリより手前に表示するかを切り替える。次に起動したときも同じにする。
    pub fn toggle_float(&mut self, tx: &mut Tx) {
        self.configure(tx, |c| c.float_on_top = !c.float_on_top);
    }

    /// 右クリックのメニューに出す項目。
    pub(super) fn float_item(&self) -> PopupItem {
        PopupItem::new(FLOAT, self.words().float_on_top).checked(self.config.float_on_top)
    }

    /// 選択肢を出す。PC では、ボタンに重ねたメニューにする。スマホの Rune はメニューを出さないので、
    /// ページの中に並べる。もう一度押すと閉じる。
    pub(super) fn pick(&mut self, choice: Choice, tx: &mut Tx) {
        if self.is_phone {
            self.choosing = (self.choosing != Some(choice)).then_some(choice);
            return;
        }
        let (options, now) = choice.options(self);
        tx.popup_menu(PopupMenu::picker(options, &now), choice.key(), move |s: &mut State, picked, tx| {
            if let Some(picked) = picked {
                s.configure(tx, |c| choice.set(c, picked));
            }
        });
    }
}

/// 選択肢から 1 つを選ぶ設定。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Choice {
    Language,
    Scheme,
}

impl Choice {
    fn key(self) -> &'static str {
        match self {
            Choice::Language => "language",
            Choice::Scheme => "appearance",
        }
    }

    /// 選択肢の名前と見せる言葉。それと、今の値の名前。
    fn options(self, s: &State) -> (Vec<(String, String)>, String) {
        match self {
            Choice::Language => {
                let mut options = vec![(DEFAULT.to_owned(), s.words().follow_system.to_owned())];
                options.extend(Lang::ALL.map(|l| (l.code().to_owned(), l.words().language_name.to_owned())));
                let now = s.config.language.as_ref().map_or(DEFAULT, |l| Lang::pick(&[l]).code());
                (options, now.to_owned())
            }
            Choice::Scheme => {
                let options = Scheme::ALL.map(|v| (v.name().to_owned(), scheme_label(s, v).to_owned()));
                (options.into(), s.config.appearance.name().to_owned())
            }
        }
    }

    fn set(self, c: &mut Config, picked: &str) {
        match self {
            Choice::Language => c.language = named(picked),
            Choice::Scheme => {
                c.appearance = Scheme::ALL.into_iter().find(|v| v.name() == picked).unwrap_or(c.appearance);
            }
        }
    }
}

fn named(picked: &str) -> Option<String> {
    (picked != DEFAULT).then(|| picked.to_owned())
}

fn scheme(v: Scheme) -> ColorScheme {
    match v {
        Scheme::System => ColorScheme::System,
        Scheme::Light => ColorScheme::Light,
        Scheme::Dark => ColorScheme::Dark,
    }
}

fn scheme_label(s: &State, v: Scheme) -> &'static str {
    let w = s.words();
    match v {
        Scheme::System => w.follow_system,
        Scheme::Light => w.light,
        Scheme::Dark => w.dark,
    }
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape
        && (s.fonts.take().is_some() || s.choosing.take().is_some() || s.cancel_dated(tx) || s.close_trash())
    {
        return true;
    }
    let close = ev.key == Key::Escape || (ev.is_command('w') && !ev.mods.shift);
    if close {
        tx.close_window();
    }
    close
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.dark(cx.system_dark());
    if s.is_phone {
        return phone_settings::view(s, cx, dark);
    }
    let (t, w) = (tok::theme(dark), s.words());
    let tab = |key: &str, label: &str, tab: Tab| {
        button(key, label, s.settings_tab == tab, dark).focusable(true).w_full().on_press(
            move |s: &mut State| {
                s.settings_tab = tab;
                s.fonts = None;
                s.dated.close();
            },
        )
    };
    let side = col()
        .w(160.0)
        .h_full()
        .px(12.0)
        .py(16.0)
        .gap(2.0)
        .fill(t.card)
        .child(tab("tab-general", w.general, Tab::General))
        .child(tab("tab-appearance", w.appearance, Tab::Appearance))
        .child(tab("tab-editor", w.editor, Tab::Editor))
        .child(tab("tab-sync", w.sync.tab, Tab::Sync));
    let window = row().w_full().h_full().fill(t.bg).child(side);
    if let Some(page) = &s.fonts {
        return window.child(fonts::view(s, page, dark));
    }
    if s.dated.is_open() {
        return window.child(renaming::view(s, dark));
    }
    let rows = match s.settings_tab {
        Tab::General => general(s, dark),
        Tab::Appearance => appearance(s, dark),
        Tab::Editor => editing(s, dark),
        Tab::Sync => settings_sync::rows(s, dark),
    };
    window.child(page(s, rows, dark).min_w(0.0).h_full().padding(24.0))
}

/// `rows` を並べたページ。
pub(super) fn page(s: &State, rows: Vec<El>, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let mut card = col().w_full().px(18.0).radius(10.0).fill(t.card).border(1.0, t.card_border);
    for (n, row) in rows.into_iter().enumerate() {
        if n > 0 {
            card = card.child(line(dark));
        }
        card = card.child(row);
    }
    let mut page = col()
        // 切り替えたら、上から見せる。
        .key(format!("page-{:?}", s.settings_tab))
        .grow(1.0)
        .gap(12.0)
        .scroll(ScrollSpec::default());
    if let Some(Notice::ConfigError(e) | Notice::ConfigNotSaved(e)) = &s.notice {
        let message = format!("{}（{e}）", w.config_not_saved);
        page = page.child(text(message).role("alert").font(type_::LABEL).color(t.text).wrap());
    }
    // この窓で押したことの結果
    if let Some(
        notice @ (Notice::KeyNotForgotten(_)
        | Notice::NotDisconnected { .. }
        | Notice::OpenFailed(_)
        | Notice::RenameFailed(_)
        | Notice::PageNotOpened(_)),
    ) = &s.notice
    {
        let message = text(notice.message(w)).role("alert").font(type_::LABEL).color(t.text).wrap();
        page = page.child(message);
    }
    page.child(card)
}

/// 版の情報と、更新の確認。
pub(super) fn updates(s: &State, dark: bool) -> Vec<El> {
    let w = s.words();
    let published = !s.updates.repository.is_empty();
    let state = match &s.updates.status {
        _ if !published => w.not_published.to_owned(),
        Status::Unknown => String::new(),
        Status::Checking => w.checking.to_owned(),
        Status::Latest => w.up_to_date.to_owned(),
        Status::Found(version) => format!("{} {version}", w.new_version),
        Status::Failed => w.check_failed.to_owned(),
        Status::Installing(_) => w.updating.to_owned(),
        Status::NotInstalled(_) => w.update_failed.to_owned(),
    };
    let mut buttons = row().gap(8.0);
    if published {
        let check = touch(framed("check-now", w.check_now, dark), s)
            .on_press(|s: &mut State| s.updates.check(Duration::ZERO));
        let page = |label| {
            touch(framed("releases", label, dark), s)
                .on_press(|s: &mut State, tx: &mut Tx| s.open_releases(tx))
        };
        let update = framed("install", w.update, dark).on_press(|s: &mut State| s.updates.install());
        buttons = match &s.updates.status {
            Status::Installing(_) => buttons,
            Status::Found(_) if s.updates.target.is_some() => buttons.child(page(w.changelog)).child(update),
            Status::Found(_) | Status::NotInstalled(_) => buttons.child(check).child(page(w.download)),
            _ => buttons.child(check).child(page(w.changelog)),
        };
    }
    let version = words(&format!("{} {VERSION}", w.version), &state, dark);
    let version = if s.is_phone {
        // ボタンが 2 つ並ぶので、下に置く。
        col().w_full().py(12.0).gap(8.0).child(version).child(buttons.w_full().flex_wrap())
    } else {
        beside(version, buttons)
    };
    let mut rows = vec![version];
    if published {
        rows.push(switch(s, "check-updates", [w.check_updates, w.check_updates_detail], dark, |c| {
            &mut c.check_updates
        }));
    }
    rows
}

fn general(s: &State, dark: bool) -> Vec<El> {
    let w = s.words();
    let folder = s.config.folder.as_ref().map_or(String::new(), |f| f.display().to_string());
    let mut rows = updates(s, dark);
    rows.push(language(s, dark));
    let folder = item(
        w.notes_folder,
        &folder,
        framed("change-folder", w.change, dark)
            .on_press(|s: &mut State, tx: &mut Tx| Command::ChooseFolder.run(s, tx)),
        dark,
    );
    let dated = s.dated.count();
    // 後から出ても、下の行を別の行と取り違えないように、メモのフォルダの行とまとめる。
    let mut folder = col().w_full().child(folder);
    if dated > 0 {
        let label = w.rename_dated.replace("{n}", &dated.to_string());
        let button = framed(renaming::OPEN, &label, dark).on_press(State::open_dated);
        // ボタンが長いので、狭い窓では下に置く。
        let words = words(w.dated_names, w.rename_dated_detail, dark).flex_basis(150.0);
        folder = folder.child(line(dark)).child(beside(words, button).flex_wrap());
    }
    rows.push(folder);
    rows.push(item(
        w.settings_file,
        w.settings_file_detail,
        framed("open-file", w.open_file, dark)
            .on_press(|s: &mut State, tx: &mut Tx| s.open_settings_file(tx)),
        dark,
    ));
    rows
}

pub(super) fn language(s: &State, dark: bool) -> El {
    let w = s.words();
    let now = s.config.language.as_ref().map_or(w.follow_system, |_| w.language_name);
    choice(s, Choice::Language, w.language, now, dark)
}

pub(super) fn appearance(s: &State, dark: bool) -> Vec<El> {
    let (t, w) = (tok::theme(dark), s.words());
    let mut accents = row().gap(8.0);
    for (n, name) in w.accents.into_iter().enumerate() {
        let on = s.config.accent == n;
        let ring = if on { t.text.alpha(0.6) } else { t.text.alpha(0.0) };
        let dot = el().size(16.0, 16.0).radius(8.0).fill(tok::accent(n, dark));
        accents = accents.child(
            row()
                .key(format!("accent-{n}"))
                .role("radio")
                .label(name)
                .checked(on)
                .focusable(true)
                .size(24.0, 24.0)
                .center()
                .radius(12.0)
                .border(1.5, ring)
                .hit_slop_xy(if s.is_phone { 4.0 } else { 0.0 }, slop(s, 24.0))
                .child(dot)
                .on_press(move |s: &mut State, tx: &mut Tx| s.configure(tx, |c| c.accent = n)),
        );
    }
    let font = |key: &'static str, label: &str, detail: &str, now: &Option<String>, slot: Slot| {
        let control = framed(key, now.as_deref().unwrap_or(w.default_font), dark)
            .max_w(220.0)
            .gap(8.0)
            .child(text("›").font(type_::LABEL).color(t.text_secondary))
            .on_press(move |s: &mut State, tx: &mut Tx| s.open_fonts(slot, tx));
        item(label, detail, control, dark)
    };
    let c = &s.config;
    let mut rows = vec![
        choice(s, Choice::Scheme, w.color_scheme, scheme_label(s, c.appearance), dark),
        item(w.accent, "", accents, dark),
    ];
    // スマホには、書体を選ぶページをまだ作っていない。
    if !s.is_phone {
        rows.extend([
            font("text-font", w.text_font, w.text_font_detail, &c.text_font, Slot::Text),
            font("mono-font", w.mono_font, w.mono_font_detail, &c.mono_font, Slot::Mono),
            font(
                "interface-font",
                w.interface_font,
                w.interface_font_detail,
                &c.interface_font,
                Slot::Interface,
            ),
        ]);
    }
    rows.push(item(
        w.font_size,
        w.font_size_detail,
        stepper(s, "font-size", w.font_size, FONT_SIZES, dark, |c| &mut c.font_size),
        dark,
    ));
    rows
}

pub(super) fn editing(s: &State, dark: bool) -> Vec<El> {
    let w = s.words();
    let mut rows = vec![
        switch(s, "spellcheck", [w.spellcheck, w.spellcheck_detail], dark, |c| &mut c.spellcheck),
        switch(s, "pair-brackets", [w.pair_brackets, w.pair_brackets_detail], dark, |c| &mut c.pair_brackets),
        switch(s, "pair-markdown", [w.pair_markdown, w.pair_markdown_detail], dark, |c| &mut c.pair_markdown),
    ];
    // 画面のキーボードには、Tab がない。
    if !s.is_phone {
        rows.extend([
            switch(s, "indent-with-tabs", [w.indent_with_tabs, w.indent_with_tabs_detail], dark, |c| {
                &mut c.indent_with_tabs
            }),
            item(
                w.indent_width,
                w.indent_width_detail,
                stepper(s, "indent-width", w.indent_width, INDENT_WIDTHS, dark, |c| &mut c.indent_width),
                dark,
            ),
        ]);
    }
    rows
}

/// 行の間の線。
fn line(dark: bool) -> El {
    el().w_full().h(1.0).fill(tok::theme(dark).separator)
}

/// 名前と説明を左に、`control` を右に置く。
pub(super) fn item(title: &str, detail: &str, control: El, dark: bool) -> El {
    beside(words(title, detail, dark), control)
}

pub(super) fn words(title: &str, detail: &str, dark: bool) -> El {
    let t = tok::theme(dark);
    let mut words = col().grow(1.0).min_w(0.0).gap(3.0);
    words = words.child(text(title.to_owned()).font(type_::BODY).color(t.text).wrap());
    if !detail.is_empty() {
        words = words.child(text(detail.to_owned()).font(type_::LABEL).color(t.text_secondary).wrap());
    }
    words
}

fn beside(words: El, control: El) -> El {
    row().w_full().min_h(56.0).py(10.0).gap(16.0).center_y().child(words).child(control)
}

pub(super) fn framed(key: &'static str, label: &str, dark: bool) -> El {
    button(key, label, true, dark).focusable(true)
}

/// スマホで、高さ `height` の部品の上下にも足す、押せる幅。
fn slop(s: &State, height: f32) -> f32 {
    if s.is_phone { (FINGER - height) / 2.0 } else { 0.0 }
}

/// 今の値を見せ、押すと選択肢を出す行。
fn choice(s: &State, choice: Choice, title: &str, now: &str, dark: bool) -> El {
    let t = tok::theme(dark);
    let button = touch(framed(choice.key(), now, dark), s)
        .max_w(if s.is_phone { 180.0 } else { 220.0 })
        .gap(8.0)
        .child(text("▾").font(type_::LABEL).color(t.text_secondary))
        .on_press(move |s: &mut State, tx: &mut Tx| s.pick(choice, tx));
    // 開いても閉じても、同じ入れ物に入れる。変えるとボタンが作り直され、下の入力欄にフォーカスが移る。
    let row = col().w_full().child(item(title, "", button, dark));
    if s.choosing != Some(choice) {
        return row;
    }
    let (options, now) = choice.options(s);
    let mut list = col().w_full().pb(8.0);
    for (name, label) in options {
        let is_on = name == now;
        let option = button_of(choice, &name, &label, is_on, dark);
        list = list.child(option.on_press(move |s: &mut State, tx: &mut Tx| {
            s.choosing = None;
            s.configure(tx, |c| choice.set(c, &name));
        }));
    }
    row.child(list)
}

fn button_of(choice: Choice, name: &str, label: &str, is_on: bool, dark: bool) -> El {
    button(format!("{}-{name}", choice.key()), label, is_on, dark)
        .role("radio")
        .checked(is_on)
        .h(FINGER)
        .w_full()
}

fn switch(
    s: &State,
    key: &'static str,
    [title, detail]: [&'static str; 2],
    dark: bool,
    of: fn(&mut Config) -> &mut bool,
) -> El {
    let t = tok::theme(dark);
    let on = *of(&mut s.config.clone());
    let knob = el().size(18.0, 18.0).radius(9.0).fill(t.knob);
    let track = row()
        .key(key)
        .role("switch")
        .label(title)
        .checked(on)
        .focusable(true)
        .size(38.0, 22.0)
        .hit_slop_xy(slop(s, 38.0), slop(s, 22.0))
        .pl(if on { 18.0 } else { 2.0 })
        .center_y()
        .radius(11.0)
        .fill(if on { s.accent(dark) } else { t.control_off })
        .child(knob)
        .on_press(move |s: &mut State, tx: &mut Tx| s.configure(tx, |c| *of(c) = !on));
    item(title, detail, track, dark)
}

fn stepper(
    s: &State,
    key: &'static str,
    title: &str,
    range: RangeInclusive<u8>,
    dark: bool,
    of: fn(&mut Config) -> &mut u8,
) -> El {
    let t = tok::theme(dark);
    let now = *of(&mut s.config.clone());
    let step = |name: &str, sign: &str, to: u8| {
        let to = to.clamp(*range.start(), *range.end());
        let button = touch(button(format!("{key}-{name}"), sign, true, dark), s);
        (if s.is_phone { button.w(FINGER).justify_center() } else { button })
            .label(format!("{title} {sign}"))
            .focusable(true)
            .disabled(to == now)
            .on_press(move |s: &mut State, tx: &mut Tx| s.configure(tx, |c| *of(c) = to))
    };
    let value = text(now.to_string()).key(key).font(type_::BODY).color(t.text);
    row()
        .gap(4.0)
        .center_y()
        .child(step("less", "−", now - 1))
        .child(row().w(32.0).center().child(value))
        .child(step("more", "+", now + 1))
}

/// 公開先を知っている、本物の起動だけが確かめる。
pub(super) fn with_updates(mut s: State) -> State {
    s.updates.repository = REPOSITORY.trim_end_matches('/').to_owned();
    s.updates.target = install::target();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Android の Rune は、閉じたページの取っ手に「閉じた」と記録しない。持ったままだと、二度と開けない。
    #[test]
    fn a_closed_settings_page_is_forgotten_on_a_phone() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::start_phone(dir.path().join("cfg"), dir.path().join("memo"), &[]);
        let mut rt = crate::app::app(state).headless_runtime((412.0, 915.0), rune::Env::new(false, 2.0));
        for _ in 0..2 {
            rt.update(State::open_settings);
            rt.frame(0.0);
            assert!(rt.state.settings.is_some());
            rt.request_close_window(KEY);
            rt.frame(0.0);
            assert!(rt.state.settings.is_none());
        }
    }
}
