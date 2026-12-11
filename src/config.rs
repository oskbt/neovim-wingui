//! 設定ファイル wingnvim.ini (GUI 自身の設定。nvim より先に読むので、起動時のフォント・窓の大きさや
//! タスクトレイ待機も決められる)。
//!
//! 場所: 環境変数 NVIMGUI_CONFIG があればそれ、なければ %USERPROFILE%\wingnvim.ini。
//! 書いていない項目は既定値。_vimrc の `set guifont=` などは起動後にこれを上書きする。
//! ここには Win32 を使わない部分 (解釈・ひな形) を置き、テストする。

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// [font] name: フォント名 (カンマ区切りで候補を並べられる。最初に見つかったもの)
    pub font: Option<String>,
    /// [font] size: ポイント
    pub size: Option<f32>,
    /// [font] wide: 全角文字のフォント (guifontwide)
    pub wide: Option<String>,
    /// [font] linespace: 行の間に足す px (linespace)
    pub linespace: f32,
    /// [font] wide_glyphs = double: 字形が全角幅なのに nvim が 1 桁と数える文字を、nvim に 2 桁と教える
    pub wide_double: bool,
    /// [font] keep_narrow: wide_glyphs = double でも 1 桁のままにする文字 (listchars に使う記号など)
    pub keep_narrow: String,
    /// [window] columns / lines: 起動時の大きさ (文字数)。なければ前回閉じたときの大きさ
    pub columns: Option<u32>,
    pub lines: Option<u32>,
    /// [tray] enabled: タスクトレイに待機して起動を速くする
    pub tray: bool,
    /// [tray] autostart: Windows の起動 (サインイン) 時にタスクトレイ待機を始める (enabled のときだけ)
    pub autostart: bool,
    /// [wsl] fix: WSL 上のファイルの補正 (LF・実行権限・シンボリックリンク)
    pub wsl_fix: bool,
    /// [keyboard] layout = us: Windows の配列設定に関係なく、キーの位置を US 配列として読む
    /// (日本語配列の設定のまま US キーボードを使うとき)。auto (既定) は Windows の配列に従う
    pub us_keyboard: bool,
    /// [ime] off_in_normal: 挿入・コマンドラインなどからノーマルモードなどに戻ったら IME を切る
    /// (gvim と同じ動き。既定 true)
    pub ime_off_in_normal: bool,
    /// [log] enabled: 動作の記録をファイルに追記する (不具合の調査用)
    pub log: bool,
    /// [log] file: 記録するファイル。なければ %TEMP%\wingnvim.log
    pub log_file: Option<String>,
    /// [gvimrc] file: GUI 用の設定ファイル。nvim の設定を読み終えたあとに読み込む ($MYGVIMRC にも入れる)
    pub gvimrc: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            font: None,
            size: None,
            wide: None,
            linespace: 0.0,
            wide_double: false,
            keep_narrow: String::new(),
            columns: None,
            lines: None,
            tray: false,
            autostart: false,
            wsl_fix: true,
            us_keyboard: false,
            ime_off_in_normal: true,
            log: false,
            log_file: None,
            gvimrc: None,
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

