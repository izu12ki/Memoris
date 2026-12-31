//! 設定の「同期」のページと、本文の右下に出す同期の様子。
use super::qr;
use super::settings::{Tab, framed, item};
use super::sidebar::touch;
use super::state::{Notice, State};
use super::sync::{Handing, KeyProblem, NotConnected, Phase};
use super::view::with;
use crate::i18n::{SyncWords, Words};
use crate::sync::{Account, BadUrl, CurlProblem, MIN_CURL, Skip, Stopped, Usage, clean_url};
use rune::tok::{self, type_};
use rune::{Color, El, OpenUrlError, TextEdit, Tx, col, oklch, row, text, text_input};
use std::fs;
use std::time::Duration;

const FIELD: &str = "sync-url";
const R2: &str = "https://dash.cloudflare.com/?to=/:account/r2/overview";
/// Cloudflare に Worker を用意するページ。
const SET_UP: &str = concat!(
    "https://deploy.workers.cloudflare.com/?url=",
    env!("CARGO_PKG_REPOSITORY"),
    "/tree/main/cloudflare"
);
/// コピーした鍵と接続コードを、クリップボードから消すまでの時間。用意には、R2 の申し込みも入る。
const CLEAR_AFTER: Duration = Duration::from_secs(30 * 60);
/// メモは Durable Object 1 つ分、画像は R2 の、無料の上限。
const NOTES_LIMIT: u64 = 1_000_000_000;
const IMAGES_LIMIT: u64 = 10_000_000_000;
/// 同期していないファイルを、続けて出す数。
const SHOWN: usize = 5;

/// ページの中だけのこと。
#[derive(Default)]
pub(super) struct SyncPage {
    url: TextEdit,
    pub(super) failure: Option<Failure>,
    copied: Option<Copied>,
    /// つないでいるのに、別の接続先を入れる欄を出している。
    is_reconnecting: bool,
    /// つなごうとしたのは、「このフォルダで同期する」のため。
    is_for_folder: bool,
    /// スマホで読み取る QR コードを出している。
    shows_qr: bool,
    /// リンクで受け取った接続先。つなぐかどうかを尋ねている。
    offer: Option<Account>,
}

#[derive(Clone, Copy, PartialEq)]
enum Copied {
    Key(Handing),
    Code,
}

/// 頼まれたことができなかった理由。次の同期では消さず、直し始めるまで出しておく。
pub(super) enum Failure {
    /// 鍵を用意できなかった。None なら、途中で同期のスレッドが終わった。
    NotStarted(Option<KeyProblem>),
    Url(BadUrl),
    NotACode,
    /// 開いたリンクが、接続コードでない。
    NotALink,
    NotConnected(NotConnected),
}

impl SyncPage {
    pub(super) fn is_composing(&self) -> bool {
        self.url.is_composing()
    }

    pub(super) fn finish_typing(&mut self) {
        self.url.finish_composition();
    }

    pub(super) fn start_handing(&mut self) {
        (self.failure, self.copied, self.is_for_folder) = (None, None, false);
        // 失敗の知らせのために出ていた欄を、結果を出す前に閉じない
        self.is_reconnecting = true;
    }

    pub(super) fn start_connecting(&mut self) {
        (self.failure, self.is_for_folder, self.shows_qr) = (None, false, false);
    }
}

impl State {
    /// QR コードを読み取ったカメラから、リンクが来た。ほかのアプリやページも同じリンクを開けるので、つなぐ前に尋ねる。
    pub fn scanned(&mut self, link: &str, tx: &mut Tx) {
        // 変換が残ると、つないだ答えを受け取れない
        self.finish_typing();
        (self.trash, self.choosing) = (None, None);
        self.open_sync_page(tx);
        (self.sync_page.offer, self.sync_page.failure) = (None, None);
        match Account::from_code(link) {
            None => self.sync_page.failure = Some(Failure::NotALink),
            Some(account) if self.syncing.account() == Some(&account) && !self.needs_key() => {}
            Some(account) => self.sync_page.offer = Some(account),
        }
    }

    fn accept_offer(&mut self) {
        if self.syncing.phase != Phase::Connecting
            && let Some(account) = self.sync_page.offer.take()
        {
            self.connect_by_code(account);
        }
    }

    fn is_connected(&self) -> bool {
        self.config.sync_url.is_some()
    }

    /// ページか、URL の欄が見えなくなっていたら、書きかけの変換を確定する。残すと、同期が始まらない。
    pub(super) fn leave_sync_page(&mut self) {
        let is_open = self.settings.as_ref().is_some_and(|w| !w.is_closed())
            && self.settings_tab == Tab::Sync
            && self.fonts.is_none();
        if !is_open {
            (self.sync_page.copied, self.sync_page.shows_qr) = (None, false);
            self.sync_page.offer = None;
        }
        if self.sync_page.is_composing() && !(is_open && self.asks_address()) {
            self.sync_page.finish_typing();
        }
    }

    /// 接続先を入れる欄を出しているか。
    fn asks_address(&self) -> bool {
        let page = &self.sync_page;
        let is_about_key = match &page.failure {
            Some(Failure::NotConnected(NotConnected::Server(why))) => is_wrong_key(why),
            Some(Failure::NotConnected(NotConnected::Key(_))) => true,
            _ => false,
        };
        let failed = page.failure.is_some() && (!page.is_for_folder || is_about_key);
        !self.is_connected() || page.is_reconnecting || failed || self.needs_key()
    }

