//! macOS で、窓を出したまま入力や検索をし、メモリと CPU を測る。手順は `scripts/measure-obsidian.mjs` と同じ。
//! 使い方: scripts/measure-use.sh type|search [メモの件数]
use std::process::Command;
use std::time::Duration;
use std::{fs, process, thread};

/// どれも 1 件のメモにだけある。
const WORDS: [&str; 3] = ["目印七", "青空三", "夕焼五"];
/// 入力する文字の数。1 秒に 5 文字。
const TYPED: usize = 50;

fn main() {
    let typing = match std::env::args().nth(1).as_deref() {
        Some("type") => true,
        Some("search") => false,
        _ => panic!("type か search を指定してください"),
    };
    let count: usize = std::env::args().nth(2).map_or(1000, |n| n.parse().expect("メモの件数"));
    let dir = tempfile::tempdir().unwrap();
    let (config, notes) = (dir.path().join("cfg"), dir.path().join("notes"));
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(&notes).unwrap();
    let line = "これは検索の速さを測るための文章です。English words too.\n";
    for n in 0..count {
        let word = [777, 333, 555].iter().position(|&at| at == n).map_or("", |at| WORDS[at]);
        fs::write(notes.join(format!("{n}.md")), line.repeat(80) + word).unwrap();
    }
    let open = notes.join("t.md");
    let small: String = (1..=100)
        .map(|n| format!("{n} 行目は **太字** と [リンク](https://example.com) を含みます。\n"))
        .collect();
    fs::write(&open, small).unwrap();
    fs::write(config.join("config.toml"), format!("folder = {notes:?}\n")).unwrap();
    fs::write(config.join("recent.txt"), format!("{}\n", open.display())).unwrap();

    // SAFETY: まだほかのスレッドはない。
    unsafe { std::env::set_var("MEMORIS_CONFIG_DIR", &config) };
    // 本物の鍵の保管場所に触れない
    unsafe { std::env::set_var("RUNE_CREDENTIALS", "memory") };
    let app = memoris::app::start();
    let handle = app.handle();
    thread::spawn(move || {
        let _dir = dir; // 終わるときに消す
        let sleep = |ms| thread::sleep(Duration::from_millis(ms));
        let search = |n: usize| {
            handle.update(move |s, _| {
                s.find.query.text = WORDS[n % WORDS.len()].into();
                s.start_search();
            });
        };
        if typing {
            // 点滅が止まり、起動の片づけが済むのを待つ。
            sleep(25_000);
            let start = cpu();
            sleep(10_000);
            let (rested, idle) = (cpu(), memory());
            handle.update(|s, _| s.edit.set_selection(0, 0));
            let from = cpu();
            for _ in 0..TYPED {
                handle.update(|s, _| {
                    s.edit.insert("あ");
                });
                sleep(200);
            }
            let typed = cpu();
            println!(
                "{count} 件: 待機 {idle:.0} MB・CPU {:.2} 秒、入力 {:.0} MB・CPU {:.2} 秒（どちらも 10 秒間）",
                rested - start,
                memory(),
                typed - from
            );
            // 自動で保存されたか。
            sleep(3000);
            let saved = fs::read_to_string(&open).unwrap().starts_with(&"あ".repeat(TYPED));
            drop(_dir);
            if !saved {
                eprintln!("入力した文字が保存されていません");
            }
            process::exit(i32::from(!saved));
        }
        sleep(10_000);
        let idle = memory();
        let start = cpu();
        search(0);
        sleep(1000);
        let first = cpu();
        for n in 1..=10 {
            search(n);
            sleep(500);
        }
        let again = cpu();
        println!(
            "{count} 件: メモリ {idle:.0} → {:.0} MB、CPU 最初 {:.2} 秒、続く 10 回 {:.2} 秒",
            memory(),
            first - start,
            again - first
        );
        // 最後の検索が本当に見つけていたか。
        let (tx, rx) = std::sync::mpsc::channel();
        handle.update(move |s, _| {
            let _ = tx.send(s.find.found.as_ref().map_or(0, |f| f.hits.len()));
        });
        let hits = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(0);
        drop(_dir);
        if hits != 1 {
            eprintln!("{hits} 件見つかりました");
        }
        process::exit(i32::from(hits != 1));
    });
    app.run();
}

fn output(command: &str, args: &[&str]) -> String {
    let out = Command::new(command).args(args).arg(process::id().to_string()).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// これまでに使った CPU の秒数。
fn cpu() -> f64 {
    let time = output("/bin/ps", &["-o", "time=", "-p"]);
    time.trim().split(':').fold(0.0, |sum, n| sum * 60.0 + n.parse::<f64>().unwrap())
}

/// 使っているメモリ（MB）。
fn memory() -> f64 {
    let out = output("/usr/bin/footprint", &[]);
    let mut words = out.split("Footprint:").nth(1).expect("footprint の結果").split_whitespace();
    let size: f64 = words.next().unwrap().parse().unwrap();
    size * match words.next() {
        Some("KB") => 1.0 / 1024.0,
        Some("GB") => 1024.0,
        _ => 1.0,
    }
}
