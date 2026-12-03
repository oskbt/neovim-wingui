//! キー入力 (WM_KEYDOWN の仮想キー + 修飾キー) を nvim_input の表記に変換する。
//! Win32 API を呼ばない純粋な関数にして、単体テストできるようにしてある。
//!
//! 方針は gvim と同じく「キーボード配列 (Windows) が出す文字」に従う:
//! - 修飾なし・Shift だけの文字は WM_CHAR に任せる
//! - Ctrl+キーで配列が制御文字を出すならその制御文字 (日本語配列の Ctrl+Shift+6 = CTRL-^ など)
//! - 出さないなら、そのキーの文字に C- を付ける (Ctrl+6 = <C-6>)
//! - 日本語配列には AltGr がないので Ctrl+Alt+キーは <C-M-x> として送る

use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// 押されている修飾キー
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// そのキーが今の配列で出す文字 (呼び出し側が ToUnicode で調べて渡す)
#[derive(Clone, Copy, Default, Debug)]
pub struct Chars {
    /// Shift の状態込み、Ctrl/Alt 抜き (日本語配列の Shift+, なら '<')
    pub text: Option<char>,
    /// Ctrl (+ Shift の状態) で出す文字。制御文字のことが多い (Ctrl+[ なら 0x1B)
    pub ctrl: Option<char>,
    /// Ctrl+Alt (= AltGr) (+ Shift の状態) で出す文字。日本語配列では常に None
    pub altgr: Option<char>,
}

/// WM_KEYDOWN をどう扱うか
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum KeyAction {
    /// nvim_input でそのまま送る
    Input(String),
    /// 名前のないキー: nvimgui_rawkey に渡し、nvim 側に割り当てがあるときだけ効かせる
    RawKey(String),
    /// ここでは送らない (文字なら WM_CHAR が届く。修飾キー単体などは何もしない)
    Pass,
}

/// 名前で送るキー (特殊キー・テンキー)
fn named(vk: VIRTUAL_KEY, m: Mods) -> Option<&'static str> {
    Some(match vk {
        VK_RETURN => "CR",
        VK_ESCAPE => "Esc",
        VK_TAB => "Tab",
        VK_BACK => "BS",
        VK_DELETE => "Del",
        VK_INSERT => "Insert",
        VK_HOME => "Home",
        VK_END => "End",
        VK_PRIOR => "PageUp",
        VK_NEXT => "PageDown",
        VK_UP => "Up",
        VK_DOWN => "Down",
        VK_LEFT => "Left",
        VK_RIGHT => "Right",
        VK_F1 => "F1",
        VK_F2 => "F2",
        VK_F3 => "F3",
        VK_F4 => "F4",
        VK_F5 => "F5",
        VK_F6 => "F6",
        VK_F7 => "F7",
        VK_F8 => "F8",
        VK_F9 => "F9",
        VK_F10 => "F10",
        VK_F11 => "F11",
        VK_F12 => "F12",
        VK_F13 => "F13",
        VK_F14 => "F14",
        VK_F15 => "F15",
        VK_F16 => "F16",
        VK_F17 => "F17",
        VK_F18 => "F18",
        VK_F19 => "F19",
        VK_F20 => "F20",
        VK_F21 => "F21",
        VK_F22 => "F22",
        VK_F23 => "F23",
        VK_F24 => "F24",
        VK_SPACE if m.ctrl || m.alt => "Space",
        VK_NUMPAD0 => "k0",
        VK_NUMPAD1 => "k1",
        VK_NUMPAD2 => "k2",
        VK_NUMPAD3 => "k3",
        VK_NUMPAD4 => "k4",
        VK_NUMPAD5 => "k5",
        VK_NUMPAD6 => "k6",
        VK_NUMPAD7 => "k7",
        VK_NUMPAD8 => "k8",
        VK_NUMPAD9 => "k9",
        VK_MULTIPLY => "kMultiply",
        VK_ADD => "kPlus",
        VK_SUBTRACT => "kMinus",
        VK_DECIMAL => "kPoint",
        VK_DIVIDE => "kDivide",
        _ => return None,
    })
}

/// 修飾キーそのもの・ロック系など、単体では何も送らないキー
fn is_modifier_like(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_SHIFT | VK_CONTROL | VK_MENU | VK_LSHIFT | VK_RSHIFT | VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU
            | VK_LWIN | VK_RWIN | VK_CAPITAL | VK_NUMLOCK
    )
}

/// 名前のないキー: 英数 (VK_OEM_ATTN) / カタカナひらがな (VK_OEM_COPY) / 無変換 / 変換 /
/// 半角全角 (VK_KANJI) / アプリ / Pause / ScrollLock / ブラウザ・メディアキー など
fn is_raw(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_KANA | VK_KANJI | VK_CONVERT | VK_NONCONVERT | VK_OEM_ATTN | VK_OEM_FINISH | VK_OEM_COPY | VK_OEM_AUTO | VK_OEM_ENLW | VK_OEM_BACKTAB
            | VK_APPS | VK_PAUSE | VK_SCROLL | VK_SLEEP
    ) || (0xA6..=0xB7).contains(&vk.0)
}

/// <...> の中に書く文字の名前
fn char_name(c: char) -> String {
    match c {
        '<' => "lt".into(),
        '\\' => "Bslash".into(),
        '|' => "Bar".into(),
        ' ' => "Space".into(),
        _ => c.to_string(),
    }
}

/// 制御文字 0x00〜0x1F を「C- に続けて書く文字」にする (0x1C → Bslash なら <C-Bslash>)
fn control_name(c: char) -> Option<String> {
    let n = c as u32;
    if n >= 0x20 {
        return None;
    }
    let base = char::from_u32(n + 0x40)?; // 0x00 → '@', 0x01 → 'A', 0x1B → '[', 0x1E → '^'
    Some(if base.is_ascii_uppercase() { base.to_ascii_lowercase().to_string() } else { char_name(base) })
}

fn printable(c: Option<char>) -> Option<char> {
    c.filter(|c| !c.is_control())
}