    /// 鍵を直すまで、同期できない。そのためのボタンを、初めから出しておく。
    fn needs_key(&self) -> bool {
        match self.syncing.settled() {
            Phase::NoKey(why) => matches!(why, KeyProblem::Damaged | KeyProblem::Missing),
            Phase::Stopped(why) => is_wrong_key(why),
            _ => false,
        }
    }

    pub(super) fn open_sync_page(&mut self, tx: &mut Tx) {
        self.settings_tab = Tab::Sync;
        self.open_settings(tx);
        self.fonts = None;
    }

    /// 用意した鍵をコピーする。頼まれていれば、Cloudflare に用意するページも開く。
    pub(super) fn hand_over_key(&mut self, tx: &mut Tx) {
        let Some((handing, key)) = self.take_ready_key() else { return };
        tx.copy_secret(key, CLEAR_AFTER);
        self.sync_page.copied = Some(Copied::Key(handing));
        if handing == Handing::SetUp {
            self.open_page(SET_UP, tx);
        }
    }

    /// 接続コードでつなぐ。鍵が違ったら、Worker の鍵を直して「つなぐ」を押せるように、URL を欄に残す。
    fn connect_by_code(&mut self, account: Account) {
        if self.syncing.phase != Phase::Connecting {
            self.sync_page.url = TextEdit::new(account.url.clone());
            self.connect(account);
        }
    }

    /// 欄に接続コードを貼った人も、つなげるようにする。
    fn connect_typed(&mut self) {
        if self.syncing.phase == Phase::Connecting {
            return;
        }
        let typed = &self.sync_page.url.text;
        if let Some(account) = Account::from_code(typed) {
            return self.connect_by_code(account);
        }
        match clean_url(typed) {
            Ok(url) => self.connect_to(url),
            Err(why) => self.sync_page.failure = Some(Failure::Url(why)),
        }
    }

    fn paste_code(&mut self, tx: &mut Tx) {
        tx.read_clipboard(|s: &mut State, content, _| match Account::from_code(content.text()) {
            Some(account) => s.connect_by_code(account),
            None if s.syncing.phase == Phase::Connecting => {}
            None => s.sync_page.failure = Some(Failure::NotACode),
        });
    }

    fn copy_code(&mut self, tx: &mut Tx) {
        if let Some(account) = self.syncing.account() {
            tx.copy_secret(account.code(), CLEAR_AFTER);
            self.sync_page.copied = Some(Copied::Code);
        }
    }

    /// 前と違うフォルダで続ける。
    fn sync_this_folder(&mut self) {
        if self.syncing.phase == Phase::Connecting {
            return;
        }
        if let Some(account) = self.syncing.account().cloned() {
            self.connect(account);
            self.sync_page.is_for_folder = true;
        }
    }

    /// ブラウザで開く。開けなければ、自分で開けるように知らせる。
    fn open_page(&mut self, url: &'static str, tx: &mut Tx) {
        let opened = tx.open_url_then(url, move |s: &mut State, result, _| s.page_opened(url, result));
        if opened.is_err() {
            self.page_opened(url, opened);
        }
    }

    fn page_opened(&mut self, url: &str, result: Result<(), OpenUrlError>) {
        if result.is_err() {
            self.notice = Some(Notice::PageNotOpened(url.to_owned()));
        } else if matches!(self.notice, Some(Notice::PageNotOpened(_))) {
            self.notice = None;
        }
    }

    fn open_removed(&mut self, tx: &mut Tx) {
        let folder = self.config_dir.join("removed");
        let opened = fs::create_dir_all(&folder)
            .map_err(|e| e.to_string())
            .and_then(|()| tx.open_path(&folder).map_err(|e| format!("{e:?}")));
        if let Err(e) = opened {
            self.notice = Some(Notice::OpenFailed(e));
        }
    }
}

/// ページの中の、線で区切るまとまり。
pub(super) fn rows(s: &State, dark: bool) -> Vec<El> {
    if let Some(account) = &s.sync_page.offer {
        // 下まで送っていても見えるように、問いだけを出す
        return vec![offer(s, account, dark)];
    }
    match (s.is_connected(), s.is_phone) {
        (true, _) => connected(s, dark),
        (false, false) => unconnected(s, dark),
        (false, true) => unconnected_phone(s, dark),
    }
}

/// リンクで受け取った接続先に、つなぐかどうかの問い。
fn offer(s: &State, account: &Account, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), &s.words().sync);
    let connect = touch(framed("offer-connect", w.connect, dark), s)
        .disabled(s.syncing.phase == Phase::Connecting)
        .on_press(State::accept_offer);
    let dismiss = touch(framed("offer-dismiss", w.offer_dismiss, dark), s)
        .on_press(|s: &mut State| s.sync_page.offer = None);
    let title = |words: &str| text(words.to_owned()).font(type_::BODY).color(t.text).wrap();
    let old = s.config.sync_url.as_ref().filter(|old| **old != account.url);
    block("sync-offer")
        .role("alert")
        .child(title(w.offer))
        .child(title(&account.url))
        .children(old.map(|old| quiet(&w.offer_replaces.replace("{url}", old), dark)))
        .child(quiet(w.offer_detail, dark))
        .child(row().w_full().flex_wrap().gap(8.0).child(connect).child(dismiss))
}

