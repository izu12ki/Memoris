//! 3 台をでたらめに使っても、書いた文章がなくならず、同じになること。
use super::*;
use crate::sync::fake::file_path;
use crate::sync::files::{file_name, parent};
use crate::sync::too_many;
use jiff::ToSpan as _;
use std::cell::Cell;
use std::io::Write as _;
use std::sync::PoisonError;

/// 種から決まる、でたらめな数。
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let n = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let n = (n ^ n >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((n ^ n >> 31) % sides as u64) as usize
    }

    fn one_in(&mut self, sides: usize) -> bool {
        self.roll(sides) == 0
    }
}

/// 3 台を使う人。書く文章には、毎回違う目印（`<12>`）を入れる。
struct Person {
    seed: u64,
    dice: Dice,
    written: usize,
    /// 書いた後、消しても上書きしてもいない目印と、最後に書いた端末。どこかに残っていなければならない。
    alive: BTreeMap<String, usize>,
    /// 目印を消した端末ごとの、時刻（`steps` の数）、その端末のほかのファイルに残っていたか、消した後の、初めての文章。
    dropped: BTreeMap<String, BTreeMap<usize, (usize, bool, String)>>,
    /// 端末と目印ごとの、消した場所の `key`。
    dropped_from: BTreeMap<(usize, String), BTreeSet<String>>,
    /// どこかの端末で、1 度でも消した目印。
    ever_dropped: BTreeSet<String>,
    /// 端末ごとの、最後に終えた同期を始めた時刻。
    synced: [usize; 3],
    /// `seen[a][b]` より前に端末 b でしたことは、端末 a に届いている。
    seen: [[usize; 3]; 3],
    /// 今の同期が送り受けしたパス。
    touched: Vec<String>,
    /// 記録をなくしてから、まだ同期を終えていない端末。
    forgetful: BTreeSet<usize>,
    /// 端末が、サーバーから戻すと答えた `key`。その端末が同期を終えるまで。
    restoring: BTreeMap<usize, BTreeSet<String>>,
    /// フォルダになくても、`removed` にあればよい目印。
    put_away: BTreeSet<String>,
    /// 端末とパスの `key` ごとの、最後に人が書いた文章。今の文章と違えば、同期が書いたもの。
    typed: BTreeMap<(usize, String), String>,
    /// パスの `key` ごとの、今までに書いた文章。
    history: BTreeMap<String, Vec<String>>,
    /// 人が文章 `.0` を `.1` に書き換えた。同じ名前のままか、題名を直した。続きのメモかを、これでたどる。
    edits: BTreeSet<(String, String)>,
    /// `edits` のうち、始まりが同じメモだと分かるもの。消して書き直したものと、ほかのメモの文章に替えたものは入れない。
    grown: BTreeSet<(String, String)>,
    /// 端末と `key` ごとの、名前を直さずに消したか移した文章。同じ名前にまた書けば、同期からは書き換えに見える。
    left: BTreeMap<(usize, String), String>,
    /// `key` ごとの、その名前で始まったメモの数。同期が作った控えも数える。
    begun: BTreeMap<String, usize>,
    /// 今の名前の `key` ごとの、題名を続けて直して通った名前の `key`。`renames.txt` には、初めと終わりだけが残る。
    passed: BTreeMap<String, BTreeSet<String>>,
    /// 前の行がまだあって、`renames.txt` に書けなかった題名の、前の名前の `key`。
    unsaid: BTreeSet<String>,
    /// 次に送る文章が届いたところで、アプリが終わる。同じ回の中では、答えがなくても、受け取り直して済むため。
    ends_at_put: bool,
    /// 今の同期の間に、人がファイルを作った `key`。
    made: BTreeSet<String>,
    /// 同期がまとめた数。
    merged: usize,
    /// 人が前の文章に戻した目印と、そのファイルの `key`。2 台が別々の場所に戻せば、どちらも足した行として残る。
    put_back: BTreeSet<(String, String)>,
    /// まとめたときに、2 回入ってよいと確かめた目印（`check_twice`）。
    twice: BTreeSet<String>,
    /// 端末のフォルダごとの、画面が最後に保存したメモの `key` と文章。
    saved: BTreeMap<PathBuf, (String, String)>,
    /// ほかのアプリが、書いている途中でやめたファイルの、端末と `key` と文章。その端末が次の同期を終えるまで。
    cuts: BTreeSet<(usize, String, String)>,
    steps: Vec<String>,
}

impl Drop for Person {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("種 {}\n{}", self.seed, self.steps.join("\n"));
        }
    }
}

impl Person {
    fn new(seed: u64) -> Self {
        Self {
            seed,
            dice: Dice(seed),
            written: 0,
            alive: BTreeMap::new(),
            dropped: BTreeMap::new(),
            dropped_from: BTreeMap::new(),
            ever_dropped: BTreeSet::new(),
            synced: [0; 3],
            seen: [[0; 3]; 3],
            touched: Vec::new(),
            forgetful: BTreeSet::new(),
            restoring: BTreeMap::new(),
            put_away: BTreeSet::new(),
            typed: BTreeMap::new(),
            history: BTreeMap::new(),
            edits: BTreeSet::new(),
            grown: BTreeSet::new(),
            left: BTreeMap::new(),
            begun: BTreeMap::new(),
            ends_at_put: false,
            passed: BTreeMap::new(),
            unsaid: BTreeSet::new(),
            made: BTreeSet::new(),
            merged: 0,
            put_back: BTreeSet::new(),
            twice: BTreeSet::new(),
            saved: BTreeMap::new(),
            cuts: BTreeSet::new(),
            steps: Vec::new(),
        }
    }

    const PATHS: [&str; 6] = ["a.md", "が.md", "daily/a.md", "daily/2026-12-28.md", "深い/c.md", "p.png"];

    /// 端末 `name` で、`file` の文章を `text` にする前に呼ぶ。消すなら `text` は空。
    fn replace(&mut self, name: usize, folder: &Path, file: &str, text: &str) {
        // 同期が書いている途中の隠れたファイルは、まだ残ったことにならない
        let mut others = tree(folder);
        others.retain(|path, _| !path.ends_with(".memoris-tmp"));
        let before = others.remove(file).unwrap_or_default();
        self.note_edit(name, file, &before, text);
        let typed = self.typed.insert((name, key(file)), text.to_owned());
        // 前にもあった文章では、どちらのときのものを見たのか分からない
        let is_fresh = !self.history.get(&key(file)).is_some_and(|texts| texts.iter().any(|t| t == text));
        let after = if is_fresh { text } else { "" };
        let is_synced = !before.is_empty() && typed.as_ref() != Some(&before);
        for mark in marks(text).filter(|mark| !before.contains(mark)) {
            // 消えたのを見た後で戻したなら、残らなければならない
            if let Some(devices) = self.dropped.get_mut(mark) {
                let is_unseen = |other: usize, time: usize, after: &str| {
                    time >= self.seen[name][other] && !(is_synced && after == before)
                };
                devices.retain(|other, (time, _, after)| *other == name || is_unseen(*other, *time, after));
            }
        }
        for mark in marks(&before).filter(|mark| !text.contains(mark)) {
            // 控えにも残っているなら、なくしたことにはならない
            let has_other = others.values().any(|text| text.contains(mark));
            if !has_other {
                self.alive.remove(mark);
            }
            let dropped =
                self.dropped.entry(mark.into()).or_default().entry(name).or_insert((0, true, "".into()));
            self.ever_dropped.insert(mark.into());
            self.dropped_from.entry((name, mark.into())).or_default().insert(key(file));
            *dropped = (self.steps.len(), dropped.1 && has_other, after.to_owned());
        }
        for mark in marks(text) {
            self.alive.insert(mark.into(), name);
            self.put_away.remove(mark);
        }
        self.excuse_forgetful(name);
        let history = self.history.entry(key(file)).or_default();
        history.extend([before, text.to_owned()].into_iter().filter(|text| marks(text).next().is_some()));
        history.dedup();
    }

    /// `file` の文章を変えたか、書き始めたか、消したことを覚える。
    fn note_edit(&mut self, name: usize, file: &str, before: &str, text: &str) {
        let place = (name, key(file));
        let old = if before.is_empty() { self.left.remove(&place) } else { Some(before.to_owned()) };
        if text.is_empty() {
            self.left.extend(old.map(|old| (place, old)));
            return;
        }
        if before.is_empty() {
            *self.begun.entry(key(file)).or_default() += 1;
        } else {
            self.grown.insert((before.to_owned(), text.to_owned()));
        }
        self.edits.extend(old.map(|old| (old, text.to_owned())));
    }

