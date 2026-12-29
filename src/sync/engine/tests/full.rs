//! サーバーがいっぱいなときと、移したファイルを送る順。
use super::*;

#[test]
fn a_full_server_still_gives_everything() {
    let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "b")]);
    a.write("a.md", "two");
    a.write("p.png", "p");
    a.sync_all(&server);
    b.write("c.md", "c");
    b.write("b.md", "from b");
    let full = |path| answering(&server, Method::Put, path, 507, r#"{"error":"full"}"#);
    let report = b.run(full("b.md"), None);
    assert_eq!(report.stopped, Some(Stopped::Full));
    assert_eq!((b.read("a.md"), b.read("p.png")), (Some("two".into()), Some("p".into())));
    assert_eq!(server.body("c.md"), Some("c".into()));
    // 画像だけがいっぱいでも、メモは送る
    b.refused.take();
    b.write("q.png", "q");
    assert_eq!(b.run(full("q.png"), None).stopped, Some(Stopped::Full));
    assert_eq!(server.body("b.md"), Some(b"from b".to_vec()));
}

/// 送った要求を `log` に入れる。
fn logging(server: &FakeServer, method: Method, log: &Arc<Mutex<Vec<String>>>) -> impl Transport {
    let seen = log.clone();
    let before = move |request: &Request| {
        if request.method == method {
            seen.lock().unwrap().push(request.target.replace("/v1/files/", ""));
        }
        None
    };
    Meddler { server: server.clone(), before }
}

/// いっぱいで断られても、入るものは送る。断られたものは、中身か使用量か、使う人が変えるまで、送り直さない。
#[test]
fn what_a_full_server_refused_is_not_sent_again_and_again() {
    let (server, a, _) = pair(&[("a.md", "0123456789"), ("b.md", "b")]);
    server.leave_room(Some(3));
    // 1 つ目のまとまりは、すべて入らない
    let large: Vec<_> = (0..GROUP_FILES).map(|n| format!("large{n}.md")).collect();
    large.iter().for_each(|path| a.write(path, &format!("a large note {path}")));
    a.write("z.md", "z");
    let log = Arc::new(Mutex::new(Vec::new()));
    let sent = || {
        let report = a.run(logging(&server, Method::Put, &log), None);
        assert_eq!(report.stopped, Some(Stopped::Full));
        std::mem::take(&mut *log.lock().unwrap())
    };
    assert_eq!(sent().len(), large.len() + 1);
    assert_eq!(server.body("z.md"), Some("z".into()));
    for _ in 0..2 {
        assert_eq!(sent(), [""; 0]);
    }
    // 中身を変えたものだけ、また送ってみる
    a.write("large0.md", "another large note");
    assert_eq!(sent(), ["large0.md"]);
    // 使用量が増えても送らない。減れば、次の回に、すべて送ってみる
    a.write("b.md", "bb");
    assert_eq!(sent(), ["b.md"]);
    a.write("a.md", "");
    assert_eq!(sent(), ["a.md"]);
    assert_eq!(sent().len(), large.len());
    assert_eq!(sent(), [""; 0]);
    assert_eq!(a.read("large0.md"), Some("another large note".into()));
    // 使う人が頼めば、送ってみる
    a.refused.take();
    assert_eq!(sent().len(), large.len());
    server.leave_room(None);
    a.sync_all(&server);
    assert_eq!(live(&server), a.files());
}

/// 答えのないものもあれば、いっぱいなだけではなく、まだ送るものがある。
#[test]
fn a_full_server_does_not_hide_that_work_is_left() {
    for fails in [false, true] {
        let (server, a, _) = pair(&[("c.md", "c")]);
        server.leave_room(Some(3));
        for path in ["a.md", "y.md"] {
            a.write(path, "a large note");
        }
        a.write("b.md", "b");
        let other = server.clone();
        let fail = move || other.fail_next(usize::from(fails));
        let report = a.run(just_before(&server, Method::Put, "b.md", fail), None);
        assert_eq!((report.stopped, report.work_left), (Some(Stopped::Full), fails));
    }
}

/// 断られたものがあっても、中身が届いた移動は終える。届いていないものの前の名前は、残す。
#[test]
fn moves_that_arrived_are_finished_on_a_full_server() {
    let (server, a, b) = pair(&[("small.md", "s"), ("large.md", OLD_TEXT), ("c.md", "c")]);
    server.leave_room(Some(3));
    fs::rename(a.at("small.md"), a.at("moved small.md")).unwrap();
    fs::rename(a.at("large.md"), a.at("moved large.md")).unwrap();
    for _ in 0..2 {
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
        let want = [("moved small.md", "s"), ("large.md", OLD_TEXT), ("c.md", "c")];
        assert_eq!(live(&server), map(&want));
    }
    a.sync_now(&server);
    server.leave_room(None);
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!((live(&server), b.files()), (a.files(), a.files()));
}