/// Cloudflare の用意は PC で行い、スマホでは接続コードを貼り付けるだけにする。
fn unconnected_phone(s: &State, dark: bool) -> Vec<El> {
    let w = &s.words().sync;
    let state = quiet(if s.syncing.phase == Phase::Connecting { w.connecting } else { w.off }, dark);
    let about = block("sync-about")
        .pt(0.0)
        .child(item(w.tab, w.about, state, dark))
        .child(quiet(w.only_here, dark))
        .child(quiet(w.not_encrypted, dark));
    vec![about, paste(s, dark).child(quiet(w.all_images, dark))]
}

/// スマホで、接続コードを貼り付けるところ。うまくいかなかった理由は、ボタンの下に出す。
fn paste(s: &State, dark: bool) -> El {
    let w = &s.words().sync;
    let paste = touch(framed("paste-code", w.paste_code, dark), s).on_press(State::paste_code);
    let mut rows = block("sync-address")
        .child(quiet(&w.phone_start.replace("{show}", w.show_qr).replace("{copy}", w.copy_code), dark))
        .child(row().child(paste));
    if let Some(why) = failure(s, w.connect) {
        rows = rows.child(said("sync-failure", why, dark));
    }
    rows
}

fn unconnected(s: &State, dark: bool) -> Vec<El> {
    let w = &s.words().sync;
    let is_connecting = s.syncing.phase == Phase::Connecting;
    let state = quiet(if is_connecting { w.connecting } else { w.off }, dark);
    let about = block("sync-about")
        .pt(0.0)
        .child(item(w.tab, w.about, state, dark))
        .child(quiet(w.not_encrypted, dark))
        .child(quiet(w.no_cloud_folder, dark));

    let start = key_button(s, "sync-start", w.start, Handing::SetUp, dark);
    let r2 = framed("open-r2", w.open_r2, dark).on_press(|s: &mut State, tx: &mut Tx| s.open_page(R2, tx));
    let begin = block("sync-begin")
        .child(beside(start, w.start_detail, dark))
        .children(handed(s, dark))
        .child(beside(r2, w.needs_r2, dark));
    vec![about, begin, address(s, dark)]
}

/// 鍵を渡すボタン。つないでいる間は、どの鍵を使うことになるか、まだ決まらない。
fn key_button(s: &State, key: &'static str, label: &str, handing: Handing, dark: bool) -> El {
    framed(key, label, dark).disabled(s.syncing.phase == Phase::Connecting).on_press(
        move |s: &mut State, tx: &mut Tx| {
            s.ask_for_key(handing);
            s.hand_over_key(tx);
        },
    )
}

/// 鍵を渡すボタンの下に出す、注意と結果。
fn handed(s: &State, dark: bool) -> Vec<El> {
    let w = &s.words().sync;
    let mut rows = vec![quiet(w.key_access, dark)];
    if let Some(Copied::Key(handing)) = s.sync_page.copied {
        let copied = if handing == Handing::SetUp { w.key_copied } else { w.key_copied_here };
        rows.push(said("sync-copied", copied.to_owned(), dark));
    }
    if let Some(Failure::NotStarted(why)) = &s.sync_page.failure {
        let why = why.as_ref().map_or(w.try_again.to_owned(), |why| key_problem(why, w, w.now));
        rows.push(said("sync-not-started", why, dark));
    }
    rows
}

/// つないだ後で、鍵を Worker に入れ直すか、Cloudflare に用意し直すためのボタン。
fn keys(s: &State, dark: bool) -> El {
    let w = &s.words().sync;
    let copy = key_button(s, "copy-key", w.copy_key, Handing::Copy, dark);
    let again = key_button(s, "set-up-again", w.set_up_again, Handing::SetUp, dark);
    block("sync-keys")
        .child(beside(copy, w.copy_key_detail, dark))
        .child(beside(again, w.set_up_again_detail, dark))
        .children(handed(s, dark))
}

fn connected(s: &State, dark: bool) -> Vec<El> {
    let (t, words) = (tok::theme(dark), s.words());
    let w = &words.sync;
    let state = match s.syncing.phase {
        Phase::Syncing => w.syncing.to_owned(),
        Phase::Connecting => w.connecting.to_owned(),
        _ => match s.syncing.last {
            Some(at) => w.last.replace("{time}", &at.strftime("%Y-%m-%d %H:%M").to_string()),
            None => w.never.to_owned(),
        },
    };
    let now = touch(framed("sync-now", w.now, dark), s).on_press(State::sync_now);
    let mut head = block("sync-head").pt(0.0).pb(4.0).child(item(w.tab, &state, now, dark));
    if let Some(problem) = problem(s) {
        head = head.child(said("sync-problem", problem, dark));
        if *s.syncing.settled() == Phase::Stopped(Stopped::FolderChanged) {
            let this = touch(framed("sync-this-folder", w.use_this_folder, dark), s)
                .on_press(State::sync_this_folder);
            head = head.child(row().child(this));
            if s.sync_page.is_for_folder
                && let Some(why) = failure(s, w.use_this_folder)
            {
                head = head.child(said("sync-failure", why, dark));
            }
        }
        head = head.pb(12.0);
    }
    let mut rows = vec![head];

    if let Some(usage) = s.syncing.usage {
        let color = if nearly_full(usage) { warning(dark) } else { t.text_secondary };
        let numbers = text(usage_text(usage, words)).font(type_::LABEL).color(color).wrap();
        let title = text(w.usage_title).font(type_::BODY).color(t.text);
        rows.push(
            block("sync-numbers").gap(3.0).child(title).child(numbers).child(quiet(w.only_memoris, dark)),
        );
    }
    rows.extend(skipped(s, dark));

    let copy = touch(framed("copy-code", w.copy_code, dark), s)
        .disabled(s.syncing.account().is_none())
        .on_press(State::copy_code);
    let mut code = block("sync-code").child(beside(copy, w.code_detail, dark));
    if s.sync_page.copied == Some(Copied::Code) {
        code = code.child(said("sync-copied", w.copied.to_owned(), dark));
    }
    rows.push(code);
    if !s.is_phone {
        rows.push(phone(s, dark));
    }

    // スマホでは、「一般」の「消したメモ」から戻す
    if !s.is_phone {
        let removed = framed("open-removed", w.open_removed, dark).on_press(State::open_removed);
        rows.push(block("sync-removed").child(beside(removed, w.removed_detail, dark)));
    }

    // 「つなぎ直す」で出たり消えたりするものより上に置く。下にあると、続けて押したときに、この場所に来る
    let stop = touch(framed("sync-stop", w.stop, dark), s).on_press(State::disconnect);
    rows.push(block("sync-stopping").child(beside(stop, w.stop_detail, dark)));

    if !s.needs_key() {
        let reconnect = touch(framed("sync-reconnect", w.reconnect, dark), s).on_press(|s: &mut State| {
            let shows = s.asks_address();
            (s.sync_page.is_reconnecting, s.sync_page.failure) = (!shows, None);
        });
        rows.push(block("sync-reconnecting").child(beside(reconnect, w.reconnect_detail, dark)));
    }
    if s.asks_address() {
        if s.is_phone {
            rows.push(paste(s, dark));
        } else {
            rows.push(keys(s, dark));
            rows.push(address(s, dark));
        }
    }
    rows
}

