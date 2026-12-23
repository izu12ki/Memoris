//! 新しい版があるかの確認。知らせるだけで、入れ替えはしない。
use super::state::State;
use rune::{Tx, Waker};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// 公開先。`Cargo.toml` の `repository` に書くまでは空で、何も確かめない。
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
/// 起動を遅くしないよう、窓が出て落ち着いてから確かめる。
const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq)]
pub enum Status {
    #[default]
    Unknown,
    Checking,
    Latest,
    /// 新しい版の番号。
    Found(String),
    Failed,
}

#[derive(Default)]
pub struct Updates {
    /// 空なら確かめない。テストでも空のままにする。
    pub repository: String,
    pub status: Status,
    answer: Arc<Mutex<Option<Status>>>,
    waker: Option<Waker>,
}

impl Updates {
    pub(super) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    pub(super) fn check(&mut self, wait: Duration) {
        if self.repository.is_empty() || self.status == Status::Checking {
            return;
        }
        self.status = Status::Checking;
        let (url, answer, waker) = (self.repository.clone(), self.answer.clone(), self.waker.clone());
        thread::spawn(move || {
            thread::sleep(wait);
            let status = ask(&url);
            *answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(status);
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    fn take_answer(&mut self) -> bool {
        let answer = self.answer.lock().unwrap_or_else(|e| e.into_inner()).take();
        let arrived = answer.is_some();
        self.status = answer.unwrap_or(std::mem::take(&mut self.status));
        arrived
    }
}

/// GitHub の `releases/latest` は、最新の版のページに転送する。その行き先だけを見る。
/// OS に入っている curl を使い、通信の仕組みを常駐させない。
fn ask(repository: &str) -> Status {
    let mut curl = Command::new("curl");
    curl.args(["--silent", "--head", "--proto", "=https", "--max-time", "15"])
        .args(["--output", if cfg!(windows) { "NUL" } else { "/dev/null" }])
        .args(["--write-out", "%{http_code} %{redirect_url}", "--"])
        .arg(format!("{repository}/releases/latest"))
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        curl.creation_flags(CREATE_NO_WINDOW);
    }
    match curl.output() {
        Ok(out) if out.status.success() => read(&String::from_utf8_lossy(&out.stdout), VERSION),
        _ => Status::Failed,
    }
}

/// curl の答えを、今の版と比べる。
fn read(answer: &str, current: &str) -> Status {
    let Some(("301" | "302", to)) = answer.trim().split_once(' ') else { return Status::Failed };
    let Some((_, tag)) = to.split_once("/releases/tag/") else {
        // まだ 1 つも公開していなければ、一覧のページに転送される。
        return if to.ends_with("/releases") { Status::Latest } else { Status::Failed };
    };
    let tag = tag.trim_start_matches('v');
    match (numbers(tag), numbers(current)) {
        (Some(new), Some(now)) if new > now => Status::Found(tag.to_owned()),
        (Some(_), Some(_)) => Status::Latest,
        _ => Status::Failed,
    }
}

fn numbers(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|n| n.parse().ok());
    let all = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(all)
}

impl State {
    /// 起動したときの確認。
    pub(super) fn check_on_launch(&mut self) {
        if self.config.check_updates {
            self.updates.check(WAIT);
        }
    }

    pub(super) fn take_update(&mut self) -> bool {
        self.updates.take_answer()
    }

    /// 変更履歴とダウンロードのページを、ブラウザで開く。
    pub(super) fn open_releases(&mut self, tx: &mut Tx) {
        let page = match &self.updates.status {
            Status::Found(version) => format!("/tag/v{version}"),
            _ => String::new(),
        };
        // 開けなくても、編集には影響しない。
        let _ = tx.open_url(&format!("{}/releases{page}", self.updates.repository));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_the_latest_release_with_this_one() {
        let found = |v: &str| Status::Found(v.into());
        for (answer, want) in [
            ("302 https://github.com/o/r/releases/tag/v0.2.0", found("0.2.0")),
            ("302 https://github.com/o/r/releases/tag/v0.1.10", found("0.1.10")),
            ("302 https://github.com/o/r/releases/tag/v0.1.9", Status::Latest),
            ("302 https://github.com/o/r/releases/tag/v0.1.2", Status::Latest),
            ("302 https://github.com/o/r/releases", Status::Latest),
            ("302 https://github.com/login", Status::Failed),
            ("302 https://github.com/o/r/releases/tag/nightly", Status::Failed),
            ("404 ", Status::Failed),
            ("", Status::Failed),
        ] {
            assert_eq!(read(answer, "0.1.9"), want, "{answer}");
        }
    }

    #[test]
    fn asks_nobody_before_the_app_is_published() {
        let mut updates = Updates::default();
        updates.check(Duration::ZERO);
        assert_eq!(updates.status, Status::Unknown);
    }
}
