//! Direct2D / DirectWrite によるグリッド描画。

use crate::grid::{Grid, Rgb};
use crate::Bar;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

pub const SCROLLBAR_W: f32 = 10.0;

/// タブバーの描画情報 (レイアウトは App 側で計算する)
pub struct TabDraw {
    pub x0: f32,
    pub x1: f32,
    /// 段の上端・下端 (y)
    pub y0: f32,
    pub y1: f32,
    pub name: String,
    /// タブ番号 (1 始まり)。左上に上付きで描く
    pub number: usize,
    /// タブ名の元の文字列 (フルパス)。ポップアップに出す
    pub full: String,
    /// ポップアップを出すか
    pub tip: bool,
    pub active: bool,
    pub hover: bool,
    pub close_hover: bool,
}

pub struct TabBar {
    /// バー全体の高さ (段数 × row_h)
    pub h: f32,
    /// 1 段の高さ
    pub row_h: f32,
    pub tabs: Vec<TabDraw>,
    /// 新規タブ「+」ボタンの矩形 (x0, x1) とその段の上端 y
    pub plus: (f32, f32),
    pub plus_y: f32,
    pub plus_hover: bool,
    /// タブをドラッグ中の挿入位置の目印 (x, y0, y1)
    pub drop_mark: Option<(f32, f32, f32)>,
}

/// 桁 (x から avail px) に収まらない字形の、描く位置と横の倍率。
/// 字形の送り幅には左右の余白が含まれるので、実際に線のある範囲 (インク) を桁の中央に合わせる。
/// インクが桁に収まるなら縮めず、収まらないぶんだけ縮める (送り幅で縮めるより長体が弱くて済む)
unsafe fn fit_glyph(layout: &IDWriteTextLayout, maxw: f32, x: f32, avail: f32, gw: f32) -> (f32, f32) {
    let (ink_l, ink_w) = match layout.GetOverhangMetrics() {
        Ok(o) => {
            let l = -o.left;
            let r = maxw + o.right;
            if r - l > 1.0 && l > -gw && r < gw * 2.0 { (l, r - l) } else { (0.0, gw) }
        }
        Err(_) => (0.0, gw),
    };
    let s = (avail / ink_w).min(1.0);
    (x + (avail - ink_w * s) / 2.0 - ink_l * s, s)
}

/// 罫線・ブロック要素 (U+2500〜259F) と Powerline の記号。隣の桁の字形とつながるように作られているので、
/// はみ出させたりインクを中央に寄せたりせず、字形の枠を桁の枠にそのまま合わせる
fn joins_cells(text: &str) -> bool {
    matches!(text.chars().next().map(|c| c as u32), Some(0x2500..=0x259F | 0xE0B0..=0xE0BF))
}

/// 文字を描くときのオプション。カラーフォント (絵文字) は色付きで描く。指定しないと単色の輪郭になる
const TEXT_COLOR: D2D1_DRAW_TEXT_OPTIONS = D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
const TEXT_CLIP: D2D1_DRAW_TEXT_OPTIONS = D2D1_DRAW_TEXT_OPTIONS(D2D1_DRAW_TEXT_OPTIONS_CLIP.0 | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT.0);

#[derive(Clone)]
pub struct FontSpec {
    pub name: String,
    pub pt: f32,
}

impl FontSpec {
    /// "A:h12,B:h12" のカンマ区切りを候補の列として解釈する (空なら default 1 つ)。
    pub fn parse_list(s: &str, default: &FontSpec) -> Vec<FontSpec> {
        let v: Vec<FontSpec> = s.split(',').filter(|e| !e.trim().is_empty()).map(|e| Self::parse(e, default)).collect();
        if v.is_empty() { vec![Self::parse("", default)] } else { v }
    }

    /// "Myrica M:h12" 形式 (カンマ区切りは先頭のみ) を解釈する。
    pub fn parse(s: &str, default: &FontSpec) -> FontSpec {
        let first = s.split(',').next().unwrap_or("").trim();
        if first.is_empty() {
            return FontSpec { name: default.name.clone(), pt: default.pt };
        }
        let mut parts = first.split(':');
        let name = parts.next().unwrap_or("").replace('_', " ");
        let mut pt = default.pt;
        for p in parts {
            if let Some(h) = p.strip_prefix('h') {
                if let Ok(v) = h.parse::<f32>() {
                    pt = v;
                }
            }
        }
        FontSpec { name: if name.is_empty() { default.name.clone() } else { name }, pt }
    }
}

