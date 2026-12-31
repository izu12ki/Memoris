//! どの変更が、どの端末に、どう届くか。
use super::*;
use crate::store::is_writing;
#[cfg(unix)]
use crate::sync::files::flushed;
use crate::sync::start_over;
use std::cell::Cell;

#[test]
fn changes_reach_the_other_device() {
    let (server, a, b) = pair(&[("a.md", "one"), ("daily/深い/b.md", "b"), ("img/p.png", "p")]);
    a.write("a.md", "two");
    a.write("new/c.md", "c");
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.files(), a.files());
    assert_eq!((b.read("a.md").unwrap(), b.read("new/c.md").unwrap()), ("two".into(), "c".into()));

    a.delete("a.md");
    a.delete("daily/深い/b.md");
    assert_eq!(a.sync_all(&server).removed, [] as [PathBuf; 0]);
    let report = b.sync_all(&server);
    assert_eq!(report.removed, [b.at("a.md"), b.at("daily/深い/b.md")]);
    assert_eq!(b.files(), a.files());
    let removed = [(REMOVED, "two"), ("daily/深い/b (removed 2026-12-28 153045).md", "b")];
    assert_eq!(b.removed(), map(&removed));
    // 空になったフォルダは残す
    assert!(b.at("daily/深い").is_dir());
    assert_eq!(report.usage, Remote::new(server.clone()).status().ok().and(b.sync(&server).usage));
    assert!(report.usage.is_some());
}

#[test]
fn nothing_is_sent_or_written_when_nothing_changed() {
    let (server, a, b) = pair(&[("a.md", "one"), ("p.png", "p")]);
    a.sync_all(&server);
    let seq = last_seq(&server);
    let saved = |device: &Device| fs::metadata(&device.places.record).unwrap().modified().unwrap();
    let before = (saved(&a), saved(&b));
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!((last_seq(&server), (saved(&a), saved(&b))), (seq, before));
}

#[test]
fn edits_on_two_devices_keep_both() {
    let (server, a, b) = pair(&[("a.md", "one"), ("p.png", "one")]);
    for (device, text) in [(&a, "from a"), (&b, "from b")] {
        device.write("a.md", text);
        device.write("p.png", text);
    }
    a.sync_all(&server);
    let report = b.sync_all(&server);
    let picture = "p (競合 2026-12-28 153045).png";
    assert_eq!(report.conflicts, [b.at(COPY), b.at(picture)]);
    a.sync_all(&server);
    let all = map(&[("a.md", "from a"), (COPY, "from b"), ("p.png", "from a"), (picture, "from b")]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));
}

#[test]
fn an_edit_wins_over_a_deletion() {
    for editor_first in [true, false] {
        let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
        a.delete("a.md");
        b.write("a.md", "edited");
        let order = if editor_first { [&b, &a, &b] } else { [&a, &b, &a] };
        for device in order {
            device.sync_all(&server);
        }
        let all = map(&[("a.md", "edited"), ("b.md", "b")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all), "{editor_first}");
    }
}

#[test]
fn a_change_of_case_reaches_the_other_device_as_one_file() {
    let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
    fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
    a.sync_all(&server);
    b.sync_all(&server);
    let all = map(&[("A.md", "one"), ("b.md", "b")]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));
    assert_eq!(b.record().files["a.md"].path, "A.md");
    let seq = last_seq(&server);
    for device in [&a, &b, &a] {
        device.sync_all(&server);
    }
    assert_eq!(last_seq(&server), seq);

    // 中身と一緒に変えても、控えはできない
    fs::rename(b.at("A.md"), b.at("a.MD")).unwrap();
    b.write("a.MD", "two");
    b.sync_all(&server);
    assert_eq!(a.sync_all(&server).conflicts, [] as [PathBuf; 0]);
    assert_eq!(a.files(), map(&[("a.MD", "two"), ("b.md", "b")]));
}

#[test]
fn a_renamed_file_that_is_no_longer_there_is_reported() {
    let (server, a, b) = pair(&[("a.md", "one")]);
    fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
    a.sync_all(&server);
    let gone = if is_case_sensitive() { vec![b.at("a.md")] } else { vec![] };
    assert_eq!(b.sync_all(&server).removed, gone);
}

#[test]
fn folders_that_differ_only_in_case_do_not_fight() {
    let server = FakeServer::default();
    let (a, b) = (Device::with(&[("daily/a.md", "a")]), Device::with(&[("Daily/b.md", "b")]));
    a.sync_all(&server);
    b.sync_all(&server);
    a.sync_all(&server);
    let seq = last_seq(&server);
    for _ in 0..3 {
        a.sync_all(&server);
        b.sync_all(&server);
    }
    assert_eq!(last_seq(&server), seq);
    for device in [&a, &b] {
        let files = device.files().into_iter().map(|(path, text)| (key(&path), text));
        assert_eq!(files.collect::<BTreeMap<_, _>>(), map(&[("daily/a.md", "a"), ("daily/b.md", "b")]));
    }
    if !is_case_sensitive() {
        assert_eq!(b.record().files["daily/a.md"].path, "Daily/a.md");
    }
    // 相手のフォルダのメモを直しても、続かない
    b.write(&b.record().files["daily/a.md"].path, "edited");
    b.sync_all(&server);
    a.sync_all(&server);
    let seq = last_seq(&server);
    b.sync_all(&server);
    a.sync_all(&server);
    assert_eq!((last_seq(&server), a.files().len()), (seq, 2));
}

#[test]
fn a_folder_with_a_decomposed_name_is_used_as_it_is() {
    let server = FakeServer::default();
    let (a, b) = (Device::with(&[("が/a.md", "a")]), Device::with(&[("か\u{3099}/b.md", "b")]));
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(fs::read_dir(&b.places.folder).unwrap().count(), 1);
    assert_eq!(b.files(), map(&[("が/a.md", "a"), ("が/b.md", "b")]));
    a.sync_all(&server);

    // 受け取り、控えを残し、外し、送る
    a.write("が/a.md", "from a");
    a.write("が/b.md", "from a");
    a.sync_all(&server);
    b.write("か\u{3099}/b.md", "from b");
    b.sync_all(&server);
    let copy = "が/b (競合 2026-12-28 153045).md";
    let all = map(&[("が/a.md", "from a"), ("が/b.md", "from a"), (copy, "from b")]);
    assert_eq!((b.files(), live(&server)), (all.clone(), all));
    a.sync_all(&server);
    a.delete("が/a.md");
    a.sync_all(&server);
    b.sync_all(&server);
    b.delete("か\u{3099}/b.md");
    b.sync_all(&server);
    a.sync_all(&server);
    let all = map(&[(copy, "from b")]);
    assert_eq!((a.files(), b.files(), live(&server)), (all.clone(), all.clone(), all));
    assert_eq!(fs::read_dir(&b.places.folder).unwrap().count(), 1);
}

/// 削除を送る前に戻したファイルは、名前が濁点を分けた書き方でも、消えたことにしない。
#[test]
fn a_file_with_a_decomposed_name_put_back_is_not_deleted() {
    let (server, note) = (FakeServer::default(), "か\u{3099}/は\u{309a}.md");
    let a = Device::with(&[(note, "one"), ("b.md", "b")]);
    a.sync_all(&server);
    a.delete(note);
    let file = a.at(note);
    let back = move || fs::write(&file, "one").unwrap();
    let report = a.run(just_before(&server, Method::Get, "changes?since=2", back), None);
    assert_eq!((report.stopped, server.body("が/ぱ.md")), (None, Some(b"one".to_vec())));
    a.sync_all(&server);
    assert_eq!((a.files().len(), last_seq(&server)), (2, 2));
}

/// 書いている間にフォルダの名前が変わると、書きかけのファイルは、そこで消せない。次の回に消す。
#[test]
fn a_half_written_file_in_a_renamed_folder_does_not_stay() {
    let (server, a, b) = pair(&[("old/a.md", "a")]);
    a.write("old/a.md", "a2");
    a.sync_all(&server);
    let (old, new) = (b.at("old"), b.at("new"));
    gap::set(Some(Box::new(move || drop(fs::rename(&old, &new)))));
    b.sync(&server);
    gap::set(None);
    // 同じ名前でも、ほかのアプリが書いているものには触らない
    let other = ".memoris-0-0.memoris-tmp";
    b.write(other, "");
    b.sync(&server);
    b.sync(&server);
    let hidden: Vec<_> = b.files().into_keys().filter(|path| path.contains(".memoris-")).collect();
    assert_eq!(hidden, [other]);
}