    /// 2 つの文章が、同じメモのものか。書き足したり、題名を直したり、消した後に前の文章が戻ったりしたもの。
    fn is_same_note(&self, one: &str, other: &str) -> bool {
        Self::are_linked(&self.edits, one, other)
    }

    fn are_linked(edits: &BTreeSet<(String, String)>, one: &str, other: &str) -> bool {
        let (mut seen, mut left) = (BTreeSet::new(), vec![one]);
        while let Some(text) = left.pop() {
            if text == other {
                return true;
            }
            if seen.insert(text) {
                left.extend(edits.iter().filter(|(from, _)| from == text).map(|(_, to)| &**to));
                left.extend(edits.iter().filter(|(_, to)| to == text).map(|(from, _)| &**from));
            }
        }
        false
    }

    /// 端末 `name` で、名前が変わったと画面に伝えた先が、続きのメモか。`renamed` は、前と今のパスと、前の文章。
    /// 続きでなくてもよいのは、`mark_text` に書いた 2 つだけ。行き先の名前で、2 つ以上のメモが始まったときと、
    /// 番号で終わらない前の名前で、2 つ以上のメモが始まったとき。どちらも、始まるたびに数えた `begun` で分かる。
    /// 番号で終わる前の名前を使い直しただけなら、許さない。ただし、2 つ目のメモが名前を空けたことを行に書けず、
    /// 同期する前に 3 つ目が同じ名前を使うと、書き換えに見えるので、後から始まったメモへ付いていくことがある。
    /// 前に始まったメモへ付いていくのは、いつも間違い。
    fn check_renames(&self, name: usize, folder: &Path, renamed: &[(String, String, String)]) {
        for (at, (old, new, text)) in renamed.iter().enumerate() {
            let later = renamed[at + 1..].iter();
            let last = later.fold(new, |now, (from, to, _)| if from == now { to } else { now });
            let Ok(now) = fs::read_to_string(folder.join(last)) else { continue };
            let is_used_again = |path: &str| self.begun.get(&key(path)).is_some_and(|count| *count > 1);
            // `mark_text` の間違いも見つかるよう、別に決める。ここでは、日時の名前は使わない
            let number = old.trim_end_matches(".md").rsplit_once(' ').map_or("", |(_, number)| number);
            let is_numbered = number.parse::<u32>().is_ok();
            let number_of =
                |text: &str| marks(text).next().and_then(|mark| mark[1..mark.len() - 1].parse().ok());
            let is_later = number_of(&now) > number_of(text) as Option<usize>;
            let is_unsaid = self.unsaid.contains(&key(old)) && is_later;
            // 続けて直した途中の名前も、行き先だった。そこで競合して別のメモに替わり、それをまた直すと、
            // 初めのメモは、替わったほうへ付いていく。まとめなくても起きる
            let mut passed = self.passed.get(&key(last)).into_iter().flatten();
            let is_passed_again =
                self.seed >= MERGES && passed.any(|name| *name != key(old) && is_used_again(name));
            let is_limit = is_passed_again
                || is_unsaid
                || is_used_again(new)
                || is_used_again(last)
                || !is_numbered && is_used_again(old);
            // 目印のない、開いただけのデイリーノートは、どのメモか分からない
            let is_known = marks(text).next().is_some() && key(old) != key(new);
            assert!(
                !is_known || is_limit || self.is_same_note(text, &now),
                "端末 {name}: 別のメモに付いていった {old} {text:?} → {last} {now:?}"
            );
        }
    }

    /// 記録がなければ、消した後に戻したファイルと、ほかの端末で消えたファイルは、見分けられない。
    /// 同じ中身の削除が届けば `removed` に移すと決めてあるので、そこにあればよい。
    fn excuse_forgetful(&mut self, name: usize) {
        if self.forgetful.contains(&name) {
            let back = self.alive.iter().filter(|(_, owner)| **owner == name).map(|(mark, _)| mark);
            self.put_away.extend(back.filter(|mark| self.ever_dropped.contains(*mark)).cloned());
        }
    }

    /// 端末 `name` が、`from` の文章 `text` を、同じフォルダの中のほかの場所へ移した。元の場所からは消したことになる。
    fn move_out(&mut self, name: usize, from: &str, text: &str) {
        for mark in marks(text) {
            self.ever_dropped.insert(mark.into());
            self.dropped_from.entry((name, mark.into())).or_default().insert(key(from));
            let devices = self.dropped.entry(mark.into()).or_default();
            devices.entry(name).or_insert((0, true, "".into())).0 = self.steps.len();
        }
        self.left.insert((name, key(from)), text.to_owned());
    }

    /// `key` が `from` のファイルを、`to` へ移した。前の文章に戻した目印も、付いていく。
    fn carry(&mut self, from: &str, to: &str) {
        let there = self.put_back.iter().filter(|(at, _)| *at == key(from));
        let there: Vec<_> = there.map(|(_, mark)| (key(to), mark.clone())).collect();
        self.put_back.extend(there);
    }

    /// `path` でまとめたとき、どちらにも 1 回しかなかった目印が 2 回になってよいのは、その場で訳が分かるときだけ。
    /// 元の中身を推し量って、直した行の前の形も入った（`marks_rewritten`）か、人がこのファイルを前の文章に戻した。
    fn check_twice(&mut self, merge: &merges::Merge) {
        let merges::Merge { path, ours, theirs, text, is_guessed } = merge;
        let count = |text: &str, mark: &str| marks(text).filter(|found| *found == mark).count();
        for mark in marks_twice(text) {
            if count(text, mark) <= count(ours, mark).max(count(theirs, mark)) {
                continue;
            }
            let is_rewritten = *is_guessed && marks_rewritten(text).any(|found| found == mark);
            assert!(
                is_rewritten || self.put_back.contains(&(key(path), mark.to_owned())),
                "まとめて、同じ文章が 2 回入った {path} {ours:?} {theirs:?} → {text:?}"
            );
            self.twice.insert(mark.to_owned());
        }
    }

    /// 端末 `name` が、`start` に始めた同期を終えた。
    fn finish(&mut self, name: usize, folder: &Path, start: usize) {
        self.cuts.retain(|(of, ..)| *of != name);
        self.forgetful.remove(&name);
        self.synced[name] = start;
        self.seen[name] = self.synced;
        let Some(restored) = self.restoring.remove(&name) else { return };
        let files: BTreeMap<_, _> = tree(folder).into_iter().map(|(path, text)| (key(&path), text)).collect();
        // 戻した文章は、この後に誰かが消すまで、残らなければならない
        for mark in files.iter().filter(|(key, _)| restored.contains(*key)).flat_map(|(_, text)| marks(text))
        {
            self.alive.insert(mark.into(), name);
            self.put_away.remove(mark);
            let Some(devices) = self.dropped.get_mut(mark) else { continue };
            // 消した場所のすべてに戻ったなら、この端末は消していない
            let from = self.dropped_from.entry((name, mark.into())).or_default();
            from.retain(|key| !files.get(key).is_some_and(|text| text.contains(mark)));
            if from.is_empty() {
                devices.remove(&name);
            }
            // 前に消えたのは、控えなど、もう 1 つの場所のほう。それだけでは、なくなってよいことにならない
            for (other, (time, has_other, _)) in devices {
                *has_other |= *other == name || *time < self.seen[name][*other];
            }
        }
    }

    /// ディスクが外れたときのように、すべてのファイルがなくなる。
    fn lose_all(&mut self, name: usize, folder: &Path) {
        for path in names(folder) {
            self.replace(name, folder, &path, "");
            fs::remove_file(folder.join(path)).unwrap();
        }
        self.steps.push(format!("  端末 {name}: すべてなくなる"));
    }

    /// なくなってもよいか。ほかの端末が消したか、2 台が、互いの残したほうを消したとき。
    fn may_be_lost(&self, mark: &str) -> bool {
        let owner = self.alive.get(mark);
        self.dropped.get(mark).is_some_and(|devices| {
            let from = |name: &usize| self.dropped_from.get(&(*name, mark.into())).into_iter().flatten();
            let places: BTreeSet<_> = devices.keys().flat_map(from).collect();
            devices.len() > 1 && places.len() > 1
                || devices.iter().any(|(name, (_, has_other, _))| Some(name) != owner && !has_other)
        })
    }

