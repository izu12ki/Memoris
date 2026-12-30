//! 2 台で書き換えたメモを、控えを作らずにまとめる。
use super::*;
use std::cell::Cell;

const DAILY: &str = "daily/2026-12-28.md";
const NO_COPIES: [PathBuf; 0] = [];

fn device() -> Device {
    Device::new()
}

/// 控えを作らずに、すべて同期する。
fn sync_quietly(server: &FakeServer, devices: &[&Device]) {
    for device in devices {
        assert_eq!(device.sync_all(server).conflicts, NO_COPIES);
    }
}

/// どの端末にもサーバーにも、`files` だけがある。
fn assert_all(server: &FakeServer, devices: &[&Device], files: &[(&str, &str)]) {
    for device in devices {
        assert_eq!(device.files(), map(files));
    }
    assert_eq!(live(server), map(files));
}

/// 2 台が同じメモの別の行を直し、a が先に送ったところ。
fn edited_apart() -> (FakeServer, Device, Device) {
    let (server, a, b) = pair(&[("a.md", "a\nb\nc\n"), ("b.md", "b")]);
    a.edit("a.md", "A\nb\nc\n");
    a.edit("b.md", "from a");
    a.sync_all(&server);
    b.edit("a.md", "a\nb\nC\n");
    (server, a, b)
}

const TOGETHER: [(&str, &str); 2] = [("a.md", "A\nb\nC\n"), ("b.md", "from a")];

#[test]
fn edits_of_different_lines_become_one_note() {
    let (server, a, b) = edited_apart();
    let (copied, wrote) = (Cell::new(0), RefCell::new(Vec::new()));
    let hooks = Hooks {
        copied: &|_| copied.set(copied.get() + 1),
        written: &|files| wrote.borrow_mut().extend_from_slice(files),
        ..hooks(&|| false)
    };
    let remote = Remote::new(server.clone());
    let report = sync(&b.places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks);
    // 画面は `written` を見て、開いているメモを読み直す
    assert_eq!((report.conflicts, copied.get()), (vec![], 0));
    assert_eq!((&report.written, report.written.len()), (&*wrote.borrow(), 2));
    assert!(report.written.contains(&b.at("a.md")));
    assert_eq!((report.stopped, report.work_left), (None, false));
    sync_quietly(&server, &[&a]);
    assert_all(&server, &[&a, &b], &TOGETHER);
    let seq = last_seq(&server);
    sync_quietly(&server, &[&b, &a, &b]);
    assert_eq!(last_seq(&server), seq);
}

/// 手元の変更がすべてサーバーの中身に入っているなら、受け取るだけ。
#[test]
fn an_edit_the_server_already_has_is_not_sent() {
    let (server, a, b) = pair(&[("a.md", "a\nb\n")]);
    a.edit("a.md", "A\nb\nc\n");
    a.sync_all(&server);
    b.edit("a.md", "A\nb\n");
    let seq = last_seq(&server);
    sync_quietly(&server, &[&b, &a]);
    assert_all(&server, &[&a, &b], &[("a.md", "A\nb\nc\n")]);
    assert_eq!(last_seq(&server), seq);
}

#[test]
fn two_new_daily_notes_become_one() {
    let (server, a, b) = (FakeServer::default(), device(), device());
    a.edit(DAILY, "# 2026-12-28\n\n- A");
    b.edit(DAILY, "# 2026-12-28\n\n- B");
    sync_quietly(&server, &[&a, &b, &a]);
    assert_all(&server, &[&a, &b], &[(DAILY, "# 2026-12-28\n\n- A\n- B")]);
    // デイリーノートのフォルダの外では、推し量らない
    let (server, a, b) = (FakeServer::default(), device(), device());
    a.edit("2026-12-28.md", "# 2026-12-28\n\n- A");
    b.edit("2026-12-28.md", "# 2026-12-28\n\n- B");
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).conflicts.len(), 1);
}

#[test]
fn three_devices_add_to_the_same_note() {
    let (server, a, b) = pair(&[("a.md", "# a\n0\n")]);
    let c = device();
    let all = [&a, &b, &c];
    c.sync_all(&server);
    for (device, line) in all.into_iter().zip(["1", "2", "3"]) {
        device.edit("a.md", &format!("# a\n0\n{line}\n"));
    }
    sync_quietly(&server, &all);
    sync_quietly(&server, &all);
    assert_all(&server, &all, &[("a.md", "# a\n0\n1\n2\n3\n")]);
    let seq = last_seq(&server);
    sync_quietly(&server, &all);
    assert_all(&server, &all, &[("a.md", "# a\n0\n1\n2\n3\n")]);
    assert_eq!(last_seq(&server), seq);
}

