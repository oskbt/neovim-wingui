//! E2E テストの共通部分: テストで起動する窓・トレイを本物 (ふだん使っている neovim-wingui) と分ける。
//! 環境変数 NVIMGUI_INSTANCE を付けて起動すると、同じ値の窓・トレイとだけファイルの受け渡しや
//! 待機ウィンドウの利用をする (src/tray.rs の instance_tag)。テストの窓探しもこの範囲に絞る。
#![allow(dead_code)]

use windows::core::{w, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::*;

/// このテストプロセスの範囲 (起動する exe に NVIMGUI_INSTANCE として渡す)
pub fn instance() -> String {
    format!("e2e-{}", std::process::id())
}

/// 窓に付く印 (src/tray.rs の instance_mark と同じ計算)
fn mark() -> usize {
    instance().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)) as usize | 1
}

/// このテストが起動した (同じ範囲の) 窓か
pub fn mine(h: HWND) -> bool {
    unsafe { GetPropW(h, w!("nvimgui_instance")).0 as usize == mark() }
}

/// このテストの範囲のトレイの窓
pub fn tray_window() -> Option<HWND> {
    let class: HSTRING = format!("neovim-wingui-tray-{}", instance()).into();
    unsafe { FindWindowW(&class, None).ok().filter(|h| !h.0.is_null()) }
}

/// このテストの範囲の neovim-wingui の窓すべて
pub fn my_windows() -> Vec<HWND> {
    let mut v = Vec::new();
    unsafe {
        let mut after = HWND::default();
        while let Ok(h) = FindWindowExW(None, after, w!("neovim-wingui"), None) {
            if h.0.is_null() {
                break;
            }
            if mine(h) {
                v.push(h);
            }
            after = h;
        }
    }
    v
}

/// このテストの範囲の待機ウィンドウ
pub fn my_standbys() -> Vec<HWND> {
    my_windows().into_iter().filter(|&h| unsafe { !GetPropW(h, w!("nvimgui_standby")).0.is_null() }).collect()
}

/// その窓が持ち主のダイアログ (MessageBox)
pub fn owned_dialog(owner: HWND) -> Option<HWND> {
    unsafe {
        let mut after = HWND::default();
        loop {
            let h = FindWindowExW(None, after, w!("#32770"), None).ok()?;
            if h.0.is_null() {
                return None;
            }
            if GetWindow(h, GW_OWNER).ok() == Some(owner) {
                return Some(h);
            }
            after = h;
        }
    }
}

/// MessageBox の本文
pub fn dialog_text(dlg: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 4096];
        let n = GetDlgItemTextW(dlg, 0xFFFF, &mut buf) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}
