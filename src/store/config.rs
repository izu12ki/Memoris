//! `config.toml`。設定の画面から書き換える。手で書いたコメントは残す。
use super::document::replace;
use std::io::{self, ErrorKind};
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};
use std::{env, fs};
use toml_edit::{DocumentMut, Value};

/// 明暗。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scheme {
    System,
    Light,
    Dark,
}

impl Scheme {
    pub const ALL: [Scheme; 3] = [Scheme::System, Scheme::Light, Scheme::Dark];

    pub fn name(self) -> &'static str {
        match self {
            Scheme::System => "system",
            Scheme::Light => "light",
            Scheme::Dark => "dark",
        }
    }
}

/// 選べるアクセントカラー。並びは Rune の色の番号と同じ。
pub const ACCENTS: [&str; 6] = ["blue", "purple", "pink", "orange", "green", "graphite"];
pub const FONT_SIZES: RangeInclusive<u8> = 10..=32;
pub const INDENT_WIDTHS: RangeInclusive<u8> = 1..=8;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub folder: Option<PathBuf>,
    /// メモのフォルダの中の、デイリーノートの場所。
    pub daily: String,
    /// `ja` や `en`。なければ OS に合わせる。
    pub language: Option<String>,
    /// 起動したときに、新しい版があるか確かめる。
    pub check_updates: bool,
    pub appearance: Scheme,
    /// `ACCENTS` の番号。
    pub accent: usize,
    /// 書体の名前。なければ既定の書体。
    pub interface_font: Option<String>,
    pub text_font: Option<String>,
    pub mono_font: Option<String>,
    pub font_size: u8,
    pub spellcheck: bool,
    pub pair_brackets: bool,
    pub pair_markdown: bool,
    /// Tab で字下げするとき、空白ではなくタブを入れる。
    pub indent_with_tabs: bool,
    /// タブ 1 つを、空白いくつ分の幅で見せるか。
    pub indent_width: u8,
    /// ほかのアプリを使っていても、手前に表示する。
    pub float_on_top: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            folder: None,
            daily: "daily".into(),
            language: None,
            check_updates: true,
            appearance: Scheme::System,
            accent: 0,
            interface_font: None,
            text_font: None,
            mono_font: None,
            font_size: 16,
            spellcheck: true,
            pair_brackets: true,
            pair_markdown: true,
            indent_with_tabs: true,
            indent_width: 4,
            float_on_top: false,
        }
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
        let on = |key: &str, default: bool| match doc.get(key) {
            None => Ok(default),
            Some(v) => v.as_bool().ok_or(format!("{key} must be true or false")),
        };
        let number = |key: &str, default: u8, range: RangeInclusive<u8>| match doc.get(key) {
            None => Ok(default),
            Some(v) => v
                .as_integer()
                .and_then(|n| u8::try_from(n).ok())
                .filter(|n| range.contains(n))
                .ok_or(format!("{key} must be a number from {} to {}", range.start(), range.end())),
        };
        let one_of = |key: &str, names: &[&str], default: usize| match get(key)? {
            None => Ok(default),
            Some(v) => names
                .iter()
                .position(|n| *n == v)
                .ok_or_else(|| format!("{key} must be one of: {}", names.join(", "))),
        };
        let font = |key: &str| get(key).map(|f| f.filter(|name| !name.trim().is_empty()));
        let default = Config::default();
        let config = Config {
            folder: get("folder")?.map(expand_home),
            daily: get("daily")?.unwrap_or(default.daily),
            language: get("language")?,
            check_updates: on("check_updates", default.check_updates)?,
            appearance: Scheme::ALL[one_of("appearance", &Scheme::ALL.map(Scheme::name), 0)?],
            accent: one_of("accent", &ACCENTS, default.accent)?,
            interface_font: font("interface_font")?,
            text_font: font("text_font")?,
            mono_font: font("mono_font")?,
            font_size: number("font_size", default.font_size, FONT_SIZES)?,
            spellcheck: on("spellcheck", default.spellcheck)?,
            pair_brackets: on("pair_brackets", default.pair_brackets)?,
            pair_markdown: on("pair_markdown", default.pair_markdown)?,
            indent_with_tabs: on("indent_with_tabs", default.indent_with_tabs)?,
            indent_width: number("indent_width", default.indent_width, INDENT_WIDTHS)?,
            float_on_top: on("float_on_top", default.float_on_top)?,
        };
        let inside = |c| matches!(c, Component::Normal(_) | Component::CurDir);
        if !Path::new(&config.daily).components().all(inside) {
            return Err("daily must be a folder inside the notes folder".into());
        }
        Ok(config)
    }

    /// 画面で変えられる設定。None は、書かずに既定に任せるもの。
    fn entries(&self) -> [(&'static str, Option<Value>); 14] {
        let text = |v: &Option<String>| v.as_ref().map(Value::from);
        [
            ("language", text(&self.language)),
            ("check_updates", Some(self.check_updates.into())),
            ("appearance", Some(self.appearance.name().into())),
            ("accent", Some(ACCENTS[self.accent].into())),
            ("interface_font", text(&self.interface_font)),
            ("text_font", text(&self.text_font)),
            ("mono_font", text(&self.mono_font)),
            ("font_size", Some(i64::from(self.font_size).into())),
            ("spellcheck", Some(self.spellcheck.into())),
            ("pair_brackets", Some(self.pair_brackets.into())),
            ("pair_markdown", Some(self.pair_markdown.into())),
            ("indent_with_tabs", Some(self.indent_with_tabs.into())),
            ("indent_width", Some(i64::from(self.indent_width).into())),
            ("float_on_top", Some(self.float_on_top.into())),
        ]
    }

    /// `old` から変わった設定だけを書く。
    pub fn save_changes(&self, old: &Config, file: &Path) -> io::Result<()> {
        let same = |a: &Option<Value>, b: &Option<Value>| {
            a.as_ref().map(Value::to_string) == b.as_ref().map(Value::to_string)
        };
        let changed = self.entries().into_iter().zip(old.entries());
        write(file, changed.filter(|(new, old)| !same(&new.1, &old.1)).map(|(new, _)| new))
    }

    pub fn set_folder(file: &Path, folder: &Path) -> io::Result<()> {
        let folder = folder.to_str().ok_or(ErrorKind::InvalidFilename)?;
        write(file, [("folder", Some(folder.into()))])
    }
}

