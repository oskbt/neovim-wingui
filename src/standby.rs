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

    #[test]
    fn respawn_backoff() {
        assert_eq!(respawn_delay_secs(0), Some(0));
        assert!(respawn_delay_secs(1).unwrap() < respawn_delay_secs(2).unwrap());
        assert_eq!(respawn_delay_secs(3), None);
    }
}
