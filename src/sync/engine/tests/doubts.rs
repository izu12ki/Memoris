//! 答えが届かなかったり、途中で終わったりした後のこと。
use super::*;

const LONG: &str = "long important text";

#[test]
fn an_edit_undone_after_its_reply_was_lost_stays_undone() {
    for (arrives, kill) in [(true, true), (true, false), (false, true), (false, false)] {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        a.write("a.md", "oops");
        lose(&server, &a, Method::Put, arrives, kill);
        a.write("a.md", LONG);
        for device in [&a, &b, &a] {
            assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
        }
        let all = map(&[("a.md", LONG)]);
        assert_eq!((a.files(), b.files()), (all.clone(), all), "{arrives} {kill}");
    }
}

/// サーバーは、書き終えてから 1 日の上限に達することもある。
#[test]
fn an_edit_undone_after_the_daily_limit_stays_undone() {
    let (server, a, b) = pair(&[("a.md", LONG)]);
    a.write("a.md", "oops");
    let limited = Mutex::new(false);
    let other = server.clone();
    let before = move |request: &Request| {
        if request.method == Method::Put && !std::mem::replace(&mut *limited.lock().unwrap(), true) {
            other.limit_next_reply(1);
        }
        None
    };
    let report = a.run(Meddler { server: server.clone(), before }, None);
    assert_eq!(report.stopped, Some(Stopped::DailyLimit));
    assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
    a.write("a.md", LONG);
    for device in [&a, &b, &a] {
        assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
    }
    let all = map(&[("a.md", LONG)]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));
}

#[test]
fn every_unanswered_upload_is_remembered() {
    // 1 つ目だけが届いていることも、2 つ目だけが届いていることもある
    for arrived in [0, 1] {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        let row = server.rows().remove(0);
        for (n, text) in ["oops", "oops again"].into_iter().enumerate() {
            a.write("a.md", text);
            lose(&server, &a, Method::Put, false, n == 0);
        }
        // 答えをあきらめた後で、サーバーに届いた
        put(&server, "a.md", row.seq, ["oops", "oops again"][arrived]);
        a.write("a.md", LONG);
        a.sync_all(&server);
        b.sync_all(&server);
        let all = map(&[("a.md", LONG)]);
        assert_eq!((a.files(), b.files()), (all.clone(), all), "{arrived}");
    }
}

#[test]
fn text_typed_after_a_lost_reply_is_no_conflict() {
    for files in [&[("a.md", LONG), ("b.md", "b")][..], &[("b.md", "b")]] {
        let (server, a, b) = pair(files);
        a.write("a.md", "two");
        lose(&server, &a, Method::Put, true, true);
        a.write("a.md", "two three");
        for device in [&a, &b] {
            assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
        }
        let all = map(&[("a.md", "two three"), ("b.md", "b")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all));
    }
}

#[test]
fn a_file_gone_after_a_lost_reply() {
    let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
    a.write("a.md", "two");
    lose(&server, &a, Method::Put, true, true);
    a.delete("a.md");
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.files(), map(&[("b.md", "b")]));

    // 記録のない新しいメモは、消えた数を確かめられないので、消さずに戻す
    a.write("new.md", "new");
    lose(&server, &a, Method::Put, true, true);
    a.delete("new.md");
    a.sync_all(&server);
    assert_eq!(a.read("new.md"), Some("new".into()));
}

/// 取り消した文章を同期し終えたが、送ったものは、まだ途中にある。
fn undone() -> (FakeServer, Device, Device) {
    let (server, a, b) = pair(&[("a.md", LONG)]);
    a.write("a.md", "oops");
    hold(&server, &a, Method::Put, true);
    a.write("a.md", LONG);
    a.sync_all(&server);
    (server, a, b)
}