    /// `path` を、前に書いた文章に戻す。
    fn put_back(&mut self, name: usize, folder: &Path, path: &str) {
        let files = names(folder);
        let old = files.iter().find(|found| key(found) == key(path));
        let file = folder.join(old.map_or(path, |old| old));
        let now = fs::read_to_string(&file).unwrap_or_default();
        let texts = self.history.get(&key(path)).into_iter().flatten().rev();
        let texts: Vec<String> = texts.filter(|text| **text != now).take(2).cloned().collect();
        let Some(text) = texts.get(self.dice.roll(texts.len().max(1))) else { return };
        let back = marks(text).filter(|mark| !now.contains(mark));
        self.put_back.extend(back.map(|mark| (key(path), mark.to_owned())));
        let edit = (now.clone(), text.clone());
        let is_known = self.grown.contains(&edit);
        self.replace(name, folder, old.map_or(path, |old| old), text);
        // 同じ名前にあった、別のメモの文章かもしれない。続きなら、もうつながっている
        if !is_known {
            self.grown.remove(&edit);
        }
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        self.keep_base(folder, &file, text);
        fs::write(file, text).unwrap();
        self.steps.push(format!("  端末 {name}: 前の文章に戻す {path} {now:?} → {text:?}"));
    }

    /// 端末 `name` のフォルダで、1 つのことをする。
    fn act(&mut self, name: usize, folder: &Path) {
        let path = Self::PATHS[self.dice.roll(Self::PATHS.len())];
        self.act_on(name, folder, path);
    }

    /// 同期の間に、`path` か、どこかで 1 つのことをする。
    fn act_during_sync(&mut self, name: usize, folder: &Path, path: Option<&str>) {
        let before = names(folder);
        match path {
            Some(path) => self.act_on(name, folder, path),
            None => self.act(name, folder),
        }
        self.made.extend(names(folder).difference(&before).map(|path| key(path)));
    }

    /// 大文字と小文字を区別するディスクでは、同期が受け取っている間に人が作ったファイルが、
    /// 大文字と小文字だけ違う名前で並ぶことがある。どちらも残り、画面が知らせるので、人が片方の名前を変える。
    /// 人が作っていないのに並んだなら、同期の間違い。
    /// ここで見逃すことは、`a_file_made_while_receiving_is_found_in_any_case` が確かめる。
    fn part_same_names(&mut self, name: usize, folder: &Path) {
        let mut seen = BTreeSet::new();
        for path in shown(folder) {
            if seen.insert(key(&path)) {
                continue;
            }
            assert!(self.made.contains(&key(&path)), "同期が、同じ名前のファイルを作った {path}");
            let text = fs::read_to_string(folder.join(&path)).unwrap();
            self.move_out(name, &path, &text);
            let extension = path.rsplit_once('.').unwrap().1;
            let to = join(parent(&path), &format!("別 {}.{extension}", self.steps.len()));
            fs::rename(folder.join(&path), folder.join(&to)).unwrap();
            self.steps.push(format!("  端末 {name}: 同じ名前を分ける {path} → {to}"));
        }
        self.made.clear();
    }

    /// 2 つか 3 つのファイルの中身を、順に送るか、入れ替える。空いた名前には、短い文章を書くことがある。
    fn shuffle(&mut self, name: usize, folder: &Path, files: &[String]) {
        let mut chosen: Vec<&String> = files.iter().filter(|path| path.ends_with(".md")).collect();
        while chosen.len() > 2 + usize::from(self.dice.one_in(3)) {
            chosen.remove(self.dice.roll(chosen.len()));
        }
        if chosen.len() < 2 {
            return;
        }
        let texts: Vec<String> =
            chosen.iter().map(|path| fs::read_to_string(folder.join(path)).unwrap()).collect();
        let last = chosen.len() - 1;
        // 名前を変えたのと同じ
        for (at, (path, text)) in chosen.iter().zip(&texts).enumerate() {
            self.move_out(name, path, text);
            // 名前が同じなら、同期からは書き換えに見える
            self.edits.insert((text.clone(), texts[(at + last) % texts.len()].clone()));
        }
        let way = self.dice.roll(3);
        for (i, path) in chosen.iter().enumerate().skip(1) {
            fs::write(folder.join(path), &texts[i - 1]).unwrap();
        }
        if way == 0 {
            fs::write(folder.join(chosen[0]), &texts[last]).unwrap();
        } else {
            fs::write(folder.join(format!("{}.md", self.steps.len())), &texts[last]).unwrap();
            fs::remove_file(folder.join(chosen[0])).unwrap();
            if way == 1 {
                self.written += 1;
                let text = format!("<{}>", self.written);
                self.replace(name, folder, chosen[0], &text);
                fs::write(folder.join(chosen[0]), text).unwrap();
            }
        }
        self.steps.push(format!("  端末 {name}: 順に送る {way} {chosen:?} {texts:?}"));
    }

    /// どの端末でも同じ 1 つのフォルダを消すか、そこへほかのすべてを移すか写す。またはほかのすべてを消す。
    fn gather(&mut self, name: usize, folder: &Path, way: usize) {
        const TO: &str = "移動";
        let files = shown(folder);
        let (inside, outside): (Vec<&String>, Vec<_>) = files.iter().partition(|path| parent(path) == TO);
        let drop_file = |person: &mut Person, path: &str| {
            person.replace(name, folder, path, "");
            fs::remove_file(folder.join(path)).unwrap();
        };
        if way == 0 {
            inside.iter().for_each(|path| drop_file(self, path));
        } else if way == 3 {
            outside.iter().for_each(|path| drop_file(self, path));
        } else {
            fs::create_dir_all(folder.join(TO)).unwrap();
            for path in outside {
                let to = join(TO, file_name(path));
                if names(folder).iter().any(|found| key(found) == key(&to)) {
                    continue;
                }
                let text = fs::read_to_string(folder.join(path)).unwrap();
                self.replace(name, folder, &to, &text);
                fs::write(folder.join(&to), text).unwrap();
                if way == 1 {
                    drop_file(self, path);
                }
            }
        }
        self.steps.push(format!(
            "  端末 {name}: {} {files:?}",
            ["移した先を消す", "移す", "写す", "元を消す"][way]
        ));
    }

    /// 題名を直して、メモの名前を変える。空いている名前なら、前に使った名前にすることもある。
    fn retitle(&mut self, name: usize, folder: &Path) -> bool {
        let notes: Vec<String> = shown(folder).into_iter().filter(|path| path.ends_with(".md")).collect();
        let Some(old) = notes.get(self.dice.roll(notes.len().max(1))) else { return false };
        let known = ["a.md", "が.md", "題.md", "無題 1.md", "無題 2.md"][self.dice.roll(5)];
        let is_taken = |path: &str| names(folder).iter().any(|found| key(found) == key(path));
        let mut new = join(parent(old), known);
        if is_taken(&new) || self.dice.one_in(2) {
            new = join(parent(old), &format!("題 {}.md", self.steps.len()));
        }
        if is_taken(&new) {
            return false;
        }
        self.retitle_to(name, folder, old, &new);
        if self.dice.one_in(3) {
            self.write_new(name, folder, old);
        }
        true
    }

    /// 人が `file` に書く直前に呼ぶ。半分は画面が保存するのと同じで、前の中身を取っておく。
    /// 半分は、ほかのアプリが書くのと同じで、何もしない。
    fn keep_base(&mut self, folder: &Path, file: &Path, text: &str) {
        if self.seed < MERGES || !self.dice.one_in(2) {
            return;
        }
        let path = file.strip_prefix(folder).unwrap().to_str().unwrap().replace('\\', "/");
        self.saved.insert(folder.to_owned(), (key(&path), text.to_owned()));
        if let Ok(before) = fs::read(file) {
            Bases::new(bases_folder(folder)).keep(&before).unwrap();
            self.steps.push(format!("    取っておく {:?}", String::from_utf8_lossy(&before)));
        }
    }

