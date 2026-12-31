//! たくさんのメモがなくなったときに、尋ねること。
use super::*;
use crate::sync::files::listed;

fn keys(numbers: std::ops::Range<usize>) -> BTreeSet<String> {
    numbers.map(|n| format!("{n}.md")).collect()
}

/// 尋ねてから答えるまでに、もっとなくなった。
#[test]
fn an_answer_covers_only_what_was_asked() {
    let files: Vec<_> = (0..14).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    let (server, a, _) = pair(&files);
    files[..10].iter().for_each(|(path, _)| a.delete(path));
    let gone = a.run(only_looks(&server), None).gone;
    a.delete("10.md");
    let report = a.run(only_looks(&server), Some(Answer::DeleteEverywhere(gone)));
    assert_eq!((report.stopped, &report.gone), (Some(Stopped::ManyGone(11)), &keys(0..11)));
    // 戻したものは、消さない
    a.write("0.md", "text 0");
    let report = a.run(server.clone(), Some(Answer::DeleteEverywhere(report.gone)));
    assert_eq!((report.stopped, report.gone), (None, keys(0..0)));
    assert_eq!(server.rows().iter().filter(|row| row.deleted).count(), 10);
}

#[test]
fn asks_before_sending_many_deletions() {
    let files: Vec<_> = (0..10).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    let gone = || {
        let (server, a, b) = pair(&files);
        files.iter().for_each(|(path, _)| a.delete(path));
        let report = a.run(only_looks(&server), None);
        assert_eq!((report.stopped, report.gone), (Some(Stopped::ManyGone(10)), keys(0..10)));
        assert_eq!((a.files().len(), last_seq(&server)), (0, 10));
        (server, a, b)
    };

    let (server, a, b) = gone();
    assert_eq!(a.run(server.clone(), Some(Answer::DeleteEverywhere(keys(0..10)))).stopped, None);
    assert!(server.rows().iter().all(|row| row.deleted));
    // 同期が外したものを、なくなったとは数えない
    b.sync_all(&server);
    b.sync_all(&server);
    assert_eq!((b.files().len(), b.removed().len()), (0, 10));

    let (server, a, _) = gone();
    assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
    assert_eq!((a.files(), last_seq(&server)), (map(&files), 10));
    a.sync_all(&server);

    // 選んだ後につながらなくても、次の回に戻る。消すことにはならない
    let (server, a, _) = gone();
    server.fail_next(1);
    let report = a.run(server.clone(), Some(Answer::RestoreFromServer));
    assert_eq!(report.stopped, Some(Stopped::Offline));
    a.sync_all(&server);
    assert_eq!((a.files(), last_seq(&server)), (map(&files), 10));
}

#[test]
fn an_answer_does_not_cover_what_is_lost_later() {
    let files: Vec<_> = (0..12).map(|n| (format!("{n}.md"), format!("text {n}"))).collect();
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    let (server, a, _) = pair(&files);
    files[..10].iter().for_each(|(path, _)| a.delete(path));
    assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(10)));
    // 1 回目の途中で、残りもなくなり、サーバーも変わって、調べ直す
    let row = server.rows().into_iter().find(|row| row.path == "0.md").unwrap();
    let (folder, other) = (a.places.folder.clone(), server.clone());
    let change = move || {
        for path in ["10.md", "11.md"] {
            fs::remove_file(folder.join(path)).unwrap();
        }
        put(&other, "0.md", row.seq, "from b");
    };
    let transport = just_before(&server, Method::Delete, "0.md", change);
    let report = a.run(transport, Some(Answer::DeleteEverywhere(keys(0..10))));
    // 0.md は、受け取るので消さない
    assert_eq!(report.stopped, Some(Stopped::ManyGone(2)));
    assert_eq!(report.gone, ["10.md", "11.md"].map(String::from).into());
    assert!(["0.md", "10.md", "11.md"].iter().all(|path| server.body(path).is_some()));
}

