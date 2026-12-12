//! 設定画面 (wingnvim.exe --settings。タスクトレイのメニューから開く)。
//! wingnvim.ini の項目を、選べる値と説明つきで並べて編集する。変えた項目の行だけを書き換え、
//! ほかの行 (コメントも) はそのまま残す。空にした項目は行をコメントにして、既定値に戻す。

use crate::config;
use std::cell::RefCell;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Text,
    Number,
    Check,
    /// (ini に書く値, 画面に出す説明)
    Choice(&'static [(&'static str, &'static str)]),
    /// カンマ区切りのフォントの候補。「選ぶ」で先頭に足す (サイズも入れる)
    FontList,
    Font,
    FileOpen,
    FileSave,
}

pub struct Item {
    pub page: usize,
    pub section: &'static str,
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    /// ini に書いていないときの値
    pub default: &'static str,
}

pub const PAGES: [&str; 5] = ["フォント", "ウィンドウ", "入力", "ファイル", "情報"];
const INFO_PAGE: usize = 4;
const REPO_URL: &str = "https://github.com/oskbt/wingnvim";
const AUTHOR_URL: &str = "https://github.com/oskbt";

const fn item(page: usize, section: &'static str, key: &'static str, label: &'static str, kind: Kind, default: &'static str, help: &'static str) -> Item {
    Item { page, section, key, label, help, kind, default }
}

pub const ITEMS: &[Item] = &[
    item(0, "font", "name", "フォント", Kind::FontList, "Myrica M, Consolas, Courier New, MS Gothic",
        "カンマ区切りで候補を並べます。入っている最初のフォントを使います。残りは、足りない文字を半角で描くときの候補になります"),
    item(0, "font", "size", "サイズ", Kind::Number, "12", "文字の大きさ (ポイント)"),
    item(0, "font", "wide", "全角文字のフォント", Kind::Font, "", "全角文字だけ別のフォントにします (guifontwide)。空なら上のフォントと同じ"),
    item(0, "font", "linespace", "行間", Kind::Number, "0", "行の間に足す px (0〜100)"),
    item(0, "font", "wide_glyphs", "幅の広い字形", Kind::Choice(&[("fit", "fit: 1 桁に収めて描く"), ("double", "double: nvim に 2 桁と教える")]), "fit",
        "字形が全角幅なのに nvim が 1 桁と数える文字 (⚀ など) の扱い。double はカーソルも 2 桁ぶん動きますが、:term の中とは桁がずれます"),
    item(0, "font", "keep_narrow", "1 桁のままにする文字", Kind::Text, "", "double でも 1 桁のままにする文字。改行マークなど listchars に使う記号を並べます (例: ↵)"),
    item(1, "window", "columns", "横の文字数", Kind::Number, "", "起動時の横の文字数 (10 以上)。空なら前回閉じたときの大きさ"),
    item(1, "window", "lines", "行数", Kind::Number, "", "起動時の行数 (3 以上)。空なら前回閉じたときの大きさ"),
    item(1, "tray", "enabled", "タスクトレイに待機する", Kind::Check, "false", "nvim (プラグイン込み) の起動を待たずに開けるようにします"),
    item(1, "tray", "autostart", "Windows のサインイン時に待機を始める", Kind::Check, "false", "「タスクトレイに待機する」が有効のときだけ働きます"),
    item(2, "keyboard", "layout", "キーボード配列", Kind::Choice(&[("auto", "auto: Windows の配列の設定に従う"), ("us", "us: キーの位置を US 配列として読む")]), "auto",
        "Windows が日本語配列の設定のまま US キーボードを使うときは us にします"),
    item(2, "ime", "off_in_normal", "ノーマルモードに戻ったら IME を切る", Kind::Check, "true", "挿入・コマンドラインからノーマルモードなどに戻ったとき (gvim と同じ動き)"),
    item(3, "gvimrc", "file", "GUI 用の設定ファイル", Kind::FileOpen, "",
        "gvimrc にあたるファイル。nvim の設定を読み終えたあとに読み込みます ($MYGVIMRC にも入ります)。nvim にない設定の行は飛ばします"),
    item(3, "log", "enabled", "ログを出力する", Kind::Check, "false", "動作の記録をファイルに追記します (不具合の調査用)"),
    item(3, "log", "file", "ログの保存場所", Kind::FileSave, "", "空なら %TEMP%\\wingnvim.log"),
    item(3, "wsl", "fix", "WSL 上のファイルを補正する", Kind::Check, "true", "新しいファイルは LF、保存で実行権限を保つ、シンボリックリンクをたどる"),
];

