//! アプリの状態と、メモの切り替え。
use super::find::Find;
use super::fonts::FontPage;
use super::images::Images;
use super::naming::Naming;
use super::phone_settings::DailyField;
use super::popup::Popup;
use super::renaming::Dated;
use super::settings::{Choice, Tab};
use super::settings_sync::SyncPage;
use super::sync::{BASES, Syncing};
use super::table::Tables;
use super::trash::{Picked, Trash};
use super::update::Updates;
use super::watch::Watch;
use super::within::Within;
use crate::i18n::{Lang, Words};
use crate::store::{
    self, Autosave, Config, DiskState, Document, MergeOptions, OpenError, Pins, Recent, SaveOutcome,
};
use crate::sync::{Bases, Removed, is_synced_note};
use jiff::civil::{Date, DateTime};
use rune::{AppHandle, FileDialogOptions, Latest, TextEdit, Tx, Waker, WindowHandle};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// 画面の上に出す知らせ。
#[derive(Debug, PartialEq)]
pub enum Notice {
    SaveFailed(String),
    /// 題名に合わせて名前を変えられなかった。本文は前の名前で保存してある。
    RenameFailed(String),
    OpenFailed(String),
    /// ブラウザで開けなかったページの URL。
    PageNotOpened(String),
    NotUtf8,
    Conflict(PathBuf),
    /// ファイルに保存できないまま離れたので、手元の内容をこの控えに残した。
    Kept(PathBuf),
    /// 同期が、手元の内容をこの控えに残した。
    SyncConflict(PathBuf),
    Deleted,
    /// メモを消せなかった。
    NotDeleted(String),
    /// 消したメモを戻せなかった。
    NotRestored(String),
    FolderMissing(PathBuf),
    ConfigError(String),
    ConfigNotSaved(String),
    PinFailed(String),
    ImageFailed(String),
    ImageNotCopied(String),
    /// 開いているメモが、ほかの端末で消された。
    RemovedElsewhere,
    /// 同期はやめたが、鍵が保管場所に残っているかもしれない。
    KeyNotForgotten(String),
    /// 接続先も鍵も、消せなかった。
    NotDisconnected {
        url: String,
        key: String,
    },
}

pub struct State {
    /// スマホの配置にする。OS でなく、これだけを見て分ける。
    pub is_phone: bool,
    /// フォルダを選ぶ前は None。
    pub doc: Option<Document>,
    /// 編集中の本文。保存するときに `doc.text` へ写す。
    pub edit: TextEdit,
    pub config: Config,
    pub recent: Recent,
    /// 前に見ていたメモと、戻る前に見ていたメモ。どちらも最後が新しい。
    pub(super) trail: (Vec<PathBuf>, Vec<PathBuf>),
    pub pins: Pins,
    /// 画面に出すピン留め。`pins` のうち、ファイルがあるもの。
    pub pinned: Vec<(PathBuf, String)>,
    /// 最近開いたファイルのパスと題名。`recent` と同じ順で、ピン留めしたものは除く。
    pub titles: Vec<(PathBuf, String)>,
    pub notice: Option<Notice>,
    pub lang: Lang,
    pub(super) autosave: Autosave,
    /// 前のフレームから本文が変わった。
    touched: bool,
    /// 外で変わったかもしれない。変換中は確かめずに待つ。
    check: bool,
    /// 保存に失敗したとき、次に試す時刻。
    retry: Option<f64>,
    /// 外の変更が書き終わるのを、初めて待った時刻。
    deferred: Option<f64>,
    /// 待たずに、控えにしてでも保存する。
    hurries: bool,
    /// メモを離れるか、終了するところ。
    leaves: bool,
    /// 本文を入れ替えた回数。前の本文での位置を、使わないようにする。
    pub(super) swaps: u64,
    pub(super) clock: f64,
    /// スマホで、本文と設定のページの時計に足す秒数。
    lags: [f64; 2],
    /// 入力やキャレットの移動があった。
    stirred: bool,
    /// キャレットの点滅を止める時刻。点滅のたびの描き直しをなくし、待機中の CPU を 0 にする。
    caret_rests: f64,
    /// 前のフレームの、本文と表のセルの版。
    revisions: (u64, u64),
    /// 入力が続いているとみなす終わりの時刻。
    typing_until: f64,
    /// 保存できないまま終了しようとして、確認を出している。
    pub quitting: bool,
    /// 保存せずに終了すると決めた。
    discard: bool,
    /// 外で消されたことを受け入れた。離れるときに作り直さない。
    pub(super) let_go: bool,
    pub(super) naming: Naming,
    pub sidebar_open: bool,
    pub find: Find,
    pub within: Within,
    pub tables: Tables,
    /// 本文の上に開いている、絵文字かキーの一覧。
    pub(super) popup: Option<Popup>,
    pub(super) images: Images,
    /// メモを探す一覧のための、フォルダの中のメモ。
    pub(super) listing: Latest<Vec<(PathBuf, String)>>,
    /// 選ばずに写した行。貼るときは、行の途中に割り込ませない。
    pub(super) copied_line: Option<String>,
    watch: Option<Watch>,
    pub(super) config_dir: PathBuf,
    /// OS の優先順の言語。
    pub(super) languages: Vec<String>,
    pub updates: Updates,
    pub syncing: Syncing,
    pub settings_tab: Tab,
    pub(super) sync_page: SyncPage,
    pub(super) daily_field: DailyField,
    /// 設定の窓で、書体を選んでいる間だけある。
    pub(super) fonts: Option<FontPage>,
    /// スマホの設定で、選択肢を並べている項目。
    pub(super) choosing: Option<Choice>,
    /// 設定の窓で、まとめて題名に合わせるメモ。
    pub(super) dated: Dated,
    /// 開いたことのある設定の窓。
    pub(super) settings: Option<WindowHandle>,
    pub(super) handle: Option<AppHandle<State>>,
    /// スマホの一覧で、「消す」を出している行。
    pub(super) picked: Option<Picked>,
    /// 設定で「消したメモ」を見ている間だけある。
    pub(super) trash: Option<Trash>,
    /// 消したばかりで、「元に戻す」を出しているメモ。
    pub(super) undo: Option<Removed>,
    /// スマホで、アプリを離れた時刻。
    pub(super) away_since: Option<SystemTime>,
    /// 本体の窓。できたときに入る。
    pub(super) window: Option<WindowHandle>,
}

