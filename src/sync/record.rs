//! 最後に同期したときの、フォルダとサーバーの様子。設定フォルダの `sync.json` に置く。鍵は入れない。
use super::curl::LONGEST;
use super::remote::{Listed, Unknown, is_hash, is_safe, listed};
use super::{Kind, Row, key};
use crate::store::{Stamp, replace_own};
use rune_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const VERSION: u64 = 1;

/// 送ってからこれだけ過ぎれば、要求が遅れて届くことはない。
pub const LATE: Duration = LONGEST.saturating_add(Duration::from_secs(60));

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: String,
    pub seq: u64,
    pub hash: String,
    /// `Local` の `stamp` をそのまま入れる。同じなら、次は読まずに `hash` を使う。None なら、次に必ず読む。
    /// 書いたばかりのファイルは None にする。
    pub stamp: Option<Stamp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// サーバーの ID。
    pub server: String,
    pub folder: PathBuf,
    /// 最後に受け取った `seq`。
    pub since: u64,
    /// 鍵は、`Entry` の `path` の `key`。
    pub files: BTreeMap<String, Entry>,
    /// 受け取ったが、まだ端末に当てていない行。`since` はもう過ぎているので、なくすと二度と届かない。
    /// 1 つの `key` に 1 行だけ。
    pub waiting: Vec<Row>,
    /// この版が知らない種類の行。鍵は、パスの `key`。`since` はもう過ぎているので、届いたままの形で取っておく。
    /// `load` は、そのときの版が知っている種類になった行を `waiting` に移す。だから、種類を増やした新しい版は、
    /// `VERSION` を上げなくても、サーバーからもう一度受け取らなくても、更新の後の初めての同期で受け取れる。
    pub unknown: BTreeMap<String, Unknown>,
    /// 済んだか分からないこと。鍵は、パスの `key`。済んだと分かれば消す。
    pub doubts: BTreeMap<String, Doubt>,
    /// 移した前の名前に送った印。鍵は、前の名前の `key`。前の版の記録にはない。
    pub marks: BTreeMap<String, Mark>,
}

/// 1 つの名前に送った、移した印（`moved_text`）。印の `hash` だけでは、終わった後に、印だと分からない。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mark {
    /// 印で置き換えた文章の `hash`。送り直すときに、同じ印を作る。
    pub replaced: String,
    /// 送ったか、送ろうとした印の `hash`。
    pub sent: BTreeSet<String>,
}

/// 1 つのファイルの、始めたが、済んだか分からないこと。始める前に保存する。
/// 答えが届かないか、途中でアプリが終わっても、手元の文章が、いつの変更の上に書かれたかを間違えないためにある。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Doubt {
    /// 送った中身の `hash` ごとの要求。
    pub sent: BTreeMap<String, Sending>,
    /// 送った削除。
    pub deletion: Option<Sending>,
    /// 手元の中身は、記録と同じでも、人が戻したもの。
    pub is_edited: bool,
    /// 同期が、手元のファイルを変えようとした。
    pub change: Option<Change>,
    /// 同期が、手元とサーバーの変更をまとめて書こうとした。ある間は、`is_edited` は false で、`change` は None。
    pub merging: Option<Merging>,
}

/// 答えの届いていない要求。
#[derive(Debug, Clone, PartialEq)]
pub struct Sending {
    pub at: SystemTime,
    /// 送ったときの行の `seq`。サーバーの行がこれより新しくなれば、もう届いても受け付けられない。
    /// 新しいファイルなら 0。
    pub base: u64,
    /// その後の要求に、サーバーが、前の行のままだと答えた。それでも、まだ途中にあって、これから届くことがある。
    pub is_answered: bool,
    /// 名前を変えたメモの前の名前に、別のメモを送った。前の版の記録にはなく、なければ false。
    pub is_reused: bool,
}

impl Sending {
    pub fn now(base: u64) -> Sending {
        Sending { at: SystemTime::now(), base, is_answered: false, is_reused: false }
    }

    /// `now` までに届いていなければ、もう届かないか。
    fn is_over(&self, now: SystemTime) -> bool {
        self.is_answered && now.duration_since(self.at).is_ok_and(|age| age >= LATE)
    }
}

