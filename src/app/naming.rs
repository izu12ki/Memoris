//! 開いているメモのファイルの名前を、題名に合わせる。
use super::state::{Notice, State};
use crate::markdown::{self, Edit};
use crate::store::{self, DiskState, HEADING};
use jiff::civil::Date;
use std::path::{Path, PathBuf};
use std::{fs, io, mem};

/// 開いているメモの名前を、題名に合わせるか。
#[derive(Default)]
pub(super) struct Naming {
    /// 名前が題名に付いていく。
    follows: bool,
    /// 開いたときか、最後に名前を合わせたときの題名。
    title: Option<String>,
    /// 前のフレームで、キャレットが題名の行にあった。
    in_title: bool,
    /// まだ 1 度もファイルになっていない、新しいメモ。
    is_new: bool,
    /// ここで作ってから、まだ題名が決まっていないメモ。題名の行がなければ、行も足す。自動で保存しても変わらない。
    is_untitled: bool,
    /// このメモの名前を変えられなかったことを、知らせている。
    failed: bool,
}

impl Naming {
    pub(super) fn has_failed(&self) -> bool {
        self.failed
    }
}

impl State {
    /// 開いたか読み直したメモの名前が、題名に付いていくかを決める。
    pub(super) fn watch_name(&mut self) {
        let Some(doc) = &self.doc else { return };
        let title = title_in(&self.edit.text);
        let is_new = !doc.has_file();
        self.naming = Naming {
            follows: is_new || self.is_named_by_title(&doc.path, title.as_deref()),
            in_title: self.is_in_title().unwrap_or(false),
            title,
            is_new,
            // ⌘O で題名を決めて作ったメモには、`starter` がない。
            is_untitled: doc.starter().is_some(),
            failed: false,
        };
    }

    /// 開いているメモの本文が、ディスクの内容に入れ替わった。`shown` は、直前の画面の `shown_title`。
    /// 題名が同じなら、直している途中の題名は使う人が書いたものなので、離れたときに名前を合わせる。
    pub(super) fn rewatch_name(&mut self, shown: Option<&str>) {
        if !self.naming.follows || self.shown_title().as_deref() != shown {
            return self.watch_name();
        }
        // 入れ替わってキャレットが題名の行から外れても、離れたことに気づけるようにする。
        self.naming.in_title |= title_in(&self.edit.text) != self.naming.title;
    }

    /// 画面の題名。空の題名と、題名の行がないことを分ける。
    pub(super) fn shown_title(&self) -> Option<String> {
        let text = &self.edit.text;
        store::heading(text).map(|heading| text[heading.title].to_owned())
    }

    /// Memoris が付けた名前か。ほかで付けた名前と、日付で開く今日のノートは変えない。
    fn is_named_by_title(&self, path: &Path, title: Option<&str>) -> bool {
        let (Some(folder), Some(title)) = (&self.config.folder, title) else { return false };
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else { return false };
        path.starts_with(folder)
            && path.extension().is_some_and(|extension| extension == "md")
            && !self.is_daily(path)
            && (store::is_named_after(stem, title) || store::is_dated(stem))
    }

    /// 日付で開くノートか。
    pub(super) fn is_daily(&self, path: &Path) -> bool {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else { return false };
        let is_date = stem.parse::<Date>().is_ok_and(|date| date.to_string() == stem);
        let folder = self.config.folder.as_ref().map(|folder| folder.join(&self.config.daily));
        is_date
            && path.extension().is_some_and(|extension| extension == "md")
            && path.parent() == folder.as_deref()
    }

    /// キャレットが題名の行にあるか。題名の行がなければ None。
    fn is_in_title(&self) -> Option<bool> {
        let line = store::heading(&self.edit.text)?.line;
        Some(self.edit.focused && (line.start..=line.end).contains(&self.edit.focus))
    }

    /// 題名の行を離れていれば、名前を合わせる。`tick` で毎回呼ぶ。名前か本文が変わったかもしれなければ true。
    pub(super) fn left_title(&mut self) -> bool {
        if self.is_held_in_title() {
            return false;
        }
        // 題名を消して打ち直す途中では、行がなくなることもある。そのときは、メモを離れるまで待つ。
        let Some(is_in) = self.is_in_title() else { return false };
        let left = mem::replace(&mut self.naming.in_title, is_in) && !is_in;
        if left {
            self.settle_title();
        }
        left
    }

