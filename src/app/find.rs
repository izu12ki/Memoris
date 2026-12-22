//! 横断検索。検索欄と結果、別のスレッドでの検索とのやりとり。
use super::state::State;
use crate::store::{self, Found, Hit};
use rune::{Latest, TextEdit, Tx, Waker};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// 入力が止まってから検索を始めるまでの時間。
const PAUSE: Duration = Duration::from_millis(150);

pub struct Find {
    /// 検索欄。
    pub query: TextEdit,
    /// 最後に探した言葉。空なら検索していない。
    asked: String,
    /// 最後に届いた結果。次の結果が届くまで、前のものを出しておく。
    pub found: Option<Found>,
    /// 選んだ結果の場所。本文の中で目立たせる。
    pub jumped: Option<Range<usize>>,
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
        self.edit.finish_composition();
        self.edit.focused = false;
        let query = &mut self.find.query;
        query.focused = true;
        query.set_selection(0, query.text.len());
        self.stirred();
        self.look(true);
    }

    /// 検索をやめて、一覧と本文に戻る。
    pub fn end_search(&mut self) {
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
        self.find.asked.clone_from(&query);
        let turn = self.find.turn.clone();
        let mine = turn.fetch_add(1, Ordering::Relaxed) + 1;
        self.find.answer.request_opt((folder, query), move |(folder, query)| {
            store::search(&folder, &query, || turn.load(Ordering::Relaxed) != mine)
        });
    }

    /// 届いた結果を受け取る。届いていれば true。
    pub(super) fn take_found(&mut self) -> bool {
        let found = self.find.answer.take();
        let landed = found.is_some();
        self.find.found = found.or(self.find.found.take());
        landed
    }

    /// 検索欄の Enter。結果が今の言葉のものなら、最初の 1 つを開く。
    pub fn open_first_hit(&mut self, tx: &mut Tx) {
        self.look(false);
        if !self.find.is_busy() {
            self.open_hit(0, tx);
        }
    }

    /// 結果のメモを開き、見つかった場所を選んで見せる。
    pub fn open_hit(&mut self, n: usize, tx: &mut Tx) {
        let Some(hit) = self.find.found.as_ref().and_then(|f| f.hits.get(n)).cloned() else { return };
        self.open_path(&hit.path);
        if self.doc.as_ref().is_none_or(|d| d.path != hit.path) {
            return;
        }
        self.focus_editor();
        match locate(&self.edit.text, &hit) {
            Some(range) => {
                self.edit.set_selection(range.start, range.end);
                self.find.jumped = Some(range);
                tx.scroll_center_in_instant("page", "found");
            }
            None => {
                self.edit.set_selection(0, 0);
                tx.scroll_to_instant("page", 0.0, 0.0);
            }
        }
    }
}

/// 検索のあとで行が動いていたら、同じ文の行のうち、いちばん近いもの。
fn locate(text: &str, hit: &Hit) -> Option<Range<usize>> {
    let mut at = 0;
    let mut same = vec![];
    for (n, line) in text.split('\n').enumerate() {
        if line == hit.text {
            same.push((n.abs_diff(hit.line), at));
        }
        at += line.len() + 1;
    }
    let (_, start) = same.into_iter().min()?;
    Some(start + hit.range.start..start + hit.range.end)
}
