//! 調べた結果から、することを決める。たくさんなくなったときに、消してよいかも尋ねる。
use super::{Answer, Base, Halted, Incoming, Kept, Outgoing, Round, Stopped, hash};
use crate::store::daily_start;
use crate::sync::{Action, Entry, Kind, Local, Mark, Row, Transport, decide, key, too_many};
use jiff::civil::Date;
use std::collections::{BTreeMap, BTreeSet};

/// 調べた結果から決めた、ファイルかサーバーを変える仕事。始める前に、記録の `doubts` に入れて保存する。
#[derive(Default)]
pub(super) struct Plan {
    /// 端末から外す `key` とファイル。
    pub(super) removals: Vec<(String, Local)>,
    /// 外すもののうち、ほかの端末で名前を変えたものの、今の `key`。
    pub(super) moves: BTreeMap<String, String>,
    pub(super) incoming: Vec<Incoming>,
    /// どちらにもなく、記録から消す `key`。
    pub(super) ended: Vec<String>,
    /// 中身がもう同じで、記録と名前の書き方だけを合わせる `key` とファイル。
    pub(super) same: Vec<(String, Local, Row)>,
    /// 削除を送る `key`、パス、`base`。
    pub(super) deletions: Vec<(String, String, u64)>,
    pub(super) outgoing: Vec<Outgoing>,
}