impl Doubt {
    /// 答えのない要求か。
    pub fn has_requests(&self) -> bool {
        !self.sent.is_empty() || self.deletion.is_some()
    }

    /// 送った後に、サーバーの答えが 1 度もないものがあるか。
    pub fn is_unanswered(&self) -> bool {
        self.sent.values().chain(&self.deletion).any(|sending| !sending.is_answered)
    }

    /// サーバーの行は `seq` で、手元と同じ。その上にまだ届くことがある要求だけを、覚えておく。
    pub fn answer(&mut self, seq: u64, now: SystemTime) {
        *self = self.split_late(seq);
        self.sent.values_mut().chain(&mut self.deletion).for_each(|sending| sending.is_answered = true);
        self.expire(now);
    }

    /// サーバーの行が `seq` でも、まだ届くことがある要求を取り出す。行がなければ 0 を渡す。
    pub fn split_late(&mut self, seq: u64) -> Doubt {
        let sent = self.sent.extract_if(.., |_, sending| sending.base >= seq).collect();
        Doubt { sent, deletion: self.deletion.take_if(|sending| sending.base >= seq), ..Doubt::default() }
    }

    /// `now` に受け取った変更に、新しい行がなかった。
    pub fn expire(&mut self, now: SystemTime) {
        self.sent.retain(|_, sending| !sending.is_over(now));
        self.deletion.take_if(|sending| sending.is_over(now));
    }

    /// 時計が戻ったら、今送ったことにする。いつまでも残らないように。
    pub fn follow_clock(&mut self, now: SystemTime) {
        self.sent.values_mut().chain(&mut self.deletion).for_each(|sending| sending.at = sending.at.min(now));
    }
}

/// 同期が手元のファイルを変える前の様子。
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// 書く中身の `hash`。外すなら None。
    pub hash: Option<String>,
    /// 変える前のファイル。今も同じなら、まだ変えていない。ファイルがなければ None。
    pub before: Option<Stamp>,
}

/// まとめたものを手元に書く前の様子。書き終えていれば、手元は `row` の上で変えたものになる。
#[derive(Debug, Clone, PartialEq)]
pub struct Merging {
    /// まとめた中身の `hash`。
    pub hash: String,
    /// 書く前のファイル。今も同じなら、まだ書いていない。
    pub before: Option<Stamp>,
    /// まとめたサーバーの行。`stamp` は None。
    pub row: Entry,
}

impl Record {
    /// まだ何も同期していない記録。
    pub fn new(server: String, folder: &Path) -> Record {
        Record {
            server,
            folder: folder.to_owned(),
            since: 0,
            files: BTreeMap::new(),
            waiting: Vec::new(),
            unknown: BTreeMap::new(),
            doubts: BTreeMap::new(),
            marks: BTreeMap::new(),
        }
    }

    /// 印を付けた名前が、別の文章になったか、なくなったもの。
    pub fn drop_old_marks(&mut self) {
        let files = &self.files;
        self.marks.retain(|key, mark| {
            files.get(key).is_some_and(|entry| entry.hash == mark.replaced || mark.sent.contains(&entry.hash))
        });
    }

    /// 読めないか、壊れているか、知らない版なら None。サーバーとフォルダが今のものかは、呼ぶ側で確かめる。
    pub fn load(file: &Path) -> Option<Record> {
        let value = rune_json::parse_owned(&fs::read_to_string(file).ok()?).ok()?;
        if value.get("version")?.as_u64()? != VERSION {
            return None;
        }
        let mut files = BTreeMap::new();
        for value in value.get("files")?.as_array()? {
            let entry = read_entry(value)?;
            if files.insert(key(&entry.path), entry).is_some() {
                return None;
            }
        }
        let mut waiting =
            value.get("waiting")?.as_array()?.iter().map(read_row).collect::<Option<Vec<_>>>()?;
        let mut unknown = BTreeMap::new();
        for value in value.get("unknown")?.as_array()? {
            match listed(value)? {
                Listed::Known(row) => waiting.push(row),
                Listed::Unknown(row) => drop(unknown.insert(key(&row.path), row)),
            }
        }
        let keys: BTreeSet<String> = waiting.iter().map(|row| key(&row.path)).collect();
        let mut paths = waiting.iter().map(|row| &row.path).chain(unknown.values().map(|row| &row.path));
        if keys.len() != waiting.len() || !paths.all(|path| is_safe(path)) {
            return None;
        }
        Some(Record {
            server: value.get("server")?.as_str()?.to_owned(),
            folder: value.get("folder")?.as_str()?.into(),
            since: value.get("since")?.as_u64()?,
            files,
            waiting,
            unknown,
            doubts: read_doubts(value.get("doubts")?)?,
            marks: value.get("marks").map_or(Some(BTreeMap::new()), read_marks)?,
        })
    }

