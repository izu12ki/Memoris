//! 題名を直したメモを、ほかの端末でも同じメモとして扱うこと。
use super::*;
use crate::sync::{Doubt, moved_text};

const OLD: &str = "無題 1.md";
const NEW: &str = "買い物.md";
const FIRST: &str = "# 無題 1";
const TEXT: &str = "# 買い物";
const MARK: &str = "Memoris moved this note";

/// 印の文が、フォルダにも `removed` にもない。
fn has_no_mark(device: &Device) {
    for (path, text) in device.files().into_iter().chain(device.removed()) {
        assert!(!text.contains(MARK), "{path}: {text}");
    }
}

/// 何も残っていないところまで進み、どちらの端末にも `files` だけがある。
fn settled(server: &FakeServer, devices: [&Device; 2], files: &[(&str, &str)]) {
    for _ in 0..2 {
        devices.iter().for_each(|device| drop(device.sync_all(server)));
    }
    for device in devices {
        assert_eq!(device.files(), map(files));
        assert_eq!((device.moves(), device.record().doubts), (Moves::default(), BTreeMap::new()));
        has_no_mark(device);
    }
    assert_eq!(live(server), map(files));
}

/// 受け取る前に、本文も変わっていた。
#[test]
fn a_new_title_moves_the_file_on_the_other_device() {
    let (server, a, b) = pair(&[(OLD, FIRST)]);
    a.retitle(OLD, NEW, TEXT);
    a.sync_all(&server);
    a.write(NEW, "# 買い物\n卵");
    a.sync_all(&server);
    let renamed = b.sync_watching(&server);
    assert_eq!(renamed, [(b.at(OLD), b.at(NEW))]);
    assert_eq!(b.files(), map(&[(NEW, "# 買い物\n卵")]));
    assert_eq!((b.removed(), live(&server)), (map(&[]), b.files()));
    assert_eq!(a.moves(), Moves::default());
}

#[test]
fn a_chain_of_titles_is_followed_to_the_end() {
    let (server, a, b) = pair(&[("a.md", "# a"), ("other.md", "other")]);
    a.retitle("a.md", "b.md", "# b");
    a.sync_all(&server);
    a.retitle("b.md", "c.md", "# c");
    a.sync_all(&server);
    assert_eq!(b.sync_watching(&server), [(b.at("a.md"), b.at("c.md"))]);
    assert_eq!((b.files(), b.removed()), (map(&[("c.md", "# c"), ("other.md", "other")]), map(&[])));

    a.retitle("c.md", "d.md", "# d");
    a.sync_all(&server);
    a.retitle("d.md", "c.md", "# c, again");
    a.sync_all(&server);
    assert_eq!(b.sync_watching(&server), []);
    assert_eq!((b.files(), b.removed()), (map(&[("c.md", "# c, again"), ("other.md", "other")]), map(&[])));
}

#[test]
fn retitling_everything_offline_does_not_ask() {
    for count in [2, 12] {
        let files: Vec<_> = (0..count).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, b) = pair(&files);
        for (path, text) in &files {
            a.retitle(path, &format!("title {path}"), &format!("new {text}"));
        }
        let report = a.sync(&server);
        assert_eq!((report.stopped, report.gone), (None, BTreeSet::new()));
        assert_eq!(b.sync_watching(&server).len(), count);
        assert_eq!((b.files(), live(&server), b.removed()), (a.files(), a.files(), map(&[])));
        assert_eq!(b.files().len(), count);
    }
}

/// 移したものは尋ねる件数に入れず、「戻す」と答えても、前の名前を戻さない。
#[test]
fn deleted_notes_are_asked_about_without_the_retitled_one() {
    let names: Vec<_> = (0..10).map(|n| format!("{n}.md")).collect();
    let mut files: Vec<_> = names.iter().map(|path| (&**path, "text")).collect();
    files.push((OLD, FIRST));
    let (server, a, b) = pair(&files);
    a.retitle(OLD, NEW, TEXT);
    names.iter().for_each(|path| a.delete(path));
    let report = a.run(only_looks(&server), None);
    assert_eq!(report.gone, names.iter().cloned().collect());
    assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
    *files.last_mut().unwrap() = (NEW, TEXT);
    settled(&server, [&a, &b], &files);
}

#[test]
fn the_old_name_stays_until_the_new_one_arrives() {
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    let before = map(&[(OLD, FIRST), ("other.md", "other")]);
    server.leave_room(Some(0));
    a.retitle(OLD, NEW, "# 買い物\n長くなった文章");
    // 空いた名前を、別の短いメモが使っても、前の文章の上に書かない
    for reuses in [false, true] {
        if reuses {
            a.write(OLD, "s");
        }
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
        b.sync_all(&server);
        assert_eq!((live(&server), b.files()), (before.clone(), before.clone()), "{reuses}");
    }
    a.delete(OLD);
    server.leave_room(None);
    a.sync_all(&server);
    assert_eq!(b.sync_watching(&server), [(b.at(OLD), b.at(NEW))]);
    settled(&server, [&a, &b], &[(NEW, "# 買い物\n長くなった文章"), ("other.md", "other")]);
}