pub struct Renderer {
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    rt: Option<ID2D1HwndRenderTarget>,
    brush: Option<ID2D1SolidColorBrush>,
    formats: [IDWriteTextFormat; 4], // normal, bold, italic, bold+italic
    /// タブ番号用の小さいフォント (本文の 0.65 倍)
    small: IDWriteTextFormat,
    pub cell_w: f32,
    pub cell_h: f32,
    pub baseline: f32,
    pub font: FontSpec,
    pub dpi: f32,
    /// 行の間に足す px (linespace)
    pub linespace: f32,
    /// 全角文字のフォント (guifontwide)。NUL 終端
    wide: Option<Vec<u16>>,
    /// 本文のフォントでは全角幅だが、別のフォントなら 1 桁に収まる文字 (Ā など) → narrow_fonts の番号。
    /// メモ帳 (Consolas) で半角に見える文字は半角のまま出す
    narrow: std::collections::HashMap<u32, u8>,
    /// narrow で使うフォント名。NUL 終端
    narrow_fonts: Vec<Vec<u16>>,
    pub wide_name: Option<String>,
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn color(c: Rgb) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((c.0 >> 16) & 0xff) as f32 / 255.0,
        g: ((c.0 >> 8) & 0xff) as f32 / 255.0,
        b: (c.0 & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

impl Renderer {
    /// 既定フォントがなければこの順に代替する
    pub const FALLBACK_FONTS: [&'static str; 3] = ["Consolas", "Courier New", "MS Gothic"];

    pub fn new(font: FontSpec, dpi: f32) -> windows::core::Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut font = font;
            if !Self::family_exists(&dw, &font.name) {
                if let Some(alt) = Self::FALLBACK_FONTS.iter().find(|n| Self::family_exists(&dw, n)) {
                    font.name = alt.to_string();
                }
            }
            let (formats, cell_w, cell_h, baseline) = Self::make_formats(&dw, &font, dpi, 0.0)?;
            let small = Self::make_small(&dw, &font, dpi)?;
            Ok(Renderer { d2d, dw, rt: None, brush: None, formats, small, cell_w, cell_h, baseline, font, dpi, linespace: 0.0, wide: None, narrow: Default::default(), narrow_fonts: Vec::new(), wide_name: None })
        }
    }

    /// システムのフォントコレクションにそのファミリー名があるか
    unsafe fn family_exists(dw: &IDWriteFactory, name: &str) -> bool {
        let mut coll: Option<IDWriteFontCollection> = None;
        if dw.GetSystemFontCollection(&mut coll, false).is_err() {
            return true; // 判定できなければ DirectWrite の代替に任せる
        }
        let Some(coll) = coll else { return true };
        let wide = to_wide(name);
        let mut idx = 0u32;
        let mut exists = windows::Win32::Foundation::BOOL(0);
        coll.FindFamilyName(PCWSTR(wide.as_ptr()), &mut idx, &mut exists).is_ok() && exists.as_bool()
    }

    pub fn font_exists(&self, name: &str) -> bool {
        unsafe { Self::family_exists(&self.dw, name) }
    }

    unsafe fn make_small(dw: &IDWriteFactory, font: &FontSpec, dpi: f32) -> windows::core::Result<IDWriteTextFormat> {
        let px = font.pt * dpi / 72.0 * 0.65;
        let name = to_wide(&font.name);
        let f = dw.CreateTextFormat(
            PCWSTR(name.as_ptr()),
            None,
            DWRITE_FONT_WEIGHT_BOLD,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            px,
            w!("ja-jp"),
        )?;
        f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(f)
    }

    unsafe fn make_formats(
        dw: &IDWriteFactory,
        font: &FontSpec,
        dpi: f32,
        linespace: f32,
    ) -> windows::core::Result<([IDWriteTextFormat; 4], f32, f32, f32)> {
        let px = font.pt * dpi / 72.0;
        let name = to_wide(&font.name);
        let mk = |weight, style| -> windows::core::Result<IDWriteTextFormat> {
            let f = dw.CreateTextFormat(
                PCWSTR(name.as_ptr()),
                None,
                weight,
                style,
                DWRITE_FONT_STRETCH_NORMAL,
                px,
                w!("ja-jp"),
            )?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            Ok(f)
        };
        let normal = mk(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL)?;
        // セル寸法を "W" のレイアウトから求める
        let probe = dw.CreateTextLayout(&to_wide("W")[..1], &normal, 1000.0, 1000.0)?;
        let mut m = DWRITE_TEXT_METRICS::default();
        probe.GetMetrics(&mut m)?;
        let mut lm = [DWRITE_LINE_METRICS::default(); 1];
        let mut n = 0u32;
        let _ = probe.GetLineMetrics(Some(&mut lm), &mut n);
        let cell_w = m.widthIncludingTrailingWhitespace.ceil();
        // ベースラインを切り上げると下側 (ディセンダ) の余地が 1px 足りなくなり g や j の下が
        // 切れることがあるので、上下それぞれを切り上げてから足す
        // linespace は gvim と同じく半分を上に、残りを下に足す
        let ls = linespace.max(0.0).round();
        let baseline = lm[0].baseline.ceil() + (ls / 2.0).floor();
        let descent = (m.height - lm[0].baseline).ceil();
        let cell_h = baseline + descent + (ls - (ls / 2.0).floor());
        let formats = [
            normal,
            mk(DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_NORMAL)?,
            mk(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_ITALIC)?,
            mk(DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_STYLE_ITALIC)?,
        ];
        for f in &formats {
            f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, cell_h, baseline)?;
        }
        Ok((formats, cell_w, cell_h, baseline))
    }

