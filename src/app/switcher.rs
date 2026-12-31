//! メモを名前で探して開く一覧。なければ、その名前で作る。
use super::emoji::fold;
use super::popup::{Kind, Popup, card};
use super::sidebar::{FINGER, touch_field};
use super::state::State;
use crate::store;
use rune::tok::{self, type_};
use rune::{El, GrowthSpec, Key, KeyEvent, Mods, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};
use std::path::{Path, PathBuf};

pub(super) const SEARCH: &str = "switcher-search";
const LIST: &str = "switcher-list";
const ROW: f32 = 34.0;
const PAD: f32 = 8.0;
/// 一度に見せる行の数。
const VISIBLE: usize = 10;

struct Note {
    path: PathBuf,
    title: String,
    /// メモのフォルダの中の、置いてあるフォルダ。すぐ下なら空。
    place: String,
    /// 探すための、`fold` した題名と、その後に置き場所とファイル名。
    folded: (String, String),
}

impl Note {
    fn new(path: PathBuf, title: String, folder: &Path) -> Note {
        let parent = path.parent().unwrap_or(Path::new(""));
        let place = parent.strip_prefix(folder).unwrap_or(parent).display().to_string();
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let folded = (fold(&title), fold(&format!("{place}/{name}")));
        Note { path, title, place, folded }
    }
}

pub(super) struct Switcher {
    pub(super) query: TextEdit,
    /// 最後に探した言葉。
    asked: String,
    /// 最近開いた順、続いて新しく変更された順。
    notes: Vec<Note>,
    /// フォルダの中をすべて読み終えた。
    loaded: bool,
    /// 開いているメモ。言葉がなければ出さず、Enter だけで前のメモに戻れるようにする。
    current: Option<PathBuf>,
    /// 見えている順の、`notes` の番号。
    shown: Vec<usize>,
    /// 最後の行に、作るための行を出す。
    creates: bool,
    /// 選んでいる行。
    at: usize,
    /// 読み終える前に Enter が押された。
    entered: bool,
}

impl Switcher {
    fn rows(&self) -> usize {
        self.shown.len() + usize::from(self.creates)
    }

    fn list(&mut self) {
        let query = fold(self.asked.trim());
        let words: Vec<&str> = query.split_whitespace().collect();
        let found = |n: &Note| words.iter().all(|w| n.folded.0.contains(w) || n.folded.1.contains(w));
        let notes = &self.notes;
        self.shown = (0..notes.len())
            .filter(|&n| {
                if words.is_empty() {
                    Some(&notes[n].path) != self.current.as_ref()
                } else {
                    found(&notes[n])
                }
            })
            .collect();
        if !words.is_empty() {
            // 題名が近いものを先に出す。同じ近さなら、元の順のまま。
            self.shown.sort_by_key(|&n| match &notes[n].folded.0 {
                title if *title == query => 0,
                title if title.starts_with(&query) => 1,
                title if title.contains(&query) => 2,
                _ => 3,
            });
        }
        // 読み終える前に出すと、もうあるメモを重ねて作ってしまう。
        self.creates = self.loaded
            && !words.is_empty()
            && self.shown.first().is_none_or(|&n| notes[n].folded.0 != query);
        self.at = 0;
    }
}

impl State {
    pub fn toggle_switcher(&mut self, tx: &mut Tx) {
        let Some(folder) = self.config.folder.clone().filter(|_| self.doc.is_some()) else { return };
        if self.switcher().is_some() {
            return self.close_popup();
        }
        self.flush();
        let known = |path: &Path| self.titles.iter().chain(&self.pinned).find(|(p, _)| p == path);
        let recent = self.recent.entries().iter().filter_map(|path| known(path));
        let mut notes: Vec<Note> =
            recent.map(|(path, title)| Note::new(path.clone(), title.clone(), &folder)).collect();
        for (path, title) in &self.pinned {
            if notes.iter().all(|n| n.path != *path) {
                notes.push(Note::new(path.clone(), title.clone(), &folder));
            }
        }
        let mut query = TextEdit::new("");
        query.focused = true;
        let mut switcher = Switcher {
            query,
            asked: String::new(),
            notes,
            loaded: false,
            current: self.doc.as_ref().map(|d| d.path.clone()),
            shown: vec![],
            creates: false,
            at: 0,
            entered: false,
        };
        switcher.list();
        self.open_popup(Kind::Switcher(Box::new(switcher)));
        self.listing.request(folder, |folder| store::list_notes(&folder));
        tx.focus(SEARCH, false);
    }

    pub(super) fn switcher(&mut self) -> Option<&mut Switcher> {
        match &mut self.popup {
            Some(Popup { kind: Kind::Switcher(switcher), .. }) => Some(switcher),
            _ => None,
        }
    }

    /// フォルダの中を、まだ読んでいるか。
    pub fn is_listing(&self) -> bool {
        self.listing.is_busy()
    }

    /// 届いた一覧を足す。選んでいた行は変えない。
    pub(super) fn take_listing(&mut self, tx: &mut Tx) -> bool {
        let Some(all) = self.listing.take() else { return false };
        let Some(folder) = self.config.folder.clone() else { return false };
        let Some(switcher) = self.switcher() else { return false };
        let picked = switcher.shown.get(switcher.at).copied();
        let known: std::collections::HashSet<PathBuf> =
            switcher.notes.iter().map(|n| n.path.clone()).collect();
        let new = all.into_iter().filter(|(path, _)| !known.contains(path));
        switcher.notes.extend(new.map(|(path, title)| Note::new(path, title, &folder)));
        switcher.loaded = true;
        switcher.list();
        if switcher.entered {
            self.pick_note(0, tx);
        } else if let Some(at) = picked.and_then(|n| switcher.shown.iter().position(|&s| s == n)) {
            switcher.at = at;
        }
        true
    }