#[test]
fn a_mark_that_was_answered_waits_without_sending() {
    let (server, a, _) = undone();
    let before = move |request: &Request| {
        assert_eq!(request.method, Method::Get, "{}", request.target);
        None
    };
    let saved = fs::read(&a.places.record).unwrap();
    for minutes in [0, 29] {
        a.wait(minutes);
        a.run(Meddler { server: server.clone(), before }, None);
        assert_eq!(a.record().doubts.len(), 1);
    }
    assert_ne!(fs::read(&a.places.record).unwrap(), saved);
    a.wait(2);
    a.run(Meddler { server: server.clone(), before }, None);
    assert_eq!(a.record().doubts, BTreeMap::new());
}

/// 送ってすぐアプリを閉じ、次の日に開いた。待っている間に届いていたものは、時間が過ぎていても見分ける。
#[test]
fn what_arrived_while_the_app_was_closed_is_recognised() {
    let (server, a, _) = undone();
    server.deliver_late();
    a.wait(24 * 60);
    a.sync_all(&server);
    assert_eq!(a.files(), map(&[("a.md", "oops"), (COPY, LONG)]));

    // 答えがなくなっただけなら、控えは作らない
    let (server, a, _) = pair(&[("a.md", LONG)]);
    a.write("a.md", "oops");
    lose(&server, &a, Method::Put, true, true);
    a.write("a.md", LONG);
    a.wait(24 * 60);
    assert_eq!(a.sync_all(&server).conflicts, [] as [PathBuf; 0]);
    assert_eq!((a.files(), server.body("a.md")), (map(&[("a.md", LONG)]), Some(LONG.into())));
}

#[test]
fn a_clock_that_went_back_does_not_keep_a_mark_forever() {
    let (server, a, _) = undone();
    a.wait(-60 * 24 * 365);
    a.sync_all(&server);
    assert_eq!(a.record().doubts.len(), 1);
    a.wait(31);
    a.sync_all(&server);
    assert_eq!(a.record().doubts, BTreeMap::new());
}

/// ほかの端末が、送ったものと同じ文章を、わざと書いた。遅れて届いたものと見分けられないので、両方を残す。
#[test]
fn the_same_text_from_another_device_is_not_replaced() {
    for (minutes, copies) in [(0, 1), (31, 0)] {
        let (server, a, b) = undone();
        server.drop_held(|_| true);
        a.wait(minutes);
        a.sync_all(&server);
        b.write("a.md", "oops");
        b.sync_all(&server);
        assert_eq!(a.sync_all(&server).conflicts.len(), copies, "{minutes}");
        assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
        assert_eq!((a.read("a.md"), a.files().len()), (Some("oops".into()), 1 + copies));
    }
}

/// 途中にあった要求が、取り消した文章を同期し終えた後で届く。
#[test]
fn an_upload_that_arrives_late_does_not_replace_the_undone_text() {
    for kill in [true, false] {
        for order in [[0, 1, 0, 1], [1, 0, 1, 0]] {
            let (server, a, b) = pair(&[("a.md", LONG)]);
            a.write("a.md", "oops");
            hold(&server, &a, Method::Put, kill);
            a.write("a.md", LONG);
            a.sync_all(&server);
            server.deliver_late();
            assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
            order.into_iter().for_each(|n| drop([&a, &b][n].sync_all(&server)));
            let all = map(&[("a.md", "oops"), (COPY, LONG)]);
            assert_eq!((a.files(), b.files()), (all.clone(), all), "{kill} {order:?}");
        }
    }
}

/// 遅れて届いた文章を、ほかの端末がさらに書き換えた。
#[test]
fn an_undone_text_survives_an_edit_on_top_of_a_late_upload() {
    let (server, a, b) = pair(&[("a.md", LONG)]);
    a.write("a.md", "oops");
    hold(&server, &a, Method::Put, true);
    a.write("a.md", LONG);
    a.sync_all(&server);
    server.deliver_late();
    b.sync_all(&server);
    b.write("a.md", "from b");
    b.sync_all(&server);
    a.sync_all(&server);
    assert_eq!(a.files(), map(&[("a.md", "from b"), (COPY, LONG)]));
}