/// 移したファイルを新しい名前で送れなければ、ほかの端末には、前の名前のまま残す。
#[test]
fn a_folder_moved_while_the_server_is_full_stays_on_the_other_devices() {
    let files = [("in/a.md", "a"), ("in/p.png", "p"), ("old.md", "old"), ("c.md", "c"), ("d.md", "d")];
    let (server, a, b) = pair(&files);
    server.leave_room(Some(0));
    fs::rename(a.at("in"), a.at("out")).unwrap();
    a.delete("old.md");
    for _ in 0..2 {
        assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
        b.sync_all(&server);
        assert_eq!(b.read("in/a.md"), Some("a".into()));
        // 移していないものは、いっぱいでも消せる
        assert_eq!(b.read("old.md"), None);
        // 本文の増えない画像は、上限を超えるまでは入る
        assert_eq!(b.read("out/p.png"), Some("p".into()));
    }
    server.leave_room(None);
    a.sync_all(&server);
    b.sync_all(&server);
    assert_eq!(b.files(), a.files());
    assert_eq!(b.files(), map(&[("out/a.md", "a"), ("out/p.png", "p"), ("c.md", "c"), ("d.md", "d")]));
}

/// 送れたかが分からないうちも、前の名前を消さない。
#[test]
fn the_old_name_is_deleted_only_after_the_new_one_has_arrived() {
    for arrives in [false, true] {
        for kill in [false, true] {
            let (server, a, b) = pair(&[("a.md", "text"), ("b.md", "b"), ("c.md", "c")]);
            fs::rename(a.at("a.md"), a.at("new.md")).unwrap();
            lose(&server, &a, Method::Put, arrives, kill);
            b.sync_all(&server);
            assert_eq!(b.read("a.md"), Some("text".into()), "{arrives} {kill}");
            a.sync_all(&server);
            b.sync_all(&server);
            assert_eq!(b.files(), map(&[("new.md", "text"), ("b.md", "b"), ("c.md", "c")]));
            assert_eq!(a.files(), b.files());
        }
    }
}

const OLD_TEXT: &str = "a long old text";

/// 前の文章を新しい名前で送れなければ、前の名前を使い直したファイルでも、上書きしない。
#[test]
fn a_reused_name_waits_until_its_old_text_has_arrived() {
    for full in [true, false] {
        let before = map(&[("todo.md", OLD_TEXT), ("c.md", "c")]);
        let (server, a, b) = pair(&[("todo.md", OLD_TEXT), ("c.md", "c")]);
        fs::rename(a.at("todo.md"), a.at("todo-old.md")).unwrap();
        a.write("todo.md", "new");
        if full {
            server.leave_room(Some(0));
            for _ in 0..3 {
                assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
                b.sync_all(&server);
                assert_eq!(
                    (live(&server), b.files(), b.removed()),
                    (before.clone(), before.clone(), map(&[]))
                );
            }
            server.leave_room(None);
        }
        // 1 回で、すべて届く
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("todo.md", "new"), ("todo-old.md", OLD_TEXT), ("c.md", "c")]));
        assert_eq!((live(&server), b.removed()), (b.files(), map(&[])));
    }
}

#[test]
fn a_chain_of_new_names_is_sent_from_its_end() {
    for full in [true, false] {
        let files = [("a.md", "a"), ("b.md", OLD_TEXT), ("d.md", "d")];
        let (server, a, b) = pair(&files);
        fs::rename(a.at("b.md"), a.at("c.md")).unwrap();
        fs::rename(a.at("a.md"), a.at("b.md")).unwrap();
        if full {
            server.leave_room(Some(0));
            for _ in 0..3 {
                assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
                b.sync_all(&server);
                assert_eq!((live(&server), b.files(), b.removed()), (map(&files), map(&files), map(&[])));
            }
            server.leave_room(None);
        }
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!(b.files(), map(&[("b.md", "a"), ("c.md", OLD_TEXT), ("d.md", "d")]));
        assert_eq!(live(&server), b.files());
        assert_eq!(b.removed().into_values().collect::<Vec<_>>(), ["a"]);
    }
}