/// 仮想キーを変換する
pub fn translate(vk: u16, m: Mods, chars: Chars) -> KeyAction {
    let vk = VIRTUAL_KEY(vk);
    if is_modifier_like(vk) {
        return KeyAction::Pass;
    }
    let mut prefix = String::new();
    if m.shift {
        prefix.push_str("S-");
    }
    if m.ctrl {
        prefix.push_str("C-");
    }
    if m.alt {
        prefix.push_str("M-");
    }
    if let Some(n) = named(vk, m) {
        return KeyAction::Input(format!("<{prefix}{n}>"));
    }
    // 名前のないキーは <Char-0xE000+VK> (修飾は +0x100 Shift, +0x200 Ctrl, +0x400 Alt) として送り、
    // nvim 側で割り当てがあるときだけ効かせる
    if is_raw(vk) {
        let mut code = 0xE000 + vk.0 as u32;
        if m.shift {
            code += 0x100;
        }
        if m.ctrl {
            code += 0x200;
        }
        if m.alt {
            code += 0x400;
        }
        return KeyAction::RawKey(format!("<Char-0x{code:X}>"));
    }
    if !m.ctrl && !m.alt {
        return KeyAction::Pass;
    }
    // AltGr で文字が出る配列 (ドイツ配列など) は WM_CHAR に任せる
    if m.ctrl && m.alt && printable(chars.altgr).is_some() {
        return KeyAction::Pass;
    }
    let alt = if m.alt { "M-" } else { "" };
    if !m.ctrl {
        // Alt だけ: Shift 済みの文字に M- を付ける (<M-j> / <M-J> / <M-!>)
        return match printable(chars.text) {
            Some(c) => KeyAction::Input(format!("<M-{}>", char_name(c))),
            None => KeyAction::Pass,
        };
    }
    // Ctrl+英字: Shift は S- で明示する (nvim は <C-B> と <C-b> を同じキーとみなすため。
    // 割り当てがなければ nvim が <C-b> として扱う)
    if (b'A' as u16..=b'Z' as u16).contains(&vk.0) {
        let c = vk.0 as u8 as char;
        return KeyAction::Input(if m.shift {
            format!("<S-C-{alt}{c}>")
        } else {
            format!("<C-{alt}{}>", c.to_ascii_lowercase())
        });
    }
    // Ctrl+記号・数字: 配列が出す制御文字があればそれ、なければキーの文字に C- を付ける
    if let Some(n) = chars.ctrl.and_then(control_name) {
        return KeyAction::Input(format!("<C-{alt}{n}>"));
    }
    match printable(chars.text) {
        Some(c) => KeyAction::Input(format!("<C-{alt}{}>", char_name(c))),
        None => KeyAction::Pass,
    }
}

/// US 配列 (Windows の KBDUS) の文字キー: (スキャンコード, 文字, Shift, Ctrl, Ctrl+Shift)。
/// [keyboard] layout = us のとき、Windows の配列設定 (日本語配列のままなど) に関係なく、
/// 物理キーの位置を US 配列として読むのに使う
pub const US: &[(u16, char, char, Option<char>, Option<char>)] = &[
    (0x29, '`', '~', None, None),
    (0x02, '1', '!', None, None),
    (0x03, '2', '@', None, Some('\x00')),
    (0x04, '3', '#', None, None),
    (0x05, '4', '$', None, None),
    (0x06, '5', '%', None, None),
    (0x07, '6', '^', None, Some('\x1e')),
    (0x08, '7', '&', None, None),
    (0x09, '8', '*', None, None),
    (0x0A, '9', '(', None, None),
    (0x0B, '0', ')', None, None),
    (0x0C, '-', '_', None, Some('\x1f')),
    (0x0D, '=', '+', None, None),
    (0x10, 'q', 'Q', Some('\x11'), Some('\x11')),
    (0x11, 'w', 'W', Some('\x17'), Some('\x17')),
    (0x12, 'e', 'E', Some('\x05'), Some('\x05')),
    (0x13, 'r', 'R', Some('\x12'), Some('\x12')),
    (0x14, 't', 'T', Some('\x14'), Some('\x14')),
    (0x15, 'y', 'Y', Some('\x19'), Some('\x19')),
    (0x16, 'u', 'U', Some('\x15'), Some('\x15')),
    (0x17, 'i', 'I', Some('\x09'), Some('\x09')),
    (0x18, 'o', 'O', Some('\x0f'), Some('\x0f')),
    (0x19, 'p', 'P', Some('\x10'), Some('\x10')),
    (0x1A, '[', '{', Some('\x1b'), None),
    (0x1B, ']', '}', Some('\x1d'), None),
    (0x2B, '\\', '|', Some('\x1c'), None),
    (0x1E, 'a', 'A', Some('\x01'), Some('\x01')),
    (0x1F, 's', 'S', Some('\x13'), Some('\x13')),
    (0x20, 'd', 'D', Some('\x04'), Some('\x04')),
    (0x21, 'f', 'F', Some('\x06'), Some('\x06')),
    (0x22, 'g', 'G', Some('\x07'), Some('\x07')),
    (0x23, 'h', 'H', Some('\x08'), Some('\x08')),
    (0x24, 'j', 'J', Some('\x0a'), Some('\x0a')),
    (0x25, 'k', 'K', Some('\x0b'), Some('\x0b')),
    (0x26, 'l', 'L', Some('\x0c'), Some('\x0c')),
    (0x27, ';', ':', None, None),
    (0x28, '\'', '"', None, None),
    (0x2C, 'z', 'Z', Some('\x1a'), Some('\x1a')),
    (0x2D, 'x', 'X', Some('\x18'), Some('\x18')),
    (0x2E, 'c', 'C', Some('\x03'), Some('\x03')),
    (0x2F, 'v', 'V', Some('\x16'), Some('\x16')),
    (0x30, 'b', 'B', Some('\x02'), Some('\x02')),
    (0x31, 'n', 'N', Some('\x0e'), Some('\x0e')),
    (0x32, 'm', 'M', Some('\x0d'), Some('\x0d')),
    (0x33, ',', '<', None, None),
    (0x34, '.', '>', None, None),
    (0x35, '/', '?', None, None),
    // ISO キーボードの左 Shift の右にある追加キー (VK_OEM_102)
    (0x56, '\\', '|', Some('\x1c'), None),
];

/// US 配列の英字のスキャンコード → 仮想キー (Ctrl+英字の判定は仮想キーで行うため)
fn us_letter_vk(scan: u16) -> Option<u16> {
    US.iter().find(|e| e.0 == scan).map(|e| e.1).filter(|c| c.is_ascii_lowercase()).map(|c| c.to_ascii_uppercase() as u16)
}

/// [keyboard] layout = us: 物理キー (スキャンコード。拡張キーは渡さない) を US 配列として変換する。
/// 表にない (文字キーでない) なら None を返すので、呼び出し側はいつもの translate を使う
pub fn translate_us(vk: u16, scan: u16, m: Mods) -> Option<KeyAction> {
    let &(_, t, ts, c, cs) = US.iter().find(|e| e.0 == scan)?;
    if is_modifier_like(VIRTUAL_KEY(vk)) || named(VIRTUAL_KEY(vk), m).is_some() {
        return None;
    }
    let text = if m.shift { ts } else { t };
    if !m.ctrl && !m.alt {
        // 修飾なし・Shift: Windows の配列が出す WM_CHAR ではなく US 配列の文字を送る
        return Some(KeyAction::Input(escape_text(&text.to_string())));
    }
    let chars = Chars { text: Some(text), ctrl: if m.shift { cs } else { c }, altgr: None };
    // 英字は仮想キーで判定されるので、物理位置の英字に合わせる (日本語配列でも英字の位置は同じだが念のため)
    let vk = us_letter_vk(scan).unwrap_or(vk);
    Some(translate(vk, m, chars))
}

/// WM_CHAR / IME 確定文字列を nvim_input 用にエスケープする
pub fn escape_text(s: &str) -> String {
    s.replace('<', "<lt>")
}