fn is_true(v: &str) -> bool {
    matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

/// 画面に最初に出す値 (ini に書いてあればそれ、なければ既定値)
pub fn initial_value(text: &str, it: &Item) -> String {
    let v = config::get_value(text, it.section, it.key).unwrap_or_else(|| it.default.to_string());
    match it.kind {
        Kind::Check => if is_true(&v) { "true" } else { "false" }.to_string(),
        _ => v,
    }
}

/// 入力された値が設定ファイルとして正しいか (本体の解釈と同じ規則で確かめる)。空は「書かない」なので正しい
pub fn check_value(it: &Item, v: &str) -> Result<(), String> {
    if v.is_empty() {
        return Ok(());
    }
    let (_, warn) = config::Config::parse(&format!("[{}]\n{} = {}\n", it.section, it.key, v));
    if warn.is_empty() { Ok(()) } else { Err(format!("「{}」の値が正しくありません: {v}\n\n{}", it.label, it.help)) }
}

/// 変えた項目だけを書き換えた ini の全文
pub fn apply_values(text: &str, old: &[String], new: &[String]) -> String {
    let mut t = text.to_string();
    for (i, it) in ITEMS.iter().enumerate() {
        if old[i] == new[i] {
            continue;
        }
        let editable = !matches!(it.kind, Kind::Check | Kind::Choice(_));
        t = if editable && new[i].is_empty() { config::unset_value(&t, it.section, it.key) } else { config::set_value(&t, it.section, it.key, &new[i]) };
    }
    t
}

/// フォントの候補の先頭に name を置く (同じ名前が後ろにあれば除く)
pub fn font_list_with(list: &str, name: &str) -> String {
    let mut v = vec![name.trim().to_string()];
    v.extend(list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(name.trim())));
    v.join(", ")
}

/// "~\\" で始まるパスをホームフォルダからのパスにする
fn expand_home(p: &str) -> std::path::PathBuf {
    match p.strip_prefix("~\\").or_else(|| p.strip_prefix("~/")) {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => p.into(),
    }
}

/// Neovim が最初に読む設定ファイル (init.lua か init.vim)。なければ、置くはずのフォルダ
pub fn nvim_init(xdg_config: Option<&str>, local_appdata: Option<&str>, appname: Option<&str>) -> std::path::PathBuf {
    let base: std::path::PathBuf = xdg_config.filter(|s| !s.is_empty()).or(local_appdata).unwrap_or("").into();
    let dir = base.join(appname.filter(|s| !s.is_empty()).unwrap_or("nvim"));
    ["init.lua", "init.vim"].iter().map(|f| dir.join(f)).find(|f| f.is_file()).unwrap_or(dir)
}

/// 読み込んでいる設定ファイルの一覧: (名前, パス, 説明)
pub fn loaded_files(cfg: &config::Config) -> Vec<(&'static str, std::path::PathBuf, &'static str)> {
    let env = |k: &str| std::env::var(k).ok();
    let mut v = vec![
        ("wingnvim の設定", config::path(), "この画面で編集しているファイル"),
        (
            "Neovim の設定",
            nvim_init(env("XDG_CONFIG_HOME").as_deref(), env("LOCALAPPDATA").as_deref(), env("NVIM_APPNAME").as_deref()),
            "Neovim が最初に読むファイル。ここから読み込まれるファイルは :scriptnames で見られます",
        ),
    ];
    match &cfg.gvimrc {
        Some(f) => v.push(("GUI 用の設定 (gvimrc)", expand_home(f), "Neovim の設定のあとに wingnvim が読み込みます")),
        None => v.push(("GUI 用の設定 (gvimrc)", std::path::PathBuf::new(), "指定なし (「ファイル」のページで指定できます)")),
    }
    v.push(("ログ", cfg.log_file_path(), if cfg.log { "出力中" } else { "出力していません" }));
    v
}

const ID_OK: usize = 1;
const ID_CANCEL: usize = 2;
const ID_APPLY: usize = 10;
const ID_OPEN_INI: usize = 11;
const ID_PAGE: usize = 900;
const ID_CTL: usize = 1000;
const ID_BROWSE: usize = 2000;
const ID_HELP: usize = 3000;
const ID_INFO_OPEN: usize = 4000;
const ID_LINK: usize = 4100;