/// 保存に失敗したあと、次に試すまでの秒数。
const RETRY: f64 = 5.0;
/// 外の変更が書き終わったかを、次に確かめるまでの秒数。
const MERGE_RETRY: f64 = 0.5;
/// 外の変更が書き終わるのを、待つ秒数。過ぎたら、控えを残す。
const MERGE_WAIT: f64 = 10.0;
/// 何もしないとき、キャレットの点滅を止めるまでの秒数。
const CARET_REST: f64 = 5.0;
/// 入力が止まってから、綴りを確かめるまでの秒数。
const SPELL_REST: f64 = 0.5;

/// あればサイドバーを閉じて始める、空のファイル。
const CLOSED: &str = "sidebar-closed";

impl State {
    /// `languages` は OS の優先順。
    pub fn start(config_dir: PathBuf, languages: &[String]) -> State {
        let mut s = State::load(config_dir, languages);
        s.open_first(State::resume);
        s
    }

    /// 設定と履歴を読んだだけの状態。
    pub(super) fn load(config_dir: PathBuf, languages: &[String]) -> State {
        let (config, error) = match Config::load(&config_dir.join("config.toml")) {
            Ok(config) => (config, None),
            Err(e) => (Config::default(), Some(Notice::ConfigError(e))),
        };
        let lang = config.language.as_ref().map_or_else(|| Lang::pick(languages), |l| Lang::pick(&[l]));
        let mut recent = Recent::load(config_dir.join("recent.txt"));
        recent.prune(None);
        let pins = Pins::load(config_dir.join("pinned.txt"));
        let edit = TextEdit::new("");
        let daily_field = DailyField::new(&config.daily);
        State {
            is_phone: false,
            doc: None,
            edit,
            config,
            recent,
            trail: Default::default(),
            pins,
            pinned: vec![],
            titles: vec![],
            notice: error,
            lang,
            autosave: Autosave::default(),
            touched: false,
            check: false,
            retry: None,
            deferred: None,
            hurries: false,
            leaves: false,
            swaps: 0,
            clock: 0.0,
            lags: [0.0; 2],
            stirred: true,
            caret_rests: 0.0,
            revisions: (0, 0),
            typing_until: 0.0,
            quitting: false,
            discard: false,
            let_go: false,
            naming: Naming::default(),
            sidebar_open: !config_dir.join(CLOSED).exists(),
            find: Find::default(),
            within: Within::default(),
            tables: Tables::default(),
            popup: None,
            images: Images::default(),
            listing: Latest::default(),
            copied_line: None,
            watch: None,
            config_dir,
            languages: languages.to_owned(),
            updates: Updates::default(),
            syncing: Syncing::default(),
            settings_tab: Tab::default(),
            sync_page: SyncPage::default(),
            daily_field,
            fonts: None,
            choosing: None,
            dated: Dated::default(),
            settings: None,
            handle: None,
            picked: None,
            trash: None,
            undo: None,
            away_since: None,
            window: None,
        }
    }

    /// メモのフォルダがあれば、`open` で最初のメモを開く。
    pub(super) fn open_first(&mut self, open: impl FnOnce(&mut State)) {
        self.prune_list();
        match &self.config.folder {
            Some(folder) if !folder.is_dir() => self.notice = Some(Notice::FolderMissing(folder.clone())),
            Some(_) => open(self),
            None => {}
        }
        self.take_unseen_copies();
    }