impl<T: Transport> Round<'_, T> {
    /// ディスクにあるかもしれないが、中を知らない。消えたことにも、書き込むこともしない。
    pub(super) fn is_hidden(&self, hidden: &BTreeSet<String>, key: &str) -> bool {
        !self.scan.files.contains_key(key)
            && (hidden.contains(key) || key.match_indices('/').any(|(at, _)| hidden.contains(&key[..at])))
    }

    pub(super) fn hidden(&self) -> BTreeSet<String> {
        let lists = [&self.scan.unknown, &self.scan.too_large, &self.scan.clashing];
        lists.into_iter().flatten().map(|path| key(path)).collect()
    }

    /// 覚えているのに、端末にないもの。移した先を送れないメモの、前の名前は入れない。
    pub(super) fn gone(&self) -> BTreeSet<String> {
        let hidden = self.hidden();
        let is_gone = |key: &&String| {
            !self.scan.files.contains_key(*key) && !self.is_hidden(&hidden, key) && !self.is_held(key)
        };
        self.record.files.keys().filter(is_gone).cloned().collect()
    }

    /// 端末に残る中身。`plan` で外すものと、サーバーの中身に置き換わるものは入れない。
    /// 控えを残して置き換わるものは入れる。
    pub(super) fn kept(&self, plan: &Plan) -> Kept {
        let replaced = plan.incoming.iter().filter(|file| !file.keeps_both).map(|file| &file.key);
        let ends: BTreeSet<_> = plan.removals.iter().map(|(key, _)| key).chain(replaced).collect();
        let mut kept = Kept::new();
        for (key, local) in &self.scan.files {
            let is_synced = self.is_usable(&local.path) && !self.record.unknown.contains_key(key);
            if is_synced && !ends.contains(key) {
                kept.entry(local.hash.clone()).or_default().insert(key.clone());
            }
        }
        kept
    }

    /// 削除を送る `gone` から、中身が別の名前で残っているものを除く。残っている 1 件で除くのは、同じ中身の 1 件だけ。
    pub(super) fn lost(&self, mut gone: BTreeSet<String>, kept: &Kept) -> BTreeSet<String> {
        let mut left: BTreeMap<_, _> = kept.iter().map(|(hash, names)| (hash, names.len())).collect();
        gone.retain(|key| match self.known_hash(key).and_then(|hash| left.get_mut(hash)) {
            Some(count) if *count > 0 => {
                *count -= 1;
                false
            }
            _ => true,
        });
        // 中身も変わった移動は、上では見つからない。印だけになった前の名前にも、なくなる文章はない
        gone.retain(|key| {
            self.moved_to(key).is_none()
                && !self.known_hash(key).is_some_and(|hash| self.marked.contains(hash))
        });
        gone
    }

    /// `lost` を消してよいか尋ねる。尋ねたときより多くなくなっていたら、答えは使わない。
    /// `known` は受け取る前に覚えていた件数、`others` は `lost` のほかに、この端末からなくなった件数。
    pub(super) fn refuse_many_gone(
        &mut self,
        known: usize,
        others: usize,
        lost: &BTreeSet<String>,
        answer: &Option<Answer>,
    ) -> Result<(), Halted> {
        let is_agreed = matches!(answer, Some(Answer::DeleteEverywhere(asked)) if lost.is_subset(asked));
        if lost.is_empty() || is_agreed || too_many(known, lost.len() + others).is_none() {
            return Ok(());
        }
        let count = lost.len();
        self.report.gone = lost.clone();
        Err(Some(Stopped::ManyGone(count)))
    }

    /// なくなったものを忘れて、サーバーの行を最初から受け取り直す。
    pub(super) fn forget_to_restore(&mut self) -> Result<(), Halted> {
        for key in self.gone() {
            // 名前を変えたメモは、なくなっていない。前の名前で戻すと、2 つになる
            if self.moved_to(&key).is_some() {
                continue;
            }
            self.record.files.remove(&key);
            // 削除は届いていて、その行がまた来るのかもしれない。それまでに戻したファイルを外さない
            self.doubt(&key).is_edited = true;
        }
        self.record.since = 0;
        self.is_dirty = true;
        self.save()
    }

    /// 1 件ずつ決める。記録だけを直すものは、ここで済ませる。ファイルは、まだ何も変えない。
    pub(super) fn settle(&mut self) -> Result<Plan, Halted> {
        let mut plan = Plan { moves: self.destinations(), ..Plan::default() };
        let hidden = self.hidden();
        let keys: BTreeSet<String> = self
            .scan
            .files
            .keys()
            .chain(self.record.files.keys())
            .chain(self.waiting.keys())
            .chain(self.record.doubts.keys())
            .cloned()
            .collect();
        for key in keys {
            self.check_stop()?;
            if self.is_hidden(&hidden, &key) || self.record.unknown.contains_key(&key) {
                continue;
            }
            let local = self.scan.files.get(&key).cloned();
            let paths = [
                local.as_ref().map(|local| &local.path),
                self.record.files.get(&key).map(|entry| &entry.path),
            ];
            let written = self.waiting.get(&key).filter(|row| !row.deleted).map(|row| &row.path);
            if !paths.into_iter().chain([written]).flatten().all(|path| self.is_usable(path)) {
                continue;
            }
            let is_edited = self.resolve(&key, local.as_ref()) && local.is_some();
            let mut entry = self.record.files.get(&key).cloned();
            let mut row = self.waiting.get(&key).cloned();
            let is_mark = |row: &&mut Row| {
                self.marked.contains(&row.hash) && local.as_ref().is_none_or(|local| local.hash != row.hash)
            };
            if let Some(mark) = row.as_mut().filter(is_mark) {
                if !mark.deleted && local.is_none() && entry.is_none() && self.moves.get(&key).is_some() {
                    // 印を送った後に、記録をなくしていた。続きとして消す
                    let Row { path, seq, hash, .. } = mark.clone();
                    // 置き換えた文章は、もう分からない
                    let sent = Mark { replaced: hash.clone(), sent: [hash.clone()].into() };
                    self.record.marks.insert(key.clone(), sent);
                    entry = Some(Entry { path, seq, hash, stamp: None });
                    self.record.files.extend(entry.clone().map(|entry| (key.clone(), entry)));
                    self.waiting.remove(&key);
                    self.is_dirty = true;
                    row = None;
                } else {
                    mark.deleted = true;
                }
            }
            let template = local.as_ref().is_some_and(|local| self.is_template(&local.path, &local.hash));
            // どの中身とも違う記録にして、変えたものとして決める
            let seq = entry.as_ref().map_or(0, |entry| entry.seq);
            let edited =
                is_edited.then(|| Entry { path: key.clone(), seq, hash: String::new(), stamp: None });
            let known = edited.as_ref().or(entry.as_ref());
            let action = match (&local, &row) {
                (Some(local), Some(row)) if self.is_only_opened(local, known, row) => {
                    Action::Upload { base: row.seq }
                }
                _ => decide(local.as_ref(), known, row.as_ref(), template),
            };
            match (action, local, entry, row) {
                // 大文字と小文字だけを変えた
                (Action::Nothing, Some(local), Some(entry), None) if local.path != entry.path => {
                    plan.outgoing.push(Outgoing { key, local, base: entry.seq, text: None });
                }
                (Action::Nothing, Some(local), Some(entry), None) => {
                    if local.stamp.is_some() && local.stamp != entry.stamp {
                        self.record.files.insert(key, Entry { stamp: local.stamp, ..entry });
                        self.is_dirty = true;
                    }
                }
                (Action::Nothing | Action::Forget, ..) => plan.ended.push(key),
                (Action::Remember, Some(local), _, Some(row)) => plan.same.push((key, local, row)),
                (Action::RemoveLocal, Some(local), ..) => plan.removals.push((key, local)),
                (Action::Download, _, _, Some(row)) => {
                    plan.incoming.push(Incoming { key, row, keeps_both: false, base: None });
                }
                (Action::KeepBoth, Some(local), entry, Some(row)) => {
                    let base = if is_edited { None } else { self.base(&key, &local, entry) };
                    plan.incoming.push(Incoming { key, row, keeps_both: true, base });
                }
                (Action::Upload { base }, Some(local), ..) => {
                    plan.outgoing.push(Outgoing { key, local, base, text: None })
                }
                // 移した先が送れるようになるまで、サーバーには前の名前で残す。待っても済まないので、`work_left` にはしない
                (Action::RemoveRemote { .. }, ..) if self.is_held(&key) => {}
                (Action::RemoveRemote { base }, _, Some(entry), _) => {
                    plan.deletions.push((key, entry.path, base));
                }
                (action, ..) => unreachable!("{action:?} {key}"),
            }
        }
        Ok(plan)
    }

    /// 手元には書いた文章があり、サーバーにあるのは、ほかの端末で開いただけのデイリーノートか。
    /// 手元が記録のままなら、ほかの端末で、わざと消したもの。
    fn is_only_opened(&self, local: &Local, known: Option<&Entry>, row: &Row) -> bool {
        !row.deleted
            && self.is_template(&row.path, &row.hash)
            && local.size > 0
            && local.hash != row.hash
            && known.is_none_or(|entry| entry.hash != local.hash)
    }

    /// 手元とサーバーの両方が書き換える前の中身。分からなければ None。
    /// 前の名前を別のメモが使い直していれば、手元の中身は、記録の中身を書き換えたものではない。
    fn base(&self, key: &str, local: &Local, entry: Option<Entry>) -> Option<Base> {
        if local.kind != Kind::Note || self.moves.get(key).is_some() || self.is_moved_here(key, local) {
            return None;
        }
        match entry {
            Some(entry) => Some(Base::Known(entry.hash)),
            None => self.daily_date(&local.path).map(Base::Daily),
        }
    }

    /// 手元の `key` の文章は、ほかの名前から移してきたものか。まとめると、それが届く前に、前の名前が
    /// サーバーから消えることがある。控えなら同じ中身のまま残るので、届くまで待てる。
    fn is_moved_here(&self, key: &str, local: &Local) -> bool {
        let is_titled = |(old, to): (&String, &String)| to == key && self.record.files.contains_key(old);
        // ほかのアプリで移したか、名前を入れ替えた
        let is_from = |(old, entry): (&String, &Entry)| {
            let now = self.scan.files.get(old).map(|local| &local.hash);
            old != key && entry.hash == local.hash && now != Some(&entry.hash)
        };
        self.moves.iter().any(is_titled) || self.record.files.iter().any(is_from)
    }

    /// 開いただけのデイリーノートか。
    fn is_template(&self, path: &str, hash_now: &str) -> bool {
        self.daily_date(path).is_some_and(|date| hash_now == hash(daily_start(date).as_bytes()))
    }

    /// デイリーノートのパスなら、その日付。
    pub(super) fn daily_date(&self, path: &str) -> Option<Date> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let date = name.strip_suffix(".md")?.parse::<Date>().ok()?;
        (name == format!("{date}.md") && key(folder) == key(&self.daily)).then_some(date)
    }
}