#[test]
fn a_deletion_that_arrives_late_does_not_remove_the_restored_file() {
    for kill in [true, false] {
        for order in [[0, 1, 0, 1], [1, 0, 1, 0]] {
            let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
            a.delete("a.md");
            hold(&server, &a, Method::Delete, kill);
            a.write("a.md", LONG);
            a.sync_all(&server);
            server.deliver_late();
            assert_eq!(server.body("a.md"), None);
            order.into_iter().for_each(|n| drop([&a, &b][n].sync_all(&server)));
            let all = map(&[("a.md", LONG), ("b.md", "b")]);
            assert_eq!((a.files(), b.files()), (all.clone(), all), "{kill} {order:?}");
            assert_eq!(a.removed(), map(&[]));
        }
    }
}

/// 削除は届いていた。戻すと答えた回が途中で止まり、その間に自分でファイルを戻した。
#[test]
fn a_file_put_back_during_a_restore_stays() {
    let (server, a, _) = pair(&[("a.md", LONG), ("b.md", "b")]);
    a.delete("a.md");
    lose(&server, &a, Method::Delete, true, true);
    a.delete("b.md");
    // a.md は、もう消えていると分かる。残りの 1 件だけを尋ねる
    assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(1)));
    server.fail_next(1);
    let report = a.run(server.clone(), Some(Answer::RestoreFromServer));
    assert_eq!(report.stopped, Some(Stopped::Offline));
    a.write("a.md", LONG);
    assert_eq!(a.sync_all(&server).removed, [] as [PathBuf; 0]);
    assert_eq!(a.files(), map(&[("a.md", LONG), ("b.md", "b")]));
}

/// すべて消すと答えて送った削除が、まだ途中にある間にアプリが終わり、今度は戻すと答えた。
/// 戻す回が、`killed` 件を書いたところで終わることもある。
#[test]
fn deletions_that_arrive_after_a_restore_do_not_remove_the_notes() {
    for killed in [None, Some(0), Some(1)] {
        for order in [[0, 1, 0, 1], [1, 0, 1, 0]] {
            let all = [("a.md", LONG), ("b.md", "b")];
            let (server, a, b) = pair(&all);
            all.iter().for_each(|(path, _)| a.delete(path));
            let gone = a.run(only_looks(&server), None).gone;
            let (other, count) = (server.clone(), AtomicUsize::new(0));
            let before = move |request: &Request| {
                if request.method == Method::Delete {
                    other.hold_next(1, 0);
                    if count.fetch_add(1, Ordering::Relaxed) == 1 {
                        let _ = other.send(std::slice::from_ref(request));
                        std::panic::resume_unwind(Box::new("killed"));
                    }
                }
                None
            };
            let transport = Meddler { server: server.clone(), before };
            assert!(a.answer_until_killed(transport, Some(Answer::DeleteEverywhere(gone)), &|| false));
            assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(2)));
            if let Some(written) = killed {
                kill_while_answering(&server, &a, Some(Answer::RestoreFromServer), written);
                assert_eq!(a.files().len(), written);
                a.sync_all(&server);
            } else {
                assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
            }
            assert_eq!(a.files(), map(&all));
            server.deliver_late();
            assert!(server.rows().iter().all(|row| row.deleted));
            order.into_iter().for_each(|n| drop([&a, &b][n].sync_all(&server)));
            assert_eq!((a.files(), b.files()), (map(&all), map(&all)), "{killed:?} {order:?}");
            assert_eq!(a.removed(), map(&[]));
        }
    }
}