#[test]
fn deletions_from_another_device_are_not_counted_as_lost() {
    let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
    for path in ["a.md", "b.md"] {
        a.delete(path);
        a.run(server.clone(), Some(Answer::DeleteEverywhere([path.into()].into())));
    }
    // 移した後、記録を保存する前に、アプリが終わった
    let saved = fs::read(&b.places.record).unwrap();
    b.sync_all(&server);
    fs::write(&b.places.record, saved).unwrap();
    let mut record = b.record();
    record.waiting = server.rows();
    record.save(&b.places.record).unwrap();
    b.sync_all(&server);
    assert_eq!(b.record().files.len(), 0);
}

/// `method` の、`after` 件より後の要求から、つながらない。
fn cut_after(server: &FakeServer, method: Method, after: usize) -> impl Transport {
    let (other, count) = (server.clone(), AtomicUsize::new(0));
    let before = move |request: &Request| {
        if request.method == method && count.fetch_add(1, Ordering::Relaxed) == after {
            other.fail_next(usize::MAX);
        }
        None
    };
    Meddler { server: server.clone(), before }
}

fn numbered(count: usize) -> Vec<(String, String)> {
    (0..count).map(|n| (format!("{n}.md"), format!("text {n}"))).collect()
}

fn move_all(device: &Device, files: &[(&str, &str)], folder: &str) {
    fs::create_dir(device.at(folder)).unwrap();
    for (path, _) in files {
        fs::rename(device.at(path), device.at(folder).join(path)).unwrap();
    }
}

/// 移しただけなら、文章は手元にある。尋ねず、途中で切れても、自分で続ける。
#[test]
fn moving_every_note_is_not_losing_them() {
    for (count, cut) in [(2, None), (12, None), (12, Some(0)), (12, Some(5)), (150, Some(120))] {
        let files = numbered(count);
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, b) = pair(&files);
        move_all(&a, &files, "sub");
        if let Some(after) = cut {
            let report = a.run(cut_after(&server, Method::Put, after), None);
            server.fail_next(0);
            assert_eq!(report.stopped, Some(Stopped::Offline), "{count} {cut:?}");
            b.write("from-b.md", "b");
            b.sync_all(&server);
            assert!(files.iter().all(|(_, text)| b.files().values().any(|found| found == text)));
        }
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(a.read("from-b.md"), cut.map(|_| "b".into()));
        assert_eq!(a.files().len(), count + usize::from(cut.is_some()));
        assert_eq!((b.files(), live(&server)), (a.files(), a.files()));
    }
}

#[test]
fn moving_every_note_while_the_server_is_full_does_not_stop_receiving() {
    let files = numbered(12);
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    let (server, a, b) = pair(&files);
    move_all(&a, &files, "sub");
    b.write("from-b.md", "b");
    b.sync_all(&server);
    server.leave_room(Some(0));
    for _ in 0..2 {
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
        assert_eq!(a.read("from-b.md"), Some("b".into()));
        b.sync_all(&server);
        assert_eq!((b.files().len(), b.removed().len()), (13, 0));
    }
    server.leave_room(None);
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.files(), a.files());
}

/// 移したものは尋ねない。答えた後に移しても、答えは使える。
#[test]
fn asks_only_about_notes_that_were_not_moved() {
    let files = numbered(16);
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    let (server, a, _) = pair(&files);
    files[..10].iter().for_each(|(path, _)| a.delete(path));
    move_all(&a, &files[10..13], "sub");
    let report = a.run(only_looks(&server), None);
    assert_eq!((report.stopped, &report.gone), (Some(Stopped::ManyGone(10)), &keys(0..10)));
    fs::rename(a.at("13.md"), a.at("sub/13.md")).unwrap();
    a.run(server.clone(), Some(Answer::DeleteEverywhere(report.gone)));
    assert_eq!((live(&server), a.files().len()), (a.files(), 6));

    // 半分に届くかも、移したものを除いて数える
    let (server, a, _) = pair(&files);
    files[..9].iter().for_each(|(path, _)| a.delete(path));
    move_all(&a, &files[9..], "sub");
    a.sync_all(&server);
    assert_eq!(live(&server), a.files());
}

