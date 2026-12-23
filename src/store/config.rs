//! `config.toml`。画面では編集せず、手で書き換えてもらう。
use super::document::replace;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::{env, fs};
use toml_edit::DocumentMut;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub folder: Option<PathBuf>,
    /// メモのフォルダの中の、デイリーノートの場所。
    pub daily: String,
    /// `ja` や `en`。なければ OS に合わせる。
    pub language: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config { folder: None, daily: "daily".into(), language: None }
    }
}

impl Config {
    pub fn load(file: &Path) -> Result<Config, String> {
        let text = match fs::read_to_string(file) {
            Ok(t) => t,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => return Err(e.to_string()),
        };
        let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
        let get = |key: &str| match doc.get(key) {
            None => Ok(None),
            Some(v) => v.as_str().map(|s| Some(s.to_owned())).ok_or(format!("{key} must be text in quotes")),
        };
        let mut config = Config {
            folder: get("folder")?.map(expand_home),
            language: get("language")?,
            ..Config::default()
        };
        if let Some(daily) = get("daily")? {
            if !Path::new(&daily).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
            {
                return Err("daily must be a folder inside the notes folder".into());
            }
            config.daily = daily;
        }
        Ok(config)
    }
    pub fn set_folder(file: &Path, folder: &Path) -> io::Result<()> {
        let text = match fs::read_to_string(file) {
            Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
            read => read?,
        };
        let mut doc: DocumentMut = text.parse().map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
        let folder = folder.to_str().ok_or(ErrorKind::InvalidFilename)?;
        doc["folder"] = toml_edit::value(folder);
        fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
        replace(file, doc.to_string().as_bytes())
    }
}

fn expand_home(path: String) -> PathBuf {
    match (path.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

/// 設定と履歴の置き場所。
pub fn config_dir() -> PathBuf {
    if let Some(dir) = env::var_os("MEMORIS_CONFIG_DIR") {
        return dir.into();
    }
    let base = dirs::config_dir().unwrap_or_default();
    carry_over(base.join("memo"), base.join("memoris"))
}

/// 前の名前（memo）の設定を、最初の一度だけ新しい場所に写す。写せなければ前の場所を使い続ける。
fn carry_over(old: PathBuf, new: PathBuf) -> PathBuf {
    let ours = ["config.toml", "recent.txt"].iter().any(|f| old.join(f).is_file());
    if new.exists() || !ours {
        return new;
    }
    // 途中で止まっても半端な設定を使わないよう、別名で写してから名前を変える。
    let tmp = new.with_file_name(format!(".memoris-{}", std::process::id()));
    let copied = copy_files(&old, &tmp).and_then(|()| fs::rename(&tmp, &new));
    if copied.is_ok() {
        return new;
    }
    let _ = fs::remove_dir_all(&tmp);
    old
}

fn copy_files(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let file = entry?.path();
        if let (true, Some(name)) = (file.is_file(), file.file_name()) {
            fs::copy(&file, to.join(name))?;
        }
    }
    Ok(())
}

pub fn default_folder() -> PathBuf {
    dirs::document_dir().or_else(dirs::home_dir).unwrap_or_default().join("memo")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        assert_eq!(Config::load(&file).unwrap(), Config::default());
        fs::write(&file, "folder = \"/n\"\ndaily = \"日記\"\nlanguage = \"en\"\n").unwrap();
        let want = Config { folder: Some("/n".into()), daily: "日記".into(), language: Some("en".into()) };
        assert_eq!(Config::load(&file).unwrap(), want);
        fs::write(&file, "folder = \"~/n\"\n").unwrap();
        assert_eq!(Config::load(&file).unwrap().folder, Some(dirs::home_dir().unwrap().join("n")));
        fs::write(&file, "daily = \"a\"\nfolder = \n").unwrap();
        assert!(Config::load(&file).unwrap_err().contains("line 2"));
        fs::write(&file, "folder = 3\n").unwrap();
        assert!(Config::load(&file).unwrap_err().contains("folder"));
    }

    /// `daily` は必ずメモのフォルダの中。
    #[test]
    fn daily_must_stay_inside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for bad in ["../x", "/x"] {
            fs::write(&file, format!("daily = \"{bad}\"\n")).unwrap();
            assert!(Config::load(&file).unwrap_err().contains("daily"), "{bad}");
        }
    }

    /// 改名の前の設定とピン留めを引き継ぎ、二度目からは新しい方だけを使う。
    #[test]
    fn settings_carry_over_from_the_old_name() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("memo"), dir.path().join("memoris"));
        assert_eq!(carry_over(old.clone(), new.clone()), new);
        assert!(!new.exists(), "前の設定がなければ何も作らない");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("other"), "").unwrap();
        assert_eq!(carry_over(old.clone(), new.clone()), new);
        assert!(!new.exists(), "同じ名前のほかのアプリの設定は写さない");

        fs::write(old.join("config.toml"), "folder = \"/n\"\n").unwrap();
        fs::write(old.join("pinned.txt"), "/n/a.md\n").unwrap();
        assert_eq!(carry_over(old.clone(), new.clone()), new);
        assert_eq!(Config::load(&new.join("config.toml")).unwrap().folder, Some("/n".into()));
        assert_eq!(fs::read_to_string(new.join("pinned.txt")).unwrap(), "/n/a.md\n");
        assert!(old.join("config.toml").exists(), "前の設定は残す");

        fs::write(new.join("pinned.txt"), "").unwrap();
        carry_over(old, new.clone());
        assert_eq!(fs::read_to_string(new.join("pinned.txt")).unwrap(), "", "上書きしない");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "途中のフォルダを残さない");
    }

    #[test]
    fn set_folder_keeps_comments() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new").join("config.toml");
        Config::set_folder(&file, Path::new("/first")).unwrap();
        fs::write(&file, "# メモ\ndaily = \"日記\"\n").unwrap();
        Config::set_folder(&file, Path::new("/ノート")).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# メモ\ndaily = \"日記\"\n"), "{text}");
        assert_eq!(Config::load(&file).unwrap().folder, Some("/ノート".into()));
    }

    #[test]
    fn set_folder_refuses_to_overwrite_a_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        fs::write(&file, "daily = \n").unwrap();
        assert!(Config::set_folder(&file, Path::new("/n")).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "daily = \n");
    }
}
