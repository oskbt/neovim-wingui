//! 事前起動 (タスクトレイ常駐) の仕組み。
//!
//! - `neovim-wingui --tray` がタスクトレイに常駐し、nvim を起動済み (init.vim・プラグイン読み込み済み) の
//!   隠れたウィンドウ (待機ウィンドウ、`--standby` で起動) を 1 つ用意しておく。
//! - 普通に neovim-wingui を起動すると、待機ウィンドウがあればそれに「起動の中身」(カレントディレクトリ・
//!   ファイル・位置) を渡して表示させ、自分はすぐ終わる。トレイは次の待機ウィンドウを用意する。
//! - nvim のオプション (-d など起動時にしか効かないもの) が付いているときは待機ウィンドウを使わない。
//!
//! ここには Win32 を使わない部分 (受け渡す中身の組み立てと解釈) を置き、テストする。

/// 待機ウィンドウを表示させるときに渡す中身
#[derive(Debug, Default, PartialEq, Eq, Clone)]
pub struct Activate {
    pub cwd: String,
    pub pos: Option<(i32, i32)>,
    pub text_file: Option<String>,
    pub files: Vec<String>,
}

/// 起動引数から、待機ウィンドウに渡す中身を作る。待機ウィンドウでは実現できない起動 (nvim のオプション付き) なら None。
/// files はフルパスにしておく (待機ウィンドウのカレントディレクトリは起動側と違うため)
pub fn request(args: &[String], pos: Option<(i32, i32)>, text_file: Option<String>, cwd: &str) -> Option<Activate> {
    if args.iter().any(|a| a.starts_with('-') || a.starts_with('+')) {
        return None;
    }
    let base = std::path::Path::new(cwd);
    let files = args
        .iter()
        .map(|a| {
            let p = std::path::Path::new(a);
            if p.is_absolute() || a.starts_with(r"\\") {
                a.clone()
            } else {
                base.join(p).to_string_lossy().into_owned()
            }
        })
        .collect();
    Some(Activate { cwd: cwd.to_string(), pos, text_file, files })
}

/// WM_COPYDATA で送る文字列 (1 行 1 項目、「種類\t値」)
pub fn encode(a: &Activate) -> String {
    let mut lines = vec![format!("cwd\t{}", a.cwd)];
    if let Some((x, y)) = a.pos {
        lines.push(format!("pos\t{x},{y}"));
    }
    if let Some(t) = &a.text_file {
        lines.push(format!("text\t{t}"));
    }
    for f in &a.files {
        lines.push(format!("file\t{f}"));
    }
    lines.join("\n")
}

pub fn decode(s: &str) -> Activate {
    let mut a = Activate::default();
    for line in s.split('\n') {
        let Some((k, v)) = line.split_once('\t') else { continue };
        match k {
            "cwd" => a.cwd = v.to_string(),
            "pos" => {
                let mut it = v.split(',').filter_map(|n| n.trim().parse::<i32>().ok());
                if let (Some(x), Some(y)) = (it.next(), it.next()) {
                    a.pos = Some((x, y));
                }
            }
            "text" => a.text_file = Some(v.to_string()),
            "file" => a.files.push(v.to_string()),
            _ => {}
        }
    }
    a
}

/// 待機ウィンドウを作り直してよいか (起動直後に落ち続けるときに作り続けないための間引き)。
/// recent_failures: 直近に、表示される前に終わった待機ウィンドウの数
pub fn respawn_delay_secs(recent_failures: u32) -> Option<u64> {
    match recent_failures {
        0 => Some(0),
        1 => Some(5),
        2 => Some(30),
        _ => None, // 3 回続けて落ちたらあきらめる (トレイのメニューから作り直せる)
    }
}

/// 自動開始のタスク (タスクスケジューラ、ログオン時に `exe --tray`) の定義 XML。
/// - トリガーを自分のログオンだけにする (全ユーザーだと作るのに管理者権限が要る)
/// - 実行時間の上限なし (既定の 72 時間で止められない)、電源 (バッテリー) で止めない
/// - 優先度 5 = 通常 (既定の 7 は「通常以下」で、待機ウィンドウの nvim まで遅くなる)
pub fn logon_task_xml(user: &str, exe: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let (user, exe) = (esc(user), esc(exe));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>neovim-wingui: タスクトレイに待機する (neovim-wingui.ini の [tray] autostart)</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--tray</Arguments></Exec></Actions>
</Task>
"#
    )
}

