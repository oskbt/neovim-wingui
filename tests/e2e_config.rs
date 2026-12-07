//! 設定ファイル neovim-wingui.ini の E2E テスト。実際に窓を起動し、ini の値が nvim と窓に反映されること、
//! _vimrc 相当の :set で上書きできること、US キーボードの読み替え、トレイ待機の ON/OFF と自動開始の登録を確かめる。
//!
//! 画面に窓が出るので普段の `cargo test` では動かさない: `cargo test --release --test e2e_config -- --ignored`。
//! nvim は --clean (_vimrc は読まない)。設定ファイル・状態ファイルは一時ファイル、自動開始の登録名はテスト用の名前
//! (NVIMGUI_RUN_VALUE) にして、本物の設定やレジストリには触れない。

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

mod common;

const EXE: &str = env!("CARGO_BIN_EXE_neovim-wingui");
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "neovim-wingui-e2e-test";
const STANDBY_ARGS: &str = r"--clean --listen \\.\pipe\nvimgui-e2e-cfg-sb-{pid}";

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nvimgui-e2e-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn wait_until<T>(what: &str, secs: u64, mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        if t.elapsed() > Duration::from_secs(secs) {
            panic!("待ちきれない: {what}");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn find_window(pid: u32) -> Option<HWND> {
    unsafe {
        let mut after = HWND::default();
        loop {
            let h = FindWindowExW(None, after, w!("neovim-wingui"), None).ok()?;
            if h.0.is_null() {
                return None;
            }
            let mut p = 0u32;
            GetWindowThreadProcessId(h, Some(&mut p));
            if p == pid {
                return Some(h);
            }
            after = h;
        }
    }
}

/// nvim に式を問い合わせる。nvim が「Press ENTER」などで止まっていると --remote-expr も返らないので、
/// 10 秒で打ち切る (テストが止まったままにならないように)
fn try_expr(pipe: &str, e: &str) -> Option<String> {
    use std::process::Stdio;
    let mut c = Command::new("nvim")
        .args(["--clean", "--headless", "--server", pipe, "--remote-expr", e])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let t = Instant::now();
    loop {
        match c.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if t.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = c.kill();
                let _ = c.wait();
                return None;
            }
        }
    }
    let out = c.wait_with_output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn tray_window() -> Option<HWND> {
    common::tray_window()
}

fn standby_count() -> usize {
    common::my_standbys().len()
}

/// 自動開始のタスク (タスクスケジューラ) が登録されているか
fn run_registered() -> bool {
    Command::new("schtasks").args(["/query", "/tn", RUN_VALUE]).output().map(|o| o.status.success()).unwrap_or(false)
}

/// 旧方式 (1.0.1 まで) の Run キーの登録があるか
fn run_key_registered() -> bool {
    Command::new("reg").args(["query", RUN_KEY, "/v", RUN_VALUE]).output().map(|o| o.status.success()).unwrap_or(false)
}

fn run_unregister() {
    let _ = Command::new("schtasks").args(["/delete", "/tn", RUN_VALUE, "/f"]).output();
    let _ = Command::new("reg").args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]).output();
}

struct Gui {
    child: Child,
    pipe: String,
    hwnd: HWND,
}

/// テストが失敗して途中で抜けても窓を残さない (nvim --embed は標準入力が閉じると終わる)
impl Drop for Gui {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
    }
}

