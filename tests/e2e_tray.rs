//! 事前起動 (タスクトレイ常駐 + 隠れた待機ウィンドウ) の E2E テスト。
//! 実際に `neovim-wingui --tray` を起動し、待機ウィンドウが用意されること・普通の起動がそれを使って
//! すぐ終わること・トレイの終了で待機ウィンドウも閉じることを確かめる。
//!
//! 画面に窓が出るので普段の `cargo test` では動かさない: `cargo test --release --test e2e_tray -- --ignored`。
//! 待機ウィンドウの nvim は NVIMGUI_STANDBY_NVIM_ARGS で --clean --listen 付きにする (_vimrc は読まない)。
//! テストの窓・トレイは NVIMGUI_INSTANCE で本物と分けるので、ふだんの neovim-wingui が動いていても干渉しない。

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

mod common;

const EXE: &str = env!("CARGO_BIN_EXE_neovim-wingui");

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

fn tray_window() -> Option<HWND> {
    common::tray_window()
}

/// neovim-wingui の窓をすべて (待機ウィンドウか, 見えているか, pid)
fn windows() -> Vec<(HWND, bool, bool, u32)> {
    let mut v = Vec::new();
    unsafe {
        let mut after = HWND::default();
        while let Ok(h) = FindWindowExW(None, after, w!("neovim-wingui"), None) {
            if h.0.is_null() {
                break;
            }
            let standby = !GetPropW(h, w!("nvimgui_standby")).0.is_null();
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if common::mine(h) {
                v.push((h, standby, IsWindowVisible(h).as_bool(), pid));
            }
            after = h;
        }
    }
    v
}

fn standbys() -> Vec<(HWND, u32)> {
    windows().into_iter().filter(|w| w.1).map(|w| (w.0, w.3)).collect()
}

fn pipe_of(pid: u32) -> String {
    format!(r"\\.\pipe\nvimgui-e2e-sb-{pid}")
}

