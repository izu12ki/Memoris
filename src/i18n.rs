//! 画面の文言。言語を足すときは `Lang` と `words` に 1 つ足す。項目が抜けるとコンパイルできない。

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lang {
    Ja,
    En,
}

pub struct Words {
    pub today: &'static str,
    pub new_note: &'static str,
    pub open: &'static str,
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
    pub menu_file: &'static str,
    pub search: &'static str,
    pub no_hits: &'static str,
    pub more_hits: &'static str,
    pub menu_view: &'static str,
    pub toggle_sidebar: &'static str,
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
    pub config_error: &'static str,
    pub config_template: &'static str,
    pub image_failed: &'static str,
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
    pub delete_row: &'static str,
    pub close: &'static str,
    pub quit_title: &'static str,
    pub quit_anyway: &'static str,
    pub go_back: &'static str,
}

impl Lang {
    /// 優先順で最初に対応している言語。なければ英語。
    pub fn pick<S: AsRef<str>>(prefs: &[S]) -> Lang {
        let known = |p: &S| match p.as_ref().split(['-', '_']).next()?.to_ascii_lowercase().as_str() {
            "ja" => Some(Lang::Ja),
            "en" => Some(Lang::En),
            _ => None,
        };
        prefs.iter().find_map(known).unwrap_or(Lang::En)
    }

    /// 漢字の字形を決める言語。日本語・中国語・韓国語のどれも使わない人なら `None`。
    pub fn han<S: AsRef<str>>(self, prefs: &[S]) -> Option<&str> {
        if self == Lang::Ja {
            return Some("ja");
        }
        prefs.iter().map(AsRef::as_ref).find(|p| {
            let language = p.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
            ["ja", "zh", "ko"].contains(&language.as_str())
        })
    }

    pub fn words(self) -> &'static Words {
        match self {
            Lang::Ja => &JA,
            Lang::En => &EN,
        }
    }
}

const JA: Words = Words {
    today: "今日のノート",
    new_note: "新しいメモ",
    open: "開く…",
    recent: "最近開いたファイル",
    pinned: "ピン留め",
    pin: "ピン留めする",
    unpin: "ピン留めを外す",
    pin_failed: "ピン留めを変えられません",
    copy_path: "パスをコピー",
    reveal: if cfg!(target_os = "macos") { "Finder で表示" } else { "フォルダで表示" },
    choose_folder: "メモの保存先を変える…",
    settings: "設定を開く",
    copy_rich: "書式つきでコピー",
    paste_plain: "文字のまま貼り付け",
    bold: "太字",
    italic: "斜体",
    menu_file: "ファイル",
    search: "検索",
    no_hits: "見つかりません",
    more_hits: "ほかにもあります。言葉を足して絞り込んでください",
    menu_view: "表示",
    toggle_sidebar: "サイドバーを開閉",
    menu_format: "書式",
    body: "本文",
    characters: "文字",
    saved: "保存済み",
    unsaved: "未保存",
    welcome: "メモを置くフォルダを選んでください",
    welcome_detail: "メモはただの .md ファイルとして、このフォルダに保存します。Obsidian のフォルダも選べます。",
    use_folder: "このフォルダを使う",
    choose_other: "別のフォルダを選ぶ…",
    folder_missing: "メモのフォルダが見つかりません",
    save_failed: "保存できません。内容は残っています",
    open_failed: "開けません",
    not_utf8: "UTF-8 の文章ではないため開けません",
    conflict: "ほかのアプリでも変更されていました。手元の内容は控えに残しました",
    conflict_label: "競合",
    deleted: "このファイルは外で削除されました。入力するか別のメモに移ると、元の場所に作り直します。不要なら閉じてください",
    config_error: "設定ファイルを読めないため、既定の設定で動いています",
    config_template: "# Memoris の設定。保存して Memoris を開き直すと反映されます。\n\n# メモのフォルダ\n# folder = \"~/Documents/memo\"\n\n# デイリーノートの場所（メモのフォルダの中）\n# daily = \"daily\"\n\n# 表示言語（ja / en）。書かなければ OS に合わせます。\n# language = \"ja\"\n",
    image_failed: "画像を保存できません",
    cell: "表のセル",
    sort_up: "列で並べ替え（昇順）",
    sort_down: "列で並べ替え（降順）",
    add_left: "左に列を追加",
    add_right: "右に列を追加",
    move_left: "列を左に移動",
    move_right: "列を右に移動",
    align_left: "左揃え",
    align_center: "中央揃え",
    align_right: "右揃え",
    duplicate_column: "列を複製",
    delete_column: "列を削除",
    add_above: "上に行を追加",
    add_below: "下に行を追加",
    delete_row: "行を削除",
    close: "閉じる",
    quit_title: "保存できていない内容があります",
    quit_anyway: "保存せずに終了",
    go_back: "戻る",
};