    /// 前の文章に続けて書くときの区切り。半分は、新しい行にする。
    fn joint(&mut self, before: &str) -> &'static str {
        let is_line = !before.is_empty() && self.seed >= MERGES && self.dice.one_in(2);
        if is_line { "\n" } else { "" }
    }

    /// `path` のメモの、別々の行を直すか、行を足す。どの行を直すかは `at` で決まる。
    fn edit_line(&mut self, name: usize, folder: &Path, path: &str, at: usize) {
        let before = fs::read_to_string(folder.join(path)).unwrap_or_default();
        self.written += 1;
        let mark = format!("<{}>", self.written);
        // 今日のノートは、開いてから書く
        let is_new_daily = before.is_empty() && key(path).starts_with("daily/");
        let shown = if is_new_daily { "# 2026-12-28\n\n" } else { &before };
        let mut lines: Vec<&str> = shown.lines().collect();
        match self.dice.roll(4) {
            0 if at < lines.len() => drop(lines.remove(at)),
            1 if at < lines.len() => lines[at] = &mark,
            _ => lines.insert(at.min(lines.len()), &mark),
        }
        let text = if lines.is_empty() { mark.clone() } else { lines.join("\n") };
        self.replace(name, folder, path, &text);
        let file = folder.join(path);
        self.keep_base(folder, &file, &text);
        fs::write(file, &text).unwrap();
        self.steps.push(format!("  端末 {name}: 行を直す {path} {before:?} → {text:?}"));
    }

    /// ほかのアプリが、同期したばかりの `path` を書いている途中でやめた。空か、行の途中まで。
    /// 前の中身は、画面で開いて保存したときに、取っておいたことにする。
    fn cut(&mut self, name: usize, folder: &Path, path: &str) {
        let file = folder.join(path);
        let Ok(before) = fs::read_to_string(&file) else { return };
        // 切れたところの前が改行なら、消したのと見分けられない
        let is_inside = |at: &usize| !before[..*at].ends_with('\n') && !before[*at..].starts_with('\n');
        let places: Vec<usize> = before.char_indices().map(|(at, _)| at).skip(1).filter(is_inside).collect();
        let text = match places.get(self.dice.roll(places.len() + 2)) {
            Some(at) => &before[..*at],
            None => ["", "\n"][self.dice.roll(2)],
        };
        if before.trim().is_empty() {
            return;
        }
        self.replace(name, folder, path, text);
        if self.dice.roll(4) > 0 {
            Bases::new(bases_folder(folder)).keep(before.as_bytes()).unwrap();
        }
        fs::write(file, text).unwrap();
        self.cuts.insert((name, key(path), text.to_owned()));
        self.steps.push(format!("  端末 {name}: 途中で切れる {path} {before:?} → {text:?}"));
    }

    /// `path` に、新しいメモを書く。
    fn write_new(&mut self, name: usize, folder: &Path, path: &str) {
        self.written += 1;
        let text = format!("<{}>", self.written);
        self.replace(name, folder, path, &text);
        fs::write(folder.join(path), &text).unwrap();
        self.steps.push(format!("  端末 {name}: 新しいメモを書く {path} {text:?}"));
    }

    /// `path` のメモを書き足す。
    fn write_more(&mut self, name: usize, folder: &Path, path: &str) {
        self.written += 1;
        let before = fs::read_to_string(folder.join(path)).unwrap();
        let text = format!("{before}{}<{}>", self.joint(&before), self.written);
        self.replace(name, folder, path, &text);
        let file = folder.join(path);
        self.keep_base(folder, &file, &text);
        fs::write(file, &text).unwrap();
        self.steps.push(format!("  端末 {name}: 書き足す {path} {text:?}"));
    }

    /// `old` の題名を直し、空いている `new` にする。
    fn retitle_to(&mut self, name: usize, folder: &Path, old: &str, new: &str) {
        self.written += 1;
        let before = fs::read_to_string(folder.join(old)).unwrap();
        let text = format!("{before}{}<{}>", self.joint(&before), self.written);
        self.replace(name, folder, new, &text);
        // 文章は新しい名前にも残るので、前の名前を消しても、なくしたことにはならない
        fs::write(folder.join(new), &text).unwrap();
        self.replace(name, folder, old, "");
        fs::rename(folder.join(old), folder.join(new)).unwrap();
        if Moves::load(&moves_file(folder)).get(&key(old)).is_some() {
            self.unsaid.insert(key(old));
        }
        Moves::add(&moves_file(folder), &[(key(old), key(new))]).unwrap();
        self.keep_base(folder, &folder.join(new), &text);
        self.carry(old, new);
        fs::write(folder.join(new), &text).unwrap();
        self.edits.insert((before.clone(), text.clone()));
        self.grown.insert((before, text.clone()));
        let mut passed = self.passed.get(&key(old)).cloned().unwrap_or_default();
        passed.insert(key(old));
        self.passed.entry(key(new)).or_default().extend(passed);
        // 空いた名前に書くのは、別のメモ
        self.left.remove(&(name, key(old)));
        self.steps.push(format!("  端末 {name}: 題名を変える {old} → {new} {text:?}"));
    }

    fn act_on(&mut self, name: usize, folder: &Path, path: &str) {
        if self.seed >= TITLES && self.dice.one_in(3) && self.retitle(name, folder) {
            return;
        }
        let files: Vec<String> = names(folder).into_iter().collect();
        let old = files.iter().find(|found| key(found) == key(path));
        // フォルダの名前は、もうあるほうに合わせる
        let beside = files.iter().find(|found| key(parent(found)) == key(parent(path)));
        let new = folder.join(join(beside.map_or(parent(path), |found| parent(found)), file_name(path)));
        let shown = shown(folder);
        let some = shown.get(self.dice.roll(shown.len().max(1)));
        let read = |path: &String| fs::read_to_string(folder.join(path)).unwrap();
        if self.seed >= FULL && files.len() > 1 && self.dice.one_in(4) {
            return self.shuffle(name, folder, &files);
        }
        if self.seed >= FULL && self.dice.one_in(8) {
            let way = self.dice.roll(3);
            return self.gather(name, folder, way);
        }
        let step = match (self.dice.roll(22), some) {
            (20..=21, _) => {
                let path = join(beside.map_or(parent(path), |found| parent(found)), file_name(path));
                return self.put_back(name, folder, &path);
            }
            (0..=4, Some(path)) => {
                let text = read(path);
                self.replace(name, folder, path, "");
                fs::remove_file(folder.join(path)).unwrap();
                format!("消す {path} {text:?}")
            }
            (5..=6, Some(from)) if old.is_none() => {
                fs::create_dir_all(new.parent().unwrap()).unwrap();
                // 新しい場所のほうを、ほかの端末が消すこともある
                self.move_out(name, from, &read(from));
                *self.begun.entry(key(path)).or_default() += 1;
                fs::rename(folder.join(from), &new).unwrap();
                self.carry(from, path);
                format!("名前を変える {from} → {path}")
            }
            (7..=8, Some(path)) => {
                let upper = file_name(path).to_uppercase();
                let other = if file_name(path) == upper { upper.to_lowercase() } else { upper };
                let file = folder.join(path);
                fs::rename(&file, file.with_file_name(&other)).unwrap();
                format!("大文字と小文字を変える {path} → {other}")
            }
            (9, _) => {
                let (from, to) = [("daily", "Daily"), ("Daily", "daily")][self.dice.roll(2)];
                // 区別するディスクで両方があれば、移せない
                let moved = fs::rename(folder.join(from), folder.join(to)).is_ok();
                format!("フォルダの名前を変える {from} → {to} {moved}")
            }
            (10, _) if !files.iter().any(|found| key(found) == "daily/2026-12-28.md") => {
                let daily = files.iter().map(|found| parent(found)).find(|found| key(found) == "daily");
                let folder = folder.join(daily.unwrap_or("daily"));
                fs::create_dir_all(&folder).unwrap();
                fs::write(folder.join("2026-12-28.md"), "# 2026-12-28\n\n").unwrap();
                "今日のノートを開く".to_owned()
            }
            _ => {
                self.written += 1;
                let mark = format!("<{}>", self.written);
                let before = old.map(read).unwrap_or_default();
                let kept = if self.dice.one_in(3) { before.as_str() } else { "" };
                let text = format!("{kept}{}{mark}", self.joint(kept));
                self.replace(name, folder, old.map_or(path, |old| old), &text);
                let file = old.map_or(new, |old| folder.join(old));
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                self.keep_base(folder, &file, &text);
                let mut opened = fs::File::create(&file).unwrap();
                opened.write_all(text.as_bytes()).unwrap();
                // 半分は、ずっと前に書いたことにして、次は読まずに済むようにする
                if self.dice.one_in(2) {
                    let time = Duration::from_secs(1_000_000_000 + self.written as u64);
                    opened.set_modified(SystemTime::UNIX_EPOCH + time).unwrap();
                }
                format!("書く {path} {before:?} → {text:?}")
            }
        };
        self.steps.push(format!("  端末 {name}: {step}"));
    }
}

