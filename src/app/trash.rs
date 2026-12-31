//! スマホで、メモを消し、戻す。消したメモは、ほかの端末で消されたものと同じ `removed` に移し、30 日残す。
use super::settings::framed;
use super::sidebar::{FINGER, button, touch};
use super::state::{Notice, State, now};
use crate::store;
use crate::sync::{Removed, bring_back, clean_removed, put_away, removed_notes};
use rune::tok::{self, type_};
use rune::{El, GrowthSpec, ScrollSpec, Tx, col, row, text};
use std::path::{Path, PathBuf};
use std::{fs, io, thread};

/// 長押しして「消す」を出している行。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Picked {
    pub(super) path: PathBuf,
    /// 検索の結果なら、その番号。同じメモの行がいくつもある。
    pub(super) hit: Option<usize>,
}

/// 中身を見せる文字の数。長いメモで、画面を待たせない。
const SHOWN: usize = 20_000;
const ROW: f32 = 60.0;

/// 設定の「消したメモ」のページ。
pub(super) struct Trash {
    /// 消したメモと、その題名。
    notes: Vec<(Removed, String)>,
    /// 中身を見ているメモの番号と、その中身。
    reading: Option<(usize, String)>,
}

impl Trash {
    fn load(removed: &Path) -> Trash {
        let titled = |note: Removed| {
            // 題名がないときは、`removed` の中の名前でなく、消す前の名前を出す。
            let title = store::title(&note.file);
            let is_named = title == store::name(&note.file);
            let title = if is_named { store::name(Path::new(&note.path)) } else { title };
            (note, title)
        };
        Trash { notes: removed_notes(removed).into_iter().map(titled).collect(), reading: None }
    }
}

impl State {
    fn removed_dir(&self) -> PathBuf {
        self.config_dir.join("removed")
    }

    /// 一覧からメモを消す。確かめない代わりに、元に戻せるようにする。開いているメモなら、保存してから消し、
    /// 今日のノートに移る。
    pub fn delete_note(&mut self, path: &Path) {
        self.picked = None;
        let is_open = self.doc.as_ref().is_some_and(|doc| doc.path == path);
        // 書いたものを残さずに消さない。保存できなければ、その知らせが出ている。
        self.leave();
        if is_open && self.is_dirty() {
            return;
        }
        // 保存で名前が変わっていることもある。
        let open = self.doc.as_ref().filter(|_| is_open).map(|doc| doc.path.clone());
        let path = open.unwrap_or_else(|| path.to_owned());
        let put = match self.put_away(&path) {
            Ok(put) => put,
            Err(e) => {
                self.notice = Some(Notice::NotDeleted(e.to_string()));
                return self.prune_list();
            }
        };
        if let Some(found) = &mut self.find.found {
            found.hits.retain(|hit| hit.path != path);
        }
        if is_open {
            // 離れるときに、作り直さない。
            self.let_go = true;
            let in_list = self.sidebar_open;
            self.leave_deleted(&path);
            self.sidebar_open = in_list;
            self.stop_writing();
        }
        self.prune_list();
        self.undo = Some(put);
        self.syncing.saved();
    }

    fn put_away(&self, path: &Path) -> io::Result<Removed> {
        let inside = self.path_in_folder(path).ok_or(io::ErrorKind::NotFound)?;
        let removed = self.removed_dir();
        // 同期が、なくなったことだけを先に見ないようにする。
        let _writing = store::writing();
        let put = put_away(path, &inside, &removed, now())?;
        self.remember_deletion(&inside);
        Ok(put)
    }

    /// 消したメモから、今日のノートに移る。消したのが今日のノートなら、新しいメモに移る。空の今日のノートを作り直すと、
    /// 同期では書き換えになり、ほかの端末に控えが残らない。
    fn leave_deleted(&mut self, path: &Path) {
        if self.is_in_today() {
            return self.new_note();
        }
        self.open_today_quietly(now().date());
        if self.doc.as_ref().is_some_and(|doc| doc.path == path && !path.is_file()) {
            // 今日のノートを開けない。消したメモの続きを書かせず、新しいメモにする。
            let why = self.notice.take();
            self.new_note();
            self.notice = self.notice.take().or(why);
        }
    }

    /// 消したばかりのメモを戻す。
    pub fn undo_delete(&mut self) {
        let Some(note) = self.undo.take() else { return };
        let (in_list, was_new) = (self.sidebar_open, self.is_new_note());
        // 今日のノートを消して移った、まだ何も書いていない新しいメモからは、今日のノートに戻る。
        if let Some(path) = self.restore(&note)
            && was_new
            && self.is_new_note()
            && path.file_stem().is_some_and(|stem| stem == now().date().to_string().as_str())
        {
            self.open_path(&path);
            self.sidebar_open = in_list;
        }
    }