/// 待機ウィンドウの nvim に、読み込んだスクリプトを問い合わせる Lua。
/// 返り値: { 読み込んだスクリプトのフルパス, 除外する場所 ($VIMRUNTIME と nvim のインストール先) }
pub const SOURCED_SCRIPTS_LUA: &str = r#"
local names = {}
local ok, info = pcall(vim.fn.getscriptinfo)
if ok then
  for _, s in ipairs(info) do table.insert(names, vim.fn.fnamemodify(s.name, ':p')) end
end
return { names, { vim.env.VIMRUNTIME or '', vim.fn.fnamemodify(vim.v.progpath, ':h:h') } }
"#;

/// 監視するファイルの上限 (プラグインが多くても stat の負担を抑える)
const WATCH_LIMIT: usize = 3000;

fn norm(p: &str) -> String {
    p.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// 待機ウィンドウが監視するファイル: 読み込んだスクリプトのうち nvim 自身のもの ($VIMRUNTIME など) と
/// ネットワーク上のもの (\\server\share: 調べるだけで待たされることがある) を除いたもの。
/// さらに、それらと同じフォルダの .vim / .lua も加える (luafile や require で読んだファイルは
/// 読み込んだスクリプトの一覧に出ないため。例: _vimrc の隣の nvim-lsp.lua)
pub fn watch_targets(scripts: &[String], exclude: &[String]) -> Vec<std::path::PathBuf> {
    let ex: Vec<String> = exclude.iter().filter(|e| !e.is_empty()).map(|e| norm(e) + "\\").collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut dirs = Vec::new();
    let mut add = |p: std::path::PathBuf, out: &mut Vec<std::path::PathBuf>| {
        if out.len() < WATCH_LIMIT && seen.insert(norm(&p.to_string_lossy())) {
            out.push(p);
        }
    };
    for s in scripts {
        let n = norm(s);
        if n.is_empty() || n.starts_with("\\\\") || ex.iter().any(|e| n.starts_with(e)) {
            continue;
        }
        let p = std::path::PathBuf::from(s);
        if let Some(d) = p.parent() {
            if !dirs.contains(&d.to_path_buf()) {
                dirs.push(d.to_path_buf());
            }
        }
        add(p, &mut out);
    }
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut sib: Vec<_> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vim") || x.eq_ignore_ascii_case("lua")))
            .collect();
        sib.sort();
        for p in sib {
            add(p, &mut out);
        }
    }
    out
}

/// 待機ウィンドウが「読み込んだ設定が変わった」と閉じたとき、次を作るまで待つ秒数。
/// since_last: 前に同じ理由で閉じてからの秒数。続けて起きる (設定ファイルを何かが書き換え続けている) なら
/// 少し待つ (保存のたびに nvim を起動し直し続けないため)
pub fn stale_hold_secs(since_last: Option<u64>) -> u64 {
    match since_last {
        Some(s) if s < 60 => 60,
        _ => 0,
    }
}

/// 監視しているファイルと、その更新日時 (なかったファイルは None)
pub struct Watch {
    files: Vec<(std::path::PathBuf, Option<std::time::SystemTime>)>,
}