/// 互いに待ち合うものは、大きくなるほうから送る。入らなければ、どれも変えない。
#[test]
fn swapped_names_do_not_wait_for_each_other_forever() {
    let swapped = [("a.md", "b"), ("b.md", OLD_TEXT), ("c.md", "33"), ("d.md", "1"), ("e.md", "22")];
    for full in [true, false] {
        let files = [("a.md", OLD_TEXT), ("b.md", "b"), ("c.md", "1"), ("d.md", "22"), ("e.md", "33")];
        let (server, a, b) = pair(&files);
        // 2 つの入れ替えと、3 つの輪
        swapped.iter().for_each(|(path, text)| a.write(path, text));
        if full {
            server.leave_room(Some(0));
            for _ in 0..3 {
                assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
                b.sync_all(&server);
                let texts = |files: BTreeMap<_, _>| files.into_values().collect::<BTreeSet<String>>();
                assert_eq!(texts(live(&server)), texts(map(&files)));
                assert_eq!((texts(b.files()), b.removed()), (texts(map(&files)), map(&[])));
            }
            server.leave_room(None);
        }
        a.sync_all(&server);
        b.sync_all(&server);
        assert_eq!((live(&server), b.files()), (map(&swapped), map(&swapped)));
        assert_eq!(b.removed(), map(&[]));
    }
}

/// 途中まで入って、残りが入らないと、上書きした文章がなくなる。どれだけ空いていても、そうしない。
#[test]
fn a_circle_of_names_loses_nothing_for_any_room() {
    let texts = ["1", "4444", "7777777"];
    for (step, room) in (1..3).flat_map(|step| (0..8).map(move |room| (step, room))) {
        let names = ["a.md", "b.md", "c.md"];
        let (server, a, b) = pair(&[(names[0], texts[0]), (names[1], texts[1]), (names[2], texts[2])]);
        (0..3).for_each(|n| a.write(names[n], texts[(n + step) % 3]));
        server.leave_room(Some(room));
        a.sync(&server);
        b.sync_all(&server);
        let on_b: BTreeSet<_> = b.files().into_values().collect();
        assert!(texts.iter().all(|text| on_b.contains(*text)), "{step} {room} {on_b:?}");
    }
}

/// ほかの端末が消した名前には、なくなる中身がない。そこへ先に送り、入れ替えとはみなさない。
#[test]
fn a_name_deleted_elsewhere_is_not_part_of_a_circle() {
    let (server, a, b) = pair(&[("a.md", "one"), ("b.md", "two"), ("c.md", "c")]);
    b.delete("a.md");
    b.sync_all(&server);
    server.leave_room(Some(0));
    a.write("a.md", "two");
    a.write("b.md", "one");
    assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
    assert_eq!(live(&server), map(&[("b.md", "two"), ("c.md", "c")]));
    server.leave_room(None);
    a.sync_all(&server);
    assert_eq!(live(&server), a.files());
}

/// 受け取っただけで、手元の文章に置き換えると決めた中身も、別の名前で届くまでは残す。
#[test]
fn a_heading_kept_under_another_name_waits_before_it_is_replaced() {
    const DAILY: &str = "daily/2026-12-28.md";
    const OPENED: &str = "# 2026-12-28\n\n";
    let (server, a, b) = pair(&[]);
    b.write(DAILY, OPENED);
    b.sync_all(&server);
    a.write("copy.md", OPENED);
    a.write(DAILY, "short");
    server.leave_room(Some(0));
    assert_eq!(a.sync(&server).stopped, Some(Stopped::Full));
    assert_eq!(live(&server), map(&[(DAILY, OPENED)]));
    server.leave_room(None);
    a.sync_all(&server);
    assert_eq!(live(&server), a.files());
}

/// 送れなかったものを待つのは、待ち合っているのとは違う。いっぱいでなくても、上書きしない。
#[test]
fn a_refused_new_name_is_not_a_circle() {
    let (server, a, b) = pair(&[("a.md", "a"), ("b.md", OLD_TEXT)]);
    fs::rename(a.at("b.md"), a.at("c.md")).unwrap();
    fs::rename(a.at("a.md"), a.at("b.md")).unwrap();
    a.run(answering(&server, Method::Put, "c.md", 400, r#"{"error":"bad-path"}"#), None);
    b.sync_all(&server);
    assert_eq!(b.files(), map(&[("a.md", "a"), ("b.md", OLD_TEXT)]));
}