/// スマホで読み取る QR コード。持つ人はメモを読み書きできるので、押したときだけ出す。
fn phone(s: &State, dark: bool) -> El {
    let (words, page) = (s.words(), &s.sync_page);
    let w = &words.sync;
    // 出したまま鍵が替わっても、古い鍵を見せない
    let code = s.syncing.account().filter(|_| page.shows_qr).and_then(|a| qr::view(&a.code(), w.show_qr));
    let (label, detail) =
        if code.is_some() { (words.close, w.code_detail) } else { (w.show_qr, w.show_qr_detail) };
    let show = framed("show-qr", label, dark)
        .disabled(s.syncing.account().is_none())
        .on_press(|s: &mut State| s.sync_page.shows_qr ^= true);
    let block = block("sync-phone").child(beside(show, detail, dark));
    match code {
        Some(code) => block
            .child(row().child(code.key("sync-qr")))
            .child(quiet(&w.scan_qr.replace("{paste}", w.paste_code), dark)),
        None => block,
    }
}

/// 接続先を入れる欄。うまくいかなかった理由は、その下に出す。
fn address(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), &s.words().sync);
    let field = text_input(&s.sync_page.url, type_::BODY)
        .key(FIELD)
        .label(w.url_label)
        .single_line()
        .placeholder("https://…workers.dev", t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.sync_page.url)
        .on_input_change(|s: &mut State, _| {
            s.stirred();
            // 直している間に、欄ごと消えないようにする
            s.sync_page.is_reconnecting = true;
            s.sync_page.failure = None;
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .on_submit(|s: &mut State, _: &mut Tx| s.connect_typed())
        .caret_blink(s.caret_blinks());
    let field = row()
        .grow(1.0)
        .min_w(0.0)
        .h(30.0)
        .px(10.0)
        .center_y()
        .radius(6.0)
        .fill(t.text.alpha(0.06))
        .child(field);
    let connect = framed("sync-connect", w.connect, dark).on_press(State::connect_typed);
    let mut rows = block("sync-address")
        .child(text(w.url_label).font(type_::BODY).color(t.text).wrap())
        .child(row().w_full().gap(8.0).child(field).child(connect));
    let is_shown_above =
        s.sync_page.is_for_folder && *s.syncing.settled() == Phase::Stopped(Stopped::FolderChanged);
    if let Some(why) = failure(s, w.connect).filter(|_| !is_shown_above) {
        rows = rows.child(said("sync-failure", why, dark));
    }
    let paste = framed("paste-code", w.paste_code, dark).on_press(State::paste_code);
    rows.child(beside(paste, w.have_code, dark))
}

/// 同期していないファイルと、その理由。
fn skipped(s: &State, dark: bool) -> Option<El> {
    let (t, w) = (tok::theme(dark), &s.words().sync);
    let files = &s.syncing.skipped;
    if files.is_empty() {
        return None;
    }
    let title = w.skipped.replace("{n}", &files.len().to_string());
    let title = text(title).font(type_::BODY).color(t.text).wrap();
    let mut list = block("sync-skipped").gap(3.0).child(title);
    for (path, why) in files.iter().take(SHOWN) {
        let why = match why {
            Skip::TooLarge => w.too_large,
            Skip::BadName => w.bad_name,
            Skip::SameName => w.same_name,
            Skip::NoContent => w.no_content,
            Skip::NewerKind => w.newer_kind,
        };
        list = list.child(quiet(&format!("{path} — {why}"), dark));
    }
    if files.len() > SHOWN {
        list = list.child(quiet(&w.more_skipped.replace("{n}", &(files.len() - SHOWN).to_string()), dark));
    }
    Some(list)
}

/// `key` は、前のまとまりが増えたり減ったりしても、同じものと分かるように付ける。
fn block(key: &'static str) -> El {
    col().key(key).w_full().py(12.0).gap(8.0)
}

/// ボタンと、その説明。横に並ばなければ、説明を下に送る。`grow` は `flex_basis` を 0 に戻すので、先に書く。
fn beside(button: El, detail: &str, dark: bool) -> El {
    let detail = quiet(detail, dark).grow(1.0).flex_basis(170.0).min_w(0.0);
    row().w_full().flex_wrap().gap(8.0).center_y().child(button).child(detail)
}

fn quiet(words: &str, dark: bool) -> El {
    text(words.to_owned()).font(type_::LABEL).color(tok::theme(dark).text_secondary).wrap()
}

/// 頼んだことの結果や、止まった理由。
fn said(key: &'static str, words: String, dark: bool) -> El {
    text(words).key(key).role("alert").font(type_::LABEL).color(tok::theme(dark).text).wrap()
}

/// 止まっているなら、何が起きたかと、次にすること。
fn problem(s: &State) -> Option<String> {
    let (phase, w) = (s.syncing.settled(), &s.words().sync);
    if s.is_phone {
        let fix = match phase {
            Phase::NoKey(why) => paste_again_for(why, w),
            Phase::Stopped(why) => paste_again(why, w),
            _ => None,
        };
        if fix.is_some() {
            return fix;
        }
    }
    Some(match phase {
        Phase::Off | Phase::Connecting | Phase::NotConnected(_) | Phase::Ready | Phase::Syncing => {
            return None;
        }
        Phase::Broken => w.broken.to_owned(),
        Phase::NoKey(why) => key_problem(why, w, w.now),
        Phase::Stopped(why) => stop(why, w, w.copy_key, w.now),
    })
}

fn is_wrong_key(why: &Stopped) -> bool {
    matches!(why, Stopped::Unauthorized | Stopped::Misconfigured)
}

/// 鍵のことで止まった理由と、直し方。`copy` は鍵をコピーするボタン、`retry` は直した後に押すボタン。
fn fix_key(why: &str, w: &SyncWords, copy: &str, retry: &str) -> String {
    let fix = w.fix_key.replace("{paste}", w.paste_code).replace("{copy}", copy).replace("{retry}", retry);
    followed(why, &fix)
}

/// スマホで、鍵が違うときの直し方。鍵はスマホでは作らず、Worker の鍵も直さない。
fn paste_again(why: &Stopped, w: &SyncWords) -> Option<String> {
    match why {
        Stopped::Unauthorized => Some(followed(w.wrong_key, &phone_fix(w))),
        Stopped::Misconfigured => Some(w.server_without_key.to_owned()),
        _ => None,
    }
}

/// スマホで、鍵をなくしたか、壊れたときの直し方。
fn paste_again_for(why: &KeyProblem, w: &SyncWords) -> Option<String> {
    matches!(why, KeyProblem::Missing | KeyProblem::Damaged).then(|| phone_fix(w))
}

fn phone_fix(w: &SyncWords) -> String {
    w.phone_fix_key.replace("{copy}", w.copy_code).replace("{paste}", w.paste_code)
}

/// 2 つの文を続ける。全角の句点の後には、空白を入れない。
fn followed(first: &str, next: &str) -> String {
    let space = if first.ends_with('。') { "" } else { " " };
    format!("{first}{space}{next}")
}

fn stop(why: &Stopped, w: &SyncWords, copy: &str, retry: &str) -> String {
    match why {
        Stopped::Offline => w.offline,
        Stopped::Curl(why) => {
            let words = if *why == CurlProblem::Missing { w.no_curl } else { w.old_curl };
            return words.replace("{version}", &min_curl());
        }
        Stopped::Unauthorized => return fix_key(w.wrong_key, w, copy, retry),
        Stopped::Misconfigured => return fix_key(w.server_without_key, w, copy, retry),
        Stopped::NewerServer => w.newer_server,
        Stopped::DailyLimit => w.daily_limit,
        Stopped::Full => w.full,
        Stopped::FolderMissing => w.folder_missing,
        Stopped::FolderChanged => w.folder_changed,
        Stopped::SettingsInside => w.settings_inside,
        Stopped::ManyGone(_) => w.many_gone,
        Stopped::Disk(e) => return with(w.disk, e),
        Stopped::Server(code) => return w.server.replace("{code}", &code.to_string()),
    }
    .to_owned()
}

fn min_curl() -> String {
    format!("{}.{}", MIN_CURL.0, MIN_CURL.1)
}

fn key_problem(why: &KeyProblem, w: &SyncWords, retry: &str) -> String {
    match why {
        KeyProblem::Unavailable(e) => return with(w.key_unavailable, e),
        KeyProblem::Denied => w.key_denied,
        KeyProblem::Damaged => return fix_key(w.key_damaged, w, w.copy_key, retry),
        KeyProblem::Missing => return fix_key(w.key_missing, w, w.copy_key, retry),
    }
    .to_owned()
}

/// つなげなかった理由。`retry` は、直した後に押すボタン。
fn failure(s: &State, retry: &str) -> Option<String> {
    let words = s.words();
    let w = &words.sync;
    let copy = if s.is_connected() { w.copy_key } else { w.start };
    if let Some(Failure::NotConnected(why)) = s.sync_page.failure.as_ref().filter(|_| s.is_phone) {
        let fix = match why {
            NotConnected::Server(why) => paste_again(why, w),
            NotConnected::Key(why) => paste_again_for(why, w),
            _ => None,
        };
        if fix.is_some() {
            return fix;
        }
    }
    let why = match s.sync_page.failure.as_ref()? {
        Failure::NotStarted(_) => return None,
        Failure::NotACode => w.not_a_code,
        Failure::NotALink => return Some(w.bad_link.replace("{show}", w.show_qr)),
        Failure::Url(BadUrl::NotHttps) => w.not_https,
        Failure::Url(BadUrl::Dashboard) => w.dashboard,
        Failure::Url(BadUrl::NotAUrl) => w.not_a_url,
        Failure::NotConnected(why) => match why {
            NotConnected::Server(Stopped::Offline) => w.cannot_reach,
            NotConnected::Server(Stopped::Server(code)) => {
                return Some(with(w.cannot_reach, &format!("HTTP {code}")));
            }
            NotConnected::Server(why) => return Some(stop(why, w, copy, retry)),
            NotConnected::Key(KeyProblem::Missing | KeyProblem::Damaged) if !s.is_connected() => w.no_key_yet,
            NotConnected::Key(why @ (KeyProblem::Denied | KeyProblem::Unavailable(_)))
                if s.is_connected() =>
            {
                return Some(followed(&key_problem(why, w, retry), w.stop_first));
            }
            NotConnected::Key(why) => return Some(key_problem(why, w, retry)),
            NotConnected::Settings(e) => return Some(with(words.config_not_saved, e)),
            NotConnected::SettingsInside => w.settings_inside,
            NotConnected::Broken => w.try_again,
        },
    };
    Some(why.to_owned())
}

/// 本文の右下に出す、使用量か、止まっている理由。`room` は、`name` で始まる `line` と合わせて使える幅。
pub(super) fn status(s: &State, room: f32, name: &str, line: &str, dark: bool) -> Option<El> {
    if !s.is_connected() {
        return None;
    }
    const PADDING: f32 = 8.0;
    let (t, words) = (tok::theme(dark), s.words());
    let width = |words: &str| rune::text::measure(words, &[], type_::LABEL, None).0;
    let fits = |left: &str, right: &str| width(left) + width(right) + 2.0 * PADDING <= room;
    let (label, is_warning) = match stopped_briefly(s.syncing.settled(), &words.sync) {
        Some((why, waits_for_person)) => (why.to_owned(), waits_for_person),
        None => {
            let usage = s.syncing.usage?;
            let has_skipped = !s.syncing.skipped.is_empty();
            // 入りきらなければ上限を省き、それでも足りなければ、文字数などのほうを切る
            let (full, short) = (usage_text(usage, words), usage_short(usage, words));
            let label = if fits(line, &full) { full } else { short };
            if !fits(name, &label) && !has_skipped {
                return None;
            }
            (label, nearly_full(usage) || has_skipped)
        }
    };
    // 止まっていることと、同期していないファイルがあることは、狭くても分かるようにする
    let shown = if fits(name, &label) { label.clone() } else { "!".to_owned() };
    let color = if is_warning { warning(dark) } else { t.text_secondary };
    Some(
        touch(row().h(26.0), s)
            .key("sync-usage")
            .role("button")
            .label(label)
            .px(PADDING)
            .center_y()
            .radius(6.0)
            .hover(t.hover)
            .child(text(shown).font(type_::LABEL).color(color))
            .on_press(|s: &mut State, tx: &mut Tx| match s.syncing.settled() {
                Phase::Stopped(Stopped::ManyGone(_)) => s.ask_many_gone(),
                _ => s.open_sync_page(tx),
            }),
    )
}

/// 止まっている理由と、使う人が何かするまで続かないか。
fn stopped_briefly(phase: &Phase, w: &SyncWords) -> Option<(&'static str, bool)> {
    Some(match phase {
        Phase::Off | Phase::Connecting | Phase::NotConnected(_) | Phase::Ready | Phase::Syncing => {
            return None;
        }
        Phase::NoKey(_) => (w.short_no_key, true),
        Phase::Broken => (w.short_stopped, false),
        Phase::Stopped(why) => match why {
            Stopped::Offline => (w.short_offline, false),
            Stopped::Curl(CurlProblem::Missing) => (w.short_no_curl, true),
            Stopped::Curl(CurlProblem::TooOld) => (w.short_old_curl, true),
            Stopped::Unauthorized => (w.short_wrong_key, true),
            Stopped::DailyLimit => (w.short_daily_limit, false),
            Stopped::Full => (w.short_full, true),
            Stopped::ManyGone(_) => (w.short_many_gone, true),
            Stopped::Server(_) => (w.short_stopped, false),
            Stopped::Misconfigured
            | Stopped::NewerServer
            | Stopped::FolderMissing
            | Stopped::FolderChanged
            | Stopped::SettingsInside
            | Stopped::Disk(_) => (w.short_stopped, true),
        },
    })
}

/// 注意の色。どちらの背景でも読める濃さにする。
fn warning(dark: bool) -> Color {
    if dark { oklch(0.76, 0.14, 60.0) } else { oklch(0.52, 0.14, 45.0) }
}

/// 端数は切り捨てる。上限に届く前に、届いたようには見せない。
pub(super) fn usage_text(usage: Usage, w: &Words) -> String {
    filled(w.sync.usage, w.sync.under_mb, usage, &w.sync)
}

/// 上限を省いた、短い形。
fn usage_short(usage: Usage, w: &Words) -> String {
    let under = format!("< {}", w.sync.mb.replace("{n}", "1"));
    filled(w.sync.usage_short, &under, usage, &w.sync)
}

fn filled(form: &str, under_mb: &str, usage: Usage, w: &SyncWords) -> String {
    let mb = |bytes: u64| match bytes / 1_000_000 {
        0 => under_mb.to_owned(),
        n => w.mb.replace("{n}", &n.to_string()),
    };
    let gb = |bytes: u64| {
        let tenths = bytes / 100_000_000;
        w.gb.replace("{n}", &format!("{}{}{}", tenths / 10, w.decimal, tenths % 10))
    };
    let notes = if usage.notes < NOTES_LIMIT { mb(usage.notes) } else { gb(usage.notes) };
    let images = if usage.images < 100_000_000 { mb(usage.images) } else { gb(usage.images) };
    form.replace("{notes}", &notes).replace("{images}", &images)
}

/// どちらかが、上限の 8 割に達した。
pub(super) fn nearly_full(usage: Usage) -> bool {
    usage.notes >= NOTES_LIMIT / 10 * 8 || usage.images >= IMAGES_LIMIT / 10 * 8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::sync::{EVERY, LAST_CHANCE};
    use crate::i18n::Lang;
    use crate::sync::fake::{MAX_IMAGES_TOTAL_BYTES, MAX_NOTES_TOTAL_BYTES};
    use crate::sync::{KEEP_REMOVED_DAYS, MAX_IMAGE_BYTES, MAX_NOTE_BYTES, REMOVED_MARK, new_key};

    const README_EN: &str = include_str!("../../README.md");
    const README_JA: &str = include_str!("../../README.ja.md");
    const README_WORKER: &str = include_str!("../../cloudflare/README.md");

    /// ブラウザを開けなければ、自分で開けるように、そのページを伝える。次に開けたら、消す。
    #[test]
    fn a_page_that_cannot_be_opened_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::start(dir.path().join("cfg"), &["ja-JP".to_owned()]);
        s.notice = None;
        s.page_opened(R2, Err(OpenUrlError::Failed("理由".into())));
        assert_eq!(s.notice, Some(Notice::PageNotOpened(R2.into())));
        s.page_opened(R2, Ok(()));
        assert_eq!(s.notice, None);
        // ほかの知らせには触らない
        s.notice = Some(Notice::NotUtf8);
        s.page_opened(R2, Ok(()));
        assert_eq!(s.notice, Some(Notice::NotUtf8));
    }

    /// README と `cloudflare/README.md` の上限の表が、コードと同じ。Worker の定数も同じ。
    #[test]
    fn readme_states_the_limits() {
        let worker = include_str!("../../cloudflare/src/store.ts").replace('_', "");
        for (name, value) in [
            ("MAX_NOTE_BYTES", MAX_NOTE_BYTES),
            ("MAX_IMAGE_BYTES", MAX_IMAGE_BYTES),
            ("MAX_NOTES_TOTAL_BYTES", MAX_NOTES_TOTAL_BYTES),
            ("MAX_IMAGES_TOTAL_BYTES", MAX_IMAGES_TOTAL_BYTES),
            ("KEEP_DELETED_DAYS", KEEP_REMOVED_DAYS.unsigned_abs()),
        ] {
            let line = format!("export const {name} = {value};").replace('_', "");
            assert!(worker.contains(&line), "{line}");
        }

        let mb = |bytes: u64| format!("{} MB", bytes as f64 / 1e6);
        let gb = |bytes: u64| format!("{} GB", bytes as f64 / 1e9);
        let (note, image) = (mb(MAX_NOTE_BYTES), mb(MAX_IMAGE_BYTES));
        let (notes, images) = (gb(MAX_NOTES_TOTAL_BYTES), gb(MAX_IMAGES_TOTAL_BYTES));
        let (plan, free, days) = (gb(NOTES_LIMIT), gb(IMAGES_LIMIT), KEEP_REMOVED_DAYS);
        let en = [
            format!("| One note | {note} | Memoris |"),
            format!("| One picture | {image} | Memoris |"),
            format!(
                "| All notes together | {notes} | Memoris, to stop before the {plan} of Cloudflare's free plan |"
            ),
            format!("| All pictures together | {images} | Memoris, to stop before R2's free {free} |"),
            format!("| Deleted notes and pictures | kept {days} days | Memoris |"),
        ];
        let ja = [
            format!("| メモ 1 件 | {note} | Memoris |"),
            format!("| 画像 1 枚 | {image} | Memoris |"),
            format!("| メモの合計 | {notes} | Memoris（Cloudflare の無料プランの {plan} の手前で止める） |"),
            format!("| 画像の合計 | {images} | Memoris（R2 の無料枠 {free} の手前で止める） |"),
            format!("| 消したメモと画像 | {days} 日残す | Memoris |"),
        ];
        for (readme, rows) in [(README_EN, &en), (README_WORKER, &en), (README_JA, &ja)] {
            for row in rows {
                assert!(readme.lines().any(|line| line == row), "{row}");
            }
        }
    }

    /// 表の外に書いた数と、控えの名前も、コードと同じ。
    #[test]
    fn readme_repeats_the_numbers_of_the_code() {
        let gb = |bytes: u64| format!("{} GB", bytes as f64 / 1e9);
        let (notes, free) = (gb(NOTES_LIMIT), gb(IMAGES_LIMIT));
        let (days, quit) = (KEEP_REMOVED_DAYS, LAST_CHANCE.as_secs());
        // 色が変わる割合は、定数がないので、動きで確かめる
        let percent = 80;
        for (limit, usage) in [
            (NOTES_LIMIT, (|n| Usage { notes: n, images: 0 }) as fn(u64) -> Usage),
            (IMAGES_LIMIT, |n| Usage { notes: 0, images: n }),
        ] {
            assert!(nearly_full(usage(limit / 100 * percent)));
            assert!(!nearly_full(usage(limit / 100 * percent - 1)));
        }
        assert!((EVERY - 60.0).abs() < f64::EPSILON, "README の「1 分ごと」を直す");
        let index = include_str!("../../cloudflare/src/index.ts");
        let min_key = index.split_once("const MIN_KEY_CHARS = ").unwrap().1.split_once(';').unwrap().0;
        let made = new_key().len();
        let removed = REMOVED_MARK.trim_start();
        let (conflict_en, conflict_ja) = (Lang::En.words().conflict_label, Lang::Ja.words().conflict_label);

        let curl = min_curl();

        let en = [
            format!("`curl`, version {curl} or later"),
            format!("free up to {free}"),
            "every minute".to_owned(),
            format!("at most {quit} seconds"),
            format!("`name ({conflict_en} date time).md`"),
            format!("Cloudflare keeps them for {days} days"),
            format!("at least {days} days"),
            format!("`name {removed}date time).md`"),
            format!("also keeps deleted files for {days} days"),
            format!("frees space {days} days later"),
            format!("from {percent}% of {notes} or {free}"),
        ];
        // 数で始まる句は、前に数字が増えても分かるように、前の 1 文字も入れる
        let ja = [
            format!("`curl` {curl} 以降"),
            format!("。{free} まで無料"),
            " 1 分ごと".to_owned(),
            format!("最長 {quit} 秒"),
            format!("`名前 ({conflict_ja} 日時).md`"),
            format!("Cloudflare には {days} 日残ります"),
            format!("少なくとも {days} 日残ります"),
            format!("`名前 {removed}日時).md`"),
            format!("サーバーにも {days} 日残ります"),
            format!("、{days} 日後に空きます"),
            format!("、{notes} か {free} の {percent}% を超えると"),
        ];
        let worker = [
            format!("free up to {free}"),
            format!("for {days} days as well"),
            format!("comes back {days} days later"),
            format!("at {notes} Cloudflare refuses"),
            format!("at least {min_key} characters"),
            format!("a {made}-character one"),
        ];
        for (readme, phrases) in [(README_EN, &en[..]), (README_JA, &ja[..]), (README_WORKER, &worker[..])] {
            for phrase in phrases {
                assert!(readme.contains(phrase), "{phrase}");
            }
        }
    }

    /// README に書いたボタンの名前が、画面と同じ。
    #[test]
    fn readme_names_the_buttons_as_the_screen_does() {
        for (readme, lang) in [(README_EN, Lang::En), (README_JA, Lang::Ja), (README_WORKER, Lang::En)] {
            let (words, w) = (lang.words(), &lang.words().sync);
            let mut names = vec![w.open_r2, w.start, w.connect, w.copy_code, w.paste_code];
            if readme == README_WORKER {
                names.extend([w.reconnect, w.copy_key]);
            } else {
                names.extend([w.use_this_folder, w.open_removed, w.stop, w.now]);
                names.extend([words.delete_everywhere, words.restore_from_server]);
            }
            for name in names {
                assert!(readme.contains(&format!("**{name}**")), "{name}");
            }
        }
    }

    #[test]
    fn the_usage_is_short_and_never_says_more_than_is_used() {
        let ja = |notes, images| usage_text(Usage { notes, images }, Lang::Ja.words());
        for (notes, images, want) in [
            (12_300_000, 310_000_000, "メモ 12 MB / 1 GB · 画像 0.3 GB / 10 GB"),
            (0, 999_999, "メモ 1 MB 未満 / 1 GB · 画像 1 MB 未満 / 10 GB"),
            (1_000_000, 99_999_999, "メモ 1 MB / 1 GB · 画像 99 MB / 10 GB"),
            (999_999_999, 100_000_000, "メモ 999 MB / 1 GB · 画像 0.1 GB / 10 GB"),
            (1_060_000_000, 9_990_000_000, "メモ 1.0 GB / 1 GB · 画像 9.9 GB / 10 GB"),
        ] {
            assert_eq!(ja(notes, images), want);
        }
        let short = |usage| usage_short(usage, Lang::Ja.words());
        assert_eq!(short(Usage { notes: 0, images: 999_999 }), "メモ < 1 MB · 画像 < 1 MB");
        assert_eq!(short(Usage { notes: 12_300_000, images: 310_000_000 }), "メモ 12 MB · 画像 0.3 GB");
        // 小数点の書き方は、言語に合わせる
        let usage = Usage { notes: 12_300_000, images: 310_000_000 };
        assert!(usage_text(usage, Lang::De.words()).contains("0,3 GB"));
        assert!(usage_text(usage, Lang::Fr.words()).contains("0,3 Go"));
        assert!(usage_text(usage, Lang::En.words()).contains("0.3 GB"));
    }

    #[test]
    fn eighty_percent_of_either_is_nearly_full() {
        for (notes, images, want) in
            [(799_999_999, 7_999_999_999, false), (800_000_000, 0, true), (0, 8_000_000_000, true)]
        {
            assert_eq!(nearly_full(Usage { notes, images }), want, "{notes} {images}");
        }
    }
}