/// 人が触るファイル。同期が書いている途中の、`.` で始まる隠れたファイルは、消したり名前を変えたりしない。
/// 同期が残していけば、最後にすべてのファイルを比べるので分かる。
fn shown(folder: &Path) -> Vec<String> {
    names(folder).into_iter().filter(|path| !path.ends_with(".memoris-tmp")).collect()
}

/// 文章の中の目印。途中で切れたものは除く。
fn marks(text: &str) -> impl Iterator<Item = &str> {
    let whole = text.split_inclusive('>').filter(|part| part.ends_with('>'));
    whole.filter_map(|part| part.rfind('<').map(|at| &part[at..]))
}

/// 前の同期の後に変わったファイルを、しばらく前に変わったことにする。`leaves` なら、変わったばかりにして、
/// その `key` と文章を返す。テストが遅くても決まったとおりになるよう、少し先の日時にする。
fn settle_new(folder: &Path, leaves: bool) -> BTreeSet<(String, String)> {
    let (now, long, soon) = (SystemTime::now(), Duration::from_secs(60), Duration::from_secs(20));
    let mut fresh = BTreeSet::new();
    for (path, file) in files_in(folder) {
        // もう触ったものは、そのままにする
        if fs::metadata(&file).unwrap().modified().unwrap() + long / 2 < now {
            continue;
        }
        date(&file, if leaves { now + soon } else { now - long });
        if leaves {
            fresh.insert((key(&path), fs::read_to_string(&file).unwrap()));
        }
    }
    fresh
}

/// 文章の中に 2 回以上ある目印。
fn marks_twice(text: &str) -> impl Iterator<Item = &str> {
    let mut seen = BTreeSet::new();
    marks(text).filter(move |mark| !seen.insert(*mark))
}

/// 文章の中に 2 回以上あり、行がどれも違う目印。直した行の、前の形と今の形。
/// 同じ行が 2 回あれば、前に同期した文章が、もう一度入っている。
fn marks_rewritten(text: &str) -> impl Iterator<Item = &str> {
    marks_twice(text).filter(move |mark| {
        let mut seen = BTreeSet::new();
        text.lines().filter(|line| line.contains(mark)).all(|line| seen.insert(line))
    })
}

/// 要求が届かなかったり、答えだけがなくなったり、途中でフォルダが変わったり、アプリが終わったりする。
/// 届かなかった要求が、後で届くこともある。
struct Chaos {
    server: FakeServer,
    person: Arc<Mutex<Person>>,
    name: usize,
    folder: PathBuf,
    /// 何回に 1 回、何かが起きるか。0 なら、何も起きない。
    odds: usize,
}

impl Transport for Chaos {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        let one = |request: &Request| {
            let mut person = self.person.lock().unwrap_or_else(PoisonError::into_inner);
            let event = if self.odds > 0 && person.dice.one_in(self.odds) { person.dice.roll(8) } else { 8 };
            let ends = request.method == Method::Put && std::mem::take(&mut person.ends_at_put);
            let event = if ends { 5 } else { event };
            person.steps.push(format!("    {:?} {} {event}", request.method, request.target));
            let path = request.target.strip_prefix("/v1/files/").and_then(file_path);
            person.touched.extend(path.clone());
            let act = |person: &mut Person| person.act_during_sync(self.name, &self.folder, path.as_deref());
            match event {
                0 => self.server.fail_next(1),
                1 => self.server.lose_next_reply(1),
                2 => act(&mut person),
                4 => std::panic::resume_unwind(Box::new("届く前に終わる")),
                6 | 7 if request.method != Method::Get => self.server.hold_next(1, self.name),
                _ => {}
            }
            let answer = self.server.send(std::slice::from_ref(request)).remove(0);
            match event {
                3 => act(&mut person),
                5 => std::panic::resume_unwind(Box::new("届いた後に終わる")),
                7 => std::panic::resume_unwind(Box::new("途中にあるまま終わる")),
                _ => {}
            }
            answer
        };
        requests.iter().map(one).collect()
    }
}

/// ここからの種では、読んで確かめてから書くまでの間にも、人がファイルを変える。
const GAPS: u64 = 1_000_000;
/// ここからの種では、サーバーの容量も、いっぱいになったり空いたりする。
const FULL: u64 = 2_000_000;
/// ここからの種では、たくさんなくなったことに、いつも「削除を反映する」と答える。
const DELETES: u64 = 3_000_000;
/// ここからの種では、題名を直して名前を変える。
const TITLES: u64 = 4_000_000;
/// ここからの種では、直した文章が届いたところで終わり、その後に題名を直すこともある。
const EDITS: u64 = 5_000_000;

/// ここからの種では、書く人の半分は画面から書き、同期が 2 台の変更をまとめる。行を分けて書くこともある。
const MERGES: u64 = 6_000_000;

/// 移した印の文の始まり。
const MARK: &str = "Memoris moved this note";

/// 端末が覚えている `key`。
fn known_to(device: &Device) -> BTreeSet<String> {
    Record::load(&device.places.record).map(|record| record.files.into_keys().collect()).unwrap_or_default()
}