impl Config {
    /// ini を解釈する。分からない行・値は無視し、警告として返す (行番号付き)
    pub fn parse(text: &str) -> (Config, Vec<String>) {
        let mut c = Config::default();
        let mut warn = Vec::new();
        let mut section = String::new();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim().trim_start_matches('\u{feff}');
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(s) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = s.trim().to_ascii_lowercase();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                warn.push(format!("{} 行目: 「キー = 値」ではない: {line}", i + 1));
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            // 値の後ろの ; コメントは取り除く (フォント名に ; は使わない前提)
            let v = v.split(" ;").next().unwrap_or("").trim().trim_matches('"');
            let ok = match (section.as_str(), key.as_str()) {
                ("font", "name") => {
                    c.font = (!v.is_empty()).then(|| v.to_string());
                    true
                }
                ("font", "size") => v.parse::<f32>().ok().filter(|s| *s > 0.0).map(|s| c.size = Some(s)).is_some(),
                ("font", "wide") => {
                    c.wide = (!v.is_empty()).then(|| v.to_string());
                    true
                }
                ("font", "wide_glyphs") => match v.to_ascii_lowercase().as_str() {
                    "fit" => {
                        c.wide_double = false;
                        true
                    }
                    "double" => {
                        c.wide_double = true;
                        true
                    }
                    _ => false,
                },
                ("font", "keep_narrow") => {
                    c.keep_narrow = v.to_string();
                    true
                }
                ("font", "linespace") => v.parse::<f32>().ok().filter(|s| (0.0..=100.0).contains(s)).map(|s| c.linespace = s).is_some(),
                ("window", "columns") => v.parse::<u32>().ok().filter(|n| *n >= 10).map(|n| c.columns = Some(n)).is_some(),
                ("window", "lines") => v.parse::<u32>().ok().filter(|n| *n >= 3).map(|n| c.lines = Some(n)).is_some(),
                ("tray", "enabled") => parse_bool(v).map(|b| c.tray = b).is_some(),
                ("tray", "autostart") => parse_bool(v).map(|b| c.autostart = b).is_some(),
                ("wsl", "fix") => parse_bool(v).map(|b| c.wsl_fix = b).is_some(),
                ("log", "enabled") => parse_bool(v).map(|b| c.log = b).is_some(),
                ("log", "file") => {
                    c.log_file = (!v.is_empty()).then(|| v.to_string());
                    true
                }
                ("gvimrc", "file") => {
                    c.gvimrc = (!v.is_empty()).then(|| v.to_string());
                    true
                }
                ("ime", "off_in_normal") => parse_bool(v).map(|b| c.ime_off_in_normal = b).is_some(),
                ("keyboard", "layout") => match v.to_ascii_lowercase().as_str() {
                    "auto" => {
                        c.us_keyboard = false;
                        true
                    }
                    "us" => {
                        c.us_keyboard = true;
                        true
                    }
                    _ => false,
                },
                _ => {
                    warn.push(format!("{} 行目: 知らない項目 [{section}] {key}", i + 1));
                    continue;
                }
            };
            if !ok {
                warn.push(format!("{} 行目: 値が正しくない: [{section}] {key} = {v}", i + 1));
            }
        }
        (c, warn)
    }

    /// 起動時のフォント (guifont 形式 "名前:h12,名前2:h12")。ini で何も指定がなければ None
    pub fn guifont(&self) -> Option<String> {
        if self.font.is_none() && self.size.is_none() {
            return None;
        }
        let size = self.size.map(|s| format!(":h{s}")).unwrap_or_default();
        let names = self.font.clone().unwrap_or_default();
        Some(names.split(',').map(|n| format!("{}{size}", n.trim())).collect::<Vec<_>>().join(","))
    }

    /// 記録するファイル ([log] file。なければ %TEMP%\wingnvim.log)。enabled に関係なく返す
    pub fn log_file_path(&self) -> std::path::PathBuf {
        match &self.log_file {
            Some(f) => f.into(),
            None => std::env::temp_dir().join("wingnvim.log"),
        }
    }

    /// Windows の起動時にトレイを始めるか (enabled でなければ autostart は意味がない)
    pub fn wants_autostart(&self) -> bool {
        self.tray && self.autostart
    }
}

pub const FILE_NAME: &str = "wingnvim.ini";
/// 1.0.7 までの名前 (neovim-wingui)。同じ場所にあれば新しい名前に変えて使う
const OLD_FILE_NAME: &str = "neovim-wingui.ini";

/// 設定ファイルの置き場所: 環境変数 NVIMGUI_CONFIG → exe と同じフォルダ (zip 版。あれば) →
/// %USERPROFILE% (インストーラー版。Program Files はユーザーが書き換えられないため)
pub fn path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("NVIMGUI_CONFIG") {
        return p.into();
    }
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(FILE_NAME)));
    choose_path(beside.as_deref(), dirs::home_dir().as_deref())
}