/// 印だけが入らないなら、今までどおりの削除にする。
#[test]
fn a_mark_that_does_not_fit_becomes_a_plain_deletion() {
    let (server, a, b) = pair(&[(OLD, ""), ("other.md", "other")]);
    a.retitle(OLD, NEW, "x");
    server.leave_room(Some(1));
    a.sync_all(&server);
    b.sync_all(&server);
    settled(&server, [&a, &b], &[(NEW, "x"), ("other.md", "other")]);
}

/// 要求がどうなったか。
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cut {
    Never,
    Late,
    AnswerLost,
}

/// `path` への初めての `method` の要求で、つながらなくなるか、アプリが終わる。
fn cut(server: &FakeServer, device: &Device, method: Method, path: &str, how: Cut, kill: bool) {
    let (other, wanted) = (server.clone(), path.to_owned());
    let before = move |request: &Request| {
        let path = request.target.strip_prefix("/v1/files/").and_then(crate::sync::fake::file_path);
        if request.method == method && path.as_ref() == Some(&wanted) {
            if how == Cut::Late {
                other.hold_next(1, 0);
            }
            if how != Cut::Never {
                let _ = other.send(std::slice::from_ref(request));
            }
            if kill {
                std::panic::resume_unwind(Box::new("killed"));
            }
            other.fail_next(1000);
        }
        None
    };
    let killed = device.run_until_killed(Meddler { server: server.clone(), before }, &|| false);
    assert_eq!(killed, kill);
    server.fail_next(0);
}

/// 送る側が、新しい名前、印、削除のどこで切れても、続きから進む。
#[test]
fn an_interrupted_move_goes_on() {
    let places = [(Method::Put, NEW), (Method::Put, OLD), (Method::Delete, OLD)];
    for (method, path) in places {
        for how in [Cut::Never, Cut::Late, Cut::AnswerLost] {
            for (kill, late_first) in [(false, false), (false, true), (true, false), (true, true)] {
                let case = format!("{method:?} {path} {how:?} {kill} {late_first}");
                let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
                a.retitle(OLD, NEW, TEXT);
                cut(&server, &a, method, path, how, kill);
                b.sync_all(&server);
                has_no_mark(&b);
                assert!(b.files().len() >= 2, "{case}");
                if late_first {
                    server.deliver_late();
                    b.sync_all(&server);
                    has_no_mark(&b);
                }
                a.sync_all(&server);
                server.deliver_late();
                for _ in 0..2 {
                    a.sync_all(&server);
                    b.sync_all(&server);
                }
                let want = map(&[(NEW, TEXT), ("other.md", "other")]);
                assert_eq!(
                    (a.files(), b.files(), live(&server)),
                    (want.clone(), want.clone(), want),
                    "{case}"
                );
                has_no_mark(&a);
                has_no_mark(&b);
                assert_eq!(a.moves(), Moves::default(), "{case}");
            }
        }
    }
}

/// 印を送って終わった後に記録をなくしても、印をサーバーに残さない。
#[test]
fn a_mark_is_cleared_even_after_the_record_is_lost() {
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    a.retitle(OLD, NEW, TEXT);
    cut(&server, &a, Method::Delete, OLD, Cut::Never, true);
    fs::remove_file(&a.places.record).unwrap();
    // つながらない回では、覚えた名前を捨てない
    server.fail_next(1);
    assert_eq!(a.sync(&server).stopped, Some(Stopped::Offline));
    settled(&server, [&a, &b], &[(NEW, TEXT), ("other.md", "other")]);
}

/// 受け取る側が、聞かれるたびのどこで終わっても、同じところへ進む。
#[test]
fn a_receiver_killed_while_moving_goes_on() {
    for is_finished in [true, false] {
        for limit in 0.. {
            let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
            a.retitle(OLD, NEW, TEXT);
            if is_finished {
                a.sync_all(&server);
            } else {
                cut(&server, &a, Method::Delete, OLD, Cut::Never, true);
            }
            let left = AtomicUsize::new(limit);
            let kill =
                || left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_err();
            let killed = b.run_until_killed(server.clone(), &kill);
            has_no_mark(&b);
            settled(&server, [&a, &b], &[(NEW, TEXT), ("other.md", "other")]);
            assert_eq!(b.removed(), map(&[]), "{limit}");
            if !killed {
                assert!(limit > 3);
                break;
            }
        }
    }
}

