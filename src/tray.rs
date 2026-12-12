//! `wingnvim --tray`: タスクトレイに常駐し、待機ウィンドウ (`--standby`) を 1 つ用意し続ける。
//! 仕組みは standby.rs の説明を参照。

use crate::{config, standby};
use std::cell::RefCell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// 起動の受け渡しの範囲 (テスト用)。環境変数 NVIMGUI_INSTANCE を付けて起動した窓・トレイは、同じ値の
/// ものとだけファイルの受け渡し・待機ウィンドウの利用・タブの移動をする (本物の窓やトレイに干渉しない)
pub fn instance_tag() -> Option<String> {
    std::env::var("NVIMGUI_INSTANCE").ok().filter(|s| !s.is_empty())
}

/// 窓に付ける範囲の印 (instance_tag の値のハッシュ。付けていなければ 0)
pub fn instance_mark() -> usize {
    instance_tag().map(|t| t.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)) as usize | 1).unwrap_or(0)
}

/// 範囲の印を窓に付ける (なければ何もしない)
pub unsafe fn mark_instance(h: HWND) {
    let m = instance_mark();
    if m != 0 {
        let _ = SetPropW(h, INSTANCE_PROP, HANDLE(m as *mut _));
    }
}

/// 自分と同じ範囲の窓か
pub unsafe fn same_instance(h: HWND) -> bool {
    GetPropW(h, INSTANCE_PROP).0 as usize == instance_mark()
}

const INSTANCE_PROP: PCWSTR = w!("nvimgui_instance");

/// トレイの窓のクラス名 (範囲ごとに別)
pub fn tray_class() -> windows::core::HSTRING {
    match instance_tag() {
        Some(t) => format!("wingnvim-tray-{t}").into(),
        None => "wingnvim-tray".into(),
    }
}
/// 待機ウィンドウから: 表示されたので次を用意してほしい
pub const WM_STANDBY_TAKEN: u32 = 0x8000 + 4; // WM_APP + 4
/// 待機ウィンドウから: 読み込んだ設定ファイル (_vimrc など) が変わったので閉じる。作り直してほしい
pub const WM_STANDBY_STALE: u32 = 0x8000 + 6; // WM_APP + 6
/// トレイから表示中の窓へ: 設定 (wingnvim.ini と nvim の設定) を読み直してほしい
pub const WM_RELOAD_CONFIG: u32 = 0x8000 + 9; // WM_APP + 9 (7・8 は main.rs が使う)
const WM_TRAYICON: u32 = 0x8000 + 5;
const TIMER_CHECK: usize = 1;
/// 待機ウィンドウが使われたあと、次を用意し始めるまでの間 (表示したばかりの窓と CPU・ディスクを取り合わない)
const TIMER_NEXT: usize = 2;
const NEXT_DELAY_MS: u32 = 1500;
const CMD_NEW: usize = 1;
const CMD_CONFIG: usize = 2;
const CMD_EXIT: usize = 3;
const CMD_RELOAD: usize = 4;
const CMD_LOG: usize = 5;
const CMD_LOG_FILE: usize = 6;
const CMD_SETTINGS: usize = 7;
/// 待機ウィンドウの目印 (ウィンドウのプロパティ)
pub const STANDBY_PROP: PCWSTR = w!("nvimgui_standby");
/// 1.0.1 までの自動開始の登録先。Windows はここに登録したアプリをサインインから数分遅らせて起動するので、
/// その間に開くと待機ウィンドウが間に合わない。今はタスクスケジューラの「ログオン時」で登録し、ここは消すだけ
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
/// 自動開始の登録名 (タスクスケジューラのタスク名・旧 Run の値の名前)。テストでは NVIMGUI_RUN_VALUE で別の名前にして本物に触れない
fn run_value() -> String {
    std::env::var("NVIMGUI_RUN_VALUE").unwrap_or_else(|_| "wingnvim".into())
}

