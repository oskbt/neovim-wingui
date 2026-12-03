//! WSL のファイルの読み書きのテスト (\\wsl.localhost\<distro>\... を Windows の nvim で開いて保存する)。
//! 素の nvim (--clean) + SETUP_LUA で動かし、結果は WSL 側のコマンド (stat / od など) で確かめる。
//! WSL がない・ディストリが起動できない環境では飛ばす。ディストリは NVIMGUI_TEST_WSL_DISTRO で指定できる
//! (なければ既定のディストリ)。

use crate::lua_tests::lua_test;
use std::process::Command;

/// テストに使うディストリ名 (なければ None)
fn distro() -> Option<String> {
    if let Ok(d) = std::env::var("NVIMGUI_TEST_WSL_DISTRO") {
        return Some(d);
    }
    let out = Command::new("wsl").args(["-l", "-q"]).output().ok()?;
    // wsl -l の出力は UTF-16LE
    let words: Vec<u16> = out.stdout.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let s = String::from_utf16_lossy(&words);
    s.lines().map(|l| l.trim().trim_matches('\0').to_string()).find(|l| !l.is_empty())
}

/// WSL 側で sh -c を実行して標準出力を返す
fn sh(d: &str, cmd: &str) -> String {
    let out = Command::new("wsl").args(["-d", d, "--", "sh", "-c", cmd]).output().expect("wsl");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// WSL 側の作業ディレクトリ (Linux パス, Windows から見た UNC パス) を作る
struct WslDir {
    d: String,
    linux: String,
    unc: String,
}

impl WslDir {
    fn new(tag: &str) -> Option<WslDir> {
        let d = distro()?;
        let linux = format!("/tmp/nvimgui-test-{tag}-{}", std::process::id());
        let made = sh(&d, &format!("rm -rf '{linux}' && mkdir -p '{linux}' && echo ok"));
        if !made.contains("ok") {
            eprintln!("WSL ({d}) が使えないので飛ばす");
            return None;
        }
        let unc = format!(r"\\wsl.localhost\{d}{}", linux.replace('/', r"\"));
        Some(WslDir { d, linux, unc })
    }
    fn sh(&self, cmd: &str) -> String {
        sh(&self.d, &format!("cd '{}' && {cmd}", self.linux))
    }
    /// Lua の文字列リテラル ([==[...]==]) にした UNC パス
    fn lua_path(&self, name: &str) -> String {
        format!("[==[{}\\{name}]==]", self.unc)
    }
}

impl Drop for WslDir {
    fn drop(&mut self) {
        let _ = sh(&self.d, &format!("rm -rf '{}'", self.linux));
    }
}

#[test]
fn wsl_edit_keeps_lf_and_permissions() {
    // Linux で作った LF のファイルを開いて保存しても、LF のまま・実行権限もそのまま
    let Some(w) = WslDir::new("lf") else { return };
    w.sh("printf '#!/bin/sh\\necho one\\n' > run.sh && chmod 755 run.sh");
    lua_test(&format!(
        r#"
        local p = {p}
        nvimgui_open_at(-1, -1, p)
        eq('LF と判定', vim.bo.fileformat, 'unix')
        vim.api.nvim_buf_set_lines(0, 1, 2, false, {{ 'echo two' }})
        eq('保存', nvimgui_write_buf(vim.api.nvim_get_current_buf(), ''), '')
        "#,
        p = w.lua_path("run.sh")
    ));
    assert_eq!(w.sh("cat run.sh"), "#!/bin/sh\necho two\n", "LF のまま");
    assert_eq!(w.sh("stat -c %a run.sh").trim(), "755", "実行権限");
}

#[test]
fn wsl_new_file_is_lf() {
    // Windows の nvim で WSL に新しく作るファイルも LF (CRLF だとシェルスクリプトなどが動かない)
    let Some(w) = WslDir::new("new") else { return };
    lua_test(&format!(
        r#"
        local p = {p}
        nvimgui_open_at(-1, -1, p)
        eq('新しいファイルは unix', vim.bo.fileformat, 'unix')
        vim.api.nvim_buf_set_lines(0, 0, -1, false, {{ 'a', 'b' }})
        eq('保存', nvimgui_write_buf(vim.api.nvim_get_current_buf(), ''), '')
        "#,
        p = w.lua_path("new.sh")
    ));
    assert_eq!(w.sh("od -c new.sh | head -1").split_whitespace().skip(1).collect::<Vec<_>>(), vec!["a", "\\n", "b", "\\n"]);
}

#[test]
fn wsl_save_as_new_name_is_lf() {
    // 無名バッファに WSL 上の名前を付けて保存しても LF
    let Some(w) = WslDir::new("saveas") else { return };
    lua_test(&format!(
        r#"
        vim.cmd('enew')
        local b = vim.api.nvim_get_current_buf()
        vim.api.nvim_buf_set_lines(b, 0, -1, false, {{ 'x', 'y' }})
        eq('名前を付けて保存', nvimgui_write_buf(b, {p}), '')
        "#,
        p = w.lua_path("saved.txt")
    ));
    assert_eq!(w.sh("cat saved.txt"), "x\ny\n");
}

#[test]
fn wsl_existing_crlf_file_stays_crlf() {
    // もともと CRLF のファイルは CRLF のまま (勝手に変えない)
    let Some(w) = WslDir::new("crlf") else { return };
    w.sh("printf 'a\\r\\nb\\r\\n' > dos.txt");
    lua_test(&format!(
        r#"
        nvimgui_open_at(-1, -1, {p})
        eq('dos と判定', vim.bo.fileformat, 'dos')
        vim.api.nvim_buf_set_lines(0, 0, 1, false, {{ 'c' }})
        eq('保存', nvimgui_write_buf(vim.api.nvim_get_current_buf(), ''), '')
        "#,
        p = w.lua_path("dos.txt")
    ));
    assert_eq!(w.sh("od -c dos.txt | head -1").split_whitespace().skip(1).collect::<Vec<_>>(), vec!["c", "\\r", "\\n", "b", "\\r", "\\n"]);
}

#[test]
fn wsl_symlink_is_kept() {
    // シンボリックリンクを開いて保存しても、リンクのまま (実体が書き換わる)
    let Some(w) = WslDir::new("link") else { return };
    w.sh("printf 'old\\n' > real.txt && ln -s real.txt link.txt");
    lua_test(&format!(
        r#"
        nvimgui_open_at(-1, -1, {p})
        vim.api.nvim_buf_set_lines(0, 0, -1, false, {{ 'new' }})
        eq('保存', nvimgui_write_buf(vim.api.nvim_get_current_buf(), ''), '')
        "#,
        p = w.lua_path("link.txt")
    ));
    assert_eq!(w.sh("test -L link.txt && echo link").trim(), "link", "リンクのまま");
    assert_eq!(w.sh("cat real.txt"), "new\n", "実体が書き換わる");
}

#[test]
fn wsl_utf8_names_and_content() {
    // 日本語・スペース・% # を含む名前、UTF-8 の中身 (BOM なし) を壊さない
    let Some(w) = WslDir::new("utf8") else { return };
    w.sh("printf '日本語\\n😀\\n' > '日本語 a %#.txt'");
    lua_test(&format!(
        r#"
        nvimgui_open_at(-1, -1, {p})
        eq('中身', vim.api.nvim_buf_get_lines(0, 0, -1, false), {{ '日本語', '😀' }})
        eq('BOM なし', vim.bo.bomb, false)
        vim.api.nvim_buf_set_lines(0, 2, 2, false, {{ '追加' }})
        eq('保存', nvimgui_write_buf(vim.api.nvim_get_current_buf(), ''), '')
        "#,
        p = w.lua_path("日本語 a %#.txt")
    ));
    assert_eq!(w.sh("cat '日本語 a %#.txt'"), "日本語\n😀\n追加\n");
}

#[test]
fn wsl_tab_move_between_windows() {
    // WSL 上のファイルのタブを別ウィンドウへ移す: 送る側が返すパスで、受け取る側が同じファイルを開ける
    let Some(w) = WslDir::new("tab") else { return };
    w.sh("printf 'moved\\n' > t.txt");
    lua_test(&format!(
        r#"
        nvimgui_open_at(-1, -1, {p})
        vim.cmd('tabnew')
        vim.cmd('tabprevious')
        local r = nvimgui_take_tab(vim.api.nvim_get_current_tabpage())
        ok('UNC のフルパス: ' .. r[1], r[1]:lower():find('wsl.localhost', 1, true) ~= nil)
        eq('閉じた', r[4], true)
        reset()
        nvimgui_receive_tab(r[1])
        eq('受け取った中身', vim.api.nvim_buf_get_lines(0, 0, -1, false), {{ 'moved' }})
        eq('LF のまま', vim.bo.fileformat, 'unix')
        "#,
        p = w.lua_path("t.txt")
    ));
}

#[test]
fn wsl_dollar_alias_path() {
    // \\wsl$\<distro>\... (古い書き方) でも開ける
    let Some(w) = WslDir::new("alias") else { return };
    w.sh("printf 'alias\\n' > a.txt");
    let p = format!("[==[{}\\a.txt]==]", w.unc.replace(r"\\wsl.localhost\", r"\\wsl$\"));
    lua_test(&format!(
        r#"
        nvimgui_open_at(-1, -1, {p})
        eq('中身', vim.api.nvim_buf_get_lines(0, 0, -1, false), {{ 'alias' }})
        eq('LF と判定', vim.bo.fileformat, 'unix')
        "#
    ));
}

#[test]
fn wsl_file_changed_outside_is_detected() {
    // WSL 側で書き換えられたら :checktime で読み直せる
    let Some(w) = WslDir::new("ext") else { return };
    w.sh("printf 'v1\\n' > e.txt");
    let marker = format!("{}\\go", std::env::temp_dir().display());
    let _ = std::fs::remove_file(&marker);
    // nvim で開いたあと WSL 側で書き換える (nvim の外から) → checktime
    let lin = w.linux.clone();
    let d = w.d.clone();
    let h = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        sh(&d, &format!("sleep 1; printf 'v2\\n' > '{lin}/e.txt'"));
    });
    lua_test(&format!(
        r#"
        nvimgui_open_at(-1, -1, {p})
        eq('最初', vim.api.nvim_buf_get_lines(0, 0, -1, false), {{ 'v1' }})
        vim.o.autoread = true
        vim.wait(8000, function()
          vim.cmd('silent! checktime')
          return vim.api.nvim_buf_get_lines(0, 0, -1, false)[1] == 'v2'
        end, 200)
        eq('読み直した', vim.api.nvim_buf_get_lines(0, 0, -1, false), {{ 'v2' }})
        "#,
        p = w.lua_path("e.txt")
    ));
    let _ = h.join();
}

#[test]
fn wsl_absolute_symlink_into_home() {
    // 絶対パスのシンボリックリンク (dotfiles によくある ~/.bashrc -> ~/dotfiles/bashrc)
    let Some(w) = WslDir::new("abslink") else { return };
    w.sh(&format!("mkdir -p dot && printf 'rc\\n' > dot/rc && ln -s '{}/dot/rc' .rc", w.linux));
    lua_test(&format!(
        r#"
        nvimgui_open_at(-1, -1, {p})
        eq('実体の中身', vim.api.nvim_buf_get_lines(0, 0, -1, false), {{ 'rc' }})
        ok('実体の名前: ' .. bufname(), bufname():find('dot', 1, true) ~= nil)
        vim.api.nvim_buf_set_lines(0, 0, -1, false, {{ 'rc2' }})
        eq('保存', nvimgui_write_buf(vim.api.nvim_get_current_buf(), ''), '')
        "#,
        p = w.lua_path(".rc")
    ));
    assert_eq!(w.sh("cat dot/rc"), "rc2\n");
    assert_eq!(w.sh("test -L .rc && echo link").trim(), "link");
}