/// 名前を変える直前と直後、新しい中身を書く直前に終わる。
#[test]
fn a_receiver_killed_beside_the_rename_goes_on() {
    for step in 0..3 {
        for edits in [false, true] {
            let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
            a.retitle(OLD, NEW, TEXT);
            a.sync_all(&server);
            let die = || std::panic::resume_unwind(Box::new("killed"));
            let count = std::cell::Cell::new(0);
            if step != 1 {
                gap::set(Some(Box::new(move || {
                    count.set(count.get() + 1);
                    if count.get() > step / 2 {
                        die()
                    }
                })));
            }
            let renamed = |_: &Path, _: &Path| {
                if step == 1 {
                    die()
                }
            };
            let hooks = Hooks { renamed: &renamed, ..hooks(&|| false) };
            let (remote, mut refused) = (Remote::new(server.clone()), Refused::default());
            let run = || sync(&b.places, &remote, &mut refused, "競合", "daily", None, NOW, &hooks);
            assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err());
            gap::set(None);
            let now = if step == 0 { OLD } else { NEW };
            assert_eq!(b.files(), map(&[(now, FIRST), ("other.md", "other")]), "{step}");
            if edits {
                b.write(now, "b が書いた");
                for _ in 0..2 {
                    b.sync_all(&server);
                    a.sync_all(&server);
                }
                assert_eq!((a.files(), live(&server)), (b.files(), b.files()));
                let texts: BTreeSet<_> = b.files().into_values().collect();
                assert_eq!(texts, ["b が書いた", TEXT, "other"].map(String::from).into(), "{step}");
                has_no_mark(&b);
            } else {
                settled(&server, [&a, &b], &[(NEW, TEXT), ("other.md", "other")]);
                assert_eq!(b.removed(), map(&[]));
            }
        }
    }
}

#[test]
fn different_titles_on_two_devices_keep_both_texts() {
    let (server, a, b) = pair(&[(OLD, FIRST)]);
    a.retitle(OLD, "x.md", "# x\na");
    b.retitle(OLD, "y.md", "# y\nb");
    for device in [&a, &b, &a, &b] {
        device.sync_all(&server);
    }
    settled(&server, [&a, &b], &[("x.md", "# x\na"), ("y.md", "# y\nb")]);
}

#[test]
fn text_added_elsewhere_survives_a_new_title() {
    // 印だけが届いて、まだ消えていないところでも
    for is_finished in [true, false] {
        let (server, a, b) = pair(&[(OLD, FIRST)]);
        b.write(OLD, "# 無題 1\nb");
        a.retitle(OLD, NEW, "# 買い物\na");
        if is_finished {
            a.sync_all(&server);
        } else {
            cut(&server, &a, Method::Delete, OLD, Cut::Never, true);
        }
        for device in [&b, &a, &b, &a] {
            device.sync_all(&server);
        }
        settled(&server, [&a, &b], &[(OLD, "# 無題 1\nb"), (NEW, "# 買い物\na")]);
    }
}

#[test]
fn a_name_already_there_is_not_overwritten() {
    let (server, a, b) = pair(&[(OLD, FIRST)]);
    b.write(NEW, "b だけにある");
    a.retitle(OLD, NEW, TEXT);
    a.sync_all(&server);
    assert_eq!(b.sync_watching(&server), [(b.at(OLD), b.at(NEW))]);
    let copy = "買い物 (競合 2026-12-28 153045).md";
    assert_eq!(b.files(), map(&[(NEW, TEXT), (copy, "b だけにある")]));
    assert_eq!(b.removed().into_values().collect::<Vec<_>>(), [FIRST]);
}

#[test]
fn a_file_changed_while_moving_is_left_alone() {
    let (server, a, b) = pair(&[(OLD, FIRST)]);
    a.retitle(OLD, NEW, TEXT);
    a.sync_all(&server);
    let (file, mut done) = (b.at(OLD), false);
    gap::set(Some(Box::new(move || {
        if !std::mem::replace(&mut done, true) {
            fs::write(&file, "b が書いた").unwrap();
        }
    })));
    let report = b.sync(&server);
    gap::set(None);
    assert!(report.work_left);
    assert_eq!(b.files(), map(&[(OLD, "b が書いた"), (NEW, TEXT)]));
    settled(&server, [&b, &a], &[(OLD, "b が書いた"), (NEW, TEXT)]);
}

/// 確かめてから名前を変えるまでの間にできたファイルにも、上書きしない。
#[test]
fn a_file_made_while_moving_is_not_overwritten() {
    let (server, a, b) = pair(&[(OLD, FIRST)]);
    a.retitle(OLD, NEW, TEXT);
    a.sync_all(&server);
    let (file, mut done) = (b.at(NEW), false);
    gap::set(Some(Box::new(move || {
        if !std::mem::replace(&mut done, true) {
            fs::write(&file, "b が書いた").unwrap();
        }
    })));
    let report = b.sync(&server);
    gap::set(None);
    assert!(report.work_left);
    assert_eq!(b.files(), map(&[(OLD, FIRST), (NEW, "b が書いた")]));
    b.sync_all(&server);
    assert_eq!(b.read(NEW), Some(TEXT.into()));
    assert!(b.files().values().any(|text| text == "b が書いた"));
}

/// 同期の間に変えた名前も、削除ではなく移動として伝える。
#[test]
fn a_title_changed_during_a_round_is_still_a_move() {
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    let (folder, moves) = (a.places.folder.clone(), a.places.moves.clone());
    a.write("new.md", "new");
    let retitle = move || {
        fs::rename(folder.join(OLD), folder.join(NEW)).unwrap();
        Moves::add(&moves, &[(key(OLD), key(NEW))]).unwrap();
        fs::write(folder.join(NEW), TEXT).unwrap();
    };
    let other = server.clone();
    let act = move || {
        retitle();
        put(&other, "from-b.md", 0, "b");
    };
    a.run(just_before(&server, Method::Put, "new.md", act), None);
    a.sync_all(&server);
    assert_eq!(b.sync_watching(&server), [(b.at(OLD), b.at(NEW))]);
    assert_eq!((b.files(), b.removed()), (a.files(), map(&[])));
}

