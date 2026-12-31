//! 横断検索。検索欄と結果、別のスレッドでの検索とのやりとり。
use super::state::State;
use crate::markdown;
use crate::store::{Found, Hit, Searcher};
use rune::{Latest, TextEdit, Tx, Waker};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// 入力が止まってから検索を始めるまでの時間。
const PAUSE: Duration = Duration::from_millis(50);

pub struct Find {
    /// 検索欄。
    pub query: TextEdit,
    /// 最後に探した言葉。空なら検索していない。
    asked: String,
    /// 最後に届いた結果。次の結果が届くまで、前のものを出しておく。
    pub found: Option<Found>,
    /// 選んだ結果の場所。本文の中で目立たせる。
    pub jumped: Option<Range<usize>>,
    /// 結果が届く前に Enter が押された。届いたら最初の 1 つを開く。
    entered: bool,
    /// 言葉が変わった。結果が届いたら、一覧の先頭から見せる。
    changed: bool,
    searcher: Arc<Searcher>,
    answer: Latest<Found>,
    /// 検索のたびに増やす番号。古い検索はこれを見てやめる。
    turn: Arc<AtomicU64>,
}

impl Default for Find {
    fn default() -> Self {
        Find {
            query: TextEdit::new(""),
            asked: String::new(),
            found: None,
            jumped: None,
            entered: false,
            changed: false,
            searcher: Arc::default(),
            answer: Latest::default().debounce(PAUSE),
            turn: Arc::default(),
        }
    }
}

impl Find {
    /// 一覧の代わりに、結果を出すか。
    pub fn is_on(&self) -> bool {
        !self.asked.is_empty()
    }
    /// まだ画面に出していない結果があるか。
    pub fn is_busy(&self) -> bool {
        self.answer.is_busy()
    }
    pub(super) fn set_waker(&self, waker: Waker) {
        self.answer.set_waker(waker);
    }
    fn stop(&mut self) {
        self.turn.fetch_add(1, Ordering::Relaxed);
        self.answer.cancel();
        self.entered = false;
        self.asked.clear();
        self.found = None;
    }
}

impl State {
    /// 検索欄に移る。前の言葉が残っていれば、選んだ状態にして探し直す。
    pub fn start_search(&mut self) {
        if self.doc.is_none() {
            return;
        }
        if !self.sidebar_open {
            self.toggle_sidebar();
        }
        self.finish_typing();
        self.within.query.finish_composition();
        self.within.query.focused = false;
        self.within.replacement.finish_composition();
        self.within.replacement.focused = false;
        self.edit.focused = false;
        self.tables.edit.focused = false;
        let query = &mut self.find.query;
        query.focused = true;
        query.set_selection(0, query.text.len());
        self.stirred();
        self.look(true);
        if !self.find.is_on() {
            self.prepare_search();
        }
    }

    /// 言葉を打っている間に、メモを読んでおく。検索が始まるか、検索をやめたら、そこで終わる。
    fn prepare_search(&self) {
        let Some(folder) = self.config.folder.clone() else { return };
        let (turn, searcher) = (self.find.turn.clone(), self.find.searcher.clone());
        let mine = turn.load(Ordering::Relaxed);
        // スレッドを作れなければ、最初の検索で読む。
        let _ = std::thread::Builder::new()
            .spawn(move || searcher.prepare(&folder, || turn.load(Ordering::Relaxed) != mine));
    }

    /// 検索をやめて、一覧と本文に戻る。
    pub fn end_search(&mut self) {
        self.picked = None;
        self.find.stop();
        self.find.query = TextEdit::new("");
        self.focus_editor();
    }