    /// 元のフォルダと名前に戻し、そのパスを返す。できなければ、知らせを出して None。
    pub fn restore(&mut self, note: &Removed) -> Option<PathBuf> {
        let folder = self.config.folder.clone()?;
        // 戻す先を開いていて、まだ保存していない文章があれば、先に書く。
        self.without_waiting(State::flush);
        let back = {
            let _writing = store::writing();
            let back = bring_back(note, &folder);
            if back.is_ok() {
                self.forget_deletion(&note.path);
            }
            back
        };
        if self.undo.as_ref().is_some_and(|undo| undo.file == note.file) {
            self.undo = None;
        }
        match back {
            Ok(path) => {
                // 覚えられなくても、メモは戻っている。
                let _ = self.recent.touch(&path);
                self.syncing.saved();
                // 空の今日のノートと入れ替わったなら、画面にも出す。
                self.check_disk();
                self.read_titles();
                self.prune_list();
                if self.find.is_on() {
                    self.look(true);
                }
                if matches!(self.notice, Some(Notice::NotRestored(_))) {
                    self.notice = None;
                }
                Some(path)
            }
            Err(e) => {
                self.notice = Some(Notice::NotRestored(e.to_string()));
                None
            }
        }
    }

    /// 設定で「消したメモ」を開く。
    pub fn open_trash(&mut self, tx: &mut Tx) {
        // 打つ欄がなくなる前に決める。
        self.set_daily(tx);
        self.choosing = None;
        self.trash = Some(Trash::load(&self.removed_dir()));
    }

    /// 中身、一覧の順に閉じる。閉じるものがなければ false。
    pub(super) fn close_trash(&mut self) -> bool {
        let Some(trash) = &mut self.trash else { return false };
        if trash.reading.take().is_none() {
            self.trash = None;
        }
        true
    }

    fn read_deleted(&mut self, n: usize) {
        let Some(trash) = &mut self.trash else { return };
        let Some((note, _)) = trash.notes.get(n) else { return };
        let text = String::from_utf8_lossy(&fs::read(&note.file).unwrap_or_default()).into_owned();
        let text = match text.char_indices().nth(SHOWN) {
            Some((end, _)) => format!("{}…", &text[..end]),
            None => text,
        };
        trash.reading = Some((n, text));
    }

    /// 中身を見ているメモを戻し、一覧に戻る。
    fn restore_read(&mut self) {
        let Some(trash) = &self.trash else { return };
        let Some((note, _)) = trash.reading.as_ref().and_then(|(n, _)| trash.notes.get(*n)) else { return };
        self.restore(&note.clone());
        self.trash = Some(Trash::load(&self.removed_dir()));
    }

    /// 30 日を過ぎたものを、裏で片付ける。同期していれば、同期も片付ける。
    pub(super) fn clean_trash(&self) {
        let removed = self.removed_dir();
        // 片付けられなくても、次の機会にまた試す。
        let _ = thread::Builder::new().spawn(move || clean_removed(&removed, now()));
    }
}

/// 「消したメモ」の一覧か、選んだメモの中身。
pub(super) fn view(s: &State, trash: &Trash, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let reading = trash.reading.as_ref().and_then(|(n, body)| Some((trash.notes.get(*n)?, body)));
    let heading = reading.map_or(w.deleted_notes, |((_, title), _)| title);
    let back = touch(button("settings-back", &format!("‹  {heading}"), false, dark), s)
        .grow(1.0)
        .min_w(0.0)
        .on_press(|s: &mut State| {
            s.close_trash();
        });
    let restore = reading.map(|_| {
        touch(framed("restore", w.restore, dark), s)
            .min_w(FINGER)
            .justify_center()
            .on_press(State::restore_read)
    });
    let top = row().w_full().h(48.0).pl(6.0).pr(16.0).gap(8.0).center_y().child(back).children(restore);
    let page = col().w_full().child(top);
    let scroll = |key: &'static str| {
        col().key(key).w_full().grow(1.0).min_h(0.0).px(16.0).pb(16.0).gap(8.0).scroll(ScrollSpec::default())
    };
    if let Some((_, body)) = reading {
        let body = text(body.clone()).font(type_::BODY).color(t.text).wrap().w_full();
        return page.child(scroll("trash-note").child(body));
    }
    let mut list = scroll("trash-list");
    if let Some(notice @ Notice::NotRestored(_)) = &s.notice {
        let why = text(notice.message(w)).role("alert").font(type_::LABEL).color(t.text).wrap();
        list = list.child(why);
    }
    let detail = if trash.notes.is_empty() { w.no_deleted_notes } else { w.deleted_notes_detail };
    let detail = text(detail).font(type_::LABEL).color(t.text_secondary).wrap();
    // 見えている行だけを作る。
    let rows = col().key("trash").w_full().growth(GrowthSpec::default()).virtual_rows(
        trash.notes.len(),
        ROW,
        |_: &State, n| format!("trash-{n}").into(),
        move |s: &State, n| trash_row(s, n, dark),
    );
    page.child(list.child(detail).child(rows))
}

/// 題名の下に、消した日と、入っていたフォルダ。
fn trash_row(s: &State, n: usize, dark: bool) -> El {
    let t = tok::theme(dark);
    let Some((note, title)) = s.trash.as_ref().and_then(|trash| trash.notes.get(n)) else {
        return row().h(ROW);
    };
    let day = note.at.date().to_string();
    let below = note.path.rsplit_once('/').map_or(day.clone(), |(folder, _)| format!("{day}  ·  {folder}"));
    col()
        .role("button")
        .label(format!("{title}  {below}"))
        .w_full()
        .h(ROW)
        .px(10.0)
        .gap(3.0)
        .radius(6.0)
        .justify_center()
        .hover(t.hover)
        .child(text(title.clone()).font(type_::BODY).color(t.text).truncate())
        .child(text(below).font(type_::LABEL).color(t.text_secondary).truncate())
        .on_press(move |s: &mut State| s.read_deleted(n))
}