    /// フォルダのパスが UTF-8 でなければ、別のフォルダと取り違えないよう、書かずに Err。
    pub fn save(&self, file: &Path) -> io::Result<()> {
        let folder = self.folder.to_str().ok_or(ErrorKind::InvalidData)?;
        let row = |row: &Row| {
            json!({
                "path": (row.path.as_str()),
                "seq": (row.seq),
                "hash": (row.hash.as_str()),
                "size": (row.size),
                "modified": (row.modified.map_or(Value::Null, |time| json!(time))),
                "deleted": (row.deleted),
            })
        };
        let value = json!({
            "version": VERSION,
            "server": (self.server.as_str()),
            "folder": folder,
            "since": (self.since),
            "files": (Value::Array(self.files.values().map(write_entry).collect())),
            "waiting": (Value::Array(self.waiting.iter().map(row).collect())),
            "unknown": (Value::Array(self.unknown.values().map(|row| row.value.clone()).collect())),
            "doubts": (Value::Array(self.doubts.iter().map(write_doubt).collect())),
            "marks": (Value::Array(self.marks.iter().map(write_mark).collect())),
        });
        fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
        replace_own(file, value.to_string().as_bytes())
    }
}

/// 別のフォルダにつなぎ直すとき、`file` の記録を、`folder` の初めての同期のものにする。
/// 前のフォルダから送った要求は、まだ届くことがあるので、その印だけは残す。同じフォルダの記録には触らない。
/// 取っておいた元の中身が、今の記録のものでなくなったら true。別のフォルダのものだったか、記録を読めないとき。
pub fn start_over(file: &Path, folder: &Path, now: SystemTime) -> io::Result<bool> {
    let Some(old) = Record::load(file) else { return Ok(true) };
    if old.folder == folder {
        return Ok(false);
    }
    let mut doubts = old.doubts;
    doubts.retain(|_, doubt| {
        // 手元の中身と、変えかけたファイルのことは、前のフォルダの話
        *doubt = Doubt {
            sent: std::mem::take(&mut doubt.sent),
            deletion: doubt.deletion.take(),
            ..Doubt::default()
        };
        doubt.follow_clock(now);
        // 送った中身も、ここにはない。届いたら、ほかの端末の変更のように扱う
        doubt.sent.values_mut().chain(&mut doubt.deletion).for_each(|sending| sending.is_answered = true);
        doubt.expire(now);
        doubt.has_requests()
    });
    Record { doubts, ..Record::new(old.server, folder) }.save(file)?;
    Ok(true)
}

fn write_entry(entry: &Entry) -> Value {
    json!({
        "path": (entry.path.as_str()),
        "seq": (entry.seq),
        "hash": (entry.hash.as_str()),
        "stamp": (entry.stamp.as_ref().map_or(Value::Null, write_stamp)),
    })
}

fn read_entry(value: &Value) -> Option<Entry> {
    let (path, _, hash) = read_file(value)?;
    let stamp = match value.get("stamp")? {
        Value::Null => None,
        stamp => Some(read_stamp(stamp)?),
    };
    Some(Entry { path, seq: value.get("seq")?.as_u64()?, hash, stamp })
}