#[cfg(unix)]
#[test]
fn what_could_not_be_written_waits_without_blocking_the_rest() {
    let (server, a, b) = pair(&[("shut/a.md", "one"), ("b.md", "b"), ("c.md", "c")]);
    a.write("shut/new.md", "new");
    a.write("z.md", "z");
    a.delete("shut/a.md");
    a.sync_all(&server);
    set_mode(&b.at("shut"), 0o500);
    if fs::write(b.at("shut/root.md"), "").is_ok() {
        return; // root なら、何でも書ける
    }
    b.write("mine.md", "mine");
    let first = b.sync(&server);
    let second = b.sync(&server);
    set_mode(&b.at("shut"), 0o700);
    for report in [first, second] {
        assert!(matches!(report.stopped, Some(Stopped::Disk(_))), "{:?}", report.stopped);
        assert_eq!(report.removed, [] as [PathBuf; 0]);
    }
    // ほかのファイルは、受け取りも送りもした
    assert_eq!((b.read("z.md"), server.body("mine.md")), (Some("z".into()), Some(b"mine".to_vec())));
    assert_eq!(server.body("shut/new.md"), Some(b"new".to_vec()));
    assert_eq!((b.record().waiting.len(), b.removed()), (2, map(&[])));

    b.sync_all(&server);
    assert_eq!((b.read("shut/new.md"), b.read("shut/a.md")), (Some("new".into()), None));
    assert_eq!(b.removed().len(), 1);
}

/// 元のファイルも控えも消せないフォルダでは、残った控えを知らせて、送る。
#[cfg(target_os = "macos")]
#[test]
fn a_copy_that_cannot_be_removed_is_reported() {
    let chmod = |rule: &[&str], at: &Path| {
        assert!(std::process::Command::new("chmod").args(rule).arg(at).status().unwrap().success());
    };
    let (server, a, b) = pair(&[("x/a.md", "a")]);
    a.write("x/a.md", "from a");
    b.write("x/a.md", "from b");
    b.sync_all(&server);
    chmod(&["+a", "everyone deny delete_child"], &a.at("x"));
    let note = a.at("x/a.md");
    // 控えを作った後で、置き換えられなくなった
    gap::set(Some(Box::new(move || set_readonly(&note, true))));
    let report = a.sync(&server);
    gap::set(None);
    chmod(&["-N"], &a.at("x"));
    set_readonly(&a.at("x/a.md"), false);
    assert!(matches!(report.stopped, Some(Stopped::Disk(_))), "{report:?}");
    let copy = format!("x/{COPY}");
    assert_eq!((a.read("x/a.md"), a.read(&copy)), (Some("from a".into()), Some("from a".into())));
    assert_eq!((report.conflicts, server.body(&copy)), (vec![a.at(&copy)], Some(b"from a".to_vec())));
}

#[test]
fn a_long_name_still_gets_a_copy() {
    let path = format!("{}.md", "a".repeat(255 - ".md".len()));
    let (server, a, b) = pair(&[(&path, "a")]);
    for (device, text) in [(&a, "from a"), (&b, "from b")] {
        device.write(&path, text);
    }
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).conflicts.len(), 1);
    assert_eq!(
        b.files().into_values().collect::<BTreeSet<_>>(),
        ["from a", "from b"].map(String::from).into()
    );
}

#[test]
fn a_read_only_note_does_not_collect_copies() {
    let (server, a, b) = pair(&[("a.md", "one")]);
    a.write("a.md", "from a");
    a.sync_all(&server);
    b.write("a.md", "from b");
    set_readonly(&b.at("a.md"), true);
    for _ in 0..2 {
        let report = b.sync(&server);
        assert!(matches!(report.stopped, Some(Stopped::Disk(_))));
        assert_eq!((report.conflicts, b.files()), (vec![], map(&[("a.md", "from b")])));
    }
    set_readonly(&b.at("a.md"), false);
    b.sync_all(&server);
    assert_eq!(b.files(), map(&[("a.md", "from a"), (COPY, "from b")]));
}

#[test]
fn an_edit_while_sending_goes_out_in_the_next_round() {
    let (server, a, b) = pair(&[("a.md", "one")]);
    a.write("a.md", "two");
    let file = a.at("a.md");
    // 読んで送っている間に、続きを書いた
    let report =
        a.run(just_before(&server, Method::Put, "a.md", move || fs::write(&file, "three").unwrap()), None);
    assert_eq!(report.stopped, None);
    assert_eq!((server.body("a.md"), a.read("a.md")), (Some(b"two".to_vec()), Some("three".into())));
    assert_eq!(a.record().files["a.md"].hash, hash(b"two"));
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!((b.read("a.md"), b.files().len()), (Some("three".into()), 1));
}

#[test]
fn records_what_was_sent_and_not_what_was_scanned() {
    let server = FakeServer::default();
    let a = Device::with(&[("a.md", "note"), ("b.md", "one"), ("p.png", "p")]);
    for path in ["a.md", "b.md", "p.png"] {
        make_old(&a.at(path), 0);
    }
    // 調べた後、送る前に変える。更新日時は同じ
    let file = a.at("p.png");
    let change = move || {
        fs::write(&file, "q").unwrap();
        make_old(&file, 0);
    };
    let report = a.run(just_before(&server, Method::Put, "a.md", change), None);
    assert_eq!((report.stopped, server.body("p.png")), (None, Some(b"p".to_vec())));

    let file = a.at("b.md");
    let change = move || {
        fs::write(&file, "two").unwrap();
        make_old(&file, 0);
    };
    a.write("b.md", "zero");
    make_old(&a.at("b.md"), 0);
    a.run(just_before(&server, Method::Get, "status", change), None);
    let record = a.record();
    // 調べたときの中身を送ったものだけ、次は読まずに済む
    assert_eq!(record.files["a.md"].stamp.as_ref().map(|stamp| stamp.len), Some(4));
    assert_eq!((&*record.files["b.md"].hash, &record.files["b.md"].stamp), (&*hash(b"two"), &None));
    assert_eq!(server.body("b.md"), Some(b"two".to_vec()));
    // 大きさも更新日時も同じ変更は、Windows では中身を読むまで分からない
    #[cfg(unix)]
    assert_eq!(server.body("p.png"), Some(b"q".to_vec()));
}

#[test]
fn an_edit_while_receiving_is_never_written_over() {
    // 受け取る前に、変えていない、変えた、なかった
    for (before, during) in [("one", "edited"), ("changed", "edited"), ("", "edited")] {
        let (server, a, b) = pair(&[("a.md", "one"), ("other.md", "")]);
        a.write("a.md", "from a");
        a.write("new.md", "from a");
        a.sync_all(&server);
        let path = if before.is_empty() { "new.md" } else { "a.md" };
        if !before.is_empty() {
            b.write(path, before);
        }
        let file = b.at(path);
        let report =
            b.run(just_before(&server, Method::Get, path, move || fs::write(&file, during).unwrap()), None);
        assert_eq!((report.stopped, b.read(path)), (None, Some(during.into())), "{before}");
        assert_eq!(b.record().waiting.len(), 1);
        b.sync_all(&server);
        let mut texts: Vec<_> = b.files().into_values().filter(|text| text != "from a").collect();
        texts.sort();
        assert_eq!(texts, ["", "edited"], "{before}");
        assert_eq!(b.read(path), Some("from a".into()));
    }
}

/// 同じ秒に作った控えが、大文字と小文字だけの違う名前にならない。
#[test]
fn copies_made_in_the_same_second_get_their_own_names() {
    let server = FakeServer::default();
    let devices = [("a.md", "one"), ("A.md", "two"), ("a.MD", "three")];
    let devices = devices.map(|file| Device::with(&[file]));
    for _ in 0..2 {
        for device in &devices {
            device.sync_all(&server);
        }
    }
    for device in &devices {
        let texts: BTreeSet<String> = device.files().into_values().collect();
        assert_eq!(texts, ["one", "two", "three"].map(String::from).into());
        assert_eq!((device.files().len(), device.removed().len()), (3, 0));
    }
}

/// 大文字と小文字だけが違うファイルを、受け取っている間に作った。
#[test]
fn a_file_made_while_receiving_is_found_in_any_case() {
    let server = FakeServer::default();
    let b = Device::with(&[("sub/b.md", "")]);
    put(&server, "Sub/A.md", 0, "from a");
    let file = b.at("sub/a.md");
    let transport = just_before(&server, Method::Get, "A.md", move || fs::write(&file, "mine").unwrap());
    let report = b.run(transport, None);
    assert_eq!((report.stopped, report.skipped), (None, BTreeMap::new()));
    assert_eq!(b.files(), map(&[("sub/a.md", "mine"), ("sub/b.md", "")]));
    b.sync_all(&server);
    let texts: BTreeSet<String> = b.files().into_values().collect();
    assert_eq!(texts, ["", "from a", "mine"].map(String::from).into());
}

