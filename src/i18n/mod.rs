//! 画面の文言。言語を足すときは 言語のファイルを作り、`Lang` に 1 つ足す。項目が抜けるとコンパイルできない。

mod de;
mod en;
mod es;
mod fr;
mod ja;
mod ko;
mod pt_br;
mod zh_hans;
mod zh_hant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lang {
    En,
    Ja,
    ZhHans,
    ZhHant,
    Ko,
    Es,
    Fr,
    De,
    PtBr,
}

pub struct Words {
    pub today: &'static str,
    pub new_note: &'static str,
    /// 新しいメモの見出し。後ろに番号を付ける。
    pub untitled: &'static str,
    /// メモを探して開く。
    pub open: &'static str,
    /// ファイルを選んで開く。
    pub open_other: &'static str,
    pub go_to_note: &'static str,
    pub create_note: &'static str,
    /// 前に見ていたメモに戻る。
    pub go_back_note: &'static str,
    pub go_forward: &'static str,
    pub recent: &'static str,
    pub pinned: &'static str,
    pub pin: &'static str,
    pub unpin: &'static str,
    pub pin_failed: &'static str,
    pub copy_path: &'static str,
    /// ファイルの置き場所を、OS のファイル管理アプリで見せる。
    pub reveal: &'static str,
    pub choose_folder: &'static str,
    pub settings: &'static str,
    pub copy_rich: &'static str,
    pub paste_plain: &'static str,
    pub bold: &'static str,
    pub italic: &'static str,
    pub link: &'static str,
    pub task: &'static str,
    pub delete_line: &'static str,
    pub emoji: &'static str,
    pub emoji_search: &'static str,
    pub no_emoji: &'static str,
    /// 絵文字の分類。最初は、最近使ったもの。
    pub emoji_groups: [&'static str; 9],
    pub shortcuts: &'static str,
    /// キーと動き。README の表と同じ。
    pub shortcut_list: [(&'static str, &'static str); 29],
    pub menu_file: &'static str,
    pub search: &'static str,
    /// 開いているメモの中の検索。
    pub find: &'static str,
    pub find_next: &'static str,
    pub find_previous: &'static str,
    pub replace_in_note: &'static str,
    pub replacement: &'static str,
    pub replace: &'static str,
    pub replace_all: &'static str,
    /// 数の後に続ける。
    pub replaced: &'static str,
    pub no_hits: &'static str,
    pub more_hits: &'static str,
    pub menu_view: &'static str,
    pub toggle_sidebar: &'static str,
    /// ほかのアプリより手前に表示する。
    pub float_on_top: &'static str,
    pub menu_format: &'static str,
    pub body: &'static str,
    pub characters: &'static str,
    pub saved: &'static str,
    pub unsaved: &'static str,
    pub welcome: &'static str,
    pub welcome_detail: &'static str,
    pub use_folder: &'static str,
    pub choose_other: &'static str,
    pub folder_missing: &'static str,
    pub save_failed: &'static str,
    pub open_failed: &'static str,
    pub not_utf8: &'static str,
    pub conflict: &'static str,
    /// 競合の控えのファイル名に入れる言葉。
    pub conflict_label: &'static str,
    pub deleted: &'static str,
    pub removed_elsewhere: &'static str,
    /// `{n}` は件数。画像も数える。
    pub many_gone: &'static str,
    pub delete_everywhere: &'static str,
    pub restore_from_server: &'static str,
    pub key_not_forgotten: &'static str,
    pub config_error: &'static str,
    pub config_template: &'static str,
    pub image_failed: &'static str,
    pub copy_image: &'static str,
    pub image_not_copied: &'static str,
    pub cell: &'static str,
    pub sort_up: &'static str,
    pub sort_down: &'static str,
    pub add_left: &'static str,
    pub add_right: &'static str,
    pub move_left: &'static str,
    pub move_right: &'static str,
    pub align_left: &'static str,
    pub align_center: &'static str,
    pub align_right: &'static str,
    pub duplicate_column: &'static str,
    pub delete_column: &'static str,
    pub add_above: &'static str,
    pub add_below: &'static str,
    pub move_up: &'static str,
    pub move_down: &'static str,
    pub duplicate_row: &'static str,
    pub delete_row: &'static str,
    pub close: &'static str,
    pub quit_title: &'static str,
    pub quit_anyway: &'static str,
    pub go_back: &'static str,
    pub language_name: &'static str,
    pub settings_title: &'static str,
    pub follow_system: &'static str,
    pub general: &'static str,
    pub appearance: &'static str,
    pub editor: &'static str,
    pub version: &'static str,
    pub new_version: &'static str,
    pub not_published: &'static str,
    pub checking: &'static str,
    pub up_to_date: &'static str,
    pub check_failed: &'static str,
    pub check_now: &'static str,
    pub download: &'static str,
    pub update: &'static str,
    pub updating: &'static str,
    pub update_failed: &'static str,
    pub changelog: &'static str,
    pub check_updates: &'static str,
    pub check_updates_detail: &'static str,
    pub language: &'static str,
    pub notes_folder: &'static str,
    pub change: &'static str,
    pub settings_file: &'static str,
    pub settings_file_detail: &'static str,
    pub open_file: &'static str,
    pub color_scheme: &'static str,
    pub light: &'static str,
    pub dark: &'static str,
    pub accent: &'static str,
    pub default_font: &'static str,
    pub current_font: &'static str,
    pub use_default_font: &'static str,
    pub font_name: &'static str,
    pub no_fonts: &'static str,
    pub back: &'static str,
    pub text_font: &'static str,
    pub text_font_detail: &'static str,
    pub mono_font: &'static str,
    pub mono_font_detail: &'static str,
    pub interface_font: &'static str,
    pub interface_font_detail: &'static str,
    pub font_size: &'static str,
    pub font_size_detail: &'static str,
    pub spellcheck: &'static str,
    pub spellcheck_detail: &'static str,
    pub pair_brackets: &'static str,
    pub pair_brackets_detail: &'static str,
    pub pair_markdown: &'static str,
    pub pair_markdown_detail: &'static str,
    pub indent_with_tabs: &'static str,
    pub indent_with_tabs_detail: &'static str,
    pub indent_width: &'static str,
    pub indent_width_detail: &'static str,
    pub config_not_saved: &'static str,
    /// 並びは `ACCENTS` と同じ。
    pub accents: [&'static str; 6],
}

impl Lang {
    /// 設定の画面に出す順。
    pub const ALL: [Lang; 9] =
        [Lang::En, Lang::Ja, Lang::ZhHans, Lang::ZhHant, Lang::Ko, Lang::Es, Lang::Fr, Lang::De, Lang::PtBr];

    /// 設定ファイルに書く名前。
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Ja => "ja",
            Lang::ZhHans => "zh-Hans",
            Lang::ZhHant => "zh-Hant",
            Lang::Ko => "ko",
            Lang::Es => "es",
            Lang::Fr => "fr",
            Lang::De => "de",
            Lang::PtBr => "pt-BR",
        }
    }