    pub fn words(&self) -> &'static Words {
        self.lang.words()
    }

    /// 最後のメモを開く。なければ新しいメモで書き始められるようにする。
    fn resume(&mut self) {
        if let Some(last) = self.recent.entries().first().cloned() {
            self.open_path(&last);
        }
        if self.doc.is_none() {
            self.new_note();
        }
    }

    pub fn open_path(&mut self, path: &Path) {
        // 開いているメモを選んだのなら、離れるときに名前が変わっても、同じメモを開く。
        let own = !self.is_new_note() && self.doc.as_ref().is_some_and(|d| d.path == path);
        self.switch(|s| Document::open(s.doc.as_ref().filter(|_| own).map_or(path, |d| &d.path)));
        if self.is_phone {
            // 読むことが多いので、押すまでキーボードを出さない。
            self.stop_writing();
        }
    }

    pub fn open_today(&mut self, date: Date) {
        self.open_today_quietly(date);
        if self.is_phone {
            self.start_below_title();
        }
    }

    /// 題名の下に行を足さずに、今日のノートを開く。
    pub(super) fn open_today_quietly(&mut self, date: Date) {
        let Some(folder) = self.config.folder.clone() else { return };
        self.switch(|s| store::daily_note(&folder, &s.config.daily, date));
    }

    pub fn new_note(&mut self) {
        let Some(folder) = self.config.folder.clone() else { return };
        self.switch(|s| {
            // すべてのファイルは読まず、一覧の題名とファイルの名前とだけ比べる。
            let taken = s.titles.iter().chain(&s.pinned).map(|(_, title)| title.as_str());
            let title = store::untitled(&folder, s.words().untitled, taken, None);
            Ok(store::new_note(&folder, &title))
        });
    }

    /// 題名を決めて作る。名前を付けたので、本文を書く前からファイルにする。
    pub(super) fn new_named_note(&mut self, title: &str) {
        let Some(folder) = self.config.folder.clone() else { return };
        self.switch(|_| Ok(store::named_note(&folder, title)));
        self.save();
    }

    /// 今のメモを保存してから切り替える。保存できなければ、内容を失わないよう切り替えない。
    fn switch(&mut self, open: impl FnOnce(&State) -> Result<Document, OpenError>) {
        if let Some(from) = self.replace_doc(open) {
            self.trail.1.clear();
            // 何も書かずに離れた新しいメモには、戻れない。
            if from.is_file() {
                self.trail.0.push(from);
            }
        }
    }

    /// 前に見ていたメモに戻る。`forward` なら、戻る前のメモに進む。なくなったメモは飛ばす。
    pub fn travel(&mut self, forward: bool) {
        // 名前が変わっただけのメモを、なくなったものとして飛ばさない。
        self.follow_moves();
        let Some(from) = self.doc.as_ref().map(|d| d.path.clone()) else { return };
        loop {
            let (back, ahead) = &mut self.trail;
            let Some(to) = (if forward { &mut *ahead } else { &mut *back }).pop() else { return };
            if to == from || !to.is_file() {
                continue;
            }
            if let Some(from) = self.replace_doc(|_| Document::open(&to)) {
                let (back, ahead) = &mut self.trail;
                if from.is_file() {
                    (if forward { back } else { ahead }).push(from);
                }
            } else {
                // 今のメモを保存できないときなど。あとでもう一度試せるようにする。
                let (back, ahead) = &mut self.trail;
                (if forward { ahead } else { back }).push(to);
            }
            return;
        }
    }

    /// 別のメモに替えたら、離れたメモのパスを返す。離れるときに名前が変わっていれば、新しいほう。
    fn replace_doc(&mut self, open: impl FnOnce(&State) -> Result<Document, OpenError>) -> Option<PathBuf> {
        self.leave();
        if self.is_dirty() {
            return None;
        }
        match open(self) {
            // もう開いているなら、キャレットと取り消しの履歴を残す。
            Ok(doc) if self.doc.as_ref().is_some_and(|d| d.path == doc.path && d.text == doc.text) => {
                self.show_page();
                self.focus_editor();
                None
            }
            Ok(doc) => {
                // 控えを残した知らせと、離れたメモの名前の知らせは、読んで閉じるまで出しておく。
                if !matches!(
                    self.notice,
                    Some(
                        Notice::Conflict(_)
                            | Notice::Kept(_)
                            | Notice::SyncConflict(_)
                            | Notice::RenameFailed(_)
                    )
                ) {
                    self.notice = None;
                }
                let from = self.doc.as_ref().map(|d| d.path.clone()).filter(|path| *path != doc.path);
                self.show_page();
                self.show(doc);
                from
            }
            Err(OpenError::NotUtf8) => {
                self.notice = Some(Notice::NotUtf8);
                None
            }
            Err(OpenError::Io(e)) => {
                self.notice = Some(Notice::OpenFailed(e.to_string()));
                self.prune_list();
                None
            }
        }
    }

    /// 続きを本文に書けるようにする。スマホの一覧の裏にある本文には、書けない。
    pub(super) fn focus_editor(&mut self) {
        // 表の中で書いていたなら、そのセルに戻る。
        let in_cell = self.tables.cell.is_some();
        let is_shown = !(self.is_phone && self.sidebar_open);
        self.edit.focused = is_shown && !in_cell;
        self.tables.edit.focused = is_shown && in_cell;
        self.find.query.focused = false;
        self.find.query.finish_composition();
        self.within.query.focused = false;
        self.within.query.finish_composition();
        self.within.replacement.focused = false;
        self.within.replacement.finish_composition();
    }

    /// 本文でなく、検索の欄で打っているなら、その欄。
    pub(super) fn field(&mut self) -> Option<&mut TextEdit> {
        let Within { query, replacement, .. } = &mut self.within;
        [&mut self.find.query, query, replacement].into_iter().find(|query| query.focused)
    }

    /// どこかで文字を変換している。確定するまで、開いているメモを変えない。
    pub(super) fn is_composing_anywhere(&self) -> bool {
        let popup = self.popup.as_ref().and_then(Popup::query);
        let fields = [&self.find.query, &self.within.query, &self.within.replacement];
        self.is_composing()
            || fields.into_iter().chain(popup).any(TextEdit::is_composing)
            || self.fonts.as_ref().is_some_and(FontPage::is_composing)
            || self.sync_page.is_composing()
            || self.daily_field.is_composing()
    }

    fn show(&mut self, mut doc: Document) {
        doc.conflict_label = self.words().conflict_label;
        self.tables = Tables::default();
        self.swaps += 1;
        self.deferred = None;
        self.images.forget();
        self.edit = TextEdit::new(doc.text.clone());
        // 新しいメモは、そのまま題名を打てるように、見出しの文字を選んでおく。
        let from = if doc.starter().is_some() { store::HEADING.len() } else { doc.text.len() };
        self.edit.set_selection(from, doc.text.len());
        self.focus_editor();
        let exists = doc.path.is_file();
        self.doc = Some(doc);
        self.enter_table_at_caret();
        self.let_go = false;
        self.find.jumped = None;
        self.within.open = false;
        self.undo = None;
        self.follow();
        if exists {
            self.note_is_there();
            self.remember();
        }
        self.watch_name();
    }

    pub fn start_watching(&mut self, wake: Waker) {
        self.find.set_waker(wake.clone());
        self.images.set_waker(wake.clone());
        self.listing.set_waker(wake.clone());
        self.dated.set_waker(wake.clone());
        self.updates.set_waker(wake.clone());
        self.syncing.set_waker(wake.clone());
        self.check_on_launch();
        self.watch = Some(Watch::new(move || wake()));
        self.follow();
    }

    fn follow(&mut self) {
        if let (Some(watch), Some(doc)) = (&mut self.watch, &self.doc) {
            watch.follow(&doc.path);
        }
    }

    /// 履歴の先頭に入れる。履歴が書けなくても、編集は続けられる。
    pub(super) fn remember(&mut self) {
        // このメモが、名前の変わったメモの前の名前を使っていることもある。
        self.follow_moves();
        if let Some(doc) = &self.doc {
            let _ = self.recent.touch(&doc.path);
        }
        self.prune_list();
    }

    /// なくなったファイルを一覧から外す。
    pub(super) fn prune_list(&mut self) {
        // 後にすると、前の名前がなくなったファイルとして、先に外れる。
        self.follow_moves();
        let open = self.doc.as_ref().map(|d| d.path.as_path());
        self.recent.prune(open);
        let there = |p: &&PathBuf| Some(p.as_path()) == open || p.is_file();
        let pinned = self.pins.entries().iter().filter(there).cloned().collect();
        self.list(pinned);
    }

    /// 題名だけを新しくし、ピン留めの行は増減させない。
    fn sync_list(&mut self) {
        self.list(self.pinned.iter().map(|(path, _)| path.clone()).collect());
    }

    /// 一覧に題名を出すために、読んでよいファイルか。メモのフォルダの外は、開くまで読まない。
    /// macOS では、「ダウンロード」などを読むだけで、許可を求める窓が出る。
    fn may_read(&self, path: &Path) -> bool {
        let open = self.doc.as_ref().is_some_and(|d| d.path == path);
        open || self.config.folder.as_ref().is_some_and(|f| path.starts_with(f))
    }

    /// 一覧を作り直す。読むのは、開いているメモと、まだ題名を知らないものだけ。
    fn list(&mut self, pinned: Vec<PathBuf>) {
        let open = self.doc.as_ref().map(|d| d.path.as_path());
        let mut known = std::mem::take(&mut self.titles);
        known.append(&mut self.pinned);
        let read = |path: &Path| if self.may_read(path) { store::title(path) } else { store::name(path) };
        let mut titled = |path: PathBuf| {
            let known = known.iter_mut().find(|(p, _)| *p == path && Some(p.as_path()) != open);
            let title = known.map_or_else(|| read(&path), |(_, title)| std::mem::take(title));
            (path, title)
        };
        let pinned = pinned.into_iter().map(&mut titled).collect();
        let recent = self.recent.entries().iter().filter(|p| !self.pins.contains(p));
        let titles = recent.cloned().map(titled).collect();
        (self.pinned, self.titles) = (pinned, titles);
    }

    /// 開閉し、次の起動のために覚える。覚えられなくても、開閉はできる。
    pub fn toggle_sidebar(&mut self) {
        if self.is_phone {
            return self.toggle_list();
        }
        self.sidebar_open = !self.sidebar_open;
        let mark = self.config_dir.join(CLOSED);
        let _ = if self.sidebar_open {
            fs::remove_file(mark)
        } else {
            fs::create_dir_all(&self.config_dir).and_then(|()| fs::write(mark, ""))
        };
        self.focus_editor();
    }

    pub fn toggle_pin(&mut self, path: &Path) {
        match self.pins.toggle(path) {
            Ok(()) => self.prune_list(),
            Err(e) => self.notice = Some(Notice::PinFailed(e.to_string())),
        }
    }

    /// ほかのアプリから戻った。その間の変更を取り込む。
    pub(super) fn returned(&mut self) {
        self.stirred();
        self.images.forget();
        self.check_disk();
        self.read_titles();
    }

    /// 開いていないメモも、題名を読み直す。
    pub(super) fn read_titles(&mut self) {
        // 題名だけを読み直す。戻るためのクリックが別のメモに当たらないよう、行は動かさない。
        // `list` が覚えている題名は使わず、あるファイルは読み直す。
        let (mut titles, mut pinned) = (std::mem::take(&mut self.titles), std::mem::take(&mut self.pinned));
        titles.retain(|(path, _)| !path.is_file() || !self.may_read(path));
        for (path, title) in &mut pinned {
            if path.is_file() && self.may_read(path) {
                *title = store::title(path);
            }
        }
        (self.titles, self.pinned) = (titles, pinned);
        self.sync_list();
    }

    /// まだディスクにない入力があるか。
    pub fn is_dirty(&self) -> bool {
        self.doc.as_ref().is_some_and(Document::is_dirty)
    }

    /// 状態の行に「保存済み」と出してよいか。
    pub fn is_saved(&self) -> bool {
        !self.touched && self.next_save().is_none()
    }

    /// 変換中の文字を確定し、必要なら今すぐ保存する。メモを切り替える前に必ず呼ぶ。
    pub fn flush(&mut self) {
        self.finish_typing();
        self.settle_title();
        self.save();
    }

    /// 題名には触らずに保存する。題名を書いている途中でも使える。
    pub fn save_now(&mut self) {
        self.finish_typing();
        self.save();
    }

    /// メモを離れる前の保存。外で消されていたら、手元の内容が最後の 1 つかもしれないので作り直す。
    pub(super) fn leave(&mut self) {
        self.while_leaving(State::save_before_leaving);
    }

    /// `act` の中の保存では、外の変更が書き終わるのを待たない。まだ途中なら、控えを残す。
    pub(super) fn without_waiting<T>(&mut self, act: impl FnOnce(&mut State) -> T) -> T {
        let before = std::mem::replace(&mut self.hurries, true);
        let done = act(self);
        self.hurries = before;
        done
    }

    /// `act` は、メモを離れるか、終了するときのもの。保存できない外のファイルがあれば、手元の内容を控えに残す。
    pub(super) fn while_leaving<T>(&mut self, act: impl FnOnce(&mut State) -> T) -> T {
        let before = std::mem::replace(&mut self.leaves, true);
        let done = self.without_waiting(act);
        self.leaves = before;
        done
    }

    fn save_before_leaving(&mut self) {
        self.finish_typing();
        // 検索の欄などで変換中でも、離れる前には必ず確かめる。
        self.look_at_disk();
        if self.notice == Some(Notice::Deleted)
            && !self.edit.text.is_empty()
            && let Some(doc) = &mut self.doc
        {
            doc.restore();
        }
        self.settle_title();
        self.save();
    }

    /// 知らせを閉じる。
    pub fn dismiss(&mut self) {
        self.let_go |= self.notice == Some(Notice::Deleted);
        self.notice = None;
    }

    pub(super) fn touched(&mut self) {
        self.tables.unpick();
        self.find.jumped = None;
        self.touched = true;
        self.stirred = true;
    }

    pub(super) fn stirred(&mut self) {
        self.stirred = true;
    }

    pub fn caret_blinks(&self) -> bool {
        self.clock < self.caret_rests
    }

    /// 綴りの誤りに印を付けるか。Rune は 1 文字ごとに本文をすべて OS に渡し、それが入力中の CPU の大半になるので、
    /// 入力が止まるまで待つ。その間、印は消える。
    pub fn checks_spelling(&self) -> bool {
        self.config.spellcheck && self.clock >= self.typing_until
    }

    /// 次に保存する時刻。待つものがなければ None で、画面は止まったままになる。
    pub fn next_save(&self) -> Option<f64> {
        self.autosave.due_at().into_iter().chain(self.retry).reduce(f64::min)
    }

    /// 描く前に毎回呼ばれる。`clock` は起動からの秒数。
    pub fn tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let clock = if self.is_phone { self.page_clock(0, clock) } else { clock };
        self.tick_at(clock, tx)
    }

    /// スマホで設定を開いている間の `tick`。下に隠れた本文の `tick` は呼ばれない。
    pub(super) fn settings_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let clock = self.page_clock(1, clock);
        self.tick_at(clock, tx)
    }

    /// ページごとの時計を、戻らない 1 つの時刻にする。ページの時計は、作ったときに 0 から始まり、隠れている間は止まる。
    fn page_clock(&mut self, page: usize, clock: f64) -> f64 {
        let lag = &mut self.lags[page];
        *lag = lag.max(self.clock - clock);
        clock + *lag
    }

    fn tick_at(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let (blinked, checked) = (self.caret_blinks(), self.checks_spelling());
        self.clock = clock;
        if std::mem::take(&mut self.stirred) {
            self.caret_rests = clock + CARET_REST;
        }
        let mut redraw = self.follow_caret();
        // 補った題名も、すぐ下で保存を予約する。
        redraw |= self.left_title();
        redraw |= self.list_images();
        redraw |= self.images_arrived();
        redraw |= self.finish_copying_image(tx);
        redraw |= self.take_update(tx);
        redraw |= self.keep_in_sync(clock, tx);
        self.leave_sync_page();
        redraw |= self.take_synced();
        self.hand_over_key(tx);
        // 変換の確定は、知らせなしに起きることもある。
        self.look(false);
        redraw |= self.look_for_emoji(tx);
        redraw |= self.take_found(tx);
        redraw |= self.look_for_note(tx);
        redraw |= self.take_listing(tx);
        redraw |= self.take_dated();
        redraw |= self.look_within(tx);
        let rests = self.caret_blinks().then_some(self.caret_rests);
        let revisions = (self.edit.content_revision(), self.tables.edit.content_revision());
        if std::mem::replace(&mut self.revisions, revisions) != revisions {
            self.typing_until = clock + SPELL_REST;
        }
        let spell = self.config.spellcheck.then_some(self.typing_until);
        // 過ぎた時刻は、変換が終わるのを待っている保存。次の入力で起きる。
        let waits = [self.next_save(), rests, spell, self.sync_due()];
        let next = waits.into_iter().flatten().filter(|&t| t > clock).reduce(f64::min);
        if self.will_settle_title() {
            // このフレームの中で本文が入れ替わり、題名の行から外れた。
            tx.wake_after(Duration::ZERO);
        } else if let Some(next) = next {
            tx.wake_after(Duration::from_secs_f64(next - clock));
        }
        redraw || blinked != self.caret_blinks() || checked != self.checks_spelling()
    }

    fn keep_in_sync(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.check |= self.watch.as_ref().is_some_and(Watch::take_changed);
        let checked = self.check && !self.is_composing_anywhere();
        if checked {
            self.check_disk();
            self.prune_list();
        }
        // クリックで変換が確定したときなど、知らせなしに本文が変わることもある。
        let differs = self.doc.as_ref().is_some_and(|d| d.text != self.edit.text);
        if differs && (self.touched || self.next_save().is_none()) {
            self.autosave.changed(clock);
        }
        self.touched = false;
        match self.next_save() {
            // 外でも変わっていると画面が入れ替わるので、変換が終わるまで待つ。
            Some(due) if clock >= due && self.is_composing_anywhere() && self.changed_outside() => {
                self.check = true;
                checked
            }
            Some(due) if clock >= due => {
                self.save();
                if self.quitting && !self.is_dirty() {
                    tx.quit();
                }
                true
            }
            _ => checked,
        }
    }

    fn changed_outside(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| !matches!(d.disk_state(), Ok(DiskState::Same)))
    }

    /// あったファイルが、なくなっているか。
    pub(super) fn is_missing(&self) -> bool {
        self.doc.as_ref().is_some_and(|d| matches!(d.disk_state(), Ok(DiskState::Missing)))
    }

    /// 外での変更を取り込む。変換中なら、確定してから次の `tick` で行う。
    pub fn check_disk(&mut self) {
        self.check = self.is_composing_anywhere();
        if !self.check {
            self.look_at_disk();
        }
    }

    pub(super) fn look_at_disk(&mut self) {
        self.sync_cell();
        let is_new = self.is_new_note();
        let Some(doc) = &self.doc else { return };
        let state = doc.disk_state();
        // 前の名前に別のメモが届いていても、その内容に入れ替えない。届く前に伝わっているので、調べた後に確かめる。
        if self.follow_rename() {
            return self.look_at_disk();
        }
        let Some(doc) = &mut self.doc else { return };
        match state {
            // ほかでできた、関係のないメモ。書き始めた画面を、その内容に入れ替えない。
            Ok(DiskState::Changed) if is_new => {
                let _writing = store::writing();
                self.avoid_newcomer();
            }
            Ok(DiskState::Changed) => {
                doc.text.clone_from(&self.edit.text);
                if doc.is_dirty() {
                    self.save();
                } else {
                    self.reload();
                }
            }
            Ok(DiskState::Missing) if self.let_go => {}
            // 保存できない知らせのほうが大事。保存できれば、ファイルも元に戻る。
            Ok(DiskState::Missing) if matches!(self.notice, Some(Notice::SaveFailed(_))) => {}
            Ok(DiskState::Missing) => {
                if !self.sync_took_note() {
                    self.notice = Some(Notice::Deleted);
                }
            }
            Ok(DiskState::Same) => {
                let has_kept = doc.has_kept();
                self.is_back();
                if has_kept {
                    self.save();
                }
            }
            // 一時的に読めないだけのこともある。保存のときに改めて確かめる。
            Err(_) => {}
        }
    }

    /// 消えていたファイルが、またあった。
    fn is_back(&mut self) {
        self.let_go = false;
        self.note_is_there();
        if matches!(self.notice, Some(Notice::Deleted | Notice::RemovedElsewhere)) {
            self.notice = None;
        }
    }

    /// 画面にある本文が、ディスクで最後に見たものと違うか。
    pub(super) fn has_unsaved_text(&mut self) -> bool {
        let Some(doc) = &mut self.doc else { return false };
        doc.text.clone_from(&self.edit.text);
        doc.is_dirty()
    }

    /// 開いているメモを、同期が外した。ほかの端末で消したことに従い、書いていなければ作り直さない。
    pub(super) fn note_removed_elsewhere(&mut self) {
        if self.has_unsaved_text() {
            // 外される前に書いた、まだ保存していない文章がある。
            self.save();
        } else {
            self.let_go = true;
            self.notice = Some(Notice::RemovedElsewhere);
        }
    }

    /// 開いているメモのファイルの名前が変わった。
    pub(super) fn rename_note(&mut self, to: PathBuf) {
        let Some(old) = self.doc.as_ref().map(|d| d.path.clone()) else { return };
        // 前に同じ名前だった別のメモの分を、先に済ませる。
        self.follow_moves();
        self.follow_path(&old, &to);
        if let Some(doc) = &mut self.doc {
            doc.path = to;
        }
        self.follow();
        self.prune_list();
    }

    fn reload(&mut self) {
        let Some(path) = self.doc.as_ref().map(|d| d.path.clone()) else { return };
        match Document::open(&path) {
            Ok(mut doc) => {
                doc.conflict_label = self.words().conflict_label;
                let time = SystemTime::now();
                doc.doubt_after(self.doc.as_mut().and_then(|old| old.text_before(time)), time);
                let shown = self.shown_title();
                self.replace_text(&doc.text);
                self.doc = Some(doc);
                self.sync_list();
                self.is_back();
                self.rewatch_name(shown.as_deref());
            }
            // 今の内容を控えに残した知らせは、読んで閉じるまで出しておく。
            Err(OpenError::NotUtf8) if matches!(self.notice, Some(Notice::Conflict(_))) => {}
            Err(OpenError::NotUtf8) => self.notice = Some(Notice::NotUtf8),
            Err(OpenError::Io(_)) => {}
        }
    }

    /// 本文を入れ替え、キャレットは同じ行に残す。
    fn replace_text(&mut self, text: &str) {
        let caret = store::follow(&self.edit.text, text, self.edit.focus);
        let focused = self.edit.focused;
        self.find.jumped = None;
        let old = std::mem::replace(&mut self.edit, TextEdit::new(text));
        self.edit.set_selection(caret, caret);
        self.edit.focused = focused;
        // 選んだ行や開いたメニューが、別の行を指さないようにする。
        self.tables.unpick();
        self.swaps += 1;
        self.reload_cell(&old.text);
    }

    pub fn quit_anyway(&mut self, tx: &mut Tx) {
        self.discard = true;
        self.quitting = false;
        tx.quit();
    }

    pub fn keep_editing(&mut self, tx: &mut Tx) {
        self.quitting = false;
        self.updates.give_up();
        tx.cancel_quit();
        self.focus_editor();
    }

    /// 終了してよいか。保存できない内容があれば、画面で確かめる。
    pub fn may_quit(&mut self) -> bool {
        self.leave();
        self.quitting = self.is_dirty() && !self.discard;
        if self.quitting {
            self.popup = None;
        }
        !self.quitting
    }

    /// 本文が、開いているファイルにあれば true。保存できないか、外の変更を待つか、競合して入れ替わったら false。
    pub(super) fn save(&mut self) -> bool {
        self.autosave.saved();
        self.retry = None;
        self.touched = false;
        // 名前を確かめてから書き終えるまでに、同期が名前を変えると、前の名前のファイルができてしまう。
        let writing = store::writing();
        self.follow_rename();
        self.avoid_newcomer();
        let is_late = self.deferred.is_some_and(|since| self.clock - since >= MERGE_WAIT);
        let options = MergeOptions {
            is_daily: self.doc.as_ref().is_some_and(|doc| self.is_daily(&doc.path)),
            may_wait: !self.hurries && !is_late,
            is_leaving: self.leaves,
            time: SystemTime::now(),
        };
        // 同期がオフか、メモのフォルダの外なら None
        let synced_doc = self.doc.as_ref().filter(|_| self.config.sync_url.is_some());
        let synced_key = synced_doc.and_then(|doc| self.key_of(&doc.path));
        let Some(doc) = &mut self.doc else { return false };
        doc.text.clone_from(&self.edit.text);
        // `doc` のほかは、別々に借りる
        let (syncing, bases) = (&mut self.syncing, Bases::new(self.config_dir.join(BASES)));
        let folder = self.config.folder.as_deref().filter(|_| self.config.sync_url.is_some());
        let path = doc.path.clone();
        let mut has_replaced = false;
        let mut keep_base = |body: &[u8]| {
            has_replaced = true;
            let is_synced = || folder.is_some_and(|folder| is_synced_note(folder, &path, body.len() as u64));
            // 取っておけなくても、保存は続ける。覚えないので、次の保存でまた試す
            if syncing.wants_base(&path) && is_synced() && bases.keep(body).is_ok() {
                syncing.has_base(&path);
            }
        };
        let saved = doc.save_while(&writing, now(), &options, &mut keep_base);
        let (has_file, is_kept) = (doc.has_file(), doc.has_kept());
        // 外の変更に手元の変更がすべて入っていたら、読んだだけで、書いていない
        let has_written = match &saved {
            Ok(SaveOutcome::Saved) => true,
            Ok(SaveOutcome::Merged) => has_replaced,
            _ => false,
        };
        if has_written && let (Some(body), Some(folder), Some(key)) = (doc.on_disk(), folder, synced_key) {
            self.syncing.has_written(folder, key, body);
        }
        drop(writing);
        if has_file {
            self.note_has_file();
        }
        if !matches!(saved, Ok(SaveOutcome::Deferred)) {
            self.deferred = None;
        }
        match saved {
            Ok(SaveOutcome::Deferred) => {
                self.deferred.get_or_insert(self.clock);
                self.retry = Some(self.clock + MERGE_RETRY);
                self.is_back();
                false
            }
            Ok(SaveOutcome::Unchanged) => {
                if matches!(self.notice, Some(Notice::SaveFailed(_))) {
                    self.notice = None;
                }
                // 控えにあるだけなら、ファイルは前のまま
                !is_kept
            }
            Ok(saved @ (SaveOutcome::Saved | SaveOutcome::Merged)) => {
                if saved == SaveOutcome::Merged {
                    self.show_disk_text();
                }
                if matches!(
                    self.notice,
                    Some(Notice::SaveFailed(_) | Notice::Deleted | Notice::RemovedElsewhere)
                ) {
                    self.notice = None;
                }
                self.let_go = false;
                self.note_is_there();
                self.syncing.saved();
                self.follow();
                self.remember();
                true
            }
            Ok(SaveOutcome::Conflict { copy }) => {
                self.show_disk_text();
                self.syncing.saved();
                // 知らせを見る前に終了しても、一覧から見つけられるようにする。
                let _ = self.recent.touch(&copy);
                self.remember();
                self.notice = Some(Notice::Conflict(copy));
                false
            }
            Ok(SaveOutcome::Kept { copy }) => {
                self.syncing.saved();
                let _ = self.recent.touch(&copy);
                self.remember();
                self.notice = Some(Notice::Kept(copy));
                false
            }
            Err(e) => {
                self.notice = Some(Notice::SaveFailed(e.to_string()));
                self.retry = Some(self.clock + RETRY);
                false
            }
        }
    }

    /// 保存で `doc.text` が外の変更の入ったものになったので、画面の本文も替える。
    fn show_disk_text(&mut self) {
        let text = self.doc.as_ref().map(|d| d.text.clone()).unwrap_or_default();
        // 外の内容を出せず、手元のままにした。
        if text == self.edit.text {
            return;
        }
        let shown = self.shown_title();
        self.replace_text(&text);
        self.rewatch_name(shown.as_deref());
    }

    pub fn use_folder(&mut self, folder: &Path) {
        let written = Config::set_folder(&self.config_file(), folder);
        self.config.folder = Some(folder.to_owned());
        self.syncing.forget_saved();
        // 覚えたフォルダと違えば、通信せずに止まる。
        self.sync_now();
        self.end_search();
        self.new_note();
        // 設定の窓を開いていれば、出している一覧は前のフォルダのもの。
        self.look_for_dated();
        if let Err(e) = written {
            self.notice = Some(Notice::ConfigError(e.to_string()));
        }
    }

    pub fn use_default_folder(&mut self) {
        let folder = store::default_folder();
        match fs::create_dir_all(&folder) {
            Ok(()) => self.use_folder(&folder),
            Err(e) => self.notice = Some(Notice::OpenFailed(e.to_string())),
        }
    }

    pub fn ask_for_folder(&mut self, tx: &mut Tx) {
        let title = self.words().choose_folder.trim_end_matches('…').to_owned();
        tx.open_folder(FileDialogOptions { title, ..Default::default() }, |s: &mut State, answer, _| {
            match answer {
                Ok(Some(folder)) => s.use_folder(&folder),
                Ok(None) => {}
                Err(e) => s.notice = Some(Notice::OpenFailed(format!("{e:?}"))),
            }
        });
    }

    pub fn ask_for_file(&mut self, tx: &mut Tx) {
        let options = FileDialogOptions {
            title: self.words().open_other.trim_end_matches('…').to_owned(),
            directory: self.config.folder.clone(),
            filters: vec![("Markdown".into(), vec!["md".into(), "markdown".into(), "txt".into()])],
            ..Default::default()
        };
        tx.open_file(options, |s: &mut State, answer, _| match answer {
            Ok(Some(path)) => s.open_path(&path),
            Ok(None) => {}
            Err(e) => s.notice = Some(Notice::OpenFailed(format!("{e:?}"))),
        });
    }

    /// ファイルを選んだ状態で、Finder などに表示する。
    pub fn reveal(&mut self, path: &Path, tx: &mut Tx) {
        if let Err(e) = tx.reveal_path(path) {
            self.notice = Some(Notice::OpenFailed(format!("{e:?}")));
        }
    }

    /// 最近使った絵文字の記録。
    pub(super) fn emoji_file(&self) -> PathBuf {
        self.config_dir.join("emoji.txt")
    }

    pub(super) fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// 設定ファイルを、ふだん使っているエディタで開く。なければ説明つきで作る。
    pub fn open_settings_file(&mut self, tx: &mut Tx) {
        let file = self.config_file();
        let create = || -> io::Result<()> {
            if !file.exists() {
                fs::create_dir_all(&self.config_dir)?;
                fs::write(&file, self.words().config_template)?;
            }
            Ok(())
        };
        let opened = create()
            .map_err(|e| e.to_string())
            .and_then(|()| tx.open_path(&file).map_err(|e| format!("{e:?}")));
        if let Err(e) = opened {
            self.notice = Some(Notice::OpenFailed(e));
        }
    }
}