/// path の決め方 (テスト用に分けてある)
pub fn choose_path(beside_exe: Option<&std::path::Path>, home: Option<&std::path::Path>) -> std::path::PathBuf {
    if let Some(b) = beside_exe {
        migrate_old_name(b);
    }
    match beside_exe {
        Some(b) if b.is_file() => b.to_path_buf(),
        _ => {
            let p = home.unwrap_or(std::path::Path::new(".")).join(FILE_NAME);
            migrate_old_name(&p);
            p
        }
    }
}

/// p (新しい名前) がなく、同じフォルダに旧名の設定ファイルがあれば、新しい名前に変える
pub fn migrate_old_name(p: &std::path::Path) {
    if p.exists() {
        return;
    }
    if let Some(old) = p.parent().map(|d| d.join(OLD_FILE_NAME)).filter(|o| o.is_file()) {
        let _ = std::fs::rename(old, p);
    }
}

/// 既定値を書いた設定ファイル (assets/wingnvim.ini。zip・インストーラーに同梱するものと同じ)。
/// 改行は CRLF (メモ帳で開くため)
pub fn default_text() -> String {
    DEFAULT_INI.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// 設定ファイルがなければ既定値で作る。作ったら true
pub fn create_if_missing() -> bool {
    let p = path();
    !p.exists() && std::fs::write(&p, default_text()).is_ok()
}

/// 読む (なければ既定値)
pub fn load() -> (Config, Vec<String>) {
    let r = match std::fs::read_to_string(path()) {
        Ok(s) => Config::parse(&s),
        Err(_) => (Config::default(), Vec::new()),
    };
    // 読むたびに、記録の出力先を設定に合わせる (起動時・設定の読み直し)
    crate::set_log_target(&r.0);
    r
}

/// ini の [section] key を value にした全文を返す (インストーラーの「トレイに待機」など、ほかの行は変えない)。
/// 有効な行があればそれを、なければコメントになっている例 (`; key = ...`) を、それもなければ節の最後に足す。
/// 節がなければ末尾に足す。改行コード (CRLF / LF) は元に合わせる
pub fn set_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    let new_line = format!("{key} = {value}");
    let is_key = |l: &str, commented: bool| -> bool {
        let mut t = l.trim();
        if commented {
            let Some(r) = t.strip_prefix(';').or_else(|| t.strip_prefix('#')) else { return false };
            t = r.trim_start();
        }
        t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
    };
    // 対象の節の範囲 (見出しの次の行から、次の見出しの手前まで)
    let header = lines.iter().position(|l| {
        let t = l.trim().trim_start_matches('\u{feff}');
        t.strip_prefix('[').and_then(|s| s.strip_suffix(']')).is_some_and(|s| s.trim().eq_ignore_ascii_case(section))
    });
    match header {
        Some(h) => {
            let end = (h + 1..lines.len()).find(|&i| lines[i].trim().starts_with('[')).unwrap_or(lines.len());
            if let Some(i) = (h + 1..end).find(|&i| is_key(&lines[i], false)).or_else(|| (h + 1..end).find(|&i| is_key(&lines[i], true))) {
                lines[i] = new_line;
            } else {
                // 節の最後の空でない行の次に足す
                let at = (h + 1..end).rev().find(|&i| !lines[i].trim().is_empty()).map(|i| i + 1).unwrap_or(h + 1);
                lines.insert(at, new_line);
            }
        }
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.push(new_line);
        }
    }
    let mut out = lines.join(nl);
    out.push_str(nl);
    out
}

/// ini の [section] の範囲 (見出しの次の行から、次の見出しの手前まで)
fn section_range(lines: &[&str], section: &str) -> Option<(usize, usize)> {
    let h = lines.iter().position(|l| {
        let t = l.trim().trim_start_matches('\u{feff}');
        t.strip_prefix('[').and_then(|s| s.strip_suffix(']')).is_some_and(|s| s.trim().eq_ignore_ascii_case(section))
    })?;
    let end = (h + 1..lines.len()).find(|&i| lines[i].trim().starts_with('[')).unwrap_or(lines.len());
    Some((h + 1, end))
}

