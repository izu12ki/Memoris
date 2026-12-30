//! 今ある日時の名前のメモを、設定の窓で確かめてから、まとめて題名に合わせる。
use super::settings::framed;
use super::state::{Notice, State};
use super::sync::is_same_place;
use crate::store::{self, DatedNote, DiskState, Listing};
use rune::tok::{self, type_};
use rune::{El, GrowthSpec, Latest, ScrollSpec, Tx, Waker, col, row, text};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{fs, io, mem};

/// 設定の「一般」にある、一覧を開くボタン。
pub(super) const OPEN: &str = "rename-dated";
const CANCEL: &str = "rename-cancel";
const ROW: f32 = 44.0;

#[derive(Default)]
pub(super) struct Dated {
    listing: Latest<Vec<DatedNote>>,
    /// 名前を変えられるメモ。探している間は空。
    found: Vec<DatedNote>,
    /// 設定の窓に、確かめるための一覧を出している。
    is_open: bool,
}

impl Dated {
    pub(super) fn set_waker(&mut self, waker: Waker) {
        self.listing.set_waker(waker);
    }

    pub(super) fn count(&self) -> usize {
        self.found.len()
    }

    pub(super) fn is_open(&self) -> bool {
        self.is_open
    }

    /// 一覧を閉じる。出していたら true。
    pub(super) fn close(&mut self) -> bool {
        mem::take(&mut self.is_open)
    }
}

impl State {
    /// 日時の名前のメモを、別のスレッドで探す。
    pub(super) fn look_for_dated(&mut self) {
        self.dated.close();
        self.dated.found.clear();
        self.dated.listing.cancel();
        if let Some(folder) = self.config.folder.clone() {
            self.dated.listing.request(folder, |folder| store::dated_notes(&folder));
        }
    }

    pub fn is_looking_for_dated(&self) -> bool {
        self.dated.listing.is_busy() || self.dated.listing.has_ready()
    }

    pub(super) fn take_dated(&mut self) -> bool {
        let Some(found) = self.dated.listing.take() else { return false };
        self.dated.found = found;
        true
    }

    pub(super) fn open_dated(&mut self, tx: &mut Tx) {
        self.dated.is_open = true;
        tx.focus(CANCEL, false);
    }

    /// 一覧を閉じ、開いたボタンに戻る。出していたら true。
    pub(super) fn cancel_dated(&mut self, tx: &mut Tx) -> bool {
        let was_open = self.dated.close();
        if was_open {
            tx.focus(OPEN, false);
        }
        was_open
    }

    /// 一覧のメモの名前を変える。一覧を出した後で題名が変わったものと、名前を先に使われたものは飛ばす。
    pub fn rename_dated(&mut self) {
        let notes = mem::take(&mut self.dated.found);
        self.without_waiting(State::flush);
        let (mut moved, mut opened, mut failure) = (vec![], None, None);
        {
            // 同期が、変えた名前を、覚える前に見ないようにする。
            let _writing = store::writing();
            // 同期が先に変えた名前に、ここで変える前に付いていく。
            self.follow_rename();
            self.follow_moves();
            // フォルダごとに 1 度だけ読む。
            let mut listings: HashMap<&Path, Listing> = HashMap::new();
            for note in &notes {
                let is_open = self.doc.as_ref().is_some_and(|doc| is_same_place(&doc.path, &note.path));
                match self.rename_one(note, is_open, &mut listings) {
                    Ok(false) => {}
                    Ok(true) => {
                        if is_open {
                            opened = Some(note.to.clone());
                        }
                        moved.push((note.path.clone(), note.to.clone()));
                    }
                    Err(e) => failure = Some(e),
                }
            }
            self.remember_moves(&moved);
        }
        self.follow_paths(&moved);
        if let Some(to) = opened {
            self.rename_note(to);
            self.note_is_there();
            self.watch_name();
        } else {
            self.prune_list();
        }
        if !moved.is_empty() {
            self.syncing.saved();
        }
        if let Some(e) = failure {
            self.tell_rename_failed(&e);
        } else if !self.naming.has_failed() && matches!(self.notice, Some(Notice::RenameFailed(_))) {
            self.notice = None;
        }
        self.look_for_dated();
    }

    /// 1 つの名前を変える。飛ばしたら false。`store::writing()` を持って呼ぶ。
    fn rename_one<'a>(
        &self,
        note: &'a DatedNote,
        is_open: bool,
        listings: &mut HashMap<&'a Path, Listing<'a>>,
    ) -> io::Result<bool> {
        let (Some(folder), Some(name)) = (note.to.parent(), note.to.file_name()) else { return Ok(false) };
        // 保存できていない文章があるか、外で変わったメモには触らない。
        if is_open
            && let Some(doc) = &self.doc
            && (doc.is_dirty() || doc.disk_state()? != DiskState::Same)
        {
            return Ok(false);
        }
        if store::title_on_disk(&note.path).as_ref() != Some(&note.title) {
            return Ok(false);
        }
        if !listings.contains_key(folder) {
            listings.insert(folder, Listing::read(folder, None)?);
        }
        let Some(listing) = listings.get_mut(folder) else { return Ok(false) };
        let name = name.to_string_lossy();
        if !listing.is_free(&name)? {
            return Ok(false);
        }
        fs::rename(&note.path, &note.to)?;
        listing.take(&name);
        Ok(true)
    }
}