/// 種 `seed` の手順を行い、すべての端末が同じになり、書いた文章が残っていることを確かめる。
/// 同期がまとめた数を返す。
fn agree(seed: u64) -> usize {
    let person = Arc::new(Mutex::new(Person::new(seed)));
    let (server, devices) = (FakeServer::default(), [Device::new(), Device::new(), Device::new()]);
    // 要求の途中で終わらせると、鍵は、壊れた印が付いたままになる
    let person_now = || person.lock().unwrap_or_else(PoisonError::into_inner);
    let roll = |sides| person_now().dice.roll(sides);
    let log = |step: String| person_now().steps.push(step);
    let clock = Cell::new(NOW);
    let person_for_gap = person.clone();
    let is_ending = Cell::new(false);
    // `limit` 回聞かれたところでやめる。`kills` なら、アプリが終わる。終わったら None
    let sync_one = |name: usize, odds: usize, limit: usize, kills: bool| {
        let device = &devices[name];
        let (mut answer, mut answers) = (None, 0);
        let start = person_now().steps.len();
        person_now().touched.clear();
        let on_server = || -> BTreeSet<String> {
            let rows = server.rows().into_iter().filter(|row| !row.deleted);
            rows.map(|row| String::from_utf8(server.body(&row.path).unwrap()).unwrap()).collect()
        };
        let here = || -> BTreeSet<String> { device.files().into_values().collect() };
        let (texts_before, here_before) = (on_server(), here());
        loop {
            // たまに、同じ秒に 2 台で控えを作る
            if roll(4) > 0 {
                clock.set(clock.get() + 1.second());
            }
            // 前の同期の後に書いたファイルは、しばらくたったことにする。たまに、書いたばかりのままにする
            let leaves = seed >= MERGES && !is_ending.get() && roll(4) == 0;
            let fresh = settle_new(&device.places.folder, leaves);
            log(format!("端末 {name}: 同期 {answer:?} {odds} {limit} {kills} {fresh:?}"));
            let asked = answer.is_some();
            let (live_before, known) = (live(&server), known_to(device));
            let files_before: BTreeSet<_> = device.files().keys().map(|path| key(path)).collect();
            // 題名を直したメモの、前と今の `key` と、今の文章
            let titled: Vec<(String, String, String)> = {
                let texts: BTreeMap<_, _> =
                    device.files().into_iter().map(|(path, text)| (key(&path), text)).collect();
                let moves = device.moves();
                let there = moves.iter().filter_map(|(old, to)| Some((old, to, texts.get(to)?)));
                there.map(|(old, to, text)| (old.clone(), to.clone(), text.clone())).collect()
            };
            let renamed = RefCell::new(Vec::new());
            // 画面が保存したと、同期に答えたメモの `key` と文章
            let known_saved = RefCell::new(BTreeSet::new());
            let (person, folder) = (person.clone(), device.places.folder.clone());
            let transport = Chaos { server: server.clone(), person, name, folder, odds };
            let left = Cell::new(limit);
            let stop = || {
                let is_over = left.replace(left.get().saturating_sub(1)) == 0;
                if is_over && kills {
                    std::panic::resume_unwind(Box::new("書く間に終わる"))
                }
                is_over
            };
            let remote = Remote::new(transport);
            // 途中で終われば、断られたことも忘れる
            let mut refused = device.refused.take();
            let run = || {
                let (answer, now) = (answer.clone(), clock.get());
                let watch = |old: &Path, new: &Path| {
                    let path = |file: &Path| {
                        let path = file.strip_prefix(&device.places.folder).unwrap().to_str().unwrap();
                        path.replace('\\', "/")
                    };
                    let text = fs::read_to_string(old).or_else(|_| fs::read_to_string(new)).unwrap();
                    renamed.borrow_mut().push((path(old), path(new), text));
                };
                // 控えの名前でも、メモが始まる。その名前を人が使い直せば、2 つ目になる
                let begin = |copy: &Path| {
                    let path = copy.strip_prefix(&device.places.folder).unwrap().to_str().unwrap();
                    *person_now().begun.entry(key(&path.replace('\\', "/"))).or_default() += 1;
                };
                let is_saved = |path: &str, body: &[u8]| {
                    let person = person_now();
                    let note = person.saved.get(&device.places.folder);
                    let note = note.filter(|(at, text)| *at == key(path) && text.as_bytes() == body);
                    known_saved.borrow_mut().extend(note.cloned());
                    note.is_some()
                };
                let hooks = Hooks { renamed: &watch, copied: &begin, is_saved: &is_saved, ..hooks(&stop) };
                sync(&device.places, &remote, &mut refused, "競合", "daily", answer, now, &hooks)
            };
            if seed >= GAPS && odds > 0 {
                let (person, folder) = (person_for_gap.clone(), device.places.folder.clone());
                gap::set(Some(Box::new(move || {
                    let mut person = person.lock().unwrap_or_else(PoisonError::into_inner);
                    if person.dice.one_in(3) {
                        let count = person.touched.len().max(1);
                        let which = person.dice.roll(count);
                        let path = person.touched.get(which).cloned().unwrap_or("a.md".into());
                        person.steps.push(format!("    書く直前 {path}"));
                        person.act_during_sync(name, &folder, Some(&path));
                    }
                })));
            }
            let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
            gap::set(None);
            for merge in merges::take() {
                let mut person = person_now();
                person.check_twice(&merge);
                let merges::Merge { path, ours, theirs, text, .. } = merge;
                let place = (key(&path), ours.clone());
                let is_saved = known_saved.borrow().contains(&place);
                assert!(
                    is_saved || !fresh.contains(&place),
                    "書いている途中かもしれないのにまとめた {place:?}"
                );
                let (path_key, _) = place;
                let is_cut = person.cuts.contains(&(name, path_key, ours.clone()));
                assert!(
                    is_saved || !is_cut,
                    "途中で切れたものをまとめた {path} {ours:?} {theirs:?} → {text:?}"
                );
                // まとめたものは、どちらの続きでもある
                person.merged += 1;
                person.steps.push(format!("  端末 {name}: まとめた {path} {ours:?} {theirs:?} → {text:?}"));
                // デイリーノートの名前は、別のメモに使わない
                let is_daily = key(&path) == "daily/2026-12-28.md";
                assert!(
                    is_daily || Person::are_linked(&person.grown, &ours, &theirs),
                    "別々に始まったメモをまとめた {path} {ours:?} {theirs:?} → {text:?}"
                );
                let joined = [(ours, text.clone()), (theirs, text)];
                person.grown.extend(joined.clone());
                person.edits.extend(joined);
            }
            person_now().part_same_names(name, &device.places.folder);
            for (path, text) in device.files().into_iter().chain(device.removed()) {
                assert!(!text.contains(MARK), "印をファイルに書いた {path}");
            }
            let report = match finished {
                Ok(report) => report,
                Err(cause) => match cause.downcast_ref::<&str>() {
                    Some(end) if end.ends_with("終わる") => {
                        log(format!("  → {end}"));
                        return None;
                    }
                    _ => std::panic::resume_unwind(cause),
                },
            };
            log(format!("  → {report:?}"));
            device.refused.replace(refused);
            match report.stopped.clone() {
                Some(Stopped::ManyGone(_)) => {
                    let gone = report.gone.clone();
                    let delete = Answer::DeleteEverywhere(report.gone);
                    // 何も変わらないなら、尋ねたとおりの 1 回の答えで終わる
                    answers += 1;
                    assert!(odds > 0 || answers == 1, "答えたのに、また尋ねた");
                    answer = Some(if seed >= DELETES || roll(2) == 0 {
                        delete
                    } else {
                        Answer::RestoreFromServer
                    });
                    if answer == Some(Answer::RestoreFromServer) {
                        // 前の削除も、もう一度受け取る
                        person_now().forgetful.insert(name);
                        person_now().restoring.entry(name).or_default().extend(gone);
                        person_now().excuse_forgetful(name);
                    }
                }
                stopped => {
                    if stopped.is_none() && !report.work_left && odds == 0 {
                        person_now().check_renames(name, &device.places.folder, &renamed.take());
                    }
                    if stopped.is_none() && !report.work_left {
                        person_now().finish(name, &device.places.folder, start);
                    }
                    // 尋ねない回に、この端末の削除で、サーバーからもこの端末からもなくなる文章は、尋ねる件数より少ない。
                    // ほかの端末に残る写しは、次の同期で外れるので、数に入れない
                    if seed >= FULL && odds == 0 && !asked {
                        let live_now = live(&server);
                        let mut texts: BTreeSet<_> = live_now.values().cloned().collect();
                        texts.extend(here());
                        let keys: BTreeSet<_> = live_now.keys().map(|path| key(path)).collect();
                        let lost = live_before.iter().map(|(path, text)| (key(path), text));
                        let lost: Vec<_> = lost
                            .filter(|(key, text)| !keys.contains(key) && !texts.contains(*text))
                            .collect();
                        assert!(lost.iter().all(|(key, _)| !files_before.contains(key)), "{lost:?}");
                        // 題名を直したメモは、今の文章がサーバーに届いていれば、なくなっていない
                        let is_titled = |key: &String| {
                            titled.iter().any(|(old, to, text)| {
                                let there = live_now.iter().find(|(path, _)| super::key(path) == *to);
                                old == key && there.is_some_and(|(_, now)| now == text)
                            })
                        };
                        let is_deleted = |key: &String| known.contains(key) && !is_titled(key);
                        // 途中で終わった回が残した印は、文章ではない
                        let lost: Vec<_> =
                            lost.into_iter().filter(|(_, text)| !text.contains(MARK)).collect();
                        let count = lost.iter().filter(|(key, _)| is_deleted(key)).count();
                        assert_eq!(too_many(known.len(), count), None, "尋ねずに消えた {lost:?}");
                    }
                    // 題名を直したメモの前の名前は、今の文章がサーバーに届くまで、消えも、印に替わりもしない。
                    // 空いた名前を使った別のメモで上書きするのは、移した先の名前があれば待たないと決めてある
                    if seed >= TITLES && odds == 0 {
                        let live_now = live(&server);
                        for (path, before) in live_before.iter().filter(|(_, text)| !text.contains(MARK)) {
                            let Some((.., text)) = titled.iter().find(|(old, ..)| *old == key(path)) else {
                                continue;
                            };
                            let is_there = live_now.values().any(|now| now.contains(before) || now == text)
                                || live_now
                                    .iter()
                                    .any(|(at, now)| key(at) == key(path) && !now.contains(MARK));
                            let is_same = person_now().is_same_note(before, text);
                            assert!(is_there || !is_same, "届く前に消えた {path} {before:?} → {text:?}");
                        }
                    }
                    // 何も起きない回では、手元に残した文章が、サーバーからなくなることはない
                    if seed >= FULL && odds == 0 && limit == usize::MAX {
                        let (texts_after, here_after) = (on_server(), here());
                        let is_kept = |text: &&String| {
                            texts_after.contains(*text)
                                || !here_before.contains(*text)
                                || !here_after.contains(*text)
                        };
                        assert_eq!(
                            texts_before.iter().find(|text| !is_kept(text)),
                            None,
                            "サーバーから消えた"
                        );
                    }
                    return Some(report);
                }
            }
        }
    };
    // 空きができたと知って、どの端末でも「今すぐ同期」を押す
    let make_room = || {
        server.leave_room(None);
        devices.iter().for_each(|device| drop(device.refused.take()));
    };
    for _ in 0..60 {
        if roll(8) == 0 {
            log("途中にあった要求が届く".into());
            server.deliver_late();
        }
        if roll(30) == 0 {
            log("31 分が過ぎる".into());
            server.drop_held(|_| true);
            devices.iter().for_each(|device| device.wait(31));
        }
        if seed >= FULL && roll(5) == 0 {
            let room = (roll(3) > 0).then(|| roll(10) as u64);
            log(format!("容量の残り {room:?}"));
            server.leave_room(room);
        }
        let name = roll(devices.len());
        let folder = &devices[name].places.folder;
        if roll(30) == 0 {
            person_now().lose_all(name, folder);
            // 消すと答えて送った後に、つながらなくなるか終わって、もう一度尋ねることがある
            sync_one(name, 2, usize::MAX, false);
            sync_one(name, 0, usize::MAX, false);
            continue;
        }
        // 2 台が、同じメモか今日のノートの、別々の行を直す
        if seed >= MERGES && roll(4) == 0 {
            let other = (name + 1) % devices.len();
            let path = ["行.md", "daily/2026-12-28.md"][roll(2)];
            make_room();
            sync_one(name, 0, usize::MAX, false);
            sync_one(other, 0, usize::MAX, false);
            // 片方が、同じ名前で別のメモを始めることもある
            if path == "行.md" && roll(4) == 0 {
                let name = [name, other][roll(2)];
                let folder = &devices[name].places.folder;
                let there = names(folder).into_iter().find(|found| key(found) == key(path));
                if let Some(path) = there {
                    let mut person = person_now();
                    if person.dice.one_in(2) {
                        let to = format!("題 {}.md", person.steps.len());
                        person.retitle_to(name, folder, &path, &to);
                    } else {
                        person.replace(name, folder, &path, "");
                        let file = folder.join(&path);
                        person.keep_base(folder, &file, "");
                        fs::remove_file(file).unwrap();
                        person.steps.push(format!("  端末 {name}: 消す {path}"));
                    }
                    person.write_new(name, folder, &path);
                }
            }
            let cutting = (roll(6) == 0).then(|| [name, other][roll(2)]);
            for name in [name, other] {
                let folder = &devices[name].places.folder;
                fs::create_dir_all(folder.join(path).parent().unwrap()).unwrap();
                if cutting == Some(name) {
                    let there = names(folder).into_iter().find(|found| key(found) == key(path));
                    there.into_iter().for_each(|path| person_now().cut(name, folder, &path));
                    continue;
                }
                for _ in 0..=roll(2) {
                    let at = roll(6);
                    let there = names(folder).into_iter().find(|found| key(found) == key(path));
                    let path = there.as_deref().unwrap_or(path);
                    person_now().edit_line(name, folder, path, at);
                }
            }
            sync_one(other, [0, 0, 4][roll(3)], usize::MAX, false);
            match roll(8) {
                0 | 1 => sync_one(name, 0, roll(30), roll(2) == 0),
                // まとめて書いた直後に終わり、次に始めるまでに、どちらの端末でも書き足す
                2..=4 => {
                    merges::end_after_next(true);
                    sync_one(name, 0, usize::MAX, false);
                    merges::end_after_next(false);
                    for name in [name, other] {
                        let folder = &devices[name].places.folder;
                        let there = names(folder).into_iter().find(|found| key(found) == key(path));
                        if let Some(path) = there.filter(|_| roll(2) == 0) {
                            let at = roll(6);
                            person_now().edit_line(name, folder, &path, at);
                        }
                    }
                    if roll(2) == 0 {
                        sync_one(other, 0, usize::MAX, false);
                    }
                    sync_one(name, 0, usize::MAX, false)
                }
                _ => sync_one(name, [0, 4][roll(2)], usize::MAX, false),
            };
            continue;
        }
        // 「無題 n」を続けて使うか、空いた名前へ題名を直す間、もう 1 台は、あまり同期しない。どの行き先も 1 度しか使わない
        if seed >= TITLES && roll(8) == 0 {
            let other = (name + 1) % devices.len();
            let is_reusing = roll(2) == 0;
            let steps = person_now().steps.len();
            make_room();
            if is_reusing {
                let untitled = format!("無題 {steps}.md");
                person_now().write_new(name, folder, &untitled);
                sync_one(name, 0, usize::MAX, false);
                sync_one(other, 0, usize::MAX, false);
                let last = 1 + roll(2);
                for n in 0..=last {
                    if !folder.join(&untitled).exists() {
                        break;
                    }
                    person_now().retitle_to(name, folder, &untitled, &format!("題 {steps}-{n}.md"));
                    if roll(2) == 0 {
                        sync_one(name, [0, 3][roll(2)], usize::MAX, false);
                    }
                    // 最後は、名前を空けたままにする。印や削除が、もう 1 台に届く
                    if n == last || folder.join(&untitled).exists() {
                        continue;
                    }
                    person_now().write_new(name, folder, &untitled);
                    if roll(4) > 0 {
                        sync_one(name, [0, 3, 3][roll(3)], usize::MAX, false);
                    }
                    // 途中で終わった回の後に、2 つ目からのメモを受け取ることもある
                    if roll(3) == 0 {
                        sync_one(other, 0, usize::MAX, false);
                    }
                }
            } else {
                let [a, b, c] = ["前", "後", "空"].map(|part| format!("{part} {steps}.md"));
                person_now().write_new(name, folder, &a);
                person_now().write_new(name, folder, &b);
                sync_one(name, 0, usize::MAX, false);
                if seed >= EDITS && roll(3) > 0 {
                    person_now().write_more(name, folder, &a);
                    person_now().ends_at_put = true;
                    // 何かが起きる回として扱う。ほかには、めったに起きない
                    sync_one(name, 1000, usize::MAX, false);
                    person_now().ends_at_put = false;
                }
                person_now().retitle_to(name, folder, &b, &c);
                person_now().retitle_to(name, folder, &a, &b);
                server.leave_room(Some(roll(30) as u64));
            }
            sync_one(name, 0, usize::MAX, false);
            sync_one(other, 0, usize::MAX, false);
            continue;
        }
        // たくさんのメモと、その一部の写しを、2 台が別々に片付ける
        if seed >= DELETES && roll(20) == 0 {
            let other = (name + 1) % devices.len();
            let set = |name: usize, path: &str, text: &str| {
                let (mut person, folder) = (person_now(), &devices[name].places.folder);
                // 大文字と小文字だけが違う名前になっていることもある
                let old = names(folder).into_iter().find(|found| key(found) == key(path));
                if text.is_empty() && old.is_none() {
                    return;
                }
                let path = old.as_deref().unwrap_or(path);
                let file = folder.join(path);
                person.replace(name, folder, path, text);
                person.steps.push(format!("  端末 {name}: {path} → {text:?}"));
                if text.is_empty() {
                    fs::remove_file(file).unwrap();
                } else {
                    fs::create_dir_all(file.parent().unwrap()).unwrap();
                    fs::write(file, text).unwrap();
                }
            };
            let mark = || {
                let mut person = person_now();
                person.written += 1;
                format!("<{}>", person.written)
            };
            make_room();
            sync_one(other, 0, usize::MAX, false);
            let copies = 1 + roll(8);
            for n in 0..24 {
                let text = mark();
                set(other, &format!("多い/{n}.md"), &text);
                if n < copies {
                    set(other, &format!("写し/{n}.md"), &text);
                }
            }
            sync_one(other, 0, usize::MAX, false);
            sync_one(name, 0, usize::MAX, false);
            for _ in 0..=roll(3) {
                set(other, &format!("写し/{}.md", roll(copies)), "");
                set(other, &format!("多い/{}.md", roll(24)), &mark());
            }
            sync_one(other, 0, usize::MAX, false);
            (0..24).for_each(|n| set(name, &format!("多い/{n}.md"), ""));
            sync_one(name, [0, 0, 4][roll(3)], usize::MAX, false);
            continue;
        }
        // 2 台が、同じファイルを別々に片付ける
        if seed >= FULL && roll(12) == 0 {
            let other = (name + 1) % devices.len();
            let gather = |name: usize, way| person_now().gather(name, &devices[name].places.folder, way);
            sync_one(other, 0, usize::MAX, false);
            sync_one(name, 0, usize::MAX, false);
            gather(other, 2);
            sync_one(other, 0, usize::MAX, false);
            if roll(2) == 0 {
                sync_one(name, 0, usize::MAX, false);
            }
            gather(other, [0, 0, 3, 1][roll(4)]);
            sync_one(other, 0, usize::MAX, false);
            gather(name, [1, 1, 3, 0][roll(4)]);
            sync_one(name, [0, 0, 4][roll(3)], usize::MAX, false);
            continue;
        }
        // 途中で終わった後は、送り受けしていたファイルを、すぐに戻すことが多い
        let undo = |report: Option<Report>| {
            let mut person = person_now();
            if report.is_some_and(|report| report.stopped.is_none()) || person.dice.one_in(4) {
                return;
            }
            // 怪しいのは、最後のものと、途中まで書いたうちの 1 つ
            let written = |path: &&String| {
                let text = fs::read_to_string(folder.join(path)).ok();
                text.is_some() && person.typed.get(&(name, key(path))) != text.as_ref()
            };
            let written: Vec<String> = person.touched.iter().filter(written).cloned().collect();
            let one = person.dice.roll(written.len().max(1));
            let last = person.touched.last().cloned();
            if let Some(path) = written.get(one).filter(|_| person.dice.one_in(2)).cloned().or(last) {
                person.put_back(name, folder, &path);
            }
        };
        match roll(20) {
            0..=9 => person_now().act(name, folder),
            10..=12 => drop(sync_one(name, 0, usize::MAX, false)),
            13..=16 => {
                person_now().act(name, folder);
                undo(sync_one(name, 4, usize::MAX, false));
            }
            17..=18 => undo(sync_one(name, 0, roll(30), roll(2) == 0)),
            _ => {
                let _ = fs::remove_file(&devices[name].places.record);
                log(format!("端末 {name}: 記録をなくす"));
                // 送ったことも忘れるので、その後に遅れて届いたものは見分けられない
                server.drop_held(|from| from == name);
                let mut person = person_now();
                person.forgetful.insert(name);
                person.excuse_forgetful(name);
            }
        }
    }
    make_room();
    server.deliver_late();
    let mut seq = 0;
    // 競合した行き先の名前を、もう 1 台も続けて直していれば、前の名前を消すのは、さらに次の回になる。まとめなくても起きる
    let late = u64::from(seed >= MERGES);
    is_ending.set(true);
    for round in 0..3 + late {
        seq = last_seq(&server);
        for name in 0..devices.len() {
            let report = sync_one(name, 0, usize::MAX, false).unwrap();
            assert_eq!((report.stopped, report.skipped), (None, BTreeMap::new()), "{round} {name}");
            // 題名を直した先が競合したら、前の名前を消すのは、その次の回になる
            assert!(!report.work_left || seed >= TITLES && round <= late, "{round} {name}");
        }
    }
    // 最後の回には、もう何も送らない。2 台が互いに直し続けていれば、終わらない
    assert_eq!(last_seq(&server), seq, "変えていないのに、送り続けている");
    let files = |name: usize| -> BTreeMap<String, (String, String)> {
        let files = devices[name].files().into_iter();
        // フォルダの名前の大文字と小文字は、端末ごとに違ってよい
        files.map(|(path, text)| (key(&path), (file_name(&path).to_owned(), text))).collect()
    };
    let live = server.rows().into_iter().filter(|row| !row.deleted).map(|row| {
        let body = String::from_utf8(server.body(&row.path).unwrap()).unwrap();
        (key(&row.path), (file_name(&row.path).to_owned(), body))
    });
    let live: BTreeMap<_, _> = live.collect();
    for (name, device) in devices.iter().enumerate() {
        assert_eq!(files(name), live, "端末 {name}");
        assert_eq!(device.files().len(), live.len(), "端末 {name}");
        assert_eq!(device.record().waiting, []);
    }
    let person = person_now();
    let removed: Vec<_> = devices.iter().flat_map(|device| device.removed().into_values()).collect();
    let is_lost = |mark: &&String| {
        let is_put_away = person.put_away.contains(*mark) && removed.iter().any(|text| text.contains(*mark));
        !live.values().any(|(_, text)| text.contains(*mark)) && !person.may_be_lost(mark) && !is_put_away
    };
    assert_eq!(person.alive.keys().find(is_lost), None, "書いた文章がなくなった");
    for (path, (_, text)) in &live {
        let count = |mark: &str| marks(text).filter(|found| *found == mark).count();
        let twice = marks_twice(text).find(|mark| !person.twice.contains(*mark) || count(mark) > 2);
        assert_eq!(twice, None, "同じ文章が 2 回入った {path} {text:?}");
    }
    person.merged
}