pub(super) fn now() -> DateTime {
    jiff::ZonedDateTime::now().datetime()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 終了してよいか尋ねられずに終わっても、`on_quit` の保存が、打った文字を 1 つの控えに残す。
    #[test]
    fn the_last_save_keeps_the_text_of_an_unreadable_note() {
        let theirs = "一\n二\n三\n外\n".as_bytes();
        // ちょうど 3 行目までなら、外では何も変わっていない
        for end in (0..theirs.len()).filter(|end| *end != "一\n二\n三\n".len()) {
            let dir = tempfile::tempdir().unwrap();
            let mut s = State::start(dir.path().join("cfg"), &["ja".to_owned()]);
            s.config.folder = Some(dir.path().to_owned());
            let note = dir.path().join("t.md");
            fs::write(&note, "一\n二\n三\n").unwrap();
            s.open_path(&note);
            s.edit.insert("手元");
            fs::write(&note, &theirs[..end]).unwrap();
            for _ in 0..2 {
                s.while_leaving(State::flush);
            }
            let Some(Notice::Conflict(copy)) = &s.notice else { panic!("{end} {:?}", s.notice) };
            assert_eq!(fs::read_to_string(copy).unwrap(), "一\n二\n三\n手元");
            assert_eq!(fs::read(&note).unwrap(), &theirs[..end]);
            assert_eq!(
                fs::read_dir(dir.path()).unwrap().filter(|e| e.as_ref().unwrap().path().is_file()).count(),
                2
            );
        }
    }

    /// ファイルを読めないか、書けないまま終わっても、打った文字を控えに残す。
    #[cfg(unix)]
    #[test]
    fn the_last_save_keeps_the_text_when_the_file_is_locked() {
        use std::os::unix::fs::PermissionsExt as _;
        let mut lost = Vec::new();
        for mode in [0o000, 0o200, 0o444] {
            let dir = tempfile::tempdir().unwrap();
            let mut s = State::start(dir.path().join("cfg"), &["ja".to_owned()]);
            s.config.folder = Some(dir.path().to_owned());
            let note = dir.path().join("t.md");
            fs::write(&note, "元\n").unwrap();
            s.open_path(&note);
            s.edit.insert("手元");
            fs::set_permissions(&note, fs::Permissions::from_mode(mode)).unwrap();
            if fs::read(&note).is_ok() && mode != 0o444 {
                return; // root
            }
            for _ in 0..2 {
                s.while_leaving(State::flush);
            }
            fs::set_permissions(&note, fs::Permissions::from_mode(0o644)).unwrap();
            let files = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path());
            let kept = files.filter(|p| fs::read_to_string(p).is_ok_and(|text| text == "元\n手元"));
            if kept.count() != 1 {
                lost.push(format!("{mode:o} {:?}", s.notice));
            }
        }
        assert!(lost.is_empty(), "控えがない: {lost:?}");
    }

    #[test]
    fn rows_do_not_move_on_return() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::start(dir.path().join("cfg"), &[]);
        s.config.folder = Some(dir.path().to_owned());
        let paths = ["a.md", "b.md", "c.md"].map(|n| dir.path().join(n));
        for path in &paths {
            fs::write(path, "前").unwrap();
            s.open_path(path);
        }
        fs::remove_file(&paths[1]).unwrap();
        fs::write(&paths[0], "後").unwrap();
        s.returned();
        // 戻るためのクリックが、別のメモに当たらないようにする。
        let titles: Vec<&str> = s.titles.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(titles, ["前", "前", "後"]);
    }
}