#[test]
fn compares_the_contents_and_not_only_the_time() {
    let (server, a, b) = pair(&[("a.md", "one")]);
    a.write("a.md", "from a");
    a.sync_all(&server);
    let file = b.at("a.md");
    make_old(&file, 0);
    // 長さも更新日時も同じ
    let change = move || {
        fs::write(&file, "two").unwrap();
        make_old(&file, 0);
    };
    b.run(just_before(&server, Method::Get, "a.md", change), None);
    assert_eq!(b.read("a.md"), Some("two".into()));
    b.sync_all(&server);
    assert_eq!(b.files(), map(&[("a.md", "from a"), (COPY, "two")]));
}

#[test]
fn an_edit_before_a_removal_is_kept() {
    let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
    a.delete("a.md");
    a.sync_all(&server);
    let file = b.at("a.md");
    let report = b.run(
        just_before(&server, Method::Get, "changes?since=2", move || fs::write(&file, "two").unwrap()),
        None,
    );
    assert_eq!((report.removed, b.read("a.md")), (vec![], Some("two".into())));
    b.sync_all(&server);
    a.sync_all(&server);
    assert_eq!(a.read("a.md"), Some("two".into()));
}

#[test]
fn a_file_put_back_before_its_deletion_is_sent_stays() {
    let (server, a, _) = pair(&[("a.md", "one"), ("b.md", "b")]);
    a.delete("a.md");
    let file = a.at("a.md");
    let report = a.run(
        just_before(&server, Method::Get, "changes?since=2", move || fs::write(&file, "one").unwrap()),
        None,
    );
    assert_eq!((report.stopped, server.body("a.md")), (None, Some(b"one".to_vec())));
    a.sync_all(&server);
    assert_eq!((a.files().len(), last_seq(&server)), (2, 2));
}

#[test]
fn a_file_put_back_after_its_deletion_was_sent_stays() {
    for others in [false, true] {
        let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b"), ("c.md", "c")]);
        a.delete("a.md");
        // 削除を送る前に、ほかの端末の変更が入ることもある
        let other = server.clone();
        let change = move || drop(others.then(|| put(&other, "b.md", 2, "from b")));
        a.run(just_before(&server, Method::Delete, "a.md", change), None);
        assert!(server.rows().iter().any(|row| row.path == "a.md" && row.deleted));
        // 消した操作を取り消した。自分の削除が後から届いても、もう一度外さない
        a.write("a.md", "one");
        assert_eq!(a.sync_all(&server).removed, [] as [PathBuf; 0], "{others}");
        b.sync_all(&server);
        assert_eq!((a.files(), a.files().len()), (b.files(), 3));
    }
}

/// `removed` と `sync.json` を、メモとして同期しない。
#[test]
fn does_nothing_when_its_own_files_would_be_synced() {
    let server = FakeServer::default();
    let device = Device::with(&[("a.md", "a")]);
    let folder = device.places.folder.clone();
    let inside = [folder.clone(), folder.join("config"), folder.join("not/yet")];
    #[cfg(unix)]
    let linked = {
        let link = device.dir.path().join("link");
        std::os::unix::fs::symlink(&folder, &link).unwrap();
        [link.join("config")]
    };
    #[cfg(not(unix))]
    let linked: [PathBuf; 0] = [];
    for config in inside.into_iter().chain(linked) {
        let (record, removed) = (config.join("sync.json"), config.join("removed"));
        let (moves, bases) = (config.join("renames.txt"), config.join("bases"));
        let chosen = folder.with_file_name("config").join("deletions.txt");
        let places = Places { folder: folder.clone(), record, removed, moves, chosen, bases, windows: false };
        let remote = Remote::new(server.clone());
        let report =
            sync(&places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks(&|| false));
        assert_eq!(report.stopped, Some(Stopped::SettingsInside), "{config:?}");
    }
    assert_eq!((server.rows().len(), device.files()), (0, map(&[("a.md", "a")])));
}

#[test]
fn does_nothing_without_the_right_folder() {
    let (server, a, _) = pair(&[("a.md", "one")]);
    let moved = a.dir.path().join("moved");
    fs::rename(&a.places.folder, &moved).unwrap();
    assert_eq!(a.run(NeverSends, None).stopped, Some(Stopped::FolderMissing));
    assert!(!a.places.folder.exists());

    let places = Places { folder: moved, ..a.places };
    let report = sync(
        &places,
        &Remote::new(NeverSends),
        &mut Refused::default(),
        "競合",
        "daily",
        None,
        NOW,
        &hooks(&|| false),
    );
    assert_eq!(report.stopped, Some(Stopped::FolderChanged));
    assert_eq!(last_seq(&server), 1);
}

/// 調べた後にディスクが外れ、つなぐ場所だけの、空のフォルダが残った。
/// Windows は作られた日時で見分け、作り直したフォルダに前の日時を付けることがあるので、試さない。
#[cfg(unix)]
#[test]
fn does_not_write_into_an_empty_mount_point() {
    for (is_late, is_deleted) in [(false, false), (true, false), (true, true)] {
        let (server, a, b) = pair(&[("a.md", "one")]);
        if is_deleted {
            a.delete("a.md");
        } else {
            a.write("a.md", "two");
        }
        a.write("new.md", "new");
        a.write("other.md", "other");
        a.sync_all(&server);
        let (folder, moved) = (b.places.folder.clone(), b.dir.path().join("moved"));
        let unmount = move || {
            if !moved.exists() {
                fs::rename(&folder, &moved).unwrap();
                fs::create_dir(&folder).unwrap();
                // 同じ中身のファイルがあっても、別のフォルダ
                fs::write(folder.join("a.md"), "one").unwrap();
            }
        };
        let report = if is_late {
            gap::set(Some(Box::new(unmount)));
            b.run(server.clone(), None)
        } else {
            b.run(just_before(&server, Method::Get, "new.md", unmount), None)
        };
        gap::set(None);
        assert_eq!(report.stopped, Some(Stopped::FolderMissing));
        assert_eq!(b.files(), map(&[("a.md", "one")]), "{is_late} {is_deleted}");
        assert_eq!(b.removed().len(), 0);
    }
}

#[cfg(unix)]
#[test]
fn notes_in_an_unreadable_folder_are_not_deleted() {
    let (server, a, b) = pair(&[("shut/a.md", "a"), ("shut/深い/b.md", "b"), ("c.md", "c")]);
    a.write("shut/深い/b.md", "from a");
    a.write("c.md", "from a");
    a.sync_all(&server);
    set_mode(&b.at("shut"), 0);
    if fs::read_dir(b.at("shut")).is_ok() {
        return; // root なら、何でも読める
    }
    let report = b.sync(&server);
    set_mode(&b.at("shut"), 0o700);
    assert_eq!((report.stopped, report.removed), (None, vec![]));
    assert!(server.rows().iter().all(|row| !row.deleted));
    // 中が分からない行は待たせ、ほかは受け取る
    assert_eq!((b.read("c.md"), b.record().waiting.len()), (Some("from a".into()), 1));
    b.sync_all(&server);
    assert_eq!(b.files(), a.files());
}

#[test]
fn a_new_server_gets_everything_again() {
    let (_, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
    a.write("a.md", "two");
    b.delete("b.md");
    let server = FakeServer::default();
    a.sync_all(&server);
    assert_eq!(a.files(), map(&[("a.md", "two"), ("b.md", "b")]));
    // 前のサーバーから消すつもりだったものも、戻る
    let report = b.sync_all(&server);
    assert_eq!(report.removed, [] as [PathBuf; 0]);
    assert_eq!(b.files(), map(&[("a.md", "two"), ("b.md", "b"), (COPY, "one")]));
    a.sync_all(&server);
    assert_eq!(a.files(), b.files());
}

#[test]
fn an_old_device_does_not_bring_deleted_notes_back() {
    let (server, a, b) = pair(&[("a.md", "same"), ("b.md", "old"), ("c.md", "c")]);
    fs::remove_file(&b.places.record).unwrap();
    b.write("b.md", "edited");
    a.delete("a.md");
    a.delete("b.md");
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).removed, [b.at("a.md")]);
    assert_eq!(b.removed(), map(&[(REMOVED, "same")]));
    a.sync_all(&server);
    let all = map(&[("b.md", "edited"), ("c.md", "c")]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));
}