/// 送った文章が途中にある間に、メモがなくなって、サーバーから戻した。
#[test]
fn an_upload_that_arrives_after_a_restore_keeps_both() {
    for killed in [false, true] {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
        a.write("a.md", "oops");
        hold(&server, &a, Method::Put, true);
        ["a.md", "b.md"].into_iter().for_each(|path| a.delete(path));
        assert_eq!(a.run(only_looks(&server), None).stopped, Some(Stopped::ManyGone(2)));
        if killed {
            kill_while_answering(&server, &a, Some(Answer::RestoreFromServer), 1);
            a.sync_all(&server);
        } else {
            assert_eq!(a.run(server.clone(), Some(Answer::RestoreFromServer)).stopped, None);
        }
        assert_eq!(a.read("a.md"), Some(LONG.into()));
        server.deliver_late();
        [&b, &a, &b].into_iter().for_each(|device| drop(device.sync_all(&server)));
        let all = map(&[("a.md", "oops"), (COPY, LONG), ("b.md", "b")]);
        assert_eq!((a.files(), b.files()), (all.clone(), all), "{killed}");
    }
}

/// `base` が 0 の、新しいファイル。遅れて届くのは、サーバーに、消していない行がない間だけ。
#[test]
fn a_new_note_that_arrives_late_does_not_replace_anything() {
    // 続きを書いて同期した
    let (server, a, b) = pair(&[("b.md", "b")]);
    a.write("a.md", "oops");
    hold(&server, &a, Method::Put, true);
    a.write("a.md", LONG);
    a.sync_all(&server);
    assert_eq!(a.record().doubts, BTreeMap::new());
    server.deliver_late();
    [&b, &a].into_iter().for_each(|device| drop(device.sync_all(&server)));
    let all = map(&[("a.md", LONG), ("b.md", "b")]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));

    // 続きを書いてから、別の端末が消した。消した行の上には届く。その間に書いた文章は残る
    let (server, a, b) = pair(&[("b.md", "b")]);
    a.write("a.md", "oops");
    hold(&server, &a, Method::Put, true);
    a.write("a.md", LONG);
    a.sync_all(&server);
    b.sync_all(&server);
    b.delete("a.md");
    b.sync_all(&server);
    server.deliver_late();
    assert_eq!(server.body("a.md"), Some(b"oops".to_vec()));
    a.write("a.md", "typed");
    [&a, &b].into_iter().for_each(|device| drop(device.sync_all(&server)));
    let all = map(&[("a.md", "oops"), (COPY, "typed"), ("b.md", "b")]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));
}

#[test]
fn text_typed_after_a_lost_change_of_case_is_no_conflict() {
    let (server, a, b) = pair(&[("a.md", LONG)]);
    fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
    lose(&server, &a, Method::Put, true, true);
    a.write("A.md", "typed");
    for device in [&a, &b] {
        assert_eq!(device.sync_all(&server).conflicts, [] as [PathBuf; 0]);
    }
    let all = map(&[("A.md", "typed")]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));
}

/// 受け取る間に、変えた大文字と小文字を元に戻した。違う書き方を覚えると、次に変えたときに送れない。
#[test]
fn a_change_of_case_undone_while_receiving_can_be_made_again() {
    let (server, a, b) = pair(&[("a.md", "a")]);
    b.write("a.md", "from b");
    b.sync_all(&server);
    fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
    let (from, to) = (a.at("A.md"), a.at("a.md"));
    a.run(just_before(&server, Method::Get, "a.md", move || fs::rename(&from, &to).unwrap()), None);
    if !a.at("A.md").exists() {
        // 区別するディスクでは、調べたファイルがなくなったことになり、次の回を待つ
        assert_eq!(a.files(), map(&[("a.md", "a")]));
        return;
    }
    assert_eq!(a.files(), map(&[("a.md", "from b")]));
    fs::rename(a.at("a.md"), a.at("A.md")).unwrap();
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.files(), map(&[("A.md", "from b")]));
}

