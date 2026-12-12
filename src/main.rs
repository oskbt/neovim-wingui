#![windows_subsystem = "windows"]
//! wingnvim: Neovim 用の最小 GUI フロントエンド (Windows)。
//! (nvim 側の識別子 g:nvimgui / nvimgui_* は互換のため旧名のまま)
//! - nvim --embed を msgpack-rpc で ui_attach (ext_linegrid)
//! - Direct2D/DirectWrite で描画
//! - ドラッグできるスクロールバー、IME インライン表示

mod config;
mod geom;
mod grid;
mod keys;
#[cfg(test)]
mod lua_tests;
#[cfg(test)]
mod wsl_tests;
mod render;
mod rpc;
mod settings;
mod standby;
mod tabs;
mod tray;

use grid::Grid;
use render::{FontSpec, Renderer, TabBar, TabDraw};
use rmpv::Value;
use rpc::{Msg, Rpc, WAKE_HWND, WM_RPC};
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR};
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
use std::os::windows::ffi::OsStrExt;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP};

/// nvim の探し方: 環境変数 NVIMGUI_NVIM → PATH 上の nvim → 既定のインストール先
fn nvim_candidates() -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(p) = std::env::var("NVIMGUI_NVIM") {
        if !p.is_empty() {
            v.push(p);
        }
    }
    v.push("nvim".to_string());
    v.push(r"C:\Program Files\Neovim\bin\nvim.exe".to_string());
    v
}
const DEFAULT_FONT: &str = "Myrica M";
const DEFAULT_PT: f32 = 12.0;
/// タブのポップアップ用タイマー ID
const TIP_TIMER: usize = 1;
/// 待機ウィンドウ: 読み込んだスクリプトが変わっていないか調べる
const WATCH_TIMER: usize = 2;
/// nvim が応答しているかの見張り (1 秒ごと)。閉じる途中と、ログを取っているときだけ動かす
const HEALTH_TIMER: usize = 3;
/// 窓を隠して終了を待つ上限。超えたら nvim を止める
const HIDDEN_KILL_MS: u128 = 60_000;
/// 窓を隠したあとも nvim が答え続けたら、終了に失敗したとみなして窓を戻すまでの時間
const HIDDEN_ALIVE_MS: u128 = 15_000;
/// 窓を隠す (wparam 0)・戻す (wparam 1)。App を借用していない所で行う
const WM_SHOW_HIDE: u32 = 0x8000 + 8; // WM_APP + 8
/// ディスクを起こし終えた知らせ (wparam = 仕事の番号)
const WM_CELLW_DONE: u32 = 0x8000 + 10; // WM_APP + 10 (8〜9 は tray.rs が使う)
const WM_WAKE_DONE: u32 = 0x8000 + 7; // WM_APP + 7 (4〜6 は tray.rs が使う)
/// フォーカスを失ってからこれより短ければ、ディスクはまだ回っているとみなして待たない
const WAKE_AFTER_MS: u128 = 60_000;

/// ディスクを起こしたあとにやること
enum WakeThen {
    Focus,
    Open(Vec<String>, i64, i64),
}

/// [font] wide_glyphs = double 用。別スレッドで字形の幅を測り、全角幅の文字の範囲を返す。終わったら WM_CELLW_DONE を送る
type GlyphScan = (Vec<(u32, u32)>, Vec<(u32, u8)>, Vec<String>);

fn measure_wide_glyphs(hwnd: HWND, id: u64, font: FontSpec, dpi: f32, alts: Vec<String>) -> std::sync::mpsc::Receiver<GlyphScan> {
    let h = hwnd.0 as isize;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let t = std::time::Instant::now();
        let res = match Renderer::new(font, dpi) {
            Ok(r) => {
                let alts: Vec<String> = alts.into_iter().filter(|a| r.font_exists(a)).collect();
                let (ranges, narrow) = r.scan_glyphs(&alts);
                (ranges, narrow, alts)
            }
            Err(_) => Default::default(),
        };
        log(&format!("cellwidths: job {id}, {} wide ranges, {} narrow by {:?}, took {} ms", res.0.len(), res.1.len(), res.2, t.elapsed().as_millis()));
        let _ = tx.send(res);
        unsafe {
            let _ = PostMessageW(HWND(h as *mut _), WM_CELLW_DONE, WPARAM(id as usize), LPARAM(0));
        }
    });
    rx
}

/// 別スレッドでファイルに触れて、止まっているディスクを起こす。終わったら WM_WAKE_DONE を送る。
/// nvim に先に触らせると、ディスクが回り出すまで nvim 全体が止まる
fn wake_disks(hwnd: HWND, id: u64, files: Vec<String>) {
    let h = hwnd.0 as isize;
    std::thread::spawn(move || {
        use std::io::Read;
        let t = std::time::Instant::now();
        for f in &files {
            // 更新確認 (stat) と読み込みの両方に備えて、情報と先頭 1 バイトを読む
            let _ = std::fs::metadata(f);
            if let Ok(mut file) = std::fs::File::open(f) {
                let _ = file.read(&mut [0u8; 1]);
            }
        }
        log(&format!("wake: job {id}, {} files took {} ms", files.len(), t.elapsed().as_millis()));
        unsafe {
            let _ = PostMessageW(HWND(h as *mut _), WM_WAKE_DONE, WPARAM(id as usize), LPARAM(0));
        }
    });
}
/// nvim_get_mode (固まっていても入力待ちなら答える) にこれだけ答えなければ「応答なし」とみなす
const UNRESPONSIVE_MS: u128 = 2000;
/// 閉じる途中で nvim を待つのがこれを超えたら、強制的に閉じるか聞く
const FORCE_ASK_MS: u128 = 3000;
/// タブの最大幅と最小幅。枚数が増えると最小幅まで縮め、それ以上は段を増やす

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct WinState {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    maximized: bool,
}

fn state_path() -> std::path::PathBuf {
    // テストでは NVIMGUI_STATE_FILE で別の場所にする (普段の窓の位置を書き換えないため)
    if let Some(p) = std::env::var_os("NVIMGUI_STATE_FILE") {
        return p.into();
    }
    let home = dirs::home_dir().unwrap_or_default();
    let p = home.join(".wingnvim.json");
    // 1.0.7 までの名前 (neovim-wingui) の窓の位置を引き継ぐ
    if !p.exists() {
        let _ = std::fs::rename(home.join(".neovim-wingui.json"), &p);
    }
    p
}

use geom::WinInfo;

/// 画面上のスクロールバー 1 本 (位置と表示状態)
#[derive(Clone, Copy, Debug)]
pub struct Bar {
    pub g: geom::BarGeom,
    pub hover: bool,
    /// 区切り列をつかめる状態 (ホバー中・幅変更ドラッグ中) で、強調表示する
    pub sep_hot: bool,
}

impl std::ops::Deref for Bar {
    type Target = geom::BarGeom;
    fn deref(&self) -> &geom::BarGeom {
        &self.g
    }
}

struct App {
    hwnd: HWND,
    rpc: Arc<Rpc>,
    grid: Grid,
    renderer: Renderer,
    preedit: String,
    composing: bool,
    wins: Vec<WinInfo>,
    // スクロールバーのドラッグ状態
    drag: Option<(i64, f32)>, // (ウィンドウ id, つまみ内での掴んだ位置 px)
    drag_pending: Option<u64>, // 送信済みで応答待ちの winrestview request id
    drag_want: Option<i64>, // 応答待ち中にさらに要求された topline
    hover_bar: Option<i64>,
    /// hover_bar が区切り列で、幅変更できる場所 (つまみの外・スクロール不要) にいるか
    hover_sep: bool,
    /// 区切り列のつまみを押した直後: (ウィンドウ id, つまみ内の位置, 押した位置, 区切りのセル)。
    /// 最初に動いた向きで 横 = 幅変更 / 縦 = スクロール を決める
    sep_press: Option<(i64, f32, POINT, (i64, i64))>,
    /// 区切り列をドラッグして幅変更中 (nvim のマウス操作として送っている) ウィンドウ id
    sep_resize: Option<i64>,
    /// タブバー上のホバー: Some(タブ index) / Some(usize::MAX) は + ボタン
    hover_tab: Option<usize>,
    /// hover_tab のタブの × の上にいるか
    hover_close: bool,
    /// タブのフルパスをポップアップ表示中か
    tip_shown: bool,
    mouse_down: Option<&'static str>,
    /// タブのドラッグ: (タブ index, 押した位置, 閾値を超えて動いたか)
    tab_drag: Option<(usize, POINT, bool)>,
    /// タブのドラッグ中のマウス位置 (クライアント座標。挿入位置の目印用)
    tab_drag_at: Option<POINT>,
    /// ドロップ後、nvim にタブの情報を問い合わせ中 (request id, 対象タブ, ドロップ先)
    /// タブのドロップ: (問い合わせの id, タブ, 送り先, 一時ファイルの元の名前 (.undo などを足して使う))
    tab_drop_pending: Option<(u64, Value, TabDrop, String)>,
    /// モードレス選択 (gvim の modeless-selection): 開始セル, 終了セル, ドラッグ中か
    sel: Option<((i64, i64), (i64, i64), bool)>,
    /// 閉じる手順の途中
    closing: Option<Closing>,
    /// 次に出すダイアログ (WM_SHOW_DIALOG で取り出す)
    dialog_due: Option<Dialog>,
    /// 閉じる途中で nvim の応答 (または終了) を待ち始めた時刻
    close_wait: Option<std::time::Instant>,
    /// 強制的に閉じるかを (自動で) 聞いた
    force_asked: bool,
    /// 見張りの nvim_get_mode (request id, 送った時刻)
    probe: Option<(u64, std::time::Instant)>,
    /// 「Press ENTER」の確認待ち (nvim_get_mode の id, サイズが食い違っているときだけ閉じるか)
    prompt_probe: Option<(u64, bool)>,
    /// 応答しなくなった時刻 (見張りが気づいた)
    unresponsive_since: Option<std::time::Instant>,
    /// 最後に見た nvim の状態: 入力待ちで止まっている (Press ENTER・確認など)
    blocking: Option<String>,
    /// 読み込んでいるバッファのファイル (フォーカスを失ったときに nvim から届く)
    watch_files: Vec<String>,
    /// フォーカスを失った時刻
    focus_lost: Option<std::time::Instant>,
    /// ディスクを起こしている最中の仕事
    wake_jobs: std::collections::HashMap<u64, WakeThen>,
    wake_next: u64,
    /// wide_glyphs = double: 測っている最中の仕事 (番号と結果の受け口) と、最後に nvim へ送った条件
    cellw_job: Option<(u64, std::sync::mpsc::Receiver<GlyphScan>)>,
    cellw_next: u64,
    cellw_key: Option<String>,
    /// 終了を指示して窓を隠した時刻 (nvim の終了は裏で待つ)
    hide_since: Option<std::time::Instant>,
    last_mouse_cell: (i64, i64),
    attached: bool,
    client: (u32, u32),
    /// 事前起動の待機ウィンドウ (まだ表示されていない)
    standby: bool,
    /// wingnvim.ini
    cfg: config::Config,
    /// その書き間違い (まだ知らせていないもの)
    cfg_warn: Vec<String>,
    /// nvim の起動 (init.vim・プラグインの読み込み) が終わるまでの「読み込み中」表示。
    /// attach 直後に送ったリクエストの id: nvim は起動処理を終えてから応答するので、応答が来たら消す
    loading: Option<Loading>,
    /// 待機ウィンドウ: 読み込んだスクリプトの問い合わせ (request id) と、その監視。
    /// どれかが変わったら (_vimrc を編集したなど) 閉じて、トレイに新しい設定で作り直してもらう
    watch_req: Option<u64>,
    watch: Option<standby::Watch>,
}

thread_local! {
    static APP: RefCell<Option<App>> = RefCell::new(None);
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.borrow_mut().as_mut().map(f))
}

/// WM_COPYDATA の識別子 (別プロセスからファイル一覧を受け取る)
const COPYDATA_OPEN_FILES: usize = 0x4e47_4f46; // 'NGOF'
/// WM_COPYDATA: タブとして受け取る (別ウィンドウから移されたタブ)
const COPYDATA_OPEN_TAB: usize = 0x4e47_4f54; // 'NGOT'
/// WM_COPYDATA: 名前のないバッファの中身を新しいタブとして受け取る
const COPYDATA_OPEN_TEXT: usize = 0x4e47_5458; // 'NGTX'
struct Loading {
    id: u64,
    /// タスクトレイ待機が有効なのに待機ウィンドウがなく、普通に起動した (その理由も見せる)
    no_standby: bool,
}

impl Loading {
    fn lines(&self) -> Vec<&'static str> {
        let mut v = vec!["nvim を起動しています… (init.vim・プラグインを読み込み中)"];
        if self.no_standby {
            v.push("タスクトレイの待機ウィンドウがまだ用意できていないため、普通に起動しています");
        }
        v
    }
}

/// WM_COPYDATA: 待機ウィンドウを表示させる (中身は standby::encode)
const COPYDATA_ACTIVATE: usize = 0x4e47_4143; // 'NGAC'
/// 別ウィンドウからの問い合わせ: スクリーン座標 (lparam = x | y<<16) がタブバー上なら 1
const WM_HIT_TABBAR: u32 = 0x8000 + 2; // WM_APP + 2
/// 自分宛て: 保留中のダイアログを出す (RefCell の借用の外でモーダルを出すため)
const WM_SHOW_DIALOG: u32 = 0x8000 + 3; // WM_APP + 3

/// 閉じる手順の進み具合
struct Closing {
    /// 変更のあるバッファ (番号, 名前)
    list: Vec<(i64, String)>,
    idx: usize,
    /// 待っている応答 (request id, 段階)
    req: Option<(u64, ClosePhase)>,
}

#[derive(Clone, Copy, PartialEq)]
enum ClosePhase {
    List,
    Show,
    Write,
}

/// 出したいダイアログ
enum Dialog {
    /// 「保存しますか？」(名前。空なら無名)
    Ask(String),
    Error(String),
    /// 注意 (設定ファイルの書き間違いなど)
    Warn(String),
    /// 出してから終了する (nvim が起動直後に終わったときなど)
    Fatal(String),
    /// nvim が応答しない: 強制的に閉じるか聞く (理由)
    ForceClose(String),
}
/// タブドラッグとみなす移動量 (px)
const TAB_DRAG_THRESHOLD: i32 = 8;

/// GUI 自身のオプションを引数から取り除く。
/// --new-window: 既存ウィンドウに渡さず新しく開く。--pos=x,y: ウィンドウ位置。
fn split_gui_args(args: Vec<String>) -> (Vec<String>, bool, Option<(i32, i32)>, Option<String>) {
    let mut rest = Vec::new();
    let mut new_window = false;
    let mut pos = None;
    let mut text_file = None;
    for a in args {
        if a == "--new-window" {
            new_window = true;
        } else if let Some(v) = a.strip_prefix("--text-file=") {
            text_file = Some(v.to_string());
        } else if let Some(v) = a.strip_prefix("--pos=") {
            let mut it = v.split(',').filter_map(|n| n.trim().parse::<i32>().ok());
            if let (Some(x), Some(y)) = (it.next(), it.next()) {
                pos = Some((x, y));
            }
        } else {
            rest.push(a);
        }
    }
    (rest, new_window, pos, text_file)
}

/// タブをドロップした先
#[derive(Clone, Copy)]
enum TabDrop {
    /// 他のウィンドウのタブバー
    Window(isize),
    /// それ以外: スクリーン座標に新しいウィンドウを開く
    New(i32, i32),
}

/// 引数が「ファイルだけ」(nvim のオプションを含まない) なら絶対パスにして返す
fn plain_file_args(args: &[String]) -> Option<Vec<String>> {
    if args.is_empty() || args.iter().any(|a| a.starts_with('-') || a.starts_with('+')) {
        return None;
    }
    Some(args.iter().map(|a| std::path::absolute(a).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| a.clone())).collect())
}

/// 既に動いている wingnvim があればファイルを渡して true を返す
unsafe fn send_to_existing(class: PCWSTR, files: &[String]) -> bool {
    // 同じクラスのウィンドウを順に試し、受け付けた (1 を返した) ものに任せる
    let mut after = HWND::default();
    loop {
        let Ok(hwnd) = FindWindowExW(None, after, class, None) else { return false };
        if hwnd.0.is_null() {
            return false;
        }
        // 隠れている待機ウィンドウ・別の範囲 (NVIMGUI_INSTANCE) の窓には渡さない
        if IsWindowVisible(hwnd).as_bool() && tray::same_instance(hwnd) && send_copydata(hwnd, COPYDATA_OPEN_FILES, files) {
            let _ = SetForegroundWindow(hwnd);
            return true;
        }
        after = hwnd;
    }
}

/// ファイル一覧を WM_COPYDATA で送る。受け付けたら true。
unsafe fn send_copydata(hwnd: HWND, kind: usize, files: &[String]) -> bool {
    let joined = files.join("\n");
    let wide: Vec<u16> = joined.encode_utf16().collect();
    let cds = COPYDATASTRUCT { dwData: kind, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as *mut _ };
    SendMessageW(hwnd, WM_COPYDATA, WPARAM(0), LPARAM(&cds as *const _ as isize)).0 != 0
}

/// 移すバッファの中身を別ウィンドウへ送るときの形: 名前 (無名なら空) \n undo の履歴のファイル \n 中身
fn text_payload(name: &str, undo: &str, text: &str) -> String {
    format!("{name}\n{undo}\n{text}")
}

/// タブを外に落として開く新しいウィンドウの nvim に足す引数 (テスト用: --clean --listen など。ふだんは空)
fn spawn_nvim_args() -> Vec<String> {
    std::env::var("NVIMGUI_SPAWN_NVIM_ARGS").map(|s| s.split_whitespace().map(|a| a.to_string()).collect()).unwrap_or_default()
}