#[test]
fn a_daily_note_that_was_only_opened_is_not_a_change() {
    const PATH: &str = "daily/2026-12-28.md";
    for (text, copies) in [
        ("# 2026-12-28\n\n", 0),
        ("# 2026-12-28 \n\n", 1),
        ("# 2026-12-28 書いた\n\n", 1),
        ("# 2026-12-27\n\n", 1),
    ] {
        let server = FakeServer::default();
        let a = Device::with(&[(PATH, "# 2026-12-28 予定\n\n")]);
        let b = Device::with(&[(PATH, text)]);
        b.settle(PATH);
        a.sync_all(&server);
        let report = b.sync_all(&server);
        assert_eq!(report.conflicts.len(), copies, "{text:?}");
        assert_eq!(b.read(PATH), a.read(PATH));
        assert_eq!(b.files().len(), 1 + copies);
    }
    // デイリーノートのフォルダの外なら、ふつうのメモ
    let server = FakeServer::default();
    let a = Device::with(&[("2026-12-28.md", "予定")]);
    let b = Device::with(&[("2026-12-28.md", "# 2026-12-28\n\n")]);
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).conflicts.len(), 1);
}

#[test]
fn finds_the_folder_of_daily_notes() {
    for (daily, expected) in [("daily", "daily"), ("./日記//か\u{3099}/", "日記/が"), ("", ""), (".", "")]
    {
        assert_eq!(relative(daily), expected);
    }
}

#[test]
fn cleans_only_old_files_it_put_there() {
    let (server, a, _) = pair(&[("a.md", "one")]);
    let removed = &a.places.removed;
    let write = |path: &str| {
        fs::create_dir_all(removed.join(path).parent().unwrap()).unwrap();
        fs::write(removed.join(path), path).unwrap();
    };
    let old = [
        "a (removed 2026-11-27 153045).md",
        "old/深い/b (removed 2026-11-27 153045-12).png",
        "mixed/c (競合 2026-11-01 000000) (removed 2026-11-27 153045).md",
    ];
    let kept = [
        "a (removed 2026-11-29 153045).md",
        // 30 日ちょうど
        "a (removed 2026-11-28 153045).md",
        "a (removed 2027-01-01 000000).md",
        "a (2026-11-01 000000).md",
        "a (removed 2026-11-01).md",
        "a (removed 2026-02-30 000000).md",
        "a (removed 2026-11-01 000000-).md",
        "a (removed 2026-11-01 000000-x).md",
        "a (removed 2026-11-01 000000) 2.md",
        "mixed/mine.md",
        "memo.txt",
    ];
    old.iter().chain(&kept).for_each(|path| write(path));
    // 更新日時は、決め手にしない
    make_old(&removed.join(kept[0]), 0);
    fs::create_dir(removed.join("empty")).unwrap();
    #[cfg(unix)]
    let outside = {
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join(old[0]), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), removed.join("link")).unwrap();
        let link = removed.join("link (removed 2026-11-01 000000).md");
        std::os::unix::fs::symlink(outside.path().join(old[0]), link).unwrap();
        outside
    };
    a.sync_all(&server);
    for path in old {
        assert!(!removed.join(path).exists(), "{path}");
    }
    for path in kept {
        assert!(removed.join(path).exists(), "{path}");
    }
    assert!(!removed.join("old").exists() && removed.join("empty").exists());
    #[cfg(unix)]
    assert!(outside.path().join(old[0]).exists());
}

#[test]
fn names_that_cannot_be_used_here_are_neither_written_nor_deleted() {
    let server = FakeServer::default();
    let a = Device::with(&[("a.md", "a")]);
    let mut b = Device::new();
    b.places.windows = true;
    a.sync_all(&server);
    for path in ["C:a.md", "CON.md", "x./b.md"] {
        put(&server, path, 0, path);
    }
    let seq = last_seq(&server);
    for _ in 0..2 {
        let report = b.sync(&server);
        assert_eq!((report.stopped, report.skipped), (None, bad_names(&["C:a.md", "CON.md", "x./b.md"])));
        assert_eq!(b.files(), map(&[("a.md", "a")]));
    }
    // つながらない回にも、すべて知らせる
    server.fail_next(1);
    assert_eq!(b.sync(&server).skipped.len(), 3);
    assert_eq!(last_seq(&server), seq);

    // サーバーで消えたら、もう知らせない
    let remote = Remote::new(server.clone());
    remote.delete(&[("CON.md".into(), 3)]).remove(0).unwrap();
    assert_eq!(b.sync(&server).skipped, bad_names(&["C:a.md", "x./b.md"]));
    // 使える OS では、そのまま受け取る
    b.places.windows = false;
    if cfg!(not(windows)) {
        b.sync_all(&server);
        assert_eq!(b.read("C:a.md"), Some("C:a.md".into()));
        // 記録にあって手元にない、使えない名前も、削除として送らない
        b.places.windows = true;
        b.delete("C:a.md");
        b.sync(&server);
        assert!(server.body("C:a.md").is_some());
        b.write("d:e.md", "x");
        assert!(b.sync(&server).skipped.contains_key("d:e.md"));
        assert_eq!(server.body("d:e.md"), None);
    }
}

/// 知らない種類の行は、消えたことにも、送ることも、上書きすることもしない。同じ名前のファイルが手元にあっても同じ。
#[test]
fn rows_of_an_unknown_kind_are_left_alone() {
    let files = [("a.md", "a"), ("edited.md", "e"), ("gone.md", "g"), ("z.md", "z")];
    let (server, a, b) = pair(&files);
    // 拡張子も知らないもの
    let hash = hash(b"text");
    let upload = Upload { path: "new.txt".into(), base: 0, hash, modified: None, body: b"text".into() };
    assert_eq!(Remote::new(server.clone()).put(vec![upload]), [Err(Failure::Unexpected(200))]);
    ["a.md", "edited.md", "gone.md"].iter().for_each(|path| server.make_strange(path, true));
    put(&server, "other.md", 0, "new here");
    server.make_strange("other.md", true);
    b.write("other.md", "mine");
    b.write("edited.md", "edited here");
    b.write("z.md", "z2");
    b.delete("gone.md");
    let want = ["a.md", "edited.md", "gone.md", "new.txt", "other.md"].map(|path| (path, Skip::NewerKind));
    let before = server.rows();
    for _ in 0..2 {
        let report = b.sync(&server);
        assert_eq!((report.stopped, report.skipped, report.work_left), (None, skips(&want), false));
    }
    let mine = [("a.md", "a"), ("edited.md", "edited here"), ("other.md", "mine"), ("z.md", "z2")];
    assert_eq!((b.files(), b.removed()), (map(&mine), BTreeMap::new()));
    let others = |rows: Vec<Row>| rows.into_iter().filter(|row| row.path != "z.md").collect::<Vec<_>>();
    assert_eq!(others(server.rows()), others(before));
    assert_eq!(server.body("z.md"), Some("z2".into()));
    // つながらない回にも、知らせる
    server.fail_next(1);
    assert_eq!(b.sync(&server).skipped.len(), want.len());

    // 読めるようになれば、ふつうの変更として合わせ、どの文章も残る
    for path in ["a.md", "edited.md", "gone.md", "other.md"] {
        server.make_strange(path, false);
    }
    let report = b.sync(&server);
    assert_eq!((report.stopped, report.skipped), (None, skips(&[("new.txt", Skip::NewerKind)])));
    assert_eq!(b.read("other.md"), Some("new here".into()));
    for text in ["mine", "edited here"] {
        assert!(b.files().values().any(|now| now == text), "{text}");
    }
    assert!(a.sync(&server).stopped.is_none());
    assert_eq!(a.files(), b.files());
}

/// 消した印も、知らない種類なら、手元のファイルを外さない。
#[test]
fn a_deletion_of_an_unknown_kind_removes_nothing() {
    let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
    a.delete("a.md");
    a.sync_all(&server);
    server.make_strange("a.md", true);
    assert_eq!(b.sync(&server).skipped, skips(&[("a.md", Skip::NewerKind)]));
    assert_eq!(b.read("a.md"), Some("a".into()));
    // 手元にもなければ、知らせることはない
    assert_eq!(a.sync(&server).skipped, BTreeMap::new());
}

/// 受け取るときには知っていた行が、送る間に、知らない種類に変わった。
#[test]
fn a_file_that_becomes_an_unknown_kind_while_sending_is_left_alone() {
    let (server, a, _) = pair(&[("a.md", "a"), ("b.md", "b")]);
    for (path, text) in [("a.md", Some("a2")), ("b.md", None)] {
        text.map_or_else(|| a.delete(path), |text| a.write(path, text));
        let method = if text.is_some() { Method::Put } else { Method::Delete };
        let turn = || server.make_strange(path, true);
        let report = a.run(just_before(&server, method, path, turn), None);
        assert_eq!((report.stopped, report.skipped.get(path)), (None, Some(&Skip::NewerKind)));
        assert_eq!(server.rows().iter().filter(|row| !row.deleted).count(), 2);
    }
}