    /// 絵文字などの一覧は閉じると題名に戻り、変換は確定するまで待つ。
    fn is_held_in_title(&self) -> bool {
        self.popup.is_some() || self.is_composing_anywhere()
    }

    /// 次の `left_title` で、名前を合わせるか。
    pub(super) fn will_settle_title(&self) -> bool {
        self.naming.in_title && self.is_in_title() == Some(false) && !self.is_held_in_title()
    }

    /// 題名が空か、新しいメモに題名の行がなければ補い、変わっていればファイルの名前を合わせる。変換を確定してから呼ぶ。
    /// 名前を変えられなくても、本文は前の名前で保存する。
    pub(super) fn settle_title(&mut self) {
        if !self.naming.follows || self.let_go || self.is_composing() {
            return;
        }
        let Some(doc) = &self.doc else { return };
        let text = &self.edit.text;
        if doc.starter() == Some(text) || self.naming.is_new && text.is_empty() {
            return;
        }
        // 題名の行を消したか、上に何か書いたメモ。書いていない文も足さず、付けた名前も変えない。
        // 後で題名の行ができたら合わせるので、前の題名は覚えておく。
        if !self.naming.is_untitled && store::heading(text).is_none() {
            return;
        }
        let title = title_in(text);
        if title.is_some() && title == self.naming.title {
            return self.name_settled();
        }
        // 外で変わったか消えたファイルは、補いもせず、名前も変えない。
        if !self.naming.is_new && matches!(doc.disk_state(), Ok(DiskState::Changed | DiskState::Missing)) {
            return self.without_waiting(State::look_at_disk);
        }
        let title = title.unwrap_or_else(|| self.fill_title());
        let Some(doc) = &self.doc else { return };
        if self.naming.title.as_ref() == Some(&title) || is_exactly_named(&doc.path, &title) {
            self.naming.title = Some(title);
            return self.name_settled();
        }
        if !doc.has_file() {
            return self.name_unsaved(title);
        }
        // 外の変更とまとまって題名が変わったら、前の題名の名前にしない。
        if !self.without_waiting(State::save) || title_in(&self.edit.text).as_ref() != Some(&title) {
            return;
        }
        match self.move_file(&title) {
            // 確かめている間に、外で変わった。次に離れたときに、また試す。
            Ok(None) => {}
            Ok(Some(path)) => {
                self.rename_note(path);
                self.note_is_there();
                self.naming.title = Some(title);
                self.name_settled();
                self.syncing.saved();
            }
            Err(e) => self.rename_failed(&e),
        }
    }

    /// `無題 1` などの題名を入れて返す。1 回の取り消しで戻る。
    fn fill_title(&mut self) -> String {
        let Some(doc) = &self.doc else { return String::new() };
        // 自分の番号は、また使える。
        let own = doc.has_file().then_some(doc.path.as_path());
        let others = self.titles.iter().chain(&self.pinned).filter(|(path, _)| Some(path.as_path()) != own);
        let taken = others.map(|(_, title)| title.as_str());
        let title = store::untitled(folder_of(&doc.path), self.words().untitled, taken, own);

        let text = &self.edit.text;
        let (at, insert) = match store::heading(text) {
            Some(heading) => (heading.title.start, title.clone()),
            None => {
                let at = markdown::settings_end(text);
                let end = if at == 0 || text[..at].ends_with('\n') { "" } else { "\n" };
                (at, format!("{end}{HEADING}{title}\n"))
            }
        };
        // キャレットは、同じ文字の前に残す。
        let by = insert.len();
        let shift = |caret: usize| if caret >= at { caret + by } else { caret };
        let (anchor, focus) = (shift(self.edit.anchor), shift(self.edit.focus));
        self.apply(Edit { range: at..at, insert, select: focus..focus });
        self.edit.set_selection(anchor, focus);
        self.shift_tables(at, by);
        title
    }

    /// まだファイルがないメモの名前を変える。
    fn name_unsaved(&mut self, title: String) {
        let Some(doc) = &mut self.doc else { return };
        match store::path_for(folder_of(&doc.path), &title, None) {
            Ok(Some(path)) => {
                if self.naming.is_new {
                    // 一覧に同じパスがあれば、後からできた別のメモなので、そちらは変えない。
                    doc.path = path;
                } else {
                    self.rename_note(path);
                }
                self.naming.title = Some(title);
                self.name_settled();
            }
            Ok(None) => {}
            Err(e) => {
                if self.save() {
                    self.rename_failed(&e);
                }
            }
        }
    }