fn active_line(lines: &[&str], section: &str, key: &str) -> Option<usize> {
    let (a, b) = section_range(lines, section)?;
    (a..b).find(|&i| {
        let t = lines[i].trim();
        !t.starts_with(';') && !t.starts_with('#') && t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
    })
}

/// ini に書いてある [section] key の値 (コメントになっている行は数えない)。設定画面の表示用
pub fn get_value(text: &str, section: &str, key: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let i = active_line(&lines, section, key)?;
    let (_, v) = lines[i].split_once('=')?;
    Some(v.split(" ;").next().unwrap_or("").trim().trim_matches('"').to_string())
}

/// ini の [section] key の行をコメントにした全文を返す (書いていない状態 = 既定値に戻す)
pub fn unset_value(text: &str, section: &str, key: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.lines().collect();
    let Some(i) = active_line(&lines, section, key) else { return text.to_string() };
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    out[i] = format!("; {}", lines[i].trim());
    let mut t = out.join(nl);
    t.push_str(nl);
    t
}

/// 設定ファイルの [section] key を書き換える (なければひな形から作る)
pub fn write_value(section: &str, key: &str, value: &str) -> std::io::Result<()> {
    let p = path();
    let text = std::fs::read_to_string(&p).unwrap_or_else(|_| default_text());
    std::fs::write(&p, set_value(&text, section, key, value))
}