struct Tray {
    /// 最後に待機ウィンドウを起動した時刻とそのプロセス
    spawned: Option<(std::time::Instant, std::process::Child)>,
    /// 表示される前に終わった待機ウィンドウの数 (続けて落ちるなら作り直しを控える)
    failures: u32,
    taskbar_created: u32,
    /// 読んだときの設定ファイルの更新時刻 (変わったら待機ウィンドウを作り直す)
    cfg_mtime: Option<std::time::SystemTime>,
    /// 待機ウィンドウが「読み込んだ設定が変わった」と閉じた最後の時刻と、次を作るのを待つ期限
    /// (設定ファイルを何かが書き換え続けるとき、作り直し続けないため)
    last_stale: Option<std::time::Instant>,
    hold_until: Option<std::time::Instant>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// 待機ウィンドウ (wingnvim クラスで目印付き) を探す
pub unsafe fn find_standby() -> Option<HWND> {
    let mut after = HWND::default();
    loop {
        let h = FindWindowExW(None, after, w!("wingnvim"), None).ok()?;
        if h.0.is_null() {
            return None;
        }
        if !GetPropW(h, STANDBY_PROP).0.is_null() && same_instance(h) {
            return Some(h);
        }
        after = h;
    }
}

fn exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// 設定ファイルが変わっていたら読み直す: [tray] enabled = false なら終了、そうでなければ
/// 待機ウィンドウを作り直す (フォントなどを新しい設定で用意し直す)。
/// force: 変わっていなくても読み直す (メニューの「設定を再読込」。nvim の設定も新しい待機ウィンドウが読み直す)
unsafe fn check_config(hwnd: HWND, force: bool) {
    let now = cfg_mtime();
    let changed = TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return false };
        if t.cfg_mtime == now && !force {
            return false;
        }
        t.cfg_mtime = now;
        t.failures = 0;
        if force {
            // 続けて作り直したときの待ち時間も解く
            t.hold_until = None;
        }
        true
    });
    if !changed {
        return;
    }
    let (cfg, _) = config::load();
    sync_autostart(cfg.wants_autostart());
    if !cfg.tray {
        quit(hwnd);
        return;
    }
    while let Some(h) = find_standby() {
        let _ = RemovePropW(h, STANDBY_PROP);
        let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            t.spawned = None;
        }
    });
}

unsafe fn ensure_standby() {
    if find_standby().is_some() {
        return;
    }
    TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return };
        if t.hold_until.is_some_and(|h| std::time::Instant::now() < h) {
            return;
        }
        if let Some((at, child)) = &mut t.spawned {
            match child.try_wait() {
                // まだ起動中 (窓ができる前): 待つ
                Ok(None) if at.elapsed().as_secs() < 60 => return,
                // 目印のある窓ができる前に終わった: 失敗として数える
                Ok(Some(_)) => t.failures += 1,
                _ => {}
            }
            let Some(delay) = standby::respawn_delay_secs(t.failures) else { return };
            if at.elapsed().as_secs() < delay {
                return;
            }
        }
        let home = dirs::home_dir().unwrap_or_default();
        if let Ok(c) = std::process::Command::new(exe()).arg("--standby").current_dir(home).spawn() {
            t.spawned = Some((std::time::Instant::now(), c));
        }
    });
}

fn cfg_mtime() -> Option<std::time::SystemTime> {
    std::fs::metadata(config::path()).and_then(|m| m.modified()).ok()
}

pub fn tray_window() -> Option<HWND> {
    unsafe { FindWindowW(&tray_class(), None).ok().filter(|h| !h.0.is_null()) }
}

/// 設定 ([tray] enabled / autostart) に合わせる: 有効なら常駐を始め、自動開始を登録・解除する。
/// 普通に起動したウィンドウから呼ぶ (登録の確認は reg.exe を使うので裏のスレッドで)
pub fn sync_with_config(cfg: &config::Config) {
    // やめるほうはトレイ自身が設定ファイルの変更を見て終わる (ここで止めると、別の設定ファイルで
    // 起動したウィンドウ (テストなど) が本物のトレイを止めてしまう)
    if cfg.tray && tray_window().is_none() {
        let home = dirs::home_dir().unwrap_or_default();
        let _ = std::process::Command::new(exe()).arg("--tray").current_dir(home).spawn();
    }
    let want = cfg.wants_autostart();
    std::thread::spawn(move || sync_autostart(want));
}