fn try_expr(pipe: &str, e: &str) -> Option<String> {
    let out = Command::new("nvim").args(["--clean", "--headless", "--server", pipe, "--remote-expr", e]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn expr(pipe: &str, e: &str) -> String {
    try_expr(pipe, e).unwrap_or_else(|| panic!("remote-expr 失敗: {e}"))
}

fn same_path(a: &str, b: &Path) -> bool {
    let n = |s: &str| s.replace('/', r"\").trim_end_matches('\\').to_lowercase();
    n(a) == n(&b.to_string_lossy())
}

struct Tray {
    child: Child,
    state: PathBuf,
    cfg: PathBuf,
}

/// テスト用の自動開始の登録名 (本物の "neovim-wingui" には触れない)
const RUN_VALUE: &str = "neovim-wingui-e2e-test";

impl Tray {
    fn start(dir: &Path) -> Tray {
        Tray::start_with(dir, r"--clean --listen \\.\pipe\nvimgui-e2e-sb-{pid}")
    }

    /// 待機ウィンドウの nvim の引数を指定して起動する ({pid} は待機ウィンドウのプロセス id)
    fn start_with(dir: &Path, standby_args: &str) -> Tray {
        let state = dir.join("state.json");
        std::fs::write(&state, r#"{"x":150,"y":150,"w":900,"h":500,"maximized":false}"#).unwrap();
        let cfg = dir.join("config.ini");
        std::fs::write(&cfg, "[tray]\nenabled = true\n").unwrap();
        let child = Command::new(EXE)
            .env("NVIMGUI_INSTANCE", common::instance())
            .arg("--tray")
            .env("NVIMGUI_STATE_FILE", &state)
            .env("NVIMGUI_CONFIG", &cfg)
            .env("NVIMGUI_RUN_VALUE", RUN_VALUE)
            .env("NVIMGUI_STANDBY_NVIM_ARGS", standby_args)
            .spawn()
            .expect("トレイの起動");
        wait_until("トレイの窓", 10, tray_window);
        Tray { child, state, cfg }
    }

    /// トレイのメニューの「終了」
    fn exit(mut self) {
        if let Some(t) = tray_window() {
            unsafe {
                let _ = PostMessageW(t, WM_COMMAND, WPARAM(3), LPARAM(0));
            }
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        panic!("トレイが終わらない");
    }

    /// 普通に起動する (トレイと同じ状態ファイル)。終わるまで待ち、かかった時間を返す
    fn launch(&self, cwd: &Path, args: &[&str]) -> Duration {
        let t = Instant::now();
        let mut c = Command::new(EXE)
            .env("NVIMGUI_INSTANCE", common::instance())
            .env("NVIMGUI_STATE_FILE", &self.state)
            .env("NVIMGUI_CONFIG", &self.cfg)
            .env("NVIMGUI_RUN_VALUE", RUN_VALUE)
            .current_dir(cwd).args(args).spawn().unwrap();
        loop {
            if let Ok(Some(_)) = c.try_wait() {
                return t.elapsed();
            }
            if t.elapsed() > Duration::from_secs(10) {
                let _ = c.kill();
                panic!("起動側が終わらない (待機ウィンドウを使わずに自分で開いた?)");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// 待機ウィンドウが 1 つでき、その nvim が応答するまで待つ。(hwnd, pid)
fn ready_standby(exclude: &[u32]) -> (HWND, u32) {
    let (h, pid) = wait_until("待機ウィンドウ", 20, || standbys().into_iter().find(|s| !exclude.contains(&s.1)));
    wait_until("待機ウィンドウの nvim", 20, || try_expr(&pipe_of(pid), "1").filter(|s| s == "1"));
    (h, pid)
}

/// 以前は本物のトレイがあると飛ばしていたが、NVIMGUI_INSTANCE で分けたので常に動かす
fn real_tray_running() -> bool {
    false
}

#[test]
#[ignore]
fn e2e_tray_standby_is_used_by_launch() {
    if real_tray_running() {
        return;
    }
    let dir = tmpdir("tray");
    std::fs::write(dir.join("hello.txt"), "hello\n").unwrap();
    let tray = Tray::start(&dir);

    // 1. 隠れた待機ウィンドウが用意される
    let (h1, pid1) = ready_standby(&[]);
    assert!(!unsafe { IsWindowVisible(h1) }.as_bool(), "待機ウィンドウは見えない");

    // 2. 普通の起動 (ファイル 1 つ・相対パス) は待機ウィンドウを使ってすぐ終わる
    let took = tray.launch(&dir, &["hello.txt"]);
    assert!(took < Duration::from_secs(3), "起動側は nvim を待たずに終わる: {took:?}");
    wait_until("待機ウィンドウが表示される", 5, || unsafe { IsWindowVisible(h1) }.as_bool().then_some(()));
    let p1 = pipe_of(pid1);
    wait_until("ファイルが開く", 5, || (expr(&p1, "expand('%:t')") == "hello.txt").then_some(()));
    assert_eq!(expr(&p1, "getline(1)"), "hello");
    assert!(same_path(&expr(&p1, "getcwd()"), &dir), "カレントディレクトリは起動側のもの: {}", expr(&p1, "getcwd()"));
    assert!(windows().iter().any(|w| w.0 == h1 && !w.1), "目印は外れている");
    // 状態ファイルの位置に出る
    let mut rc = RECT::default();
    unsafe { GetWindowRect(h1, &mut rc).unwrap() };
    assert_eq!((rc.left, rc.top), (150, 150));

    // 3. トレイが次の待機ウィンドウを用意する
    let (h2, pid2) = ready_standby(&[pid1]);
    assert_ne!(h1, h2);

    // 4. 表示中のウィンドウがあれば、ファイルはそちらに渡す (待機ウィンドウは使わない)
    std::fs::write(dir.join("second.txt"), "2\n").unwrap();
    tray.launch(&dir, &["second.txt"]);
    wait_until("表示中の窓で開く", 5, || (expr(&p1, "expand('%:t')") == "second.txt").then_some(()));
    assert!(standbys().iter().any(|s| s.1 == pid2), "待機ウィンドウはそのまま");
    assert!(!unsafe { IsWindowVisible(h2) }.as_bool());

    // 5. トレイの終了で待機ウィンドウは閉じ、表示中のウィンドウは残る
    tray.exit();
    wait_until("待機ウィンドウが閉じる", 10, || standbys().is_empty().then_some(()));
    assert!(unsafe { IsWindow(h1) }.as_bool(), "使用中の窓は残る");
    let _ = try_expr(&p1, "execute('qa!')");
    wait_until("窓が閉じる", 10, || (!unsafe { IsWindow(h1) }.as_bool()).then_some(()));
}

#[test]
#[ignore]
fn e2e_tray_new_window_without_files_and_nvim_options() {
    if real_tray_running() {
        return;
    }
    let dir = tmpdir("tray2");
    std::fs::write(dir.join("x.txt"), "x\n").unwrap();
    let tray = Tray::start(&dir);
    let (h1, pid1) = ready_standby(&[]);

    // 引数なしの起動も待機ウィンドウを使う (空のバッファ)
    let took = tray.launch(&dir, &[]);
    assert!(took < Duration::from_secs(3), "{took:?}");
    wait_until("表示", 5, || unsafe { IsWindowVisible(h1) }.as_bool().then_some(()));
    let p1 = pipe_of(pid1);
    assert_eq!(expr(&p1, "bufname('%')"), "");
    assert!(same_path(&expr(&p1, "getcwd()"), &dir));

    // nvim のオプション付き (-R) は待機ウィンドウを使わず、自分で開く
    let (h2, pid2) = ready_standby(&[pid1]);
    let pipe3 = format!(r"\\.\pipe\nvimgui-e2e-tray2-own-{}", std::process::id());
    let mut own = Command::new(EXE)
            .env("NVIMGUI_INSTANCE", common::instance())
        .env("NVIMGUI_STATE_FILE", &tray.state)
        .env("NVIMGUI_CONFIG", &tray.cfg)
        .env("NVIMGUI_RUN_VALUE", RUN_VALUE)
        .current_dir(&dir)
        .args(["--clean", "--listen", &pipe3, "-R", "x.txt"])
        .spawn()
        .unwrap();
    wait_until("自分で開いた nvim", 15, || try_expr(&pipe3, "&readonly").filter(|s| s == "1"));
    assert!(standbys().iter().any(|s| s.0 == h2 && s.1 == pid2), "待機ウィンドウは使われない");
    let _ = try_expr(&pipe3, "execute('qa!')");
    let _ = try_expr(&p1, "execute('qa!')");
    let t = Instant::now();
    while own.try_wait().ok().flatten().is_none() && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = own.kill();
    tray.exit();
    wait_until("待機ウィンドウが閉じる", 10, || standbys().is_empty().then_some(()));
}

#[test]
#[ignore]
fn e2e_tray_standby_recreated_when_sourced_script_changes() {
    let dir = tmpdir("tray3");
    let init = dir.join("init.vim");
    std::fs::write(&init, "let g:e2e_init = 1\n").unwrap();
    // init.vim の隣の .lua (luafile / require で読むものは読み込んだスクリプトの一覧に出ないが、監視する)
    let side = dir.join("side.lua");
    std::fs::write(&side, "").unwrap();
    // 監視しないもの (隣でも .vim / .lua 以外)
    let other = dir.join("notes.txt");
    std::fs::write(&other, "").unwrap();
    let args = format!(r"-u {} --noplugin -i NONE --listen \\.\pipe\nvimgui-e2e-sb-{{pid}}", init.display());
    let tray = Tray::start_with(&dir, &args);
    let (_, pid1) = ready_standby(&[]);
    assert_eq!(expr(&pipe_of(pid1), "g:e2e_init"), "1");
    // 監視が始まるのを待つ (読み込みが終わってから問い合わせる)
    std::thread::sleep(Duration::from_secs(2));

    // 1. 関係ないファイルが変わっても作り直さない
    std::fs::write(&other, "x").unwrap();
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(standbys().iter().map(|s| s.1).collect::<Vec<_>>(), [pid1], "notes.txt では作り直さない");

    // 2. init.vim を書き換えると、新しい設定の待機ウィンドウに替わる
    std::fs::write(&init, "let g:e2e_init = 2\n").unwrap();
    let (_, pid2) = ready_standby(&[pid1]);
    assert_eq!(expr(&pipe_of(pid2), "g:e2e_init"), "2");
    wait_until("古い待機ウィンドウが閉じる", 10, || (!standbys().iter().any(|s| s.1 == pid1)).then_some(()));
    assert_eq!(standbys().len(), 1);

    // 3. 隣の .lua でも作り直す。ただし 1 分以内に続いたので、次を作るのは 1 分待つ
    //    (設定ファイルを何かが書き換え続けても、nvim を起動し直し続けない)
    std::thread::sleep(Duration::from_secs(2));
    std::fs::write(&side, "-- changed").unwrap();
    wait_until("古い待機ウィンドウが閉じる", 10, || (!standbys().iter().any(|s| s.1 == pid2)).then_some(()));
    let closed = Instant::now();
    std::thread::sleep(Duration::from_secs(10));
    assert!(standbys().is_empty(), "続けて古くなったときは、すぐには作り直さない");
    let pid3 = wait_until("1 分後に作り直す", 80, || standbys().into_iter().find(|s| s.1 != pid2).map(|s| s.1));
    assert!(closed.elapsed() >= Duration::from_secs(50), "{:?}", closed.elapsed());
    wait_until("待機ウィンドウの nvim", 20, || try_expr(&pipe_of(pid3), "1").filter(|s| s == "1"));

    tray.exit();
    wait_until("待機ウィンドウが閉じる", 10, || standbys().is_empty().then_some(()));
}