#[test]
fn edits_of_the_same_line_still_keep_both() {
    let (server, a, b) = pair(&[("a.md", "one\n")]);
    a.edit("a.md", "from a\n");
    b.edit("a.md", "from b\n");
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).conflicts, [b.at(COPY)]);
    a.sync_all(&server);
    assert_all(&server, &[&a, &b], &[("a.md", "from a\n"), (COPY, "from b\n")]);
}

/// ほかのアプリは、前の中身を取っておかない。画像は、取ってあってもまとめない。
#[test]
fn an_edit_by_another_app_still_keeps_both() {
    let (server, a, b) = pair(&[("a.md", "a\nb\nc\n"), ("p.png", "p\nq\nr\n")]);
    a.edit("a.md", "A\nb\nc\n");
    b.write("a.md", "a\nb\nC\n");
    a.edit("p.png", "P\nq\nr\n");
    b.edit("p.png", "p\nq\nR\n");
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).conflicts.len(), 2);
    assert_eq!((b.read("a.md"), b.read(COPY)), (a.read("a.md"), Some("a\nb\nC\n".into())));
}

/// 記録があるなら、元の中身を推し量らない。記録がなくても、前に同期した行を 2 回入れない。
#[test]
fn a_daily_note_edited_by_another_app_is_not_doubled() {
    let start = "# 2026-12-28\n\nA\nB\nC\n";
    for has_record in [true, false] {
        let (server, a, b) = pair(&[(DAILY, start)]);
        a.edit(DAILY, &format!("{start}E\n"));
        a.sync_all(&server);
        b.write(DAILY, "# 2026-12-28\n\nA\nX\nC\n");
        b.settle(DAILY);
        if !has_record {
            fs::remove_file(&b.places.record).unwrap();
        }
        assert_eq!(b.sync_all(&server).conflicts.len(), 1, "{has_record}");
        a.sync_all(&server);
        assert_eq!(a.files(), b.files());
        for text in a.files().values() {
            let lines: Vec<_> = text.lines().filter(|line| !line.is_empty()).collect();
            assert_eq!(lines.len(), lines.iter().collect::<BTreeSet<_>>().len(), "{text:?}");
        }
        assert!(["E", "X"].iter().all(|line| a.files().values().any(|text| text.contains(line))));
    }
}

#[test]
fn a_kill_around_the_merge_loses_nothing() {
    let finish = |server: &FakeServer, a: &Device, b: &Device, what: &str| {
        // 起動し直した後に保存しても、続きから進む
        sync_quietly(server, &[b, a, b]);
        assert_eq!((a.files(), b.files()), (map(&TOGETHER), map(&TOGETHER)), "{what}");
        assert_eq!(b.record().doubts, BTreeMap::new(), "{what}");
    };
    // 記録を保存する前
    let (server, a, b) = edited_apart();
    kill_while_writing(&server, &b, 0);
    assert_eq!((b.read("a.md"), &b.record().doubts["a.md"].merging), (Some("a\nb\nC\n".into()), &None));
    finish(&server, &a, &b, "保存の前");

    // 保存した後、手元に書く前
    let (server, a, b) = edited_apart();
    gap::set(Some(Box::new(|| std::panic::resume_unwind(Box::new("killed")))));
    assert!(b.run_until_killed(server.clone(), &|| false));
    gap::set(None);
    assert_eq!(b.read("a.md"), Some("a\nb\nC\n".into()));
    assert!(b.record().doubts["a.md"].merging.is_some());
    finish(&server, &a, &b, "書く前");

    // 手元に書いた後、記録を合わせて保存する前
    let (server, a, b) = edited_apart();
    kill_while_writing(&server, &b, 1);
    assert_eq!(b.read("a.md"), Some("A\nb\nC\n".into()));
    assert!(b.record().doubts["a.md"].merging.is_some());
    finish(&server, &a, &b, "書いた後");

    // 送る前と、送った後。答えだけがなくなることもある
    for arrives in [false, true] {
        for kill in [false, true] {
            let (server, a, b) = edited_apart();
            lose(&server, &b, Method::Put, arrives, kill);
            assert_eq!(b.read("a.md"), Some("A\nb\nC\n".into()));
            finish(&server, &a, &b, &format!("送る {arrives} {kill}"));
        }
    }
}