    /// ファイルの名前を変え、新しいパスを返す。最後に見た後で外で変わっていたら、何もせずに None。
    fn move_file(&mut self, title: &str) -> io::Result<Option<PathBuf>> {
        // 確かめてから変え終えるまでに、同期が同じ名前のファイルを置くと、消してしまう。
        let _writing = store::writing();
        self.follow_rename();
        let Some(doc) = &self.doc else { return Ok(None) };
        if doc.disk_state()? != DiskState::Same {
            return Ok(None);
        }
        let Some(path) = store::path_for(folder_of(&doc.path), title, Some(&doc.path))? else {
            return Ok(None);
        };
        if path != doc.path {
            fs::rename(&doc.path, &path)?;
            self.remember_move(&doc.path, &path);
        }
        Ok(Some(path))
    }

    /// 初めて保存する前に、同じ名前のファイルがほかでできていたら、空いている名前にする。
    /// そのまま保存すると、関係のないメモとの競合になる。`store::writing()` を持って呼ぶ。
    pub(super) fn avoid_newcomer(&mut self) {
        let (Some(doc), Some(title)) = (&mut self.doc, &self.naming.title) else { return };
        if self.naming.is_new
            && fs::symlink_metadata(&doc.path).is_ok()
            // 調べられなければ前の名前のまま。保存は、あるファイルを置き換えない。
            && let Ok(Some(path)) = store::path_for(folder_of(&doc.path), title, None)
        {
            doc.path = path;
        }
    }

    pub(super) fn is_new_note(&self) -> bool {
        self.naming.is_new
    }

    /// ファイルができた。この後で消えても、新しいメモとはみなさない。
    pub(super) fn note_has_file(&mut self) {
        self.naming.is_new = false;
    }

    fn rename_failed(&mut self, e: &io::Error) {
        self.naming.failed = true;
        self.tell_rename_failed(e);
    }

    /// 名前を変えられなかったと知らせる。競合や保存の失敗のほうが大事なので、その知らせは消さない。
    pub(super) fn tell_rename_failed(&mut self, e: &io::Error) {
        if !matches!(self.notice, Some(Notice::Conflict(_) | Notice::SyncConflict(_) | Notice::SaveFailed(_)))
        {
            self.notice = Some(Notice::RenameFailed(e.to_string()));
        }
    }

    /// 名前が題名に合った。前のメモについての知らせは、閉じるまで残す。
    fn name_settled(&mut self) {
        self.naming.is_untitled = false;
        if mem::take(&mut self.naming.failed) && matches!(self.notice, Some(Notice::RenameFailed(_))) {
            self.notice = None;
        }
    }

    /// `old` の名前が `new` に変わった。開いていないメモも含めて、一覧と戻る・進むのパスを替える。
    pub(super) fn follow_path(&mut self, old: &Path, new: &Path) {
        self.follow_paths(&[(old.to_owned(), new.to_owned())]);
    }

    /// `(前, 今)` の順に、`follow_path` と同じことをする。記録は 1 度だけ書く。
    pub(super) fn follow_paths(&mut self, moves: &[(PathBuf, PathBuf)]) {
        self.syncing.forget_bases_of(moves);
        // 覚えられなくても、編集は続けられる。
        let _ = self.recent.rename_all(moves);
        let _ = self.pins.rename_all(moves);
        let trail = self.trail.0.iter_mut().chain(&mut self.trail.1);
        let hits = self.find.found.iter_mut().flat_map(|found| &mut found.hits).map(|hit| &mut hit.path);
        let listed = self.titles.iter_mut().chain(&mut self.pinned).map(|(path, _)| path);
        for path in trail.chain(hits).chain(listed) {
            for (old, new) in moves {
                if path == old {
                    path.clone_from(new);
                }
            }
        }
    }
}

/// 空でない題名。
fn title_in(text: &str) -> Option<String> {
    let title = &text[store::heading(text)?.title];
    (!title.is_empty()).then(|| title.to_owned())
}

/// 名前がもう題名に合っているか。大文字と小文字だけの違いは、合っていないとみなす。
fn is_exactly_named(path: &Path, title: &str) -> bool {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    store::is_named_after(&stem, title) && store::stem_for(title).is_some_and(|base| stem.starts_with(&base))
}

fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}