#[cfg(test)]
pub mod tests {
    //! 日本語配列 (106/109) での網羅テスト。
    //! 観点は Vim 本体の src/testdir/test_mswin_event.vim (gvim の Windows キーイベントのテスト) にならい、
    //! キーボードの全キー × 修飾 8 通り (なし/S/C/C-S/A/A-S/A-C/A-C-S) を確かめる。
    //! 配列の文字は下の JP 表で与え、表が実際の Windows の日本語配列と一致することも別のテストで確かめる。
    use super::*;

    /// 修飾 8 通り。期待値の配列はこの順に並べる
    pub const MODS: [Mods; 8] = [
        Mods { ctrl: false, alt: false, shift: false },
        Mods { ctrl: false, alt: false, shift: true },
        Mods { ctrl: true, alt: false, shift: false },
        Mods { ctrl: true, alt: false, shift: true },
        Mods { ctrl: false, alt: true, shift: false },
        Mods { ctrl: false, alt: true, shift: true },
        Mods { ctrl: true, alt: true, shift: false },
        Mods { ctrl: true, alt: true, shift: true },
    ];
    const MOD_NAMES: [&str; 8] = ["なし", "S", "C", "C-S", "A", "A-S", "A-C", "A-C-S"];

    /// 日本語配列で文字を出すキー: (VK, 文字, Shift 時の文字, Ctrl 時の文字, Ctrl+Shift 時の文字)。
    /// Windows の日本語配列 (KBDJPN) を ToUnicodeEx で調べた値。Ctrl+Alt では何も出ない
    pub const JP: &[(u16, Option<char>, Option<char>, Option<char>, Option<char>)] = &[
        (0x20, Some(' '), Some(' '), Some(' '), None),
        (0x30, Some('0'), None, None, None),
        (0x31, Some('1'), Some('!'), None, None),
        (0x32, Some('2'), Some('"'), None, Some('\x00')),
        (0x33, Some('3'), Some('#'), None, None),
        (0x34, Some('4'), Some('$'), None, None),
        (0x35, Some('5'), Some('%'), None, None),
        (0x36, Some('6'), Some('&'), None, Some('\x1e')),
        (0x37, Some('7'), Some('\''), None, None),
        (0x38, Some('8'), Some('('), None, None),
        (0x39, Some('9'), Some(')'), None, None),
        (0x41, Some('a'), Some('A'), Some('\x01'), Some('\x01')),
        (0x42, Some('b'), Some('B'), Some('\x02'), Some('\x02')),
        (0x43, Some('c'), Some('C'), Some('\x03'), Some('\x03')),
        (0x44, Some('d'), Some('D'), Some('\x04'), Some('\x04')),
        (0x45, Some('e'), Some('E'), Some('\x05'), Some('\x05')),
        (0x46, Some('f'), Some('F'), Some('\x06'), Some('\x06')),
        (0x47, Some('g'), Some('G'), Some('\x07'), Some('\x07')),
        (0x48, Some('h'), Some('H'), Some('\x08'), Some('\x08')),
        (0x49, Some('i'), Some('I'), Some('\x09'), Some('\x09')),
        (0x4A, Some('j'), Some('J'), Some('\x0a'), Some('\x0a')),
        (0x4B, Some('k'), Some('K'), Some('\x0b'), Some('\x0b')),
        (0x4C, Some('l'), Some('L'), Some('\x0c'), Some('\x0c')),
        (0x4D, Some('m'), Some('M'), Some('\x0d'), Some('\x0d')),
        (0x4E, Some('n'), Some('N'), Some('\x0e'), Some('\x0e')),
        (0x4F, Some('o'), Some('O'), Some('\x0f'), Some('\x0f')),
        (0x50, Some('p'), Some('P'), Some('\x10'), Some('\x10')),
        (0x51, Some('q'), Some('Q'), Some('\x11'), Some('\x11')),
        (0x52, Some('r'), Some('R'), Some('\x12'), Some('\x12')),
        (0x53, Some('s'), Some('S'), Some('\x13'), Some('\x13')),
        (0x54, Some('t'), Some('T'), Some('\x14'), Some('\x14')),
        (0x55, Some('u'), Some('U'), Some('\x15'), Some('\x15')),
        (0x56, Some('v'), Some('V'), Some('\x16'), Some('\x16')),
        (0x57, Some('w'), Some('W'), Some('\x17'), Some('\x17')),
        (0x58, Some('x'), Some('X'), Some('\x18'), Some('\x18')),
        (0x59, Some('y'), Some('Y'), Some('\x19'), Some('\x19')),
        (0x5A, Some('z'), Some('Z'), Some('\x1a'), Some('\x1a')),
        (0x60, Some('0'), None, None, None),
        (0x61, Some('1'), None, None, None),
        (0x62, Some('2'), None, None, None),
        (0x63, Some('3'), None, None, None),
        (0x64, Some('4'), None, None, None),
        (0x65, Some('5'), None, None, None),
        (0x66, Some('6'), None, None, None),
        (0x67, Some('7'), None, None, None),
        (0x68, Some('8'), None, None, None),
        (0x69, Some('9'), None, None, None),
        (0x6A, Some('*'), Some('*'), None, None),
        (0x6B, Some('+'), Some('+'), None, None),
        (0x6D, Some('-'), Some('-'), None, None),
        (0x6E, Some('.'), Some('.'), None, None),
        (0x6F, Some('/'), Some('/'), None, None),
        (0xBA, Some(':'), Some('*'), None, None),
        (0xBB, Some(';'), Some('+'), None, None),
        (0xBC, Some(','), Some('<'), None, None),
        (0xBD, Some('-'), Some('='), None, Some('\x1f')),
        (0xBE, Some('.'), Some('>'), None, None),
        (0xBF, Some('/'), Some('?'), None, None),
        (0xC0, Some('@'), Some('`'), None, None),
        (0xDB, Some('['), Some('{'), Some('\x1b'), None),
        (0xDC, Some('\\'), Some('|'), Some('\x1c'), None),
        (0xDD, Some(']'), Some('}'), Some('\x1d'), None),
        (0xDE, Some('^'), Some('~'), None, None),
        (0xE2, Some('\\'), Some('_'), Some('\x1c'), None),
    ];

    /// 日本語配列でキーを押したときに呼び出し側が渡す Chars
    pub fn jp_chars(vk: u16, m: Mods) -> Chars {
        let Some(&(_, t, ts, c, cs)) = JP.iter().find(|r| r.0 == vk) else { return Chars::default() };
        Chars { text: if m.shift { ts } else { t }, ctrl: if m.shift { cs } else { c }, altgr: None }
    }

    fn jp(vk: u16, m: Mods) -> KeyAction {
        translate(vk, m, jp_chars(vk, m))
    }

    /// 期待値: "" は Pass、"raw:..." は RawKey、それ以外は Input
    fn expect(s: &str) -> KeyAction {
        if s.is_empty() {
            KeyAction::Pass
        } else if let Some(r) = s.strip_prefix("raw:") {
            KeyAction::RawKey(r.into())
        } else {
            KeyAction::Input(s.into())
        }
    }