/// 送ったことのない `a` を `b` にした後、空いた名前の別のメモを `c` にする。
#[test]
fn a_reused_name_leads_to_its_own_new_title() {
    let (server, a, b) = pair(&[("other.md", "other")]);
    a.write("a.md", "# a");
    a.retitle("a.md", "b.md", "# b");
    a.write("a.md", "# another a");
    a.sync_all(&server);
    assert_eq!(a.moves(), Moves::default());
    b.sync_all(&server);
    a.retitle("a.md", "c.md", "# c");
    a.sync_all(&server);
    assert_eq!(b.sync_watching(&server), [(b.at("a.md"), b.at("c.md"))]);
    settled(&server, [&a, &b], &[("b.md", "# b"), ("c.md", "# c"), ("other.md", "other")]);
}

/// 同じことを、別のメモを送っている回の間にする。正しい行き先が分からないので、ただの削除にする。
#[test]
fn a_reused_name_retitled_during_the_round_never_leads_to_the_first_note() {
    let (server, a, b) = pair(&[("other.md", "other")]);
    a.write("a.md", "# a");
    a.retitle("a.md", "b.md", "# b");
    a.write("a.md", "# another a");
    let (folder, moves, other) = (a.places.folder.clone(), a.places.moves.clone(), server.clone());
    a.write("z.png", "picture");
    let act = move || {
        // `a.md` を送り終えて、画像を送るところ
        fs::rename(folder.join("a.md"), folder.join("c.md")).unwrap();
        Moves::add(&moves, &[("a.md".into(), "c.md".into())]).unwrap();
        put(&other, "elsewhere.md", 0, "elsewhere");
    };
    // 初めの回は途中で終わったので、前の行が残っている
    cut(&server, &a, Method::Put, "z.png", Cut::Never, true);
    b.sync_all(&server);
    assert_eq!((b.read("a.md"), a.moves().get("a.md")), (Some("# another a".into()), Some("b.md")));
    a.run(just_before(&server, Method::Put, "z.png", act), None);
    a.sync_all(&server);
    let renamed = b.sync_watching(&server);
    assert!(!renamed.contains(&(b.at("a.md"), b.at("b.md"))), "{renamed:?}");
    assert_eq!(b.files(), a.files());
    assert_eq!(a.moves(), Moves::default());
}

/// ほかの端末の変更で戻った前の名前を消しても、移動とはみなさない。
#[test]
fn an_old_name_brought_back_is_an_ordinary_note_again() {
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    b.write(OLD, "b が書いた");
    b.sync_all(&server);
    a.retitle(OLD, NEW, TEXT);
    a.sync_all(&server);
    assert_eq!(a.read(OLD), Some("b が書いた".into()));
    assert_eq!(a.moves(), Moves::default());
    a.delete(OLD);
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.files(), map(&[(NEW, TEXT), ("other.md", "other")]));
    assert_eq!(b.removed().into_values().collect::<Vec<_>>(), ["b が書いた"]);
}

/// 移した先の中身が、手元の文章より前に書かれたものなら、上書きせずに `removed` に残す。
#[test]
fn a_text_newer_than_the_new_name_is_put_away() {
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    b.write(OLD, "b が書いた");
    let other = server.clone();
    // b が受け取った後に `NEW` ができ、b は、それを知らないまま送り終える
    let before = move |request: &Request| {
        (request.method == Method::Put).then(|| {
            put(&other, NEW, 0, TEXT);
            let reply = other.send(std::slice::from_ref(request)).remove(0).ok().unwrap();
            other.fail_next(1000);
            reply
        })
    };
    b.run(Meddler { server: server.clone(), before }, None);
    server.fail_next(0);
    let row = server.rows().pop().unwrap();
    assert_eq!((&*row.path, b.record().files[&key(OLD)].seq), (OLD, row.seq));
    let mark = put(&server, OLD, row.seq, &moved_text(NEW));
    Remote::new(server.clone()).delete(&[(OLD.into(), mark.seq)]).remove(0).unwrap();
    b.sync_all(&server);
    a.sync_all(&server);
    assert_eq!(b.files(), map(&[(NEW, TEXT), ("other.md", "other")]));
    assert_eq!(b.removed().into_values().collect::<Vec<_>>(), ["b が書いた"]);
    assert_eq!(a.files(), b.files());
}