/// 同期しない場所に移したものは、ほかの端末からは消えてしまう。
#[test]
fn notes_moved_where_sync_does_not_look_count_as_gone() {
    let files = numbered(12);
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    for (folder, windows) in [(".old", false), ("a:b", true)] {
        if windows && cfg!(windows) {
            continue; // 使えない名前のフォルダは、Windows では作れない
        }
        let (server, mut a, _) = pair(&files);
        a.places.windows = windows;
        move_all(&a, &files, folder);
        let report = a.run(only_looks(&server), None);
        assert_eq!((report.stopped, report.gone), (Some(Stopped::ManyGone(12)), keys(0..12)));
    }
}

/// 残った 1 件で、同じ中身のすべてを、移したことにはしない。
#[test]
fn one_file_left_accounts_for_only_one_that_is_gone() {
    for text in ["", "same"] {
        let files = numbered(21);
        let files: Vec<_> = files.iter().map(|(path, _)| (&**path, text)).collect();
        let (server, a, b) = pair(&files);
        files[..20].iter().for_each(|(path, _)| a.delete(path));
        let report = a.run(only_looks(&server), None);
        assert_eq!((report.stopped, report.gone.len()), (Some(Stopped::ManyGone(19)), 19));

        let agreed = a.run(server.clone(), Some(Answer::DeleteEverywhere(report.gone)));
        assert_eq!(agreed.stopped, None);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("20.md", text)]));
    }
    // サーバーから戻すと答えたら、移したとみなしたものも、消さずに戻す
    let files = numbered(21);
    let files: Vec<_> = files.iter().map(|(path, _)| (&**path, "same")).collect();
    let (server, a, _) = pair(&files);
    files[..20].iter().for_each(|(path, _)| a.delete(path));
    assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
    assert_eq!((a.files(), live(&server)), (map(&files), map(&files)));
}

/// `folder` の 12 件の、パスと文章。
fn twelve(folder: &str) -> BTreeMap<String, String> {
    (0..12).map(|n| (format!("{folder}/{n}.md"), format!("text {n}"))).collect()
}

/// `folders` のそれぞれに、同じ 12 件がある 2 台。
fn pair_of_folders(folders: &[&str]) -> (FakeServer, Device, Device) {
    let files: Vec<_> = folders.iter().flat_map(|folder| twelve(folder)).collect();
    pair(&files.iter().map(|(path, text)| (&**path, &**text)).collect::<Vec<_>>())
}

/// 移した先のファイルを、ほかの端末が消していれば、移した文章も残らない。消す前に尋ねる。
#[test]
fn a_folder_moved_onto_one_deleted_elsewhere_is_asked_about() {
    for deletes in [true, false] {
        let (server, a, b) = pair_of_folders(&["in"]);
        twelve("out").iter().for_each(|(path, text)| b.write(path, text));
        b.sync_all(&server);
        fs::remove_dir_all(b.at("out")).unwrap();
        assert_eq!(b.sync_all(&server).stopped, None);
        fs::rename(a.at("in"), a.at("out")).unwrap();
        let gone: BTreeSet<String> = twelve("in").into_keys().collect();
        for _ in 0..2 {
            let report = a.sync(&server);
            assert_eq!((report.stopped, &report.gone), (Some(Stopped::ManyGone(12)), &gone));
            assert_eq!((a.files(), a.removed(), live(&server)), (twelve("out"), map(&[]), twelve("in")));
        }
        let answer = if deletes { Answer::DeleteEverywhere(gone) } else { Answer::RestoreFromServer };
        assert_eq!(a.run(server.clone(), Some(answer)).stopped, None);
        a.sync_all(&server);
        b.sync_all(&server);
        let left = if deletes { map(&[]) } else { twelve("in") };
        assert_eq!((a.files(), b.files(), live(&server)), (left.clone(), left.clone(), left));
        assert_eq!((a.removed().len(), b.removed().len()), (12, if deletes { 12 } else { 0 }));
    }
}

/// 2 台が、同じ中身の別々のほうを消した。
#[test]
fn two_copies_deleted_on_two_devices_are_asked_about() {
    let (server, a, b) = pair_of_folders(&["in", "bak"]);
    fs::remove_dir_all(a.at("in")).unwrap();
    fs::remove_dir_all(b.at("bak")).unwrap();
    // 同じ中身が残っていて、サーバーにもある
    assert_eq!(b.sync(&server).stopped, None);
    assert_eq!(live(&server), twelve("in"));
    assert_eq!(a.sync(&server).stopped, Some(Stopped::ManyGone(12)));
    assert_eq!((a.files(), a.removed(), live(&server)), (twelve("bak"), map(&[]), twelve("in")));
}