/// 変わる名前の一覧と、確かめるボタン。
pub(super) fn view(s: &State, dark: bool) -> El {
    let (t, w) = (tok::theme(dark), s.words());
    // 見えている行だけを作る。
    let list = col().key("dated").w_full().growth(GrowthSpec::default()).virtual_rows(
        s.dated.count(),
        ROW,
        |_: &State, n| format!("dated-row-{n}").into(),
        move |s: &State, n| dated_row(s, n, dark),
    );
    let scroll =
        col().key("dated-list").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(list);
    let card = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(12.0)
        .radius(10.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(scroll);
    let cancel = framed(CANCEL, w.cancel, dark).on_press(|s: &mut State, tx: &mut Tx| {
        s.cancel_dated(tx);
    });
    let rename = framed("rename-all", w.rename_all, dark).on_press(State::rename_dated);
    let buttons = row().w_full().gap(8.0).child(row().grow(1.0)).child(cancel).child(rename);
    col()
        .key("page-dated")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .padding(24.0)
        .gap(12.0)
        .child(text(w.dated_names).font(type_::BODY).color(t.text))
        .child(card)
        .child(buttons)
}

/// 前の名前の下に、新しい名前。横に並べると、狭い窓で日時の秒や長い題名が切れる。
/// フォルダは変わらないので、前の名前にだけ付ける。
fn dated_row(s: &State, n: usize, dark: bool) -> El {
    let t = tok::theme(dark);
    let Some(note) = s.dated.found.get(n) else { return row().h(ROW) };
    let folder = s.config.folder.as_deref().unwrap_or(Path::new(""));
    let old = note.path.strip_prefix(folder).unwrap_or(&note.path).display().to_string();
    let new = PathBuf::from(note.to.file_name().unwrap_or_default()).display().to_string();
    let label = format!("{old} → {new}");
    col()
        .role("listitem")
        .label(label)
        .w_full()
        .h(ROW)
        .px(10.0)
        .gap(2.0)
        .justify_center()
        .child(text(old).font(type_::LABEL).color(t.text_secondary).truncate())
        .child(text(new).font(type_::BODY).color(t.text).truncate())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::writing_after_others;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    /// 同期が鍵を取れたときには、変わった名前がどれも覚えてある。
    #[test]
    fn sync_never_sees_a_new_name_before_it_is_remembered() {
        const COUNT: usize = 100;
        let dir = tempfile::tempdir().unwrap();
        let (notes, cfg) = (dir.path().join("notes"), dir.path().join("cfg"));
        fs::create_dir(&notes).unwrap();
        fs::create_dir(&cfg).unwrap();
        for n in 0..COUNT {
            fs::write(notes.join(format!("2026-12-22 10{:02}{:02}.md", n / 60, n % 60)), format!("# 題{n}"))
                .unwrap();
        }
        let mut state = State::start(cfg.clone(), &[]);
        state.config.folder = Some(notes.clone());
        state.config.sync_url = Some("https://example.com".to_owned());
        state.dated.found = store::dated_notes(&notes);
        assert_eq!(state.dated.count(), COUNT);

        let (is_ready, is_done) = (AtomicBool::new(false), AtomicBool::new(false));
        thread::scope(|scope| {
            let sync = scope.spawn(|| {
                let mut seen = vec![];
                loop {
                    let last = is_done.load(Ordering::SeqCst);
                    let writing = writing_after_others();
                    let renamed = fs::read_dir(&notes)
                        .unwrap()
                        .filter(|e| !e.as_ref().unwrap().file_name().to_string_lossy().starts_with("2026"))
                        .count();
                    let remembered = fs::read_to_string(cfg.join("renames.txt")).unwrap_or_default();
                    drop(writing);
                    seen.push((renamed, remembered.lines().count()));
                    is_ready.store(true, Ordering::SeqCst);
                    if last {
                        return seen;
                    }
                }
            });
            while !is_ready.load(Ordering::SeqCst) {
                thread::yield_now();
            }
            state.rename_dated();
            is_done.store(true, Ordering::SeqCst);
            let seen = sync.join().unwrap();
            assert!(seen.iter().all(|(renamed, remembered)| renamed == remembered), "{seen:?}");
            assert_eq!(seen.last(), Some(&(COUNT, COUNT)));
        });
    }

    /// 中身を取っておいたメモの名前を別のメモが使っても、取ったとはみなさない。
    #[test]
    fn another_note_at_a_kept_name_is_kept_too() {
        let dir = tempfile::tempdir().unwrap();
        let (notes, cfg) = (dir.path().join("notes"), dir.path().join("cfg"));
        fs::create_dir(&notes).unwrap();
        let [first, dated] = ["買い物.md", "2026-12-22 100000.md"].map(|name| notes.join(name));
        fs::write(&first, "# 買い物\n").unwrap();
        fs::write(&dated, "# 買い物\n別").unwrap();
        let mut state = State::start(cfg.clone(), &[]);
        state.config.folder = Some(notes.clone());
        state.config.sync_url = Some("https://example.com".to_owned());
        let bases = || fs::read_dir(cfg.join("bases")).map_or(0, Iterator::count);

        state.open_path(&first);
        state.edit = rune::TextEdit::new("# 晩ごはん\n");
        state.flush();
        assert_eq!((bases(), first.exists()), (1, false));
        state.open_path(&dated);
        state.dated.found = store::dated_notes(&notes);
        state.rename_dated();
        assert_eq!(state.doc.as_ref().unwrap().path, first);
        assert_eq!(bases(), 1, "名前を変えただけ");
        state.edit = rune::TextEdit::new("# 買い物\n別の");
        state.flush();
        assert_eq!(bases(), 2);
    }
}