/// 設定画面を別のプロセスで開く
pub fn open_settings() {
    let _ = std::process::Command::new(exe()).arg("--settings").spawn();
}

/// 設定ファイルを書き換えたことを、表示中の窓に知らせる (wingnvim.ini だけ読み直す)
pub fn notify_ini_changed() {
    unsafe { notify_windows(1) }
}

/// 設定ファイルをメモ帳で開く (なければ既定値で作る)
pub fn open_config() {
    config::create_if_missing();
    let _ = std::process::Command::new("notepad.exe").arg(config::path()).spawn();
}

/// 自動開始の登録を設定 (want) に合わせる。旧方式 (Run キー) の登録が残っていれば消す
pub fn sync_autostart(want: bool) {
    // 1.0.7 までの名前 (neovim-wingui) で登録したタスク・Run の値は旧 exe を指すので消し、新しい名前で登録し直す
    let legacy = std::env::var_os("NVIMGUI_RUN_VALUE").is_none() && remove_legacy_autostart();
    let (task, run) = (task_exists() && !legacy, run_key_exists());
    if want != task || run {
        set_autostart(want);
    }
}

/// 旧名の自動開始の登録を消す。あったら true
fn remove_legacy_autostart() -> bool {
    const OLD: &str = "neovim-wingui";
    let task = std::process::Command::new("schtasks").args(["/delete", "/tn", OLD, "/f"]).creation_flags_no_window().output();
    let run = std::process::Command::new("reg").args(["delete", RUN_KEY, "/v", OLD, "/f"]).creation_flags_no_window().output();
    [task, run].into_iter().any(|o| o.map(|o| o.status.success()).unwrap_or(false))
}

fn task_exists() -> bool {
    std::process::Command::new("schtasks")
        .args(["/query", "/tn", &run_value()])
        .creation_flags_no_window()
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn run_key_exists() -> bool {
    std::process::Command::new("reg")
        .args(["query", RUN_KEY, "/v", &run_value()])
        .creation_flags_no_window()
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// サインインしたユーザー (DOMAIN\name)。ログオン時のタスクは自分だけを対象にすれば管理者権限なしで作れる
fn user_id() -> String {
    let name = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() => format!("{d}\\{name}"),
        _ => name,
    }
}

/// 自動開始を登録・解除する。登録はタスクスケジューラの「ログオン時」のタスク (Run キーと違い、
/// サインイン直後に遅れずに始まる)。旧方式の Run キーの登録はどちらの場合も消す
pub fn set_autostart(on: bool) {
    let _ = std::process::Command::new("reg").args(["delete", RUN_KEY, "/v", &run_value(), "/f"]).creation_flags_no_window().output();
    if !on {
        let _ = std::process::Command::new("schtasks").args(["/delete", "/tn", &run_value(), "/f"]).creation_flags_no_window().output();
        return;
    }
    let xml = standby::logon_task_xml(&user_id(), &exe().to_string_lossy());
    // schtasks /xml は UTF-16 (BOM 付き) のファイルを読む
    let path = std::env::temp_dir().join(format!("wingnvim-task-{}.xml", std::process::id()));
    let bytes: Vec<u8> = std::iter::once(0xfeffu16).chain(xml.encode_utf16()).flat_map(|c| c.to_le_bytes()).collect();
    if std::fs::write(&path, bytes).is_ok() {
        let _ = std::process::Command::new("schtasks")
            .args(["/create", "/tn", &run_value(), "/xml"])
            .arg(&path)
            .arg("/f")
            .creation_flags_no_window()
            .output();
    }
    let _ = std::fs::remove_file(&path);
}

trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}
impl NoWindow for std::process::Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x0800_0000)
    }
}

unsafe fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into();
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAYICON,
        hIcon: LoadIconW(hinst, PCWSTR(1 as *const u16)).unwrap_or_default(),
        ..Default::default()
    };
    let tip: Vec<u16> = app_title().encode_utf16().collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