/// text_payload の逆: (名前, undo の履歴のファイル, 中身)
fn parse_text_payload(p: &str) -> (&str, &str, &str) {
    let mut it = p.splitn(3, '\n');
    (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""))
}

/// 「名前を付けて保存」ダイアログ (IFileSaveDialog)。キャンセルなら None
unsafe fn save_file_dialog(owner: HWND) -> Option<String> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
    if let Ok(opts) = dlg.GetOptions() {
        let _ = dlg.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_NOCHANGEDIR | FOS_FORCEFILESYSTEM);
    }
    // 種類の欄は消せないので「すべてのファイル」1 つだけにしておく (拡張子は自分で打つ)
    let _ = dlg.SetFileTypes(&[windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC { pszName: w!("すべてのファイル"), pszSpec: w!("*.*") }]);
    // 既定はカレントディレクトリ
    if let Ok(cwd) = std::env::current_dir() {
        let w: Vec<u16> = cwd.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        if let Ok(item) = SHCreateItemFromParsingName::<PCWSTR, Option<&windows::Win32::System::Com::IBindCtx>, IShellItem>(PCWSTR(w.as_ptr()), None) {
            let _ = dlg.SetDefaultFolder(&item);
        }
    }
    dlg.Show(owner).ok()?;
    let item = dlg.GetResult().ok()?;
    let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let out = name.to_string().ok();
    CoTaskMemFree(Some(name.0 as *const _));
    out
}

/// スクリーン座標の下にある、自分以外の wingnvim ウィンドウのタブバーを探す
unsafe fn tabbar_window_at(me: HWND, pt: POINT) -> Option<HWND> {
    let hit = WindowFromPoint(pt);
    if hit.0.is_null() {
        return None;
    }
    let root = GetAncestor(hit, GA_ROOT);
    if root == me {
        return None;
    }
    let mut cls = [0u16; 64];
    let n = GetClassNameW(root, &mut cls) as usize;
    if String::from_utf16_lossy(&cls[..n]) != "wingnvim" || !tray::same_instance(root) {
        return None;
    }
    let packed = ((pt.x & 0xffff) as isize) | (((pt.y & 0xffff) as isize) << 16);
    if SendMessageW(root, WM_HIT_TABBAR, WPARAM(0), LPARAM(packed)).0 == 1 {
        Some(root)
    } else {
        None
    }
}

/// 窓のタイトルバー部分が作業領域に十分見えていなければ、一番近いモニターの作業領域内へ移す
/// (大きすぎれば作業領域の大きさまで縮める)。
unsafe fn fit_to_monitor(st: &mut WinState) {
    let rc = RECT { left: st.x, top: st.y, right: st.x + st.w, bottom: st.y + st.h };
    let mon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !GetMonitorInfoW(mon, &mut mi).as_bool() {
        return;
    }
    let wa = mi.rcWork;
    (st.x, st.y, st.w, st.h) = geom::fit_rect((st.x, st.y, st.w, st.h), (wa.left, wa.top, wa.right, wa.bottom));
}

/// 開くときの位置と大きさ: 保存した状態 (なければ既定) に、指定位置 (--pos) を反映してモニター内に収める
unsafe fn initial_placement(pos: Option<(i32, i32)>) -> WinState {
    let mut st: WinState = std::fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(WinState { x: CW_USEDEFAULT, y: CW_USEDEFAULT, w: 1100, h: 700, maximized: false });
    if let Some((x, y)) = pos {
        st.x = x;
        st.y = y;
        st.maximized = false;
    }
    // 保存位置が今のモニター配置の外 (モニターを外した・並びを変えた等) なら、一番近いモニターの作業領域に収める
    if st.x != CW_USEDEFAULT {
        fit_to_monitor(&mut st);
    }
    st
}