struct Ui {
    /// 情報のページの「開く」で開くファイル
    files: Vec<std::path::PathBuf>,
    ctl: Vec<HWND>,
    pages: Vec<Vec<HWND>>,
    initial: Vec<String>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

unsafe fn make(parent: HWND, class: PCWSTR, text: &str, style: u32, ex: WINDOW_EX_STYLE, r: (i32, i32, i32, i32), id: usize, font: HFONT) -> HWND {
    let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into();
    let h = CreateWindowExW(ex, class, &HSTRING::from(text), WINDOW_STYLE(style | WS_CHILD.0 | WS_VISIBLE.0), r.0, r.1, r.2, r.3, parent, HMENU(id as *mut _), hinst, None)
        .unwrap_or_default();
    SendMessageW(h, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    h
}

unsafe fn text_of(h: HWND) -> String {
    let n = GetWindowTextLengthW(h);
    let mut buf = vec![0u16; n as usize + 1];
    let n = GetWindowTextW(h, &mut buf);
    String::from_utf16_lossy(&buf[..n.max(0) as usize]).trim().to_string()
}

unsafe fn value_of(it: &Item, h: HWND) -> String {
    match it.kind {
        Kind::Check => if SendMessageW(h, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1 { "true" } else { "false" }.to_string(),
        Kind::Choice(opts) => {
            let i = SendMessageW(h, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            opts.get(i.max(0) as usize).map(|o| o.0).unwrap_or(it.default).to_string()
        }
        _ => text_of(h),
    }
}

unsafe fn show_page(page: usize) {
    UI.with(|u| {
        if let Some(ui) = u.borrow().as_ref() {
            for (p, ctls) in ui.pages.iter().enumerate() {
                for h in ctls {
                    let _ = ShowWindow(*h, if p == page { SW_SHOW } else { SW_HIDE });
                }
            }
        }
    });
}

unsafe fn build(hwnd: HWND, scale: f32, font: HFONT) {
    let s = |v: i32| (v as f32 * scale).round() as i32;
    let text = std::fs::read_to_string(config::path()).unwrap_or_else(|_| config::default_text());
    let mut ui = Ui { files: Vec::new(), ctl: Vec::new(), pages: vec![Vec::new(); PAGES.len()], initial: Vec::new() };
    let tab = WS_TABSTOP.0;
    for (p, name) in PAGES.iter().enumerate() {
        // 押し込んだ形のラジオボタンをページの切り替えに使う
        let style = 0x9 | 0x1000 | if p == 0 { WS_GROUP.0 | tab } else { 0 };
        make(hwnd, w!("BUTTON"), name, style, Default::default(), (s(16 + p as i32 * 118), s(12), s(112), s(28)), ID_PAGE + p, font);
    }
    let mut row = [0i32; PAGES.len()];
    for (i, it) in ITEMS.iter().enumerate() {
        let y = 56 + row[it.page] * 68;
        row[it.page] += 1;
        let v = initial_value(&text, it);
        let page = &mut ui.pages[it.page];
        let help = format!("[{}] {}  {}", it.section, it.key, it.help);
        let ctl = match it.kind {
            Kind::Check => {
                let h = make(hwnd, w!("BUTTON"), it.label, 0x3 | tab, Default::default(), (s(16), s(y), s(580), s(24)), ID_CTL + i, font);
                SendMessageW(h, BM_SETCHECK, WPARAM(is_true(&v) as usize), LPARAM(0));
                page.push(make(hwnd, w!("STATIC"), &help, 0, Default::default(), (s(34), s(y + 26), s(566), s(36)), ID_HELP + i, font));
                h
            }
            _ => {
                page.push(make(hwnd, w!("STATIC"), it.label, 0, Default::default(), (s(16), s(y + 4), s(170), s(20)), 0, font));
                let browse = matches!(it.kind, Kind::FontList | Kind::Font | Kind::FileOpen | Kind::FileSave);
                let cw = if browse { 318 } else { 410 };
                let h = match it.kind {
                    Kind::Choice(opts) => {
                        let h = make(hwnd, w!("COMBOBOX"), "", 0x3 | tab | WS_VSCROLL.0, Default::default(), (s(190), s(y), s(410), s(200)), ID_CTL + i, font);
                        for (k, (val, desc)) in opts.iter().enumerate() {
                            SendMessageW(h, CB_ADDSTRING, WPARAM(0), LPARAM(HSTRING::from(*desc).as_ptr() as isize));
                            if val.eq_ignore_ascii_case(&v) {
                                SendMessageW(h, CB_SETCURSEL, WPARAM(k), LPARAM(0));
                            }
                        }
                        h
                    }
                    _ => make(hwnd, w!("EDIT"), &v, 0x80 | tab, WS_EX_CLIENTEDGE, (s(190), s(y), s(cw), s(24)), ID_CTL + i, font),
                };
                if browse {
                    let label = if matches!(it.kind, Kind::FontList | Kind::Font) { "選ぶ..." } else { "参照..." };
                    page.push(make(hwnd, w!("BUTTON"), label, tab, Default::default(), (s(514), s(y - 1), s(86), s(26)), ID_BROWSE + i, font));
                }
                page.push(make(hwnd, w!("STATIC"), &help, 0, Default::default(), (s(190), s(y + 28), s(410), s(36)), ID_HELP + i, font));
                h
            }
        };
        page.push(ctl);
        ui.ctl.push(ctl);
        ui.initial.push(v);
    }
    // 情報のページ: 版、読み込んでいる設定ファイル、GitHub へのリンク
    {
        let (cfg, _) = config::load();
        let page = &mut ui.pages[INFO_PAGE];
        page.push(make(hwnd, w!("STATIC"), &format!("wingnvim {}", env!("CARGO_PKG_VERSION")), 0, Default::default(), (s(16), s(58), s(300), s(20)), 0, font));
        page.push(make(hwnd, w!("STATIC"), "読み込んでいる設定ファイル", 0, Default::default(), (s(16), s(92), s(400), s(20)), 0, font));
        for (k, (name, path, note)) in loaded_files(&cfg).into_iter().enumerate() {
            let y = 120 + k as i32 * 62;
            page.push(make(hwnd, w!("STATIC"), name, 0, Default::default(), (s(16), s(y + 4), s(170), s(20)), 0, font));
            let shown = if path.as_os_str().is_empty() { String::new() } else { path.display().to_string() };
            // 読み取り専用の欄 (選んでコピーできる)
            page.push(make(hwnd, w!("EDIT"), &shown, 0x80 | 0x800 | tab, WS_EX_CLIENTEDGE, (s(190), s(y), s(318), s(24)), 0, font));
            let b = make(hwnd, w!("BUTTON"), "開く", tab, Default::default(), (s(514), s(y - 1), s(86), s(26)), ID_INFO_OPEN + k, font);
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(b, path.is_file());
            page.push(b);
            let note = if path.as_os_str().is_empty() || path.is_file() { note.to_string() } else { format!("{note} (ファイルはまだありません)") };
            page.push(make(hwnd, w!("STATIC"), &note, 0, Default::default(), (s(190), s(y + 28), s(410), s(30)), ID_HELP, font));
            ui.files.push(path);
        }
        let y = 120 + 4 * 62 + 14;
        page.push(make(hwnd, w!("STATIC"), "GitHub", 0, Default::default(), (s(16), s(y + 5), s(170), s(20)), 0, font));
        page.push(make(hwnd, w!("BUTTON"), "oskbt/wingnvim (ソース・リリース)", tab, Default::default(), (s(190), s(y), s(250), s(28)), ID_LINK, font));
        page.push(make(hwnd, w!("BUTTON"), "作者: oskbt", tab, Default::default(), (s(448), s(y), s(152), s(28)), ID_LINK + 1, font));
    }
    {
        let y = 120 + 4 * 62 + 14 + 38;
        let b = make(hwnd, w!("BUTTON"), "詳しい情報を新しい窓に出す (読み込んだスクリプト・マッピングの一覧)", tab, Default::default(), (s(190), s(y), s(410), s(28)), ID_LINK + 2, font);
        ui.pages[INFO_PAGE].push(b);
    }
    let by = 56 + 6 * 68 + 8;
    make(hwnd, w!("BUTTON"), "設定ファイルを開く", tab | WS_GROUP.0, Default::default(), (s(16), s(by), s(150), s(28)), ID_OPEN_INI, font);
    make(hwnd, w!("BUTTON"), "OK", 0x1 | tab, Default::default(), (s(330), s(by), s(86), s(28)), ID_OK, font);
    make(hwnd, w!("BUTTON"), "キャンセル", tab, Default::default(), (s(422), s(by), s(86), s(28)), ID_CANCEL, font);
    make(hwnd, w!("BUTTON"), "適用", tab, Default::default(), (s(514), s(by), s(86), s(28)), ID_APPLY, font);
    UI.with(|u| *u.borrow_mut() = Some(ui));
    // 最初に出すページ (テスト・画面の確認用に環境変数で変えられる)
    let first = std::env::var("NVIMGUI_SETTINGS_PAGE").ok().and_then(|v| v.parse::<usize>().ok()).filter(|p| *p < PAGES.len()).unwrap_or(0);
    if let Ok(b) = GetDlgItem(hwnd, (ID_PAGE + first) as i32) {
        SendMessageW(b, BM_SETCHECK, WPARAM(1), LPARAM(0));
    }
    show_page(first);
}

/// 入力を確かめて設定ファイルに書く。書けたら true
unsafe fn save(hwnd: HWND) -> bool {
    let Some((new, old)) = UI.with(|u| {
        u.borrow().as_ref().map(|ui| (ITEMS.iter().zip(&ui.ctl).map(|(it, h)| value_of(it, *h)).collect::<Vec<_>>(), ui.initial.clone()))
    }) else {
        return false;
    };
    for (it, v) in ITEMS.iter().zip(&new) {
        if let Err(e) = check_value(it, v) {
            MessageBoxW(hwnd, &HSTRING::from(e), w!("wingnvim の設定"), MB_OK | MB_ICONWARNING);
            return false;
        }
    }
    if new != old {
        let p = config::path();
        let text = std::fs::read_to_string(&p).unwrap_or_else(|_| config::default_text());
        if let Err(e) = std::fs::write(&p, apply_values(&text, &old, &new)) {
            MessageBoxW(hwnd, &HSTRING::from(format!("設定ファイルに書けませんでした。\n{}\n{e}", p.display())), w!("wingnvim の設定"), MB_OK | MB_ICONERROR);
            return false;
        }
        UI.with(|u| {
            if let Some(ui) = u.borrow_mut().as_mut() {
                ui.initial = new;
            }
        });
        // 待機の開始・自動開始の登録を設定に合わせ、表示中の窓にも読み直させる
        // (待機ウィンドウは、トレイが設定ファイルの変更を見て作り直す)
        let (cfg, _) = config::load();
        crate::tray::sync_with_config(&cfg);
        crate::tray::notify_ini_changed();
    }
    true
}

unsafe fn pick_font(owner: HWND, name: &str, pt: f32) -> Option<(String, f32)> {
    use windows::Win32::UI::Controls::Dialogs::*;
    let mut lf = LOGFONTW::default();
    for (d, c) in lf.lfFaceName.iter_mut().take(31).zip(name.encode_utf16()) {
        *d = c;
    }
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(owner) as f32;
    lf.lfHeight = -((pt * dpi / 72.0).round() as i32);
    let mut cf = CHOOSEFONTW {
        lStructSize: std::mem::size_of::<CHOOSEFONTW>() as u32,
        hwndOwner: owner,
        lpLogFont: &mut lf,
        Flags: CF_SCREENFONTS | CF_INITTOLOGFONTSTRUCT | CF_NOVERTFONTS | CF_FORCEFONTEXIST,
        ..Default::default()
    };
    if !ChooseFontW(&mut cf).as_bool() {
        return None;
    }
    let n = lf.lfFaceName.iter().position(|c| *c == 0).unwrap_or(32);
    Some((String::from_utf16_lossy(&lf.lfFaceName[..n]), cf.iPointSize as f32 / 10.0))
}

unsafe fn pick_file(owner: HWND, save: bool) -> Option<String> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let item = if save {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        // 追記するファイルなので上書きの確認はしない
        let _ = d.SetOptions(FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);
        d.Show(owner).ok()?;
        d.GetResult().ok()?
    } else {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let _ = d.SetOptions(FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
        d.Show(owner).ok()?;
        d.GetResult().ok()?
    };
    let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

unsafe fn browse(hwnd: HWND, i: usize) {
    let Some(it) = ITEMS.get(i) else { return };
    let ctl = |k: usize| UI.with(|u| u.borrow().as_ref().and_then(|ui| ui.ctl.get(k).copied()));
    let Some(h) = ctl(i) else { return };
    let size_at = ITEMS.iter().position(|x| x.section == "font" && x.key == "size");
    let pt = size_at.and_then(&ctl).and_then(|s| text_of(s).parse::<f32>().ok()).unwrap_or(12.0);
    match it.kind {
        Kind::FontList | Kind::Font => {
            let cur = text_of(h);
            let first = cur.split(',').next().unwrap_or("").trim().to_string();
            if let Some((name, size)) = pick_font(hwnd, &first, pt) {
                if it.kind == Kind::FontList {
                    let _ = SetWindowTextW(h, &HSTRING::from(font_list_with(&cur, &name)));
                    if let Some(s) = size_at.and_then(&ctl) {
                        let _ = SetWindowTextW(s, &HSTRING::from(format!("{size}")));
                    }
                } else {
                    let _ = SetWindowTextW(h, &HSTRING::from(name));
                }
            }
        }
        Kind::FileOpen | Kind::FileSave => {
            if let Some(f) = pick_file(hwnd, it.kind == Kind::FileSave) {
                let _ = SetWindowTextW(h, &HSTRING::from(f));
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = wparam.0 & 0xffff;
            let code = (wparam.0 >> 16) & 0xffff;
            match id {
                ID_OK => {
                    if save(hwnd) {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                ID_CANCEL => {
                    let _ = DestroyWindow(hwnd);
                }
                ID_APPLY => {
                    save(hwnd);
                }
                ID_OPEN_INI => crate::tray::open_config(),
                _ if (ID_PAGE..ID_PAGE + PAGES.len()).contains(&id) && code == 0 => show_page(id - ID_PAGE),
                _ if (ID_BROWSE..ID_BROWSE + ITEMS.len()).contains(&id) && code == 0 => browse(hwnd, id - ID_BROWSE),
                _ if (ID_INFO_OPEN..ID_INFO_OPEN + 8).contains(&id) && code == 0 => {
                    // wingnvim 自身で開く
                    if let Some(f) = UI.with(|u| u.borrow().as_ref().and_then(|ui| ui.files.get(id - ID_INFO_OPEN).cloned())) {
                        let _ = std::process::Command::new(std::env::current_exe().unwrap_or_default()).arg(f).spawn();
                    }
                }
                4102 if code == 0 => {
                    let _ = std::process::Command::new(std::env::current_exe().unwrap_or_default()).arg("--info").spawn();
                }
                ID_LINK | 4101 if code == 0 => {
                    let url = HSTRING::from(if id == ID_LINK { REPO_URL } else { AUTHOR_URL });
                    windows::Win32::UI::Shell::ShellExecuteW(hwnd, w!("open"), &url, None, None, SW_SHOWNORMAL);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC => {
            // 説明の行は薄い色で出す
            let id = GetDlgCtrlID(HWND(lparam.0 as *mut _)) as usize;
            let hdc = HDC(wparam.0 as *mut _);
            SetBkMode(hdc, TRANSPARENT);
            if (ID_HELP..ID_HELP + ITEMS.len()).contains(&id) {
                SetTextColor(hdc, COLORREF(0x00606060));
            }
            LRESULT(GetSysColorBrush(COLOR_BTNFACE).0 as isize)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 設定画面を開く。もう開いていれば、それを前に出す
pub fn run() {
    unsafe {
        let class = w!("wingnvim-settings");
        if let Ok(h) = FindWindowW(class, None) {
            if !h.0.is_null() {
                let _ = ShowWindow(h, SW_RESTORE);
                let _ = SetForegroundWindow(h);
                return;
            }
        }
        config::create_if_missing();
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: hinst,
            lpszClassName: class,
            hIcon: LoadIconW(hinst, PCWSTR(1 as *const u16)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let dpi = windows::Win32::UI::HiDpi::GetDpiForSystem();
        let scale = dpi as f32 / 96.0;
        let mut ncm = NONCLIENTMETRICSW { cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
        let _ = windows::Win32::UI::HiDpi::SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, ncm.cbSize, Some(&mut ncm as *mut _ as *mut _), 0, dpi);
        let font = CreateFontIndirectW(&ncm.lfMessageFont);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rc = RECT { left: 0, top: 0, right: (616.0 * scale) as i32, bottom: ((56 + 6 * 68 + 8 + 28 + 14) as f32 * scale) as i32 };
        let _ = AdjustWindowRectEx(&mut rc, style, false, WS_EX_CONTROLPARENT);
        let title = HSTRING::from(format!("wingnvim の設定 - {}", config::path().display()));
        let Ok(hwnd) =
            CreateWindowExW(WS_EX_CONTROLPARENT, class, &title, style, CW_USEDEFAULT, CW_USEDEFAULT, rc.right - rc.left, rc.bottom - rc.top, None, None, hinst, None)
        else {
            return;
        };
        build(hwnd, scale, font);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_item_is_a_real_setting_with_a_valid_default() {
        for it in ITEMS {
            assert!(it.page < PAGES.len());
            // 既定値も選択肢も、本体が警告なしで読める
            let mut vals = vec![it.default.to_string()];
            if let Kind::Choice(opts) = it.kind {
                vals.extend(opts.iter().map(|o| o.0.to_string()));
                assert!(opts.iter().any(|o| o.0 == it.default));
            }
            for v in vals {
                check_value(it, &v).unwrap_or_else(|e| panic!("[{}] {}: {e}", it.section, it.key));
            }
            // 同梱の ini にその項目がある (有効な行か、コメントの例)
            assert!(config::DEFAULT_INI.lines().any(|l| l.trim().trim_start_matches(';').trim_start().starts_with(&format!("{} =", it.key))), "{}", it.key);
        }
        // 1 ページに収まる数
        for p in 0..PAGES.len() {
            assert!(ITEMS.iter().filter(|it| it.page == p).count() <= 6);
        }
    }

    #[test]
    fn rejects_bad_values() {
        let size = ITEMS.iter().find(|it| it.key == "size").unwrap();
        assert!(check_value(size, "abc").is_err());
        assert!(check_value(size, "14").is_ok());
        assert!(check_value(size, "").is_ok());
        let cols = ITEMS.iter().find(|it| it.key == "columns").unwrap();
        assert!(check_value(cols, "5").is_err());
    }

    #[test]
    fn writes_only_what_changed() {
        let text = config::default_text();
        let old: Vec<String> = ITEMS.iter().map(|it| initial_value(&text, it)).collect();
        assert_eq!(apply_values(&text, &old, &old), text);
        let at = |k: &str| ITEMS.iter().position(|it| it.key == k).unwrap();
        let mut new = old.clone();
        new[at("size")] = "14".into();
        new[at("wide_glyphs")] = "double".into();
        new[at("columns")] = "100".into();
        new[at("enabled")] = "true".into();
        let t = apply_values(&text, &old, &new);
        let (c, w) = config::Config::parse(&t);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((c.size, c.wide_double, c.columns, c.tray), (Some(14.0), true, Some(100), true));
        // 変えた行のほかは同じ (行数も増えない: コメントの例の行を使う)
        assert_eq!(t.lines().count(), text.lines().count());
        assert_eq!(t.lines().zip(text.lines()).filter(|(a, b)| a != b).count(), 4);
        // 空にすると行がコメントになり、既定値に戻る
        let now: Vec<String> = ITEMS.iter().map(|it| initial_value(&t, it)).collect();
        assert_eq!(now, new);
        let mut back = now.clone();
        back[at("columns")] = String::new();
        let (c, w) = config::Config::parse(&apply_values(&t, &now, &back));
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(c.columns, None);
    }

    #[test]
    fn finds_the_nvim_init_file() {
        let d = std::env::temp_dir().join(format!("wingnvim-init-test-{}", std::process::id()));
        std::fs::create_dir_all(d.join("nvim")).unwrap();
        let base = d.to_str().unwrap();
        // なければ置くはずのフォルダ
        assert_eq!(nvim_init(None, Some(base), None), d.join("nvim"));
        std::fs::write(d.join("nvim").join("init.vim"), "").unwrap();
        assert_eq!(nvim_init(None, Some(base), None), d.join("nvim").join("init.vim"));
        // XDG_CONFIG_HOME と NVIM_APPNAME が優先
        assert_eq!(nvim_init(Some(base), Some("C:\\nowhere"), Some("other")), d.join("other"));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(expand_home("C:\\a\\b"), std::path::PathBuf::from("C:\\a\\b"));
        assert!(expand_home("~\\.vim\\_gnvimrc").ends_with(".vim\\_gnvimrc"));
    }

    #[test]
    fn picked_font_goes_first() {
        assert_eq!(font_list_with("Myrica M, Consolas, MS Gothic", "consolas"), "consolas, Myrica M, MS Gothic");
        assert_eq!(font_list_with("", "Cascadia Mono"), "Cascadia Mono");
    }
}
