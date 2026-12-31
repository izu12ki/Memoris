//! 同期の間に、画面の保存がどれだけ待たされるか。単体テストと違い、ディスクに届くまで本当に待つ。
use memoris::store::Document;
use memoris::sync::fake::FakeServer;
use memoris::sync::{Hooks, Places, Refused, Remote, Upload, sync};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use std::{fs, thread};

/// `cargo test --release --test sync_wait -- --ignored --nocapture`
#[test]
#[ignore = "時間を測る"]
fn saving_does_not_wait_for_sync() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let (notes, config) = (at("notes"), at("config"));
    fs::create_dir_all(&notes).unwrap();
    let places = Places {
        folder: notes.clone(),
        record: config.join("sync.json"),
        removed: config.join("removed"),
        moves: config.join("renames.txt"),
        chosen: config.join("deletions.txt"),
        bases: config.join("bases"),
        windows: false,
    };
    let server = FakeServer::default();
    let now = jiff::civil::date(2026, 12, 29).at(12, 0, 0, 0);
    let round = || {
        let hooks = Hooks {
            stop: &|| false,
            removing: &|_| {},
            renamed: &|_, _| {},
            copied: &|_| {},
            written: &|_| {},
            is_saved: &|_, _| false,
        };
        let remote = Remote::new(server.clone());
        let report = sync(&places, &remote, &mut Refused::default(), "競合", "daily", None, now, &hooks);
        assert_eq!((report.stopped, report.work_left), (None, false));
    };
    let put = |path: String, body: Vec<u8>| {
        let base = server.rows().iter().find(|row| row.path == path).map_or(0, |row| row.seq);
        let hash = rune_sha::hex_lower(&rune_sha::sha256(&body));
        Remote::new(server.clone())
            .put(vec![Upload { path, base, hash, modified: None, body }])
            .remove(0)
            .unwrap();
    };
    for n in 0..600 {
        put(format!("old{n}.md"), format!("前 {n}").into_bytes());
    }
    put("p.png".into(), vec![1; 24_000_000]);
    round();
    // 画像の様子に頼れるようになるまで待つ
    thread::sleep(Duration::from_secs(4));
    for n in 0..600 {
        put(format!("old{n}.md"), format!("後 {n}").into_bytes());
        put(format!("new{n}.md"), format!("新 {n}").into_bytes());
    }
    put("p.png".into(), vec![2; 24_000_000]);

    let mut mine = Document::unsaved(at("mine.md"), String::new());
    let mut save = |n: usize| {
        mine.text = n.to_string();
        let start = Instant::now();
        mine.save(now).unwrap();
        start.elapsed()
    };
    let show = |name: &str, mut times: Vec<Duration>| {
        times.sort();
        let at = |part: f64| times[((times.len() - 1) as f64 * part) as usize];
        println!(
            "{name}: {} 回、中央 {:?}、99% {:?}、最も長い {:?}",
            times.len(),
            at(0.5),
            at(0.99),
            at(1.0)
        );
    };
    show("同期なし", (0..500).map(&mut save).collect());
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            round();
            println!("同期 {:?}", start.elapsed());
            is_over.store(true, Ordering::SeqCst);
        });
        let mut times = vec![];
        while !is_over.load(Ordering::SeqCst) {
            times.push(save(times.len()));
            thread::sleep(Duration::from_millis(1));
        }
        show("同期中", times);
    });
}