/// 残っているファイルが、ほかの端末の新しい中身に置き換わるなら、消したものは残らない。
#[test]
fn a_copy_about_to_be_replaced_does_not_account_for_one_that_is_gone() {
    let (server, a, b) = pair_of_folders(&["in", "bak"]);
    twelve("bak").iter().for_each(|(path, text)| b.write(path, &format!("{text} more")));
    b.sync_all(&server);
    let before = live(&server);
    fs::remove_dir_all(a.at("in")).unwrap();
    assert_eq!(a.sync(&server).stopped, Some(Stopped::ManyGone(12)));
    assert_eq!((a.files(), live(&server)), (twelve("bak"), before));

    // 少なければ、いつもの削除と同じように、待たずに送る
    let (server, a, b) = pair(&[("x.md", "x"), ("copy.md", "x"), ("c.md", "c")]);
    b.write("copy.md", "new");
    b.sync_all(&server);
    a.delete("x.md");
    assert_eq!(a.sync(&server).stopped, None);
    assert_eq!(live(&server), map(&[("copy.md", "new"), ("c.md", "c")]));
}

/// 移した先の名前を、ほかの端末が使っていた。その中身を受け取れず、控えを送れない間は、
/// 前の名前を消さず、上書きもしない。
#[test]
fn old_names_stay_until_a_conflict_has_been_downloaded() {
    let (server, a, b) = pair_of_folders(&["in"]);
    twelve("out").iter().for_each(|(path, text)| b.write(path, &format!("{text} from b")));
    b.sync_all(&server);
    let before = live(&server);
    fs::rename(a.at("in"), a.at("out")).unwrap();
    a.write("in/0.md", "new");
    let other = server.clone();
    let before_each = move |request: &Request| {
        if request.method == Method::Get && request.target.starts_with("/v1/files/") {
            other.fail_next(1);
        }
        None
    };
    let report = a.run(Meddler { server: server.clone(), before: before_each }, None);
    assert_eq!(report.stopped, Some(Stopped::Offline));
    b.sync_all(&server);
    assert_eq!((live(&server), b.files(), b.removed()), (before.clone(), before, map(&[])));

    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!((a.files().len(), b.files(), live(&server)), (25, a.files(), a.files()));
    let texts: BTreeSet<_> = b.files().into_values().collect();
    assert!(twelve("in").values().all(|text| texts.contains(text)));
}

/// 尋ねたとおりに答えれば、終わる。ほかの端末の変更で、尋ねるものが入れ替わり続けない。
#[test]
fn one_answer_ends_the_question() {
    let note = |folder: &str, n: usize| (format!("{folder}/{n:04}.md"), format!("text {n}"));
    let files: Vec<_> = (1..=40).map(|n| note("in", n)).chain((1..=10).map(|n| note("bak", n))).collect();
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    let (server, a, b) = pair(&files);
    b.delete("bak/0001.md");
    b.write("in/0040.md", "edited");
    b.write("news.md", "news");
    b.sync_all(&server);
    fs::remove_dir_all(a.at("in")).unwrap();
    let (before, there) = (a.files(), live(&server));
    let asked = a.run(only_looks(&server), None);
    assert_eq!((asked.stopped, asked.gone.len()), (Some(Stopped::ManyGone(30)), 30));
    assert_eq!((a.files(), a.removed(), live(&server)), (before, map(&[]), there));

    let report = a.run(server.clone(), Some(Answer::DeleteEverywhere(asked.gone)));
    assert_eq!(report.stopped, None);
    let mut left: BTreeMap<_, _> = (2..=10).map(|n| note("bak", n)).collect();
    left.extend(map(&[("in/0040.md", "edited"), ("news.md", "news")]));
    b.sync_all(&server);
    assert_eq!((a.files(), b.files(), live(&server)), (left.clone(), left.clone(), left));
}