/// 乱数のテストの言い訳が、広すぎない。
#[test]
fn one_place_cleared_on_two_devices_is_no_excuse() {
    let lost = |second: &str| {
        let (mut person, folders) = (Person::new(0), [Device::new(), Device::new()]);
        for (name, device) in folders.iter().enumerate() {
            let folder = &device.places.folder;
            for path in ["a.md", "b.md"] {
                person.replace(name, folder, path, "<1>");
                fs::write(folder.join(path), "<1>").unwrap();
            }
        }
        for (name, path) in ["a.md", second].into_iter().enumerate() {
            person.replace(name, &folders[name].places.folder, path, "");
        }
        person.may_be_lost("<1>")
    };
    assert_eq!((lost("a.md"), lost("b.md")), (false, true));
}

#[test]
fn a_repeated_line_is_no_excuse() {
    let excused = |text: &'static str| marks_rewritten(text).collect::<Vec<_>>();
    assert_eq!(excused("# d\n\n<1>\n<2>\n<1><3>"), ["<1>"]);
    assert_eq!(excused("# d\n\n<1><3>\n<2>\n<1><3>"), [""; 0]);
}

/// 同期がまとめた数の合計を返す。
fn agree_on_all(seeds: impl Iterator<Item = u64> + Clone + Send) -> usize {
    let merged = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get() as u64);
    std::thread::scope(|scope| {
        for first in 0..threads {
            let seeds = seeds.clone().skip(first as usize).step_by(threads as usize);
            let merged = &merged;
            scope.spawn(move || {
                for seed in seeds {
                    merged.fetch_add(agree(seed), Ordering::Relaxed);
                }
            });
        }
    });
    merged.into_inner()
}