/// 書いた後で終わり、次に起動するまでに、サーバーの中身がさらに変わった。
#[test]
fn a_killed_merge_is_merged_again_with_a_newer_edit() {
    let (server, a, b) = edited_apart();
    kill_while_writing(&server, &b, 1);
    a.edit("a.md", "A\na2\nb\nc\n");
    a.sync_all(&server);
    sync_quietly(&server, &[&b, &a]);
    assert_eq!((a.files(), b.read("a.md")), (b.files(), Some("A\na2\nb\nC\n".into())));
}

/// 書いた後で終わり、続きを書いた。どこまで書いたかは分からないので、控えに残す。
#[test]
fn text_typed_after_a_killed_merge_is_kept() {
    // 半分より多くの行が残るので、別のメモとはみなされない
    let (server, a, b) = pair(&[("a.md", "a\nb\nc\nd\ne\n"), ("b.md", "b")]);
    a.edit("a.md", "A\nb\nc\nd\ne\n");
    a.edit("b.md", "from a");
    a.sync_all(&server);
    b.edit("a.md", "a\nb\nC\nd\ne\n");
    kill_while_writing(&server, &b, 1);
    let typed = "A\nb\nC\nd\ne\nmore\n";
    b.edit("a.md", typed);
    assert_eq!(b.sync_all(&server).conflicts.len(), 1);
    a.sync_all(&server);
    assert_eq!((a.files(), a.read(COPY)), (b.files(), Some(typed.into())));
}

#[test]
fn an_edit_during_the_merge_waits_for_the_next_round() {
    let (server, a, b) = edited_apart();
    let (file, bases) = (b.at("a.md"), b.places.bases.clone());
    let mut is_first = true;
    gap::set(Some(Box::new(move || {
        if std::mem::take(&mut is_first) {
            Bases::new(bases.clone()).keep(&fs::read(&file).unwrap()).unwrap();
            fs::write(&file, "a\nb\nC\nD\n").unwrap();
        }
    })));
    let report = b.sync(&server);
    gap::set(None);
    b.settle("a.md");
    assert_eq!((report.stopped, report.work_left, report.conflicts), (None, true, vec![]));
    assert_eq!(b.read("a.md"), Some("a\nb\nC\nD\n".into()));
    assert!(b.record().doubts.is_empty());
    sync_quietly(&server, &[&b, &a]);
    assert_all(&server, &[&a, &b], &[("a.md", "A\nb\nC\nD\n"), ("b.md", "from a")]);
}

/// 送った答えがないまま手元で戻したなら、記録の中身が本当の元とは限らない。
#[test]
fn an_uncertain_upload_keeps_both() {
    // 半分より多くの行が残るので、別のメモとはみなされない
    let (server, a, b) = pair(&[("a.md", "X\nb\nc\nd\ne\n")]);
    a.edit("a.md", "b\nc\nd\ne\n");
    lose(&server, &a, Method::Put, true, true);
    a.edit("a.md", "X\nb\nc\nd\ne\n");
    b.sync_all(&server);
    b.edit("a.md", "b\nC\nd\ne\n");
    b.sync_all(&server);
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(a.files(), b.files());
    assert!(a.files().values().any(|text| text.contains('X')), "{:?}", a.files());
    assert!(a.files().values().any(|text| text.contains('C')), "{:?}", a.files());
}

#[test]
fn a_stale_upload_is_merged_again() {
    let (server, a, b) = pair(&[("a.md", "a\nb\nc\nd\ne\nf\ng\n")]);
    let c = device();
    c.sync_all(&server);
    a.edit("a.md", "A\nb\nc\nd\ne\nf\ng\n");
    b.edit("a.md", "a\nb\nC\nd\ne\nf\ng\n");
    c.edit("a.md", "a\nb\nc\nd\nE\nf\ng\n");
    a.sync_all(&server);
    // b が送る直前に、c のまとめたものが届く
    let (other, row) = (server.clone(), last_seq(&server));
    let act = move || drop(put(&other, "a.md", row, "A\nb\nc\nd\nE\nf\ng\n"));
    let report = b.run(just_before(&server, Method::Put, "a.md", act), None);
    assert_eq!((report.stopped, report.conflicts), (None, vec![]));
    sync_quietly(&server, &[&c, &a, &b]);
    assert_all(&server, &[&a, &b, &c], &[("a.md", "A\nb\nC\nd\nE\nf\ng\n")]);
}

