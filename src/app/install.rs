//! 新しい版への入れ替え。macOS の「アプリケーション」に置いたアプリだけで使う。
//! OS に入っている道具だけを使い、更新のための部品を常駐させない。
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BUNDLE: &str = "Memoris.app";
/// 作業用のフォルダ。改名だけで入れ替えられるよう、アプリと同じ場所に作る。
const WORK: &str = ".Memoris-update";
/// Apple が発行した、この開発元の Developer ID で署名した Memoris だけを受け入れる。
const SIGNED_BY_US: &str = "=anchor apple generic and identifier \"app.memoris.editor\" \
    and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
    and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
    and certificate leaf[subject.OU] = \"GKC43G5X3G\"";

/// 確かめ終わり、終了するときに入れ替える新しい版。
#[derive(Debug)]
pub struct Staged {
    /// 新しいアプリが入った作業用のフォルダ。
    pub work: PathBuf,
    /// 入れ替える、今のアプリ。
    pub app: PathBuf,
}

/// 入れ替えられる、今動いているアプリ。自動では入れ替えられない環境なら None。
pub fn target() -> Option<PathBuf> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return None;
    }
    installed(&std::env::current_exe().ok()?, &dirs::home_dir()?)
}

/// ダウンロードしたフォルダや dmg から開いたものは、入れ替えても「アプリケーション」に入らないので除く。
fn installed(exe: &Path, home: &Path) -> Option<PathBuf> {
    let app = exe.ancestors().nth(3)?;
    let inside = exe.strip_prefix(app).ok()?.starts_with("Contents/MacOS");
    let bundle = app.extension().is_some_and(|e| e == "app");
    let placed = app.starts_with("/Applications") || app.starts_with(home.join("Applications"));
    (inside && bundle && placed).then(|| app.to_owned())
}

/// 新しい版をダウンロードし、`app` の隣に用意する。
pub fn fetch(repository: &str, version: &str, app: &Path) -> Option<Staged> {
    let work = app.parent()?.join(WORK);
    let mount = work.join("mount");
    // 前回、途中で終わっていたら片付ける。
    if mount.exists() {
        detach(&mount);
    }
    let _ = fs::remove_dir_all(&work);
    fs::create_dir(&work).ok()?;
    let staged = Staged { work, app: app.to_owned() };
    let ready = download(repository, version, &staged.work, &mount);
    if ready.is_none() {
        staged.discard();
        return None;
    }
    Some(staged)
}

fn download(repository: &str, version: &str, work: &Path, mount: &Path) -> Option<()> {
    let (image, new) = (work.join("memoris.dmg"), work.join(BUNDLE));
    run(Command::new("/usr/bin/curl")
        .args(["--fail", "--silent", "--location", "--proto", "=https"])
        // 途中で届かなくなったら、あきらめる。
        .args(["--connect-timeout", "15", "--speed-limit", "1000", "--speed-time", "30", "--output"])
        .arg(&image)
        .arg("--")
        .arg(format!("{repository}/releases/download/v{version}/memoris-macos-arm64.dmg")))?;
    fs::create_dir(mount).ok()?;
    let copied = run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-quiet", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"])
        .arg(mount)
        .arg(&image))
    .and_then(|()| run(Command::new("/usr/bin/ditto").arg(mount.join(BUNDLE)).arg(&new)));
    detach(mount);
    copied?;
    let _ = fs::remove_file(&image);
    (signed_by_us(&new) && version_of(&new)? == version).then_some(())
}

fn detach(mount: &Path) {
    let _ = run(Command::new("/usr/bin/hdiutil").args(["detach", "-quiet", "-force"]).arg(mount));
}

fn signed_by_us(app: &Path) -> bool {
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R", SIGNED_BY_US])
        .arg(app))
    .is_some()
}

fn version_of(app: &Path) -> Option<String> {
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(app.join("Contents/Info.plist"))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn run(command: &mut Command) -> Option<()> {
    let status = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
    status.ok()?.success().then_some(())
}

impl Staged {
    /// アプリを入れ替える。できなければ、元のアプリに戻す。
    pub fn put_in_place(self) -> io::Result<()> {
        let old = self.work.join("old.app");
        fs::rename(&self.app, &old)?;
        if let Err(e) = fs::rename(self.work.join(BUNDLE), &self.app) {
            // 戻せなかったときは、元のアプリが入った作業用のフォルダを消さずに残す。
            fs::rename(&old, &self.app)?;
            self.discard();
            return Err(e);
        }
        self.discard();
        Ok(())
    }

    pub fn discard(self) {
        let _ = fs::remove_dir_all(&self.work);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_only_an_app_in_applications() {
        let target = |exe: &str| installed(Path::new(exe), Path::new("/Users/a"));
        for app in ["/Applications/Memoris.app", "/Users/a/Applications/Memoris 2.app"] {
            assert_eq!(target(&format!("{app}/Contents/MacOS/memoris")), Some(app.into()));
        }
        for exe in [
            "/Users/a/Downloads/Memoris.app/Contents/MacOS/memoris",
            "/Volumes/Memoris/Memoris.app/Contents/MacOS/memoris",
            "/private/var/folders/x/AppTranslocation/y/d/Memoris.app/Contents/MacOS/memoris",
            "/Applications/memoris",
            "/Users/a/memo/target/release/memoris",
        ] {
            assert_eq!(target(exe), None, "{exe}");
        }
    }

    /// 今のアプリと、`new` なら新しいアプリも置く。
    fn staged(dir: &Path, new: bool) -> Staged {
        let staged = Staged { work: dir.join(WORK), app: dir.join(BUNDLE) };
        fs::create_dir_all(&staged.app).unwrap();
        fs::write(staged.app.join("v"), "old").unwrap();
        fs::create_dir_all(&staged.work).unwrap();
        if new {
            fs::create_dir(staged.work.join(BUNDLE)).unwrap();
            fs::write(staged.work.join(BUNDLE).join("v"), "new").unwrap();
        }
        staged
    }

    #[test]
    fn swaps_the_app_or_keeps_the_old_one() {
        for (new, want) in [(true, "new"), (false, "old")] {
            let dir = tempfile::tempdir().unwrap();
            assert_eq!(staged(dir.path(), new).put_in_place().is_ok(), new);
            assert_eq!(fs::read_to_string(dir.path().join(BUNDLE).join("v")).unwrap(), want);
            assert!(!dir.path().join(WORK).exists());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refuses_an_app_signed_by_someone_else() {
        let other = Path::new("/System/Applications/Calculator.app");
        assert!(run(Command::new("/usr/bin/codesign").arg("--verify").arg(other)).is_some());
        assert!(!signed_by_us(other));
    }
}
