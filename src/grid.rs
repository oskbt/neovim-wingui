//! ext_linegrid のグリッド状態と redraw イベントの適用。

use crate::rpc::map_get;
use rmpv::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rgb(pub u32);

#[derive(Clone, Debug, Default)]
pub struct HlAttr {
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub sp: Option<Rgb>,
    pub reverse: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub undercurl: bool,
    pub strikethrough: bool,
}

#[derive(Clone, Debug)]
pub struct Cell {
    pub text: String,
    pub hl: u64,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { text: " ".into(), hl: 0 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ModeInfo {
    pub shape: String, // block / horizontal / vertical
    pub cell_percentage: u64,
    pub attr_id: u64,
    pub name: String,
}

pub struct Grid {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Vec<Cell>>,
    pub cursor: (usize, usize), // (row, col)
    pub hl: HashMap<u64, HlAttr>,
    pub default_fg: Rgb,
    pub default_bg: Rgb,
    pub default_sp: Rgb,
    pub modes: Vec<ModeInfo>,
    pub mode_idx: usize,
    pub mode_name: String,
    pub busy: bool,
    pub title: Option<String>,
    /// ext_tabline: (タブページハンドル, 名前)。ハンドルは msgpack EXT なので Value のまま保持する
    pub tabs: Vec<(Value, String)>,
    pub curtab: Value,
    pub guifont: Option<String>,
    /// guifontwide (空なら本文のフォントのまま)
    pub guifontwide: String,
    /// linespace (px)
    pub linespace: i64,
    /// hl_group_set で知らされた Pmenu 系 (ポップアップメニュー) の属性 ID
    pub pmenu_hl: HashMap<String, u64>,
    pub dirty: bool,
}

impl Default for Grid {
    fn default() -> Self {
        Grid {
            cols: 0,
            rows: 0,
            cells: Vec::new(),
            cursor: (0, 0),
            hl: HashMap::new(),
            default_fg: Rgb(0),
            default_bg: Rgb(0),
            default_sp: Rgb(0),
            modes: Vec::new(),
            mode_idx: 0,
            mode_name: String::new(),
            busy: false,
            title: None,
            guifont: None,
            guifontwide: String::new(),
            linespace: 0,
            pmenu_hl: HashMap::new(),
            dirty: false,
            tabs: Vec::new(),
            curtab: Value::Nil,
        }
    }
}

impl Grid {
    pub fn new() -> Self {
        Grid {
            default_fg: Rgb(0xffffff),
            default_bg: Rgb(0x000000),
            default_sp: Rgb(0xff0000),
            ..Default::default()
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
        self.cells = vec![vec![Cell::default(); cols]; rows];
        self.dirty = true;
    }

    pub fn clear(&mut self) {
        for r in &mut self.cells {
            for c in r.iter_mut() {
                *c = Cell::default();
            }
        }
        self.dirty = true;
    }

    /// redraw 通知 1 回分 (イベント配列) を適用する。flush があれば true。
    pub fn apply_redraw(&mut self, events: &[Value]) -> bool {
        let mut flushed = false;
        for ev in events {
            let arr = match ev {
                Value::Array(a) => a,
                _ => continue,
            };
            let name = arr[0].as_str().unwrap_or("");
            for args in &arr[1..] {
                let a = match args {
                    Value::Array(a) => a,
                    _ => continue,
                };
                match name {
                    "grid_resize" => {
                        let cols = a[1].as_u64().unwrap_or(0) as usize;
                        let rows = a[2].as_u64().unwrap_or(0) as usize;
                        self.resize(cols, rows);
                    }
                    "default_colors_set" => {
                        self.default_fg = Rgb(a[0].as_u64().unwrap_or(0xffffff) as u32);
                        self.default_bg = Rgb(a[1].as_u64().unwrap_or(0) as u32);
                        self.default_sp = Rgb(a[2].as_u64().unwrap_or(0xff0000) as u32);
                        self.dirty = true;
                    }
                    "hl_attr_define" => {
                        let id = a[0].as_u64().unwrap_or(0);
                        let mut h = HlAttr::default();
                        if let Value::Map(m) = &a[1] {
                            let g = |k: &str| map_get(m, k).and_then(|v| v.as_u64()).map(|v| Rgb(v as u32));
                            let b = |k: &str| map_get(m, k).and_then(|v| v.as_bool()).unwrap_or(false);
                            h.fg = g("foreground");
                            h.bg = g("background");
                            h.sp = g("special");
                            h.reverse = b("reverse");
                            h.bold = b("bold");
                            h.italic = b("italic");
                            h.underline = b("underline");
                            h.undercurl = b("undercurl") || b("underdouble") || b("underdotted") || b("underdashed");
                            h.strikethrough = b("strikethrough");
                        }
                        self.hl.insert(id, h);
                    }
                    "grid_line" => {
                        let row = a[1].as_u64().unwrap_or(0) as usize;
                        let mut col = a[2].as_u64().unwrap_or(0) as usize;
                        if row >= self.rows {
                            continue;
                        }
                        let mut hl = 0u64;
                        if let Value::Array(cells) = &a[3] {
                            for c in cells {
                                let c = match c {
                                    Value::Array(c) => c,
                                    _ => continue,
                                };
                                let text = c[0].as_str().unwrap_or("").to_string();
                                if c.len() >= 2 {
                                    hl = c[1].as_u64().unwrap_or(0);
                                }
                                let repeat = if c.len() >= 3 { c[2].as_u64().unwrap_or(1) } else { 1 };
                                for _ in 0..repeat {
                                    if col < self.cols {
                                        self.cells[row][col] = Cell { text: text.clone(), hl };
                                    }
                                    col += 1;
                                }
                            }
                        }
                        self.dirty = true;
                    }
                    "grid_clear" => self.clear(),
                    "grid_cursor_goto" => {
                        let row = a[1].as_u64().unwrap_or(0) as usize;
                        let col = a[2].as_u64().unwrap_or(0) as usize;
                        self.cursor = (row, col);
                        self.dirty = true;
                    }
                    "grid_scroll" => {
                        let top = a[1].as_u64().unwrap_or(0) as usize;
                        let bot = a[2].as_u64().unwrap_or(0) as usize;
                        let left = a[3].as_u64().unwrap_or(0) as usize;
                        let right = a[4].as_u64().unwrap_or(0) as usize;
                        let rows = a[5].as_i64().unwrap_or(0);
                        self.scroll(top, bot, left, right, rows);
                    }
                    "mode_info_set" => {
                        self.modes.clear();
                        if let Value::Array(list) = &a[1] {
                            for m in list {
                                let mut mi = ModeInfo::default();
                                if let Value::Map(m) = m {
                                    mi.shape = map_get(m, "cursor_shape").and_then(|v| v.as_str()).unwrap_or("block").to_string();
                                    mi.cell_percentage = map_get(m, "cell_percentage").and_then(|v| v.as_u64()).unwrap_or(100);
                                    mi.attr_id = map_get(m, "attr_id").and_then(|v| v.as_u64()).unwrap_or(0);
                                    mi.name = map_get(m, "name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                }
                                self.modes.push(mi);
                            }
                        }
                    }
                    "mode_change" => {
                        self.mode_name = a[0].as_str().unwrap_or("").to_string();
                        self.mode_idx = a[1].as_u64().unwrap_or(0) as usize;
                        self.dirty = true;
                    }
                    "busy_start" => self.busy = true,
                    "busy_stop" => self.busy = false,
                    "set_title" => self.title = Some(a[0].as_str().unwrap_or("").to_string()),
                    "option_set" => {
                        if a[0].as_str() == Some("guifont") {
                            let f = a[1].as_str().unwrap_or("").to_string();
                            if !f.is_empty() {
                                self.guifont = Some(f);
                            }
                        } else if a[0].as_str() == Some("guifontwide") {
                            self.guifontwide = a[1].as_str().unwrap_or("").to_string();
                        } else if a[0].as_str() == Some("linespace") {
                            self.linespace = a[1].as_i64().unwrap_or(0);
                        }
                    }
                    "tabline_update" => {
                        self.curtab = a[0].clone();
                        self.tabs.clear();
                        if let Value::Array(list) = &a[1] {
                            for t in list {
                                if let Value::Map(m) = t {
                                    let handle = map_get(m, "tab").cloned().unwrap_or(Value::Nil);
                                    let name = map_get(m, "name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    self.tabs.push((handle, name));
                                }
                            }
                        }
                        self.dirty = true;
                    }
                    "hl_group_set" => {
                        let name = a[0].as_str().unwrap_or("");
                        if name.starts_with("Pmenu") {
                            self.pmenu_hl.insert(name.to_string(), a[1].as_u64().unwrap_or(0));
                        }
                    }
                    "flush" => flushed = true,
                    _ => {}
                }
            }
        }
        flushed
    }

    fn scroll(&mut self, top: usize, bot: usize, left: usize, right: usize, rows: i64) {
        let bot = bot.min(self.rows);
        let right = right.min(self.cols);
        if rows > 0 {
            let n = rows as usize;
            for r in top..bot {
                let src = r + n;
                for c in left..right {
                    self.cells[r][c] = if src < bot { self.cells[src][c].clone() } else { Cell::default() };
                }
            }
        } else if rows < 0 {
            let n = (-rows) as usize;
            for r in (top..bot).rev() {
                for c in left..right {
                    self.cells[r][c] = if r >= top + n { self.cells[r - n][c].clone() } else { Cell::default() };
                }
            }
        }
        self.dirty = true;
    }

    pub fn attr(&self, id: u64) -> HlAttr {
        self.hl.get(&id).cloned().unwrap_or_default()
    }

    /// 実際の描画色 (fg, bg, sp, 属性) を返す。
    pub fn colors(&self, id: u64) -> (Rgb, Rgb, Rgb, HlAttr) {
        let a = self.attr(id);
        let mut fg = a.fg.unwrap_or(self.default_fg);
        let mut bg = a.bg.unwrap_or(self.default_bg);
        let sp = a.sp.unwrap_or(fg);
        if a.reverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        (fg, bg, sp, a)
    }

    /// (row, col) のセルがポップアップメニュー (右クリックメニュー・補完候補) の一部か。
    pub fn is_pmenu(&self, row: i64, col: i64) -> bool {
        if row < 0 || col < 0 {
            return false;
        }
        let Some(c) = self.cells.get(row as usize).and_then(|r| r.get(col as usize)) else { return false };
        c.hl != 0 && self.pmenu_hl.values().any(|&id| id == c.hl)
    }

    pub fn current_mode(&self) -> Option<&ModeInfo> {
        self.modes.get(self.mode_idx)
    }
}

/// 文字を打ち込むモードか (mode_change のモード名。'guicursor' の名前と同じ)。
/// 挿入・置換・コマンドライン (: / ? input() など)・ターミナルと、挿入中の対応括弧表示
pub fn is_input_mode(name: &str) -> bool {
    matches!(name, "insert" | "replace" | "cmdline_normal" | "cmdline_insert" | "cmdline_replace" | "showmatch" | "terminal")
}

/// モードが before から after に変わったとき、IME を切るべきか
/// (打ち込むモードを抜けて、ノーマル・ビジュアルなどのキーをコマンドとして読むモードに入った)。
/// 起動直後 (before が空) は切らない
pub fn leaves_input_mode(before: &str, after: &str) -> bool {
    is_input_mode(before) && !after.is_empty() && !is_input_mode(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(name: &str, args: Vec<Value>) -> Value {
        Value::Array(vec![Value::from(name), Value::Array(args)])
    }

    #[test]
    fn ime_is_closed_only_when_leaving_input_modes() {
        // 挿入・コマンドライン・ターミナルからノーマル・ビジュアルなどへ
        for before in ["insert", "replace", "cmdline_normal", "cmdline_insert", "showmatch", "terminal"] {
            for after in ["normal", "visual", "visual_select", "operator", "more"] {
                assert!(leaves_input_mode(before, after), "{before} -> {after}");
            }
        }
        // 打ち込むモードどうしの行き来や、ノーマル側どうしでは切らない
        assert!(!leaves_input_mode("insert", "cmdline_insert"));
        assert!(!leaves_input_mode("cmdline_normal", "insert"));
        assert!(!leaves_input_mode("insert", "showmatch"));
        assert!(!leaves_input_mode("normal", "visual"));
        assert!(!leaves_input_mode("normal", "insert"));
        assert!(!leaves_input_mode("", "normal"));
        assert!(!leaves_input_mode("insert", ""));
    }

    #[test]
    fn pmenu_cells_are_recognized_from_hl_group_set() {
        let mut g = Grid::new();
        g.resize(4, 2);
        g.apply_redraw(&[
            ev("hl_group_set", vec![Value::from("Pmenu"), Value::from(7)]),
            ev("hl_group_set", vec![Value::from("PmenuSel"), Value::from(8)]),
            ev("hl_group_set", vec![Value::from("Normal"), Value::from(9)]),
            ev(
                "grid_line",
                vec![
                    Value::from(1),
                    Value::from(0),
                    Value::from(0),
                    Value::Array(vec![
                        Value::Array(vec![Value::from("a"), Value::from(7)]),
                        Value::Array(vec![Value::from("b"), Value::from(8)]),
                        Value::Array(vec![Value::from("c"), Value::from(9)]),
                    ]),
                ],
            ),
        ]);
        assert!(g.is_pmenu(0, 0));
        assert!(g.is_pmenu(0, 1));
        assert!(!g.is_pmenu(0, 2)); // Normal
        assert!(!g.is_pmenu(0, 3)); // hl 0
        assert!(!g.is_pmenu(1, 0));
        assert!(!g.is_pmenu(-1, 0));
        assert!(!g.is_pmenu(5, 5));
    }
}
