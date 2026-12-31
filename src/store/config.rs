//! `config.toml`。設定の画面から書き換える。手で書いたコメントは残す。
use super::document::replace;
use super::names::stem_for;
use crate::sync::clean_url;
use std::io::{self, ErrorKind};
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::{env, fs};
use toml_edit::{DocumentMut, Item, TableLike, Value};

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
    /// 同期するサーバーの住所。`[sync]` の `url`。鍵はここに書かない。
    pub sync_url: Option<String>,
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
            sync_url: None,
        }
    }
}

/// 設定のファイルに書ける、今日のノートのフォルダか。
fn is_daily_name(name: &str) -> bool {
    Path::new(name).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
}

/// 画面で新しく決めてよい名前か。どの OS でも同じ名前で作れて、同期される名前だけにする。
pub fn is_new_daily_name(name: &str) -> bool {
    let portable = |part| match part {
        Component::Normal(part) => part.to_str().is_some_and(|part| stem_for(part).as_deref() == Some(part)),
        part => part == Component::CurDir,
    };
    // `\` は、Windows でだけ区切りになる。
    !name.is_empty() && !name.contains('\\') && Path::new(name).components().all(portable)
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
            sync_url: sync_url(&doc)?,
        };
        if !is_daily_name(&config.daily) {
            return Err("daily must be a folder inside the notes folder".into());
        }
        Ok(config)
    }

    /// 画面で変えられる設定。None は、書かずに既定に任せるもの。
    fn entries(&self) -> [(&'static str, Option<Value>); 16] {
        let text = |v: &Option<String>| v.as_ref().map(Value::from);
        [
            ("daily", Some(self.daily.as_str().into())),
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
            (SYNC_URL, text(&self.sync_url)),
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

    /// 同期のスレッドから呼ぶ。None なら、つないでいないことにする。
    pub fn set_sync_url(file: &Path, url: Option<&str>) -> io::Result<()> {
        write(file, [(SYNC_URL, url.map(Value::from))])
    }

    pub fn set_folder(file: &Path, folder: &Path) -> io::Result<()> {
        let folder = folder.to_str().ok_or(ErrorKind::InvalidFilename)?;
        write(file, [("folder", Some(folder.into()))])
    }
}

/// `[sync]` の `url` を指す名前。
const SYNC_URL: &str = "sync.url";

fn sync_url(doc: &DocumentMut) -> Result<Option<String>, String> {
    let Some(sync) = doc.get("sync") else { return Ok(None) };
    let sync = sync.as_table_like().ok_or("sync must be a section: [sync]")?;
    let Some(url) = sync.get("url") else { return Ok(None) };
    let url = url.as_str().ok_or("sync.url must be text in quotes")?;
    if url.trim().is_empty() {
        return Ok(None);
    }
    clean_url(url).map(Some).map_err(|_| "sync.url must be an https:// address".into())
}

/// `[sync]` の中のほかの項目とコメントは残す。何もなくなった `[sync]` は消す。
fn write_sync_url(doc: &mut DocumentMut, value: Option<Value>) -> io::Result<()> {
    let sync = doc.entry("sync").or_insert_with(toml_edit::table);
    let sync = sync.as_table_like_mut().ok_or(ErrorKind::InvalidData)?;
    match value {
        Some(value) => set(sync, "url", value),
        None => {
            sync.remove("url");
            if sync.is_empty() {
                remove_sync(doc);
            }
        }
    }
    Ok(())
}

/// 見出しの上に書いたコメントは、ファイルの終わりに移して残す。
fn remove_sync(doc: &mut DocumentMut) {
    let Some(Item::Table(table)) = doc.remove("sync") else { return };
    let above = table.decor().prefix().and_then(|p| p.as_str()).unwrap_or_default();
    if above.contains('#') {
        let rest = doc.trailing().as_str().unwrap_or_default();
        doc.set_trailing(format!("{above}{rest}"));
    }
}

/// 値を置き換える。行の前と後ろのコメントは残す。
fn set(table: &mut dyn TableLike, key: &str, mut value: Value) {
    match table.get_mut(key) {
        Some(item) => {
            if let Some(old) = item.as_value() {
                *value.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(value);
        }
        None => {
            table.insert(key, Item::Value(value));
        }
    }
}

/// 値だけを置き換える。None なら消す。読めない設定ファイルは上書きしない。
fn write(file: &Path, entries: impl IntoIterator<Item = (&'static str, Option<Value>)>) -> io::Result<()> {
    // 画面と同期のスレッドの両方が書く。読んでから書くまでに間に入ると、片方の変更が消える
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let text = match fs::read_to_string(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        read => read?,
    };
    let mut doc: DocumentMut = text.parse().map_err(|e| io::Error::new(ErrorKind::InvalidData, e))?;
    for (key, value) in entries {
        if key == SYNC_URL {
            write_sync_url(&mut doc, value)?;
            continue;
        }
        match value {
            Some(value) => set(doc.as_table_mut(), key, value),
            None => {
                doc.remove(key);
            }
        }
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

    /// PC の設定に書ける名前は、前と変えない。
    #[test]
    fn daily_may_be_the_notes_folder_itself() {
        for (name, by_hand, typed) in [
            ("daily", true, true),
            ("メモ/日記", true, true),
            (".", true, true),
            ("", true, false),
            (".x", true, false),
            ("a/.x", true, false),
            ("../x", false, false),
            ("/x", false, false),
            // Windows では、ドライブの指定になる。
            ("a:b", !cfg!(windows), false),
            ("a\\nb", true, false),
        ] {
            assert_eq!(is_daily_name(name), by_hand, "{name:?}");
            assert_eq!(is_new_daily_name(name), typed, "{name:?}");
        }
    }

    #[test]
    fn a_changed_daily_folder_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let old = Config::default();
        Config { daily: "日記".into(), ..old.clone() }.save_changes(&old, &file).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap().matches("daily = \"日記\"\n").count(), 1);
        assert_eq!(Config::load(&file).unwrap().daily, "日記");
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

    /// `[sync]` の書き方が違っても読める。住所は整えて使う。
    #[test]
    fn the_sync_address_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for text in [
            "[sync]\nurl = \"https://memo.me.workers.dev\"\n",
            "sync = { url = \"https://memo.me.workers.dev\" }\n",
            "sync.url = \"https://memo.me.workers.dev\"\n",
            "[sync]\nurl = \"Memo.me.workers.dev/\"\n",
        ] {
            fs::write(&file, text).unwrap();
            let url = Config::load(&file).unwrap().sync_url;
            assert_eq!(url.as_deref(), Some("https://memo.me.workers.dev"), "{text}");
        }
        for text in ["", "[sync]\n", "[sync]\nurl = \"\"\n"] {
            fs::write(&file, text).unwrap();
            assert_eq!(Config::load(&file).unwrap().sync_url, None, "{text}");
        }
        for text in [
            "[sync]\nurl = 3\n",
            "[sync]\nurl = \"http://memo.me.workers.dev\"\n",
            "[sync]\nurl = \"メモ\"\n",
            "sync = \"https://memo.me.workers.dev\"\n",
            "[[sync]]\n",
        ] {
            fs::write(&file, text).unwrap();
            assert!(Config::load(&file).unwrap_err().contains("sync"), "{text}");
        }
    }

    /// `file` の住所を書き換えて、書いた中身を返す。
    fn set_sync_url(file: &Path, url: Option<&str>) -> String {
        let old = Config::load(file).unwrap();
        let new = Config { sync_url: url.map(str::to_owned), ..old.clone() };
        new.save_changes(&old, file).unwrap();
        assert_eq!(Config::load(file).unwrap(), new);
        fs::read_to_string(file).unwrap()
    }

    #[test]
    fn a_commented_sync_section_survives_other_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let section = "# 同期\n[sync] # 自分の\n# 住所\nurl = \"https://a.example.com\" # 家\nmine = 1\n";
        fs::write(&file, format!("font_size = 14\n\n{section}")).unwrap();
        let old = Config::load(&file).unwrap();
        Config { font_size: 20, spellcheck: false, ..old.clone() }.save_changes(&old, &file).unwrap();
        Config::set_folder(&file, Path::new("/n")).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.ends_with(&format!("\n\n{section}")), "{text}");
        let text = set_sync_url(&file, Some("https://b.example.com"));
        assert!(text.ends_with(&section.replace("//a.", "//b.")), "{text}");
    }

    #[test]
    fn the_sync_address_is_added_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        fs::write(&file, "font_size = 14\n").unwrap();
        let text = set_sync_url(&file, Some("https://a.example.com"));
        assert_eq!(text, "font_size = 14\n\n[sync]\nurl = \"https://a.example.com\"\n");
        assert_eq!(set_sync_url(&file, None), "font_size = 14\n");

        // 見出しの上のコメントは、区切りがなくなっても残す
        fs::write(&file, "# 自分用\n\n[sync]\nurl = \"https://a.example.com\"\n").unwrap();
        let text = set_sync_url(&file, None);
        assert!(text.contains("# 自分用") && !text.contains("sync"), "{text}");

        // 手で足したほかの項目があれば、区切りは残す
        fs::write(&file, "[sync]\nurl = \"https://a.example.com\"\n# 私の\nmine = 1\n").unwrap();
        assert_eq!(set_sync_url(&file, None), "[sync]\n# 私の\nmine = 1\n");
    }

    /// 1 行の書き方でも、書いた後に読める。ほかの項目は残る。
    #[test]
    fn inline_and_dotted_sync_addresses_stay_valid() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for (text, others) in [
            ("sync = { url = \"https://a.example.com\" }\n", false),
            ("sync = { url = \"https://a.example.com\", mine = 1 }\n", true),
            ("sync = { mine = 1 }\n", true),
            ("sync = {}\n", false),
            ("sync.url = \"https://a.example.com\"\n", false),
            ("sync.url = \"https://a.example.com\"\nsync.mine = 1\nfont_size = 14\n", true),
            ("sync.mine = 1\n", true),
            ("[sync.mine]\nx = 1\n", true),
        ] {
            fs::write(&file, text).unwrap();
            let written = set_sync_url(&file, Some("https://b.example.com"));
            assert_eq!(written.contains("mine"), others, "{text} → {written}");
            let removed = set_sync_url(&file, None);
            assert!(!removed.contains("url"), "{text} → {removed}");
            assert_eq!(removed.contains("mine"), others, "{text} → {removed}");
            assert_eq!(removed.contains("sync"), others, "{text} → {removed}");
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

    /// 画面と同期のスレッドが同時に書いても、どちらの変更も残る。
    #[test]
    fn settings_written_at_the_same_time_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for n in 0..40 {
            let url = format!("https://memo{n}.example.com");
            let old = Config::load(&file).unwrap();
            let new = Config { font_size: 10 + n % 20, ..old.clone() };
            std::thread::scope(|scope| {
                scope.spawn(|| Config::set_sync_url(&file, Some(&url)).unwrap());
                scope.spawn(|| new.save_changes(&old, &file).unwrap());
            });
            let now = Config::load(&file).unwrap();
            assert_eq!((now.font_size, now.sync_url), (new.font_size, Some(url)));
        }
        Config::set_sync_url(&file, None).unwrap();
        assert_eq!(Config::load(&file).unwrap().sync_url, None);
    }
}