    /// 言葉が変わっていれば探す。変換中は待つ。
    pub(super) fn look_for_note(&mut self, tx: &mut Tx) -> bool {
        let Some(switcher) = self.switcher() else { return false };
        if switcher.query.is_composing() || switcher.query.text == switcher.asked {
            return false;
        }
        switcher.asked.clone_from(&switcher.query.text);
        switcher.entered = false;
        switcher.list();
        tx.scroll_to_instant(LIST, 0.0, 0.0);
        true
    }

    fn switcher_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.stirred();
        self.look_for_note(tx);
        let Some(switcher) = self.switcher() else { return false };
        if switcher.query.is_composing() {
            return false;
        }
        if ev.key == Key::Enter && ev.mods == (Mods { shift: true, ..Mods::default() }) {
            self.create_named();
            return true;
        }
        if ev.mods != Mods::default() {
            return false;
        }
        let rows = switcher.rows();
        match ev.key {
            Key::Up if rows > 0 => switcher.at = (switcher.at + rows - 1) % rows,
            Key::Down if rows > 0 => switcher.at = (switcher.at + 1) % rows,
            Key::Up | Key::Down => {}
            Key::Enter => {
                let at = switcher.at;
                self.pick_note(at, tx);
                return true;
            }
            _ => return false,
        }
        tx.scroll_into_view_in(LIST, format!("switcher-{}", switcher.at));
        true
    }

    /// `at` の行のメモを開くか、作る。
    fn pick_note(&mut self, at: usize, _: &mut Tx) {
        let Some(switcher) = self.switcher() else { return };
        if let Some(&n) = switcher.shown.get(at) {
            let path = switcher.notes[n].path.clone();
            self.close_popup();
            self.open_path(&path);
        } else if switcher.creates {
            self.create_named();
        } else if !switcher.loaded {
            switcher.entered = true;
        }
    }

    /// 打った言葉を題名にして作る。
    fn create_named(&mut self) {
        let Some(title) = self.switcher().map(|s| s.query.text.trim().to_owned()) else { return };
        if !title.is_empty() {
            self.close_popup();
            self.new_named_note(&title);
        }
    }
}

fn row_height(s: &State) -> f32 {
    if s.is_phone { FINGER } else { ROW }
}

/// `window` は窓の高さ。
pub(super) fn view(s: &State, switcher: &Switcher, window: f32, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let field = text_input(&switcher.query, type_::BODY)
        .key(SEARCH)
        .label(w.go_to_note)
        .single_line()
        .placeholder(w.go_to_note, t.text_secondary)
        .color(t.text)
        .grow(1.0)
        .min_w(0.0)
        .on_edit(|s: &mut State| &mut s.switcher().expect("入力欄は、一覧があるときだけある").query)
        .on_input_change(|s: &mut State, tx: &mut Tx| {
            s.stirred();
            s.look_for_note(tx);
        })
        .on_input_selection(|s: &mut State, _| s.stirred())
        .on_input_key(State::switcher_key)
        .caret_blink(s.caret_blinks());
    let rows = switcher.rows();
    let top = (window * 0.12).min(80.0);
    let mut card = card("switcher-card", w.go_to_note, dark)
        .w_full()
        .max_w(480.0)
        .child(row().w_full().h(46.0).px(PAD + 10.0).center_y().child(touch_field(field, s)));
    if rows > 0 {
        let height = row_height(s);
        let list = col().key("switcher-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
            rows,
            height,
            |_: &State, n| format!("switcher-{n}").into(),
            move |s: &State, n| note_row(s, n, dark),
        );
        let height = (rows.min(VISIBLE) as f32 * height).min(window - top - 80.0).max(0.0);
        card =
            card.child(el().w_full().h(1.0).fill(t.separator)).child(col().w_full().padding(PAD).child(
                col().key(LIST).w_full().h(height).min_h(0.0).scroll(ScrollSpec::default()).child(list),
            ));
    }
    col().absolute(0.0, 0.0).w_full().h_full().px(12.0).pt(top).child(row().w_full().center().child(card))
}

fn note_row(s: &State, n: usize, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    let line = row().w_full().h(row_height(s)).px(10.0).gap(12.0).center_y();
    let Some(Popup { kind: Kind::Switcher(switcher), .. }) = &s.popup else { return line };
    let (title, side) = match switcher.shown.get(n).and_then(|&n| switcher.notes.get(n)) {
        Some(note) => (note.title.as_str(), note.place.as_str()),
        None => (switcher.asked.trim(), w.create_note),
    };
    let on = n == switcher.at;
    line.role("button")
        .label(format!("{title} {side}"))
        .a11y_selected(on)
        .radius(6.0)
        .fill(if on { t.press } else { t.press.alpha(0.0) })
        .hover(t.hover)
        .child(text(title.to_owned()).font(type_::LABEL).color(t.text).truncate().grow(1.0).min_w(0.0))
        .child(text(side.to_owned()).font(type_::LABEL).color(t.text_secondary).truncate())
        .on_press(move |s: &mut State, tx: &mut Tx| s.pick_note(n, tx))
}