/// 送った中身の上に、ほかの端末が続きを書いた。取り消した前の文章は、控えに残す。
#[test]
fn an_undone_edit_is_kept_beside_a_newer_edit() {
    let (server, a, b) = pair(&[("a.md", LONG)]);
    a.write("a.md", "oops");
    lose(&server, &a, Method::Put, true, true);
    b.sync_all(&server);
    b.write("a.md", "oops, more");
    b.sync_all(&server);
    a.write("a.md", LONG);
    a.sync_all(&server);
    b.sync_all(&server);
    let all = map(&[("a.md", "oops, more"), (COPY, LONG)]);
    assert_eq!((a.files(), b.files()), (all.clone(), all));
}

#[test]
fn a_file_put_back_after_a_lost_deletion_stays() {
    for (arrives, kill) in [(true, true), (true, false), (false, true), (false, false)] {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
        a.delete("a.md");
        lose(&server, &a, Method::Delete, arrives, kill);
        a.write("a.md", LONG);
        for device in [&a, &b, &a] {
            assert_eq!(device.sync_all(&server).removed, [] as [PathBuf; 0], "{arrives} {kill}");
        }
        assert_eq!((a.files().len(), b.files().len()), (2, 2));
        assert_eq!(b.read("a.md"), Some(LONG.into()));
    }
}

/// 削除の答えは届いたが、自分の削除の行を受け取り終える前に止まった。
#[test]
fn a_file_put_back_before_its_own_deletion_comes_back_stays() {
    for kill in [true, false] {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
        // 間にほかの行があると、自分の行もまた届く
        b.write("b.md", "from b");
        let is_deleted = AtomicUsize::new(0);
        let (folder, other) = (b.places.folder.clone(), server.clone());
        let row = server.rows().into_iter().find(|row| row.path == "b.md").unwrap();
        let before = move |request: &Request| {
            if request.method == Method::Delete {
                let text = fs::read_to_string(folder.join("b.md")).unwrap();
                put(&other, "b.md", row.seq, &text);
                is_deleted.store(1, Ordering::Relaxed);
            } else if is_deleted.load(Ordering::Relaxed) == 1 {
                if kill {
                    std::panic::resume_unwind(Box::new("killed"));
                }
                other.fail_next(1);
            }
            None
        };
        a.delete("a.md");
        let transport = Meddler { server: server.clone(), before };
        assert_eq!(a.run_until_killed(transport, &|| false), kill);
        a.write("a.md", LONG);
        for device in [&a, &b, &a] {
            assert_eq!(device.sync_all(&server).removed, [] as [PathBuf; 0], "{kill}");
        }
        assert_eq!((a.read("a.md"), b.read("a.md")), (Some(LONG.into()), Some(LONG.into())));
        assert_eq!(a.record().doubts, BTreeMap::new());
    }
}

/// 済んだ後の印が残っていると、ほかの端末が後で同じことをしたときに、間違える。
#[test]
fn a_doubt_ends_when_the_file_is_settled() {
    let settled = |method, arrives| {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
        if method == Method::Put {
            a.write("a.md", "oops")
        } else {
            a.delete("a.md")
        }
        lose(&server, &a, method, arrives, true);
        a.write("a.md", LONG);
        a.sync_all(&server);
        if !arrives {
            // まだ届くかもしれない
            assert_eq!(a.record().doubts.len(), 1);
            a.wait(31);
            a.sync_all(&server);
        }
        assert_eq!(a.record().doubts, BTreeMap::new());
        b.sync_all(&server);
        (server, a, b)
    };
    for arrives in [true, false] {
        // 同じ中身を、今度は別の端末が書いた
        let (server, a, b) = settled(Method::Put, arrives);
        b.write("a.md", "oops");
        b.sync_all(&server);
        a.sync_all(&server);
        assert_eq!((a.read("a.md"), server.body("a.md")), (Some("oops".into()), Some(b"oops".to_vec())));

        // 今度は、本当に消した
        let (server, a, b) = settled(Method::Delete, arrives);
        b.delete("a.md");
        b.sync_all(&server);
        assert_eq!(a.sync_all(&server).removed, [a.at("a.md")]);
    }
}