/// 既定値の設定ファイル (同梱するファイルをそのまま埋め込む)
pub const DEFAULT_INI: &str = include_str!("../assets/wingnvim.ini");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_and_unset_value() {
        let t = "[font]\r\n; size = 9\r\nsize = 12 ; pt\r\n[window]\r\n; columns = 120\r\n";
        assert_eq!(get_value(t, "font", "size").as_deref(), Some("12"));
        assert_eq!(get_value(t, "window", "columns"), None);
        assert_eq!(get_value(t, "window", "size"), None);
        let u = unset_value(t, "font", "size");
        assert_eq!(u, "[font]\r\n; size = 9\r\n; size = 12 ; pt\r\n[window]\r\n; columns = 120\r\n");
        assert_eq!(get_value(&u, "font", "size"), None);
        // 書いていない項目はそのまま
        assert_eq!(unset_value(t, "window", "columns"), t);
        // 消したあとに書くと、コメントの行が有効な行に戻る
        assert_eq!(get_value(&set_value(&u, "font", "size", "14"), "font", "size").as_deref(), Some("14"));
    }

    #[test]
    fn empty_is_default() {
        let (c, w) = Config::parse("");
        assert_eq!(c, Config::default());
        assert!(w.is_empty());
        assert!(!c.tray && c.wsl_fix);
        assert_eq!(c.guifont(), None);
    }

    #[test]
    fn default_ini_means_the_same_as_no_file() {
        // 同梱する既定値の ini は、ファイルがないときと同じ動きになる (書き間違いもない)
        let (c, w) = Config::parse(DEFAULT_INI);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(Config { font: None, size: None, ..c.clone() }, Config::default());
        // フォントは組み込みの既定 (Myrica M → Consolas → Courier New → MS Gothic) と同じ並び・サイズ
        let mut want = vec![crate::DEFAULT_FONT];
        want.extend(crate::render::Renderer::FALLBACK_FONTS);
        let names: Vec<&str> = c.font.as_deref().unwrap().split(',').map(|n| n.trim()).collect();
        assert_eq!(names, want);
        assert_eq!(c.size, Some(crate::DEFAULT_PT));
        // CRLF で書き出しても同じ
        assert_eq!(Config::parse(&default_text()).0, c);
        assert!(!default_text().replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn default_ini_commented_examples_are_valid() {
        // コメントになっている例 (columns / lines) の ; を外しても受け付けられる
        let text: String = DEFAULT_INI
            .lines()
            .map(|l| if l.starts_with("; ") && l.contains(" = ") { &l[2..] } else { l })
            .collect::<Vec<_>>()
            .join("\n");
        let (c, w) = Config::parse(&text);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((c.columns, c.lines), (Some(120), Some(40)));
    }

    #[test]
    fn config_path_prefers_file_beside_exe() {
        let dir = std::env::temp_dir().join(format!("nvimgui-cfgpath-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).unwrap();
        let beside = dir.join("app").join(FILE_NAME);
        let home = dir.join("home");
        // exe の隣になければホーム
        assert_eq!(choose_path(Some(&beside), Some(&home)), home.join(FILE_NAME));
        // あれば exe の隣 (zip 版)
        std::fs::write(&beside, "").unwrap();
        assert_eq!(choose_path(Some(&beside), Some(&home)), beside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_name_is_renamed() {
        let dir = std::env::temp_dir().join(format!("wingnvim-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join(OLD_FILE_NAME), dir.join(FILE_NAME));
        std::fs::write(&old, "[font]\nsize=14\n").unwrap();
        assert_eq!(choose_path(None, Some(&dir)), new);
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "[font]\nsize=14\n");
        // 新しい名前があれば旧名のファイルには触れない
        std::fs::write(&old, "old").unwrap();
        migrate_old_name(&new);
        assert!(old.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_example() {
        let (c, w) = Config::parse(
            "\u{feff}[Font]\nname = HackGen, Myrica M\nsize=13.5\nwide=\"BIZ UDゴシック\"\nlinespace = 2 ; 少し空ける\n\
             [window]\ncolumns=100\nlines=30\n[tray]\nenabled=on\nautostart=no\n[wsl]\nfix=0\n[Keyboard]\nlayout = US\n[IME]\noff_in_normal = off\n",
        );
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(c.guifont().as_deref(), Some("HackGen:h13.5,Myrica M:h13.5"));
        assert_eq!(c.wide.as_deref(), Some("BIZ UDゴシック"));
        assert_eq!(c.linespace, 2.0);
        assert_eq!((c.columns, c.lines), (Some(100), Some(30)));
        assert!(c.tray && !c.autostart && !c.wants_autostart());
        assert!(!c.wsl_fix);
        assert!(c.us_keyboard);
        assert!(!c.ime_off_in_normal);
    }

    #[test]
    fn size_only_keeps_default_font_name() {
        let (c, _) = Config::parse("[font]\nsize=14");
        // 名前が空の guifont は既定のフォント名で解釈される (FontSpec::parse)
        assert_eq!(c.guifont().as_deref(), Some(":h14"));
    }

    #[test]
    fn wide_glyphs_setting() {
        let (c, w) = Config::parse("[font]\nwide_glyphs = double\nkeep_narrow = ↵￬\n");
        assert!(w.is_empty(), "{w:?}");
        assert!(c.wide_double);
        assert_eq!(c.keep_narrow, "↵￬");
        let (c, w) = Config::parse("[font]\nwide_glyphs = big\n");
        assert!(!c.wide_double && w.len() == 1, "知らない値は警告して既定のまま");
        let (c, w) = Config::parse(&default_text());
        assert!(w.is_empty(), "{w:?}");
        assert!(!c.wide_double, "既定は fit");
    }

    #[test]
    fn gvimrc_setting() {
        let (c, w) = Config::parse("[gvimrc]\nfile = C:\\local\\app\\vim9\\Vim\\_gvimrc\n");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(c.gvimrc.as_deref(), Some("C:\\local\\app\\vim9\\Vim\\_gvimrc"));
        let (c, _) = Config::parse(&default_text());
        assert!(c.gvimrc.is_none(), "既定では読み込まない");
    }

    #[test]
    fn log_settings() {
        let (c, w) = Config::parse("[log]\nenabled = true\nfile = D:\\logs\\w.log\n");
        assert!(w.is_empty(), "{w:?}");
        assert!(c.log);
        assert_eq!(c.log_file_path(), std::path::PathBuf::from("D:\\logs\\w.log"));
        // 場所を書かなければ %TEMP%\wingnvim.log
        let (c, _) = Config::parse("[log]\nenabled = on\nfile =\n");
        assert!(c.log && c.log_file.is_none());
        assert_eq!(c.log_file_path(), std::env::temp_dir().join("wingnvim.log"));
        // メニューからの書き込み: 既定の ini のコメントの例 (; file = ...) を置き換える
        let t = set_value(&default_text(), "log", "file", "E:\\x y\\a.log");
        let t = set_value(&t, "log", "enabled", "true");
        let (c, w) = Config::parse(&t);
        assert!(w.is_empty(), "{w:?}");
        assert!(c.log);
        assert_eq!(c.log_file.as_deref(), Some("E:\\x y\\a.log"));
    }

    #[test]
    fn autostart_needs_enabled() {
        let (c, _) = Config::parse("[tray]\nautostart=true");
        assert!(!c.wants_autostart());
    }

    #[test]
    fn bad_values_are_reported_and_ignored() {
        let (c, w) = Config::parse("[font]\nsize=big\nlinespace=-1\n[window]\ncolumns=3\n[tray]\nenabled=maybe\nfoo=1\n[keyboard]\nlayout=dvorak\n[nope]\nx=1\njunk line\n");
        assert_eq!(c, Config::default());
        assert_eq!(w.len(), 8, "{w:#?}");
        assert!(w[0].starts_with("2 行目"));
    }

    #[test]
    fn set_value_on_default_ini() {
        // インストーラーの「トレイに待機」: 既定値の ini (CRLF) の enabled / autostart だけを書き換える
        let crlf = default_text();
        let t = set_value(&crlf, "tray", "enabled", "true");
        let t = set_value(&t, "tray", "autostart", "true");
        let (c, w) = Config::parse(&t);
        assert!(w.is_empty(), "{w:?}");
        assert!(c.tray && c.autostart);
        assert_eq!(Config { tray: false, autostart: false, ..c }, Config::parse(DEFAULT_INI).0, "ほかの項目はそのまま");
        assert!(!t.replace("\r\n", "").contains('\n'), "CRLF のまま");
        assert_eq!(t.lines().count(), crlf.lines().count(), "行は増えない");
        // 違うのは 2 行だけ
        let diff = t.lines().zip(crlf.lines()).filter(|(a, b)| a != b).count();
        assert_eq!(diff, 2);
    }

    #[test]
    fn set_value_replaces_existing_and_keeps_user_lines() {
        let src = "[font]\nname = HackGen\n\n[tray]\n; 自分のメモ\nenabled = false   ; あとで\nautostart=no\n\n[wsl]\nfix = false\n";
        let t = set_value(src, "TRAY", "enabled", "true");
        assert_eq!(t, "[font]\nname = HackGen\n\n[tray]\n; 自分のメモ\nenabled = true\nautostart=no\n\n[wsl]\nfix = false\n");
        // コメントの例より有効な行を優先する
        let t = set_value("[tray]\n; enabled = true\nenabled = false\n", "tray", "enabled", "true");
        assert_eq!(t, "[tray]\n; enabled = true\nenabled = true\n");
    }

    #[test]
    fn set_value_adds_key_or_section() {
        // 節はあるがキーがない: 節の最後 (空行の前) に足す
        assert_eq!(set_value("[tray]\nenabled = true\n\n[wsl]\nfix = true\n", "tray", "autostart", "true"), "[tray]\nenabled = true\nautostart = true\n\n[wsl]\nfix = true\n");
        // 節がない: 末尾に足す
        assert_eq!(set_value("[font]\nsize = 12", "tray", "enabled", "true"), "[font]\nsize = 12\n\n[tray]\nenabled = true\n");
        // 空のファイル
        assert_eq!(set_value("", "tray", "enabled", "true"), "[tray]\nenabled = true\n");
        // 別の節の同名キー・似た名前のキーは書き換えない
        assert_eq!(set_value("[a]\nenabled = 1\n[tray]\nenabledx = 1\n", "tray", "enabled", "true"), "[a]\nenabled = 1\n[tray]\nenabledx = 1\nenabled = true\n");
    }

    #[test]
    fn keys_outside_section_are_unknown() {
        let (_, w) = Config::parse("size=12");
        assert_eq!(w.len(), 1);
    }
}