/// 断られる前に 1 度届いていて、その続きをほかの端末が書いたのかもしれない。記録の中身を元にすると、
/// 続きで戻した行が消えることがある。
#[test]
fn an_upload_that_may_have_arrived_before_it_was_refused_keeps_both() {
    let (server, a, b) = pair(&[("a.md", "X\nb\nc\n")]);
    b.edit("a.md", "b\nc\n");
    let (other, row) = (server.clone(), last_seq(&server));
    let act = move || {
        // 通信のやり直しで、b の送ったものが先に 1 度届き、ほかの端末が X を戻した
        let arrived = put(&other, "a.md", row, "b\nc\n");
        put(&other, "a.md", arrived.seq, "X\nb\nc\nd\n");
    };
    b.run(just_before(&server, Method::Put, "a.md", act), None);
    a.sync_all(&server);
    assert_eq!((b.read("a.md"), b.read(COPY)), (Some("X\nb\nc\nd\n".into()), Some("b\nc\n".into())));
    assert_eq!(a.files(), b.files());
}

#[test]
fn bases_are_removed_once_sent() {
    let (server, a, b) = edited_apart();
    b.age_bases();
    // まとめて書いた後、送る前につながらなくなる。サーバーの中身だけが、次の元になる
    lose(&server, &b, Method::Put, false, false);
    assert_eq!(b.bases(), ["A\nb\nc\n".to_owned()].into());
    b.age_bases();
    server.fail_next(1000);
    b.sync(&server);
    server.fail_next(0);
    assert_eq!(b.bases(), ["A\nb\nc\n".to_owned()].into());
    sync_quietly(&server, &[&b, &a]);
    b.age_bases();
    a.age_bases();
    sync_quietly(&server, &[&b, &a]);
    assert_eq!((a.bases(), b.bases()), (BTreeSet::new(), BTreeSet::new()));
}

/// 答えの届いていない中身は、サーバーにあると分かれば、次の元になる。
#[test]
fn the_text_of_an_unanswered_upload_stays() {
    let (server, a, b) = pair(&[("a.md", "a\nb\nc\n")]);
    b.edit("a.md", "a\nb\nC\n");
    lose(&server, &b, Method::Put, true, false);
    a.sync_all(&server);
    a.edit("a.md", "A\nb\nC\n");
    a.sync_all(&server);
    b.edit("a.md", "a\nb\nC\nd\n");
    b.age_bases();
    server.fail_next(1000);
    b.sync(&server);
    server.fail_next(0);
    assert_eq!(b.bases(), ["a\nb\nc\n", "a\nb\nC\n"].map(String::from).into());
}

/// 別のサーバーの中身は、元にならない。
#[test]
fn another_server_clears_the_bases() {
    let (_, _, b) = edited_apart();
    assert_eq!(b.bases().len(), 1);
    b.sync_all(&FakeServer::default());
    assert_eq!(b.bases(), BTreeSet::new());
}

#[test]
fn too_large_to_merge_keeps_both() {
    let half = |letter: &str| letter.repeat(MAX_NOTE_BYTES as usize / 2);
    let (server, a, b) = pair(&[("a.md", "# a\n0\n")]);
    a.edit("a.md", &format!("# a\n0\n{}\n", half("a")));
    b.edit("a.md", &format!("# a\n0\n{}\n", half("b")));
    a.sync_all(&server);
    assert_eq!(b.sync_all(&server).conflicts, [b.at(COPY)]);
    assert_eq!(b.read("a.md"), a.read("a.md"));
}

/// いっぱいで断られたら、まとめたものを手元に残し、空きができてから送る。
#[test]
fn a_merged_note_waits_for_room() {
    let (server, a, b) = pair(&[("a.md", "# a\n0\n")]);
    a.edit("a.md", "# a\n0\n1\n");
    a.sync_all(&server);
    b.edit("a.md", "# a\n0\n2\n");
    server.leave_room(Some(0));
    for _ in 0..2 {
        let report = b.sync(&server);
        assert_eq!((report.stopped, report.conflicts), (Some(Stopped::Full), vec![]));
        assert_eq!(b.files(), map(&[("a.md", "# a\n0\n1\n2\n")]));
        assert_eq!(server.body("a.md"), Some(b"# a\n0\n1\n".to_vec()));
    }
    server.leave_room(None);
    sync_quietly(&server, &[&b, &a]);
    assert_all(&server, &[&a, &b], &[("a.md", "# a\n0\n1\n2\n")]);
}