    /// 検索欄の言葉が変わっていれば探す。`again` なら、同じ言葉でも探し直す。変換中は待つ。
    pub(super) fn look(&mut self, again: bool) {
        let query = self.find.query.text.trim();
        if self.find.query.is_composing() || (!again && query == self.find.asked) {
            return;
        }
        let query = query.to_owned();
        let Some(folder) = self.config.folder.clone().filter(|_| !query.is_empty()) else {
            return self.find.stop();
        };
        // 書いたばかりの文章も見つかるようにする。保存できなくても、ほかのメモは探せる。
        self.flush();
        self.find.entered = false;
        self.find.changed |= query != self.find.asked;
        self.find.asked.clone_from(&query);
        self.picked = None;
        let (turn, searcher) = (self.find.turn.clone(), self.find.searcher.clone());
        let mine = turn.fetch_add(1, Ordering::Relaxed) + 1;
        self.find.answer.request_opt((folder, query), move |(folder, query)| {
            searcher.search(&folder, &query, || turn.load(Ordering::Relaxed) != mine)
        });
    }

    /// 届いた結果を受け取る。届いていれば true。
    pub(super) fn take_found(&mut self, tx: &mut Tx) -> bool {
        let Some(found) = self.find.answer.take() else { return false };
        self.find.found = Some(found);
        if std::mem::take(&mut self.find.changed) {
            tx.scroll_to_instant("hits", 0.0, 0.0);
        }
        if std::mem::take(&mut self.find.entered) && self.find.query.focused {
            self.open_hit(0, tx);
        }
        true
    }

    /// 検索欄の Enter。最初の 1 つを開く。今の言葉の結果がまだなら、届くのを待つ。
    pub fn open_first_hit(&mut self, tx: &mut Tx) {
        self.look(false);
        if self.find.is_busy() {
            self.find.entered = true;
        } else {
            self.open_hit(0, tx);
        }
    }

    /// 結果のメモを開き、見つかった場所を選んで見せる。
    pub fn open_hit(&mut self, n: usize, tx: &mut Tx) {
        let Some(hit) = self.find.found.as_ref().and_then(|f| f.hits.get(n)).cloned() else { return };
        self.open_path(&hit.path);
        // 今のメモを離れるときに、名前が変わっていることもある。
        let Some(hit) = self.find.found.as_ref().and_then(|f| f.hits.get(n)).cloned() else { return };
        if self.doc.as_ref().is_none_or(|d| d.path != hit.path) {
            return;
        }
        match locate(&self.edit.text, &hit) {
            Some(range) if self.select_found(range.clone()) => {
                tx.scroll_center_in_instant("page", "cell-editor");
            }
            Some(range) => {
                self.find.jumped = Some(range);
                tx.scroll_center_in_instant("page", "found");
            }
            None => {
                self.leave_table();
                self.focus_editor();
                self.edit.set_selection(0, 0);
                tx.scroll_to_instant("page", 0.0, 0.0);
            }
        }
        if self.is_phone {
            self.stop_writing();
        }
    }

    /// 見つかったところを選ぶ。表の中ならセルに入り、true を返す。
    pub(super) fn select_found(&mut self, range: Range<usize>) -> bool {
        self.leave_table();
        self.focus_editor();
        let Some((cell, from)) = markdown::cell_at(&self.edit.text, range.start) else {
            self.edit.set_selection(range.start, range.end);
            return false;
        };
        let (last, to) = markdown::cell_at(&self.edit.text, range.end).unwrap_or_default();
        self.enter_cell(cell, from);
        if cell == last {
            self.tables.edit.set_selection(from, to);
        }
        true
    }
}

/// 検索のあとで行が動いていたら、同じ文の行のうち、いちばん近いもの。文が変わっていても、同じ行に語が残っていればそこ。
fn locate(text: &str, hit: &Hit) -> Option<Range<usize>> {
    let mut at = 0;
    let mut same = vec![];
    let mut edited = None;
    for (n, line) in text.split('\n').enumerate() {
        if line == hit.text {
            same.push((n.abs_diff(hit.line), at));
        } else if n == hit.line {
            let word = &hit.text[hit.range.clone()];
            edited = line.find(word).map(|i| at + i..at + i + word.len());
        }
        at += line.len() + 1;
    }
    let nearest = same.into_iter().min();
    nearest.map(|(_, start)| start + hit.range.start..start + hit.range.end).or(edited)
}