impl Gui {
    /// ini の中身を cfg にして起動する
    fn launch(dir: &Path, tag: &str, ini: &str) -> Gui {
        let pipe = format!(r"\\.\pipe\nvimgui-e2e-cfg-{tag}-{}", std::process::id());
        let state = dir.join(format!("state-{tag}.json"));
        // 状態ファイルの大きさ (1000x500) は ini の columns / lines より弱いことも確かめる
        std::fs::write(&state, r#"{"x":120,"y":120,"w":1000,"h":500,"maximized":false}"#).unwrap();
        let cfg = dir.join(format!("{tag}.ini"));
        std::fs::write(&cfg, ini).unwrap();
        let child = Command::new(EXE)
            .env("NVIMGUI_INSTANCE", common::instance())
            .env("NVIMGUI_STATE_FILE", &state)
            .env("NVIMGUI_CONFIG", &cfg)
            .env("NVIMGUI_RUN_VALUE", RUN_VALUE)
            .env("NVIMGUI_STANDBY_NVIM_ARGS", STANDBY_ARGS)
            .current_dir(dir)
            .args(["--new-window", "--clean", "--listen", &pipe])
            .spawn()
            .expect("起動");
        let pid = child.id();
        let hwnd = wait_until("窓", 15, || find_window(pid));
        let g = Gui { child, pipe, hwnd };
        wait_until("nvim のパイプ", 15, || g.try_expr("1").filter(|s| s == "1"));
        // 起動直後の大きさの調整・オプションの反映が落ち着くまで
        std::thread::sleep(Duration::from_millis(500));
        g
    }

    fn try_expr(&self, e: &str) -> Option<String> {
        try_expr(&self.pipe, e)
    }

    fn expr(&self, e: &str) -> String {
        self.try_expr(e).unwrap_or_else(|| panic!("remote-expr 失敗: {e}"))
    }

    fn wait_expr(&self, e: &str, want: &str) {
        let mut last = String::new();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            last = self.expr(e);
            if last == want {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("{e} = {last} (期待 {want})");
    }

    fn num(&self, e: &str) -> i64 {
        self.expr(e).parse().unwrap_or_else(|_| panic!("数でない: {e}"))
    }

    fn quit(mut self) {
        let _ = self.try_expr("execute('qa!')");
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
    }

    /// 物理キー (スキャンコード) を押したことにする。仮想キーは今の Windows の配列で決まるものにする
    fn press(&self, scan: u32) {
        unsafe {
            let vk = MapVirtualKeyW(scan, MAPVK_VSC_TO_VK);
            let lp = LPARAM((1 | (scan << 16)) as isize);
            PostMessageW(self.hwnd, WM_KEYDOWN, WPARAM(vk as usize), lp).unwrap();
            PostMessageW(self.hwnd, WM_KEYUP, WPARAM(vk as usize), LPARAM(lp.0 | (0xC000_0000u32 as isize))).unwrap();
        }
    }
}

#[test]
#[ignore]
fn e2e_ini_font_linespace_and_window_size() {
    let dir = tmpdir("cfg-font");
    let g = Gui::launch(
        &dir,
        "font",
        "[font]\nname = Consolas\nsize = 14\nwide = MS Gothic\nlinespace = 4\n[window]\ncolumns = 100\nlines = 30\n",
    );
    // ini の値が nvim のオプションにも入る (_vimrc から参照・上書きできる)
    assert_eq!(g.expr("&guifont"), "Consolas:h14");
    assert_eq!(g.expr("&guifontwide"), "MS Gothic");
    assert_eq!(g.expr("&linespace"), "4");
    // 窓は columns × lines 文字の大きさになる (状態ファイルの 1000x500 ではない)
    g.wait_expr("&columns", "100");
    g.wait_expr("&lines", "30");
    // 既定では WSL の補正が入っている
    assert!(g.num("luaeval('#vim.api.nvim_get_autocmds({group = \"nvimgui_wsl\"})')") > 0);

    // 起動後に :set で変えると窓の中身に反映される (窓の大きさはそのまま、文字数が変わる)
    g.expr("execute('set guifont=Consolas:h7')");
    wait_until("小さいフォントで列が増える", 5, || (g.num("&columns") > 160).then_some(()));
    let rows_before = g.num("&lines");
    g.expr("execute('set linespace=20')");
    wait_until("行間を広げると行が減る", 5, || (g.num("&lines") < rows_before).then_some(()));
    g.expr("execute('set linespace=0')");
    wait_until("行間を戻すと行が増える", 5, || (g.num("&lines") > rows_before).then_some(()));
    g.quit();
}

#[test]
#[ignore]
fn e2e_ini_missing_font_and_bad_lines_warn() {
    let dir = tmpdir("cfg-bad");
    // ないフォント名は飛ばして次の候補を使う。書き間違いは Windows のダイアログで知らせる
    let g = Gui::launch(&dir, "bad", "[font]\nname = NoSuchFont123, Consolas\nsize = big\n[nope]\nx = 1\n");
    let dlg = wait_until("書き間違いのダイアログ", 10, || common::owned_dialog(g.hwnd));
    let text = unsafe {
        let mut buf = [0u16; 2048];
        let n = GetDlgItemTextW(dlg, 0xFFFF, &mut buf) as usize; // MessageBox の本文
        String::from_utf16_lossy(&buf[..n])
    };
    assert!(text.contains("書き間違い"), "{text}");
    assert!(text.contains("bad.ini"), "設定ファイルの場所を書く: {text}");
    assert!(text.contains("3 行目") && text.contains("size = big"), "{text}");
    assert!(text.contains("5 行目") && text.contains("[nope]"), "{text}");
    assert!(!text.contains("1 行目") && !text.contains("2 行目"), "正しい行は挙げない: {text}");
    unsafe {
        // OK だけのメッセージボックスはボタンの ID が IDOK でないので、閉じる (Esc と同じ) で閉じる
        PostMessageW(dlg, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
    }
    wait_until("ダイアログが閉じる", 5, || common::owned_dialog(g.hwnd).is_none().then_some(()));
    // nvim 側は「Press ENTER」(hit-enter) で止まっていない。フォントは見つかった Consolas (サイズは既定)
    assert_eq!(g.expr("mode(1)"), "n");
    assert_eq!(g.expr("&guifont"), "NoSuchFont123,Consolas");
    g.quit();
}

#[test]
#[ignore]
fn e2e_ini_wsl_fix_off() {
    let dir = tmpdir("cfg-wsl");
    let g = Gui::launch(&dir, "wsl", "[wsl]\nfix = false\n");
    assert_eq!(g.num("luaeval('#vim.api.nvim_get_autocmds({group = \"nvimgui_wsl\"})')"), 0);
    g.quit();
}

/// 物理キーを押して挿入される文字列
fn typed(g: &Gui, scans: &[u32]) -> String {
    g.expr("luaeval('vim.api.nvim_input(\"ggdGi\")')");
    std::thread::sleep(Duration::from_millis(200));
    for &s in scans {
        g.press(s);
    }
    std::thread::sleep(Duration::from_millis(500));
    g.expr("luaeval('vim.api.nvim_input(\"<Esc>\")')");
    std::thread::sleep(Duration::from_millis(200));
    g.expr("getline(1)")
}

/// 今の Windows の配列で、そのスキャンコードのキーが出す文字 (修飾なし)
fn layout_char(scan: u32) -> Option<char> {
    unsafe {
        let vk = MapVirtualKeyW(scan, MAPVK_VSC_TO_VK);
        let mut b = [0u16; 8];
        let st = [0u8; 256];
        (ToUnicode(vk, scan, Some(&st), &mut b, 4) == 1).then(|| char::from_u32(b[0] as u32)).flatten()
    }
}

#[test]
#[ignore]
fn e2e_ini_us_keyboard_reads_key_positions_as_us() {
    let dir = tmpdir("cfg-us");
    // = ; ' [ \ , . / の位置のキー
    let scans = [0x0D, 0x27, 0x28, 0x1A, 0x2B, 0x33, 0x34, 0x35, 0x02, 0x1E];

    // layout = us: Windows の配列に関係なく US 配列の文字。二重にもならない
    let g = Gui::launch(&dir, "us", "[keyboard]\nlayout = us\n");
    assert_eq!(typed(&g, &scans), r"=;'[\,./1a");
    g.quit();

    // 既定 (auto): Windows の配列どおり (日本語配列なら ^ ; : @ ] ...)
    let g = Gui::launch(&dir, "auto", "");
    let want: String = scans.iter().filter_map(|&s| layout_char(s)).collect();
    assert_eq!(typed(&g, &scans), want);
    g.quit();
}

#[test]
#[ignore]
fn e2e_ini_tray_on_off_and_autostart() {
    run_unregister();
    let dir = tmpdir("cfg-tray");

    // 1. enabled = false (既定) ならトレイは始まらない
    let g = Gui::launch(&dir, "off", "[tray]\nautostart = true\n");
    std::thread::sleep(Duration::from_secs(1));
    assert!(tray_window().is_none(), "無効ならトレイを始めない");
    assert!(!run_registered(), "enabled でなければ自動開始は登録しない");
    g.quit();

    // 2. enabled = true: 普通に起動するとトレイが始まり、待機ウィンドウを用意する。autostart = true で
    //    ログオン時のタスクとして登録される。旧方式 (Run キー) の登録が残っていれば消す
    let st = Command::new("reg").args(["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", "old", "/f"]).output().unwrap();
    assert!(st.status.success());
    let ini = "[tray]\nenabled = true\nautostart = true\n";
    let g = Gui::launch(&dir, "on", ini);
    wait_until("トレイが始まる", 10, tray_window);
    wait_until("待機ウィンドウ", 20, || (standby_count() == 1).then_some(()));
    wait_until("自動開始の登録", 10, || run_registered().then_some(()));
    wait_until("旧方式の登録が消える", 10, || (!run_key_registered()).then_some(()));
    let out = Command::new("schtasks").args(["/query", "/tn", RUN_VALUE, "/xml"]).output().unwrap();
    let v = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(v.contains("<Arguments>--tray</Arguments>") && v.to_lowercase().contains("neovim-wingui.exe"), "{v}");
    assert!(v.contains("<LogonTrigger>") && v.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"), "{v}");

    // 3. autostart = false に書き換えると、トレイが気付いて登録を消す (トレイは続く)
    let cfg = dir.join("on.ini");
    std::thread::sleep(Duration::from_millis(1100)); // 更新時刻を確実に変える
    std::fs::write(&cfg, "[tray]\nenabled = true\nautostart = false\n").unwrap();
    wait_until("自動開始の登録が消える", 10, || (!run_registered()).then_some(()));
    assert!(tray_window().is_some());
    // 設定が変わったので待機ウィンドウは作り直される
    wait_until("待機ウィンドウ (作り直し)", 20, || (standby_count() == 1).then_some(()));

    // 4. enabled = false に書き換えると、トレイは待機ウィンドウを閉じて終わる。表示中の窓は残る
    std::thread::sleep(Duration::from_millis(1100));
    std::fs::write(&cfg, "[tray]\nenabled = false\n").unwrap();
    wait_until("トレイが終わる", 10, || tray_window().is_none().then_some(()));
    wait_until("待機ウィンドウが閉じる", 10, || (standby_count() == 0).then_some(()));
    assert!(unsafe { IsWindow(g.hwnd) }.as_bool());
    assert_eq!(g.expr("1"), "1");
    g.quit();
    run_unregister();
}

#[test]
#[ignore]
fn e2e_installer_enable_tray_and_tray_exit() {
    // インストーラーの「タスクトレイに待機」: --enable-tray で設定ファイルを作って有効にし、すぐ始める。
    // アップデート・アンインストール前は --tray-exit (または窓への WM_CLOSE) で終わらせる
    run_unregister();
    let dir = tmpdir("cfg-installer");
    let cfg = dir.join("neovim-wingui.ini");
    let run = |arg: &str| {
        let st = Command::new(EXE)
            .env("NVIMGUI_INSTANCE", common::instance())
            .arg(arg)
            .env("NVIMGUI_CONFIG", &cfg)
            .env("NVIMGUI_RUN_VALUE", RUN_VALUE)
            .env("NVIMGUI_STANDBY_NVIM_ARGS", STANDBY_ARGS)
            .status()
            .unwrap();
        assert!(st.success(), "{arg}");
    };

    // 1. 設定ファイルがない状態から: ひな形を作り、[tray] だけ有効にする
    let t = Instant::now();
    run("--enable-tray");
    assert!(t.elapsed() < Duration::from_secs(5), "すぐ終わる");
    let text = std::fs::read_to_string(&cfg).unwrap();
    assert!(text.contains("\r\nenabled = true\r\n") && text.contains("\r\nautostart = true\r\n"), "{text}");
    assert!(text.contains("name = Myrica M, Consolas") && text.contains("layout = auto"), "ほかは既定値のまま");
    wait_until("トレイが始まる", 10, tray_window);
    wait_until("待機ウィンドウ", 20, || (standby_count() == 1).then_some(()));
    assert!(run_registered(), "自動開始の登録");

    // 2. --tray-exit: トレイと待機ウィンドウが終わるまで待って戻る
    run("--tray-exit");
    assert!(tray_window().is_none());
    assert_eq!(standby_count(), 0);

    // 3. 既にある設定ファイルは、ほかの行を変えずに書き換える
    std::fs::write(&cfg, "[font]\nsize = 13\n[tray]\nenabled = false ; 一時的に\n").unwrap();
    run("--enable-tray");
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "[font]\nsize = 13\n[tray]\nenabled = true\nautostart = true\n");
    let h = wait_until("トレイが始まる (2 回目)", 10, tray_window);
    wait_until("待機ウィンドウ (2 回目)", 20, || (standby_count() == 1).then_some(()));

    // 4. アップデート (Restart Manager) と同じく WM_CLOSE で頼まれても、待機ウィンドウごと終わる
    unsafe {
        PostMessageW(h, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
    }
    wait_until("WM_CLOSE でトレイが終わる", 10, || tray_window().is_none().then_some(()));
    wait_until("待機ウィンドウも閉じる", 10, || (standby_count() == 0).then_some(()));
    run_unregister();
}