    /// 優先順で最初に対応している言語。なければ英語。
    pub fn pick<S: AsRef<str>>(prefs: &[S]) -> Lang {
        prefs.iter().find_map(|p| Lang::known(p.as_ref())).unwrap_or(Lang::En)
    }

    /// `zh-Hant-TW` や `zh_TW.UTF-8` のような名前を読む。
    fn known(name: &str) -> Option<Lang> {
        let name = name.to_ascii_lowercase();
        let mut parts = name.split(['-', '_', '.', '@']);
        Some(match parts.next()? {
            "en" => Lang::En,
            "ja" => Lang::Ja,
            // 文字の指定を優先し、なければ地域で決める。
            "zh" => match parts.find(|p| ["hans", "hant", "tw", "hk", "mo"].contains(p)) {
                None | Some("hans") => Lang::ZhHans,
                Some(_) => Lang::ZhHant,
            },
            "ko" => Lang::Ko,
            "es" => Lang::Es,
            "fr" => Lang::Fr,
            "de" => Lang::De,
            "pt" => Lang::PtBr,
            _ => return None,
        })
    }

    /// 漢字の字形を決める言語。日本語・中国語・韓国語のどれも使わない人なら `None`。
    pub fn han<S: AsRef<str>>(self, prefs: &[S]) -> Option<&str> {
        if matches!(self, Lang::Ja | Lang::ZhHans | Lang::ZhHant | Lang::Ko) {
            return Some(self.code());
        }
        prefs.iter().map(AsRef::as_ref).find(|p| {
            let language = p.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
            ["ja", "zh", "ko"].contains(&language.as_str())
        })
    }