    /// 文字列の表示幅 (px)
    #[allow(dead_code)]
    pub fn measure(&self, text: &str) -> f32 {
        unsafe {
            let wide: Vec<u16> = text.encode_utf16().collect();
            if let Ok(layout) = self.dw.CreateTextLayout(&wide, &self.formats[0], 100000.0, self.cell_h) {
                let mut m = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut m).is_ok() {
                    return m.widthIncludingTrailingWhitespace;
                }
            }
            0.0
        }
    }

    /// 字形の送り幅が 2 桁ぶん近くある文字の範囲 (CJK など、もともと 2 桁の範囲は調べない)。
    /// 6 万字ほどレイアウトを作るので 1 秒前後かかる。別スレッドで呼ぶこと
    pub fn set_narrow(&mut self, fonts: &[String], map: Vec<(u32, u8)>) {
        self.narrow_fonts = fonts.iter().map(|f| to_wide(f)).collect();
        self.narrow = map.into_iter().collect();
    }

    /// 字形が 1 桁からはみ出す文字を調べる。alts (別のフォントの候補) のどれかなら 1 桁に収まる文字は
    /// (文字, alts の番号) で返し、どれでも収まらない文字は範囲で返す
    pub fn scan_glyphs(&self, alts: &[String]) -> (Vec<(u32, u32)>, Vec<(u32, u8)>) {
        const SCAN: [(u32, u32); 9] = [
            (0xA0, 0x10FF),
            (0x1160, 0x2E7F),
            (0xA4D0, 0xABFF),
            (0xD7B0, 0xD7FF),
            (0xFB00, 0xFE2F),
            (0xFE50, 0xFEFF),
            (0xFF61, 0xFFDF),
            (0x1D400, 0x1D7FF),
            (0x1F000, 0x1FAFF),
        ];
        let alts: Vec<Vec<u16>> = alts.iter().map(|a| to_wide(a)).collect();
        let mut narrow: Vec<(u32, u8)> = Vec::new();
        let mut out: Vec<(u32, u32)> = Vec::new();
        for (a, b) in SCAN {
            for cp in a..=b {
                // 点字はプラグインがグラフに使う。1 桁に縮めても読めるので 1 桁のままにする
                if (0x2800..=0x28FF).contains(&cp) {
                    continue;
                }
                let Some(ch) = char::from_u32(cp) else { continue };
                let mut buf = [0u16; 2];
                let w = ch.encode_utf16(&mut buf);
                let wide = unsafe {
                    let Ok(l) = self.dw.CreateTextLayout(w, &self.formats[0], 1000.0, 1000.0) else { continue };
                    let mut m = DWRITE_TEXT_METRICS::default();
                    l.GetMetrics(&mut m).is_ok() && m.widthIncludingTrailingWhitespace >= self.cell_w * 1.2
                };
                let alt = wide.then(|| {
                    alts.iter().position(|name| unsafe {
                        let Ok(l) = self.dw.CreateTextLayout(w, &self.formats[0], 1000.0, 1000.0) else { return false };
                        let _ = l.SetFontFamilyName(PCWSTR(name.as_ptr()), DWRITE_TEXT_RANGE { startPosition: 0, length: w.len() as u32 });
                        let mut m = DWRITE_TEXT_METRICS::default();
                        l.GetMetrics(&mut m).is_ok() && m.widthIncludingTrailingWhitespace <= self.cell_w * 1.15
                    })
                }).flatten();
                if let Some(k) = alt {
                    narrow.push((cp, k as u8));
                } else if wide {
                    match out.last_mut() {
                        Some(last) if last.1 + 1 == cp => last.1 = cp,
                        _ => out.push((cp, cp)),
                    }
                }
            }
        }
        (out, narrow)
    }

    pub fn set_font(&mut self, font: FontSpec, dpi: f32) -> windows::core::Result<()> {
        unsafe {
            let (formats, w, h, b) = Self::make_formats(&self.dw, &font, dpi, self.linespace)?;
            self.small = Self::make_small(&self.dw, &font, dpi)?;
            self.formats = formats;
            self.cell_w = w;
            self.cell_h = h;
            self.baseline = b;
            self.font = font;
            self.dpi = dpi;
        }
        Ok(())
    }

    /// 行間を変える (セルの高さが変わる)
    pub fn set_linespace(&mut self, ls: f32) -> windows::core::Result<()> {
        if ls == self.linespace {
            return Ok(());
        }
        self.linespace = ls;
        self.set_font(self.font.clone(), self.dpi)
    }

    /// 全角文字のフォント (None なら本文のフォントのまま)
    pub fn set_wide_font(&mut self, name: Option<String>) {
        self.wide = name.as_ref().map(|n| to_wide(n));
        self.wide_name = name;
    }

    /// guifontwide: row[start..end] を並べたレイアウトのうち、全角 (2 セル) の文字だけ wide のフォントにする
    unsafe fn apply_wide(&self, layout: &IDWriteTextLayout, row: &[crate::grid::Cell], start: usize, end: usize) {
        let mut off = 0u32;
        for i in start..end {
            let t = &row[i].text;
            let n = t.encode_utf16().count() as u32;
            if n > 1 && (t.contains('\u{FE0F}') || t.contains('\u{20E3}')) {
                // 絵文字として描く指定のある組み合わせ (1️⃣ など)。先頭がふつうの文字だと本文のフォントで
                // 描かれて枠だけになるので、絵文字フォントを指定する
                let _ = layout.SetFontFamilyName(windows::core::w!("Segoe UI Emoji"), DWRITE_TEXT_RANGE { startPosition: off, length: n });
            } else if let Some(k) = (!(i + 1 < row.len() && row[i + 1].text.is_empty()))
                .then(|| t.chars().next().and_then(|c| self.narrow.get(&(c as u32))))
                .flatten()
            {
                if let Some(name) = self.narrow_fonts.get(*k as usize) {
                    let _ = layout.SetFontFamilyName(PCWSTR(name.as_ptr()), DWRITE_TEXT_RANGE { startPosition: off, length: n });
                }
            } else if let Some(name) = &self.wide {
                if n > 0 && i + 1 < row.len() && row[i + 1].text.is_empty() {
                    let _ = layout.SetFontFamilyName(PCWSTR(name.as_ptr()), DWRITE_TEXT_RANGE { startPosition: off, length: n });
                }
            }
            off += n;
        }
    }

    fn ensure_rt(&mut self, hwnd: HWND, w: u32, h: u32) -> windows::core::Result<()> {
        unsafe {
            if self.rt.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width: w.max(1), height: h.max(1) },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                let rt = self.d2d.CreateHwndRenderTarget(&props, &hprops)?;
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
                let brush = rt.CreateSolidColorBrush(&color(Rgb(0)), None)?;
                self.rt = Some(rt);
                self.brush = Some(brush);
            } else {
                let rt = self.rt.as_ref().unwrap();
                let cur = rt.GetPixelSize();
                if cur.width != w || cur.height != h {
                    rt.Resize(&D2D_SIZE_U { width: w.max(1), height: h.max(1) })?;
                }
            }
        }
        Ok(())
    }

    /// 画面全体を描画する。preedit は IME 未確定文字列。
    /// bars: ウィンドウごとのスクロールバー。
    pub fn paint(
        &mut self,
        hwnd: HWND,
        w: u32,
        h: u32,
        grid: &Grid,
        preedit: &str,
        bars: &[Bar],
        tabbar: &TabBar,
        sel: Option<((i64, i64), (i64, i64))>,
        notice: &[&str],
    ) {
        if self.ensure_rt(hwnd, w, h).is_err() {
            return;
        }
        let rt = self.rt.clone().unwrap();
        let brush = self.brush.clone().unwrap();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&color(grid.default_bg)));
            let cw = self.cell_w;
            let ch = self.cell_h;

            // タブバー (グリッドの上、tabbar.h px)
            self.paint_tabbar(&rt, &brush, grid, w as f32, tabbar);
            // 以降のグリッド描画はタブバーの分だけ下へずらす
            rt.SetTransform(&windows::Foundation::Numerics::Matrix3x2::translation(0.0, tabbar.h));
            let h = h.saturating_sub(tabbar.h as u32);

            // 同じ hl の連続セルをまとめて描く。行ごとに、先に背景を全部塗ってから文字を描く
            // (1 桁に収まらない字形 (全角幅の改行マークなど) の右半分を、隣の背景で消さないため)
            for (r, row) in grid.cells.iter().enumerate() {
                let y = r as f32 * ch;
                for pass in 0..2 {
                let mut c = 0;
                while c < row.len() {
                    let hl = row[c].hl;
                    let start = c;
                    let mut text = String::new();
                    while c < row.len() && row[c].hl == hl {
                        text.push_str(&row[c].text);
                        c += 1;
                    }
                    let (fg, bg, sp, attr) = grid.colors(hl);
                    let x0 = start as f32 * cw;
                    let x1 = c as f32 * cw;
                    if pass == 0 {
                        if bg != grid.default_bg {
                            brush.SetColor(&color(bg));
                            rt.FillRectangle(&D2D_RECT_F { left: x0, top: y, right: x1, bottom: y + ch }, &brush);
                        }
                        continue;
                    }
                    if !text.trim().is_empty() {
                        let fi = (attr.bold as usize) | ((attr.italic as usize) << 1);
                        let wide: Vec<u16> = text.encode_utf16().collect();
                        if let Ok(layout) = self.dw.CreateTextLayout(&wide, &self.formats[fi], x1 - x0 + cw, ch) {
                            self.apply_wide(&layout, row, start, c);
                            brush.SetColor(&color(fg));
                            // 太字・斜体はフォントによって字幅が通常と違い、1 本で描くと右へずれて
                            // 最後の文字が切れる。実測幅がセル幅×文字数と合わないときは 1 セルずつ置く
                            let mut m = DWRITE_TEXT_METRICS::default();
                            let _ = layout.GetMetrics(&mut m);
                            let expected = (c - start) as f32 * cw;
                            if (m.widthIncludingTrailingWhitespace - expected).abs() > 0.5 {
                                let mut i = start;
                                while i < c {
                                    let cell = &row[i];
                                    if !cell.text.is_empty() && !cell.text.trim().is_empty() {
                                        let wide_cell = i + 1 < row.len() && row[i + 1].text.is_empty();
                                        let span = if wide_cell { 2.0 } else { 1.0 };
                                        let cw16: Vec<u16> = cell.text.encode_utf16().collect();
                                        if let Ok(l) = self.dw.CreateTextLayout(&cw16, &self.formats[fi], cw * (span + 8.0), ch) {
                                            self.apply_wide(&l, row, i, i + 1);
                                            // nvim が割り当てた桁より字形が広い文字 (フォントが全角幅で持っている記号や、
                                            // 代替フォントの文字)。後ろが空白ならそのままはみ出して描き、文字が続くなら
                                            // 桁に収まるよう横に縮める (隣の文字と重ねない)
                                            let mut gm = DWRITE_TEXT_METRICS::default();
                                            let _ = l.GetMetrics(&mut gm);
                                            let avail = cw * span;
                                            let gw = gm.widthIncludingTrailingWhitespace;
                                            let x = i as f32 * cw;
                                            // 後ろに続く空白のぶんまでは、はみ出してよい
                                            let joins = joins_cells(&cell.text);
                                            let avail = if gw > avail + 0.5 && !joins {
                                                let after = i + span as usize;
                                                let need = ((gw - avail) / cw).ceil() as usize;
                                                let free = (after..after + need).take_while(|&k| k >= row.len() || row[k].text == " ").count();
                                                avail + free as f32 * cw
                                            } else {
                                                avail
                                            };
                                            let squeeze = gw > avail + 0.5;
                                            if squeeze {
                                                let (gx, s) = if joins { (x, avail / gw) } else { fit_glyph(&l, cw * (span + 8.0), x, avail, gw) };
                                                rt.SetTransform(&windows::Foundation::Numerics::Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: 1.0, M31: gx * (1.0 - s), M32: tabbar.h });
                                                rt.DrawTextLayout(D2D_POINT_2F { x: gx, y }, &l, &brush, TEXT_COLOR);
                                                rt.SetTransform(&windows::Foundation::Numerics::Matrix3x2::translation(0.0, tabbar.h));
                                            } else {
                                                rt.DrawTextLayout(D2D_POINT_2F { x, y }, &l, &brush, TEXT_CLIP);
                                            }
                                        }
                                    }
                                    i += 1;
                                }
                            } else {
                                rt.DrawTextLayout(
                                    D2D_POINT_2F { x: x0, y },
                                    &layout,
                                    &brush,
                                    TEXT_CLIP,
                                );
                            }
                        }
                    }
                    if attr.underline || attr.undercurl {
                        brush.SetColor(&color(if attr.undercurl { sp } else { fg }));
                        let uy = y + ch - 1.5;
                        rt.FillRectangle(&D2D_RECT_F { left: x0, top: uy, right: x1, bottom: uy + 1.0 }, &brush);
                    }
                    if attr.strikethrough {
                        brush.SetColor(&color(fg));
                        let sy = y + ch * 0.55;
                        rt.FillRectangle(&D2D_RECT_F { left: x0, top: sy, right: x1, bottom: sy + 1.0 }, &brush);
                    }
                }
                }
            }

            // モードレス選択: 前景色を半透明で重ねる
            if let Some(((r0, c0), (r1, c1))) = sel {
                let mut col = color(grid.default_fg);
                col.a = 0.35;
                brush.SetColor(&col);
                for r in r0..=r1 {
                    let from = if r == r0 { c0 } else { 0 } as f32;
                    let to = if r == r1 { (c1 + 1) as f32 } else { grid.cols as f32 };
                    let y = r as f32 * ch;
                    rt.FillRectangle(&D2D_RECT_F { left: from * cw, top: y, right: to * cw, bottom: y + ch }, &brush);
                }
            }

            // カーソル
            let (crow, ccol) = grid.cursor;
            if !grid.busy && crow < grid.rows && ccol < grid.cols && preedit.is_empty() {
                let cell = &grid.cells[crow][ccol];
                let mode = grid.current_mode();
                let shape = mode.map(|m| m.shape.as_str()).unwrap_or("block");
                let pct = mode.map(|m| m.cell_percentage).unwrap_or(100).max(1) as f32 / 100.0;
                let attr_id = mode.map(|m| m.attr_id).unwrap_or(0);
                let (cfg, cbg) = if attr_id != 0 {
                    let (f, b, _, _) = grid.colors(attr_id);
                    (f, b)
                } else {
                    let (f, b, _, _) = grid.colors(cell.hl);
                    (b, f)
                };
                let x = ccol as f32 * cw;
                let y = crow as f32 * ch;
                let wide_cell = ccol + 1 < grid.cols && grid.cells[crow][ccol + 1].text.is_empty();
                let cell_px = if wide_cell { cw * 2.0 } else { cw };
                let rect = match shape {
                    "vertical" => D2D_RECT_F { left: x, top: y, right: x + (cw * pct).max(1.0), bottom: y + ch },
                    "horizontal" => D2D_RECT_F { left: x, top: y + ch - (ch * pct).max(1.0), right: x + cell_px, bottom: y + ch },
                    _ => D2D_RECT_F { left: x, top: y, right: x + cell_px, bottom: y + ch },
                };
                brush.SetColor(&color(cbg));
                rt.FillRectangle(&rect, &brush);
                if shape == "block" && !cell.text.trim().is_empty() {
                    let wide: Vec<u16> = cell.text.encode_utf16().collect();
                    let row = &grid.cells[crow];
                    let (_, _, _, cattr) = grid.colors(cell.hl);
                    let fi = (cattr.bold as usize) | ((cattr.italic as usize) << 1);
                    if let Ok(layout) = self.dw.CreateTextLayout(&wide, &self.formats[fi], cell_px + cw * 8.0, ch) {
                        self.apply_wide(&layout, row, ccol, ccol + 1);
                        // 本文と同じ大きさ・位置で描く (桁からはみ出す字形は、本文と同じだけ縮めるか、はみ出させる)。
                        // 色を変えるのはカーソルの四角の中だけ。カーソルが載っても字の大きさを変えない
                        let mut gm = DWRITE_TEXT_METRICS::default();
                        let _ = layout.GetMetrics(&mut gm);
                        let gw = gm.widthIncludingTrailingWhitespace;
                        let mut avail = cell_px;
                        let joins = joins_cells(&cell.text);
                        if gw > avail + 0.5 && !joins {
                            let after = ccol + if wide_cell { 2 } else { 1 };
                            let need = ((gw - avail) / cw).ceil() as usize;
                            let free = (after..after + need).take_while(|&k| k >= row.len() || row[k].text == " ").count();
                            avail += free as f32 * cw;
                        }
                        brush.SetColor(&color(cfg));
                        rt.PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_ALIASED);
                        if gw > avail + 0.5 {
                            let (gx, s) = if joins { (x, avail / gw) } else { fit_glyph(&layout, cell_px + cw * 8.0, x, avail, gw) };
                            rt.SetTransform(&windows::Foundation::Numerics::Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: 1.0, M31: gx * (1.0 - s), M32: tabbar.h });
                            rt.DrawTextLayout(D2D_POINT_2F { x: gx, y }, &layout, &brush, TEXT_COLOR);
                            rt.SetTransform(&windows::Foundation::Numerics::Matrix3x2::translation(0.0, tabbar.h));
                        } else {
                            rt.DrawTextLayout(D2D_POINT_2F { x, y }, &layout, &brush, TEXT_COLOR);
                        }
                        rt.PopAxisAlignedClip();
                    }
                }
            }

            // IME 未確定文字列をカーソル位置にインライン表示
            if !preedit.is_empty() && crow < grid.rows {
                let x = ccol as f32 * cw;
                let y = crow as f32 * ch;
                let wide: Vec<u16> = preedit.encode_utf16().collect();
                if let Ok(layout) = self.dw.CreateTextLayout(&wide, &self.formats[0], 100000.0, ch) {
                    let mut m = DWRITE_TEXT_METRICS::default();
                    let _ = layout.GetMetrics(&mut m);
                    let pw = m.widthIncludingTrailingWhitespace;
                    brush.SetColor(&color(grid.default_bg));
                    rt.FillRectangle(&D2D_RECT_F { left: x, top: y, right: x + pw, bottom: y + ch }, &brush);
                    brush.SetColor(&color(grid.default_fg));
                    rt.DrawTextLayout(D2D_POINT_2F { x, y }, &layout, &brush, TEXT_COLOR);
                    let uy = y + ch - 1.5;
                    rt.FillRectangle(&D2D_RECT_F { left: x, top: uy, right: x + pw, bottom: uy + 1.0 }, &brush);
                }
            }

            // スクロールバー: bars の座標はクライアント座標なので、グリッド用の平行移動を戻してから描く。
            // トラックはグリッド右端から窓の右端まで (列数の切り捨てで余った px も吸収する)。
            rt.SetTransform(&windows::Foundation::Numerics::Matrix3x2::identity());
            let x0 = grid.cols as f32 * cw;
            let track = blend(grid.default_bg, grid.default_fg, 0.08);
            // トラックはつまみの幅 (SCROLLBAR_W) だけ。列数の端数は背景色で塗り、バーが広く見えないようにする
            brush.SetColor(&color(grid.default_bg));
            rt.FillRectangle(&D2D_RECT_F { left: x0, top: tabbar.h, right: w as f32, bottom: (h as f32) + tabbar.h }, &brush);
            brush.SetColor(&color(track));
            rt.FillRectangle(&D2D_RECT_F { left: x0, top: tabbar.h, right: x0 + SCROLLBAR_W, bottom: (h as f32) + tabbar.h }, &brush);
            for b in bars {
                let inset = 1.0;
                if b.sep {
                    // 区切り列に重ねる場合はその列だけトラック色で塗る。
                    // つかめる状態 (ホバー・幅変更中) なら濃くして、ドラッグで動かせることを見せる
                    let c = if b.sep_hot { blend(grid.default_bg, grid.default_fg, 0.30) } else { track };
                    brush.SetColor(&color(c));
                    rt.FillRectangle(&D2D_RECT_F { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h }, &brush);
                    if !b.scrollable {
                        // スクロールの要らない窓の区切りにはつまみを描かない (全体が幅変更のつかみ)
                        continue;
                    }
                }
                let thumb = blend(grid.default_bg, grid.default_fg, if b.hover { 0.55 } else { 0.35 });
                brush.SetColor(&color(thumb));
                let r = (b.w / 2.0 - inset).max(1.0);
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F { left: b.x + inset, top: b.y + b.thumb_y, right: b.x + b.w - inset, bottom: b.y + b.thumb_y + b.thumb_h },
                        radiusX: r,
                        radiusY: r,
                    },
                    &brush,
                );
            }

            rt.SetTransform(&windows::Foundation::Numerics::Matrix3x2::identity());
            self.paint_tab_tip(&rt, &brush, grid, w as f32, tabbar);
            self.paint_notice(&rt, &brush, grid, w as f32, (h as f32) + tabbar.h, notice);
            if rt.EndDraw(None, None).is_err() {
                self.rt = None;
                self.brush = None;
            }
        }
    }
}