/// 行き先が手元にも記録にもなければ、`hash` では分からない。中身を見て、ファイルには書かない。
#[test]
fn a_mark_to_an_unknown_name_is_never_written() {
    for has_text in [false, true] {
        let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
        if has_text {
            b.write(OLD, "b が書いた");
        }
        let row = server.rows().into_iter().find(|row| row.path == OLD).unwrap();
        put(&server, OLD, row.seq, &moved_text("どこにもない.md"));
        for _ in 0..2 {
            b.sync_all(&server);
            has_no_mark(&b);
        }
        let want = if has_text { Some("b が書いた".to_owned()) } else { None };
        assert_eq!(b.read(OLD), want);
        assert!(has_text || b.removed().into_values().eq([FIRST.to_owned()]));
        a.sync_all(&server);
        has_no_mark(&a);
    }
}

/// 人が書いた文章が、たまたま印と同じでも、書いた端末からなくならない。
#[test]
fn a_note_that_looks_like_a_mark_is_not_lost() {
    let text = moved_text("other.md");
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    a.write(OLD, &text);
    for _ in 0..2 {
        a.sync_all(&server);
        b.sync_all(&server);
    }
    assert_eq!(a.read(OLD), Some(text.clone()));
    assert_eq!(b.removed().into_values().collect::<Vec<_>>(), [FIRST]);
    // 記録をなくしても、消した印とはみなさない
    fs::remove_file(&a.places.record).unwrap();
    a.sync_all(&server);
    assert_eq!(a.read(OLD), Some(text.clone()));
    // ほかの端末が同じ名前で書いたら、控えに残す
    b.write(OLD, "b が書いた");
    b.sync_all(&server);
    a.sync_all(&server);
    assert_eq!(a.read(OLD), Some("b が書いた".into()));
    assert!(a.files().values().any(|found| *found == text));
    a.sync_all(&server);
}

/// 前の回が途中で終わって残した印は、尋ねる件数に入れない。
#[test]
fn a_mark_left_behind_is_not_a_lost_note() {
    let (server, a, _) = pair(&[(OLD, FIRST), ("x.md", "x"), ("y.md", "y")]);
    a.retitle(OLD, NEW, TEXT);
    cut(&server, &a, Method::Delete, OLD, Cut::Never, true);
    fs::rename(a.at(NEW), a.at("Finder で変えた.md")).unwrap();
    let doubts = a.record().doubts;
    assert_ne!(doubts.values().next(), None::<&Doubt>);
    let report = a.sync_all(&server);
    assert_eq!(report.gone, BTreeSet::new());
    assert_eq!(live(&server), a.files());
}

/// 途中で終わったものを、もう 1 度移しても、前の印でまだ届いたことにしない。
#[test]
fn a_mark_does_not_count_as_an_arrived_note() {
    let (server, a, b) = pair(&[("a.md", "# a"), ("other.md", "other")]);
    a.retitle("a.md", "b.md", "# b");
    cut(&server, &a, Method::Delete, "a.md", Cut::Never, true);
    a.retitle(
        "b.md",
        "a.md",
        "# a という、とても長くなった文章。印の文よりも長いので、空きがなければ入らない",
    );
    server.leave_room(Some(0));
    assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
    assert_eq!(server.body("b.md"), Some("# b".into()));
    server.leave_room(None);
    let files = a.files();
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    settled(&server, [&a, &b], &files);
}

/// 移した先の名前に、サーバーでは別のメモの文章がある間は、前の名前を消さない。
#[test]
fn an_old_name_waits_while_another_text_has_the_new_one() {
    const LONG: &str = "AAAA とても長くなった文章。空きがなければ入らない";
    for was_retitled in [true, false] {
        let (server, a, b) = pair(&[("a.md", "AAAA"), ("b.md", "BBBB"), ("other.md", "other")]);
        if was_retitled {
            a.retitle("b.md", "c.md", "BBBB!");
        } else {
            a.delete("b.md");
        }
        a.retitle("a.md", "b.md", LONG);
        server.leave_room(Some(10));
        for _ in 0..2 {
            let report = a.sync(&server);
            b.sync_all(&server);
            assert_eq!(server.body("a.md"), Some("AAAA".into()), "{was_retitled}");
            assert_eq!((report.stopped, report.work_left), (Some(Stopped::Full), true));
            assert_eq!(b.read("a.md"), Some("AAAA".into()));
        }
        server.leave_room(None);
        let mut files = vec![("b.md", LONG), ("other.md", "other")];
        files.extend(was_retitled.then_some(("c.md", "BBBB!")));
        settled(&server, [&a, &b], &files);
    }
}