    /// 1 キー × 修飾 8 通りを確かめる。確かめた件数を返す
    fn check_row(vk: u16, label: &str, expected: [&str; 8]) -> usize {
        for (i, m) in MODS.iter().enumerate() {
            assert_eq!(jp(vk, *m), expect(expected[i]), "キー {label} (VK 0x{vk:02X}) 修飾 {}", MOD_NAMES[i]);
        }
        8
    }

    /// テストで確かめる全ケース (キー, 修飾, 期待値)。nvim での検証にも使う
    pub fn all_cases() -> Vec<(u16, String, Mods, KeyAction)> {
        let mut v = Vec::new();
        for (vk, label, exp) in table() {
            for (i, m) in MODS.iter().enumerate() {
                v.push((vk, format!("{label} {}", MOD_NAMES[i]), *m, expect(exp[i])));
            }
        }
        v
    }

    /// 全キーの期待値表 (英字は別のテストで規則として確かめるので、ここでは代表として A と Z)
    pub fn table() -> Vec<(u16, String, [&'static str; 8])> {
        let mut t: Vec<(u16, String, [&'static str; 8])> = vec![
            // --- 英字 ---
            (0x41, "A".into(), ["", "", "<C-a>", "<S-C-A>", "<M-a>", "<M-A>", "<C-M-a>", "<S-C-M-A>"]),
            (0x5A, "Z".into(), ["", "", "<C-z>", "<S-C-Z>", "<M-z>", "<M-Z>", "<C-M-z>", "<S-C-M-Z>"]),
            // --- 数字の段 (日本語配列: Shift で ! " # $ % & ' ( )、Shift+0 は何も出ない) ---
            (0x31, "1".into(), ["", "", "<C-1>", "<C-!>", "<M-1>", "<M-!>", "<C-M-1>", "<C-M-!>"]),
            // Ctrl+Shift+2 は配列が NUL (CTRL-@) を出す
            (0x32, "2".into(), ["", "", "<C-2>", "<C-@>", "<M-2>", "<M-\">", "<C-M-2>", "<C-M-@>"]),
            (0x33, "3".into(), ["", "", "<C-3>", "<C-#>", "<M-3>", "<M-#>", "<C-M-3>", "<C-M-#>"]),
            (0x34, "4".into(), ["", "", "<C-4>", "<C-$>", "<M-4>", "<M-$>", "<C-M-4>", "<C-M-$>"]),
            (0x35, "5".into(), ["", "", "<C-5>", "<C-%>", "<M-5>", "<M-%>", "<C-M-5>", "<C-M-%>"]),
            // Ctrl+6 は <C-6> (日本語配列には ^ キーがあるので CTRL-^ にしない)。Ctrl+Shift+6 は配列が CTRL-^ を出す
            (0x36, "6".into(), ["", "", "<C-6>", "<C-^>", "<M-6>", "<M-&>", "<C-M-6>", "<C-M-^>"]),
            (0x37, "7".into(), ["", "", "<C-7>", "<C-'>", "<M-7>", "<M-'>", "<C-M-7>", "<C-M-'>"]),
            (0x38, "8".into(), ["", "", "<C-8>", "<C-(>", "<M-8>", "<M-(>", "<C-M-8>", "<C-M-(>"]),
            (0x39, "9".into(), ["", "", "<C-9>", "<C-)>", "<M-9>", "<M-)>", "<C-M-9>", "<C-M-)>"]),
            (0x30, "0".into(), ["", "", "<C-0>", "", "<M-0>", "", "<C-M-0>", ""]),
            // --- 記号 (日本語配列) ---
            (0xBD, "-".into(), ["", "", "<C-->", "<C-_>", "<M-->", "<M-=>", "<C-M-->", "<C-M-_>"]),
            // ^ キー: 配列は Ctrl で何も出さないので <C-^> (= CTRL-^、直前のファイル)
            (0xDE, "^".into(), ["", "", "<C-^>", "<C-~>", "<M-^>", "<M-~>", "<C-M-^>", "<C-M-~>"]),
            (0xDC, "¥".into(), ["", "", "<C-Bslash>", "<C-Bar>", "<M-Bslash>", "<M-Bar>", "<C-M-Bslash>", "<C-M-Bar>"]),
            (0xC0, "@".into(), ["", "", "<C-@>", "<C-`>", "<M-@>", "<M-`>", "<C-M-@>", "<C-M-`>"]),
            (0xDB, "[".into(), ["", "", "<C-[>", "<C-{>", "<M-[>", "<M-{>", "<C-M-[>", "<C-M-{>"]),
            (0xBB, ";".into(), ["", "", "<C-;>", "<C-+>", "<M-;>", "<M-+>", "<C-M-;>", "<C-M-+>"]),
            (0xBA, ":".into(), ["", "", "<C-:>", "<C-*>", "<M-:>", "<M-*>", "<C-M-:>", "<C-M-*>"]),
            (0xDD, "]".into(), ["", "", "<C-]>", "<C-}>", "<M-]>", "<M-}>", "<C-M-]>", "<C-M-}>"]),
            (0xBC, ",".into(), ["", "", "<C-,>", "<C-lt>", "<M-,>", "<M-lt>", "<C-M-,>", "<C-M-lt>"]),
            (0xBE, ".".into(), ["", "", "<C-.>", "<C->>", "<M-.>", "<M->>", "<C-M-.>", "<C-M->>"]),
            (0xBF, "/".into(), ["", "", "<C-/>", "<C-?>", "<M-/>", "<M-?>", "<C-M-/>", "<C-M-?>"]),
            // ろ キー: Ctrl で CTRL-\ (0x1C)、Shift で _
            (0xE2, "ろ".into(), ["", "", "<C-Bslash>", "<C-_>", "<M-Bslash>", "<M-_>", "<C-M-Bslash>", "<C-M-_>"]),
            // --- スペース: 修飾なし・Shift は WM_CHAR ---
            (0x20, "Space".into(), ["", "", "<C-Space>", "<S-C-Space>", "<M-Space>", "<S-M-Space>", "<C-M-Space>", "<S-C-M-Space>"]),
        ];
        // --- 特殊キー: どの修飾でも <修飾-名前> ---
        let special: [(VIRTUAL_KEY, &str, [&'static str; 8]); 14] = [
            (VK_RETURN, "CR", ["<CR>", "<S-CR>", "<C-CR>", "<S-C-CR>", "<M-CR>", "<S-M-CR>", "<C-M-CR>", "<S-C-M-CR>"]),
            (VK_ESCAPE, "Esc", ["<Esc>", "<S-Esc>", "<C-Esc>", "<S-C-Esc>", "<M-Esc>", "<S-M-Esc>", "<C-M-Esc>", "<S-C-M-Esc>"]),
            (VK_TAB, "Tab", ["<Tab>", "<S-Tab>", "<C-Tab>", "<S-C-Tab>", "<M-Tab>", "<S-M-Tab>", "<C-M-Tab>", "<S-C-M-Tab>"]),
            (VK_BACK, "BS", ["<BS>", "<S-BS>", "<C-BS>", "<S-C-BS>", "<M-BS>", "<S-M-BS>", "<C-M-BS>", "<S-C-M-BS>"]),
            (VK_DELETE, "Del", ["<Del>", "<S-Del>", "<C-Del>", "<S-C-Del>", "<M-Del>", "<S-M-Del>", "<C-M-Del>", "<S-C-M-Del>"]),
            (VK_INSERT, "Insert", ["<Insert>", "<S-Insert>", "<C-Insert>", "<S-C-Insert>", "<M-Insert>", "<S-M-Insert>", "<C-M-Insert>", "<S-C-M-Insert>"]),
            (VK_HOME, "Home", ["<Home>", "<S-Home>", "<C-Home>", "<S-C-Home>", "<M-Home>", "<S-M-Home>", "<C-M-Home>", "<S-C-M-Home>"]),
            (VK_END, "End", ["<End>", "<S-End>", "<C-End>", "<S-C-End>", "<M-End>", "<S-M-End>", "<C-M-End>", "<S-C-M-End>"]),
            (VK_PRIOR, "PageUp", ["<PageUp>", "<S-PageUp>", "<C-PageUp>", "<S-C-PageUp>", "<M-PageUp>", "<S-M-PageUp>", "<C-M-PageUp>", "<S-C-M-PageUp>"]),
            (VK_NEXT, "PageDown", ["<PageDown>", "<S-PageDown>", "<C-PageDown>", "<S-C-PageDown>", "<M-PageDown>", "<S-M-PageDown>", "<C-M-PageDown>", "<S-C-M-PageDown>"]),
            (VK_UP, "Up", ["<Up>", "<S-Up>", "<C-Up>", "<S-C-Up>", "<M-Up>", "<S-M-Up>", "<C-M-Up>", "<S-C-M-Up>"]),
            (VK_DOWN, "Down", ["<Down>", "<S-Down>", "<C-Down>", "<S-C-Down>", "<M-Down>", "<S-M-Down>", "<C-M-Down>", "<S-C-M-Down>"]),
            (VK_LEFT, "Left", ["<Left>", "<S-Left>", "<C-Left>", "<S-C-Left>", "<M-Left>", "<S-M-Left>", "<C-M-Left>", "<S-C-M-Left>"]),
            (VK_RIGHT, "Right", ["<Right>", "<S-Right>", "<C-Right>", "<S-C-Right>", "<M-Right>", "<S-M-Right>", "<C-M-Right>", "<S-C-M-Right>"]),
        ];
        for (vk, n, e) in special {
            t.push((vk.0, n.into(), e));
        }
        // --- テンキー (NumLock オン。WM_CHAR の数字と二重にならないよう、ここで <k1> などとして送る) ---
        let numpad: [(VIRTUAL_KEY, &'static str, [&'static str; 8]); 15] = [
            (VK_NUMPAD0, "k0", ["<k0>", "<S-k0>", "<C-k0>", "<S-C-k0>", "<M-k0>", "<S-M-k0>", "<C-M-k0>", "<S-C-M-k0>"]),
            (VK_NUMPAD1, "k1", ["<k1>", "<S-k1>", "<C-k1>", "<S-C-k1>", "<M-k1>", "<S-M-k1>", "<C-M-k1>", "<S-C-M-k1>"]),
            (VK_NUMPAD2, "k2", ["<k2>", "<S-k2>", "<C-k2>", "<S-C-k2>", "<M-k2>", "<S-M-k2>", "<C-M-k2>", "<S-C-M-k2>"]),
            (VK_NUMPAD3, "k3", ["<k3>", "<S-k3>", "<C-k3>", "<S-C-k3>", "<M-k3>", "<S-M-k3>", "<C-M-k3>", "<S-C-M-k3>"]),
            (VK_NUMPAD4, "k4", ["<k4>", "<S-k4>", "<C-k4>", "<S-C-k4>", "<M-k4>", "<S-M-k4>", "<C-M-k4>", "<S-C-M-k4>"]),
            (VK_NUMPAD5, "k5", ["<k5>", "<S-k5>", "<C-k5>", "<S-C-k5>", "<M-k5>", "<S-M-k5>", "<C-M-k5>", "<S-C-M-k5>"]),
            (VK_NUMPAD6, "k6", ["<k6>", "<S-k6>", "<C-k6>", "<S-C-k6>", "<M-k6>", "<S-M-k6>", "<C-M-k6>", "<S-C-M-k6>"]),
            (VK_NUMPAD7, "k7", ["<k7>", "<S-k7>", "<C-k7>", "<S-C-k7>", "<M-k7>", "<S-M-k7>", "<C-M-k7>", "<S-C-M-k7>"]),
            (VK_NUMPAD8, "k8", ["<k8>", "<S-k8>", "<C-k8>", "<S-C-k8>", "<M-k8>", "<S-M-k8>", "<C-M-k8>", "<S-C-M-k8>"]),
            (VK_NUMPAD9, "k9", ["<k9>", "<S-k9>", "<C-k9>", "<S-C-k9>", "<M-k9>", "<S-M-k9>", "<C-M-k9>", "<S-C-M-k9>"]),
            (VK_MULTIPLY, "kMultiply", ["<kMultiply>", "<S-kMultiply>", "<C-kMultiply>", "<S-C-kMultiply>", "<M-kMultiply>", "<S-M-kMultiply>", "<C-M-kMultiply>", "<S-C-M-kMultiply>"]),
            (VK_ADD, "kPlus", ["<kPlus>", "<S-kPlus>", "<C-kPlus>", "<S-C-kPlus>", "<M-kPlus>", "<S-M-kPlus>", "<C-M-kPlus>", "<S-C-M-kPlus>"]),
            (VK_SUBTRACT, "kMinus", ["<kMinus>", "<S-kMinus>", "<C-kMinus>", "<S-C-kMinus>", "<M-kMinus>", "<S-M-kMinus>", "<C-M-kMinus>", "<S-C-M-kMinus>"]),
            (VK_DECIMAL, "kPoint", ["<kPoint>", "<S-kPoint>", "<C-kPoint>", "<S-C-kPoint>", "<M-kPoint>", "<S-M-kPoint>", "<C-M-kPoint>", "<S-C-M-kPoint>"]),
            (VK_DIVIDE, "kDivide", ["<kDivide>", "<S-kDivide>", "<C-kDivide>", "<S-C-kDivide>", "<M-kDivide>", "<S-M-kDivide>", "<C-M-kDivide>", "<S-C-M-kDivide>"]),
        ];
        for (vk, n, e) in numpad {
            t.push((vk.0, n.into(), e));
        }
        // --- 名前のないキー: 修飾ごとに +0x100 (S) +0x200 (C) +0x400 (A) ---
        t.push((VK_NONCONVERT.0, "無変換".into(), [
            "raw:<Char-0xE01D>", "raw:<Char-0xE11D>", "raw:<Char-0xE21D>", "raw:<Char-0xE31D>",
            "raw:<Char-0xE41D>", "raw:<Char-0xE51D>", "raw:<Char-0xE61D>", "raw:<Char-0xE71D>",
        ]));
        t.push((VK_CONVERT.0, "変換".into(), [
            "raw:<Char-0xE01C>", "raw:<Char-0xE11C>", "raw:<Char-0xE21C>", "raw:<Char-0xE31C>",
            "raw:<Char-0xE41C>", "raw:<Char-0xE51C>", "raw:<Char-0xE61C>", "raw:<Char-0xE71C>",
        ]));
        t.push((VK_OEM_ATTN.0, "英数".into(), [
            "raw:<Char-0xE0F0>", "raw:<Char-0xE1F0>", "raw:<Char-0xE2F0>", "raw:<Char-0xE3F0>",
            "raw:<Char-0xE4F0>", "raw:<Char-0xE5F0>", "raw:<Char-0xE6F0>", "raw:<Char-0xE7F0>",
        ]));
        t.push((VK_OEM_COPY.0, "カタカナひらがな".into(), [
            "raw:<Char-0xE0F2>", "raw:<Char-0xE1F2>", "raw:<Char-0xE2F2>", "raw:<Char-0xE3F2>",
            "raw:<Char-0xE4F2>", "raw:<Char-0xE5F2>", "raw:<Char-0xE6F2>", "raw:<Char-0xE7F2>",
        ]));
        t.push((VK_APPS.0, "アプリ".into(), [
            "raw:<Char-0xE05D>", "raw:<Char-0xE15D>", "raw:<Char-0xE25D>", "raw:<Char-0xE35D>",
            "raw:<Char-0xE45D>", "raw:<Char-0xE55D>", "raw:<Char-0xE65D>", "raw:<Char-0xE75D>",
        ]));
        t.push((VK_VOLUME_UP.0, "音量+".into(), [
            "raw:<Char-0xE0AF>", "raw:<Char-0xE1AF>", "raw:<Char-0xE2AF>", "raw:<Char-0xE3AF>",
            "raw:<Char-0xE4AF>", "raw:<Char-0xE5AF>", "raw:<Char-0xE6AF>", "raw:<Char-0xE7AF>",
        ]));
        t
    }

    // ===== 修飾キー単体 (neovim-qt ModifierOnlyKeyEventsIgnored / CapsLockIgnored、Issue#344 #593 #199 #510) =====

    #[test]
    fn modifier_keys_send_nothing_with_any_modifiers() {
        let mut n = 0;
        for vk in [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LSHIFT, VK_RSHIFT, VK_LCONTROL, VK_RCONTROL, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN, VK_CAPITAL, VK_NUMLOCK] {
            for (i, m) in MODS.iter().enumerate() {
                assert_eq!(jp(vk.0, *m), KeyAction::Pass, "{vk:?} 修飾 {}", MOD_NAMES[i]);
                n += 1;
            }
        }
        assert_eq!(n, 13 * 8);
    }

    // ===== 英字 26 文字 × 修飾 8 通り (gvim: Ctrl+A〜Z は 0x01〜0x1A、Shift で大文字) =====

    #[test]
    fn letters_all_modifiers() {
        for vk in b'A'..=b'Z' {
            let up = vk as char;
            let lo = up.to_ascii_lowercase();
            check_row(vk as u16, &up.to_string(), [
                "",
                "",
                &format!("<C-{lo}>"),
                &format!("<S-C-{up}>"),
                &format!("<M-{lo}>"),
                &format!("<M-{up}>"),
                &format!("<C-M-{lo}>"),
                &format!("<S-C-M-{up}>"),
            ]);
        }
    }

    // ===== 表のキーすべて × 修飾 8 通り =====

    #[test]
    fn every_key_in_table_all_modifiers() {
        let mut n = 0;
        for (vk, label, exp) in table() {
            n += check_row(vk, &label, exp);
        }
        assert!(n >= 400, "{n}");
    }

    // ===== F1〜F24 × 修飾 8 通り (gvim Test_mswin_event_function_keys) =====

    #[test]
    fn function_keys_all_modifiers() {
        for i in 1..=24u16 {
            let vk = VK_F1.0 + i - 1;
            let f = format!("F{i}");
            check_row(vk, &f, [
                &format!("<{f}>"),
                &format!("<S-{f}>"),
                &format!("<C-{f}>"),
                &format!("<S-C-{f}>"),
                &format!("<M-{f}>"),
                &format!("<S-M-{f}>"),
                &format!("<C-M-{f}>"),
                &format!("<S-C-M-{f}>"),
            ]);
        }
    }

    // ===== ドイツ配列の AltGr (neovim-qt GermanKeyboardLayout): AltGr の文字は WM_CHAR に任せる =====

    #[test]
    fn altgr_layout_chars_go_through_wm_char() {
        let ca = Mods { ctrl: true, alt: true, shift: false };
        for (vk, c) in [(b'7' as u16, '{'), (b'8' as u16, '['), (b'Q' as u16, '@'), (VK_OEM_4.0, '\\')] {
            let chars = Chars { text: Some('x'), ctrl: None, altgr: Some(c) };
            assert_eq!(translate(vk, ca, chars), KeyAction::Pass, "AltGr {c}");
        }
    }

    // ===== 文字の名前 =====

    #[test]
    fn control_char_names() {
        let cases = [
            ('\x00', "@"), ('\x01', "a"), ('\x1a', "z"), ('\x1b', "["), ('\x1c', "Bslash"), ('\x1d', "]"), ('\x1e', "^"), ('\x1f', "_"),
        ];
        for (c, n) in cases {
            assert_eq!(control_name(c).as_deref(), Some(n), "0x{:02X}", c as u32);
        }
        assert_eq!(control_name('a'), None);
    }

    #[test]
    fn escape_text_for_wm_char() {
        // neovim-qt Issue#607: "<" は <lt> にする
        assert_eq!(escape_text("<"), "<lt>");
        assert_eq!(escape_text("a<b>"), "a<lt>b>");
        assert_eq!(escape_text("<lt>"), "<lt>lt>");
        assert_eq!(escape_text("あいう"), "あいう");
        assert_eq!(escape_text("𠮷"), "𠮷");
        assert_eq!(escape_text(""), "");
    }

    // ===== 表が実際の Windows の日本語配列と一致するか (日本語配列が入っていない PC では飛ばす) =====

    #[test]
    fn jp_table_matches_windows_layout() {
        unsafe {
            let mut list = [HKL::default(); 32];
            let n = GetKeyboardLayoutList(Some(&mut list)) as usize;
            let Some(hkl) = list[..n].iter().copied().find(|h| (h.0 as usize & 0xffff) == 0x411) else {
                eprintln!("日本語配列がないので飛ばす");
                return;
            };
            let ch = |vk: u16, shift: bool, ctrl: bool, alt: bool| -> Option<char> {
                let mut st = [0u8; 256];
                if shift {
                    st[0x10] = 0x80;
                }
                if ctrl {
                    st[0x11] = 0x80;
                }
                if alt {
                    st[0x12] = 0x80;
                }
                let sc = MapVirtualKeyExW(vk as u32, MAPVK_VK_TO_VSC, hkl);
                let mut b = [0u16; 8];
                let r = ToUnicodeEx(vk as u32, sc, &st, &mut b, 4, hkl);
                if r == 1 { char::from_u32(b[0] as u32) } else { None }
            };
            for &(vk, t, ts, c, cs) in JP {
                assert_eq!(ch(vk, false, false, false), t, "VK 0x{vk:02X} 修飾なし");
                assert_eq!(ch(vk, true, false, false), ts, "VK 0x{vk:02X} Shift");
                assert_eq!(ch(vk, false, true, false), c, "VK 0x{vk:02X} Ctrl");
                assert_eq!(ch(vk, true, true, false), cs, "VK 0x{vk:02X} Ctrl+Shift");
                assert_eq!(ch(vk, false, true, true), None, "VK 0x{vk:02X} Ctrl+Alt");
                assert_eq!(ch(vk, true, true, true), None, "VK 0x{vk:02X} Ctrl+Alt+Shift");
            }
        }
    }

    // ===== [keyboard] layout = us (物理キーを US 配列として読む) =====

    fn us(scan: u16, m: Mods) -> Option<String> {
        match translate_us(0, scan, m) {
            Some(KeyAction::Input(s)) => Some(s),
            Some(other) => panic!("{other:?}"),
            None => None,
        }
    }
    const N: Mods = Mods { ctrl: false, alt: false, shift: false };
    const S: Mods = Mods { ctrl: false, alt: false, shift: true };
    const C: Mods = Mods { ctrl: true, alt: false, shift: false };
    const CS: Mods = Mods { ctrl: true, alt: false, shift: true };
    const A: Mods = Mods { ctrl: false, alt: true, shift: false };

    #[test]
    fn us_layout_plain_and_shift_follow_key_position() {
        // 日本語配列だと Shift+2 は " 、: のキーは別の場所。US 配列として読むと位置どおり
        let cases = [
            (0x03, N, "2"), (0x03, S, "@"), (0x07, S, "^"), (0x0A, S, "("), (0x0B, S, ")"),
            (0x0D, N, "="), (0x0D, S, "+"), (0x27, N, ";"), (0x27, S, ":"), (0x28, N, "'"), (0x28, S, "\""),
            (0x29, N, "`"), (0x29, S, "~"), (0x1A, N, "["), (0x1A, S, "{"), (0x2B, N, "\\"), (0x2B, S, "|"),
            (0x33, S, "<lt>"), (0x34, S, ">"), (0x35, S, "?"), (0x1E, N, "a"), (0x1E, S, "A"),
        ];
        for (scan, m, want) in cases {
            assert_eq!(us(scan, m).as_deref(), Some(want), "scan 0x{scan:02X} {m:?}");
        }
    }

    #[test]
    fn us_layout_ctrl_keys_like_us_windows() {
        let cases = [
            (0x1A, C, "<C-[>"),      // Ctrl+[ = Esc の制御文字
            (0x1B, C, "<C-]>"),
            (0x2B, C, "<C-Bslash>"),
            (0x03, CS, "<C-@>"),     // US 配列では Ctrl+Shift+2 が NUL
            (0x07, CS, "<C-^>"),     // Ctrl+Shift+6
            (0x0C, CS, "<C-_>"),     // Ctrl+Shift+-
            (0x07, C, "<C-6>"),      // Ctrl+6 は制御文字を出さない
            (0x27, C, "<C-;>"),
            (0x27, CS, "<C-:>"),
            (0x28, CS, "<C-\">"),
            (0x1A, CS, "<C-{>"),
            (0x1E, C, "<C-a>"),
            (0x1E, CS, "<S-C-A>"),
            (0x27, A, "<M-;>"),
            (0x2B, A, "<M-Bslash>"),
        ];
        for (scan, m, want) in cases {
            assert_eq!(us(scan, m).as_deref(), Some(want), "scan 0x{scan:02X} {m:?}");
        }
    }

    #[test]
    fn us_layout_leaves_other_keys_alone() {
        // 文字キーでないもの (Enter 0x1C, 矢印・テンキー, F キー) はいつもの変換に任せる
        for scan in [0x1C, 0x48, 0x4B, 0x52, 0x3B, 0x01, 0x0E, 0x0F] {
            assert_eq!(translate_us(0, scan, N), None, "scan 0x{scan:02X}");
        }
        // 表にあっても名前で送るキー (VK がテンキーなど) は任せる
        assert_eq!(translate_us(VK_NUMPAD5.0, 0x03, N), None);
        // 修飾キーそのもの
        assert_eq!(translate_us(VK_SHIFT.0, 0x03, S), None);
    }

    #[test]
    fn us_table_is_consistent() {
        // スキャンコードの重複がない・英字の Ctrl は対応する制御文字・記号の Ctrl は Windows の US 配列と同じ 6 つだけ
        let mut seen = std::collections::HashSet::new();
        for &(sc, t, ts, c, cs) in US {
            assert!(seen.insert(sc), "0x{sc:02X} が重複");
            if t.is_ascii_lowercase() {
                assert_eq!(ts, t.to_ascii_uppercase());
                let cc = char::from_u32(t as u32 - 'a' as u32 + 1);
                assert_eq!((c, cs), (cc, cc), "{t}");
            }
        }
        let sym: Vec<(char, bool, u32)> = US
            .iter()
            .filter(|e| !e.1.is_ascii_lowercase())
            .flat_map(|e| [(e.1, false, e.3), (e.2, true, e.4)])
            .filter_map(|(ch, sh, c)| c.map(|c| (ch, sh, c as u32)))
            .collect();
        assert_eq!(sym, vec![('@', true, 0x00), ('^', true, 0x1E), ('_', true, 0x1F), ('[', false, 0x1B), (']', false, 0x1D), ('\\', false, 0x1C), ('\\', false, 0x1C)]);
    }

    /// Windows のキーボード配列 DLL (System32\kbdus.dll など) の定義を読む。入力設定には触れない。
    /// 戻り値: スキャンコード → (VK, [修飾なし, Shift, Ctrl, Ctrl+Shift] の文字)
    fn read_kbd_dll(name: &str) -> Option<std::collections::HashMap<u16, (u8, [Option<char>; 4])>> {
        use windows::core::{PCSTR, PCWSTR};
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        #[repr(C)]
        struct Modifiers {
            vk_to_bit: *const u8,
            max_mod_bits: u16,
            mod_number: [u8; 16],
        }
        #[repr(C)]
        struct VkToWcharTable {
            entries: *const u8,
            n_mod: u8,
            cb_size: u8,
        }
        #[repr(C)]
        struct KbdTables {
            char_modifiers: *const Modifiers,
            vk_to_wchar: *const VkToWcharTable,
            dead_key: *const u8,
            key_names: *const u8,
            key_names_ext: *const u8,
            key_names_dead: *const u8,
            vsc_to_vk: *const u16,
            max_vsc_to_vk: u8,
        }
        unsafe {
            let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let h = LoadLibraryW(PCWSTR(w.as_ptr())).ok()?;
            let f = GetProcAddress(h, PCSTR(b"KbdLayerDescriptor\0".as_ptr()))?;
            let f: extern "system" fn() -> *const KbdTables = std::mem::transmute(f);
            let t = &*f();
            let m = &*t.char_modifiers;
            // 修飾の組み合わせ (Shift=1, Ctrl=2) → 文字表の列
            let col = |bits: usize| -> Option<usize> {
                let c = *m.mod_number.get(bits)? as usize;
                (bits <= m.max_mod_bits as usize && c != 0x0F).then_some(c)
            };
            let mut by_vk = std::collections::HashMap::new();
            let mut tab = t.vk_to_wchar;
            while !(*tab).entries.is_null() {
                let tb = &*tab;
                let mut e = tb.entries;
                while *e != 0 {
                    let vk = *e;
                    let wch = |c: Option<usize>| -> Option<char> {
                        let c = c.filter(|c| *c < tb.n_mod as usize)?;
                        let v = (e.add(2 + c * 2) as *const u16).read_unaligned();
                        // 0xF000 = WCH_NONE, 0xF001 = WCH_DEAD, 0xF002 = WCH_LGTR
                        if v >= 0xF000 { None } else { char::from_u32(v as u32) }
                    };
                    by_vk.entry(vk).or_insert([wch(col(0)), wch(col(1)), wch(col(2)), wch(col(3))]);
                    e = e.add(tb.cb_size as usize);
                }
                tab = tab.add(1);
            }
            let mut out = std::collections::HashMap::new();
            for sc in 0..t.max_vsc_to_vk as u16 {
                let vk = (*t.vsc_to_vk.add(sc as usize) & 0xff) as u8;
                if let Some(chars) = by_vk.get(&vk) {
                    out.insert(sc, (vk, *chars));
                }
            }
            Some(out)
        }
    }

    #[test]
    fn us_table_matches_windows_kbdus() {
        // US 表を Windows の US 配列の定義 (kbdus.dll) と突き合わせる。英字の Ctrl は配列でなく Windows が
        // 決める (Ctrl+A = 0x01) ので、英字は修飾なし・Shift だけ比べる
        let Some(kbd) = read_kbd_dll("kbdus.dll") else {
            panic!("kbdus.dll を読めない");
        };
        for &(sc, t, ts, c, cs) in US {
            let Some(&(vk, w)) = kbd.get(&sc) else { panic!("scan 0x{sc:02X} が kbdus.dll にない") };
            if t.is_ascii_lowercase() {
                assert_eq!(vk as char, t.to_ascii_uppercase());
                assert_eq!((w[0], w[1]), (Some(t), Some(ts)), "scan 0x{sc:02X}");
            } else {
                assert_eq!(w, [Some(t), Some(ts), c, cs], "scan 0x{sc:02X} (VK 0x{vk:02X})");
            }
        }
        // 表に載せていない文字キーが kbdus.dll にないこと (載せ忘れ)。テンキー (0x37 0x47〜0x53) と Space は除く
        for (sc, (_, w)) in &kbd {
            if w[0].is_some_and(|c| !c.is_control() && c != ' ') && !(0x47..=0x53).contains(sc) && ![0x37, 0x4A, 0x4E].contains(sc) {
                assert!(US.iter().any(|e| e.0 == *sc), "scan 0x{sc:02X} {w:?} が US 表にない");
            }
        }
    }

    // ===== 送る表記を素の nvim (--clean) に解釈させて確かめる =====

    /// nvim --clean --headless で Lua を実行し、標準出力を返す (nvim がなければ None)
    pub fn run_nvim_lua(lua: &str) -> Option<String> {
        let dir = std::env::temp_dir().join(format!("nvimgui-test-{}-{}", std::process::id(), rand_suffix()));
        std::fs::create_dir_all(&dir).ok()?;
        let script = dir.join("t.lua");
        std::fs::write(&script, lua).ok()?;
        let out = std::process::Command::new("nvim").args(["--clean", "--headless", "-l"]).arg(&script).output().ok()?;
        let _ = std::fs::remove_dir_all(&dir);
        let s = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        Some(s)
    }

    fn rand_suffix() -> u128 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    }

    #[test]
    fn every_notation_is_one_key_in_nvim() {
        // 表の全ケースの送る表記が、nvim で 1 つのキーとして解釈されること (書き損じで "<C-" などの文字列が
        // そのまま入力されないこと)。gvim と同じ制御文字になるべきものは、その文字になることも確かめる
        let mut lines = Vec::new();
        let mut keys = Vec::new();
        for (_, label, _, act) in all_cases() {
            if let KeyAction::Input(s) = act {
                keys.push((label, s));
            }
        }
        for b in b'A'..=b'Z' {
            let lo = (b as char).to_ascii_lowercase();
            keys.push((format!("C-{lo}"), format!("<C-{lo}>")));
            keys.push((format!("S-C-{}", b as char), format!("<S-C-{}>", b as char)));
        }
        // [keyboard] layout = us の全キー × 修飾 (修飾なし・Shift は文字そのものなので除く)
        for &(sc, ..) in US {
            for (i, m) in MODS.iter().enumerate().skip(2) {
                if let Some(KeyAction::Input(s)) = translate_us(0, sc, *m) {
                    keys.push((format!("US 0x{sc:02X} {}", MOD_NAMES[i]), s));
                }
            }
        }
        for (label, s) in &keys {
            lines.push(format!("check([==[{label}]==], [==[{s}]==])"));
        }
        // 制御文字 1 バイトになるもの (gvim が WM_CHAR で受け取るのと同じ)
        let ctrl: [(&str, u8); 8] = [
            ("<C-a>", 0x01), ("<C-z>", 0x1a), ("<C-[>", 0x1b), ("<C-Bslash>", 0x1c), ("<C-]>", 0x1d), ("<C-^>", 0x1e), ("<C-_>", 0x1f), ("<C-m>", 0x0d),
        ];
        for (s, b) in ctrl {
            lines.push(format!("byte([==[{s}]==], {b})"));
        }
        // NUL は nvim の内部では <Nul> という特殊キー (0x00 のバイトにはしない)
        lines.push("if vim.fn.keytrans(vim.api.nvim_replace_termcodes('<C-@>', true, false, true)) ~= '<Nul>' then table.insert(bad, '<C-@> が <Nul> にならない') end".into());
        let lua = format!(
            r#"
local bad = {{}}
local function check(label, s)
  local t = vim.api.nvim_replace_termcodes(s, true, false, true)
  local k = vim.fn.keytrans(t)
  -- 1 つのキー: 特殊キー表記 (<...>) か 1 文字
  if not (k:match('^<[^>]+>$') or k:match('^<.->>$') or vim.fn.strchars(k) == 1) then
    table.insert(bad, label .. ' ' .. s .. ' -> ' .. k)
  end
end
local function byte(s, b)
  local t = vim.api.nvim_replace_termcodes(s, true, false, true)
  if t ~= string.char(b) then table.insert(bad, s .. ' は 0x' .. string.format('%02X', b) .. ' にならない') end
end
{}
io.stdout:write('BAD=' .. #bad .. '\n' .. table.concat(bad, '\n') .. '\n')
"#,
            lines.join("\n")
        );
        let Some(out) = run_nvim_lua(&lua) else {
            eprintln!("nvim がないので飛ばす");
            return;
        };
        assert!(out.contains("BAD=0"), "nvim で解釈できない表記がある ({} 件中):\n{out}", keys.len());
    }
}