impl Renderer {
    unsafe fn paint_tabbar(&self, rt: &ID2D1HwndRenderTarget, brush: &ID2D1SolidColorBrush, grid: &Grid, w: f32, tb: &TabBar) {
        let bg = grid.default_bg;
        let fg = grid.default_fg;
        let bar = blend(bg, fg, 0.10);
        brush.SetColor(&color(bar));
        rt.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: tb.h }, brush);
        let pad_top = 4.0;
        let radius = 6.0;
        let rh = tb.row_h;
        for t in &tb.tabs {
            // 上だけ角丸: 下へはみ出した角丸矩形を段の範囲でクリップする
            rt.PushAxisAlignedClip(&D2D_RECT_F { left: t.x0, top: t.y0, right: t.x1, bottom: t.y1 }, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let fill = if t.active { bg } else if t.hover { blend(bar, fg, 0.16) } else { blend(bar, fg, 0.05) };
            brush.SetColor(&color(fill));
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: t.x0, top: t.y0 + pad_top, right: t.x1, bottom: t.y1 + radius },
                    radiusX: radius,
                    radiusY: radius,
                },
                brush,
            );
            rt.PopAxisAlignedClip();
            // 番号: 左上に小さく、タブの上辺から少し飛び出す
            let num: Vec<u16> = t.number.to_string().encode_utf16().collect();
            let mut num_w = 0.0;
            if let Ok(nl) = self.dw.CreateTextLayout(&num, &self.small, 100.0, rh) {
                let mut nm = DWRITE_TEXT_METRICS::default();
                let _ = nl.GetMetrics(&mut nm);
                num_w = nm.widthIncludingTrailingWhitespace;
                brush.SetColor(&color(blend(bar, fg, if t.active { 0.85 } else { 0.5 })));
                rt.DrawTextLayout(D2D_POINT_2F { x: t.x0 + 6.0, y: t.y0 + 1.0 }, &nl, brush, TEXT_COLOR);
            }
            // 名前 (番号と × の分を空けて切り詰め)
            let text_x0 = t.x0 + 6.0 + num_w + 4.0;
            let text_x1 = t.x1 - 26.0;
            let wide: Vec<u16> = t.name.encode_utf16().collect();
            if let Ok(layout) = self.dw.CreateTextLayout(&wide, &self.formats[0], (text_x1 - text_x0).max(1.0), self.cell_h) {
                let _ = layout.SetTrimming(
                    &DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 },
                    None,
                );
                brush.SetColor(&color(if t.active { fg } else { blend(bar, fg, 0.6) }));
                let ty = t.y0 + pad_top + ((rh - pad_top) - self.cell_h) / 2.0 + 1.0;
                rt.DrawTextLayout(D2D_POINT_2F { x: text_x0, y: ty }, &layout, brush, TEXT_CLIP);
            }
            // 閉じる ×
            let cx = t.x1 - 15.0;
            let cy = t.y0 + pad_top + (rh - pad_top) / 2.0;
            if t.close_hover {
                brush.SetColor(&color(blend(bar, fg, 0.3)));
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: cx - 9.0, top: cy - 9.0, right: cx + 9.0, bottom: cy + 9.0 }, radiusX: 4.0, radiusY: 4.0 },
                    brush,
                );
            }
            brush.SetColor(&color(blend(bar, fg, if t.close_hover { 0.95 } else if t.active { 0.7 } else { 0.45 })));
            let d = 3.5;
            rt.DrawLine(D2D_POINT_2F { x: cx - d, y: cy - d }, D2D_POINT_2F { x: cx + d, y: cy + d }, brush, 1.2, None);
            rt.DrawLine(D2D_POINT_2F { x: cx - d, y: cy + d }, D2D_POINT_2F { x: cx + d, y: cy - d }, brush, 1.2, None);
        }
        // 新規タブ +
        let (px0, px1) = tb.plus;
        let py = tb.plus_y;
        let cx = (px0 + px1) / 2.0;
        let cy = py + pad_top + (rh - pad_top) / 2.0;
        if tb.plus_hover {
            brush.SetColor(&color(blend(bar, fg, 0.16)));
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: px0, top: py + pad_top + 2.0, right: px1, bottom: py + rh - 2.0 }, radiusX: 4.0, radiusY: 4.0 },
                brush,
            );
        }
        brush.SetColor(&color(blend(bar, fg, if tb.plus_hover { 0.9 } else { 0.6 })));
        let d = 5.0;
        rt.DrawLine(D2D_POINT_2F { x: cx - d, y: cy }, D2D_POINT_2F { x: cx + d, y: cy }, brush, 1.4, None);
        rt.DrawLine(D2D_POINT_2F { x: cx, y: cy - d }, D2D_POINT_2F { x: cx, y: cy + d }, brush, 1.4, None);
        // ドラッグ中のタブの挿入位置
        if let Some((x, y0, y1)) = tb.drop_mark {
            brush.SetColor(&color(fg));
            rt.FillRectangle(&D2D_RECT_F { left: x - 1.5, top: y0 + pad_top, right: x + 1.5, bottom: y1 - 2.0 }, brush);
        }
    }

    /// ホバー中のタブのフルパスを、そのタブの下にポップアップで描く (グリッドの上に重ねる)
    pub unsafe fn paint_tab_tip(&self, rt: &ID2D1HwndRenderTarget, brush: &ID2D1SolidColorBrush, grid: &Grid, w: f32, tb: &TabBar) {
        let Some(t) = tb.tabs.iter().find(|t| t.tip) else { return };
        let bg = grid.default_bg;
        let fg = grid.default_fg;
        let pad = 6.0;
        let wide: Vec<u16> = t.full.encode_utf16().collect();
        let Ok(layout) = self.dw.CreateTextLayout(&wide, &self.formats[0], 100000.0, self.cell_h) else { return };
        let mut m = DWRITE_TEXT_METRICS::default();
        let _ = layout.GetMetrics(&mut m);
        let tw = m.widthIncludingTrailingWhitespace + pad * 2.0;
        let th = self.cell_h + pad * 2.0;
        // タブの左端に合わせ、窓の右端からはみ出すなら左へ寄せる
        let x0 = t.x0.min(w - tw - 4.0).max(0.0);
        let y0 = t.y1 + 2.0;
        let rect = D2D_RECT_F { left: x0, top: y0, right: x0 + tw, bottom: y0 + th };
        brush.SetColor(&color(blend(bg, fg, 0.12)));
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 4.0, radiusY: 4.0 }, brush);
        brush.SetColor(&color(blend(bg, fg, 0.35)));
        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 4.0, radiusY: 4.0 }, brush, 1.0, None);
        brush.SetColor(&color(fg));
        rt.DrawTextLayout(D2D_POINT_2F { x: x0 + pad, y: y0 + pad }, &layout, brush, TEXT_CLIP);
    }
}