/// 知らない種類になったファイルを、手元で移すか、同じ中身のファイルを消しても、ほかの同期は止まらない。
#[test]
fn contents_of_an_unknown_kind_do_not_hold_up_the_others() {
    let (server, a, _) = pair(&[("a.md", "same"), ("b.md", "same"), ("c.md", "c")]);
    server.make_strange("a.md", true);
    server.make_strange("c.md", true);
    a.delete("b.md");
    fs::rename(a.at("c.md"), a.at("d.md")).unwrap();
    a.sync(&server);
    let live: Vec<_> = server.rows().into_iter().filter(|row| !row.deleted).map(|row| row.path).collect();
    assert_eq!(live, ["a.md", "c.md", "d.md"]);
}

/// 前の種類で待っていた行より、後から来た、知らない種類の行を信じる。逆も同じ。
#[test]
fn the_newest_row_wins_whether_its_kind_is_known_or_not() {
    let (server, a, b) = pair(&[("a.md", "one")]);
    a.write("a.md", "two");
    a.sync_all(&server);
    b.run(answering(&server, Method::Get, "a.md", 404, r#"{"error":"not-found"}"#), None);
    assert_eq!(b.record().waiting.len(), 1);
    server.make_strange("a.md", true);
    b.sync(&server);
    assert_eq!((b.record().waiting.len(), b.record().unknown.len()), (0, 1));
    assert_eq!(b.read("a.md"), Some("one".into()));
    server.make_strange("a.md", false);
    b.sync_all(&server);
    assert_eq!((b.read("a.md"), b.record().unknown.len()), (Some("two".into()), 0));
}

#[test]
fn a_problem_with_one_file_does_not_stop_the_others() {
    let (server, a, b) = pair(&[("a.md", "one"), ("big.md", "small"), ("z.md", "z")]);
    a.write("big.md", "from a");
    a.sync_all(&server);
    fs::File::create(b.at("big.md")).unwrap().set_len(MAX_NOTE_BYTES + 1).unwrap();
    b.write("a.md", "two");
    b.write("z.md", "two");
    for (status, body) in [(400, r#"{"error":"bad-path"}"#), (413, r#"{"error":"too-large"}"#), (413, "")] {
        b.write("z.md", &format!("{status}{body}"));
        let report = b.run(answering(&server, Method::Put, "a.md", status, body), None);
        let why = if status == 400 { Skip::BadName } else { Skip::TooLarge };
        let want = skips(&[("a.md", why), ("big.md", Skip::TooLarge)]);
        assert_eq!((report.stopped, report.skipped), (None, want));
        assert_eq!(server.body("z.md"), Some(format!("{status}{body}").into_bytes()));
    }
    // 大きすぎるファイルには書かず、行は待たせる
    assert_eq!(fs::metadata(b.at("big.md")).unwrap().len(), MAX_NOTE_BYTES + 1);
    assert_eq!(b.record().waiting.len(), 1);
    b.write("big.md", "from b");
    b.sync_all(&server);
    assert_eq!(b.files().len(), 4);
}

#[test]
fn answers_it_does_not_understand_stop_the_round() {
    let good = |path: &str, body: &str, deleted: bool| {
        let hash = hash(body.as_bytes());
        format!(r#"{{"path":"{path}","seq":9,"hash":"{hash}","size":3,"kind":"note","deleted":{deleted}}}"#)
    };
    for (status, body, expected) in [
        (500, String::new(), 500),
        (200, "{}".into(), 200),
        // 別のファイルの行、違う中身、消した印
        (200, good("b.md", "two", false), 200),
        (200, good("a.md", "one", false), 200),
        (200, good("a.md", "two", true), 200),
    ] {
        let (server, a, _) = pair(&[("a.md", "one"), ("b.md", "b")]);
        a.write("a.md", "two");
        let before = a.record().files;
        let report = a.run(answering(&server, Method::Put, "a.md", status, &body), None);
        assert_eq!(report.stopped, Some(Stopped::Server(expected)), "{body}");
        assert_eq!(a.record().files, before, "{body}");
    }
    let (server, a, _) = pair(&[("a.md", "one"), ("b.md", "b")]);
    a.delete("a.md");
    for row in [good("b.md", "b", true), good("a.md", "one", false)] {
        let report = a.run(answering(&server, Method::Delete, "a.md", 200, &row), None);
        assert_eq!(report.stopped, Some(Stopped::Server(200)));
        assert_eq!(a.record().files.len(), 2);
    }
}

#[test]
fn the_reason_for_stopping_reaches_the_screen() {
    let server = FakeServer::default();
    let a = Device::with(&[("a.md", "a")]);
    for (status, body, expected) in [
        (401, r#"{"error":"unauthorized"}"#, Stopped::Unauthorized),
        (500, r#"{"error":"misconfigured"}"#, Stopped::Misconfigured),
    ] {
        let report = a.run(answering(&server, Method::Get, "status", status, body), None);
        assert_eq!(report.stopped, Some(expected));
    }
    server.fail_next(1);
    assert_eq!(a.sync(&server).stopped, Some(Stopped::Offline));
}

#[test]
fn a_missing_body_waits_without_blocking_the_rest() {
    let (server, a, b) = pair(&[("a.md", "one")]);
    for path in ["b.md", "c.md", "p.png"] {
        a.write(path, path);
    }
    a.sync_all(&server);
    let missing = r#"{"error":"not-found"}"#;
    for (status, body, stopped, skipped) in [
        (404, missing, None, skips(&[("b.md", Skip::NoContent)])),
        (200, "other", Some(Stopped::Offline), BTreeMap::new()),
    ] {
        let report = b.run(answering(&server, Method::Get, "b.md", status, body), None);
        assert_eq!((report.stopped, report.skipped), (stopped, skipped));
        assert_eq!((b.read("b.md"), b.read("p.png")), (None, Some("p.png".into())));
        assert_eq!(b.record().waiting.len(), 1);
    }
    b.sync_all(&server);
    assert_eq!(b.files(), a.files());
}

#[test]
fn a_newer_row_replaces_the_one_that_waits() {
    let (server, a, b) = pair(&[("a.md", "one")]);
    put(&server, "a.md", 1, "two");
    // 行を読んだ後に、サーバーが変わった。同じ回のうちに、新しいほうを受け取る
    let other = server.clone();
    let change = move || drop(put(&other, "a.md", 2, "three"));
    let report = b.run(just_before(&server, Method::Get, "a.md", change), None);
    assert_eq!((report.stopped, b.read("a.md")), (None, Some("three".into())));
    assert_eq!(b.record().waiting, []);
    a.sync_all(&server);
    assert_eq!(a.files(), b.files());
}

#[test]
fn a_change_on_the_server_while_sending_starts_over() {
    for edits in [1, 5] {
        let (server, a, b) = pair(&[("a.md", "one")]);
        a.write("a.md", "from a");
        // 送るたびに、ほかの端末が先に送る
        let (other, left) = (server.clone(), AtomicUsize::new(edits));
        let before = move |request: &Request| {
            let is_put = request.method == Method::Put && request.target.ends_with("/a.md");
            if is_put && left.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok() {
                let seq = last_seq(&other);
                put(&other, "a.md", seq, &format!("other {seq}"));
            }
            None
        };
        let report = a.run(Meddler { server: server.clone(), before }, None);
        assert_eq!(report.stopped, None);
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(a.files(), b.files());
        assert!(a.files().values().any(|text| text == "from a"));
    }
}

#[test]
fn a_name_the_server_takes_for_another_is_skipped() {
    let (server, a, _) = pair(&[("a.md", "one")]);
    a.write("b.md", "b");
    a.write("c.md", "c");
    let report = a.run(answering(&server, Method::Put, "b.md", 409, r#"{"error":"name-taken"}"#), None);
    assert_eq!((report.stopped, report.skipped), (None, skips(&[("b.md", Skip::SameName)])));
    assert!(server.body("c.md").is_some());
}

#[test]
fn a_lost_reply_does_no_harm() {
    for lost in 1..=4 {
        let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b"), ("c.md", "c")]);
        a.write("a.md", "two");
        a.delete("b.md");
        fs::rename(a.at("c.md"), a.at("C.md")).unwrap();
        // status と changes は届き、送った答えだけが届かない
        let (other, done) = (server.clone(), Mutex::new(false));
        let before = move |request: &Request| {
            let mut done = done.lock().unwrap();
            if request.method != Method::Get && !*done {
                other.lose_next_reply(lost);
                *done = true;
            }
            None
        };
        a.run(Meddler { server: server.clone(), before }, None);
        server.lose_next_reply(0);
        a.sync_all(&server);
        b.sync_all(&server);
        let all = map(&[("C.md", "c"), ("a.md", "two")]);
        assert_eq!((a.files(), b.files(), last_seq(&server)), (all.clone(), all, 6), "{lost}");
    }
}

#[test]
fn what_was_done_before_stopping_is_remembered() {
    let server = FakeServer::default();
    let a = Device::with(&[("a.md", "a"), ("b.md", "b"), ("p.png", "p")]);
    a.sync_all(&server);
    // 何度目に止めても、続きから終わりまで進む
    for limit in 0..40 {
        // 消した中身と同じだと、消したメモが戻ってきたことになる
        let (mine, new) = (format!("mine {limit}"), format!("new {limit}"));
        let b = Device::with(&[("a.md", &mine), ("new.md", &new)]);
        let count = Cell::new(0);
        let stop = || {
            count.set(count.get() + 1);
            count.get() > limit
        };
        let seq = last_seq(&server);
        let report = sync(
            &b.places,
            &Remote::new(server.clone()),
            &mut Refused::default(),
            "競合",
            "daily",
            None,
            NOW,
            &hooks(&stop),
        );
        assert_eq!(report.stopped, None);
        if limit == 0 {
            assert_eq!(last_seq(&server), seq);
        }
        b.sync_all(&server);
        assert_eq!(b.read(COPY), Some(mine));
        // 控えは増えない
        assert_eq!(b.files().len(), 5, "{limit} {:?}", b.files());
        for path in [COPY, "new.md"] {
            b.delete(path);
        }
        b.sync_all(&server);
    }
}

/// 開いただけのノートは、書いた文章に勝たない。
#[test]
fn text_in_a_daily_note_wins_over_a_note_only_opened() {
    const PATH: &str = "daily/2026-12-28.md";
    const OPENED: &str = "# 2026-12-28\n\n";
    let text = format!("{OPENED}text");
    let agree = |server: &FakeServer, a: &Device, b: &Device, text: &str| {
        assert_eq!(a.sync_all(server).conflicts, [] as [PathBuf; 0]);
        assert_eq!(b.sync_all(server).conflicts, [] as [PathBuf; 0]);
        assert_eq!((a.files(), b.files()), (map(&[(PATH, text)]), map(&[(PATH, text)])));
    };
    // 書いたことを知らずに、ほかの端末で開いた
    let (server, a, b) = pair(&[]);
    b.write(PATH, OPENED);
    b.sync_all(&server);
    a.write(PATH, &text);
    agree(&server, &a, &b, &text);
    // 手元が変わっていなければ、わざと消したもの
    b.write(PATH, OPENED);
    b.sync_all(&server);
    agree(&server, &a, &b, OPENED);
    // 消したことを知らずに、続きを書いた
    a.write(PATH, &text);
    agree(&server, &a, &b, &text);
    b.write(PATH, OPENED);
    b.sync_all(&server);
    a.write(PATH, &format!("{text} more"));
    agree(&server, &a, &b, &format!("{text} more"));
    // 別の日の見出しは、書いた文章
    b.write(PATH, "# 2026-12-27\n\n");
    b.sync_all(&server);
    a.write(PATH, &text);
    assert_eq!(a.sync_all(&server).conflicts.len(), 1);
}

#[test]
fn says_when_work_is_left() {
    let (server, a, _) = pair(&[("a.md", "a"), ("b.md", "b")]);
    assert!(!a.sync(&server).work_left);
    // やめるように言われた
    a.write("a.md", "2");
    let remote = Remote::new(server.clone());
    let report =
        sync(&a.places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks(&|| true));
    assert_eq!((report.stopped, report.work_left), (None, true));
    assert!(!a.sync(&server).work_left);

    // 受け取る間に、手元が変わった
    let row = server.rows().into_iter().find(|row| row.path == "a.md").unwrap();
    let row = put(&server, "a.md", row.seq, "3");
    let file = a.at("a.md");
    let report =
        a.run(just_before(&server, Method::Get, "a.md", move || fs::write(&file, "4").unwrap()), None);
    assert_eq!((report.stopped, report.work_left), (None, true));
    assert!(!a.sync(&server).work_left);
    assert_eq!((a.read("a.md"), row.deleted), (Some("3".into()), false));

    // 送ろうとするたびに、ほかの端末が先に変える
    a.write("b.md", "2");
    let other = server.clone();
    let before = move |request: &Request| {
        if request.method == Method::Put && request.target.ends_with("b.md") {
            let row = other.rows().into_iter().find(|row| row.path == "b.md").unwrap();
            let row = if row.deleted { put(&other, "b.md", row.seq, "from b") } else { row };
            Remote::new(other.clone()).delete(&[("b.md".into(), row.seq)]).remove(0).unwrap();
        }
        None
    };
    let report = a.run(Meddler { server: server.clone(), before }, None);
    assert_eq!((report.stopped, report.work_left), (None, true));
    assert!(!a.sync(&server).work_left);
    assert_eq!(server.body("b.md"), Some(b"2".to_vec()));
}

/// 記録だけが残ると、次の回に、戻ったファイルを新しい変更として送るか、削除を送ってしまう。
#[cfg(unix)]
#[test]
fn a_change_that_may_not_last_is_not_recorded() {
    let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
    let before = a.record().files;
    b.write("a.md", "from b");
    b.write("new.md", "new");
    b.sync_all(&server);
    flushed::fail_at(Some(a.places.folder.clone()));
    assert!(matches!(a.sync(&server).stopped, Some(Stopped::Disk(_))));
    assert_eq!(a.record().files, before);
    a.write("b.md", "from a");
    a.write("mine.md", "mine");
    assert!(matches!(a.sync(&server).stopped, Some(Stopped::Disk(_))));
    assert_eq!(a.record().files, before);
    flushed::fail_at(None);
    a.sync_all(&server);
    b.sync_all(&server);
    let all = [("a.md", "from b"), ("b.md", "from a"), ("mine.md", "mine"), ("new.md", "new")];
    assert_eq!((a.files(), b.files()), (map(&all), map(&all)));

    // 送る前の印が残らないかもしれないなら、送らない
    flushed::fail_at(a.places.record.parent().map(Path::to_owned));
    a.write("a.md", "2");
    a.delete("b.md");
    assert!(matches!(a.sync(&server).stopped, Some(Stopped::Disk(_))));
    flushed::fail_at(None);
    assert_eq!((server.body("a.md"), server.body("b.md").is_some()), (Some(b"from b".to_vec()), true));
}

#[cfg(unix)]
#[test]
fn waits_for_every_folder_it_touched() {
    let (server, a, b) = pair(&[("a.md", "a"), ("old/b.md", "b"), ("c.md", "c")]);
    let of = |device: &Device, paths: &[&str]| {
        let folders = flushed::take();
        for path in paths {
            assert!(folders.contains(&device.at(path)), "{path} {folders:?}");
        }
        folders
    };
    flushed::take();
    // 人が作ったフォルダも、送った後の記録が頼る
    b.write("x/y/new.md", "new");
    b.delete("old/b.md");
    b.sync_all(&server);
    of(&b, &["", "x", "x/y"]);
    a.sync_all(&server);
    let folders = of(&a, &["", "x", "x/y", "old"]);
    assert!(folders.contains(&a.places.removed.join("old")), "{folders:?}");
    assert!(folders.contains(&a.places.removed), "{folders:?}");
}

#[test]
fn a_name_that_is_a_folder_here_is_skipped() {
    let (server, _, b) = pair(&[("a.md", "one")]);
    // 大文字と小文字を区別するディスクでも、同じ名前とみなす
    fs::create_dir(b.at("Folder.md")).unwrap();
    b.write("file.md", "");
    put(&server, "folder.md", 0, "x");
    put(&server, "file.md/b.md", 0, "y");
    put(&server, "z.md", 0, "z");
    for _ in 0..2 {
        let report = b.sync(&server);
        assert_eq!((report.stopped, report.skipped), (None, bad_names(&["file.md/b.md", "folder.md"])));
    }
    assert_eq!(b.read("z.md"), Some("z".into()));
}

#[cfg(unix)]
#[test]
fn never_writes_through_a_link_out_of_the_folder() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("a.md"), "outside").unwrap();
    let (server, a, b) = pair(&[("sub/a.md", "one"), ("b.md", "outside"), ("c.md", "c")]);
    // 初めから、リンクされたフォルダがある
    symlink(outside.path(), b.at("link")).unwrap();
    put(&server, "link/a.md", 0, "bad");
    put(&server, "link/new.md", 0, "bad");
    // 受け取っている間に、フォルダとファイルがリンクに変わる
    a.write("sub/a.md", "bad");
    a.write("sub/new.md", "bad");
    a.write("b.md", "bad");
    a.sync(&server);
    let (sub, note, to) = (b.at("sub"), b.at("b.md"), outside.path().to_owned());
    let change = move || {
        fs::remove_dir_all(&sub).unwrap();
        symlink(&to, &sub).unwrap();
        fs::remove_file(&note).unwrap();
        symlink(to.join("a.md"), &note).unwrap();
    };
    b.run(just_before(&server, Method::Get, "b.md", change), None);
    b.sync(&server);
    assert_eq!(tree(outside.path()), map(&[("a.md", "outside")]));
    assert!(server.rows().iter().all(|row| !row.deleted));
}

#[cfg(unix)]
#[test]
fn a_link_inside_the_folder_keeps_its_target() {
    let (server, a, b) = pair(&[("real.md", "one"), ("link.md", "one")]);
    b.delete("link.md");
    std::os::unix::fs::symlink("real.md", b.at("link.md")).unwrap();
    a.write("link.md", "two");
    a.sync_all(&server);
    b.sync_all(&server);
    assert!(fs::symlink_metadata(b.at("link.md")).unwrap().is_symlink());
    assert_eq!(b.read("real.md"), Some("two".into()));
    a.delete("link.md");
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.files(), map(&[("real.md", "two")]));
    assert_eq!(b.removed().into_values().collect::<Vec<_>>(), ["two"]);
}

#[test]
fn deletions_go_first_and_notes_before_pictures() {
    let (server, a, _) = pair(&[("old.md", "x"), ("b.md", "b")]);
    a.delete("old.md");
    for path in ["a.png", "c.png", "z.md"] {
        a.write(path, path);
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    let before = move |request: &Request| {
        seen.lock().unwrap().push(format!("{:?} {}", request.method, request.target));
        None
    };
    a.run(Meddler { server: server.clone(), before }, None);
    assert_eq!(
        *log.lock().unwrap(),
        [
            "Get /v1/status",
            "Get /v1/changes?since=2",
            "Delete /v1/files/old.md",
            "Put /v1/files/z.md",
            "Put /v1/files/a.png",
            "Put /v1/files/c.png"
        ]
    );
}

#[test]
fn groups_are_small() {
    let len = |sizes: &[u64]| group_len(sizes.iter().copied());
    assert_eq!(len(&[1, 2, 3]), 3);
    assert_eq!(len(&[MAX_IMAGE_BYTES, MAX_IMAGE_BYTES]), 1);
    assert_eq!(len(&[GROUP_BYTES + 1, 1]), 1);
    assert_eq!(len(&[GROUP_BYTES - 1, 1, 1]), 2);
    assert_eq!(len(&[0; 1000]), GROUP_FILES);
}

/// 1970 年からの秒。
fn at_second(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

impl Device {
    fn write_at(&self, path: &str, text: &str, time: SystemTime) {
        self.write(path, text);
        self.set_time(path, time);
    }

    fn set_time(&self, path: &str, time: SystemTime) {
        fs::File::options().write(true).open(self.at(path)).unwrap().set_modified(time).unwrap();
    }

    fn time(&self, path: &str) -> SystemTime {
        fs::metadata(self.at(path)).unwrap().modified().unwrap()
    }

    /// 一覧に並ぶ順のパス。
    fn listed(&self) -> Vec<String> {
        let notes = crate::store::list_notes(&self.places.folder).into_iter();
        let shown = |path: PathBuf| path.strip_prefix(&self.places.folder).unwrap().to_owned();
        // Windows の区切りは `\`
        notes.map(|(path, _)| shown(path).to_str().unwrap().replace('\\', "/")).collect()
    }
}

#[test]
fn a_downloaded_file_keeps_its_time_of_change() {
    let (server, a, b) = (FakeServer::default(), Device::new(), Device::new());
    // ミリ秒までを送る
    let times = [3_000, 1_000, 2_000].map(|n| at_second(1_600_000_000 + n) + Duration::from_millis(123));
    for (path, time) in ["b.md", "daily/a.md", "c.png"].into_iter().zip(times) {
        a.write_at(path, path, time);
    }
    a.write_at("d.md", "d", at_second(1_600_002_500));
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(["b.md", "daily/a.md", "c.png"].map(|path| b.time(path)), times);
    assert_eq!(b.listed(), ["b.md", "d.md", "daily/a.md"]);

    // ある物を書き換えるときも、控えを残すときも
    a.write_at("daily/a.md", "edited", at_second(1_600_009_000));
    a.write_at("d.md", "from a", at_second(1_600_008_000));
    b.write("d.md", "from b");
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).conflicts.len(), 1);
    assert_eq!((b.time("daily/a.md"), b.time("d.md")), (at_second(1_600_009_000), at_second(1_600_008_000)));
    // 日時が変わっただけでは、送らない
    let seq = last_seq(&server);
    b.sync_all(&server);
    assert_eq!(last_seq(&server), seq);
}

/// 日時がないか、未来なら、書いた時刻のままにする。
#[test]
fn a_strange_time_of_change_becomes_now() {
    let server = FakeServer::default();
    let now = SystemTime::now();
    let tomorrow = (now + Duration::from_secs(86_400)).duration_since(SystemTime::UNIX_EPOCH).unwrap();
    for (path, modified) in
        [("old.md", 1_600_000_000_000), ("future.md", tomorrow.as_millis() as u64), ("far.md", (1 << 53) - 1)]
    {
        let (hash, body) = (hash(path.as_bytes()), path.into());
        let upload = Upload { path: path.into(), base: 0, hash, modified: Some(modified), body };
        Remote::new(server.clone()).put(vec![upload]).remove(0).unwrap();
    }
    let is_now = |device: &Device, path: &str| {
        let time = device.time(path);
        time > now - Duration::from_secs(5) && time <= SystemTime::now()
    };
    let device = Device::new();
    device.sync_all(&server);
    assert_eq!(["old.md", "future.md", "far.md"].map(|path| is_now(&device, path)), [false, true, true]);
    // サーバーの行に、日時がないとき
    let device = Device::new();
    let edit = |text: String| text.replace("\"modified\"", "\"other\"");
    assert_eq!(device.run(Edited { server, edit }, None).stopped, None);
    assert_eq!(["old.md", "future.md", "far.md"].map(|path| is_now(&device, path)), [true, true, true]);
}

/// 1970 年より前の日時は送らず、サーバーが受け取った時刻になる。
#[test]
fn a_time_before_1970_is_not_sent() {
    let device = Device::new();
    device.write_at("a.md", "a", SystemTime::UNIX_EPOCH - Duration::from_secs(1_000));
    let server = FakeServer::default();
    device.sync_all(&server);
    assert!(server.rows()[0].modified.unwrap() > 1_767_225_600_000);
}

/// 受け取ったファイルは、書いたばかりでも古い日時を持つ。それでも、その後の変更を見落とさない。
#[test]
fn a_change_to_a_file_with_an_old_time_is_seen() {
    let old = at_second(1_600_000_000);
    let (server, a, b) = (FakeServer::default(), Device::new(), Device::new());
    a.write_at("a.md", "one", old);
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.time("a.md"), old);
    // すぐに、同じ長さの文章に変える。ほかの端末の、同じ日時で同じ長さのものも受け取る
    for (from, to, text) in [(&b, &a, "two"), (&a, &b, "six"), (&b, &a, "ten")] {
        from.write("a.md", text);
        from.sync_all(&server);
        assert_eq!(server.body("a.md"), Some(text.into()));
        to.sync_all(&server);
        assert_eq!(to.read("a.md").as_deref(), Some(text));
    }
    // 日時を元に戻す道具で変えても、分かる。Windows には、中身のほかに変わったことを知る方法がない
    #[cfg(unix)]
    for text in ["red", "sun"] {
        a.write_at("a.md", text, old);
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((server.body("a.md"), b.read("a.md").as_deref()), (Some(text.into()), Some(text)));
        assert_eq!(b.time("a.md"), old);
        b.sync_all(&server);
    }
}

/// 答えの中身を書き換えるサーバー。
struct Edited<F> {
    server: FakeServer,
    edit: F,
}

impl<F: Fn(String) -> String + Send> Transport for Edited<F> {
    fn send(&self, requests: &[Request]) -> Vec<Result<Response, Offline>> {
        let edit = |request: &Request, reply: Response| match request.target.starts_with("/v1/changes") {
            true => {
                let body = (self.edit)(String::from_utf8(reply.body).unwrap()).into_bytes();
                Response { body, ..reply }
            }
            false => reply,
        };
        let answers = self.server.send(requests).into_iter().zip(requests);
        answers.map(|(answer, request)| answer.map(|reply| edit(request, reply))).collect()
    }
}

/// 読んで確かめてから、名前を変えるまでの間の変更も、上書きしたり外したりしない。
#[test]
fn a_change_just_before_writing_is_kept() {
    // 前の中身、手元の中身、ほかの端末の中身。空ならファイルがない
    let ways = [("a", "a", "b"), ("a", "mine", "b"), ("a", "a", ""), ("", "", "b"), ("a", "mine!", "b")];
    for kind in ["a.md", "a.png"] {
        for (before, ours, theirs) in ways {
            let (server, a, b) = pair(&[("x.md", "x")]);
            // Windows でも変わったと分かるよう、更新日時を 1 秒ずつ変える
            let set = |device: &Device, text: &str, secs: u64| match text {
                "" => drop(fs::remove_file(device.at(kind))),
                text => {
                    device.write(kind, text);
                    make_old(&device.at(kind), secs);
                }
            };
            for device in [&a, &b] {
                set(device, before, 0);
                device.sync_all(&server);
            }
            set(&a, theirs, 1);
            a.sync_all(&server);
            set(&b, ours, 2);
            // 長さは同じで、更新日時も前のまま。Windows の画像では、それでは変わったと分からないので、日時も変える
            let secs = if cfg!(windows) && kind.ends_with(".png") { 3 } else { 2 };
            let edited = "E".repeat(ours.len().max(1));
            let (file, text) = (b.at(kind), edited.clone());
            let mut is_first = true;
            gap::set(Some(Box::new(move || {
                if std::mem::take(&mut is_first) {
                    fs::write(&file, &text).unwrap();
                    make_old(&file, secs);
                }
            })));
            let report = b.sync(&server);
            gap::set(None);
            let what = format!("{kind} {before} {ours} {theirs}");
            assert_eq!((report.stopped, report.work_left), (None, true), "{what}");
            let mut files = b.files();
            assert_eq!(files.remove(kind), Some(edited.clone()), "{what}");
            // 控えは、変える前の中身の最後の 1 つなので残る
            let copies = if ours.starts_with("mine") { vec![ours.to_owned()] } else { vec![] };
            assert_eq!(files.remove("x.md").as_deref(), Some("x"));
            assert_eq!(files.into_values().collect::<Vec<_>>(), copies, "{what}");
            assert_eq!((report.conflicts.len(), b.removed().len()), (copies.len(), 0), "{what}");
            b.sync_all(&server);
            assert!(b.files().values().any(|text| *text == edited), "{what}");
            assert!(b.files().values().any(|text| text == theirs) || theirs.is_empty(), "{what}");
        }
    }
}

/// 更新日時の刻みが粗いディスクでは、変わったばかりの画像がまた変わっても、様子が同じことがある。
#[test]
fn a_picture_that_just_changed_is_read_again() {
    let device = Device::with(&[("new.png", "p"), ("old.png", "p")]);
    make_old(&device.at("old.png"), 0);
    let (remote, never) = (Remote::new(FakeServer::default()), || false);
    let (hooks, root) = (hooks(&never), fs::metadata(&device.places.folder).unwrap());
    let record = Record::new(String::new(), &device.places.folder);
    let mut full = Refused::default();
    let mut round =
        Round::new(&device.places, &remote, &mut full, "競合", "daily", NOW, &hooks, root, record);
    assert!(round.look().is_ok());
    for (path, trusts) in [("new.png", false), ("old.png", true)] {
        let Ok(Some(mut seen)) = round.read_unchanged(&round.scan.files[path]) else { panic!("{path}") };
        assert_eq!(seen.stamp.is_some(), trusts, "{path}");
        // 様子が同じで、中身だけが違う
        seen.body = b"q".to_vec();
        assert_eq!(round.is_still(&round.scan.files[path], &seen).unwrap(), trusts, "{path}");
    }
}

/// 別のディスクへ写す間の変更も、消さない。リンクは、いつも写してから消す。
#[cfg(unix)]
#[test]
fn a_change_while_copying_to_removed_is_kept() {
    let (server, a, b) = pair(&[("real.md", "one"), ("link.md", "one")]);
    b.delete("link.md");
    std::os::unix::fs::symlink("real.md", b.at("link.md")).unwrap();
    a.delete("link.md");
    a.sync_all(&server);
    let file = b.at("real.md");
    gap::set(Some(Box::new(move || fs::write(&file, "two").unwrap())));
    let report = b.sync(&server);
    gap::set(None);
    assert!(report.work_left && report.removed.is_empty());
    assert_eq!((b.read("link.md"), b.removed().len()), (Some("two".into()), 0));
}

/// 置き換える直前に控えを消されたら、置き換えない。手元の内容の、最後の 1 つになっている。
#[test]
fn a_copy_that_is_gone_stops_the_replacement() {
    for text in ["", "copy"] {
        let (server, a, b) = pair(&[("a.md", "one")]);
        a.write("a.md", "from a");
        a.sync_all(&server);
        b.write("a.md", "from b");
        let copy = b.at(COPY);
        gap::set(Some(Box::new(move || match text {
            "" => fs::remove_file(&copy).unwrap(),
            text => fs::write(&copy, text).unwrap(),
        })));
        let report = b.sync(&server);
        gap::set(None);
        assert_eq!((report.work_left, b.read("a.md")), (true, Some("from b".into())));
        b.sync_all(&server);
        assert!(b.files().values().any(|text| text == "from b"));
        assert_eq!(b.read("a.md"), Some("from a".into()));
    }
}

/// 画面は、消えたと気づく前に、同期が外すと知っていなければならない。
#[test]
fn says_what_it_removes_before_it_does() {
    let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
    a.delete("a.md");
    a.sync_all(&server);
    let told = Mutex::new(Vec::new());
    let removing = |file: &Path| {
        let is_locked = is_writing();
        told.lock().unwrap().push((file.to_owned(), file.exists(), is_locked));
    };
    let hooks = Hooks { removing: &removing, ..hooks(&|| false) };
    let report =
        sync(&b.places, &Remote::new(server), &mut Refused::default(), "競合", "daily", None, NOW, &hooks);
    assert_eq!(*told.lock().unwrap(), [(b.at("a.md"), true, true)]);
    assert_eq!(report.removed, [b.at("a.md")]);
    assert!(!b.at("a.md").exists());
}

/// 書き方だけが変わった名前は、ディスクの上の、今の名前まで伝える。
#[test]
fn says_which_name_it_changed_and_what_it_wrote() {
    let (server, a, b) = pair(&[("a.md", "a"), ("b.md", "b")]);
    fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
    a.write("b.md", "b2");
    a.sync_all(&server);
    let told = Mutex::new(Vec::new());
    let renamed = |old: &Path, new: &Path| told.lock().unwrap().push((old.to_owned(), new.to_owned()));
    let wrote = Mutex::new(Vec::new());
    let written = |files: &[PathBuf]| wrote.lock().unwrap().extend_from_slice(files);
    let hooks = Hooks { renamed: &renamed, written: &written, ..hooks(&|| false) };
    let report =
        sync(&b.places, &Remote::new(server), &mut Refused::default(), "競合", "daily", None, NOW, &hooks);
    assert_eq!(*told.lock().unwrap(), [(b.at("a.md"), b.at("A.md"))]);
    assert_eq!(b.files(), map(&[("A.md", "a"), ("b.md", "b2")]));
    assert!(report.written.contains(&b.at("b.md")), "{:?}", report.written);
    assert_eq!(*wrote.lock().unwrap(), report.written);
}

/// 前のフォルダから送った削除が、つなぎ直した後に届いても、新しいフォルダのメモは消えない。
#[test]
fn a_new_folder_is_safe_from_requests_of_the_old_one() {
    let (server, a, _) = pair(&[("a.md", "a")]);
    a.delete("a.md");
    let hold = server.clone();
    a.run(just_before(&server, Method::Delete, "a.md", move || hold.hold_next(1, 0)), None);
    assert_eq!(server.body("a.md").as_deref(), Some(&b"a"[..]), "まだ届いていない");

    let new = Device::with(&[("a.md", "a"), ("c.md", "c")]);
    let places = Places { folder: new.places.folder.clone(), record: a.places.record.clone(), ..new.places };
    let new = Device { places, ..new };
    assert_eq!(new.sync(&server).stopped, Some(Stopped::FolderChanged));
    start_over(&new.places.record, &new.places.folder, SystemTime::now()).unwrap();
    new.sync_all(&server);
    assert_eq!(new.files(), map(&[("a.md", "a"), ("c.md", "c")]));
    server.deliver_late();
    assert!(server.body("a.md").is_none());
    new.sync_all(&server);
    assert_eq!(new.files(), map(&[("a.md", "a"), ("c.md", "c")]));
    assert_eq!(server.body("a.md").as_deref(), Some(&b"a"[..]));
}
