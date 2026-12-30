//! 済んだか分からないことを `doubts` に入れておき、次に調べたときに決める。
use super::Round;
use crate::store::Stamp;
use crate::sync::{Change, Doubt, Entry, Local, Transport};
use std::fs;

impl<T: Transport> Round<'_, T> {
    /// これからすることを `doubts` に入れる。始める前に `save` する。
    pub(super) fn doubt(&mut self, key: &str) -> &mut Doubt {
        self.is_dirty = true;
        self.record.doubts.entry(key.to_owned()).or_default()
    }

    /// していないと分かったことを、`doubts` から除く。
    pub(super) fn undoubt(&mut self, key: &str, undo: impl FnOnce(&mut Doubt)) {
        let Some(doubt) = self.record.doubts.get_mut(key) else { return };
        undo(doubt);
        if *doubt == Doubt::default() {
            self.record.doubts.remove(key);
        }
        self.is_dirty = true;
    }

    /// 同期がファイルを変える前に覚えておく。
    pub(super) fn doubt_change(&mut self, key: &str, hash: Option<String>) {
        let before = self.scan.files.get(key).and_then(stamp_now);
        self.doubt(key).change = Some(Change { hash, before });
    }

    /// 前に済んだか分からなかったことを、今のファイルと行から決め、記録を合わせる。
    /// 手元の中身を、記録と同じでも、人が変えたものとして扱うなら true。
    pub(super) fn resolve(&mut self, key: &str, local: Option<&Local>) -> bool {
        let Some(old) = self.record.doubts.get(key) else { return false };
        let (old, mut doubt) = (old.clone(), old.clone());
        if let Some(merging) = doubt.merging.take() {
            if local.is_some_and(|local| local.hash == merging.hash) {
                // まとめたものを書き終えていた。手元は、その行の上で変えたもの
                if self.waiting.get(key).is_some_and(|row| row.seq <= merging.row.seq) {
                    self.waiting.remove(key);
                }
                doubt.answer(merging.row.seq, self.received_at);
                self.record.files.insert(key.to_owned(), merging.row);
            } else {
                // 様子が同じなら、まだ書いていない。違えば、人がどの中身の上に書いたかは分からない
                doubt.is_edited |= local.and_then(stamp_now) != merging.before;
            }
        }
        if let Some(change) = doubt.change.take() {
            match local.filter(|local| change.hash.as_ref() == Some(&local.hash)) {
                // 書き終えていた。手元は、その行のまま
                Some(local) => {
                    let known = self.record.files.get(key);
                    let entry = Entry {
                        path: known.map_or(&local.path, |entry| &entry.path).clone(),
                        seq: known.map_or(0, |entry| entry.seq),
                        hash: local.hash.clone(),
                        stamp: None,
                    };
                    self.record.files.insert(key.to_owned(), entry);
                    doubt.is_edited = false;
                }
                // 変えた後に人が戻したのかもしれない
                None => doubt.is_edited |= local.and_then(stamp_now) != change.before,
            }
        }
        doubt.follow_clock(self.received_at);
        let entry = self.record.files.get(key);
        let row = self.waiting.get(key).cloned();
        // この行の上にも、まだ届くことがある要求。サーバーから戻すと、前と同じ行をもう一度受け取る
        let mut late = doubt.split_late(row.as_ref().map_or(0, |row| row.seq));
        late.expire(self.received_at);
        match row {
            Some(row) if doubt.has_requests() => {
                let is_ours = doubt.sent.get(&row.hash).is_some_and(|sending| !sending.is_answered);
                let is_known = entry.is_some_and(|entry| entry.hash == row.hash);
                if is_ours && !row.deleted {
                    // 自分が送ったもの。手元の中身は、その後のもの
                    if local.is_some() || entry.is_some() {
                        // 空いた名前を使った別のメモが届いていた。`renames.txt` の行は、そのメモの行き先ではない。
                        // 送るときに覚えたものだけを信じる。初めのメモの文章なら、行がまだ要る
                        if doubt.sent.get(&row.hash).is_some_and(|sending| sending.is_reused) {
                            self.reused.insert(key.to_owned(), row.hash.clone());
                        }
                        let entry = Entry { path: row.path, seq: row.seq, hash: row.hash, stamp: None };
                        self.record.files.insert(key.to_owned(), entry);
                        self.waiting.remove(key);
                        doubt = Doubt::default();
                    }
                } else {
                    if is_ours && !(is_known && doubt.sent.len() > 1) {
                        // 送ったものは届き、その後に、ほかの端末が消した
                        if let Some(entry) = self.record.files.get_mut(key) {
                            (entry.hash, entry.stamp) = (row.hash, None);
                        }
                    } else {
                        // ほかの端末の行か、遅れて届いた、自分の要求の行か、その続き。どれかは分からないので、
                        // 手元の文章を残す。記録と同じ中身を、後からほかの端末が消したのなら、本当の削除
                        doubt.is_edited |= !(row.deleted && is_known) || doubt.is_unanswered();
                    }
                    // 新しい行があるので、前の要求がこの後に届くことはない
                    doubt.is_edited |= doubt.deletion.take().is_some();
                    doubt.sent.clear();
                }
            }
            _ => {}
        }
        doubt.sent.append(&mut late.sent);
        doubt.deletion = doubt.deletion.or(late.deletion);
        // 送ったままなら、もう一度送って、サーバーの答えを確かめる
        let is_edited = doubt.is_edited || doubt.is_unanswered();
        if doubt != old {
            self.is_dirty = true;
            if doubt == Doubt::default() {
                self.record.doubts.remove(key);
            } else {
                self.record.doubts.insert(key.to_owned(), doubt);
            }
        }
        is_edited
    }
}

/// 今のファイルの様子。リンクなら、その先のもの。
fn stamp_now(local: &Local) -> Option<Stamp> {
    fs::metadata(&local.file).ok().map(|meta| Stamp::new(&meta))
}
