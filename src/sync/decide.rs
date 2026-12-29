//! 1 つのファイルをどう動かすかの決まり。ファイルにも通信にも触らない。
//! 迷うところは、中身が多く残るほうにする。
use super::{Entry, Local, Row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// 中身はもう同じ。記録だけを合わせる。
    Remember,
    /// サーバーの内容にする。
    Download,
    Upload {
        base: u64,
    },
    /// サーバーの内容を元の名前に置き、手元の内容を控えに残す。
    KeepBoth,
    /// 手元から外し、`removed` に移す。
    RemoveLocal,
    RemoveRemote {
        base: u64,
    },
    /// どちらにもない。記録から消す。
    Forget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// 覚えているファイルが、すべてなくなった。
    Everything,
    /// 半分以上の、この件数がなくなった。
    Many(usize),
}

/// これより少なければ、半分以上がなくなっても止めない。
pub const MANY_GONE: usize = 10;

/// `local` がないのは、消えたと分かっているときだけにする。`Scan` の `unknown`・`too_large`・`clashing` には使わない。
/// `remote` は、記録より後に変わった行だけ。`seq` が記録以下の行（自分が送ったもの）は、渡す前に除く。
/// `template` は、開いただけのデイリーノートか。
pub fn decide(local: Option<&Local>, entry: Option<&Entry>, remote: Option<&Row>, template: bool) -> Action {
    let known = entry.map(|e| e.hash.as_str());
    match (local, remote) {
        (Some(local), None) if known == Some(local.hash.as_str()) => Action::Nothing,
        (Some(_), None) => Action::Upload { base: entry.map_or(0, |e| e.seq) },
        (Some(local), Some(row)) => {
            let same = local.hash == row.hash;
            let unchanged = known.map_or(row.deleted && same, |known| known == local.hash);
            match (row.deleted, same) {
                (true, _) if unchanged => Action::RemoveLocal,
                (true, _) => Action::Upload { base: row.seq },
                (false, true) => Action::Remember,
                (false, false) if unchanged || template => Action::Download,
                (false, false) => Action::KeepBoth,
            }
        }
        (None, None) => entry.map_or(Action::Nothing, |e| Action::RemoveRemote { base: e.seq }),
        (None, Some(row)) if !row.deleted => Action::Download,
        (None, Some(_)) if entry.is_some() => Action::Forget,
        (None, Some(_)) => Action::Nothing,
    }
}