/// 値だけを置き換える。None なら消す。読めない設定ファイルは上書きしない。
fn write(file: &Path, entries: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> io::Result<()> {
    let text = match fs::read_to_string(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        read => read?,
    };
    let mut doc: DocumentMut = text.parse().map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
    for (key, value) in entries {
        let Some(mut value) = value else {
            doc.remove(key);
            continue;
        };
        // 行の後ろのコメントを残す。
        if let Some(old) = doc.get(key).and_then(|v| v.as_value()) {
            *value.decor_mut() = old.decor().clone();
        }
        doc[key] = toml_edit::Item::Value(value);
    }
    fs::create_dir_all(file.parent().unwrap_or(Path::new("")))?;
    replace(file, doc.to_string().as_bytes())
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
        let want = Config {
            folder: Some("/n".into()),
            daily: "日記".into(),
            language: Some("en".into()),
            ..Config::default()
        };
        assert_eq!(Config::load(&file).unwrap(), want);
        fs::write(&file, "folder = \"~/n\"\n").unwrap();
        assert_eq!(Config::load(&file).unwrap().folder, Some(dirs::home_dir().unwrap().join("n")));
        fs::write(&file, "daily = \"a\"\nfolder = \n").unwrap();
        assert!(Config::load(&file).unwrap_err().contains("line 2"));
        fs::write(&file, "folder = 3\n").unwrap();
        assert!(Config::load(&file).unwrap_err().contains("folder"));
    }

    #[test]
    fn changed_settings_are_written_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        fs::write(&file, "# 自分用\nfolder = \"/n\"\nfont_size = 14 # 小さめ\nlanguage = \"en\"\n").unwrap();
        let old = Config::load(&file).unwrap();
        let new = Config {
            language: None,
            appearance: Scheme::Dark,
            accent: 4,
            text_font: Some("Hiragino \"Sans\"".into()),
            font_size: 20,
            spellcheck: false,
            indent_width: 2,
            ..old.clone()
        };
        new.save_changes(&old, &file).unwrap();
        assert_eq!(Config::load(&file).unwrap(), new);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# 自分用\nfolder = \"/n\"\nfont_size = 20 # 小さめ\n"), "{text}");
        assert!(!text.contains("pair_brackets"), "変えていないものは書かない: {text}");
    }

    #[test]
    fn bad_values_name_the_setting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for (line, key) in [
            ("font_size = 200", "font_size"),
            ("indent_width = 0", "indent_width"),
            ("spellcheck = \"yes\"", "spellcheck"),
            ("appearance = \"blue\"", "appearance"),
            ("accent = \"red\"", "accent"),
        ] {
            fs::write(&file, line).unwrap();
            assert!(Config::load(&file).unwrap_err().contains(key), "{line}");
        }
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