/// 途中で終わると中身がなくなる書き方しかできないなら、先に控えを作る。
#[cfg(unix)]
#[test]
fn a_note_that_cannot_be_replaced_at_once_gets_a_copy() {
    let (server, _a, b) = edited_apart();
    fs::hard_link(b.at("a.md"), b.dir.path().join("other")).unwrap();
    assert_eq!(b.sync_all(&server).conflicts, [b.at(COPY)]);
    assert_eq!((b.read("a.md"), b.read(COPY)), (Some("A\nb\nc\n".into()), Some("a\nb\nC\n".into())));
    assert_eq!(fs::read_to_string(b.dir.path().join("other")).unwrap(), "A\nb\nc\n");
}

/// 隣に書けても、名前を変えられなくなることがある。直接書く前に、控えを作る。
#[cfg(target_os = "macos")]
#[test]
fn a_note_that_can_no_longer_be_replaced_gets_a_copy() {
    let (server, _a, b) = edited_apart();
    let (note, mut is_first) = (b.at("a.md"), true);
    let chmod = |rules: &[&str], at: &Path| {
        assert!(std::process::Command::new("chmod").args(rules).arg(at).status().unwrap().success());
    };
    gap::set(Some(Box::new(move || {
        if std::mem::take(&mut is_first) {
            chmod(&["+a", "everyone deny delete"], &note);
        }
    })));
    let report = b.sync(&server);
    gap::set(None);
    chmod(&["-N"], &b.at("a.md"));
    assert_eq!((report.stopped, report.conflicts), (None, vec![b.at(COPY)]));
    assert_eq!((b.read("a.md"), b.read(COPY)), (Some("A\nb\nc\n".into()), Some("a\nb\nC\n".into())));
    assert_eq!(b.record().doubts, BTreeMap::new());
}

/// 読み取り専用の間は、何も書き換えずに止まる。許可を戻すと、Unix では様子が変わるので、
/// 今までどおり、人が変えたものとみなして控えにする。Windows では変わらないので、1 つにまとまる。
#[test]
fn a_read_only_note_is_not_merged() {
    let (server, a, b) = edited_apart();
    set_readonly(&b.at("a.md"), true);
    for _ in 0..2 {
        let report = b.sync(&server);
        assert!(matches!(report.stopped, Some(Stopped::Disk(_))));
        assert_eq!((report.conflicts, b.read("a.md")), (vec![], Some("a\nb\nC\n".into())));
    }
    set_readonly(&b.at("a.md"), false);
    b.sync_all(&server);
    let (note, copy) = if cfg!(windows) { ("A\nb\nC\n", None) } else { ("A\nb\nc\n", Some("a\nb\nC\n")) };
    a.sync_all(&server);
    for device in [&a, &b] {
        assert_eq!((device.read("a.md"), device.read(COPY)), (Some(note.into()), copy.map(String::from)));
    }
}

/// ほかの名前から移してきた文章はまとめない。まとめると、それが届く前に、前の名前がサーバーから消える。
/// `renames.txt` に行がなくても、前の名前にあった文章だと分かる。
#[test]
fn a_moved_text_is_not_merged_and_reaches_the_server_before_its_old_name_goes() {
    for (is_titled, is_full) in [(false, false), (false, true), (true, false), (true, true)] {
        let what = format!("{is_titled} {is_full}");
        let (server, a, b) = pair(&[("a.md", "x\n"), ("b.md", "x\ny\n"), ("c.md", "c")]);
        a.edit("a.md", "a\nx\n");
        a.sync_all(&server);
        Bases::new(b.places.bases.clone()).keep(b"x\n").unwrap();
        // 題名と一緒に続きも直すと、いっぱいのときは、前からの動きで、控えより先に前の名前が消える
        let moved = if is_titled && !is_full { "x\ny\nz\n" } else { "x\ny\n" };
        if is_titled {
            b.delete("a.md");
            b.retitle("b.md", "a.md", moved);
        } else {
            b.write("a.md", moved);
            b.delete("b.md");
        }
        for _ in 0..2 {
            if is_full {
                server.leave_room(Some(0));
                assert_eq!(b.sync(&server).stopped, Some(Stopped::Full), "{what}");
            } else {
                // 変更は受け取れても、送るものは届かない
                lose(&server, &b, Method::Put, false, false);
            }
            assert_eq!(server.body("b.md"), Some(b"x\ny\n".to_vec()), "{what}");
            assert_eq!((b.read("a.md"), b.read(COPY)), (Some("a\nx\n".into()), Some(moved.into())), "{what}");
        }
        server.leave_room(None);
        for device in [&b, &a, &b] {
            device.sync_all(&server);
        }
        assert_all(&server, &[&a, &b], &[("a.md", "a\nx\n"), (COPY, moved), ("c.md", "c")]);
    }
}