/// 名前とバージョン ("wingnvim 1.0.4")。トレイのツールチップとメニューに出す
fn app_title() -> String {
    format!("wingnvim {}", env!("CARGO_PKG_VERSION"))
}

/// トレイの右クリックメニューを作る (呼んだ側が DestroyMenu する)
unsafe fn build_menu() -> Option<HMENU> {
    let menu = CreatePopupMenu().ok()?;
    // 先頭にバージョンを出す (押せない項目)
    let version = windows::core::HSTRING::from(app_title());
    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &version);
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, CMD_NEW, w!("新しいウィンドウ(&N)"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_SETTINGS, w!("設定(&G)..."));
    let _ = AppendMenuW(menu, MF_STRING, CMD_CONFIG, w!("設定ファイルを開く(&S)"));
    let _ = AppendMenuW(menu, MF_STRING, CMD_RELOAD, w!("設定を再読込(&R)"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    // 記録: 環境変数 NVIMGUI_LOG があるあいだはそれが優先なので、ここでは切り替えられない
    let (cfg, _) = config::load();
    if crate::log_env().is_some() {
        let _ = AppendMenuW(menu, MF_STRING | MF_CHECKED | MF_GRAYED, CMD_LOG, w!("ログを出力する (環境変数 NVIMGUI_LOG で指定中)"));
        let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, CMD_LOG_FILE, w!("ログの保存場所を選ぶ(&F)..."));
    } else {
        let _ = AppendMenuW(menu, MF_STRING | if cfg.log { MF_CHECKED } else { MF_UNCHECKED }, CMD_LOG, w!("ログを出力する(&L)"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_LOG_FILE, w!("ログの保存場所を選ぶ(&F)..."));
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("終了(&X)"));
    Some(menu)
}

/// 表示中の窓に設定を読み直させる (what 0: nvim の設定も、1: wingnvim.ini だけ)
unsafe fn notify_windows(what: usize) {
    let mut after = HWND::default();
    while let Ok(h) = FindWindowExW(None, after, w!("wingnvim"), None) {
        if h.0.is_null() {
            break;
        }
        if IsWindowVisible(h).as_bool() && same_instance(h) {
            let _ = PostMessageW(h, WM_RELOAD_CONFIG, WPARAM(what), LPARAM(0));
        }
        after = h;
    }
}

/// 記録するファイルを選ぶ (今の場所・名前を初期値に)。追記なので上書きの確認はしない
unsafe fn log_file_dialog(owner: HWND, current: &std::path::Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::*;
    let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain(std::iter::once(0)).collect() };
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
    if let Ok(opts) = dlg.GetOptions() {
        let _ = dlg.SetOptions((opts | FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM) & !FOS_OVERWRITEPROMPT);
    }
    let _ = dlg.SetTitle(w!("ログの保存場所"));
    let _ = dlg.SetFileTypes(&[
        Common::COMDLG_FILTERSPEC { pszName: w!("ログ (*.log)"), pszSpec: w!("*.log") },
        Common::COMDLG_FILTERSPEC { pszName: w!("すべてのファイル"), pszSpec: w!("*.*") },
    ]);
    let _ = dlg.SetDefaultExtension(w!("log"));
    if let Some(name) = current.file_name() {
        let w = wide(name);
        let _ = dlg.SetFileName(PCWSTR(w.as_ptr()));
    }
    if let Some(dir) = current.parent() {
        let w = wide(dir.as_os_str());
        if let Ok(item) = SHCreateItemFromParsingName::<PCWSTR, Option<&IBindCtx>, IShellItem>(PCWSTR(w.as_ptr()), None) {
            let _ = dlg.SetFolder(&item);
        }
    }
    // メニューを閉じた直後なので、ダイアログが前面に出るようにしておく
    let _ = SetForegroundWindow(owner);
    dlg.Show(owner).ok()?;
    let item = dlg.GetResult().ok()?;
    let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let out = name.to_string().ok();
    CoTaskMemFree(Some(name.0 as *const _));
    out
}

