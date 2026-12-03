//! 実際の neovim-wingui の窓を 2 つ起動して、タブのドラッグ (並べ替え・別ウィンドウへ移す・外に落として
//! 新しいウィンドウ) を確かめる E2E テスト。マウス操作は窓へのメッセージ (WM_LBUTTONDOWN など) で送り、
//! 結果は各窓の nvim に --listen のパイプでつないで調べる。
//!
//! 画面に窓が出るので普段の `cargo test` では動かさない: `cargo test --release -- --ignored` で実行する。
//! nvim は --clean で起動する (_vimrc もプラグインも読まない)。窓の位置の保存先も一時ファイルにする。

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::WindowsAndMessaging::*;

mod common;

const EXE: &str = env!("CARGO_BIN_EXE_neovim-wingui");

struct Gui {
    child: Child,
    pipe: String,
    hwnd: HWND,
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nvimgui-e2e-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// pid のプロセスが持つ neovim-wingui の窓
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

/// neovim-wingui の窓をすべて
/// neovim-wingui の窓すべて (このテストが起動したものだけ)
fn all_windows() -> Vec<HWND> {
    common::my_windows()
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

impl Gui {
    /// (x, y) に窓を出し、nvim に args を渡して起動する
    fn launch(dir: &Path, tag: &str, x: i32, y: i32, args: &[&str]) -> Gui {
        let pipe = format!(r"\\.\pipe\nvimgui-e2e-{tag}-{}", std::process::id());
        // タブを外に落として開く新しい窓の nvim も _vimrc を読まず、テストから話しかけられるようにする
        let spawn_pipe = format!("{pipe}-spawn");
        let state = dir.join(format!("state-{tag}.json"));
        std::fs::write(&state, format!(r#"{{"x":{x},"y":{y},"w":1000,"h":500,"maximized":false}}"#)).unwrap();
        // 設定ファイルは空 (既定値)。ユーザーの neovim-wingui.ini を読まない
        let cfg = dir.join(format!("config-{tag}.ini"));
        std::fs::write(&cfg, "").unwrap();
        let child = Command::new(EXE)
            .env("NVIMGUI_INSTANCE", common::instance())
            .env("NVIMGUI_STATE_FILE", &state)
            .env("NVIMGUI_CONFIG", &cfg)
            .env("NVIMGUI_RUN_VALUE", "neovim-wingui-e2e-test")
            .env("NVIMGUI_SPAWN_NVIM_ARGS", format!("--clean --listen {spawn_pipe}"))
            .current_dir(dir)
            .arg("--new-window")
            .args(["--clean", "--listen", &pipe])
            .args(args)
            .spawn()
            .expect("起動");
        let pid = child.id();
        let hwnd = wait_until("窓", 15, || find_window(pid));
        let g = Gui { child, pipe, hwnd };
        wait_until("nvim のパイプ", 15, || g.try_expr("1").filter(|s| s == "1"));
        // 手前に出して、ドロップ先の判定 (WindowFromPoint) で他の窓に隠れないようにする
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
        g
    }

    fn try_expr(&self, e: &str) -> Option<String> {
        try_expr_on(&self.pipe, e)
    }

    /// タブを外に落として開いた新しい窓の nvim で式を評価する
    fn spawned_expr(&self, e: &str) -> Option<String> {
        try_expr_on(&format!("{}-spawn", self.pipe), e)
    }

    fn expr(&self, e: &str) -> String {
        self.try_expr(e).unwrap_or_else(|| panic!("remote-expr 失敗: {e}"))
    }

    /// 各タブのバッファ名の末尾 (ファイル名) を並び順に
    fn tab_names(&self) -> Vec<String> {
        let s = self.expr(r#"join(map(range(1, tabpagenr('$')), {_, t -> fnamemodify(bufname(tabpagebuflist(t)[tabpagewinnr(t) - 1]), ':t')}), '|')"#);
        s.split('|').map(|x| x.to_string()).collect()
    }

    fn post(&self, msg: u32, x: i32, y: i32) {
        let lp = ((y as u16 as u32) << 16 | (x as u16 as u32)) as isize;
        let wp = if msg == WM_LBUTTONDOWN || msg == WM_MOUSEMOVE { 1 } else { 0 }; // MK_LBUTTON
        unsafe {
            PostMessageW(self.hwnd, msg, WPARAM(wp), LPARAM(lp)).unwrap();
        }
    }

    /// クライアント座標 (x, y) のタブを押して、別の窓のクライアント座標 (tx, ty) まで動かして離す
    fn drag_tab(&self, x: i32, y: i32, target: HWND, tx: i32, ty: i32) {
        let to = unsafe {
            let mut p = POINT { x: tx, y: ty };
            let _ = ClientToScreen(target, &mut p);
            let _ = ScreenToClient(self.hwnd, &mut p);
            p
        };
        self.post(WM_LBUTTONDOWN, x, y);
        self.post(WM_MOUSEMOVE, x + 20, y + 20);
        self.post(WM_MOUSEMOVE, to.x, to.y);
        self.post(WM_LBUTTONUP, to.x, to.y);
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
}

fn try_expr_on(pipe: &str, e: &str) -> Option<String> {
    let out = Command::new("nvim").args(["--clean", "--headless", "--server", pipe, "--remote-expr", e]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// タブバーの n 番目 (0 始まり) のタブの中ほど (幅 1000px の窓ではタブは 200px 幅、左端 4px、間 2px)
fn tab_point(n: i32) -> (i32, i32) {
    (4 + n * 202 + 60, 10)
}

#[test]
#[ignore]
fn e2e_reorder_tabs_by_drag() {
    let dir = tmpdir("reorder");
    for f in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(f), f).unwrap();
    }
    let g = Gui::launch(&dir, "reorder", 200, 200, &["-p", "a.txt", "b.txt", "c.txt"]);
    wait_until("タブ 3 枚", 10, || (g.tab_names().len() == 3).then_some(()));
    // a を c の後ろへ
    let (x, y) = tab_point(0);
    let (tx, ty) = tab_point(2);
    g.drag_tab(x, y, g.hwnd, tx + 80, ty);
    wait_until("並べ替え", 10, || (g.tab_names() == ["b.txt", "c.txt", "a.txt"]).then_some(()));
    // 動かしたタブが今のタブ
    assert_eq!(g.expr("tabpagenr()"), "3");
    // c を先頭へ
    let (x, y) = tab_point(1);
    let (tx, ty) = tab_point(0);
    g.drag_tab(x, y, g.hwnd, tx - 50, ty);
    wait_until("先頭へ", 10, || (g.tab_names() == ["c.txt", "b.txt", "a.txt"]).then_some(()));
    // 自分の前後に落としても変わらない
    let (x, y) = tab_point(1);
    g.drag_tab(x, y, g.hwnd, x + 30, y);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(g.tab_names(), ["c.txt", "b.txt", "a.txt"]);
    g.quit();
}

#[test]
#[ignore]
fn e2e_move_tab_to_other_window() {
    let dir = tmpdir("move");
    std::fs::write(dir.join("one.txt"), "one").unwrap();
    std::fs::write(dir.join("two 100%.txt"), "two").unwrap();
    std::fs::write(dir.join("other.txt"), "other").unwrap();
    let a = Gui::launch(&dir, "moveA", 100, 150, &["-p", "one.txt", "two 100%.txt"]);
    let b = Gui::launch(&dir, "moveB", 100, 750, &["other.txt"]);
    wait_until("A のタブ 2 枚", 10, || (a.tab_names().len() == 2).then_some(()));
    // A の 2 枚目を B のタブバーの空き (右の方) へ
    let (x, y) = tab_point(1);
    a.drag_tab(x, y, b.hwnd, 700, 10);
    wait_until("B が受け取る", 10, || (b.tab_names() == ["other.txt", "two 100%.txt"]).then_some(()));
    wait_until("A から消える", 10, || (a.tab_names() == ["one.txt"]).then_some(()));
    assert_eq!(b.expr("getline(1)"), "two");
    // A ではバッファも閉じている (スワップが残らない)
    assert_eq!(a.expr(r#"bufexists(fnamemodify('two 100%.txt', ':p'))"#), "0");
    a.quit();
    b.quit();
}

#[test]
#[ignore]
fn e2e_move_modified_tab_carries_changes() {
    // 名前あり・未保存のタブ: 送り先で同じファイルとして開き、変更・未保存・undo の履歴を引き継ぐ
    let dir = tmpdir("modified");
    std::fs::write(dir.join("m1.txt"), "m1").unwrap();
    std::fs::write(dir.join("m2.txt"), "m2").unwrap();
    let a = Gui::launch(&dir, "modA", 100, 150, &["-p", "m1.txt", "m2.txt"]);
    let b = Gui::launch(&dir, "modB", 100, 750, &[]);
    wait_until("A のタブ 2 枚", 10, || (a.tab_names().len() == 2).then_some(()));
    a.expr("execute('2tabnext | call setline(1, \"changed\") | call append(1, \"日本語\")')");
    let (x, y) = tab_point(1);
    a.drag_tab(x, y, b.hwnd, 700, 10);
    wait_until("B が受け取る", 10, || (b.tab_names() == ["", "m2.txt"]).then_some(()));
    wait_until("A から消える", 10, || (a.tab_names() == ["m1.txt"]).then_some(()));
    assert_eq!(b.expr("join(getline(1, '$'), '|')"), "changed|日本語");
    assert_eq!(b.expr("&modified"), "1", "未保存のまま");
    // A ではバッファも閉じている (スワップが残らないので B で警告が出ない)
    assert_eq!(a.expr(r#"bufexists(fnamemodify('m2.txt', ':p'))"#), "0");
    // undo の履歴も移っている
    b.expr("execute('silent normal! u')");
    b.expr("execute('silent normal! u')");
    assert_eq!(b.expr("join(getline(1, '$'), '|')"), "m2", "u で編集前に戻る");
    assert_eq!(std::fs::read_to_string(dir.join("m2.txt")).unwrap(), "m2", "ファイルは書き換えない");
    // 一時ファイルが残らない
    let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&format!("neovim-wingui-{}-", a.child.id())))
        .collect();
    assert!(left.is_empty(), "{left:?}");
    b.expr("execute('silent! %bwipeout!')");
    a.quit();
    b.quit();
}

#[test]
#[ignore]
fn e2e_move_modified_tab_to_new_window() {
    // 名前あり・未保存のタブを窓の外に落とす: 新しい窓で同じファイルとして開き、変更を引き継ぐ
    let dir = tmpdir("modnew");
    std::fs::write(dir.join("k1.txt"), "k1").unwrap();
    std::fs::write(dir.join("k2.txt"), "k2").unwrap();
    let a = Gui::launch(&dir, "modnewA", 100, 150, &["-p", "k1.txt", "k2.txt"]);
    wait_until("A のタブ 2 枚", 10, || (a.tab_names().len() == 2).then_some(()));
    a.expr("execute('2tabnext | call setline(1, \"edited\")')");
    let before = all_windows();
    let (x, y) = tab_point(1);
    a.post(WM_LBUTTONDOWN, x, y);
    a.post(WM_MOUSEMOVE, x + 20, y + 20);
    a.post(WM_MOUSEMOVE, x + 30, 900);
    a.post(WM_LBUTTONUP, x + 30, 900);
    let new = wait_until("新しい窓", 15, || all_windows().into_iter().find(|h| !before.contains(h)));
    wait_until("A から消える", 10, || (a.tab_names() == ["k1.txt"]).then_some(()));
    wait_until("新しい窓が受け取る", 15, || {
        a.spawned_expr("fnamemodify(bufname(), ':t') . '|' . getline(1) . '|' . &modified").filter(|s| s == "k2.txt|edited|1")
    });
    assert_eq!(a.spawned_expr("tabpagenr('$')").as_deref(), Some("1"), "空のタブを作らない");
    let _ = a.spawned_expr("execute('silent! %bwipeout!')");
    unsafe {
        let _ = PostMessageW(new, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    a.quit();
}

#[test]
#[ignore]
fn e2e_move_tab_shown_elsewhere_leaves_read_only_view() {
    // 同じバッファを他のタブにも表示している: 未保存の変更ごと移し、元の窓には読み取り専用の表示が残る。
    // 送り先で保存すると、元の窓の表示もそれを読み直す。送り先で警告 (スワップ) は出ない
    let dir = tmpdir("shared");
    std::fs::write(dir.join("s1.txt"), "s1").unwrap();
    std::fs::write(dir.join("s2.txt"), "s2").unwrap();
    let a = Gui::launch(&dir, "sharedA", 100, 150, &["-p", "s1.txt", "s2.txt"]);
    let b = Gui::launch(&dir, "sharedB", 100, 750, &[]);
    wait_until("A のタブ 2 枚", 10, || (a.tab_names().len() == 2).then_some(()));
    a.expr("execute('2tabnext | call setline(1, \"shared\") | tab split')");
    wait_until("A のタブ 3 枚", 10, || (a.tab_names() == ["s1.txt", "s2.txt", "s2.txt"]).then_some(()));
    let (x, y) = tab_point(2);
    a.drag_tab(x, y, b.hwnd, 700, 10);
    wait_until("B が受け取る", 10, || (b.tab_names() == ["", "s2.txt"]).then_some(()));
    wait_until("A は 2 枚に", 10, || (a.tab_names() == ["s1.txt", "s2.txt"]).then_some(()));
    assert!(common::owned_dialog(a.hwnd).is_none() && common::owned_dialog(b.hwnd).is_none(), "ダイアログは出ない");
    assert_eq!(b.expr("getline(1) . '|' . &modified . '|' . &modifiable"), "shared|1|1");
    assert_eq!(b.expr("v:swapcommand . execute('messages') =~# 'ATTENTION'"), "0", "スワップの警告は出ない");
    // A の残った表示は読み取り専用のファイルの内容
    assert_eq!(a.expr("execute('2tabnext') . getline(1) . '|' . &modified . '|' . &modifiable . '|' . &readonly"), "s2|0|0|1");
    // B で保存すると、A の表示も読み直せる
    b.expr("execute('write')");
    std::thread::sleep(Duration::from_millis(1100));
    a.expr("execute('silent! checktime')");
    wait_until("A が読み直す", 10, || (a.expr("getline(1)") == "shared").then_some(()));
    a.quit();
    b.quit();
}

#[test]
#[ignore]
fn e2e_move_unnamed_tab_carries_text() {
    let dir = tmpdir("unnamed");
    std::fs::write(dir.join("n.txt"), "n").unwrap();
    let a = Gui::launch(&dir, "unA", 100, 150, &["n.txt"]);
    let b = Gui::launch(&dir, "unB", 100, 750, &[]);
    a.expr("execute('tabnew | call setline(1, [\"hello\", \"日本語\"])')");
    wait_until("A のタブ 2 枚", 10, || (a.tab_names().len() == 2).then_some(()));
    let (x, y) = tab_point(1);
    a.drag_tab(x, y, b.hwnd, 700, 10);
    wait_until("B が中身を受け取る", 10, || (b.expr("tabpagenr('$')") == "2").then_some(()));
    assert_eq!(b.expr("join(getline(1, '$'), '|')"), "hello|日本語");
    assert_eq!(b.expr("&modified"), "1", "未保存のまま");
    wait_until("A から消える", 10, || (a.expr("tabpagenr('$')") == "1").then_some(()));
    b.expr("execute('silent! %bwipeout!')");
    a.quit();
    b.quit();
}

#[test]
#[ignore]
fn e2e_drop_outside_opens_new_window() {
    let dir = tmpdir("outside");
    std::fs::write(dir.join("p.txt"), "p").unwrap();
    std::fs::write(dir.join("q.txt"), "q").unwrap();
    let a = Gui::launch(&dir, "outA", 100, 150, &["-p", "p.txt", "q.txt"]);
    wait_until("A のタブ 2 枚", 10, || (a.tab_names().len() == 2).then_some(()));
    let before = all_windows();
    // 窓の下の外 (どの neovim-wingui の窓でもない所) に落とす
    let (x, y) = tab_point(1);
    a.post(WM_LBUTTONDOWN, x, y);
    a.post(WM_MOUSEMOVE, x + 20, y + 20);
    a.post(WM_MOUSEMOVE, x + 30, 900);
    a.post(WM_LBUTTONUP, x + 30, 900);
    let new = wait_until("新しい窓", 15, || all_windows().into_iter().find(|h| !before.contains(h)));
    wait_until("A から消える", 10, || (a.tab_names() == ["p.txt"]).then_some(()));
    // 新しい窓のタイトル (nvim の titlestring が効いていなくてもクラスで判別できる) を閉じる
    unsafe {
        let _ = PostMessageW(new, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    a.quit();
}