fn read_row(value: &Value) -> Option<Row> {
    let (path, kind, hash) = read_file(value)?;
    let (seq, size) = (value.get("seq")?.as_u64()?, value.get("size")?.as_u64()?);
    let modified = value.get("modified").and_then(Value::as_u64);
    Some(Row { path, seq, hash, size, kind, modified, deleted: value.get("deleted")?.as_bool()? })
}

/// パス、種類、中身の `hash`。フォルダの外を指すパスで、ファイルを動かさない。
fn read_file(value: &Value) -> Option<(String, Kind, String)> {
    let path = value.get("path")?.as_str()?.to_owned();
    let hash = value.get("hash")?.as_str()?.to_owned();
    let kind = Kind::of(&path)?;
    (is_safe(&path) && is_hash(&hash)).then_some((path, kind, hash))
}

fn write_doubt((key, doubt): (&String, &Doubt)) -> Value {
    let hash = |hash: &String| json!(hash.as_str());
    let change = doubt.change.as_ref().map_or(Value::Null, |change| {
        let before = change.before.as_ref().map_or(Value::Null, write_stamp);
        json!({ "hash": (change.hash.as_ref().map_or(Value::Null, hash)), "before": before })
    });
    let merging = doubt.merging.as_ref().map_or(Value::Null, |merging| {
        let before = merging.before.as_ref().map_or(Value::Null, write_stamp);
        json!({ "hash": (merging.hash.as_str()), "before": before, "row": (write_entry(&merging.row)) })
    });
    // 0.12.0 は `merging` を読まない。まとめたものを、書き換えていない手元とみなして上書きしないよう、
    // 人が変えたものと伝えて、控えを残させる
    let is_edited = doubt.is_edited || doubt.merging.is_some();
    json!({
        "key": (key.as_str()),
        "sent": (Value::Array(doubt.sent.iter().map(|(hash, one)| write_sending(Some(hash), one)).collect())),
        "deletion": (doubt.deletion.as_ref().map_or(Value::Null, |one| write_sending(None, one))),
        "edited": is_edited,
        "change": change,
        "merging": merging,
    })
}

fn write_mark((key, mark): (&String, &Mark)) -> Value {
    json!({
        "key": (key.as_str()),
        "replaced": (mark.replaced.as_str()),
        "sent": (Value::Array(mark.sent.iter().map(|hash| json!(hash.as_str())).collect())),
    })
}

fn read_marks(value: &Value) -> Option<BTreeMap<String, Mark>> {
    let hash = |value: &Value| value.as_str().filter(|hash| is_hash(hash)).map(str::to_owned);
    let mark = |value: &Value| {
        let sent = value.get("sent")?.as_array()?.iter().map(hash).collect::<Option<_>>()?;
        let mark = Mark { replaced: hash(value.get("replaced")?)?, sent };
        Some((value.get("key")?.as_str()?.to_owned(), mark))
    };
    value.as_array()?.iter().map(mark).collect()
}

fn write_sending(hash: Option<&String>, sending: &Sending) -> Value {
    json!({
        "hash": (hash.map_or(Value::Null, |hash| json!(hash.as_str()))),
        "at": (write_time(sending.at)),
        "base": (sending.base),
        "answered": (sending.is_answered),
        "reused": (sending.is_reused),
    })
}

fn read_sending(value: &Value) -> Option<Sending> {
    Some(Sending {
        at: read_time(value.get("at")?)?,
        base: value.get("base")?.as_u64()?,
        is_answered: value.get("answered")?.as_bool()?,
        is_reused: value.get("reused").map_or(Some(false), Value::as_bool)?,
    })
}