unsafe fn show_menu(hwnd: HWND) {
    let Some(menu) = build_menu() else { return };
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // メニューの外をクリックしたら閉じるように、先に前面にする
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None);
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

unsafe fn quit(hwnd: HWND) {
    // 待機ウィンドウ (まだ誰も使っていない) は閉じる。表示中のウィンドウはそのまま
    while let Some(h) = find_standby() {
        let _ = RemovePropW(h, STANDBY_PROP);
        let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    let nid = icon_data(hwnd);
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    let _ = DestroyWindow(hwnd);
}

unsafe extern "system" fn tray_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar_created = TRAY.with(|t| t.borrow().as_ref().map(|t| t.taskbar_created).unwrap_or(0));
    match msg {
        WM_TRAYICON => {
            match (lparam.0 & 0xffff) as u32 {
                WM_LBUTTONDBLCLK => {
                    let _ = std::process::Command::new(exe()).spawn();
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xffff {
                CMD_NEW => {
                    let _ = std::process::Command::new(exe()).spawn();
                }
                CMD_CONFIG => open_config(),
                CMD_SETTINGS => open_settings(),
                CMD_LOG => {
                    let (cfg, _) = config::load();
                    let _ = config::write_value("log", "enabled", if cfg.log { "false" } else { "true" });
                    // 表示中の窓はすぐ切り替える。待機ウィンドウは設定ファイルの変更を見て作り直される
                    notify_windows(1);
                    config::load();
                }
                CMD_LOG_FILE => {
                    let (cfg, _) = config::load();
                    if let Some(f) = log_file_dialog(hwnd, &cfg.log_file_path()) {
                        let _ = config::write_value("log", "file", &f);
                        notify_windows(1);
                        config::load();
                    }
                }
                CMD_RELOAD => {
                    // 表示中の窓にも読み直させる (待機ウィンドウは下で作り直す)
                    notify_windows(0);
                    check_config(hwnd, true);
                    // 設定で待機をやめたなら、ここでトレイは終わっている
                    if IsWindow(hwnd).as_bool() {
                        ensure_standby();
                    }
                }
                CMD_EXIT => quit(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_STANDBY_TAKEN | WM_STANDBY_STALE => {
            // 使われた (表示された)・古くなって閉じるので、失敗の数は戻し、すぐ次を用意する
            TRAY.with(|t| {
                if let Some(t) = t.borrow_mut().as_mut() {
                    t.failures = 0;
                    t.spawned = None;
                    if msg == WM_STANDBY_TAKEN {
                        t.hold_until = Some(std::time::Instant::now() + std::time::Duration::from_millis(NEXT_DELAY_MS as u64));
                    }
                    if msg == WM_STANDBY_STALE {
                        let now = std::time::Instant::now();
                        let hold = standby::stale_hold_secs(t.last_stale.map(|s| now.duration_since(s).as_secs()));
                        t.last_stale = Some(now);
                        t.hold_until = Some(now + std::time::Duration::from_secs(hold));
                    }
                }
            });
            if msg == WM_STANDBY_TAKEN {
                SetTimer(hwnd, TIMER_NEXT, NEXT_DELAY_MS + 50, None);
            } else {
                ensure_standby();
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_NEXT {
                let _ = KillTimer(hwnd, TIMER_NEXT);
                ensure_standby();
            }
            if wparam.0 == TIMER_CHECK {
                check_config(hwnd, false);
                ensure_standby();
            }
            LRESULT(0)
        }
        // アップデート・アンインストール (Restart Manager) やサインアウトで閉じるよう頼まれたとき
        WM_CLOSE | WM_ENDSESSION if msg == WM_CLOSE || wparam.0 != 0 => {
            quit(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        // エクスプローラーが再起動したらアイコンを出し直す
        m if m != 0 && m == taskbar_created => {
            let nid = icon_data(hwnd);
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 動いているトレイを終わらせ、待機ウィンドウが閉じるまで待つ (インストーラーが exe を置き換える前・
/// アンインストールの前に `--tray-exit` で呼ぶ)。最大 10 秒
pub unsafe fn exit_running() {
    if let Some(t) = tray_window() {
        let _ = PostMessageW(t, WM_COMMAND, WPARAM(CMD_EXIT), LPARAM(0));
    } else {
        // トレイなしで残っている待機ウィンドウ
        while let Some(h) = find_standby() {
            let _ = RemovePropW(h, STANDBY_PROP);
            let _ = PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    let t = std::time::Instant::now();
    while t.elapsed().as_secs() < 10 {
        if tray_window().is_none() && !any_hidden_window() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// 隠れている wingnvim の窓 (閉じかけの待機ウィンドウ) があるか
unsafe fn any_hidden_window() -> bool {
    let mut after = HWND::default();
    while let Ok(h) = FindWindowExW(None, after, w!("wingnvim"), None) {
        if h.0.is_null() {
            return false;
        }
        if !IsWindowVisible(h).as_bool() && same_instance(h) {
            return true;
        }
        after = h;
    }
    false
}

/// `--enable-tray` (インストーラーの「タスクトレイに待機」): 設定ファイルで有効にし、すぐ始める
pub fn enable_from_installer() {
    let _ = config::write_value("tray", "enabled", "true");
    let _ = config::write_value("tray", "autostart", "true");
    let (cfg, _) = config::load();
    if cfg.tray && tray_window().is_none() {
        let home = dirs::home_dir().unwrap_or_default();
        let _ = std::process::Command::new(exe()).arg("--tray").current_dir(home).spawn();
    }
    // この後すぐ終わるので、自動開始の登録はここで待って済ませる
    sync_autostart(cfg.wants_autostart());
}

/// トレイ常駐の本体。既に常駐していれば何もしない
pub unsafe fn run() {
    let class = tray_class();
    if tray_window().is_some() {
        return;
    }
    let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into();
    let wc = WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: hinst, lpszClassName: PCWSTR(class.as_ptr()), ..Default::default() };
    RegisterClassW(&wc);
    let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
    // 設定で無効なら常駐しない (自動開始の登録が残っていたら消す)
    let (cfg, _) = config::load();
    sync_autostart(cfg.wants_autostart());
    if !cfg.tray {
        return;
    }
    TRAY.with(|t| *t.borrow_mut() = Some(Tray { spawned: None, failures: 0, taskbar_created, cfg_mtime: cfg_mtime(), last_stale: None, hold_until: None }));
    let Ok(hwnd) = CreateWindowExW(Default::default(), &class, w!("wingnvim tray"), WINDOW_STYLE::default(), 0, 0, 0, 0, None, None, hinst, None) else {
        return;
    };
    let nid = icon_data(hwnd);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    ensure_standby();
    SetTimer(hwnd, TIMER_CHECK, 3000, None);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).into() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// メニューの先頭にバージョンが押せない項目として出て、その下はいつもの 3 項目
    #[test]
    fn menu_shows_version_first() {
        unsafe {
            let menu = build_menu().expect("メニューを作れない");
            let count = GetMenuItemCount(menu);
            let mut items = Vec::new();
            for i in 0..count as u32 {
                let mut buf = [0u16; 128];
                let n = GetMenuStringW(menu, i, Some(&mut buf), MF_BYPOSITION);
                let state = GetMenuState(menu, i, MF_BYPOSITION);
                items.push((String::from_utf16_lossy(&buf[..n.max(0) as usize]), state & MF_GRAYED.0 != 0));
            }
            let _ = DestroyMenu(menu);
            let version = format!("wingnvim {}", env!("CARGO_PKG_VERSION"));
            assert_eq!(items[0], (version, true));
            let names: Vec<&str> = items.iter().map(|(s, _)| s.as_str()).collect();
            assert_eq!(names, [names[0], "", "新しいウィンドウ(&N)", "設定(&G)...", "設定ファイルを開く(&S)", "設定を再読込(&R)", "", names[7], "ログの保存場所を選ぶ(&F)...", "", "終了(&X)"]);
            assert!(names[7].starts_with("ログを出力する"));
            assert!(!items[2].1 && !items[3].1 && !items[5].1 && !items[10].1, "ふつうの項目は押せる");
        }
    }
}
