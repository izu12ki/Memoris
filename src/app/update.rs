//! 新しい版があるかの確認と、頼まれたときの更新。
use super::install::{self, Staged};
use super::state::State;
use rune::{QuitReason, Tx, Waker};
use std::path::PathBuf;
#[cfg(not(target_os = "android"))]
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
    /// この版をダウンロードしている。終わると、開き直す。
    Installing(String),
    /// この版に入れ替えられなかった。手で入れてもらう。
    NotInstalled(String),
}

/// 裏での仕事の答え。
enum Answer {
    Status(Status),
    Ready(Staged),
}

#[derive(Default)]
pub struct Updates {
    /// 空なら確かめない。テストでも空のままにする。
    pub repository: String,
    pub status: Status,
    /// 入れ替えるアプリ。None なら、ダウンロードのページを開くだけにする。
    pub target: Option<PathBuf>,
    /// 終了するときに入れ替える、新しい版。
    pub staged: Option<Staged>,
    answer: Arc<Mutex<Option<Answer>>>,
    waker: Option<Waker>,
}

impl Updates {
    pub(super) fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    pub(super) fn check(&mut self, wait: Duration) {
        if self.repository.is_empty() || self.is_busy() {
            return;
        }
        self.status = Status::Checking;
        let url = self.repository.clone();
        self.work(move || {
            thread::sleep(wait);
            Answer::Status(ask(&url))
        });
    }

    fn is_busy(&self) -> bool {
        matches!(self.status, Status::Checking | Status::Installing(_))
    }

    /// 裏で行い、答えを `take_update` に渡す。
    fn work(&self, job: impl FnOnce() -> Answer + Send + 'static) {
        let (answer, waker) = (self.answer.clone(), self.waker.clone());
        thread::spawn(move || {
            let done = job();
            *answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(done);
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    /// 見つけた版をダウンロードする。
    pub(super) fn install(&mut self) {
        let (Status::Found(version), Some(app)) = (&self.status, &self.target) else { return };
        let (url, version, app) = (self.repository.clone(), version.clone(), app.clone());
        self.status = Status::Installing(version.clone());
        self.work(move || match install::fetch(&url, &version, &app) {
            Some(staged) => Answer::Ready(staged),
            None => Answer::Status(Status::NotInstalled(version)),
        });
    }

    /// 終了をやめたので、入れ替えもやめる。
    pub(super) fn give_up(&mut self) {
        if let Some(staged) = self.staged.take() {
            staged.discard();
            if let Status::Installing(version) = &self.status {
                self.status = Status::Found(version.clone());
            }
        }
    }

    /// 終了する直前に入れ替える。できなければ、元の版のまま開き直す。
    pub(super) fn put_in_place(&mut self) {
        if let Some(staged) = self.staged.take() {
            let _ = staged.put_in_place();
        }
    }
}

/// GitHub の `releases/latest` は、最新の版のページに転送する。その行き先だけを見る。
/// OS に入っている curl を使い、通信の仕組みを常駐させない。
#[cfg(not(target_os = "android"))]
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

/// 同じことを、同期と同じ OS の通信で行う。鍵は送らない。
#[cfg(target_os = "android")]
fn ask(repository: &str) -> Status {
    crate::sync::phone_redirect(repository, "/releases/latest")
        .map_or(Status::Failed, |answer| read(&answer, VERSION))
}

/// 「状態 転送先」の形の答えを、今の版と比べる。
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

    pub(super) fn take_update(&mut self, tx: &mut Tx) -> bool {
        let answer = self.updates.answer.lock().unwrap_or_else(|e| e.into_inner()).take();
        match answer {
            Some(Answer::Status(status)) => self.updates.status = status,
            Some(Answer::Ready(staged)) => {
                self.updates.staged = Some(staged);
                // 保存できない内容があれば、ふつうの終了と同じく先に確かめる。
                tx.request_relaunch_with_reason(QuitReason::Update);
            }
            None => return false,
        }
        true
    }

    /// 変更履歴とダウンロードのページを、ブラウザで開く。
    pub(super) fn open_releases(&mut self, tx: &mut Tx) {
        let page = match &self.updates.status {
            Status::Found(version) | Status::NotInstalled(version) => format!("/tag/v{version}"),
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