fn read_doubts(value: &Value) -> Option<BTreeMap<String, Doubt>> {
    let hash = |value: &Value| value.as_str().filter(|hash| is_hash(hash)).map(str::to_owned);
    // 外の None は壊れていて、中の None は「ない」
    fn maybe<T>(value: &Value, read: impl Fn(&Value) -> Option<T>) -> Option<Option<T>> {
        if value.is_null() { Some(None) } else { read(value).map(Some) }
    }
    let change = |value: &Value| {
        let before = maybe(value.get("before")?, read_stamp)?;
        Some(Change { hash: maybe(value.get("hash")?, hash)?, before })
    };
    let merging = |value: &Value| {
        let before = maybe(value.get("before")?, read_stamp)?;
        Some(Merging { hash: hash(value.get("hash")?)?, before, row: read_entry(value.get("row")?)? })
    };
    let sent = |value: &Value| Some((hash(value.get("hash")?)?, read_sending(value)?));
    let doubt = |value: &Value| {
        // 前の版の記録にはない
        let merging = value.get("merging").map_or(Some(None), |value| maybe(value, merging))?;
        let doubt = Doubt {
            sent: value.get("sent")?.as_array()?.iter().map(sent).collect::<Option<_>>()?,
            deletion: maybe(value.get("deletion")?, read_sending)?,
            is_edited: value.get("edited")?.as_bool()? && merging.is_none(),
            change: maybe(value.get("change")?, change)?,
            merging,
        };
        Some((value.get("key")?.as_str()?.to_owned(), doubt))
    };
    value.as_array()?.iter().map(doubt).collect()
}

fn write_stamp(stamp: &Stamp) -> Value {
    #[cfg(unix)]
    let own = {
        let (dev, ino, secs, nanos) = stamp.unix;
        json!([dev, ino, secs, nanos])
    };
    #[cfg(not(unix))]
    let own = stamp.created.map_or(Value::Null, write_time);
    json!({ "modified": (write_time(stamp.modified)), "len": (stamp.len), "own": own })
}

fn read_stamp(value: &Value) -> Option<Stamp> {
    let own = value.get("own")?;
    Some(Stamp {
        modified: read_time(value.get("modified")?)?,
        len: value.get("len")?.as_u64()?,
        #[cfg(unix)]
        unix: match own.as_array()? {
            [dev, ino, secs, nanos] => (dev.as_u64()?, ino.as_u64()?, secs.as_i64()?, nanos.as_i64()?),
            _ => return None,
        },
        #[cfg(not(unix))]
        created: if own.is_null() { None } else { Some(read_time(own)?) },
    })
}

/// 1970 年より前か、そこからの秒、残りのナノ秒。
fn write_time(time: SystemTime) -> Value {
    let (before, span) = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(span) => (false, span),
        Err(e) => (true, e.duration()),
    };
    json!([before, (span.as_secs()), (span.subsec_nanos())])
}