/// 端末から消えた件数で、削除を止めるか。`known` は覚えている件数。
pub fn too_many(known: usize, gone: usize) -> Option<Halt> {
    if known >= 2 && gone >= known {
        Some(Halt::Everything)
    } else {
        (gone >= MANY_GONE && gone >= known.div_ceil(2)).then_some(Halt::Many(gone))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Kind;
    use super::*;

    fn local(hash: &str) -> Local {
        Local {
            path: "a.md".into(),
            file: "a.md".into(),
            stamp: None,
            hash: hash.into(),
            size: 1,
            kind: Kind::Note,
        }
    }

    fn entry(hash: &str) -> Entry {
        Entry { path: "a.md".into(), seq: 3, hash: hash.into(), stamp: None }
    }

    /// `-h1` は、消した印。
    fn remote(hash: &str) -> Row {
        let (deleted, hash) = hash.strip_prefix('-').map_or((false, hash), |hash| (true, hash));
        Row {
            path: "a.md".into(),
            seq: 7,
            hash: hash.into(),
            size: 1,
            kind: Kind::Note,
            modified: None,
            deleted,
        }
    }

    fn action(l: Option<&str>, e: Option<&str>, r: Option<&str>, template: bool) -> Action {
        decide(l.map(local).as_ref(), e.map(entry).as_ref(), r.map(remote).as_ref(), template)
    }

    #[test]
    fn follows_the_table() {
        use Action::*;
        let (h1, h2, h3) = (Some("h1"), Some("h2"), Some("h3"));
        let (gone1, gone2) = (Some("-h1"), Some("-h2"));
        let (any, plain, template): (&[bool], &[bool], &[bool]) = (&[false, true], &[false], &[true]);
        for (l, e, r, templates, expected) in [
            // 設計書の表の 8 行
            (h1, h1, h2, any, Download),
            (h2, h1, None, any, Upload { base: 3 }),
            (h2, h1, h2, any, Remember),
            (h3, h1, h2, plain, KeepBoth),
            (h1, h1, gone1, any, RemoveLocal),
            (h2, h1, gone1, any, Upload { base: 7 }),
            (None, h1, None, any, RemoveRemote { base: 3 }),
            (None, h1, h2, any, Download),
            // 記録がないとき
            (h1, None, None, any, Upload { base: 0 }),
            (h1, None, h1, any, Remember),
            (h1, None, h2, plain, KeepBoth),
            (h1, None, h2, template, Download),
            (h1, None, gone1, any, RemoveLocal),
            (h1, None, gone2, any, Upload { base: 7 }),
            (None, None, None, any, Nothing),
            (None, None, h1, any, Download),
            (None, None, gone1, any, Nothing),
            // 残りの組み合わせ
            (h1, h1, None, any, Nothing),
            (h1, h1, h1, any, Remember),
            (h2, h1, h1, plain, KeepBoth),
            (h2, h1, h1, template, Download),
            (h3, h1, h2, template, Download),
            // ほかの端末で書き換えてから消した。手元は変えていない
            (h1, h1, gone2, any, RemoveLocal),
            // 手元で変えた中身が、消した中身と同じ
            (h2, h1, gone2, any, Upload { base: 7 }),
            (h3, h1, gone2, any, Upload { base: 7 }),
            (None, h1, h1, any, Download),
            (None, h1, gone1, any, Forget),
            (None, h1, gone2, any, Forget),
        ] {
            for &template in templates {
                assert_eq!(action(l, e, r, template), expected, "{l:?} {e:?} {r:?} {template}");
            }
        }
    }

    #[test]
    fn never_loses_the_only_copy() {
        let hashes = [None, Some("h1"), Some("h2"), Some("h3")];
        let rows = [None, Some("h1"), Some("h2"), Some("h3"), Some("-h1"), Some("-h2"), Some("-h3")];
        for l in hashes {
            for e in hashes {
                for r in rows {
                    for template in [false, true] {
                        let action = action(l, e, r, template);
                        let case = format!("{l:?} {e:?} {r:?} {template} {action:?}");
                        let deleted = r.and_then(|r| r.strip_prefix('-'));
                        let live = r.filter(|_| deleted.is_none());
                        match action {
                            Action::RemoveLocal => {
                                assert!(l.is_some() && deleted.is_some(), "{case}");
                                assert!(l == e || l == deleted, "{case}");
                            }
                            Action::RemoveRemote { base } => {
                                assert!(l.is_none() && e.is_some() && r.is_none(), "{case}");
                                assert_eq!(base, 3, "{case}");
                            }
                            // 手元の変更を控えなしで上書きしない
                            Action::Download => {
                                assert!(live.is_some() && (l.is_none() || l == e || template), "{case}")
                            }
                            // サーバーの変更を上書きしない
                            Action::Upload { base } => {
                                assert!(l.is_some() && live.is_none(), "{case}");
                                let seen = if r.is_some() { 7 } else { e.map_or(0, |_| 3) };
                                assert_eq!(base, seen, "{case}");
                            }
                            Action::KeepBoth => assert!(l.is_some() && live.is_some() && l != live, "{case}"),
                            Action::Remember => assert!(l.is_some() && l == live, "{case}"),
                            Action::Forget => assert!(l.is_none() && deleted.is_some(), "{case}"),
                            Action::Nothing => assert!(l == e && live.is_none(), "{case}"),
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn stops_when_many_files_are_gone_at_once() {
        for (known, gone, expected) in [
            (0, 0, None),
            (1, 1, None),
            (2, 2, Some(Halt::Everything)),
            (9, 8, None),
            (19, 10, Some(Halt::Many(10))),
            (20, 10, Some(Halt::Many(10))),
            (21, 10, None),
            (10, 10, Some(Halt::Everything)),
            (100, 0, None),
            (100, 49, None),
            (100, 50, Some(Halt::Many(50))),
        ] {
            assert_eq!(too_many(known, gone), expected, "{known} {gone}");
        }
    }

    /// README に書いた、削除を止める条件が、コードと同じ。
    #[test]
    fn readme_states_the_deletion_rules() {
        assert_eq!(too_many(1, 1), None);
        assert_eq!(too_many(2, 2), Some(Halt::Everything));
        assert_eq!(too_many(2 * MANY_GONE, MANY_GONE), Some(Halt::Many(MANY_GONE)));
        assert_eq!(too_many(2 * MANY_GONE + 1, MANY_GONE), None);
        assert_eq!(too_many(MANY_GONE + 1, MANY_GONE - 1), None);
        for (readme, rules) in [
            (
                include_str!("../../README.ja.md"),
                [
                    format!("覚えているメモと画像の半分以上、かつ {MANY_GONE} 件以上が一度になくなったとき"),
                    "2 件以上あって、すべてなくなったとき".to_owned(),
                ],
            ),
            (
                include_str!("../../README.md"),
                [
                    format!(
                        "at least half of the known notes and pictures, and at least {MANY_GONE}, \
                         disappear at once"
                    ),
                    "there were two or more and all of them disappear".to_owned(),
                ],
            ),
        ] {
            for rule in rules {
                assert!(readme.contains(&rule), "{rule}");
            }
        }
    }
}