/// 名前を変えて空いた名前に書いた別のメモに、初めのメモの変更を混ぜない。
#[test]
fn a_new_note_at_an_old_name_is_not_merged() {
    let (server, a, b) = pair(&[("a.md", "x\n")]);
    b.edit("a.md", "x\nfrom b\n");
    b.sync_all(&server);
    Bases::new(a.places.bases.clone()).keep(b"x\n").unwrap();
    a.retitle("a.md", "new.md", "x\n");
    a.write("a.md", "other\n");
    assert_eq!(a.sync(&server).conflicts, [a.at(COPY)]);
    assert_eq!((a.read("a.md"), a.read(COPY)), (Some("x\nfrom b\n".into()), Some("other\n".into())));
}

/// 同じ名前を使い直した別のメモには、書き足した行を混ぜない。どちらのメモにも、Memoris が付ける題名の行があってもよい。
#[test]
fn an_edit_does_not_go_into_another_note_with_the_same_name() {
    const NAME: &str = "無題 1.md";
    for head in ["", "# 無題 1\n\n"] {
        let text = |body: &str| format!("{head}{body}");
        // b が題名を直して、空いた名前に別のメモを書いた。a はそれを知らずに書き足した
        let (server, a, b) = pair(&[(NAME, &text("milk\n"))]);
        b.retitle(NAME, "買い物.md", "# 買い物\n\nmilk\n");
        b.write(NAME, &text("secret letter\n"));
        b.sync_all(&server);
        a.edit(NAME, &text("milk\neggs\n"));
        assert_eq!(a.sync_all(&server).conflicts.len(), 1, "{head:?}");
        b.sync_all(&server);
        assert_eq!((a.files(), a.read(NAME)), (b.files(), Some(text("secret letter\n"))));
        assert!(a.files().values().any(|now| *now == text("milk\neggs\n")), "{:?}", a.files());

        // 別のメモを作ったのが、先に送ったほうでも、後から送るほうでも同じ
        for is_first in [true, false] {
            let (server, a, b) = pair(&[(NAME, &text("x1\nx2\n"))]);
            let make_other = |device: &Device| {
                Bases::new(device.places.bases.clone()).keep(text("x1\nx2\n").as_bytes()).unwrap();
                device.delete(NAME);
                device.write(NAME, &text("other\n"));
                device.settle(NAME);
            };
            let add = |device: &Device| device.edit(NAME, &text("x1\nx2\nmine\n"));
            if is_first {
                make_other(&b)
            } else {
                add(&b)
            }
            b.sync_all(&server);
            if is_first {
                add(&a)
            } else {
                make_other(&a)
            }
            assert_eq!(a.sync_all(&server).conflicts.len(), 1, "{head:?} {is_first}");
            b.sync_all(&server);
            assert_eq!(a.files(), b.files());
            let texts: BTreeSet<String> = a.files().into_values().collect();
            assert_eq!(texts, [text("other\n"), text("x1\nx2\nmine\n")].into(), "{head:?} {is_first}");
        }
    }
}

/// 新しい `無題 1` は、題名だけか空のうちに同期されることが多い。その後で名前を使い直しても、混ぜない。
#[test]
fn an_edit_does_not_go_into_another_note_started_from_an_empty_one() {
    const NAME: &str = "無題 1.md";
    for start in ["# 無題 1\n\n", "# 無題 1", ""] {
        let (server, a, b) = pair(&[(NAME, start)]);
        Bases::new(b.places.bases.clone()).keep(start.as_bytes()).unwrap();
        b.retitle(NAME, "買い物.md", "# 買い物\n\nmilk\n");
        b.write(NAME, "# 無題 1\n\nsecret letter\n");
        b.sync_all(&server);
        a.edit(NAME, "# 無題 1\n\neggs\n");
        assert_eq!(a.sync_all(&server).conflicts.len(), 1, "{start:?}");
        b.sync_all(&server);
        assert_eq!(a.files(), b.files());
        let texts: BTreeSet<String> = a.files().into_values().collect();
        let apart = ["# 買い物\n\nmilk\n", "# 無題 1\n\nsecret letter\n", "# 無題 1\n\neggs\n"];
        assert_eq!(texts, apart.map(String::from).into(), "{start:?}");
    }
}