fn read_time(value: &Value) -> Option<SystemTime> {
    let [before, secs, nanos] = value.as_array()? else { return None };
    let nanos = u32::try_from(nanos.as_u64()?).ok().filter(|n| *n < 1_000_000_000)?;
    let span = Duration::new(secs.as_u64()?, nanos);
    let epoch = SystemTime::UNIX_EPOCH;
    if before.as_bool()? { epoch.checked_sub(span) } else { epoch.checked_add(span) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// 十分に時間がたってから調べたことにする。
    fn settled(file: &Path) -> Stamp {
        let later = SystemTime::now() + Duration::from_secs(3600);
        Stamp::settled(&fs::metadata(file).unwrap(), later).unwrap()
    }

    fn stamp(modified: SystemTime) -> Stamp {
        let mut stamp = settled(Path::new(env!("CARGO_MANIFEST_DIR")));
        (stamp.modified, stamp.len) = (modified, u64::MAX);
        #[cfg(unix)]
        {
            stamp.unix = (u64::MAX, u64::MAX - 1, -5, 999_999_999);
        }
        #[cfg(not(unix))]
        {
            stamp.created = Some(modified);
        }
        stamp
    }

    fn record() -> Record {
        let epoch = SystemTime::UNIX_EPOCH;
        // Windows の時刻は 100 ナノ秒刻み
        let time = Duration::new(1_800_000_000, 123_456_700);
        let entries = [
            ("daily/が \"1\".md", None),
            ("A.PNG", Some(stamp(epoch + time))),
            ("old.md", Some(stamp(epoch - Duration::new(5, 999_999_900)))),
            ("epoch.md", Some(stamp(epoch))),
        ];
        let entry = |(path, stamp): (&str, _)| {
            (key(path), Entry { path: path.into(), seq: 1 << 53 | 1, hash: HASH.into(), stamp })
        };
        Record {
            server: "id-1".into(),
            folder: "/Users/私/メモ か\u{3099}".into(),
            since: u64::MAX,
            files: entries.into_iter().map(entry).collect(),
            waiting: vec![row("C:a.md", false), row("img/が.webp", true)],
            unknown: [("b.txt".into(), unknown("B.txt", "text"))].into(),
            doubts: doubts().into_iter().map(|(key, doubt)| (key.into(), doubt)).collect(),
            marks: [("old.md".into(), Mark { replaced: HASH.into(), sent: ["e".repeat(64)].into() })].into(),
        }
    }

    fn doubts() -> [(&'static str, Doubt); 6] {
        let sending = |is_answered| Sending {
            at: SystemTime::UNIX_EPOCH + LATE,
            base: 9,
            is_answered,
            is_reused: !is_answered,
        };
        let before = Some(stamp(SystemTime::UNIX_EPOCH));
        let hash = Some(HASH.to_owned());
        let row = Entry { path: "Merging.md".into(), seq: 8, hash: "d".repeat(64), stamp: None };
        let merging = Some(Merging { hash: HASH.into(), before: before.clone(), row });
        [
            ("merging.md", Doubt { merging, ..Doubt::default() }),
            (
                "doubt.md",
                Doubt {
                    sent: [(HASH.into(), sending(true)), ("f".repeat(64), sending(false))].into(),
                    ..Doubt::default()
                },
            ),
            ("deleting.md", Doubt { deletion: Some(sending(false)), ..Doubt::default() }),
            ("edited.md", Doubt { is_edited: true, ..Doubt::default() }),
            ("removing.md", Doubt { change: Some(Change { hash: None, before }), ..Doubt::default() }),
            ("writing.md", Doubt { change: Some(Change { hash, before: None }), ..Doubt::default() }),
        ]
    }

    fn unknown(path: &str, kind: &str) -> Unknown {
        let value = json!({
            "path": path, "seq": 7, "hash": HASH, "size": 3, "kind": kind,
            "modified": 1_600_000_000_123_u64, "deleted": false, "new": [1, "2"],
        });
        Unknown { path: path.into(), seq: 7, deleted: false, value }
    }

    fn row(path: &str, deleted: bool) -> Row {
        let kind = Kind::of(path).unwrap();
        let modified = (!deleted).then_some(1_600_000_000_123);
        Row {
            path: path.into(),
            seq: u64::MAX,
            hash: HASH.into(),
            size: 1 << 53 | 1,
            kind,
            modified,
            deleted,
        }
    }

    /// curl があきらめる前に、忘れてはいけない。
    #[test]
    fn waits_longer_than_curl() {
        assert_eq!((LATE - LONGEST, LATE), (Duration::from_secs(60), Duration::from_secs(31 * 60)));
    }

    #[test]
    fn reads_back_what_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        // 設定フォルダがまだなくても書ける
        let file = dir.path().join("new/sync.json");
        for record in [
            record(),
            Record {
                files: BTreeMap::new(),
                waiting: Vec::new(),
                unknown: BTreeMap::new(),
                doubts: BTreeMap::new(),
                since: 0,
                ..record()
            },
        ] {
            record.save(&file).unwrap();
            assert_eq!(Record::load(&file), Some(record));
        }
        assert_eq!(fs::read_dir(dir.path().join("new")).unwrap().count(), 1);
    }

    /// 前の版の記録には、印も、使い直した名前かどうかもない。
    #[test]
    fn a_record_without_the_newer_fields_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        record().save(&file).unwrap();
        let mut value = rune_json::parse_owned(&fs::read_to_string(&file).unwrap()).unwrap().to_string();
        for field in [r#","reused":true"#, r#","reused":false"#] {
            assert!(value.contains(field));
            value = value.replace(field, "");
        }
        let marks = value.find(r#","marks":["#).unwrap();
        value.replace_range(marks..value.len() - 1, "");
        fs::write(&file, value).unwrap();
        let mut old = Record { marks: BTreeMap::new(), ..record() };
        for doubt in old.doubts.values_mut() {
            doubt.sent.values_mut().chain(&mut doubt.deletion).for_each(|one| one.is_reused = false);
        }
        assert_eq!(Record::load(&file), Some(old));
    }

    /// 0.12.0 は `merging` を読まない。`edited` に従って、控えを残させる。
    #[test]
    fn a_merge_looks_like_an_edit_to_older_versions() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        let (key, doubt) = doubts().into_iter().find(|(_, doubt)| doubt.merging.is_some()).unwrap();
        let one = Record { doubts: [(key.into(), doubt)].into(), ..record() };
        one.save(&file).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        let value = rune_json::parse_owned(&text).unwrap();
        let written = &value.get("doubts").unwrap().as_array().unwrap()[0];
        assert_eq!(written.get("edited").unwrap().as_bool(), Some(true));
        assert!(written.get("change").unwrap().is_null());
        assert_eq!(Record::load(&file), Some(one.clone()));
        // 前の版の記録には `merging` がない
        let start = text.find(r#","merging":{"#).unwrap();
        let end = start + text[start..].find("}}").unwrap() + "}}".len();
        fs::write(&file, format!("{}{}", &text[..start], &text[end..])).unwrap();
        let edited = Doubt { is_edited: true, ..Doubt::default() };
        assert_eq!(Record::load(&file), Some(Record { doubts: [(key.into(), edited)].into(), ..one }));
    }

    /// 種類を増やした新しい版の代わりに、この版が知っている種類の行を、知らないものとして保存しておく。
    #[test]
    fn a_kind_learned_later_is_received() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        let later = [("c.md".into(), unknown("c.md", "note")), ("b.txt".into(), unknown("b.txt", "text"))];
        let before = Record { unknown: later.into(), ..record() };
        before.save(&file).unwrap();
        let now = Record::load(&file).unwrap();
        assert_eq!(now.unknown.keys().collect::<Vec<_>>(), ["b.txt"]);
        let row = now.waiting.iter().find(|row| row.path == "c.md").unwrap();
        assert_eq!((row.seq, row.size, row.modified), (7, 3, Some(1_600_000_000_123)));
        assert_eq!((now.since, now.waiting.len()), (before.since, before.waiting.len() + 1));
    }

    #[test]
    fn reads_back_the_stamp_of_a_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let (note, file) = (dir.path().join("a.md"), dir.path().join("sync.json"));
        fs::write(&note, "a").unwrap();
        for time in [None, Some(SystemTime::UNIX_EPOCH - Duration::new(86_400, 500))] {
            if let Some(time) = time {
                fs::File::options().write(true).open(&note).unwrap().set_modified(time).unwrap();
            }
            let real = settled(&note);
            let mut record = record();
            record.files.get_mut("old.md").unwrap().stamp = Some(real);
            record.save(&file).unwrap();
            assert_eq!(Record::load(&file), Some(record));
        }
    }

    #[test]
    fn a_broken_file_is_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        assert_eq!(Record::load(&file), None);
        assert_eq!(Record::load(dir.path()), None);
        record().save(&file).unwrap();
        let good = fs::read_to_string(&file).unwrap();
        let with = |from: &str, to: &str| {
            assert!(good.contains(from), "{from}");
            good.replacen(from, to, 1)
        };
        for text in [
            String::new(),
            "null".into(),
            "[]".into(),
            "{}".into(),
            "[".repeat(100_000),
            good[..good.len() - 1].into(),
            with(r#""version":1"#, r#""version":2"#),
            with(r#""version":1"#, r#""version":"1""#),
            with(r#""version":1,"#, ""),
            with(r#""server":"id-1""#, r#""server":1"#),
            with(r#""folder":""#, r#""folder":null,"x":""#),
            with(r#""since":18446744073709551615"#, r#""since":-1"#),
            with(r#""since":18446744073709551615"#, r#""since":1.5"#),
            with(r#""files":["#, r#""files":[null,"#),
            with(r#""files":["#, r#""files":{},"x":["#),
            with(r#""stamp":null"#, r#""stamp":1"#),
            with(r#","stamp":null"#, ""),
            with(HASH, "h"),
            with("old.md", "../old.md"),
            with("old.md", "old.txt"),
            // 同じ場所を指す行が 2 つある
            with("old.md", "EPOCH.md"),
            // 待っている行がないか、壊れている
            with(r#""waiting":["#, r#""x":["#),
            with(r#""waiting":["#, r#""waiting":[null,"#),
            with(r#""deleted":true"#, r#""deleted":1"#),
            with("C:a.md", "../a.md"),
            with("C:a.md", "a.txt"),
            with("C:a.md", "IMG/が.WEBP"),
            with(r#""unknown":["#, r#""x":["#),
            with(r#""unknown":["#, r#""unknown":[null,"#),
            with("B.txt", "../B.txt"),
            with(r#""doubts":["#, r#""x":["#),
            with(r#""doubts":["#, r#""doubts":[null,"#),
            with(r#""edited":true"#, r#""edited":1"#),
            with(r#""base":9"#, r#""base":-9"#),
            with(r#""answered":true"#, r#""answered":null"#),
            with(r#""deletion":null"#, r#""x":null"#),
            with(&"f".repeat(64), "h"),
            with(r#""before":null"#, r#""x":null"#),
            with(r#""merging":{"#, r#""merging":1,"x":{"#),
            with(r#""row":{"#, r#""row":null,"x":{"#),
            // 1 秒を超えるナノ秒と、表せない時刻
            with("123456700", "1000000000"),
            with("1800000000,123456700", "18446744073709551615,999999999"),
            with("[true,5,", "[true,18446744073709551615,"),
            with("[true,5,", "[5,"),
        ] {
            fs::write(&file, &text).unwrap();
            assert_eq!(Record::load(&file), None, "{text:.200}");
        }
        fs::write(&file, b"\xff").unwrap();
        assert_eq!(Record::load(&file), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_name_that_is_not_text_is_not_written() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        let folder = Path::new(std::ffi::OsStr::from_bytes(b"/notes\xff")).to_owned();
        let error = Record { folder, ..record() }.save(&file).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidData);
        assert!(!file.exists());
    }

    #[test]
    fn starting_over_keeps_only_requests_that_may_still_arrive() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sync.json");
        let now = SystemTime::now();
        // 記録がないか、壊れていれば、取っておいた中身はどの記録のものでもない
        assert!(start_over(&file, Path::new("/new"), now).unwrap());
        assert!(!file.exists(), "記録がなければ、作らない");
        fs::write(&file, "{").unwrap();
        assert!(start_over(&file, Path::new("/new"), now).unwrap());

        let sending = |minutes: u64, is_answered| Sending {
            at: now - Duration::from_secs(minutes * 60),
            base: 3,
            is_answered,
            is_reused: false,
        };
        let sent = |hash: char, one| (hash.to_string().repeat(64), one);
        let doubt = Doubt {
            sent: [sent('a', sending(30, false)), sent('b', sending(32, false)), sent('c', sending(1, true))]
                .into(),
            deletion: Some(sending(5, false)),
            is_edited: true,
            change: Some(Change { hash: None, before: None }),
            merging: None,
        };
        let old = Doubt { sent: [sent('d', sending(40, false))].into(), is_edited: true, ..Doubt::default() };
        let before = Record { doubts: [("a.md".into(), doubt), ("b.md".into(), old)].into(), ..record() };
        before.save(&file).unwrap();
        assert!(!start_over(&file, &before.folder, now).unwrap());
        assert_eq!(Record::load(&file), Some(before.clone()), "同じフォルダなら、何もしない");

        assert!(start_over(&file, Path::new("/new"), now).unwrap());
        // 新しいフォルダの中身とは関係がないので、後で届いても、手元の文章を残す側にする
        let kept = Doubt {
            sent: [sent('a', sending(30, true)), sent('c', sending(1, true))].into(),
            deletion: Some(sending(5, true)),
            ..Doubt::default()
        };
        let want = Record {
            doubts: [("a.md".into(), kept)].into(),
            ..Record::new(before.server, Path::new("/new"))
        };
        assert_eq!(Record::load(&file), Some(want));
    }
}