/// フォルダごとなくなったのに、1 件をほかの端末が変えていただけで、残りを尋ねずに消さない。
#[test]
fn a_note_changed_or_deleted_elsewhere_still_counts_as_missing_here() {
    for deleted in [false, true] {
        let files = [("a.md", "a"), ("b.md", "b"), ("c.md", "c")];
        let (server, a, b) = pair(&files);
        if deleted {
            b.delete("a.md")
        } else {
            b.write("a.md", "new")
        }
        b.sync_all(&server);
        files.iter().for_each(|(path, _)| a.delete(path));
        let asked = a.run(only_looks(&server), None);
        assert_eq!(asked.stopped, Some(Stopped::ManyGone(2)));
        assert_eq!(asked.gone, ["b.md", "c.md"].map(String::from).into());
        assert_eq!(a.run(server.clone(), Some(Answer::DeleteEverywhere(asked.gone))).stopped, None);
        assert_eq!(live(&server), if deleted { map(&[]) } else { map(&[("a.md", "new")]) });
    }
}

/// 答えないまま何度調べても、尋ねるものは変わらない。
#[test]
fn asks_the_same_until_it_is_answered() {
    for deleted in [false, true] {
        let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
        if deleted {
            b.delete("a.md")
        } else {
            b.write("a.md", "new")
        }
        b.sync_all(&server);
        ["a.md", "b.md"].into_iter().for_each(|path| a.delete(path));
        for _ in 0..3 {
            let asked = a.run(only_looks(&server), None);
            assert_eq!((asked.stopped, asked.gone), (Some(Stopped::ManyGone(1)), ["b.md".into()].into()));
        }
    }
}

/// つながらない間は、何がなくなるか分からないので、尋ねず、答えも使わずに返す。
#[test]
fn asks_about_missing_notes_once_it_is_online() {
    let files = numbered(12);
    let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
    for restores in [false, true] {
        let (server, a, _) = pair(&files);
        files.iter().for_each(|(path, _)| a.delete(path));
        let offline = |answer: Option<Answer>, requests: usize| {
            let report = a.run(cut_after(&server, Method::Get, requests), answer);
            server.fail_next(0);
            assert_eq!(report.stopped, Some(Stopped::Offline));
            assert_eq!((report.gone, live(&server), a.files()), (keys(0..0), map(&files), map(&[])));
            report.answer
        };
        // サーバーの ID も、変更の一覧も受け取れない
        assert_eq!((offline(None, 0), offline(None, 1)), (None, None));
        let asked = a.sync(&server);
        assert_eq!((asked.stopped, &asked.gone), (Some(Stopped::ManyGone(12)), &keys(0..12)));
        let answer = if restores { Answer::RestoreFromServer } else { Answer::DeleteEverywhere(asked.gone) };
        for requests in [0, 1] {
            let unused = offline(Some(answer.clone()), requests);
            // 戻すと答えたことは、記録に入っている
            assert_eq!(unused, (!restores).then(|| answer.clone()));
        }
        let next = if restores { None } else { Some(answer) };
        let report = a.run(server.clone(), next);
        assert_eq!((report.stopped, report.answer), (None, None));
        let left = if restores { map(&files) } else { map(&[]) };
        assert_eq!((a.files(), live(&server)), (left.clone(), left));
    }
}

/// 日本語の名前がたくさんなくなっても、フォルダの一覧は、調べるときと、消すまとまりごとに 1 回ずつしか取らない。
#[test]
fn lists_a_folder_once_however_many_are_gone() {
    let counts = [1, 9].map(|gone| {
        let files: Vec<_> = (0..40).map(|n| (format!("がぎ/ぐ{n}.md"), format!("text {n}"))).collect();
        let files: Vec<_> = files.iter().map(|(path, text)| (&**path, &**text)).collect();
        let (server, a, _) = pair(&files);
        files[..gone].iter().for_each(|(path, _)| a.delete(path));
        listed::take();
        a.sync_all(&server);
        assert_eq!(server.rows().iter().filter(|row| row.deleted).count(), gone);
        listed::take()
    });
    // メモのフォルダと「がぎ」を、調べるときと消す前に
    assert_eq!(counts, [4, 4]);
}

fn borrowed(files: &[(String, String)]) -> Vec<(&str, &str)> {
    files.iter().map(|(path, text)| (&**path, &**text)).collect()
}