/// 直した文章を送った答えが届かないまま題名を直しても、前の名前を使い直した別のメモとは取り違えない。
#[test]
fn an_edit_without_an_answer_is_not_taken_for_another_note() {
    const LONG: &str = "AAAA とても長くなった文章。空きがなければ入らない";
    for is_full in [true, false] {
        // 答えが届いたときと、同じになる
        for kill in [None, Some(false), Some(true)] {
            let case = format!("{is_full} {kill:?}");
            let (server, a, b) = pair(&[("a.md", "AAAA"), ("b.md", "BBBB"), ("other.md", "other")]);
            a.write("a.md", "AAAA2");
            match kill {
                Some(kill) => cut(&server, &a, Method::Put, "a.md", Cut::AnswerLost, kill),
                None => drop(a.sync_all(&server)),
            }
            a.retitle("b.md", "c.md", "BBBB!");
            a.retitle("a.md", "b.md", LONG);
            if is_full {
                server.leave_room(Some(10));
                for _ in 0..2 {
                    let report = a.sync(&server);
                    assert_eq!(server.body("a.md"), Some("AAAA2".into()), "{case}");
                    assert_eq!((report.stopped, report.work_left), (Some(Stopped::Full), true), "{case}");
                    assert_eq!(a.moves().get("a.md"), Some("b.md"), "{case}");
                }
                server.leave_room(None);
            }
            a.sync_all(&server);
            let renamed = b.sync_watching(&server);
            assert!(renamed.contains(&(b.at("a.md"), b.at("b.md"))), "{case} {renamed:?}");
            // b には前からの `b.md` があるので、ファイルの名前は変えず、画面だけが付いていく
            assert_eq!(b.removed().into_values().collect::<Vec<_>>(), ["AAAA"], "{case}");
            settled(&server, [&a, &b], &[("b.md", LONG), ("c.md", "BBBB!"), ("other.md", "other")]);
        }
    }
}

/// 使い直した名前に送った答えが届かないまま、2 つのメモの題名をどちらも直しても、もう 1 つの行き先へは導かない。
#[test]
fn a_reused_name_is_right_after_both_titles_change_without_an_answer() {
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    a.retitle(OLD, NEW, TEXT);
    a.write(OLD, "2 つ目");
    cut(&server, &a, Method::Put, OLD, Cut::AnswerLost, false);
    b.sync_all(&server);
    a.retitle(NEW, "買い物リスト.md", TEXT);
    a.retitle(OLD, "会議.md", "2 つ目 会議");
    a.sync_all(&server);
    let renamed = b.sync_watching(&server);
    assert!(!renamed.contains(&(b.at(OLD), b.at("買い物リスト.md"))), "{renamed:?}");
    settled(
        &server,
        [&a, &b],
        &[("買い物リスト.md", TEXT), ("会議.md", "2 つ目 会議"), ("other.md", "other")],
    );
}

/// 題名を直したメモが大きすぎて送れない間は、前の名前をサーバーに残す。小さくなれば、移動として伝わる。
#[test]
fn a_retitled_note_too_large_to_send_keeps_its_old_name() {
    use crate::sync::MAX_NOTE_BYTES;
    // 1 つだけのメモでも、なくなったとは数えない
    for others in [&[][..], &[("other.md", "other")]] {
        for reuses in [false, true] {
            let case = format!("{} {reuses}", others.len());
            let mut files = [&[(OLD, FIRST)], others].concat();
            let (server, a, b) = pair(&files);
            let before = map(&files);
            a.retitle(OLD, NEW, TEXT);
            fs::File::create(a.at(NEW)).unwrap().set_len(MAX_NOTE_BYTES + 1).unwrap();
            if reuses {
                // 空いた名前の別のメモも、前の文章の上に書かない
                a.write(OLD, "2 つ目");
            }
            for answer in [None, None, Some(Answer::RestoreFromServer), None] {
                let report = a.run(server.clone(), answer);
                assert_eq!((report.stopped, report.work_left), (None, false), "{case}");
                assert_eq!((report.gone, report.skipped), (BTreeSet::new(), skips(&[(NEW, Skip::TooLarge)])));
                assert_eq!(a.read(OLD), reuses.then(|| "2 つ目".into()), "{case}");
                assert_eq!(b.sync_watching(&server), []);
                assert_eq!((live(&server), b.files()), (before.clone(), before.clone()), "{case}");
            }
            a.write(NEW, TEXT);
            a.sync_all(&server);
            let renamed = b.sync_watching(&server);
            files[0] = (NEW, TEXT);
            if reuses {
                files.push((OLD, "2 つ目"));
            } else {
                assert_eq!((renamed, b.removed()), (vec![(b.at(OLD), b.at(NEW))], map(&[])), "{case}");
            }
            settled(&server, [&a, &b], &files);
        }
    }
}