fn mtime(p: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl Watch {
    pub fn new(files: Vec<std::path::PathBuf>) -> Watch {
        Watch { files: files.into_iter().map(|p| { let t = mtime(&p); (p, t) }).collect() }
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// 変わった (更新・削除・新規作成された) 最初のファイル
    pub fn changed(&self) -> Option<&std::path::Path> {
        self.files.iter().find(|(p, t)| mtime(p) != *t).map(|(p, _)| p.as_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_args_uses_standby() {
        let a = request(&[], None, None, r"C:\work").unwrap();
        assert_eq!(a, Activate { cwd: r"C:\work".into(), ..Default::default() });
    }

    #[test]
    fn relative_files_are_resolved_against_launch_dir() {
        let a = request(&v(&["a.txt", r"sub\b.txt", r"D:\abs.txt", r"\\wsl.localhost\U\x"]), None, None, r"C:\work").unwrap();
        assert_eq!(a.files, v(&[r"C:\work\a.txt", r"C:\work\sub\b.txt", r"D:\abs.txt", r"\\wsl.localhost\U\x"]));
    }

    #[test]
    fn nvim_options_do_not_use_standby() {
        // 起動時にしか効かない nvim のオプションがあれば普通に起動する
        for args in [&["-d", "a", "b"][..], &["-u", "NONE"], &["+10", "a"], &["--clean"], &["-R", "a"]] {
            assert_eq!(request(&v(args), None, None, "C:\\"), None, "{args:?}");
        }
    }

    #[test]
    fn tab_moved_out_uses_standby_with_pos_and_text() {
        // タブを外に落として新しいウィンドウ: 位置と無名バッファの中身も渡せる
        let a = request(&[], Some((-100, 50)), Some(r"C:\tmp\t.txt".into()), r"C:\w").unwrap();
        assert_eq!(a.pos, Some((-100, 50)));
        assert_eq!(a.text_file.as_deref(), Some(r"C:\tmp\t.txt"));
    }

    #[test]
    fn encode_decode_round_trip() {
        let cases = [
            Activate::default(),
            Activate { cwd: r"C:\a b".into(), pos: Some((1, -2)), text_file: Some(r"C:\t.txt".into()), files: v(&[r"C:\x 100%.txt", r"\\wsl.localhost\U\日本語.txt"]) },
            Activate { cwd: r"\\wsl.localhost\U\home".into(), files: v(&["a"]), ..Default::default() },
        ];
        for a in cases {
            assert_eq!(decode(&encode(&a)), a);
        }
    }

    #[test]
    fn decode_ignores_garbage() {
        let a = decode("cwd\tC:\\\nbogus\nzzz\tq\npos\tx,y\nfile\tf");
        assert_eq!(a, Activate { cwd: "C:\\".into(), files: v(&["f"]), ..Default::default() });
    }

    #[test]
    fn logon_task_xml_escapes_and_limits_to_user() {
        let x = logon_task_xml(r"PC\a&b", r"C:\Program Files\<x>\neovim-wingui.exe");
        assert!(x.contains(r"<UserId>PC\a&amp;b</UserId></LogonTrigger>"), "{x}");
        assert!(x.contains(r"<Command>C:\Program Files\&lt;x&gt;\neovim-wingui.exe</Command><Arguments>--tray</Arguments>"), "{x}");
        assert!(x.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>") && x.contains("<Priority>5</Priority>"));
    }

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("nvimgui-standby-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn watch_targets_skips_runtime_and_network_and_adds_siblings() {
        let d = tmpdir("targets");
        let cfg = d.join("cfg");
        std::fs::create_dir_all(cfg.join("sub")).unwrap();
        for f in ["_vimrc", "nvim-lsp.lua", "other.vim", "notes.txt", "sub/deep.vim"] {
            std::fs::write(cfg.join(f), "").unwrap();
        }
        let s = |p: &std::path::Path| p.to_string_lossy().into_owned();
        let rt = r"C:\Program Files\Neovim\share\nvim\runtime".to_string();
        let scripts = vec![
            s(&cfg.join("_vimrc")),
            s(&cfg.join("_vimrc")), // 重複
            format!(r"{rt}\filetype.lua"),
            r"c:/program files/neovim/share/nvim/runtime/syntax/syntax.vim".to_string(), // 大文字小文字・区切りが違っても除く
            r"\\server\share\x.vim".to_string(),
            String::new(),
        ];
        let got = watch_targets(&scripts, &[rt, String::new()]);
        let names: Vec<String> = got.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        // 読み込んだ _vimrc と、同じフォルダの .vim / .lua (サブフォルダや他の拡張子は入れない)
        assert_eq!(names, ["_vimrc", "nvim-lsp.lua", "other.vim"], "{got:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn watch_detects_change_delete_and_create() {
        let d = tmpdir("watch");
        let a = d.join("a.vim");
        let b = d.join("b.vim");
        std::fs::write(&a, "1").unwrap();
        let w = Watch::new(vec![a.clone(), b.clone()]);
        assert_eq!(w.len(), 2);
        assert_eq!(w.changed(), None);
        // 更新
        let t = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(&a).unwrap().set_modified(t).unwrap();
        assert_eq!(w.changed(), Some(a.as_path()));
        // 削除・新規作成
        let w = Watch::new(vec![a.clone(), b.clone()]);
        std::fs::remove_file(&a).unwrap();
        assert_eq!(w.changed(), Some(a.as_path()));
        let w = Watch::new(vec![b.clone()]);
        std::fs::write(&b, "").unwrap();
        assert_eq!(w.changed(), Some(b.as_path()));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_hold() {
        // 1 回目 (しばらくぶり) はすぐ作り直す。1 分以内に続けば 1 分待つ
        assert_eq!(stale_hold_secs(None), 0);
        assert_eq!(stale_hold_secs(Some(600)), 0);
        assert_eq!(stale_hold_secs(Some(5)), 60);
    }

    #[test]
    fn respawn_backoff() {
        assert_eq!(respawn_delay_secs(0), Some(0));
        assert!(respawn_delay_secs(1).unwrap() < respawn_delay_secs(2).unwrap());
        assert_eq!(respawn_delay_secs(3), None);
    }
}