#[test]
fn notes_deleted_in_the_app_are_not_asked_about() {
    for count in [2, 10] {
        let files = numbered(count);
        let (server, a, b) = pair(&borrowed(&files));
        files.iter().for_each(|(path, _)| a.choose(path));
        a.sync_all(&server);
        assert!(server.rows().iter().all(|row| row.deleted));
        b.sync_all(&server);
        assert_eq!((b.files().len(), b.removed().len()), (0, count));
        // 送り終えたら、忘れる
        assert!(!a.places.chosen.exists());
    }
}

#[test]
fn unexplained_deletions_are_still_counted() {
    let files = numbered(12);
    let (server, a, _) = pair(&borrowed(&files));
    files[..10].iter().for_each(|(path, _)| a.delete(path));
    files[10..].iter().for_each(|(path, _)| a.choose(path));
    let report = a.run(only_looks(&server), None);
    assert_eq!((report.stopped, report.gone), (Some(Stopped::ManyGone(10)), keys(0..10)));
    assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
    a.sync_all(&server);
    assert_eq!((a.files(), live(&server)), (map(&borrowed(&files[..10])), map(&borrowed(&files[..10]))));
}

#[test]
fn a_few_chosen_deletions_do_not_hide_the_loss_of_the_rest() {
    let files = numbered(4);
    let (server, a, _) = pair(&borrowed(&files));
    files[..2].iter().for_each(|(path, _)| a.choose(path));
    files[2..].iter().for_each(|(path, _)| a.delete(path));
    assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(2)));
}

/// 名前を変えてから、同期の前に消した。サーバーが知っているのは、前の名前だけ。
#[test]
fn a_renamed_note_can_be_deleted_before_syncing() {
    let (server, a, _) = pair(&[("a.md", "# a"), ("b.md", "# b")]);
    for (old, new) in [("a.md", "c.md"), ("b.md", "d.md")] {
        a.retitle(old, new, "# 新しい題名");
        a.choose(new);
    }
    a.sync_all(&server);
    assert_eq!(live(&server), map(&[]));
    assert!(!a.places.chosen.exists());
}

#[test]
fn an_edit_elsewhere_survives_a_deletion() {
    let (server, a, b) = pair(&[("a.md", "前"), ("b.md", "b")]);
    a.choose("a.md");
    b.edit("a.md", "b で直した");
    b.sync_all(&server);
    a.sync_all(&server);
    assert_eq!(a.read("a.md").as_deref(), Some("b で直した"));
    // 戻ってきたものがまたなくなれば、今度は理由が分からない
    a.delete("a.md");
    a.delete("b.md");
    assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(2)));
}

#[test]
fn a_note_brought_back_is_not_removed_again() {
    let files = [("a.md", "a"), ("b.md", "b")];
    // 同期の前に戻した、同期した後に戻した、ほかの端末が消したものを戻した
    for case in 0..3 {
        let (server, a, b) = pair(&files);
        let (here, there) = if case == 2 { (&b, &a) } else { (&a, &b) };
        a.choose("a.md");
        if case > 0 {
            a.sync_all(&server);
        }
        if case == 2 {
            b.sync_all(&server);
            assert_eq!(b.read("a.md"), None);
        }
        here.write("a.md", "a");
        Chosen::forget(&here.places.chosen, "a.md").unwrap();
        for _ in 0..2 {
            here.sync_all(&server);
            there.sync_all(&server);
        }
        assert_eq!((a.files(), b.files(), live(&server)), (map(&files), map(&files), map(&files)), "{case}");
    }
}

/// 消した後に、同じ名前のメモをまた作った。同期が終わりまで進まなくても、前に消したことは忘れる。
#[test]
fn a_new_note_with_a_deleted_name_is_counted_when_it_is_lost() {
    let files = numbered(4);
    let (server, a, _) = pair(&borrowed(&files));
    for (path, _) in &files {
        a.choose(path);
        a.write(path, "新しい");
    }
    server.fail_next(1);
    assert_eq!(a.run(server.clone(), None).stopped, Some(Stopped::Offline));
    files.iter().for_each(|(path, _)| a.delete(path));
    assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(4)));
}
