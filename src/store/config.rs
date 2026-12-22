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
    env::var_os("MEMO_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_default().join("memo"))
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
