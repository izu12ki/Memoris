//! 削除と、追加や変更を送り、サーバーの答えを記録に入れる。
use super::{GROUP_FILES, Halted, Kept, Outgoing, Round, Skip, Stopped, group_len, hash, max_bytes, stopped};
use crate::sync::scan::Listings;
use crate::sync::{Failure, Kind, Local, Sending, Transport, Upload};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::SystemTime;

impl<T: Transport> Round<'_, T> {
    /// 削除と、追加や変更を送る。
    /// サーバーにある中身が、フォルダに別の名前で残っているなら、移したもの。それがサーバーに届くまで、
    /// 前の名前を消さず、上書きもしない。容量がいっぱいで送れないときも、ほかの端末には前の名前のまま残る。
    /// `lost` の削除は、待たずに送る。
    pub(super) fn send(
        &mut self,
        deletions: Vec<(String, String, u64)>,
        outgoing: Vec<Outgoing>,
        lost: &BTreeSet<String>,
        mut kept: Kept,
    ) -> Result<bool, Halted> {
        // 受け取るときに作った控え
        for file in &outgoing {
            kept.entry(file.local.hash.clone()).or_default().insert(file.key.clone());
        }
        let (gone, moved): (Vec<_>, Vec<_>) = deletions.into_iter().partition(|(key, ..)| lost.contains(key));
        let mut again = self.delete(gone)?;
        // 前に断られたものは、今断られたのと同じ。それを待つものも、待ったままになる
        let (refused, mut waiting): (Vec<_>, Vec<_>) =
            outgoing.into_iter().partition(|file| self.full.has(file));
        if !refused.is_empty() {
            self.leave(Stopped::Full);
        }
        while !waiting.is_empty() {
            let (ready, rest): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|file| {
                self.live_hash(&file.key) == Some(&file.local.hash) || self.may_replace(&file.key, &kept)
            });
            waiting = rest;
            if !ready.is_empty() {
                again |= self.upload(ready)?;
                continue;
            }
            let circle = self.circle(&waiting);
            if circle.is_empty() {
                // 送れなかったものを待っている
                break;
            }
            // ほかのファイルに空きを使われないように、1 つの輪だけを、終わりまで順に送る
            let mut files: Vec<_> = waiting.into_iter().map(Some).collect();
            for (step, at) in circle.into_iter().enumerate() {
                if step == 0 || files[at].as_ref().is_some_and(|file| self.may_replace(&file.key, &kept)) {
                    again |= self.upload(files[at].take().into_iter().collect())?;
                }
            }
            waiting = files.into_iter().flatten().collect();
        }
        // 名前を変えたメモは、印を付けてから消す
        let (mut titled, mut moved): (Vec<_>, Vec<_>) =
            moved.into_iter().partition(|(key, ..)| self.moved_to(key).is_some());
        let count = titled.len();
        titled.retain(|(key, ..)| self.may_replace(key, &kept));
        self.work_left |= titled.len() < count;
        moved.retain(|(key, ..)| self.may_replace(key, &kept));
        again |= self.delete(moved)?;
        again |= self.send_moves(titled)?;
        Ok(again)
    }

    /// `key` のサーバーの中身を、なくしてよいか。フォルダに別の名前で残っているなら、それが届いた後だけ。
    fn may_replace(&self, key: &str, kept: &Kept) -> bool {
        let Some(hash) = self.live_hash(key) else { return true };
        if self.is_on_its_way(key) {
            return false;
        }
        let is_there = |name: &String| self.live_hash(name) == Some(hash) || self.is_merged_there(name, hash);
        kept.get(hash).is_none_or(|names| names.iter().any(is_there))
    }

    /// `name` の手元の `hash` の中身は、ほかの端末の変更とまとめて、もうサーバーに届いたか。
    fn is_merged_there(&self, name: &str, hash: &String) -> bool {
        let now = self.scan.files.get(name).map(|local| &local.hash);
        self.merged.get(name) == Some(hash) && now.is_some() && self.live_hash(name) == now
    }

    /// 名前の入れ替えのように、互いに待ち合うものの輪を 1 つ、送る順の番号で返す。なければ空。
    /// 続けて送ったときに、合計がいちばん大きくなるところから始める。それが入れば残りも入り、
    /// 入らなければ、どれも変えずに済む。輪がいくつもあれば、その大きさがいちばん小さいもの。
    fn circle(&self, waiting: &[Outgoing]) -> Vec<usize> {
        // まとめたものは、まとめる前の中身も運ぶ
        let merged =
            waiting.iter().enumerate().filter_map(|(at, file)| Some((self.merged.get(&file.key)?, at)));
        let by_hash: BTreeMap<_, _> =
            merged.chain(waiting.iter().enumerate().map(|(at, file)| (&file.local.hash, at))).collect();
        // 上書きする前の中身を、新しい名前で送るもの。もう送ってみたものは、入っていない
        let next = |at: usize| by_hash.get(self.live_hash(&waiting[at].key)?).copied();
        let growth = |at: usize| {
            let before = next(at).map_or(0, |next| waiting[next].local.size);
            waiting[at].local.size as i64 - before as i64
        };
        let (mut seen, mut circles) = (BTreeSet::new(), Vec::new());
        for first in 0..waiting.len() {
            let (mut path, mut at) = (Vec::new(), Some(first));
            while let Some(now) = at.filter(|now| seen.insert(*now)) {
                path.push(now);
                at = next(now);
            }
            // この道の途中に戻ったなら、そこからが輪
            let Some(start) = path.iter().position(|now| Some(*now) == at) else { continue };
            // 1 つ届くと、その中身を上書きするものを送れるので、たどったのとは逆の順になる
            let mut circle = path.split_off(start);
            circle.reverse();
            let totals = circle.iter().scan(0, |total, &at| {
                *total += growth(at);
                Some(*total)
            });
            let highest = totals.enumerate().max_by_key(|(_, total)| *total).map_or(0, |(at, _)| at);
            circle.rotate_left(highest);
            circles.push((growth(circle[0]), circle));
        }
        circles.into_iter().min().map(|(_, circle)| circle).unwrap_or_default()
    }

    /// 今サーバーにあるはずの文章。受け取って、まだ当てていない変更も含む。
    /// 移した印は文章ではないので数えず、知らない種類の行は、変えないので数えない。
    pub(super) fn live_hash(&self, key: &str) -> Option<&String> {
        if self.record.unknown.contains_key(key) {
            return None;
        }
        let hash = match self.waiting.get(key) {
            Some(row) => (!row.deleted).then_some(&row.hash),
            None => self.known_hash(key),
        };
        hash.filter(|hash| !self.marked.contains(*hash))
    }

    pub(super) fn delete(&mut self, deletions: Vec<(String, String, u64)>) -> Result<bool, Halted> {
        let mut again = false;
        for group in deletions.chunks(GROUP_FILES) {
            self.check_stop()?;
            // 調べた後に戻したファイルの削除を送らない
            let mut listings = Listings::default();
            let mut is_gone = |path: &str| listings.is_gone(&self.places.folder, path);
            let count = group.len();
            let group: Vec<_> = group.iter().filter(|(_, path, _)| is_gone(path)).collect();
            self.work_left |= group.len() < count;
            self.check_root()?;
            let files: Vec<_> = group.iter().map(|(_, path, base)| (path.clone(), *base)).collect();
            let mut answers = Answers::default();
            let mark =
                |(key, _, base): &&(String, _, _)| self.doubt(key).deletion.replace(Sending::now(*base));
            let before: Vec<_> = group.iter().map(mark).collect();
            self.save()?;
            let answers_now = self.remote.delete(&files);
            for (((key, path, _), before), answer) in group.into_iter().zip(before).zip(answers_now) {
                match answer {
                    Ok(row) if row.deleted && super::key(&row.path) == *key => {
                        self.record.files.remove(key);
                        self.is_dirty = true;
                        self.pass(row.seq);
                        // この行がまた届くなら、それまでに戻したファイルを外さないよう、印を残す
                        if row.seq <= self.record.since {
                            self.record.doubts.remove(key);
                        }
                    }
                    Ok(_) => answers.stop(Stopped::Server(200)),
                    Err(failure) => {
                        if failure.is_refusal() {
                            self.undoubt(key, |doubt| doubt.deletion = before);
                        }
                        self.refused(key, path, failure, &mut answers);
                    }
                }
            }
            again |= self.finish_group(answers)?;
        }
        Ok(again)
    }

    pub(super) fn upload(&mut self, mut outgoing: Vec<Outgoing>) -> Result<bool, Halted> {
        outgoing.sort_by_key(|file| file.local.kind == Kind::Image);
        let mut again = false;
        let mut rest = outgoing.as_slice();
        while !rest.is_empty() {
            self.check_stop()?;
            let (group, after) = rest.split_at(group_len(rest.iter().map(|file| file.local.size)));
            rest = after;
            let (mut sent, mut uploads) = (Vec::new(), Vec::new());
            for file in group {
                self.check_stop()?;
                let path = &file.local.path;
                let read = match &file.text {
                    Some(text) => Ok(Some((file.local.file.clone(), text.clone().into_bytes()))),
                    None => self.read(&file.local),
                };
                let body = match read {
                    Ok(Some((target, body))) => {
                        self.touch(&target);
                        self.touch(&file.local.file);
                        body
                    }
                    Ok(None) => {
                        self.work_left = true;
                        continue;
                    }
                    Err(e) => {
                        self.failed(path, &e);
                        continue;
                    }
                };
                if body.len() as u64 > max_bytes(file.local.kind) {
                    self.skipped.insert(path.clone(), Skip::TooLarge);
                    continue;
                }
                let hash = hash(&body);
                let is_reused = file.text.is_none() && self.reused.contains_key(&file.key);
                let sending = Sending { is_reused, ..Sending::now(file.base) };
                let before = self.doubt(&file.key).sent.insert(hash.clone(), sending);
                sent.push((file, hash.clone(), before));
                uploads.push(Upload {
                    path: path.clone(),
                    base: file.base,
                    hash,
                    modified: modified_now(&file.local),
                    body,
                });
            }
            self.save()?;
            let mut answers = Answers::default();
            let answers_now = self.remote.put(uploads);
            let has_room = self.full.follow(self.remote.usage());
            for ((file, hash, before), answer) in sent.into_iter().zip(answers_now) {
                let Outgoing { key, local, .. } = file;
                match answer {
                    Ok(row) if !row.deleted && row.hash == hash && super::key(&row.path) == *key => {
                        // 調べた後に変わった中身を送ったなら、次も必ず読む
                        let stamp = local.stamp.clone().filter(|_| hash == local.hash);
                        self.undoubt(key, |doubt| doubt.sent.retain(|sent, _| *sent != hash));
                        self.remember(key, local.path.clone(), &row, stamp);
                        self.pass(row.seq);
                        // 調べた後に変わった中身でも、端末のものが届いた
                        if let Some(local) = self.scan.files.get_mut(key) {
                            local.hash.clone_from(&hash);
                        }
                        if let Some(reused) = self.reused.get_mut(key) {
                            *reused = hash;
                        }
                    }
                    Ok(_) => answers.stop(Stopped::Server(200)),
                    Err(failure) => {
                        if let Failure::Stale(row) = &failure
                            && before.is_none()
                            && file.text.is_none()
                        {
                            self.stale.insert(key.clone(), (hash.clone(), row.seq));
                        }
                        if failure.is_refusal() {
                            self.undoubt(key, |doubt| {
                                doubt.sent.remove(&hash);
                                doubt.sent.extend(before.map(|before| (hash.clone(), before)));
                            });
                        }
                        let is_unfit = matches!(
                            failure,
                            Failure::Full
                                | Failure::TooLarge
                                | Failure::NameTaken
                                | Failure::Unexpected(400..500)
                        );
                        if file.text.is_some() && is_unfit {
                            // ただの削除にするので、できなかったこととしては知らせない
                            self.unmarked.insert(key.clone());
                        } else if failure == Failure::Full {
                            self.leave(Stopped::Full);
                            // 同じまとまりの、ほかのファイルが空きを作ったのなら、次の回に送ってみる
                            if !has_room {
                                self.full.files.insert(key.clone(), hash);
                            }
                        } else {
                            self.refused(key, &local.path, failure, &mut answers);
                        }
                    }
                }
            }
            again |= self.finish_group(answers)?;
        }
        Ok(again)
    }

    /// 1 つのファイルの失敗を、待つ、飛ばす、やめるに分ける。
    pub(super) fn refused(&mut self, key: &str, path: &str, failure: Failure, answers: &mut Answers) {
        match failure {
            Failure::Offline => {
                answers.has_doubt = true;
                self.leave(Stopped::Offline);
            }
            Failure::Stale(row) if super::key(&row.path) == key => {
                self.wait_for(row);
                answers.again = true;
            }
            // もう一度受け取れば、知らない種類と分かる
            Failure::StaleUnknown => answers.again = true,
            // サーバーにその行がない。新しいファイルとして送り直す
            Failure::NotFound => {
                self.is_dirty |= self.record.files.remove(key).is_some();
                answers.again = true;
            }
            // やり直しても残るなら、サーバーがほかのファイルと同じ名前とみなしている
            Failure::NameTaken | Failure::Stale(_) => {
                self.skipped.insert(path.to_owned(), Skip::SameName);
                answers.again = true;
            }
            Failure::TooLarge | Failure::Unexpected(413) => {
                self.skipped.insert(path.to_owned(), Skip::TooLarge);
            }
            Failure::Unexpected(400) => drop(self.skipped.insert(path.to_owned(), Skip::BadName)),
            other => answers.stop(stopped(other)),
        }
    }

    /// 記録を保存する。答えのないものがあれば、つながっているかを確かめてから続ける。
    pub(super) fn finish_group(&mut self, answers: Answers) -> Result<bool, Halted> {
        self.save()?;
        if answers.stopped.is_some() {
            return Err(answers.stopped);
        }
        let is_new = answers.has_doubt && self.receive()?;
        Ok(answers.again || is_new)
    }
}

/// 1 回のまとまりの答えから分かったこと。
#[derive(Default)]
pub(super) struct Answers {
    /// サーバーが先に変わっていた。
    pub(super) again: bool,
    /// 答えがないか、受け取った行と合わない。
    pub(super) has_doubt: bool,
    stopped: Option<Stopped>,
}

impl Answers {
    fn stop(&mut self, stopped: Stopped) {
        self.stopped.get_or_insert(stopped);
    }
}

/// 送るファイルの更新日時。読めないか、1970 年より前なら None。
fn modified_now(local: &Local) -> Option<u64> {
    let time = fs::metadata(&local.file).ok()?.modified().ok()?;
    time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_millis().try_into().ok()
}