/// 断られた要求は、サーバーを変えていない。
#[test]
fn a_refused_upload_leaves_no_doubt() {
    let (server, a, b) = pair(&[("a.md", LONG)]);
    a.write("a.md", "two");
    for (status, body) in [(413, r#"{"error":"too-large"}"#), (507, r#"{"error":"full"}"#)] {
        a.run(answering(&server, Method::Put, "a.md", status, body), None);
        assert_eq!(a.record().doubts, BTreeMap::new(), "{status}");
    }
    a.refused.take();
    // 約束にない答えでは、分からない
    a.run(answering(&server, Method::Put, "a.md", 500, ""), None);
    assert_eq!(a.record().doubts.len(), 1);
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!((b.read("a.md"), a.record().doubts.len()), (Some("two".into()), 0));
}

#[test]
fn a_download_undone_after_a_kill_is_not_lost() {
    for before in [LONG, "edited"] {
        let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
        b.write("a.md", "oops");
        b.write("b.md", "oops");
        b.sync_all(&server);
        a.write("a.md", before);
        kill_while_writing(&server, &a, 1);
        assert_eq!((a.read("a.md"), a.read("b.md")), (Some("oops".into()), Some("b".into())));
        a.write("a.md", LONG);
        for device in [&a, &b, &a] {
            device.sync_all(&server);
        }
        for device in [&a, &b] {
            let texts: Vec<String> = device.files().into_values().collect();
            assert!(texts.contains(&LONG.into()) && texts.contains(&"oops".into()), "{texts:?}");
            assert!(before == LONG || texts.contains(&before.into()), "{texts:?}");
        }
    }
}

/// 書く前に終わったなら、手元の文章は、ほかの端末の変更を見ていない。
#[test]
fn a_kill_before_writing_does_not_lose_the_other_edit() {
    for (typed, copies) in [(None, 0), (Some("typed"), 1)] {
        let (server, a, b) = pair(&[("a.md", LONG)]);
        b.write("a.md", "from b");
        b.sync_all(&server);
        kill_while_writing(&server, &a, 0);
        assert_eq!(a.read("a.md"), Some(LONG.into()));
        typed.into_iter().for_each(|text| a.write("a.md", text));
        assert_eq!(a.sync_all(&server).conflicts.len(), copies);
        b.sync_all(&server);
        assert_eq!((a.read("a.md"), b.files()), (Some("from b".into()), a.files()));
    }
    // 新しいファイルを書く前なら、消えたことにもならない
    let (server, a, b) = pair(&[("a.md", LONG)]);
    b.write("new.md", "new");
    b.sync_all(&server);
    kill_while_writing(&server, &a, 0);
    a.sync_all(&server);
    assert_eq!(a.read("new.md"), Some("new".into()));
}

/// 書いた後で終わり、ほかの端末がその続きを書いた。手元は変えていないので、控えは要らない。
#[test]
fn a_written_download_is_not_an_edit() {
    let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b")]);
    for text in ["two", "three"] {
        b.write("a.md", text);
        b.write("b.md", text);
        b.sync_all(&server);
        if text == "two" {
            kill_while_writing(&server, &a, 1);
        }
    }
    assert_eq!(a.sync_all(&server).conflicts, [] as [PathBuf; 0]);
    assert_eq!(a.files(), b.files());
}

#[test]
fn a_removal_undone_after_a_kill_stays_undone() {
    let (server, a, b) = pair(&[("a.md", LONG), ("b.md", "b"), ("c.md", "c")]);
    for path in ["a.md", "b.md"] {
        b.delete(path);
    }
    b.sync_all(&server);
    // 1 つ目を移した後に終わる
    assert!(a.run_until_killed(server.clone(), &|| !a.at("a.md").exists()));
    a.write("a.md", LONG);
    assert_eq!(a.sync_all(&server).removed, [a.at("b.md")]);
    b.sync_all(&server);
    assert_eq!((a.read("a.md"), a.files()), (Some(LONG.into()), b.files()));
}