const EN: Words = Words {
    today: "Today's note",
    new_note: "New note",
    open: "Open…",
    recent: "Recent files",
    pinned: "Pinned",
    pin: "Pin",
    unpin: "Unpin",
    pin_failed: "Couldn't change the pin",
    copy_path: "Copy path",
    reveal: if cfg!(target_os = "macos") { "Reveal in Finder" } else { "Show in folder" },
    choose_folder: "Change notes folder…",
    settings: "Open settings",
    copy_rich: "Copy with formatting",
    paste_plain: "Paste as plain text",
    bold: "Bold",
    italic: "Italic",
    menu_file: "File",
    search: "Search",
    no_hits: "No matches",
    more_hits: "There are more. Add words to narrow it down",
    menu_view: "View",
    toggle_sidebar: "Toggle sidebar",
    menu_format: "Format",
    body: "Note text",
    characters: "characters",
    saved: "Saved",
    unsaved: "Not saved",
    welcome: "Choose a folder for your notes",
    welcome_detail: "Notes are saved there as plain .md files. An Obsidian folder works too.",
    use_folder: "Use this folder",
    choose_other: "Choose another folder…",
    folder_missing: "Your notes folder can't be found",
    save_failed: "Couldn't save. Your text is still here",
    open_failed: "Couldn't open",
    not_utf8: "Can't open this file because it isn't UTF-8 text",
    conflict: "Another app also changed this note. Your version was kept in a copy",
    conflict_label: "conflict",
    deleted: "This file was deleted outside the app. Typing or leaving this note will create it again. Close this message if you don't need it",
    config_error: "The settings file can't be read, so default settings are in use",
    config_template: "# Settings for Memoris. Save this file and reopen Memoris to apply them.\n\n# Notes folder\n# folder = \"~/Documents/memo\"\n\n# Where daily notes go, inside the notes folder\n# daily = \"daily\"\n\n# Display language (ja / en). Follows the system if left out.\n# language = \"en\"\n",
    image_failed: "Couldn't save the image",
    cell: "Table cell",
    sort_up: "Sort by column (A to Z)",
    sort_down: "Sort by column (Z to A)",
    add_left: "Add column to the left",
    add_right: "Add column to the right",
    move_left: "Move column left",
    move_right: "Move column right",
    align_left: "Align left",
    align_center: "Align center",
    align_right: "Align right",
    duplicate_column: "Duplicate column",
    delete_column: "Delete column",
    add_above: "Add row above",
    add_below: "Add row below",
    delete_row: "Delete row",
    close: "Close",
    quit_title: "Some text hasn't been saved",
    quit_anyway: "Quit without saving",
    go_back: "Go back",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_order_and_falls_back_to_english() {
        assert_eq!(Lang::pick(&["fr-FR", "ja-JP", "en-US"]), Lang::Ja);
        assert_eq!(Lang::pick(&["en_GB", "ja"]), Lang::En);
        assert_eq!(Lang::pick(&["fr"]), Lang::En);
        assert_eq!(Lang::pick::<&str>(&[]), Lang::En);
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
        ] {
            assert_eq!(lang.han(prefs), want, "{lang:?} {prefs:?}");
        }
    }
}