/// 待機ウィンドウを、起動側から渡された中身で使い始めて表示する
unsafe fn activate_standby(hwnd: HWND, a: standby::Activate) {
    log(&format!("activate standby {a:?}"));
    let _ = RemovePropW(hwnd, tray::STANDBY_PROP);
    let _ = KillTimer(hwnd, WATCH_TIMER);
    with_app(|app| {
        app.standby = false;
        app.watch = None;
        app.watch_req = None;
        app.show_config_warnings();
        if !a.cwd.is_empty() {
            let _ = std::env::set_current_dir(&a.cwd);
            app.rpc.notify("nvim_set_current_dir", vec![Value::from(a.cwd.as_str())]);
        }
        app.open_files(&a.files, -1, -1);
        if let Some(f) = &a.text_file {
            app.receive_text_file(f);
        }
    });
    let st = initial_placement(a.pos);
    if st.x != CW_USEDEFAULT {
        let _ = SetWindowPos(hwnd, None, st.x, st.y, st.w, st.h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    if !st.maximized {
        apply_cfg_size(hwnd);
    }
    let _ = ShowWindow(hwnd, if st.maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
    let _ = SetForegroundWindow(hwnd);
    // トレイに次の待機ウィンドウを用意してもらう
    if let Some(t) = tray::tray_window() {
        let _ = PostMessageW(t, tray::WM_STANDBY_TAKEN, WPARAM(0), LPARAM(0));
    }
}

/// "名前:h12,名前2" の候補のうち、入っている最初のフォント名 (guifontwide 用。サイズは本文と同じ)
fn pick_font(r: &Renderer, list: &str) -> Option<String> {
    let def = FontSpec { name: String::new(), pt: DEFAULT_PT };
    FontSpec::parse_list(list, &def).into_iter().map(|s| s.name).find(|n| !n.is_empty() && r.font_exists(n))
}

/// ini の [window] columns / lines に合わせて窓の大きさを変える (位置はそのまま)
unsafe fn apply_cfg_size(hwnd: HWND) {
    let Some((cw, ch)) = with_app(|a| {
        let (cols, rows) = (a.cfg.columns?, a.cfg.lines?);
        let m = (a.renderer.cell_w, a.renderer.cell_h, a.tab_row_h());
        Some(geom::client_for(cols, rows, m.0, m.1, m.2))
    })
    .flatten() else {
        return;
    };
    let mut rc = RECT { left: 0, top: 0, right: cw, bottom: ch };
    let _ = AdjustWindowRectExForDpi(&mut rc, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE::default(), GetDpiForWindow(hwnd));
    let _ = SetWindowPos(hwnd, None, 0, 0, rc.right - rc.left, rc.bottom - rc.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
}

/// そのキーが今の配列で出す文字を調べる (修飾なし/Ctrl/Ctrl+Alt、どれも Shift の状態込み)
unsafe fn key_chars(vk: u32, shift: bool) -> keys::Chars {
    let scan = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
    let ch = |ctrl: bool, alt: bool| -> Option<char> {
        let mut state = [0u8; 256];
        if shift {
            state[VK_SHIFT.0 as usize] = 0x80;
        }
        if ctrl {
            state[VK_CONTROL.0 as usize] = 0x80;
        }
        if alt {
            state[VK_MENU.0 as usize] = 0x80;
        }
        let mut buf = [0u16; 8];
        // flags bit 2: キーボードの状態 (デッドキーの途中など) を変えない
        if ToUnicode(vk, scan, Some(&state), &mut buf, 0x4) == 1 {
            char::from_u32(buf[0] as u32)
        } else {
            None
        }
    };
    keys::Chars { text: ch(false, false), ctrl: ch(true, false), altgr: ch(true, true) }
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let class = w!("wingnvim");
        let raw: Vec<String> = std::env::args().skip(1).collect();
        // タスクトレイ常駐 (事前起動)
        match raw.first().map(|s| s.as_str()) {
            Some("--tray") => return tray::run(),
            // インストーラー・スタートメニューから使う
            Some("--enable-tray") => return tray::enable_from_installer(),
            Some("--tray-exit") => return tray::exit_running(),
            Some("--config") => return tray::open_config(),
            Some("--settings") => return settings::run(),
            _ => {}
        }
        let standby_mode = raw.iter().any(|a| a == "--standby");
        let raw: Vec<String> = raw.into_iter().filter(|a| a != "--standby").collect();
        // --info: 新しい窓を開いて、情報の一覧を出す (待機ウィンドウには渡さない)
        let info = raw.iter().any(|a| a == "--info");
        SHOW_INFO.store(info, std::sync::atomic::Ordering::Relaxed);
        let raw: Vec<String> = raw.into_iter().filter(|a| a != "--info").collect();
        let (mut args, new_window, pos, text_file) = split_gui_args(raw);
        let new_window = new_window || info;
        let (cfg, cfg_warn) = config::load();
        // 待機ウィンドウを使えたはずの起動なのに、使えずに普通に起動するか (読み込み中の表示で理由も見せる)
        let mut no_standby = false;
        if !standby_mode {
            // [tray] enabled に合わせてトレイ待機を始める・やめる (自動開始の登録も合わせる)
            tray::sync_with_config(&cfg);
            // 単一インスタンス: ファイルだけを渡されて既存ウィンドウがあれば、そちらで開いて終わる
            if !new_window {
                if let Some(files) = plain_file_args(&args) {
                    if send_to_existing(class, &files) {
                        return;
                    }
                }
            }
            // 事前起動の待機ウィンドウがあれば、それを表示させて終わる (nvim の起動を待たずに済む)
            let cwd = std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(req) = standby::request(&args, pos, text_file.clone(), &cwd).filter(|_| cfg.tray && !info) {
                no_standby = true;
                if let Some(h) = tray::find_standby() {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(h, Some(&mut pid));
                    // 待機ウィンドウ側の SetForegroundWindow を許す (今は起動した自分が前面に出る権利を持つ)
                    let _ = AllowSetForegroundWindow(pid);
                    if send_copydata(h, COPYDATA_ACTIVATE, &[standby::encode(&req)]) {
                        return;
                    }
                }
            }
        } else if let Ok(extra) = std::env::var("NVIMGUI_STANDBY_NVIM_ARGS") {
            // テスト用: 待機ウィンドウの nvim に渡す引数 ({pid} は自分のプロセス id)
            let pid = std::process::id().to_string();
            args.extend(extra.split_whitespace().map(|a| a.replace("{pid}", &pid)));
        }
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
            // build.rs で埋め込んだアイコン (リソース ID 1)
            hIcon: LoadIconW(hinst, PCWSTR(1 as *const u16)).unwrap_or_default(),
            style: CS_HREDRAW | CS_VREDRAW,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let st = initial_placement(pos);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!("wingnvim"),
            WS_OVERLAPPEDWINDOW,
            st.x,
            st.y,
            st.w,
            st.h,
            None,
            None,
            hinst,
            None,
        )
        .unwrap();
        tray::mark_instance(hwnd);
        // タイトルバーをダークに (Windows 11)。色は default_colors_set を受けたら合わせる
        let dark: BOOL = TRUE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);

        let _ = START.set(std::time::Instant::now());
        let mut spawned = Err(std::io::Error::new(std::io::ErrorKind::NotFound, "nvim が見つかりません"));
        for cand in nvim_candidates() {
            spawned = Rpc::spawn(&cand, &args);
            if spawned.is_ok() {
                break;
            }
        }
        let rpc = match spawned {
            Ok(r) => r,
            Err(e) => {
                let msg = format!("nvim を起動できません: {e}\n\nnvim.exe を PATH に通すか、環境変数 NVIMGUI_NVIM にフルパスを設定してください");
                let wmsg: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                if !standby_mode {
                    MessageBoxW(hwnd, PCWSTR(wmsg.as_ptr()), w!("wingnvim"), MB_ICONERROR);
                }
                return;
            }
        };
        WAKE_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
        DragAcceptFiles(hwnd, true);
        // 管理者として起動された場合でも、通常権限のエクスプローラーからのドロップを UIPI で遮断させない
        for m in [WM_DROPFILES, WM_COPYDATA, 0x0049 /* WM_COPYGLOBALDATA */] {
            let _ = ChangeWindowMessageFilterEx(hwnd, m, MSGFLT_ALLOW, None);
        }

        let dpi = GetDpiForWindow(hwnd) as f32;
        // ini のフォント (候補のうち最初に見つかったもの) で始める。_vimrc の guifont は後から上書きする
        let mut renderer = Renderer::new(FontSpec { name: DEFAULT_FONT.into(), pt: DEFAULT_PT }, dpi).unwrap();
        if let Some(f) = cfg.guifont() {
            let def = FontSpec { name: DEFAULT_FONT.into(), pt: DEFAULT_PT };
            let specs = FontSpec::parse_list(&f, &def);
            let spec = specs.iter().find(|s| renderer.font_exists(&s.name)).cloned().unwrap_or(FontSpec { name: renderer.font.name.clone(), pt: specs[0].pt });
            let _ = renderer.set_font(spec, dpi);
        }
        let _ = renderer.set_linespace(cfg.linespace);
        renderer.set_wide_font(cfg.wide.as_deref().and_then(|w| pick_font(&renderer, w)));
        APP.with(|a| {
            *a.borrow_mut() = Some(App {
                hwnd,
                rpc: rpc.clone(),
                grid: Grid::new(),
                renderer,
                preedit: String::new(),
                composing: false,
                wins: Vec::new(),
                drag: None,
                drag_pending: None,
                drag_want: None,
                hover_bar: None,
                hover_sep: false,
                sep_press: None,
                sep_resize: None,
                hover_tab: None,
                hover_close: false,
                tip_shown: false,
                mouse_down: None,
                tab_drag: None,
                tab_drag_at: None,
                tab_drop_pending: None,
                closing: None,
                sel: None,
                dialog_due: None,
                close_wait: None,
                force_asked: false,
                probe: None,
                prompt_probe: None,
                unresponsive_since: None,
                blocking: None,
                watch_files: Vec::new(),
                focus_lost: None,
                wake_jobs: std::collections::HashMap::new(),
                wake_next: 0,
                cellw_job: None,
                cellw_next: 0,
                cellw_key: None,
                hide_since: None,
                last_mouse_cell: (-1, -1),
                attached: false,
                client: (0, 0),
                standby: standby_mode,
                cfg: cfg.clone(),
                cfg_warn,
                loading: None,
                watch_req: None,
                watch: None,
            })
        });
        // [window] columns / lines があればその大きさにする
        if !st.maximized {
            apply_cfg_size(hwnd);
        }

        log("created window");
        if standby_mode {
            // 待機ウィンドウ: 隠したまま nvim を起動しておき、目印を付けて呼ばれるのを待つ
            let _ = SetPropW(hwnd, tray::STANDBY_PROP, HANDLE(1 as *mut _));
        } else {
            let _ = ShowWindow(hwnd, if st.maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
        }

        // 初期サイズで attach
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        with_app(|app| {
            app.client = ((rc.right - rc.left) as u32, (rc.bottom - rc.top) as u32);
            let (cols, rows) = app.grid_size();
            // ini の値を nvim のオプションにも入れておく (--embed では init.vim は ui_attach の後に読まれるので、
            // _vimrc に set guifont= などがあればそちらが勝つ)。
            let set = |name: &str, v: Value| {
                app.rpc.notify("nvim_set_option_value", vec![Value::from(name), v, Value::Map(vec![])]);
            };
            if let Some(f) = app.cfg.guifont() {
                set("guifont", Value::from(f));
            }
            if let Some(w) = &app.cfg.wide {
                set("guifontwide", Value::from(w.as_str()));
            }
            if app.cfg.linespace != 0.0 {
                set("linespace", Value::from(app.cfg.linespace as i64));
            }
            let mut opts = Vec::new();
            opts.push((Value::from("rgb"), Value::from(true)));
            opts.push((Value::from("ext_linegrid"), Value::from(true)));
            opts.push((Value::from("ext_tabline"), Value::from(true)));
            app.rpc.request("nvim_ui_attach", vec![Value::from(cols), Value::from(rows), Value::Map(opts)]);
            app.attached = true;
            // nvimgui_* 関数を定義する。以下で使うので先に送る (nvim は受け取った順に処理する)
            let lua_opts = Value::Map(vec![(Value::from("wsl_fix"), Value::from(app.cfg.wsl_fix))]);
            let id = app.rpc.request("nvim_exec_lua", vec![Value::from(SETUP_LUA), Value::Array(vec![lua_opts])]);
            // この応答は nvim が起動処理を終えてから返る。それまで「読み込み中」を出す
            app.loading = Some(Loading { id, no_standby });
            app.source_gvimrc();
            if SHOW_INFO.load(std::sync::atomic::Ordering::Relaxed) {
                app.show_info();
            }
            app.refresh_cellwidths();
            // 設定ファイルの書き間違いは、窓が見えたときにダイアログで知らせる (待機ウィンドウは表示されたとき)
            if !app.standby {
                app.show_config_warnings();
            }
            if let Some(f) = &text_file {
                // 別ウィンドウから移されたバッファの中身を現在のバッファに入れ、一時ファイルは消す
                app.receive_text_file(f);
            }
            log(&format!("attached {cols}x{rows}"));
        });

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 全角幅に描かれる文字を 2 桁にする Lua。引数は範囲の列 {{low, high}, ...} と、1 桁のままにする文字。
/// nvim がもともと 2 桁と数える文字、listchars / fillchars に使われている文字は外す。
/// 前回こちらが足した分は入れ替え、利用者が自分で setcellwidths() した分は残す
const CELLW_LUA: &str = r#"
local ranges, narrow = ...
-- 絵文字の組み合わせ (1️⃣ = 数字 + U+FE0F + U+20E3 など) は 1 文字ずつの桁数では 2 桁にできない。
-- nvim が 1 桁と数えるものの直後に、行内の仮想テキストで空白を 1 つ足して場所を空ける
-- (折り返しもカーソル移動も nvim がその空白込みで計算する)
local ns = vim.api.nvim_create_namespace('nvimgui_pad')
local function pad_win(win)
  if not vim.api.nvim_win_is_valid(win) then return end
  local buf = vim.api.nvim_win_get_buf(win)
  if vim.bo[buf].buftype == 'terminal' then return end
  local top = vim.fn.line('w0', win) - 1
  local bot = vim.fn.line('w$', win)
  vim.api.nvim_buf_clear_namespace(buf, ns, top, bot)
  for i, line in ipairs(vim.api.nvim_buf_get_lines(buf, top, bot, false)) do
    if line:find('\239\184\143', 1, true) or line:find('\226\131\163', 1, true) then
      local col = 0
      for _, ch in ipairs(vim.fn.split(line, [[\zs]])) do
        col = col + #ch
        if #ch > 3 and (ch:find('\239\184\143', 1, true) or ch:find('\226\131\163', 1, true)) and vim.fn.strwidth(ch) == 1 then
          pcall(vim.api.nvim_buf_set_extmark, buf, ns, top + i - 1, col, { virt_text = { { ' ' } }, virt_text_pos = 'inline' })
        end
      end
    end
  end
end
local group = vim.api.nvim_create_augroup('nvimgui_pad', { clear = true })
for _, b in ipairs(vim.api.nvim_list_bufs()) do
  if vim.api.nvim_buf_is_loaded(b) then vim.api.nvim_buf_clear_namespace(b, ns, 0, -1) end
end
if #ranges > 0 then
  local pending = false
  local function refresh()
    if pending then return end
    pending = true
    vim.schedule(function()
      pending = false
      for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do pad_win(w) end
    end)
  end
  vim.api.nvim_create_autocmd({ 'BufWinEnter', 'WinScrolled', 'TextChanged', 'TextChangedI', 'TextChangedP', 'TabEnter' }, { group = group, callback = refresh })
  refresh()
end
local ours = _G.nvimgui_cellw or {}
local keep, skip = {}, {}
for _, e in ipairs(vim.fn.getcellwidths()) do
  if not ours[e[1] .. '-' .. e[2]] then
    keep[#keep + 1] = e
    if e[2] - e[1] < 70000 then for cp = e[1], e[2] do skip[cp] = true end end
  end
end
_G.nvimgui_cellw = {}
pcall(vim.fn.setcellwidths, keep)
local function add(s)
  for _, c in ipairs(vim.fn.split(s or '', [[\zs]])) do skip[vim.fn.char2nr(c)] = true end
end
add(narrow); add(vim.go.listchars); add(vim.go.fillchars)
for _, w in ipairs(vim.api.nvim_list_wins()) do add(vim.wo[w].listchars); add(vim.wo[w].fillchars) end
local list, mine = {}, {}
for _, r in ipairs(ranges) do
  local a
  for cp = r[1], r[2] + 1 do
    local ok = cp <= r[2] and not skip[cp] and vim.fn.strwidth(vim.fn.nr2char(cp)) == 1
    if ok and not a then a = cp end
    if not ok and a then
      list[#list + 1] = { a, cp - 1, 2 }
      mine[a .. '-' .. (cp - 1)] = true
      a = nil
    end
  end
end
if #list == 0 then return end
for _, e in ipairs(keep) do list[#list + 1] = e end
local ok, err = pcall(vim.fn.setcellwidths, list)
if ok then
  _G.nvimgui_cellw = mine
else
  pcall(vim.fn.setcellwidths, keep)
  vim.notify('wingnvim: wide_glyphs = double を適用できません: ' .. tostring(err), vim.log.levels.WARN)
end
"#;

/// [gvimrc] file を読み込む Lua。引数はファイル名 (~ と環境変数を展開する)
const GVIMRC_LUA: &str = r#"
local f = vim.fn.expand((...))
if vim.fn.filereadable(f) ~= 1 then
  vim.notify('wingnvim: [gvimrc] file が見つかりません: ' .. f, vim.log.levels.WARN)
  return
end
vim.env.MYGVIMRC = f
vim.cmd('silent! source ' .. vim.fn.fnameescape(f))
"#;

/// --info で起動した: nvim の起動が済んだら情報の一覧を出す
static SHOW_INFO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 情報の一覧 (:WingnvimInfo)。GUI 側の情報 (引数) と、nvim 側の設定・読み込んだスクリプト・マッピングなどを
/// 新しいタブの作業用バッファに並べる (phpinfo のようなもの。不具合の報告に貼れる)
const INFO_LUA: &str = r#"
local gui = ...
local out = {}
local function add(s)
  for _, l in ipairs(vim.split(tostring(s), '\n', { plain = true })) do out[#out + 1] = (l:gsub('\r', '')) end
end
local function sec(t)
  out[#out + 1] = ''
  out[#out + 1] = '==== ' .. t .. ' ' .. string.rep('=', math.max(4, 72 - vim.fn.strdisplaywidth(t)))
end
local function ex(cmd)
  local ok, r = pcall(vim.fn.execute, cmd)
  if not ok then return '(error) ' .. tostring(r) end
  r = vim.trim(r)
  return r == '' and '(なし)' or r
end
add('wingnvim info  ' .. os.date('%Y-%m-%d %H:%M:%S'))
add('見出しは ==== で始まります。/^==== で次の見出しへ飛べます')
sec('wingnvim (GUI)')
for _, l in ipairs(gui) do add(l) end
sec('設定ファイル')
add('$MYVIMRC   = ' .. (vim.env.MYVIMRC or '(なし)'))
add('$MYGVIMRC  = ' .. (vim.env.MYGVIMRC or '(なし)'))
for _, k in ipairs({ 'config', 'data', 'state', 'cache' }) do add(string.format('stdpath(%-6s) = %s', k, vim.fn.stdpath(k))) end
add('$VIMRUNTIME = ' .. (vim.env.VIMRUNTIME or ''))
sec('読み込んだスクリプト (:scriptnames)')
add(ex('scriptnames'))
sec('GUI に関係するオプション (:verbose set)')
for _, o in ipairs({ 'guifont', 'guifontwide', 'linespace', 'ambiwidth', 'encoding', 'fileencodings', 'fileformats', 'listchars', 'fillchars',
  'showtabline', 'laststatus', 'cmdheight', 'mouse', 'title', 'titlestring', 'termguicolors', 'background', 'guicursor', 'shell', 'timeoutlen', 'ttimeoutlen' }) do
  add(ex('verbose set ' .. o .. '?'))
end
add('colorscheme = ' .. (vim.g.colors_name or '(なし)'))
add('setcellwidths() の範囲の数 = ' .. #vim.fn.getcellwidths())
sec('環境変数 (NVIM / VIM / XDG / NVIMGUI と、ホームの場所)')
local env, keys = vim.fn.environ(), {}
for k in pairs(env) do
  local u = k:upper()
  if u:find('^NVIM') or u:find('^VIM') or u:find('^XDG_') or u:find('^MYG?VIMRC') or u == 'HOME' or u == 'USERPROFILE' or u == 'LOCALAPPDATA' or u == 'APPDATA' or u == 'TEMP' then
    keys[#keys + 1] = k
  end
end
table.sort(keys)
for _, k in ipairs(keys) do add(k .. ' = ' .. env[k]) end
sec('Neovim (:version)')
add(ex('version'))
sec('LSP')
local names = {}
local ok, clients = pcall(function() return vim.lsp.get_clients() end)
for _, c in ipairs(ok and clients or {}) do names[#names + 1] = c.name end
add(#names > 0 and table.concat(names, ', ') or '(動いていません)')
sec('マッピング: ノーマル・ビジュアル・オペレーター待ち (:verbose map)')
add(ex('verbose map'))
sec('マッピング: 挿入・コマンドライン (:verbose map!)')
add(ex('verbose map!'))
sec('マッピング: ターミナル (:verbose tmap)')
add(ex('verbose tmap'))
sec('短縮入力 (:verbose abbreviate)')
add(ex('verbose abbreviate'))
sec('ユーザーコマンド (:verbose command)')
add(ex('verbose command'))
sec('自動コマンド (:autocmd)')
add(ex('autocmd'))
sec('メッセージ (:messages)')
add(ex('messages'))
vim.cmd('tabnew')
local buf = vim.api.nvim_get_current_buf()
vim.api.nvim_buf_set_lines(buf, 0, -1, false, out)
vim.bo[buf].buftype = 'nofile'
vim.bo[buf].bufhidden = 'wipe'
vim.bo[buf].swapfile = false
vim.bo[buf].modified = false
pcall(vim.api.nvim_buf_set_name, buf, 'wingnvim-info')
vim.api.nvim_win_set_cursor(0, { 1, 0 })
"#;

/// nvim 側に仕込む Lua: スクロール位置を rpcnotify で GUI に送る。
const SETUP_LUA: &str = r#"
-- 関数の定義は UI がなくても行う (nvim --clean --headless でテストするため)。
-- UI への通知 (nvimgui_wins) だけは UI が付いているときに仕掛ける
-- 引数: GUI の設定 { wsl_fix = bool } (wingnvim.ini)。なければ既定
local nvimgui_opts = (...) or {}
if type(nvimgui_opts) ~= 'table' then nvimgui_opts = {} end
local ch
for _, ui in ipairs(vim.api.nvim_list_uis()) do ch = ui.chan end
local function send()
  local list = {}
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    local ok, cfg = pcall(vim.api.nvim_win_get_config, w)
    if ok and cfg.relative == '' then
      local pos = vim.fn.win_screenpos(w)
      local buf = vim.api.nvim_win_get_buf(w)
      table.insert(list, { w, pos[1] - 1, pos[2] - 1, vim.api.nvim_win_get_width(w), vim.api.nvim_win_get_height(w),
        vim.fn.line('w0', w), vim.api.nvim_buf_line_count(buf) })
    end
  end
  -- 8 番目: 自分のステータス行の行数 (laststatus=2、または 1 で窓が複数のとき 1)
  local ls = vim.o.laststatus
  local own = (ls == 2 or (ls == 1 and #list > 1)) and 1 or 0
  for _, e in ipairs(list) do e[8] = own end
  if ch then vim.rpcnotify(ch, 'nvimgui_wins', list) end
  return list
end
_G.nvimgui_wins = send
-- 読み込んでいるバッファのファイル名を GUI に送る。GUI はフォーカスが戻ったとき、
-- 止まっているディスクを先に起こしてから nvim に知らせる (nvim の更新確認は同期で、ディスクを待つあいだ全体が止まる)
_G.nvimgui_report_files = function()
  local list = {}
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if #list < 500 and vim.api.nvim_buf_is_loaded(b) and vim.bo[b].buftype == '' then
      local n = vim.api.nvim_buf_get_name(b)
      if n ~= '' then table.insert(list, n) end
    end
  end
  if ch then vim.rpcnotify(ch, 'nvimgui_files', list) end
  return list
end
-- 情報の一覧 (設定・読み込んだスクリプト・マッピングなど) を新しいタブに出す。GUI 側の情報と合わせるので GUI に頼む
pcall(vim.api.nvim_create_user_command, 'WingnvimInfo', function()
  if ch then vim.rpcnotify(ch, 'nvimgui_info') end
end, { desc = 'wingnvim: 設定・読み込んだスクリプト・マッピングの一覧を出す' })
if ch then
  local g = vim.api.nvim_create_augroup('nvimgui', { clear = true })
  vim.api.nvim_create_autocmd(
    { 'WinScrolled', 'WinResized', 'WinNew', 'WinClosed', 'TabEnter', 'CursorMoved', 'CursorMovedI', 'BufEnter', 'WinEnter',
      'TextChanged', 'TextChangedI', 'VimResized', 'BufWinEnter' },
    { group = g, callback = function() vim.schedule(send) end })
  send()
end
-- ===== WSL のファイル (\\wsl.localhost\<distro>\... / \\wsl$\<distro>\...) =====
-- Windows の nvim でそのまま扱うと、新しいファイルが CRLF になる・保存で実行権限が落ちる (別ファイルに書いて
-- 置き換えるため)・シンボリックリンクが「存在しないファイル」に見える、という問題があるので補う。
-- 戻り値: { prefix = '\\wsl.localhost\<distro>', distro = ..., linux = '/home/...' } または nil
function _G.nvimgui_wsl_info(name)
  local n = (name or ''):gsub('/', '\\')
  local host, distro, rest = n:match('^\\\\(wsl%.localhost)\\([^\\]+)(.*)$')
  if not host then host, distro, rest = n:match('^\\\\(wsl%$)\\([^\\]+)(.*)$') end
  if not host then return nil end
  local linux = rest:gsub('\\', '/')
  if linux == '' then linux = '/' end
  return { prefix = '\\\\' .. host .. '\\' .. distro, distro = distro, linux = linux }
end
-- WSL の Linux パスを Windows から開けるパスにする (/mnt/c/... は C:\...)
function _G.nvimgui_wsl_to_win(info, p)
  local drive, tail = p:match('^/mnt/(%a)(.*)$')
  if drive then
    tail = tail:gsub('/', '\\')
    return drive:upper() .. ':' .. (tail == '' and '\\' or tail)
  end
  return info.prefix .. p:gsub('/', '\\')
end
local wg = vim.api.nvim_create_augroup('nvimgui_wsl', { clear = true })
-- [wsl] fix = false なら補正しない
if nvimgui_opts.wsl_fix ~= false then
  -- 保存は上書き (別ファイルに書いて置き換えない): 実行権限・所有者を保つ
  vim.api.nvim_create_autocmd({ 'BufReadPre', 'BufNewFile', 'BufWritePre' }, {
    group = wg,
    callback = function(ev)
      if nvimgui_wsl_info(ev.match) then vim.bo[ev.buf].backupcopy = 'yes' end
    end,
  })
  -- Windows から見えないファイル: シンボリックリンクなら実体を開く。本当に新しいファイルなら LF にする
  vim.api.nvim_create_autocmd('BufNewFile', {
    group = wg,
    nested = true,
    callback = function(ev)
      local info = nvimgui_wsl_info(ev.match)
      if not info then return end
      local ok, r = pcall(function()
        return vim.system({ 'wsl.exe', '-d', info.distro, '-e', 'sh', '-c', 'test -L "$1" && readlink -f -- "$1"', 'sh', info.linux },
          { text = true }):wait(5000)
      end)
      local target = (ok and r and r.code == 0) and vim.trim(r.stdout or '') or ''
      if target ~= '' then
        local old = ev.buf
        vim.cmd.edit({ args = { nvimgui_wsl_to_win(info, target) }, magic = { file = false } })
        vim.schedule(function()
          if vim.api.nvim_buf_is_valid(old) and old ~= vim.api.nvim_get_current_buf() then
            pcall(vim.api.nvim_buf_delete, old, { force = true })
          end
        end)
        return
      end
      vim.bo[ev.buf].fileformat = 'unix'
    end,
  })
  -- 名前を付けて WSL に新しく保存するときも LF
  vim.api.nvim_create_autocmd('BufWritePre', {
    group = wg,
    callback = function(ev)
      if not nvimgui_wsl_info(ev.match) or vim.fn.filereadable(ev.match) == 1 then return end
      -- :w 別名 (コピーを書くだけ) のときは今のバッファの設定を変えない
      if vim.fs.normalize(vim.api.nvim_buf_get_name(ev.buf)):lower() == vim.fs.normalize(ev.match):lower() then
        vim.bo[ev.buf].fileformat = 'unix'
      end
    end,
  })
end
-- タブを別ウィンドウへ移す (送る側): タブの情報を返し、タブを閉じる。
-- 無名バッファと未保存のバッファは中身ごと持っていき、undo の履歴を undo (ファイルのパス) に書き出す。
-- バッファは、このタブ以外に表示していなければ閉じる (スワップも消える。最後のタブなら空バッファに置き換わる)。
-- 他のウィンドウにも表示していれば、それらは読み取り専用の表示として残す: スワップをやめ (送り先で警告が出ない)、
-- 名前があればファイルの内容に戻す (未保存の変更は送り先へ行く)。無名なら中身はそのまま、保存の対象にしない。
-- 戻り値 { 名前 (フルパス), 変更あり, このウィンドウを閉じるか (最後のタブを出した), 処理したか, 持っていく中身 }
function _G.nvimgui_take_tab(tab, undo)
  local win = vim.api.nvim_tabpage_get_win(tab)
  local buf = vim.api.nvim_win_get_buf(win)
  local name = vim.api.nvim_buf_get_name(buf)
  if name ~= '' then name = vim.fn.fnamemodify(name, ':p') end
  local modified = vim.bo[buf].modified
  local shown = false
  for _, w in ipairs(vim.api.nvim_list_wins()) do
    if w ~= win and vim.api.nvim_win_get_buf(w) == buf then shown = true end
  end
  local text = nil
  if name == '' or modified then
    text = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n')
    if undo then
      pcall(vim.api.nvim_buf_call, buf, function() vim.cmd('silent wundo! ' .. vim.fn.fnameescape(undo)) end)
    end
  end
  if not shown then
    local last = #vim.api.nvim_list_tabpages() == 1
    vim.api.nvim_buf_delete(buf, { force = true })
    return { name, modified, last, true, text }
  end
  vim.api.nvim_buf_call(buf, function()
    vim.bo.swapfile = false
    if name ~= '' then
      if modified then vim.cmd('silent edit!') end
    else
      vim.bo.buftype = 'nofile'
    end
    vim.bo.readonly = true
    vim.bo.modifiable = false
    vim.b.nvimgui_ro = true
  end)
  -- 他に表示しているウィンドウがあるので、このウィンドウは最後のウィンドウではない (閉じられる)
  vim.api.nvim_win_close(win, true)
  return { name, modified, false, true, text }
end
-- 移して読み取り専用で残した表示 (nvimgui_take_tab) が、また移されてきた: 編集できる状態に戻し、ファイルを読み直す
local function reclaim(name)
  if name == nil or name == '' then return end
  local full = vim.fs.normalize(vim.fn.fnamemodify(name, ':p')):lower()
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if vim.b[b].nvimgui_ro and vim.fs.normalize(vim.api.nvim_buf_get_name(b)):lower() == full then
      vim.b[b].nvimgui_ro = nil
      vim.bo[b].modifiable = true
      vim.bo[b].readonly = false
      vim.bo[b].swapfile = true
      vim.api.nvim_buf_call(b, function() vim.cmd('silent! edit!') end)
    end
  end
end
-- タブを受け取る側: ファイルを新しいタブで開く (% # などを展開しない)
function _G.nvimgui_receive_tab(...)
  for _, f in ipairs({ ... }) do
    reclaim(f)
    vim.cmd.tabnew({ args = { f }, magic = { file = false } })
  end
end
-- 移されたバッファの中身を受け取る (newtab なら新しいタブに。未保存の扱いのまま)。
-- name があればそのファイルを開いてから中身を置き換える。undo (ファイル) があれば undo の履歴も戻して消す
function _G.nvimgui_receive_text(text, newtab, name, undo)
  reclaim(name)
  if name and name ~= '' then
    vim.cmd[newtab and 'tabnew' or 'edit']({ args = { name }, magic = { file = false } })
  elseif newtab then
    vim.cmd('tabnew')
  end
  vim.api.nvim_buf_set_lines(0, 0, -1, false, vim.split(text, '\n', { plain = true }))
  if undo and undo ~= '' and vim.fn.filereadable(undo) == 1 then
    -- 中身が書き出したときと同じなので、その undo の履歴を読める
    pcall(vim.cmd, 'silent rundo ' .. vim.fn.fnameescape(undo))
    vim.fn.delete(undo)
  end
  vim.bo.modified = true
end
-- ファイルをそれぞれ新しいタブで開く (ダブルクリックなど、場所を指定しない開き方)。
-- もう表示しているファイルはそのタブへ移るだけ。何もない空のタブはそのまま使う。最後は先頭のファイルを表示する。
local function open_in_tabs(files)
  local first = nil
  for _, f in ipairs(files) do
    local full = vim.fs.normalize(vim.fn.fnamemodify(f, ':p')):lower()
    local found = nil
    for _, w in ipairs(vim.api.nvim_list_wins()) do
      local b = vim.api.nvim_win_get_buf(w)
      if vim.api.nvim_win_get_config(w).relative == '' and vim.api.nvim_buf_get_name(b) ~= ''
        and vim.fs.normalize(vim.api.nvim_buf_get_name(b)):lower() == full then
        found = w
        break
      end
    end
    if found then
      vim.api.nvim_set_current_win(found)
    else
      local empty = vim.api.nvim_buf_get_name(0) == '' and not vim.bo.modified and vim.bo.buftype == ''
        and vim.api.nvim_buf_line_count(0) == 1 and vim.api.nvim_buf_get_lines(0, 0, 1, false)[1] == ''
        and #vim.api.nvim_tabpage_list_wins(0) == 1
      -- ファイル名の % # [ 等を展開させない (magic.file=false)
      vim.cmd[empty and 'edit' or 'tabnew']({ args = { f }, magic = { file = false } })
    end
    first = first or vim.api.nvim_get_current_win()
  end
  if first and vim.api.nvim_win_is_valid(first) then vim.api.nvim_set_current_win(first) end
end
-- GUI からの指示: 画面セル (row, col) にあるウィンドウでファイルを開く (ドロップ用)。
-- どのウィンドウにも当たらなければ現在のウィンドウ。row が負 (場所の指定なし) なら新しいタブで開く。
function _G.nvimgui_open_at(row, col, ...)
  local files = { ... }
  if #files == 0 then return end
  if row < 0 then return open_in_tabs(files) end
  local target = vim.api.nvim_get_current_win()
  for _, w in ipairs(row >= 0 and vim.api.nvim_tabpage_list_wins(0) or {}) do
    local ok, cfg = pcall(vim.api.nvim_win_get_config, w)
    if ok and cfg.relative == '' then
      local pos = vim.fn.win_screenpos(w)
      local r0, c0 = pos[1] - 1, pos[2] - 1
      if row >= r0 and row < r0 + vim.api.nvim_win_get_height(w)
        and col >= c0 and col < c0 + vim.api.nvim_win_get_width(w) then
        target = w
        break
      end
    end
  end
  vim.api.nvim_set_current_win(target)
  -- ファイル名の % # [ 等を展開させない (magic.file=false)
  vim.cmd.edit({ args = { files[1] }, magic = { file = false } })
  for i = 2, #files do vim.cmd.badd({ args = { files[i] }, magic = { file = false } }) end
end
-- 名前のないキー (英数・無変換・変換 など) を <Char-0xE000+VK> として入力する。
-- 割り当てがないときは何もしない (挿入モードで変な文字が入らないように)。
function _G.nvimgui_rawkey(key)
  local mode = vim.api.nvim_get_mode().mode
  local m = mode:sub(1, 1)
  if m == 'c' then m = 'c' elseif m == 'i' or m == 'R' then m = 'i' elseif m == 'v' or m == 'V' or m == '\22' then m = 'v' elseif m == 't' then m = 't' else m = 'n' end
  if vim.fn.maparg(key, m) ~= '' then
    vim.api.nvim_input(key)
  end
end
-- 閉じるとき: 変更のある通常バッファの一覧 {{bufnr, name}, ...}
function _G.nvimgui_modified()
  local out = {}
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(b) and vim.bo[b].modified and vim.bo[b].buftype == '' then
      table.insert(out, { b, vim.api.nvim_buf_get_name(b) })
    end
  end
  return out
end
-- そのバッファを見せる: 表示中のウィンドウがあればそこへ (タブも切り替わる)、なければ新しいタブで
function _G.nvimgui_show_buf(b)
  for _, w in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_get_buf(w) == b then
      vim.api.nvim_set_current_win(w)
      return
    end
  end
  vim.cmd('tabnew')
  vim.api.nvim_set_current_buf(b)
end
-- 保存。path が空なら現在の名前で。失敗したらその理由を返す (成功は '')
function _G.nvimgui_write_buf(b, path)
  return vim.api.nvim_buf_call(b, function()
    local ok, err = pcall(function()
      if path ~= nil and path ~= '' then
        vim.cmd.write({ args = { path }, magic = { file = false } })
      else
        vim.cmd.write()
      end
    end)
    return ok and '' or tostring(err)
  end)
end
-- GUI からの指示: ウィンドウ win の topline を t にする。
-- カーソルが画面外に出るなら scrolloff を守って画面内へ移す。
function _G.nvimgui_scroll_to(win, t)
  if not vim.api.nvim_win_is_valid(win) then return end
  vim.api.nvim_win_call(win, function()
    local h = vim.api.nvim_win_get_height(0)
    local total = vim.api.nvim_buf_line_count(0)
    local so = vim.wo.scrolloff
    if so < 0 then so = vim.o.scrolloff end
    so = math.min(so, math.floor((h - 1) / 2))
    local cur = vim.fn.line('.')
    if t >= total - h + 1 then
      -- つまみが最下端: 行数ベースの topline では折り返しで最終行が隠れるので、
      -- 最終行を画面の一番下に置く (カーソルは見える範囲に残す)
      vim.fn.winrestview({ lnum = total })
      vim.cmd('normal! zb')
      local top = vim.fn.line('w0')
      -- カーソルは見える範囲 (上から so 行目以降、最終行まで) に戻し、topline は維持する
      local lnum = math.max(math.min(top + so, total), math.min(cur, total))
      vim.fn.winrestview({ topline = top, lnum = lnum })
      return
    end
    t = math.max(1, t)
    -- まず topline だけ動かし、折り返しを含めて実際に見えている最終行 (w$) を取る。
    -- 行数ベースで hi を決めると wrap で画面に入らない行にカーソルを置き、nvim が topline を戻してしまう。
    -- カーソルが画面外のまま topline だけ動かすと、0.13 では w$ を読んだときに topline が戻されるので、
    -- カーソルもいったん画面内 (上から so 行目) に置く。最後に元の位置に近いところへ戻す
    vim.fn.winrestview({ topline = t, lnum = math.min(t + so, total) })
    local bot = vim.fn.line('w$')
    local lo, hi = t + so, bot - so
    if t == 1 then lo = 1 end
    if bot >= total then hi = total end
    if hi < lo then hi = lo end
    local lnum = math.max(lo, math.min(cur, hi))
    vim.fn.winrestview({ topline = t, lnum = lnum })
  end)
end
"#;

impl App {
    /// タブバーの高さ (px)
    /// タブ 1 段の高さ
    fn tab_row_h(&self) -> f32 {
        (self.renderer.cell_h * 1.7).round()
    }

    /// タブバー全体の高さ (段数 × 1 段の高さ)
    fn tab_h(&self) -> f32 {
        self.tab_layout().h
    }

    /// タブバーのレイアウト。全タブ同じ幅で、右端に入り切らないタブは次の段に折り返す。
    /// + は最後のタブの右 (そこにも入らなければさらに次の段)。
    fn tab_layout(&self) -> TabBar {
        let row_h = self.tab_row_h();
        let l = tabs::layout(self.grid.tabs.len(), self.client.0 as f32, row_h);
        let tabs = self
            .grid
            .tabs
            .iter()
            .zip(&l.tabs)
            .enumerate()
            .map(|(i, ((handle, name), r))| {
                let hover = self.hover_tab == Some(i);
                TabDraw {
                    x0: r.x0,
                    x1: r.x1,
                    y0: r.y0,
                    y1: r.y1,
                    name: name.rsplit(['\\', '/']).next().unwrap_or(name).to_string(),
                    number: i + 1,
                    full: name.clone(),
                    active: *handle == self.grid.curtab,
                    hover,
                    close_hover: hover && self.hover_close,
                    tip: hover && self.tip_shown,
                }
            })
            .collect();
        // ドラッグ中で、自分のタブバーの上にいるなら挿入位置の目印
        let drop_mark = match (self.tab_drag, self.tab_drag_at) {
            (Some((_, _, true)), Some(p)) => tabs::drop_slot(&l, p.x as f32, p.y as f32).and_then(|s| tabs::drop_mark(&l, s)),
            _ => None,
        };
        TabBar {
            h: l.h,
            row_h,
            tabs,
            plus: (l.plus.x0, l.plus.x1),
            plus_y: l.plus.y0,
            plus_hover: self.hover_tab == Some(usize::MAX),
            drop_mark,
        }
    }

    /// ドラッグしたタブ (from 番目) を、自分のタブバーの (x, y) に落として並べ替える
    fn reorder_tab(&mut self, from: usize, x: i32, y: i32) {
        let l = self.tab_hit_layout();
        let Some(slot) = tabs::drop_slot(&l, x as f32, y as f32) else { return };
        let Some(arg) = tabs::tabmove_arg(from, slot) else { return };
        let Some((handle, _)) = self.grid.tabs.get(from) else { return };
        self.rpc.request(
            "nvim_exec_lua",
            vec![
                Value::from("local tab, n = ... vim.api.nvim_set_current_tabpage(tab) vim.cmd('tabmove ' .. n)"),
                Value::Array(vec![handle.clone(), Value::from(arg as i64)]),
            ],
        );
    }

    /// タブバー上のクリック処理。処理したら true。
    fn tabbar_click(&mut self, x: i32, y: i32, button: u32) -> bool {
        let l = self.tab_hit_layout();
        let (i, on_close) = match tabs::hit(&l, x as f32, y as f32) {
            tabs::Hit::None => return false,
            tabs::Hit::Bar => return true,
            tabs::Hit::Plus => {
                if button == WM_LBUTTONDOWN {
                    self.dismiss_prompt(false);
                    self.rpc.notify("nvim_command", vec![Value::from("tabnew")]);
                }
                return true;
            }
            tabs::Hit::Tab(i) => (i, false),
            tabs::Hit::Close(i) => (i, true),
        };
        let handle = self.grid.tabs[i].0.clone();
        if button == WM_MBUTTONDOWN || button == WM_LBUTTONDOWN {
            self.dismiss_prompt(false);
        }
        if button == WM_MBUTTONDOWN || (button == WM_LBUTTONDOWN && on_close) {
            self.rpc.request(
                "nvim_exec_lua",
                vec![
                    Value::from("local n = vim.api.nvim_tabpage_get_number(...) vim.cmd('confirm ' .. n .. 'tabclose')"),
                    Value::Array(vec![handle]),
                ],
            );
        } else if button == WM_LBUTTONDOWN {
            self.rpc.request("nvim_set_current_tabpage", vec![handle]);
            self.tab_drag = Some((i, POINT { x, y }, false));
            unsafe {
                SetCapture(self.hwnd);
            }
        }
        true
    }

    /// 当たり判定用のタブ配置
    fn tab_hit_layout(&self) -> tabs::Layout {
        tabs::layout(self.grid.tabs.len(), self.client.0 as f32, self.tab_row_h())
    }

    fn metrics(&self) -> geom::Metrics {
        geom::Metrics {
            cw: self.renderer.cell_w,
            ch: self.renderer.cell_h,
            top: self.tab_h(),
            cols: self.grid.cols as i64,
            rows: self.grid.rows as i64,
            client_h: self.client.1 as f32,
        }
    }

    fn grid_size(&self) -> (i64, i64) {
        geom::grid_size(self.client.0 as f32, self.client.1 as f32, self.renderer.cell_w, self.renderer.cell_h, self.tab_h())
    }

    fn cell_at(&self, x: i32, y: i32) -> (i64, i64) {
        geom::cell_at(&self.metrics(), x, y)
    }

    fn cursor_px(&self) -> (i32, i32) {
        let (r, c) = self.grid.cursor;
        ((c as f32 * self.renderer.cell_w) as i32, (r as f32 * self.renderer.cell_h + self.tab_h()) as i32)
    }

    /// 全ウィンドウ分のスクロールバー (geom::bars にホバー等の表示状態を足したもの)
    fn bars(&self) -> Vec<Bar> {
        geom::bars(&self.wins, &self.metrics())
            .into_iter()
            .map(|g| {
                let id = self.wins[g.win].id;
                let hover = self.hover_bar == Some(id) || matches!(self.drag, Some((d, _)) if d == id);
                let sep_hot = g.sep && ((self.hover_bar == Some(id) && self.hover_sep) || self.sep_resize == Some(id));
                Bar { g, hover, sep_hot }
            })
            .collect()
    }

    fn bar_at(&self, x: i32, y: i32) -> Option<Bar> {
        let bars = self.bars();
        let g = geom::bar_at(&bars.iter().map(|b| b.g).collect::<Vec<_>>(), x, y)?;
        bars.into_iter().find(|b| b.g == g)
    }

    fn sep_resizable_at(bar: &Bar, y: i32) -> bool {
        geom::sep_resizable_at(&bar.g, y)
    }

    fn sep_cell(&self, bar: &Bar, y: i32) -> (i64, i64) {
        geom::sep_cell(&self.wins, &self.metrics(), &bar.g, y)
    }

    /// 区切りの幅変更を始める: nvim に区切り列での左ボタン押下を送り、以後のドラッグもそのまま送る
    fn begin_sep_resize(&mut self, id: i64, cell: (i64, i64)) {
        self.sep_resize = Some(id);
        self.mouse_down = Some("left");
        self.last_mouse_cell = cell;
        self.rpc.input_mouse("left", "press", &App::mods(), cell.0, cell.1);
        unsafe {
            SetCapture(self.hwnd);
            if let Ok(hc) = LoadCursorW(None, IDC_SIZEWE) {
                SetCursor(hc);
            }
        }
        self.redraw();
    }

    fn on_hsep(&self, x: i32, y: i32) -> bool {
        geom::on_hsep(&self.wins, &self.metrics(), x, y)
    }

    fn bar_of_win(&self, id: i64) -> Option<Bar> {
        self.bars().into_iter().find(|b| self.wins[b.win].id == id)
    }

    /// つまみ上端 (bar 相対 px) から topline を求める
    fn topline_from_thumb_y(&self, bar: &Bar, ty: f32) -> i64 {
        geom::topline_from_thumb(&self.wins[bar.g.win], &bar.g, ty)
    }

    fn request_topline(&mut self, win_id: i64, t: i64) {
        let Some(w) = self.wins.iter().find(|w| w.id == win_id).copied() else { return };
        let max_top = (w.total - w.height + 1).max(1);
        let t = t.clamp(1, max_top);
        if self.drag_pending.is_some() {
            self.drag_want = Some(t);
            return;
        }
        if t == w.topline {
            return;
        }
        let id = self.rpc.request(
            "nvim_exec_lua",
            vec![Value::from("nvimgui_scroll_to(...)"), Value::Array(vec![Value::from(win_id), Value::from(t)])],
        );
        self.drag_pending = Some(id);
    }

    fn in_margin(&self, x: i32) -> bool {
        geom::in_margin(&self.metrics(), x)
    }

    /// タブをドロップした: そのタブのバッファ情報を nvim に問い合わせる (応答で続きをやる)
    fn begin_tab_drop(&mut self, idx: usize, target: TabDrop) {
        let Some((handle, _)) = self.grid.tabs.get(idx) else { return };
        let handle = handle.clone();
        // 送る前にタブを閉じ、バッファのスワップを消しておく (送り先で警告が出ないように)。
        // 中身を持っていくときの一時ファイル (中身・名前・undo の履歴)
        let tmp = std::env::temp_dir()
            .join(format!("wingnvim-{}-{}.txt", std::process::id(), START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0)))
            .to_string_lossy()
            .into_owned();
        let lua = "return nvimgui_take_tab(...)";
        let id = self.rpc.request(
            "nvim_exec_lua",
            vec![Value::from(lua), Value::Array(vec![handle.clone(), Value::from(format!("{tmp}.undo"))])],
        );
        self.tab_drop_pending = Some((id, handle, target, tmp));
    }

    /// begin_tab_drop の応答: 移せるなら送り先へ渡してこのウィンドウのタブを閉じる
    fn finish_tab_drop(&mut self, target: TabDrop, tmp: String, res: &Value) {
        let arr = res.as_array().cloned().unwrap_or_default();
        let name = arr.first().and_then(|v| v.as_str()).unwrap_or("").to_string();
        let last = arr.get(2).and_then(|v| v.as_bool()).unwrap_or(false);
        let taken = arr.get(3).and_then(|v| v.as_bool()).unwrap_or(false);
        let text = arr.get(4).and_then(|v| v.as_str()).map(|t| t.to_string());
        let undo = format!("{tmp}.undo");
        if !taken || (name.is_empty() && text.is_none()) {
            let _ = std::fs::remove_file(&undo);
            self.echo_warn("wingnvim: このタブは別ウィンドウへ移せません");
            return;
        }
        let sent = unsafe {
            match (&text, target) {
                (Some(t), TabDrop::Window(h)) => {
                    send_copydata(HWND(h as *mut _), COPYDATA_OPEN_TEXT, &[text_payload(&name, &undo, t)])
                }
                (Some(t), TabDrop::New(x, y)) => {
                    // 中身 (と名前) を一時ファイルに書き、新しいプロセスに読ませる
                    let exe = std::env::current_exe().unwrap_or_default();
                    std::fs::write(&tmp, t).is_ok()
                        && (name.is_empty() || std::fs::write(format!("{tmp}.name"), &name).is_ok())
                        && std::process::Command::new(exe).arg("--new-window").arg(format!("--pos={x},{y}")).arg(format!("--text-file={tmp}")).args(spawn_nvim_args()).spawn().is_ok()
                }
                (None, TabDrop::Window(h)) => send_copydata(HWND(h as *mut _), COPYDATA_OPEN_TAB, &[name.clone()]),
                (None, TabDrop::New(x, y)) => {
                    let exe = std::env::current_exe().unwrap_or_default();
                    std::process::Command::new(exe).arg("--new-window").arg(format!("--pos={x},{y}")).args(spawn_nvim_args()).arg(&name).spawn().is_ok()
                }
            }
        };
        if !sent {
            self.echo_warn("wingnvim: 送り先のウィンドウが受け付けませんでした");
            // 先に閉じてしまったので開き直す (読み取り専用で残した表示も元に戻る)
            match &text {
                Some(t) => self.receive_text(t, !last, &name, &undo),
                None if last => self.rpc.notify("nvim_cmd", vec![
                    Value::Map(vec![(Value::from("cmd"), Value::from("edit")), (Value::from("args"), Value::Array(vec![Value::from(name)])), (Value::from("magic"), Value::Map(vec![(Value::from("file"), Value::from(false))]))]),
                    Value::Map(vec![]),
                ]),
                None => self.rpc.notify("nvim_exec_lua", vec![Value::from("nvimgui_receive_tab(...)"), Value::Array(vec![Value::from(name)])]),
            }
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_file(format!("{tmp}.name"));
            return;
        }
        if last {
            // 最後のタブを出したらこのウィンドウは空になるので閉じる
            self.rpc.notify("nvim_command", vec![Value::from("confirm qall")]);
        }
    }

    /// 移されたバッファの中身を受け取る (newtab でなければ現在のバッファに。未保存のまま)。
    /// name があればそのファイルとして開き、undo の履歴 (ファイル) があれば戻す
    fn receive_text(&self, text: &str, newtab: bool, name: &str, undo: &str) {
        self.rpc.notify(
            "nvim_exec_lua",
            vec![
                Value::from("nvimgui_receive_text(...)"),
                Value::Array(vec![Value::from(text), Value::from(newtab), Value::from(name), Value::from(undo)]),
            ],
        );
    }

    /// 新しいウィンドウに移された中身 (--text-file。名前は .name、undo の履歴は .undo) を受け取り、一時ファイルを消す
    fn receive_text_file(&self, f: &str) {
        let Ok(text) = std::fs::read_to_string(f) else { return };
        let _ = std::fs::remove_file(f);
        let name_file = format!("{f}.name");
        let name = std::fs::read_to_string(&name_file).unwrap_or_default();
        let _ = std::fs::remove_file(&name_file);
        self.receive_text(&text, false, &name, &format!("{f}.undo"));
    }

    /// いまコマンドラインモードか (nvim がマウスを受け取らないので、ドラッグは画面の文字選択に使う)
    fn in_cmdline_mode(&self) -> bool {
        self.grid.current_mode().map(|m| m.name.starts_with("cmdline")).unwrap_or(false)
    }

    /// モードレス選択の範囲 (正規化して (先頭, 末尾))
    fn sel_range(&self) -> Option<((i64, i64), (i64, i64))> {
        let (a, b, _) = self.sel?;
        Some(if a <= b { (a, b) } else { (b, a) })
    }

    /// 選択した画面の文字列 (行末の空白は落とす)
    fn sel_text(&self) -> String {
        let Some(((r0, c0), (r1, c1))) = self.sel_range() else { return String::new() };
        let mut lines = Vec::new();
        for r in r0..=r1 {
            let Some(row) = self.grid.cells.get(r as usize) else { continue };
            let from = if r == r0 { c0 } else { 0 } as usize;
            let to = if r == r1 { (c1 + 1) as usize } else { row.len() };
            let mut line = String::new();
            for cell in row.iter().take(to.min(row.len())).skip(from) {
                line.push_str(&cell.text);
            }
            lines.push(line.trim_end().to_string());
        }
        lines.join("\r\n")
    }

    /// 文字列をクリップボードへ (CF_UNICODETEXT)
    fn set_clipboard(&self, text: &str) {
        use windows::Win32::System::DataExchange::*;
        use windows::Win32::System::Memory::*;
        use windows::Win32::System::Ole::CF_UNICODETEXT;
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            if OpenClipboard(self.hwnd).is_err() {
                return;
            }
            let _ = EmptyClipboard();
            if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
                let p = GlobalLock(h) as *mut u16;
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                    let _ = GlobalUnlock(h);
                    let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(h.0));
                }
            }
            let _ = CloseClipboard();
        }
    }

    /// 閉じる手順の開始: 変更のあるバッファを問い合わせる
    fn begin_close(&mut self) {
        if self.closing.is_some() || self.close_wait.is_some() {
            // 閉じる途中でもう一度 X: nvim が止まっていれば強制的に閉じるか聞く
            self.offer_force_close(true);
            return;
        }
        log("close: begin");
        self.close_wait = Some(std::time::Instant::now());
        self.force_asked = false;
        unsafe {
            SetTimer(self.hwnd, HEALTH_TIMER, 1000, None);
        }
        let id = self.rpc.request("nvim_exec_lua", vec![Value::from("return nvimgui_modified()"), Value::Array(vec![])]);
        self.closing = Some(Closing { list: Vec::new(), idx: 0, req: Some((id, ClosePhase::List)) });
    }

    /// 次のバッファへ。全部済んだら終了する
    fn close_step(&mut self) {
        let Some(c) = &mut self.closing else { return };
        if c.idx >= c.list.len() {
            self.closing = None;
            log("close: qall");
            self.close_wait = Some(std::time::Instant::now());
            // nvim の終了処理 (プラグインの後始末など) が長引いても待たせないよう、窓は先に隠す。
            // 窓の位置は見えているうちに保存する
            if !self.standby {
                self.save_state();
                self.hide_since = Some(std::time::Instant::now());
                // 隠すとフォーカスの知らせが同期で届く。App を借用中なので、借用の外で隠す
                unsafe {
                    let _ = PostMessageW(self.hwnd, WM_SHOW_HIDE, WPARAM(0), LPARAM(0));
                }
            }
            self.rpc.notify("nvim_command", vec![Value::from("qall!")]);
            return;
        }
        let b = c.list[c.idx].0;
        let id = self.rpc.request("nvim_exec_lua", vec![Value::from("nvimgui_show_buf(...)"), Value::Array(vec![Value::from(b)])]);
        c.req = Some((id, ClosePhase::Show));
        self.close_wait = Some(std::time::Instant::now());
    }

    /// 待機ウィンドウ: 読み込んだスクリプトの一覧 ({ スクリプト, 除外する場所 }) から監視を始める
    fn start_watch(&mut self, v: &Value) {
        let strs = |v: Option<&Value>| -> Vec<String> {
            v.and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default()
        };
        let a = v.as_array();
        let scripts = strs(a.and_then(|a| a.first()));
        let exclude = strs(a.and_then(|a| a.get(1)));
        let w = standby::Watch::new(standby::watch_targets(&scripts, &exclude));
        log(&format!("standby watch {} files", w.len()));
        self.watch = Some(w);
        unsafe {
            SetTimer(self.hwnd, WATCH_TIMER, 3000, None);
        }
    }

    /// 設定ファイルの書き間違いをダイアログで知らせる (1 回だけ)
    fn show_config_warnings(&mut self) {
        if self.cfg_warn.is_empty() {
            return;
        }
        let list = std::mem::take(&mut self.cfg_warn).join("\n");
        self.queue_dialog(Dialog::Warn(format!(
            "設定ファイルに書き間違いがあります。次の行は無視して起動しました。\n\n{}\n\n{list}",
            config::path().display()
        )));
    }

    /// 見張り (HEALTH_TIMER): nvim_get_mode を送り、答えがなければ応答なしとみなしてログに残す。
    /// 閉じる途中で nvim を待ちすぎたら強制的に閉じるか聞く
    fn health_tick(&mut self) {
        let now = std::time::Instant::now();
        match self.probe {
            Some((_, sent)) => {
                if self.unresponsive_since.is_none() && now.duration_since(sent).as_millis() >= UNRESPONSIVE_MS {
                    self.unresponsive_since = Some(sent);
                    log(&format!("health: nvim unresponsive (no answer to nvim_get_mode for {} ms)", now.duration_since(sent).as_millis()));
                }
            }
            None => {
                let id = self.rpc.request("nvim_get_mode", vec![]);
                self.probe = Some((id, now));
            }
        }
        self.offer_force_close(false);
        if self.close_wait.is_none() && !logging() {
            unsafe {
                let _ = KillTimer(self.hwnd, HEALTH_TIMER);
            }
        }
    }

    /// トレイの「設定を再読込」: wingnvim.ini を読み直し、nvim の設定 ($MYVIMRC) を読み込み直す
    fn reload_config(&mut self, source_vimrc: bool) {
        let (new, warn) = config::load();
        log("reload config");
        if logging() {
            // 記録を取り始めたら、見張りも始める (止めるのは見張り自身が見て止まる)
            unsafe {
                SetTimer(self.hwnd, HEALTH_TIMER, 1000, None);
            }
        }
        // 起動時と同じく ini の値を先に入れる (_vimrc に set guifont= などがあればそちらが勝つ)。変わったものだけ
        let set = |name: &str, v: Value| {
            self.rpc.notify("nvim_set_option_value", vec![Value::from(name), v, Value::Map(vec![])]);
        };
        if new.guifont() != self.cfg.guifont() {
            if let Some(f) = new.guifont() {
                set("guifont", Value::from(f));
            }
        }
        if new.wide != self.cfg.wide {
            set("guifontwide", Value::from(new.wide.clone().unwrap_or_default()));
        }
        if new.linespace != self.cfg.linespace {
            set("linespace", Value::from(new.linespace as i64));
        }
        self.cfg = new;
        if source_vimrc {
            self.rpc.request(
                "nvim_exec_lua",
                vec![Value::from("local f = vim.env.MYVIMRC if f and f ~= '' then vim.cmd.source({ args = { f }, magic = { file = false } }) end"), Value::Array(vec![])],
            );
        }
        if source_vimrc {
            self.source_gvimrc();
        }
        self.refresh_cellwidths();
        self.cfg_warn = warn;
        self.show_config_warnings();
    }

    /// [font] wide_glyphs = double: いまのフォントで全角幅に描かれる文字を測って、nvim に 2 桁と教える。
    /// フォントや設定が変わるたびに呼ぶ (条件が同じなら何もしない)
    fn refresh_cellwidths(&mut self) {
        if !self.attached {
            return;
        }
        // 本文のフォントでは全角幅になる文字を、半角で持っている別のフォントで描く候補:
        // [font] name の残りの候補と、メモ帳の既定のフォント
        let mut alts: Vec<String> = Vec::new();
        if let Some(list) = &self.cfg.font {
            alts.extend(list.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
        }
        alts.push("Consolas".into());
        alts.retain(|a| !a.eq_ignore_ascii_case(&self.renderer.font.name));
        alts.dedup();
        let key = format!("{}:{}:{}:{}:{}", self.renderer.font.name, self.renderer.font.pt, self.cfg.keep_narrow, self.cfg.wide_double, alts.join(","));
        if self.cellw_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.cellw_key = Some(key);
        self.cellw_job = None;
        self.cellw_next += 1;
        let font = FontSpec { name: self.renderer.font.name.clone(), pt: self.renderer.font.pt };
        self.cellw_job = Some((self.cellw_next, measure_wide_glyphs(self.hwnd, self.cellw_next, font, self.renderer.dpi, alts)));
    }

    fn cellw_done(&mut self, id: u64) {
        match self.cellw_job.take() {
            Some((job, rx)) if job == id => {
                if let Ok((ranges, narrow, alts)) = rx.try_recv() {
                    self.renderer.set_narrow(&alts, narrow);
                    // fit のときは桁数を変えない (前に足した分があれば外す)
                    self.send_cellwidths(if self.cfg.wide_double { ranges } else { Vec::new() });
                    unsafe {
                        let _ = InvalidateRect(self.hwnd, None, false);
                    }
                }
            }
            other => self.cellw_job = other, // 古い仕事の知らせ
        }
    }

    fn send_cellwidths(&mut self, ranges: Vec<(u32, u32)>) {
        let list: Vec<Value> = ranges.iter().map(|(a, b)| Value::Array(vec![Value::from(*a), Value::from(*b)])).collect();
        self.rpc.notify("nvim_exec_lua", vec![Value::from(CELLW_LUA), Value::Array(vec![Value::Array(list), Value::from(self.cfg.keep_narrow.as_str())])]);
    }

    /// 情報の一覧を nvim の新しいタブに出す (GUI 側の情報を渡して、残りは nvim 側で集める)
    fn show_info(&mut self) {
        let r = &self.renderer;
        let mut l = vec![
            format!("wingnvim {}", env!("CARGO_PKG_VERSION")),
            format!("exe          = {}", std::env::current_exe().unwrap_or_default().display()),
            format!("設定ファイル = {}", config::path().display()),
            format!("フォント     = {} {}pt (全角: {})", r.font.name, r.font.pt, r.wide_name.as_deref().unwrap_or("同じ")),
            format!("1 桁の大きさ = {:.2} x {:.2} px, DPI {}", r.cell_w, r.cell_h, r.dpi),
            format!("画面         = {} 桁 x {} 行", self.grid_size().0, self.grid_size().1),
            format!("トレイ待機   = {}", if tray::tray_window().is_some() { "動いている" } else { "動いていない" }),
            format!("ログ         = {}", match LOG_TARGET.read().ok().and_then(|t| t.clone()) {
                Some(p) => p.display().to_string(),
                None => "出力していない".into(),
            }),
            String::new(),
            "wingnvim.ini を読んだ結果:".into(),
        ];
        // Some(\n 値,\n) と 3 行に分かれる項目を 1 行にまとめる
        let dump = format!("{:#?}", self.cfg);
        let mut it = dump.lines().peekable();
        while let Some(line) = it.next() {
            if line.trim_end().ends_with("Some(") {
                let v = it.next().unwrap_or("").trim().trim_end_matches(',').to_string();
                it.next();
                l.push(format!("  {line}{v}),"));
            } else {
                l.push(format!("  {line}"));
            }
        }
        let lines: Vec<Value> = l.into_iter().map(Value::from).collect();
        self.rpc.notify("nvim_exec_lua", vec![Value::from(INFO_LUA), Value::Array(vec![Value::Array(lines)])]);
    }

    /// [gvimrc] file の GUI 用の設定を読み込む。nvim は gvimrc を読まないので GUI が読む。
    /// gvim 用のファイルには nvim にない設定 (guioptions など) が混ざるので、エラーの行は飛ばして続ける。
    /// 中で lines / columns を変えられても窓の大きさが正しいので、読んだあとに大きさを送り直す
    fn source_gvimrc(&mut self) {
        let Some(f) = self.cfg.gvimrc.clone() else { return };
        log(&format!("source gvimrc {f}"));
        self.rpc.notify("nvim_exec_lua", vec![Value::from(GVIMRC_LUA), Value::Array(vec![Value::from(f)])]);
        let (c, r) = self.grid_size();
        self.rpc.try_resize(c, r);
    }

    /// nvim が「Press ENTER」などの表示で止まっていたら、それを閉じる。止まっているあいだ nvim は
    /// サイズ変更もタブの切り替えも後回しにするので、画面が古いサイズのまま切れて見え、操作も効かない。
    /// only_stale: グリッドの大きさが窓と食い違っているときだけ閉じる (サイズ変更から呼ぶ)
    fn dismiss_prompt(&mut self, only_stale: bool) {
        match &mut self.prompt_probe {
            Some((_, stale)) => *stale = *stale && only_stale,
            None => self.prompt_probe = Some((self.rpc.request("nvim_get_mode", vec![]), only_stale)),
        }
    }

    /// dismiss_prompt の応答。そのものなら true
    fn on_prompt_response(&mut self, id: u64, res: &Result<Value, Value>) -> bool {
        let Some((pid, only_stale)) = self.prompt_probe else { return false };
        if pid != id {
            return false;
        }
        self.prompt_probe = None;
        let get = |k: &str| -> Option<&Value> {
            res.as_ref().ok()?.as_map()?.iter().find(|(key, _)| key.as_str() == Some(k)).map(|(_, v)| v)
        };
        let blocking = get("blocking").and_then(|v| v.as_bool()).unwrap_or(false);
        let mode = get("mode").and_then(|v| v.as_str()).unwrap_or("");
        let (c, r) = self.grid_size();
        let stale = (self.grid.cols as i64, self.grid.rows as i64) != (c, r);
        if blocking && mode.starts_with('r') && (!only_stale || stale) {
            log(&format!("prompt: dismiss (mode {mode})"));
            // -- More -- は q で抜ける (Enter だと 1 行進むだけ)
            let key = if mode == "rm" { "q" } else { "<CR>" };
            self.rpc.notify("nvim_input", vec![Value::from(key)]);
        }
        true
    }

    /// 見張りの応答。見張りのものなら true
    fn on_probe_response(&mut self, id: u64, res: &Result<Value, Value>) -> bool {
        let Some((pid, sent)) = self.probe else { return false };
        if pid != id {
            return false;
        }
        self.probe = None;
        if let Some(since) = self.unresponsive_since.take() {
            log(&format!("health: nvim responsive again after {} ms", since.elapsed().as_millis()));
        }
        let get = |k: &str| -> Option<&Value> {
            res.as_ref().ok()?.as_map()?.iter().find(|(key, _)| key.as_str() == Some(k)).map(|(_, v)| v)
        };
        let blocking = get("blocking").and_then(|v| v.as_bool()).unwrap_or(false);
        let mode = get("mode").and_then(|v| v.as_str()).unwrap_or("").to_string();
        // input() などの入力待ちは blocking にならない (モードが c や r になる)
        let input_mode = mode.starts_with('c') || mode.starts_with('r');
        let now = if blocking { Some(mode) } else { None };
        if now != self.blocking {
            match &now {
                Some(m) => log(&format!("health: nvim blocked waiting for input (mode {m})")),
                None => log("health: nvim no longer blocked"),
            }
            self.blocking = now;
        }
        // 窓を隠したあとも nvim が答える: 入力を待っているならすぐ窓を戻す。
        // 答えるだけなら終了処理の途中かもしれない (待つあいだも答えるものがある) ので、長く続いたときだけ戻す
        if let Some(h) = self.hide_since {
            let after = sent.saturating_duration_since(h).as_millis();
            if (self.blocking.is_some() || input_mode) && after >= 1000 {
                self.unhide("nvim is waiting for input");
            } else if after >= HIDDEN_ALIVE_MS {
                self.unhide("nvim still alive after qall");
            }
        }
        true
    }

    /// 終了待ちで隠した窓を戻す
    fn unhide(&mut self, why: &str) {
        if self.hide_since.take().is_some() {
            log(&format!("close: show window again ({why})"));
            self.close_wait = None;
            unsafe {
                let _ = PostMessageW(self.hwnd, WM_SHOW_HIDE, WPARAM(1), LPARAM(0));
            }
        }
    }

    /// nvim が止まっていて閉じられないなら、強制的に閉じるか聞く。
    /// by_user: X をもう一度押した (すぐ聞く・何度でも聞く)。false なら見張りから (待ちすぎたら 1 回だけ)
    fn offer_force_close(&mut self, by_user: bool) {
        let Some(since) = self.close_wait else { return };
        // 窓を隠して終了を待っているあいだは聞かない。待ちすぎたら止める (保存の確認は済んでいる)
        if let Some(h) = self.hide_since {
            if h.elapsed().as_millis() >= HIDDEN_KILL_MS {
                log("close: nvim did not exit while hidden");
                self.force_close();
            }
            return;
        }
        if self.dialog_due.is_some() {
            return;
        }
        let waited = since.elapsed().as_millis();
        if !by_user && (self.force_asked || waited < FORCE_ASK_MS) {
            return;
        }
        let reason = if self.unresponsive_since.is_some() {
            "nvim が処理中のまま応答しません。".to_string()
        } else if let Some(m) = &self.blocking {
            format!("nvim が入力を待って止まっています (モード {m})。\n画面下の「Press ENTER」や確認のメッセージに答えると、閉じる処理が続きます。")
        } else if by_user && waited >= 1000 {
            "nvim の応答を待っています。".to_string()
        } else {
            return;
        };
        log(&format!("close: offer force close after {waited} ms ({})", reason.lines().next().unwrap_or("")));
        self.force_asked = true;
        self.queue_dialog(Dialog::ForceClose(reason));
    }

    /// nvim を (子プロセスごと) 止めて閉じる
    fn force_close(&mut self) {
        log("close: force");
        self.rpc.kill_tree();
        if !self.standby {
            self.save_state();
        }
        unsafe {
            PostQuitMessage(0);
        }
    }

    fn queue_dialog(&mut self, d: Dialog) {
        self.dialog_due = Some(d);
        unsafe {
            let _ = PostMessageW(self.hwnd, WM_SHOW_DIALOG, WPARAM(0), LPARAM(0));
        }
    }

    /// 閉じる手順の応答。処理したら true
    fn on_close_response(&mut self, id: u64, res: &Result<Value, Value>) -> bool {
        let Some(c) = &mut self.closing else { return false };
        let Some((rid, phase)) = c.req else { return false };
        if rid != id {
            return false;
        }
        c.req = None;
        self.close_wait = None;
        match phase {
            ClosePhase::List => {
                log("close: got modified list");
                let list: Vec<(i64, String)> = res
                    .as_ref()
                    .ok()
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|e| {
                                let e = e.as_array()?;
                                Some((e.first()?.as_i64()?, e.get(1).and_then(|n| n.as_str()).unwrap_or("").to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                c.list = list;
                self.close_step();
            }
            ClosePhase::Show => {
                let name = c.list[c.idx].1.clone();
                self.queue_dialog(Dialog::Ask(name));
            }
            ClosePhase::Write => {
                let err = match res {
                    Ok(v) => v.as_str().unwrap_or("").to_string(),
                    Err(e) => e.to_string(),
                };
                if err.is_empty() {
                    c.idx += 1;
                    self.close_step();
                } else {
                    self.closing = None;
                    self.close_wait = None;
                    self.queue_dialog(Dialog::Error(format!("保存できませんでした:\n{err}")));
                }
            }
        }
        true
    }

    /// 「保存しますか？」の答え。path は無名バッファに付けた名前
    fn answer_close(&mut self, yes: Option<bool>, path: Option<String>) {
        let Some(c) = &mut self.closing else { return };
        match yes {
            None => {
                self.closing = None;
                self.close_wait = None;
            }
            Some(false) => {
                c.idx += 1;
                self.close_step();
            }
            Some(true) => {
                let b = c.list[c.idx].0;
                let id = self.rpc.request(
                    "nvim_exec_lua",
                    vec![Value::from("return nvimgui_write_buf(...)"), Value::Array(vec![Value::from(b), Value::from(path.unwrap_or_default())])],
                );
                c.req = Some((id, ClosePhase::Write));
                self.close_wait = Some(std::time::Instant::now());
            }
        }
    }

    fn echo_warn(&self, msg: &str) {
        self.rpc.notify(
            "nvim_echo",
            vec![
                Value::Array(vec![Value::Array(vec![Value::from(msg), Value::from("WarningMsg")])]),
                Value::from(true),
                Value::Map(vec![]),
            ],
        );
    }

    /// ドロップされたファイルを、ドロップ位置 (row, col) にあるウィンドウで開く。
    /// 複数なら最初を表示し、残りはバッファリストに追加する。
    /// 場所の指定がない (row が負: ダブルクリックなどで渡された) ときは、それぞれ新しいタブで開く。
    /// フォーカスが戻った: しばらく離れていたなら、ディスクを起こしてから nvim に知らせる
    fn focus_gained(&mut self) {
        if !self.attached {
            return;
        }
        // 前の「起こしてから知らせる」は取り消す
        self.wake_jobs.retain(|_, j| !matches!(j, WakeThen::Focus));
        let away = self.focus_lost.map(|t| t.elapsed().as_millis() >= WAKE_AFTER_MS).unwrap_or(false);
        if away && !self.watch_files.is_empty() {
            self.wake_next += 1;
            self.wake_jobs.insert(self.wake_next, WakeThen::Focus);
            wake_disks(self.hwnd, self.wake_next, self.watch_files.clone());
        } else {
            self.rpc.notify("nvim_ui_set_focus", vec![Value::from(true)]);
        }
    }

    fn focus_lost(&mut self) {
        if !self.attached {
            return;
        }
        // 起こしている最中に離れたら、得た知らせは送らない
        let pending = self.wake_jobs.values().any(|j| matches!(j, WakeThen::Focus));
        self.wake_jobs.retain(|_, j| !matches!(j, WakeThen::Focus));
        if !pending {
            self.focus_lost = Some(std::time::Instant::now());
            self.rpc.notify("nvim_ui_set_focus", vec![Value::from(false)]);
            self.rpc.notify("nvim_exec_lua", vec![Value::from("nvimgui_report_files()"), Value::Array(vec![])]);
        }
    }

    /// ほかから渡されたファイルを開く: ディスクが止まっていても nvim を待たせないよう、先に起こす
    fn open_files_awake(&mut self, files: &[String], row: i64, col: i64) {
        if files.is_empty() {
            return;
        }
        self.wake_next += 1;
        self.wake_jobs.insert(self.wake_next, WakeThen::Open(files.to_vec(), row, col));
        wake_disks(self.hwnd, self.wake_next, files.to_vec());
    }

    fn wake_done(&mut self, id: u64) {
        match self.wake_jobs.remove(&id) {
            Some(WakeThen::Focus) => {
                self.focus_lost = None;
                self.rpc.notify("nvim_ui_set_focus", vec![Value::from(true)]);
            }
            Some(WakeThen::Open(files, row, col)) => self.open_files(&files, row, col),
            None => {}
        }
    }

    fn open_files(&self, files: &[String], row: i64, col: i64) {
        if files.is_empty() {
            return;
        }
        let mut args = vec![Value::from(row), Value::from(col)];
        args.extend(files.iter().map(|f| Value::from(f.as_str())));
        self.rpc.request(
            "nvim_exec_lua",
            vec![Value::from("nvimgui_open_at(...)"), Value::Array(args)],
        );
    }

    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
        }
    }

    /// 今の画面を描く (WM_PAINT と、待機ウィンドウの描画の準備から呼ぶ)
    fn paint_now(&mut self) {
        let t = std::time::Instant::now();
        let hwnd = self.hwnd;
        let (w, h) = self.client;
        let bars = self.bars();
        let tabbar = self.tab_layout();
        let sel = self.sel_range();
        let notice = self.loading.as_ref().map(|l| l.lines()).unwrap_or_default();
        let App { renderer, grid, preedit, .. } = self;
        renderer.paint(hwnd, w, h, grid, preedit, &bars, &tabbar, sel, &notice);
        let ms = t.elapsed().as_millis();
        if ms >= 50 {
            log(&format!("paint took {ms} ms"));
        }
    }

    /// タイトルバーの色をタブバーと同じ色 (背景を前景側へ 10% 寄せた色) に合わせる
    fn apply_caption_colors(&self) {
        let bar = render::blend(self.grid.default_bg, self.grid.default_fg, 0.10);
        // DWM は COLORREF (0x00BBGGRR)、nvim は 0xRRGGBB
        let to_colorref = |c: grid::Rgb| -> u32 { ((c.0 & 0xff) << 16) | (c.0 & 0xff00) | ((c.0 >> 16) & 0xff) };
        let cap = to_colorref(bar);
        let txt = to_colorref(self.grid.default_fg);
        unsafe {
            let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_CAPTION_COLOR, &cap as *const _ as *const _, 4);
            let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_TEXT_COLOR, &txt as *const _ as *const _, 4);
        }
    }

    /// guifont の候補のうち最初に存在するフォントを使う。どれもなければ現在のフォントを維持して nvim 側に警告を出す。
    fn apply_font(&mut self) {
        if let Some(f) = self.grid.guifont.clone() {
            let def = FontSpec { name: DEFAULT_FONT.into(), pt: DEFAULT_PT };
            let specs = FontSpec::parse_list(&f, &def);
            let found = specs.iter().find(|s| self.renderer.font_exists(&s.name)).cloned();
            let spec = match found {
                Some(s) => s,
                None => {
                    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
                    let msg = format!("wingnvim: フォントが見つかりません: {} (現在の {} を維持)", names.join(", "), self.renderer.font.name);
                    self.rpc.notify(
                        "nvim_echo",
                        vec![
                            Value::Array(vec![Value::Array(vec![Value::from(msg), Value::from("WarningMsg")])]),
                            Value::from(true),
                            Value::Map(vec![]),
                        ],
                    );
                    // サイズ指定だけは反映する
                    FontSpec { name: self.renderer.font.name.clone(), pt: specs[0].pt }
                }
            };
            let dpi = unsafe { GetDpiForWindow(self.hwnd) as f32 };
            if spec.name != self.renderer.font.name || spec.pt != self.renderer.font.pt {
                if self.renderer.set_font(spec, dpi).is_ok() {
                    let (c, r) = self.grid_size();
                    self.rpc.try_resize(c, r);
                    self.refresh_cellwidths();
                }
            }
        }
    }

    fn handle_msgs(&mut self) {
        let mut need_paint = false;
        loop {
            let m = match self.rpc.rx.try_recv() {
                Ok(m) => m,
                Err(_) => break,
            };
            match m {
                Msg::Redraw(events) => {
                    log(&format!("redraw {} events", events.len()));
                    let had_font = self.grid.guifont.clone();
                    let had_wide = self.grid.guifontwide.clone();
                    let had_ls = self.grid.linespace;
                    let had_colors = (self.grid.default_bg, self.grid.default_fg);
                    let had_tab_h = self.tab_h();
                    let had_mode = self.grid.mode_name.clone();
                    if self.grid.apply_redraw(&events) {
                        need_paint = true;
                    }
                    if self.cfg.ime_off_in_normal && grid::leaves_input_mode(&had_mode, &self.grid.mode_name) {
                        // nvim は 'iminsert' で Windows の IME を動かさないので、GUI が切る (gvim と同じ動き)
                        self.ime_close();
                    }
                    if self.attached && self.tab_h() != had_tab_h {
                        // 段数が変わったのでグリッドの行数を取り直す
                        let (c, r) = self.grid_size();
                        self.rpc.try_resize(c, r);
                    }
                    if (self.grid.default_bg, self.grid.default_fg) != had_colors {
                        self.apply_caption_colors();
                    }
                    if self.grid.guifont != had_font {
                        self.apply_font();
                    }
                    if self.grid.guifontwide != had_wide {
                        let w = if self.grid.guifontwide.is_empty() { None } else { pick_font(&self.renderer, &self.grid.guifontwide) };
                        self.renderer.set_wide_font(w);
                        need_paint = true;
                    }
                    if self.grid.linespace != had_ls && self.renderer.set_linespace(self.grid.linespace.clamp(0, 100) as f32).is_ok() {
                        let (c, r) = self.grid_size();
                        self.rpc.try_resize(c, r);
                        need_paint = true;
                    }
                    if let Some(t) = self.grid.title.take() {
                        let wt: Vec<u16> = t.encode_utf16().chain(std::iter::once(0)).collect();
                        unsafe {
                            let _ = SetWindowTextW(self.hwnd, PCWSTR(wt.as_ptr()));
                        }
                    }
                }
                Msg::Notify(name, args) => {
                    log(&format!("notify {name} {args:?}"));
                    if name == "nvimgui_info" {
                        self.show_info();
                    }
                    if name == "nvimgui_files" {
                        if let Some(Value::Array(list)) = args.first() {
                            self.watch_files = list.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect();
                        }
                    }
                    if name == "nvimgui_wins" {
                        if let Some(Value::Array(list)) = args.first() {
                            self.wins = list
                                .iter()
                                .filter_map(|v| match v {
                                    Value::Array(a) if a.len() >= 7 => Some(WinInfo {
                                        id: a[0].as_i64().unwrap_or(0),
                                        row: a[1].as_i64().unwrap_or(0),
                                        col: a[2].as_i64().unwrap_or(0),
                                        width: a[3].as_i64().unwrap_or(0),
                                        height: a[4].as_i64().unwrap_or(0),
                                        topline: a[5].as_i64().unwrap_or(1),
                                        total: a[6].as_i64().unwrap_or(1),
                                        status: a.get(7).and_then(|v| v.as_i64()).unwrap_or(1) != 0,
                                    }),
                                    _ => None,
                                })
                                .collect();
                            need_paint = true;
                        }
                    }
                }
                Msg::Response(id, _res) => {
                    if self.on_probe_response(id, &_res) || self.on_prompt_response(id, &_res) {
                        continue;
                    }
                    if let Err(e) = &_res { log(&format!("response {id} error {e}")); }
                    if self.loading.as_ref().is_some_and(|l| l.id == id) {
                        log("nvim ready");
                        self.loading = None;
                        if self.standby {
                            // 最初の描画は遅い (Direct2D・フォントの準備で 100 ms 以上かかることがある)。
                            // 隠れているうちに一度描いておき、表示したときにすぐ文字が出るようにする
                            let t = std::time::Instant::now();
                            self.paint_now();
                            log(&format!("standby: first paint done in {} ms", t.elapsed().as_millis()));
                        }
                        if logging() {
                            // ログを取っているときは、ふだんから nvim が応答しているか見張る (止まった時刻と長さを残す)
                            unsafe {
                                SetTimer(self.hwnd, HEALTH_TIMER, 1000, None);
                            }
                        }
                        need_paint = true;
                        if self.standby {
                            let rid = self.rpc.request("nvim_exec_lua", vec![Value::from(standby::SOURCED_SCRIPTS_LUA), Value::Array(vec![])]);
                            self.watch_req = Some(rid);
                        }
                    }
                    if self.watch_req == Some(id) {
                        self.watch_req = None;
                        if let (Ok(v), true) = (&_res, self.standby) {
                            self.start_watch(v);
                        }
                    }
                    if self.on_close_response(id, &_res) {
                        continue;
                    }
                    if matches!(self.tab_drop_pending, Some((pid, _, _, _)) if pid == id) {
                        let (_, _, target, tmp) = self.tab_drop_pending.take().unwrap();
                        if let Ok(v) = &_res {
                            self.finish_tab_drop(target, tmp, v);
                        }
                    }
                    if self.drag_pending == Some(id) {
                        self.drag_pending = None;
                        if let (Some(t), Some((id, _))) = (self.drag_want.take(), self.drag) {
                            self.request_topline(id, t);
                        }
                    }
                }
                Msg::Exit => unsafe {
                    log("nvim exited");
                    // 起動直後に終了した (attach 前) か、標準エラーに何か出ていれば理由を見せる
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let err = self.rpc.stderr.lock().map(|e| e.trim().to_string()).unwrap_or_default();
                    // 通常終了 (:q) で警告が出ていても邪魔なので、起動から 5 秒以内に終わった場合だけ見せる
                    let early = START.get().map(|t| t.elapsed().as_secs() < 5).unwrap_or(false);
                    // 待機ウィンドウ (見えていない) では出さない (ログにだけ残す)。トレイが作り直しを判断する
                    if self.standby && !err.is_empty() {
                        log(&format!("standby nvim stderr: {err}"));
                    }
                    if !self.standby && (!self.attached || (early && !err.is_empty())) {
                        let msg = if err.is_empty() { "nvim が起動直後に終了しました".to_string() } else { format!("nvim が終了しました:

{err}") };
                        log(&format!("exit error: {msg}"));
                        // ここは App を借用中。モーダルの間に届くメッセージで二重借用にならないよう、借用の外で出してから終わる
                        self.save_state();
                        self.queue_dialog(Dialog::Fatal(msg));
                        continue;
                    }
                    if !self.standby {
                        self.save_state();
                    }
                    PostQuitMessage(0);
                },
            }
        }
        if need_paint {
            self.redraw();
        }
    }

    fn save_state(&self) {
        // 終了待ちで隠したあとは、隠す前に保存したものを残す
        if self.hide_since.is_some() {
            return;
        }
        unsafe {
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(self.hwnd, &mut wp).is_ok() {
                let r = wp.rcNormalPosition;
                let st = WinState {
                    x: r.left,
                    y: r.top,
                    w: r.right - r.left,
                    h: r.bottom - r.top,
                    maximized: wp.showCmd == SW_SHOWMAXIMIZED.0 as u32,
                };
                if let Ok(s) = serde_json::to_string(&st) {
                    let _ = std::fs::write(state_path(), s);
                }
            }
        }
    }

    fn mods() -> String {
        unsafe {
            let mut m = String::new();
            if GetKeyState(VK_SHIFT.0 as i32) < 0 {
                m.push('S');
            }
            if GetKeyState(VK_CONTROL.0 as i32) < 0 {
                m.push('C');
            }
            if GetKeyState(VK_MENU.0 as i32) < 0 {
                m.push('A');
            }
            m
        }
    }

    /// 特殊キーと修飾付きキーを WM_KEYDOWN で送る。処理したら true。
    /// lparam: WM_KEYDOWN の lparam (スキャンコードと拡張キーの印を使う)
    fn key_down(&mut self, vk: u32, lparam: isize) -> bool {
        let m = unsafe {
            keys::Mods {
                ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
                alt: GetKeyState(VK_MENU.0 as i32) < 0,
                shift: GetKeyState(VK_SHIFT.0 as i32) < 0,
            }
        };
        // [keyboard] layout = us: 文字キーは物理位置を US 配列として読む。IME が処理中のキー (VK_PROCESSKEY) と
        // 拡張キー (矢印・テンキーの / など) は除く
        let scan = ((lparam >> 16) & 0xff) as u16;
        let extended = (lparam >> 24) & 1 == 1;
        let us = (self.cfg.us_keyboard && !extended && vk != VK_PROCESSKEY.0 as u32).then(|| keys::translate_us(vk as u16, scan, m)).flatten();
        let action = us.unwrap_or_else(|| keys::translate(vk as u16, m, unsafe { key_chars(vk, m.shift) }));
        match action {
            keys::KeyAction::Input(s) => {
                self.rpc.input(&s);
                true
            }
            keys::KeyAction::RawKey(s) => {
                self.rpc.notify("nvim_exec_lua", vec![Value::from("nvimgui_rawkey(...)"), Value::Array(vec![Value::from(s)])]);
                true
            }
            keys::KeyAction::Pass => false,
        }
    }

    fn send_text(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.rpc.input(&keys::escape_text(s));
    }

    fn ime_update_position(&self) {
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if himc.0.is_null() {
                return;
            }
            let (x, y) = self.cursor_px();
            let cf = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT { x, y },
                rcArea: RECT::default(),
            };
            let _ = ImmSetCompositionWindow(himc, &cf);
            let cand = CANDIDATEFORM {
                dwIndex: 0,
                dwStyle: CFS_CANDIDATEPOS,
                ptCurrentPos: POINT { x, y: y + self.renderer.cell_h as i32 },
                rcArea: RECT::default(),
            };
            let _ = ImmSetCandidateWindow(himc, &cand);
            let _ = ImmReleaseContext(self.hwnd, himc);
        }
    }

    /// IME を切る (開いていれば)。打ちかけの文字があれば捨てる
    fn ime_close(&self) {
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if himc.0.is_null() {
                return;
            }
            if ImmGetOpenStatus(himc).as_bool() {
                log("ime: close (left input mode)");
                let _ = ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                let _ = ImmSetOpenStatus(himc, false);
            }
            let _ = ImmReleaseContext(self.hwnd, himc);
        }
    }

    fn ime_string(&self, kind: IME_COMPOSITION_STRING) -> Option<String> {
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if himc.0.is_null() {
                return None;
            }
            let n = ImmGetCompositionStringW(himc, kind, None, 0);
            let s = if n > 0 {
                let mut buf = vec![0u16; (n as usize) / 2];
                ImmGetCompositionStringW(himc, kind, Some(buf.as_mut_ptr() as *mut _), n as u32);
                Some(String::from_utf16_lossy(&buf))
            } else {
                Some(String::new())
            };
            let _ = ImmReleaseContext(self.hwnd, himc);
            s
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_RPC => {
            with_app(|a| a.handle_msgs());
            LRESULT(0)
        }
        tray::WM_RELOAD_CONFIG => {
            with_app(|a| {
                if a.attached && !a.standby {
                    // wparam 1: wingnvim.ini だけ (記録の切り替えなど。nvim の設定は読み直さない)
                    a.reload_config(wparam.0 == 0);
                }
            });
            LRESULT(0)
        }
        WM_SHOW_HIDE => {
            if wparam.0 == 0 {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_WAKE_DONE => {
            with_app(|a| a.wake_done(wparam.0 as u64));
            LRESULT(0)
        }
        WM_CELLW_DONE => {
            with_app(|a| a.cellw_done(wparam.0 as u64));
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            with_app(|a| a.paint_now());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZING => {
            // ドラッグでのリサイズ中: クライアント幅が「セル幅の倍数 + スクロールバー幅」、
            // 高さが「タブバー + セル高の倍数」になるよう枠を吸着させる (端数の空きを作らない)
            let edge = wparam.0 as u32;
            let rect = &mut *(lparam.0 as *mut RECT);
            with_app(|a| {
                let cw = a.renderer.cell_w.max(1.0);
                let ch = a.renderer.cell_h.max(1.0);
                // 枠と タイトルバーの分 = 窓の外寸 - クライアント
                let mut wr = RECT::default();
                let mut cr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let _ = GetClientRect(hwnd, &mut cr);
                let extra_w = (wr.right - wr.left) - (cr.right - cr.left);
                let extra_h = (wr.bottom - wr.top) - (cr.bottom - cr.top);
                let client_w = (rect.right - rect.left) - extra_w;
                let client_h = (rect.bottom - rect.top) - extra_h;
                let (sw, sh) = geom::snap_client(client_w, client_h, cw, ch, a.tab_h());
                let snap_w = sw + extra_w;
                let snap_h = sh + extra_h;
                match edge {
                    WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT => rect.left = rect.right - snap_w,
                    WMSZ_RIGHT | WMSZ_TOPRIGHT | WMSZ_BOTTOMRIGHT => rect.right = rect.left + snap_w,
                    _ => {}
                }
                match edge {
                    WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT => rect.top = rect.bottom - snap_h,
                    WMSZ_BOTTOM | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT => rect.bottom = rect.top + snap_h,
                    _ => {}
                }
            });
            LRESULT(1)
        }
        WM_SIZE => {
            let w = (lparam.0 & 0xffff) as u32;
            let h = ((lparam.0 >> 16) & 0xffff) as u32;
            with_app(|a| {
                a.client = (w, h);
                if a.attached {
                    let (c, r) = a.grid_size();
                    a.rpc.try_resize(c, r);
                    if w > 0 && h > 0 {
                        a.dismiss_prompt(true);
                    }
                }
                a.redraw();
            });
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let rc = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
            with_app(|a| {
                let dpi = (wparam.0 & 0xffff) as f32;
                let f = FontSpec { name: a.renderer.font.name.clone(), pt: a.renderer.font.pt };
                let _ = a.renderer.set_font(f, dpi);
                let (c, r) = a.grid_size();
                a.rpc.try_resize(c, r);
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let copied = with_app(|a| {
                let vk = VIRTUAL_KEY(wparam.0 as u16);
                let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                if a.sel.is_some() && ctrl && vk == VIRTUAL_KEY(b'C' as u16) {
                    let text = a.sel_text();
                    a.set_clipboard(&text);
                    return true;
                }
                if a.sel.is_some() && !matches!(vk, VK_SHIFT | VK_CONTROL | VK_MENU) {
                    a.sel = None;
                    a.redraw();
                }
                false
            })
            .unwrap_or(false);
            if copied {
                return LRESULT(0);
            }
            let handled = with_app(|a| a.key_down(wparam.0 as u32, lparam.0)).unwrap_or(false);
            if handled {
                // 送り済みのキー (テンキーの <k1> や <C-Space> など) について TranslateMessage が
                // 積んだ WM_CHAR / WM_SYSCHAR を捨てる。残すと「1」も届いて二重入力になる
                let mut m = MSG::default();
                let _ = PeekMessageW(&mut m, hwnd, WM_CHAR, WM_CHAR, PM_REMOVE);
                let _ = PeekMessageW(&mut m, hwnd, WM_SYSCHAR, WM_SYSCHAR, PM_REMOVE);
                LRESULT(0)
            } else if msg == WM_SYSKEYDOWN {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            } else {
                LRESULT(0)
            }
        }
        WM_CHAR => {
            let c = wparam.0 as u32;
            let scancode = (lparam.0 >> 16) & 0xff;
            with_app(|a| {
                if c < 0x20 || c == 0x7f {
                    // 注入された文字 (VK_PACKET、スキャンコード 0) の改行は VK_RETURN を伴わないので <CR> として送る
                    if scancode == 0 && (c == 0x0d || c == 0x0a) {
                        a.rpc.input("<CR>");
                    }
                    return;
                }
                // サロゲートペア結合
                thread_local!(static HIGH: RefCell<Option<u16>> = RefCell::new(None));
                let s = HIGH.with(|h| {
                    let mut h = h.borrow_mut();
                    if (0xd800..0xdc00).contains(&c) {
                        *h = Some(c as u16);
                        None
                    } else if (0xdc00..0xe000).contains(&c) {
                        let hi = h.take();
                        hi.map(|hi| String::from_utf16_lossy(&[hi, c as u16]))
                    } else {
                        char::from_u32(c).map(|ch| ch.to_string())
                    }
                });
                if let Some(s) = s {
                    a.send_text(&s);
                }
            });
            LRESULT(0)
        }
        WM_SYSCHAR => LRESULT(0),
        WM_IME_SETCONTEXT => {
            // IME 自前の未確定ウィンドウは出さない (インライン描画するため)
            let lp = LPARAM(lparam.0 & !(ISC_SHOWUICOMPOSITIONWINDOW as isize));
            DefWindowProcW(hwnd, msg, wparam, lp)
        }
        WM_IME_STARTCOMPOSITION => {
            with_app(|a| {
                a.composing = true;
                a.preedit.clear();
                a.ime_update_position();
            });
            LRESULT(0)
        }
        WM_IME_COMPOSITION => {
            with_app(|a| {
                let flags = lparam.0 as u32;
                if flags & GCS_RESULTSTR.0 != 0 {
                    if let Some(s) = a.ime_string(GCS_RESULTSTR) {
                        a.send_text(&s);
                    }
                    a.preedit.clear();
                }
                if flags & GCS_COMPSTR.0 != 0 {
                    if let Some(s) = a.ime_string(GCS_COMPSTR) {
                        a.preedit = s;
                    }
                }
                a.ime_update_position();
                a.redraw();
            });
            LRESULT(0)
        }
        WM_IME_ENDCOMPOSITION => {
            with_app(|a| {
                a.composing = false;
                a.preedit.clear();
                a.redraw();
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let _ = SetFocus(hwnd);
            with_app(|a| {
                if a.tabbar_click(x, y, msg) {
                    return;
                }
                if msg == WM_LBUTTONDOWN {
                    if let Some(bar) = a.bar_at(x, y) {
                        let yf = y as f32 - bar.y;
                        let on_thumb = yf >= bar.thumb_y && yf < bar.thumb_y + bar.thumb_h;
                        if bar.sep {
                            // 区切り列: つまみの外・スクロール不要なら幅変更。
                            // つまみの上なら、最初に動いた向きで 横 = 幅変更 / 縦 = スクロール を決める
                            let id = a.wins[bar.win].id;
                            let cell = a.sep_cell(&bar, y);
                            if App::sep_resizable_at(&bar, y) {
                                a.begin_sep_resize(id, cell);
                            } else {
                                a.sep_press = Some((id, yf - bar.thumb_y, POINT { x, y }, cell));
                                SetCapture(hwnd);
                                a.redraw();
                            }
                            return;
                        }
                        {
                            let id = a.wins[bar.win].id;
                            if on_thumb {
                                a.drag = Some((id, yf - bar.thumb_y));
                            } else {
                                a.drag = Some((id, bar.thumb_h / 2.0));
                                let t = a.topline_from_thumb_y(&bar, yf - bar.thumb_h / 2.0);
                                a.request_topline(id, t);
                            }
                            SetCapture(hwnd);
                            a.redraw();
                            return;
                        }
                    } else if a.in_margin(x) {
                        return;
                    }
                }
                // 前回の選択は次のクリックで消す
                if a.sel.is_some() {
                    a.sel = None;
                    a.redraw();
                }
                // コマンドラインモード中、または Shift 付きの左ドラッグは画面の文字選択 (nvim には送らない)
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                let cell = a.cell_at(x, y);
                let on_msg_row = cell.0 >= a.grid.rows as i64 - 1;
                if msg == WM_LBUTTONDOWN && (a.in_cmdline_mode() || shift || on_msg_row) {
                    a.sel = Some((cell, cell, true));
                    SetCapture(hwnd);
                    a.redraw();
                    return;
                }
                let button = match msg {
                    WM_LBUTTONDOWN => "left",
                    WM_RBUTTONDOWN => "right",
                    _ => "middle",
                };
                let (row, col) = a.cell_at(x, y);
                a.mouse_down = Some(button);
                a.last_mouse_cell = (row, col);
                SetCapture(hwnd);
                a.rpc.input_mouse(button, "press", &App::mods(), row, col);
            });
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            with_app(|a| {
                if let Some((idx, _, moved)) = a.tab_drag.take() {
                    a.tab_drag_at = None;
                    let _ = ReleaseCapture();
                    if moved && msg == WM_LBUTTONUP {
                        let mut spt = POINT { x, y };
                        let _ = ClientToScreen(hwnd, &mut spt);
                        let tb = a.tab_layout();
                        let on_own_bar = x >= 0 && x < a.client.0 as i32 && y >= 0 && (y as f32) < tb.h;
                        if on_own_bar {
                            // 自分のタブバーの上: 並べ替え
                            a.reorder_tab(idx, x, y);
                        } else {
                            let target = match tabbar_window_at(hwnd, spt) {
                                Some(h) => TabDrop::Window(h.0 as isize),
                                None => TabDrop::New(spt.x - 40, spt.y - 10),
                            };
                            a.begin_tab_drop(idx, target);
                        }
                    }
                    a.redraw();
                    return;
                }
                if let Some((s0, _, true)) = a.sel {
                    let _ = ReleaseCapture();
                    let end = a.cell_at(x, y);
                    a.sel = Some((s0, end, false));
                    let text = a.sel_text();
                    if text.is_empty() {
                        a.sel = None;
                    } else {
                        a.set_clipboard(&text);
                    }
                    a.redraw();
                    return;
                }
                if a.sep_press.take().is_some() {
                    let _ = ReleaseCapture();
                    a.redraw();
                    return;
                }
                if a.drag.is_some() {
                    a.drag = None;
                    let _ = ReleaseCapture();
                    a.redraw();
                    return;
                }
                if a.sep_resize.take().is_some() {
                    a.redraw();
                }
                if let Some(b) = a.mouse_down.take() {
                    let _ = ReleaseCapture();
                    let (row, col) = a.cell_at(x, y);
                    a.rpc.input_mouse(b, "release", &App::mods(), row, col);
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            with_app(|a| {
                if let Some((s0, _, true)) = a.sel {
                    let end = a.cell_at(x, y);
                    if a.sel.map(|(_, e, _)| e) != Some(end) {
                        a.sel = Some((s0, end, true));
                        a.redraw();
                    }
                    return;
                }
                if let Some((idx, start, moved)) = a.tab_drag {
                    if !moved && ((x - start.x).abs() > TAB_DRAG_THRESHOLD || (y - start.y).abs() > TAB_DRAG_THRESHOLD) {
                        a.tab_drag = Some((idx, start, true));
                        if let Ok(hc) = LoadCursorW(None, IDC_SIZEALL) { SetCursor(hc); }
                    }
                    if a.tab_drag.is_some_and(|d| d.2) {
                        // 挿入位置の目印が変わったら描き直す
                        let before = a.tab_layout().drop_mark;
                        a.tab_drag_at = Some(POINT { x, y });
                        if a.tab_layout().drop_mark != before {
                            a.redraw();
                        }
                    }
                    return;
                }
                if let Some((id, off, start, cell)) = a.sep_press {
                    let (dx, dy) = ((x - start.x).abs(), (y - start.y).abs());
                    if dx > TAB_DRAG_THRESHOLD && dx >= dy {
                        a.sep_press = None;
                        a.begin_sep_resize(id, cell);
                        // 続きは下の mouse_down のドラッグとして送る
                    } else if dy > TAB_DRAG_THRESHOLD {
                        a.sep_press = None;
                        a.drag = Some((id, off));
                        a.redraw();
                    } else {
                        return;
                    }
                }
                if let Some((id, off)) = a.drag {
                    if let Some(bar) = a.bar_of_win(id) {
                        let t = a.topline_from_thumb_y(&bar, y as f32 - bar.y - off);
                        a.request_topline(id, t);
                    }
                    return;
                }
                // タブバー上のホバー
                let (hover_tab, hover_close) = match tabs::hit(&a.tab_hit_layout(), x as f32, y as f32) {
                    tabs::Hit::Tab(i) => (Some(i), false),
                    tabs::Hit::Close(i) => (Some(i), true),
                    tabs::Hit::Plus => (Some(usize::MAX), false),
                    _ => (None, false),
                };
                let hover_b = if a.mouse_down.is_some() { None } else { a.bar_at(x, y) };
                let hover = hover_b.map(|b| a.wins[b.win].id);
                let hover_sep = hover_b.is_some_and(|b| App::sep_resizable_at(&b, y));
                if hover != a.hover_bar || hover_sep != a.hover_sep || hover_tab != a.hover_tab || hover_close != a.hover_close {
                    a.hover_bar = hover;
                    a.hover_sep = hover_sep;
                    a.hover_tab = hover_tab;
                    a.hover_close = hover_close;
                    // タブに乗って少し止まったらフルパスをポップアップする
                    a.tip_shown = false;
                    let _ = KillTimer(hwnd, TIP_TIMER);
                    if matches!(hover_tab, Some(i) if i != usize::MAX) {
                        SetTimer(hwnd, TIP_TIMER, 500, None);
                    }
                    a.redraw();
                    if hover.is_some() || hover_tab.is_some() {
                        let tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        let _ = TrackMouseEvent(&mut { tme });
                    }
                }
                if let Some(b) = a.mouse_down {
                    let (row, col) = a.cell_at(x, y);
                    if (row, col) != a.last_mouse_cell {
                        a.last_mouse_cell = (row, col);
                        a.rpc.input_mouse(b, "drag", &App::mods(), row, col);
                    }
                } else if a.attached && (y as f32) >= a.tab_h() {
                    // ポップアップメニューの上を動いたら nvim に知らせ、マウスの下の項目を選ばせる
                    let (row, col) = a.cell_at(x, y);
                    if (row, col) != a.last_mouse_cell {
                        a.last_mouse_cell = (row, col);
                        if a.grid.is_pmenu(row, col) {
                            a.rpc.input_mouse("move", "", &App::mods(), row, col);
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_app(|a| {
                if a.hover_bar.is_some() || a.hover_tab.is_some() {
                    a.hover_bar = None;
                    a.hover_sep = false;
                    a.hover_tab = None;
                    a.tip_shown = false;
                    let _ = KillTimer(hwnd, TIP_TIMER);
                    a.hover_close = false;
                    a.redraw();
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
            let mut pt = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            with_app(|a| {
                if (pt.y as f32) < a.tab_h() {
                    return;
                }
                let (row, col) = a.cell_at(pt.x, pt.y);
                let dir = if msg == WM_MOUSEWHEEL {
                    if delta > 0 { "up" } else { "down" }
                } else if delta > 0 {
                    "right"
                } else {
                    "left"
                };
                let n = (delta.abs() / 120).max(1);
                for _ in 0..n {
                    a.rpc.input_mouse("wheel", dir, &App::mods(), row, col);
                }
            });
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == HEALTH_TIMER {
                with_app(|a| a.health_tick());
                return LRESULT(0);
            }
            if wparam.0 == WATCH_TIMER {
                let changed = with_app(|a| {
                    if !a.standby {
                        a.watch = None;
                    }
                    a.watch.as_ref().and_then(|w| w.changed()).map(|p| p.display().to_string())
                })
                .flatten();
                if with_app(|a| a.watch.is_none()).unwrap_or(true) {
                    let _ = KillTimer(hwnd, WATCH_TIMER);
                }
                if let Some(p) = changed {
                    // 目印を外してから知らせる (トレイはすぐ次を作り、このウィンドウはもう選ばない)
                    log(&format!("standby stale: {p}"));
                    let _ = KillTimer(hwnd, WATCH_TIMER);
                    with_app(|a| a.watch = None);
                    let _ = RemovePropW(hwnd, tray::STANDBY_PROP);
                    if let Some(t) = tray::tray_window() {
                        let _ = PostMessageW(t, tray::WM_STANDBY_STALE, WPARAM(0), LPARAM(0));
                    }
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                return LRESULT(0);
            }
            if wparam.0 == TIP_TIMER {
                let _ = KillTimer(hwnd, TIP_TIMER);
                with_app(|a| {
                    if matches!(a.hover_tab, Some(i) if i != usize::MAX) {
                        a.tip_shown = true;
                        a.redraw();
                    }
                });
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hit = (lparam.0 & 0xffff) as u32;
            if hit == HTCLIENT as u32 {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let dragging = with_app(|a| matches!(a.tab_drag, Some((_, _, true)))).unwrap_or(false);
                let cur = with_app(|a| {
                    if let Some(b) = a.bar_at(pt.x, pt.y).filter(|b| b.sep) {
                        // 区切り列: 幅変更できる所は ↔、つまみ (横 = 幅変更 / 縦 = スクロール) は ✥
                        if App::sep_resizable_at(&b, pt.y) { IDC_SIZEWE } else { IDC_SIZEALL }
                    } else if a.on_hsep(pt.x, pt.y) {
                        IDC_SIZENS
                    } else if (pt.y as f32) < a.tab_h()
                        || a.in_margin(pt.x)
                        || a.bar_at(pt.x, pt.y).is_some()
                        || { let (r, c) = a.cell_at(pt.x, pt.y); a.grid.is_pmenu(r, c) }
                    {
                        IDC_ARROW
                    } else {
                        IDC_IBEAM
                    }
                })
                .unwrap_or(IDC_ARROW);
                let cur = if dragging { IDC_SIZEALL } else { cur };
                if let Ok(hc) = LoadCursorW(None, cur) { SetCursor(hc); }
                LRESULT(1)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_SETFOCUS => {
            log("focus gained");
            with_app(|a| a.focus_gained());
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            log("focus lost");
            with_app(|a| a.focus_lost());
            LRESULT(0)
        }
        WM_COPYDATA => {
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            if !matches!(cds.dwData, COPYDATA_OPEN_FILES | COPYDATA_OPEN_TAB | COPYDATA_OPEN_TEXT | COPYDATA_ACTIVATE) || cds.lpData.is_null() {
                return LRESULT(0);
            }
            let words = std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2);
            let payload = String::from_utf16_lossy(words);
            // 待機ウィンドウは ACTIVATE だけ、表示中のウィンドウは ACTIVATE 以外だけ受け付ける
            let standby = with_app(|a| a.standby).unwrap_or(false);
            if standby != (cds.dwData == COPYDATA_ACTIVATE) {
                return LRESULT(0);
            }
            if cds.dwData == COPYDATA_ACTIVATE {
                activate_standby(hwnd, standby::decode(&payload));
                return LRESULT(1);
            }
            if cds.dwData == COPYDATA_OPEN_TEXT {
                log("copydata text");
                let (name, undo, text) = parse_text_payload(&payload);
                with_app(|a| a.receive_text(text, true, name, undo));
                let _ = SetForegroundWindow(hwnd);
                return LRESULT(1);
            }
            let files: Vec<String> = payload.split('\n').filter(|f| !f.is_empty()).map(|f| f.to_string()).collect();
            log(&format!("copydata {} {files:?}", cds.dwData));
            if cds.dwData == COPYDATA_OPEN_TAB {
                with_app(|a| {
                    a.rpc.notify("nvim_exec_lua", vec![Value::from("nvimgui_receive_tab(...)"), Value::Array(files.iter().map(|f| Value::from(f.as_str())).collect())]);
                });
                let _ = SetForegroundWindow(hwnd);
            } else {
                with_app(|a| a.open_files_awake(&files, -1, -1));
            }
            LRESULT(1)
        }
        WM_HIT_TABBAR => {
            let mut pt = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
            let _ = ScreenToClient(hwnd, &mut pt);
            let on = with_app(|a| pt.x >= 0 && pt.x < a.client.0 as i32 && pt.y >= 0 && (pt.y as f32) < a.tab_h()).unwrap_or(false);
            LRESULT(if on { 1 } else { 0 })
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let n = DragQueryFileW(hdrop, 0xffff_ffff, None);
            let mut files = Vec::new();
            for i in 0..n {
                let len = DragQueryFileW(hdrop, i, None);
                let mut buf = vec![0u16; len as usize + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                buf.truncate(len as usize);
                files.push(String::from_utf16_lossy(&buf));
            }
            let mut pt = POINT::default();
            let _ = DragQueryPoint(hdrop, &mut pt);
            DragFinish(hdrop);
            log(&format!("dropfiles {files:?} at {},{}", pt.x, pt.y));
            let _ = SetForegroundWindow(hwnd);
            with_app(|a| {
                let (row, col) = a.cell_at(pt.x, pt.y);
                a.open_files_awake(&files, row, col);
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            with_app(|a| {
                if !a.standby {
                    a.save_state();
                }
                a.begin_close();
            });
            LRESULT(0)
        }
        WM_SHOW_DIALOG => {
            // モーダル中もメッセージループは回る (再描画や RPC が届く) ので、App の借用は外して出す
            let due = with_app(|a| a.dialog_due.take()).flatten();
            match due {
                Some(Dialog::Ask(name)) => {
                    let shown = if name.is_empty() { "[無題]".to_string() } else { name.clone() };
                    let text = format!("{shown}\n\nへの変更を保存しますか？");
                    let wtext: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                    let r = MessageBoxW(hwnd, PCWSTR(wtext.as_ptr()), w!("wingnvim"), MB_YESNOCANCEL | MB_ICONQUESTION);
                    let (yes, path) = if r == IDYES {
                        if name.is_empty() {
                            match save_file_dialog(hwnd) {
                                Some(p) => (Some(true), Some(p)),
                                None => (None, None),
                            }
                        } else {
                            (Some(true), None)
                        }
                    } else if r == IDNO {
                        (Some(false), None)
                    } else {
                        (None, None)
                    };
                    with_app(|a| a.answer_close(yes, path));
                }
                Some(Dialog::Error(msg)) => {
                    let wtext: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                    MessageBoxW(hwnd, PCWSTR(wtext.as_ptr()), w!("wingnvim"), MB_ICONERROR);
                }
                Some(Dialog::Warn(msg)) => {
                    let wtext: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                    MessageBoxW(hwnd, PCWSTR(wtext.as_ptr()), w!("wingnvim"), MB_ICONWARNING);
                }
                Some(Dialog::ForceClose(reason)) => {
                    let text = format!(
                        "{reason}\n\n強制的に閉じますか？\n保存していない変更は失われます (スワップファイルが残るので、次に開いたときに復元できます)。\n\n「いいえ」でそのまま待ちます。"
                    );
                    let wtext: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
                    let r = MessageBoxW(hwnd, PCWSTR(wtext.as_ptr()), w!("wingnvim"), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2);
                    log(&format!("close: force close answered {}", if r == IDYES { "yes" } else { "no" }));
                    if r == IDYES {
                        with_app(|a| a.force_close());
                    }
                }
                Some(Dialog::Fatal(msg)) => {
                    let wtext: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
                    MessageBoxW(hwnd, PCWSTR(wtext.as_ptr()), w!("wingnvim"), MB_ICONERROR);
                    PostQuitMessage(0);
                }
                None => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 記録の出力先。環境変数 NVIMGUI_LOG があればそれ (テスト・調査用で、設定より優先)、
/// なければ設定ファイルの [log] (enabled のときだけ)
static LOG_TARGET: std::sync::RwLock<Option<std::path::PathBuf>> = std::sync::RwLock::new(None);

pub fn log_env() -> Option<std::path::PathBuf> {
    std::env::var_os("NVIMGUI_LOG").filter(|p| !p.is_empty()).map(Into::into)
}

/// 設定を読むたびに呼ぶ (config::load から)
pub fn set_log_target(cfg: &config::Config) {
    let t = log_env().or_else(|| cfg.log.then(|| cfg.log_file_path()));
    if let Ok(mut g) = LOG_TARGET.write() {
        *g = t;
    }
}

/// 記録を取っているか
pub fn logging() -> bool {
    LOG_TARGET.read().map(|t| t.is_some()).unwrap_or(false)
}

/// 設定 (または環境変数 NVIMGUI_LOG) で指定したファイルにデバッグログを追記する。
pub fn log(s: &str) {
    let target = LOG_TARGET.read().ok().and_then(|t| t.clone());
    if let Some(p) = target {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let ms = START.get().map(|t| t.elapsed().as_millis()).unwrap_or(0);
            let _ = writeln!(f, "{ms:>6} {s}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    // ===== タブを移すときに送る中身 =====

    #[test]
    fn text_payload_round_trip() {
        // 中身の改行やパスの記号はそのまま (名前と undo のファイルは改行を含まない)
        for (name, undo, text) in [
            ("", r"C:\t\a.txt.undo", "line1\n\nline3\n"),
            (r"C:\x y\100% #a.txt", r"C:\t\b.txt.undo", ""),
            (r"\\wsl.localhost\U\日本語.txt", "", "a\r\nb\n\n"),
        ] {
            assert_eq!(parse_text_payload(&text_payload(name, undo, text)), (name, undo, text));
        }
    }

    // ===== GUI 独自の引数 (--new-window / --pos / --text-file) =====

    #[test]
    fn gui_args_are_removed_and_rest_goes_to_nvim() {
        let (rest, new_window, pos, text) = split_gui_args(v(&["--new-window", "--pos=10,-20", r"--text-file=C:\tmp\t.txt", "-O", "a.txt"]));
        assert_eq!(rest, v(&["-O", "a.txt"]));
        assert!(new_window);
        assert_eq!(pos, Some((10, -20)));
        assert_eq!(text.as_deref(), Some(r"C:\tmp\t.txt"));
    }

    #[test]
    fn bad_pos_is_ignored() {
        assert_eq!(split_gui_args(v(&["--pos=abc"])).2, None);
        assert_eq!(split_gui_args(v(&["--pos=5"])).2, None);
        assert_eq!(split_gui_args(v(&["--pos= 5 , 6 "])).2, Some((5, 6)));
    }

    #[test]
    fn no_gui_args() {
        let (rest, nw, pos, text) = split_gui_args(v(&["file.txt"]));
        assert_eq!(rest, v(&["file.txt"]));
        assert!(!nw && pos.is_none() && text.is_none());
    }

    // ===== 単一インスタンス: ファイルだけなら既存ウィンドウに渡す =====

    #[test]
    fn plain_files_become_absolute() {
        let out = plain_file_args(&v(&["a.txt", r"sub\b.txt"])).unwrap();
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(out[0], cwd.join("a.txt").to_string_lossy());
        assert_eq!(out[1], cwd.join(r"sub\b.txt").to_string_lossy());
    }

    #[test]
    fn options_are_not_plain_files() {
        // nvim のオプションがあれば既存ウィンドウに渡さず、新しく起動する
        assert!(plain_file_args(&v(&["-d", "a", "b"])).is_none());
        assert!(plain_file_args(&v(&["+10", "a"])).is_none());
        assert!(plain_file_args(&v(&[])).is_none());
    }

    #[test]
    fn wsl_and_unc_paths_stay_as_is() {
        let p = r"\\wsl.localhost\AlmaLinux-10\home\u\a b.txt";
        assert_eq!(plain_file_args(&v(&[p])).unwrap(), v(&[p]));
        let p = r"\\server\share\x.txt";
        assert_eq!(plain_file_args(&v(&[p])).unwrap(), v(&[p]));
    }
}