#[test]
fn three_devices_always_agree() {
    // 70 からは、めったに見つからない間違いを見つけた種。順に、戻したメモを遅れて届いた削除で消す（99、607、1277）、
    // `removed` へ移さずに消す、印を付ける前に送る、遅れて届いた文章で置き換える、
    // 調べたときの中身を覚える、途中まで書いたものを忘れる、
    // 済んだ印を消さない
    // Windows は、小さなファイルを何十万回も読み書きするのが遅い。間違いを見つけた種はすべて残し、
    // ほかは種類ごとに数を減らす。減らした種も、Linux と macOS では確かめる
    let some = |all: u64| if cfg!(windows) { all / 4 } else { all };
    let merged = agree_on_all(
        (0..some(70))
            .chain([99, 607, 1277, 112, 369, 760, 2439, 6267, 343])
            .chain(GAPS..GAPS + some(30))
            .chain(FULL..FULL + some(30))
            // 移した先が消えたのに尋ねない
            .chain([FULL + 105])
            .chain(DELETES..DELETES + some(12))
            .chain(TITLES..TITLES + some(40))
            // 移した先を消し、印だけが残っている
            .chain([TITLES + 93])
            // 終えられなかった回の後に、使い直した名前の題名を直す
            .chain([TITLES + 100])
            .chain(EDITS..EDITS + some(20))
            .chain(MERGES..MERGES + some(60)),
    );
    // まとめていなければ、確かめたことにならない
    println!("まとめた数: {merged}");
    assert!(merged >= some(60) as usize, "{merged}");
}

/// 種を増やして、手元で確かめる。`MEMORIS_SYNC_SEEDS=1000..6000`。
#[test]
#[ignore = "時間がかかる"]
fn three_devices_agree_on_more_seeds() {
    let range = std::env::var("MEMORIS_SYNC_SEEDS").unwrap_or("1000..6000".into());
    let (from, to) = range.split_once("..").unwrap();
    let merged = agree_on_all(from.parse().unwrap()..to.parse().unwrap());
    println!("まとめた数: {merged}");
}