impl Renderer {
    /// 窓の中央に、枠で囲んだお知らせ (起動中の表示など) を描く。lines が空なら何もしない
    unsafe fn paint_notice(&self, rt: &ID2D1HwndRenderTarget, brush: &ID2D1SolidColorBrush, grid: &Grid, w: f32, h: f32, lines: &[&str]) {
        if lines.is_empty() {
            return;
        }
        let (bg, fg) = (grid.default_bg, grid.default_fg);
        let pad = 14.0;
        let layouts: Vec<_> = lines
            .iter()
            .filter_map(|l| {
                let wide: Vec<u16> = l.encode_utf16().collect();
                let layout = self.dw.CreateTextLayout(&wide, &self.formats[0], 100000.0, self.cell_h).ok()?;
                let mut m = DWRITE_TEXT_METRICS::default();
                let _ = layout.GetMetrics(&mut m);
                Some((layout, m.widthIncludingTrailingWhitespace))
            })
            .collect();
        let tw = layouts.iter().map(|l| l.1).fold(0.0f32, f32::max) + pad * 2.0;
        let th = self.cell_h * layouts.len() as f32 + pad * 2.0;
        let x0 = ((w - tw) / 2.0).max(0.0);
        let y0 = ((h - th) / 2.0).max(0.0);
        let rect = D2D_RECT_F { left: x0, top: y0, right: x0 + tw, bottom: y0 + th };
        brush.SetColor(&color(blend(bg, fg, 0.08)));
        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 6.0, radiusY: 6.0 }, brush);
        brush.SetColor(&color(blend(bg, fg, 0.30)));
        rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: 6.0, radiusY: 6.0 }, brush, 1.0, None);
        for (i, (layout, _)) in layouts.iter().enumerate() {
            // 2 行目以降 (補足) は薄く
            brush.SetColor(&color(if i == 0 { fg } else { blend(bg, fg, 0.65) }));
            let y = y0 + pad + self.cell_h * i as f32;
            rt.DrawTextLayout(D2D_POINT_2F { x: x0 + pad, y }, layout, brush, TEXT_COLOR);
        }
    }
}