    pub fn words(self) -> &'static Words {
        match self {
            Lang::En => &en::WORDS,
            Lang::Ja => &ja::WORDS,
            Lang::ZhHans => &zh_hans::WORDS,
            Lang::ZhHant => &zh_hant::WORDS,
            Lang::Ko => &ko::WORDS,
            Lang::Es => &es::WORDS,
            Lang::Fr => &fr::WORDS,
            Lang::De => &de::WORDS,
            Lang::PtBr => &pt_br::WORDS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 画面の一覧と README の表を、同じ内容に保つ。
    #[test]
    fn shortcuts_match_the_readme() {
        for (words, readme) in [
            (Lang::Ja.words(), include_str!("../../README.ja.md")),
            (Lang::En.words(), include_str!("../../README.md")),
        ] {
            let readme = readme.replace(['\r', '`'], "");
            let table = readme.split("\n|---|---|\n").nth(1).unwrap().split("\n\n").next().unwrap();
            let want: Vec<String> =
                words.shortcut_list.iter().map(|(keys, action)| format!("| {keys} | {action} |")).collect();
            assert_eq!(table.lines().collect::<Vec<_>>(), want);
        }
    }

    #[test]
    fn follows_the_order_and_falls_back_to_english() {
        assert_eq!(Lang::pick(&["it-IT", "ja-JP", "en-US"]), Lang::Ja);
        assert_eq!(Lang::pick(&["en_GB", "ja"]), Lang::En);
        assert_eq!(Lang::pick(&["it"]), Lang::En);
        assert_eq!(Lang::pick::<&str>(&[]), Lang::En);
    }

    #[test]
    fn regions_and_scripts_choose_the_language() {
        for (name, want) in [
            ("zh", Lang::ZhHans),
            ("zh-CN", Lang::ZhHans),
            ("zh-Hans-HK", Lang::ZhHans),
            ("zh-TW", Lang::ZhHant),
            ("zh_HK.UTF-8", Lang::ZhHant),
            ("zh-Hant-CN", Lang::ZhHant),
            ("ko_KR.UTF-8", Lang::Ko),
            ("es-419", Lang::Es),
            ("fr-CA", Lang::Fr),
            ("de-AT", Lang::De),
            ("pt-PT", Lang::PtBr),
            ("pt-br", Lang::PtBr),
        ] {
            assert_eq!(Lang::pick(&[name]), want, "{name}");
        }
        for lang in Lang::ALL {
            assert_eq!(Lang::pick(&[lang.code()]), lang);
        }
    }

    /// 訳すときに、キーや設定ファイルの書き方を壊していないかを見る。
    #[test]
    fn every_language_keeps_the_keys_and_the_settings() {
        let codes = Lang::ALL.map(Lang::code).join(" / ");
        for lang in Lang::ALL {
            let w = lang.words();
            for (n, ((keys, _), (want, _))) in
                w.shortcut_list.iter().zip(Lang::En.words().shortcut_list).enumerate()
            {
                // 「クリック」と「表の中」だけは訳す。
                let symbol = |s: &str| s.chars().next();
                assert!(
                    *keys == want || ([16, 25].contains(&n) && symbol(keys) == symbol(want)),
                    "{lang:?} {keys}"
                );
            }
            assert!(w.config_template.contains(&codes), "{lang:?}");
            assert_eq!(w.many_gone.matches("{n}").count(), 1, "{lang:?}");
            // 印を外した行が、そのまま設定として読める。
            let settings: String = w
                .config_template
                .lines()
                .filter_map(|l| l.strip_prefix("# ").filter(|l| l.contains(" = \"")))
                .map(|l| format!("{l}\n"))
                .collect();
            let settings: toml_edit::DocumentMut = settings.parse().unwrap();
            assert_eq!(settings["language"].as_str(), Some(lang.code()));
            assert!(settings.contains_key("folder") && settings.contains_key("daily"), "{lang:?}");
        }
    }

    /// 画面が英語でも、漢字は使う人の言語の字形で出す。
    #[test]
    fn han_characters_follow_the_readers_language() {
        for (lang, prefs, want) in [
            (Lang::En, &["en-JP", "ja-JP"][..], Some("ja-JP")),
            (Lang::En, &["en-US", "zh-Hant-TW", "ja-JP"], Some("zh-Hant-TW")),
            (Lang::En, &["en-US", "ko_KR"], Some("ko_KR")),
            (Lang::Ja, &["en-US"], Some("ja")),
            (Lang::En, &["en-US", "fr-FR"], None),
            (Lang::ZhHans, &["ja-JP"], Some("zh-Hans")),
            (Lang::ZhHant, &["zh-TW"], Some("zh-Hant")),
            (Lang::Ko, &["ko-KR"], Some("ko")),
            (Lang::De, &["de-DE", "zh-CN"], Some("zh-CN")),
        ] {
            assert_eq!(lang.han(prefs), want, "{lang:?} {prefs:?}");
        }
    }
}