/// デイリーノートの名前は、別のメモに使わない。1 行しかなくて、それを直しても、まとめる。
#[test]
fn a_daily_note_with_one_item_is_merged() {
    let (server, a, b) = pair(&[(DAILY, "# 2026-12-28\n\n- [ ] A\n")]);
    a.edit(DAILY, "# 2026-12-28\n\n- [x] A\n");
    b.edit(DAILY, "# 2026-12-28\n\n- [ ] A\n- B\n");
    sync_quietly(&server, &[&a, &b, &a]);
    assert_all(&server, &[&a, &b], &[(DAILY, "# 2026-12-28\n\n- [x] A\n- B\n")]);
}

/// 開いただけのデイリーノートと違っても、別々の行なら、控えは要らない。
#[test]
fn a_daily_note_changed_elsewhere_is_merged() {
    for (text, together) in
        [("# 2026-12-28\n", "# 2026-12-28\n予定"), ("# 2026-12-28\n\n書いた", "# 2026-12-28\n\n予定\n書いた")]
    {
        let (server, a, b) = (FakeServer::default(), device(), device());
        a.write(DAILY, "# 2026-12-28\n\n予定");
        b.write(DAILY, text);
        b.settle(DAILY);
        sync_quietly(&server, &[&a, &b, &a]);
        assert_all(&server, &[&a, &b], &[(DAILY, together)]);
    }
}

const ITEMS: &str = "# 2026-12-28\n\n- one\n- two\n- three\n- four\n";

/// a が「- phone」を足して送り、b では、ほかのアプリが `path` を `written` まで書いた。
fn half_written(path: &'static str, written: &str) -> (FakeServer, Device, Device) {
    let (server, a, b) = pair(&[(path, ITEMS)]);
    a.edit(path, &format!("{ITEMS}- phone\n"));
    a.sync_all(&server);
    Bases::new(b.places.bases.clone()).keep(ITEMS.as_bytes()).unwrap();
    b.write(path, written);
    (server, a, b)
}

/// 書いている途中のものとまとめると、残りの行を消したことになる。書き終わるまで、触らずに待つ。
#[test]
fn a_file_being_written_is_merged_after_it_is_finished() {
    let to_two = "# 2026-12-28\n\n- one\n- two\n";
    for (path, written) in [(DAILY, to_two), ("a.md", to_two), (DAILY, ""), ("a.md", "# 2026-12-28\n\n- o")] {
        let (server, a, b) = half_written(path, written);
        let seq = last_seq(&server);
        for _ in 0..3 {
            let asked = Arc::new(AtomicUsize::new(0));
            let count = asked.clone();
            let before = move |_: &Request| {
                count.fetch_add(1, Ordering::Relaxed);
                None
            };
            let report = b.run(Meddler { server: server.clone(), before }, None);
            assert_eq!((report.stopped, report.work_left, report.conflicts), (None, true, vec![]));
            assert_eq!((b.read(path).as_deref(), last_seq(&server)), (Some(written), seq), "触らない");
            assert_eq!((b.record().doubts, b.files().len()), (BTreeMap::new(), 1));
            // 次の回まで待つ。この回の中では、試し続けない
            let asked = asked.load(Ordering::Relaxed);
            assert!(asked <= 4, "{asked}");
        }
        b.write(path, &format!("{ITEMS}- more\n"));
        b.settle(path);
        sync_quietly(&server, &[&b, &a, &b]);
        assert_all(&server, &[&a, &b], &[(path, &format!("{ITEMS}- phone\n- more\n"))]);
    }
}