pub fn blend(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let ch = |sh: u32| {
        let x = ((a.0 >> sh) & 0xff) as f32;
        let y = ((b.0 >> sh) & 0xff) as f32;
        ((x + (y - x) * t).round() as u32).min(255)
    };
    Rgb((ch(16) << 16) | (ch(8) << 8) | ch(0))
}

#[cfg(test)]
mod width_census {
    use super::*;

    /// 調査用: nvim の桁数 (WG_WIDTHS_IN の "コードポイント 桁数" の行) と、実際に描かれる字形の幅を比べる。
    /// cargo test --release --bins width_census -- --ignored
    #[test]
    #[ignore]
    fn compare() {
        let Ok(input) = std::env::var("WG_WIDTHS_IN") else { return };
        let font = std::env::var("WG_FONT").unwrap_or_else(|_| "Myrica M".into());
        let r = Renderer::new(FontSpec { name: font, pt: 12.0 }, 96.0).unwrap();
        let mut out = String::new();
        for line in std::fs::read_to_string(&input).unwrap().lines() {
            let mut it = line.split(' ');
            let cp: u32 = it.next().unwrap().parse().unwrap();
            let nw: u32 = it.next().unwrap().parse().unwrap();
            let Some(ch) = char::from_u32(cp) else { continue };
            let w: Vec<u16> = ch.to_string().encode_utf16().collect();
            let width = unsafe {
                let l = r.dw.CreateTextLayout(&w, &r.formats[0], 1000.0, 1000.0).unwrap();
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m).unwrap();
                let o = l.GetOverhangMetrics().unwrap();
                // インクの右端 (レイアウト幅 1000 からのはみ出し量で求める) と送り幅の大きいほう
                (m.widthIncludingTrailingWhitespace).max(1000.0 + o.right)
            };
            out.push_str(&format!("{cp} {nw} {:.2}\n", width / r.cell_w));
        }
        std::fs::write(std::env::var("WG_WIDTHS_OUT").unwrap(), out).unwrap();
    }
}