/// 大きすぎて送れないメモの前の名前は、消したメモの件数に入れない。
#[test]
fn a_retitled_note_too_large_to_send_is_not_asked_about() {
    let (server, a, _b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    a.retitle(OLD, NEW, TEXT);
    fs::File::create(a.at(NEW)).unwrap().set_len(crate::sync::MAX_NOTE_BYTES + 1).unwrap();
    a.delete("other.md");
    let report = a.sync(&server);
    assert_eq!((report.stopped, report.work_left), (None, false));
    assert_eq!(live(&server), map(&[(OLD, FIRST)]));
}

/// 題名と中身を入れ替えた 2 つのメモが、互いを待ち続けない。
#[test]
fn swapped_titles_do_not_wait_for_each_other() {
    let (server, a, b) = pair(&[("a.md", "AAAA"), ("b.md", "BBBB")]);
    a.retitle("a.md", "x.md", "AAAA1");
    a.retitle("b.md", "a.md", "BBBB1");
    a.retitle("x.md", "b.md", "AAAA2");
    settled(&server, [&a, &b], &[("a.md", "BBBB1"), ("b.md", "AAAA2")]);
}

/// 空いた `OLD` に別のメモを書いて送った後、終えられなかった回があっても、そのメモを初めのメモの行き先へ導かない。
#[test]
fn a_reused_name_is_right_after_an_unfinished_round() {
    // 印で切れるか、2 つ目のメモの答えが届かないか、記録を保存する前に終わるか
    for (path, how) in [("x.md", Cut::Never), (OLD, Cut::AnswerLost)] {
        for kill in [false, true] {
            let (server, a, b) = pair(&[(OLD, FIRST), ("x.md", "x"), ("other.md", "other")]);
            a.retitle(OLD, NEW, TEXT);
            a.write(OLD, "2 つ目");
            a.retitle("x.md", "y.md", "y");
            cut(&server, &a, Method::Put, path, how, kill);
            let case = format!("{path} {how:?} {kill}");
            assert_eq!(server.body(OLD), Some("2 つ目".into()), "{case}");
            b.sync_all(&server);
            a.retitle(OLD, "会議.md", "2 つ目 会議");
            a.sync_all(&server);
            let renamed = b.sync_watching(&server);
            assert!(!renamed.contains(&(b.at(OLD), b.at(NEW))), "{case} {renamed:?}");
            if path != OLD {
                assert!(renamed.contains(&(b.at(OLD), b.at("会議.md"))), "{case} {renamed:?}");
            }
            let files = [(NEW, TEXT), ("会議.md", "2 つ目 会議"), ("y.md", "y"), ("other.md", "other")];
            settled(&server, [&a, &b], &files);
        }
    }
}

/// 使い直した名前のメモを送る間に、初めのメモの題名がもう 1 度変わり、行の行き先が変わっても、同じ。
#[test]
fn a_reused_name_is_right_after_the_first_note_is_retitled_again() {
    let list = "買い物リスト.md";
    let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
    a.retitle(OLD, NEW, TEXT);
    a.write(OLD, "2 つ目");
    let (folder, moves) = (a.places.folder.clone(), a.places.moves.clone());
    let act = move || {
        fs::rename(folder.join(NEW), folder.join(list)).unwrap();
        Moves::add(&moves, &[(key(NEW), key(list))]).unwrap();
    };
    // 要求の中の名前は、英数字のところだけがそのまま
    a.run(just_before(&server, Method::Put, "%201.md", act), None);
    assert_eq!(a.read(list), Some(TEXT.into()));
    b.sync_all(&server);
    assert_eq!(b.read(OLD), Some("2 つ目".into()));
    a.retitle(OLD, "会議.md", "2 つ目 会議");
    a.sync_all(&server);
    let mut renamed = b.sync_watching(&server);
    renamed.sort();
    let mut expected = [(b.at(OLD), b.at("会議.md")), (b.at(NEW), b.at(list))];
    expected.sort();
    assert_eq!(renamed, expected);
    settled(&server, [&a, &b], &[(list, TEXT), ("会議.md", "2 つ目 会議"), ("other.md", "other")]);
}

/// `OLD` を 2 つのメモが順に使う間、受け取っていなかった端末は、初めのメモを 2 つ目の行き先へ導かない。
#[test]
fn a_reused_untitled_name_is_not_followed_to_another_note() {
    // 2 つ目の印がまだ消えていなくても、同じ
    for is_finished in [true, false] {
        let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
        a.retitle(OLD, NEW, TEXT);
        a.sync_all(&server);
        a.write(OLD, "2 つ目");
        a.sync_all(&server);
        a.retitle(OLD, "会議.md", "2 つ目 会議");
        if is_finished {
            a.sync_all(&server);
        } else {
            cut(&server, &a, Method::Delete, OLD, Cut::Never, true);
        }
        assert_eq!(b.sync_watching(&server), []);
        has_no_mark(&b);
        assert_eq!(b.removed().into_values().collect::<Vec<_>>(), [FIRST]);
        settled(&server, [&a, &b], &[(NEW, TEXT), ("会議.md", "2 つ目 会議"), ("other.md", "other")]);
    }
}

/// 番号の付いた名前からでも、受け取っていない間に 2 度変わった題名を、1 度で追う。
#[test]
fn an_untitled_note_is_followed_through_two_titles() {
    for is_finished in [true, false] {
        let (server, a, b) = pair(&[(OLD, FIRST), ("other.md", "other")]);
        a.retitle(OLD, NEW, TEXT);
        if is_finished {
            a.sync_all(&server);
        } else {
            // 印を付けたところで終わり、続きより先に、もう 1 度変える
            cut(&server, &a, Method::Delete, OLD, Cut::Never, true);
        }
        a.retitle(NEW, "買い物リスト.md", "# 買い物リスト");
        a.sync_all(&server);
        assert_eq!(b.sync_watching(&server), [(b.at(OLD), b.at("買い物リスト.md"))], "{is_finished}");
        assert_eq!(b.removed(), map(&[]));
        settled(&server, [&a, &b], &[("買い物リスト.md", "# 買い物リスト"), ("other.md", "other")]);
    }
}

/// 乱数のテストの、`486bde0` での種 6000716 が見つけた間違い。
/// 調べてから送るまでの間に `無題 1` の題名を直して、空いた名前に 2 つ目のメモを書くと、`無題 1` として
/// 2 つ目を送りそうになる。そのまま送ると、2 つ目の題名も直したときに、`renames.txt` に残る初めのメモの行き先へ、
/// 2 つ目を開いているもう 1 台が付いていく。
#[test]
fn a_name_reused_while_syncing_leads_to_the_note_that_was_sent() {
    let (server, a, b) = (FakeServer::default(), Device::new(), Device::new());
    a.write("無題 1.md", "first");
    let (folder, moves, done) = (a.places.folder.clone(), a.places.moves.clone(), AtomicUsize::new(0));
    let before = move |request: &Request| {
        if request.target.contains("/changes") && done.fetch_add(1, Ordering::Relaxed) == 0 {
            fs::rename(folder.join("無題 1.md"), folder.join("題.md")).unwrap();
            Moves::add(&moves, &[(key("無題 1.md"), key("題.md"))]).unwrap();
            fs::write(folder.join("無題 1.md"), "second").unwrap();
        }
        None
    };
    a.run(Meddler { server: server.clone(), before }, None);
    b.sync(&server);
    assert_eq!(b.read("無題 1.md"), Some("second".into()));
    a.retitle("無題 1.md", "題 2.md", "second\nmore");
    a.sync(&server);

    let renamed = RefCell::new(Vec::new());
    let watch = |old: &Path, new: &Path| renamed.borrow_mut().push((old.to_owned(), new.to_owned()));
    let hooks = Hooks { renamed: &watch, ..hooks(&|| false) };
    let remote = Remote::new(server.clone());
    sync(&b.places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks);
    assert_eq!(b.files(), map(&[("題.md", "first"), ("題 2.md", "second\nmore")]));
    assert_eq!(*renamed.borrow(), [(b.at("無題 1.md"), b.at("題 2.md"))]);
}

/// 題名を直して、ほかの端末のメモと同じ名前になったメモの文章が、控えとして届くまで、前の名前をサーバーから消さない。
#[test]
fn a_note_moved_into_a_conflict_keeps_its_old_name_until_the_copy_arrives() {
    let copy = "買い物 (競合 2026-12-28 153045).md";
    let (server, a, b) = pair(&[("前.md", "# 前\n卵\n牛乳\n"), ("other.md", "other")]);
    b.write(NEW, "# 買い物\nパン\n");
    b.sync_all(&server);
    a.retitle("前.md", NEW, "# 買い物\n卵\n牛乳\n米\n");
    server.leave_room(Some(0));
    for _ in 0..3 {
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
        assert_eq!(a.read(copy), Some("# 買い物\n卵\n牛乳\n米\n".into()));
        assert_eq!(server.body("前.md"), Some("# 前\n卵\n牛乳\n".into()), "前の名前が消えた");
    }
    server.leave_room(None);
    a.sync_all(&server);
    assert_eq!(live(&server), a.files());
}

/// 同じことが空きのあるサーバーで起きたとき、もう 1 台で開いているメモは、控えに付いていく。
#[test]
fn a_note_moved_into_a_conflict_is_followed_to_its_copy() {
    let copy = "買い物 (競合 2026-12-28 153045).md";
    let (server, a, b) = pair(&[("前.md", "# 前\n卵\n牛乳\n"), ("other.md", "other")]);
    b.write(NEW, "# 買い物\nパン\n");
    b.sync_all(&server);
    a.retitle("前.md", NEW, "# 買い物\n卵\n牛乳\n米\n");
    a.sync_all(&server);
    assert_eq!(b.sync_watching(&server), [(b.at("前.md"), b.at(copy))]);
}

/// 控えを作った後に置き換えられなければ、控えと一緒に、行き先も元に戻す。
#[cfg(unix)]
#[test]
fn a_note_whose_copy_is_taken_back_keeps_its_new_name() {
    let (server, a, b) = pair(&[("前.md", "# 前\n卵\n牛乳\n"), ("other.md", "other")]);
    b.write(NEW, "# 買い物\nパン\n");
    b.sync_all(&server);
    let ours = "# 買い物\n卵\n牛乳\n米\n";
    a.retitle("前.md", NEW, ours);
    let file = a.at(NEW);
    // 控えを作る前に確かめた後で、読み取り専用になった
    gap::set(Some(Box::new(move || set_readonly(&file, true))));
    a.sync(&server);
    gap::set(None);
    assert_eq!(a.files(), map(&[(NEW, ours), ("other.md", "other")]));
    assert_eq!(a.moves().get(&key("前.md")), Some(&*key(NEW)));
    set_readonly(&a.at(NEW), false);
    a.sync_all(&server);
    a.sync_all(&server);
    let copy = "買い物 (競合 2026-12-28 153045).md";
    assert_eq!(b.sync_watching(&server), [(b.at("前.md"), b.at(copy))]);
    assert_eq!((live(&server), b.files()), (a.files(), a.files()));
}