/// 長く変わっていなくても、空か、行の途中で切れていれば、控えに残す。
#[test]
fn a_settled_file_that_is_empty_or_cut_in_a_line_is_kept_as_a_copy() {
    let in_last = &ITEMS[..ITEMS.len() - 2];
    for path in [DAILY, "a.md"] {
        for written in ["", "\n", "\u{feff}", "# 2026-12-28\n\n- one\n- t", in_last] {
            let (server, a, b) = half_written(path, written);
            b.settle(path);
            let [copy] = &b.sync_all(&server).conflicts[..] else { panic!("{written:?}") };
            assert_eq!(fs::read_to_string(copy).unwrap(), written);
            a.sync_all(&server);
            assert_eq!((a.files(), a.read(path)), (b.files(), Some(format!("{ITEMS}- phone\n"))));
        }
    }
}

/// 終わりの行がまるごとないだけなら、消したのと同じ。片方だけが変わったときも、そのまま送っている。
#[test]
fn whole_lines_missing_at_the_end_are_deleted() {
    for path in [DAILY, "a.md"] {
        let (server, a, b) = half_written(path, "# 2026-12-28\n\n- one\n- two\n");
        b.settle(path);
        sync_quietly(&server, &[&b, &a]);
        assert_all(&server, &[&a, &b], &[(path, "# 2026-12-28\n\n- one\n- two\n- phone\n")]);
    }
    // 終わりに改行がなくても同じ
    let (server, a, b) = pair(&[("a.md", "- one\n- two\n- three")]);
    a.edit("a.md", "- zero\n- one\n- two\n- three");
    b.edit("a.md", "- one\n- two");
    sync_quietly(&server, &[&a, &b, &a]);
    assert_all(&server, &[&a, &b], &[("a.md", "- zero\n- one\n- two")]);
}

/// 画面が保存したものは、丸ごと置き換えてある。変わったばかりでも、行の途中で終わっていても、その回でまとめる。
#[test]
fn a_note_the_screen_has_just_saved_is_merged_at_once() {
    let text = "# 2026-12-28\n\n- one\n- two\n- three\n- fo";
    for is_saved in [true, false] {
        let (server, a, b) = pair(&[("a.md", ITEMS)]);
        a.edit("a.md", &ITEMS.replace("one", "1"));
        a.sync_all(&server);
        Bases::new(b.places.bases.clone()).keep(ITEMS.as_bytes()).unwrap();
        b.write("a.md", text);
        // まとめたものの日時は、手元の時計が進んでいても、未来にしない
        date(&b.at("a.md"), SystemTime::now() + Duration::from_secs(30));
        let is_ours = |path: &str, body: &[u8]| is_saved && path == "a.md" && body == text.as_bytes();
        let hooks = Hooks { is_saved: &is_ours, ..hooks(&|| false) };
        let remote = Remote::new(server.clone());
        let report = sync(&b.places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks);
        assert_eq!((report.stopped, report.work_left, report.conflicts), (None, !is_saved, vec![]));
        if is_saved {
            a.sync_all(&server);
            assert_all(&server, &[&a, &b], &[("a.md", &text.replace("one", "1"))]);
            assert!(fs::metadata(b.at("a.md")).unwrap().modified().unwrap() <= SystemTime::now());
        }
    }
}

/// ずっと先の日時のファイルは、書き終わったと分かる時が来ない。待ち続けず、控えに残す。
#[test]
fn a_file_dated_far_in_the_future_does_not_wait() {
    let (server, _a, b) = half_written("a.md", &ITEMS.replace("one", "1"));
    date(&b.at("a.md"), SystemTime::now() + Duration::from_secs(3600));
    assert_eq!(b.sync_all(&server).conflicts, [b.at(COPY)]);
    assert_eq!(b.read(COPY), Some(ITEMS.replace("one", "1")));
}

/// 空のものは、画面が保存した中身と同じでも、まとめない。
#[test]
fn an_empty_note_is_never_taken_as_just_saved() {
    for path in [DAILY, "a.md"] {
        for written in ["", "\n \n", "\u{feff}"] {
            for settled in [false, true] {
                let (server, _a, b) = half_written(path, written);
                if settled {
                    b.settle(path);
                }
                let hooks = Hooks { is_saved: &|_, _| true, ..hooks(&|| false) };
                let remote = Remote::new(server.clone());
                let report =
                    sync(&b.places, &remote, &mut Refused::default(), "競合", "daily", None, NOW, &hooks);
                let copies = usize::from(settled);
                assert_eq!((report.work_left, report.conflicts.len()), (!settled, copies), "{written:?}");
                assert_eq!(server.body(path), Some(format!("{ITEMS}- phone\n").into_bytes()));
            }
        }
    }
}
