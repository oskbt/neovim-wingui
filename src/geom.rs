//! 画面の幾何計算 (グリッドの大きさ・セル位置・スクロールバー・区切り・窓の吸着・起動位置)。
//! Win32 や描画から切り離した純粋な関数にして、単体テストできるようにしてある。

use crate::render::SCROLLBAR_W;

/// nvim 側の各ウィンドウの位置とスクロール情報 (autocmd + rpcnotify で受け取る)
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct WinInfo {
    pub id: i64,
    pub row: i64,
    pub col: i64,
    pub width: i64,
    pub height: i64,
    pub topline: i64,
    pub total: i64,
    /// 自分のステータス行があるか (laststatus が 0・3 ならない)
    pub status: bool,
}

/// 画面の寸法
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    /// セルの幅・高さ (px)
    pub cw: f32,
    pub ch: f32,
    /// グリッドの上端 (= タブバーの高さ)
    pub top: f32,
    /// nvim のグリッドの列数・行数
    pub cols: i64,
    pub rows: i64,
    /// クライアント領域の高さ
    pub client_h: f32,
}

/// クライアント領域に入るグリッドの (列数, 行数)。右端にはスクロールバーの幅を空ける
pub fn grid_size(client_w: f32, client_h: f32, cw: f32, ch: f32, top: f32) -> (i64, i64) {
    let gw = (client_w - SCROLLBAR_W).max(cw);
    let cols = (gw / cw).floor().max(1.0) as i64;
    let gh = (client_h - top).max(ch);
    let rows = (gh / ch).floor().max(1.0) as i64;
    (cols, rows)
}

/// px 位置の画面セル (行, 列)。グリッドの外はグリッドの端に寄せる
pub fn cell_at(m: &Metrics, x: i32, y: i32) -> (i64, i64) {
    let col = (x as f32 / m.cw).floor() as i64;
    let row = ((y as f32 - m.top) / m.ch).floor() as i64;
    (row.clamp(0, (m.rows - 1).max(0)), col.clamp(0, (m.cols - 1).max(0)))
}

/// スクロールバー 1 本の位置 (px) と、つまみ (bar.y からの相対)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BarGeom {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub thumb_y: f32,
    pub thumb_h: f32,
    /// 区切り列 (縦分割の境目) に重ねたバーか
    pub sep: bool,
    /// スクロールできる (行数が窓の高さを超える) か
    pub scrollable: bool,
    /// wins の何番目のウィンドウか
    pub win: usize,
}

/// 全ウィンドウ分のスクロールバー。
/// 右端に接するウィンドウは外側の余白 (グリッドのすぐ右) に、それ以外は右隣の区切り列に重ねる。
pub fn bars(wins: &[WinInfo], m: &Metrics) -> Vec<BarGeom> {
    let mut out = Vec::new();
    for (i, w) in wins.iter().enumerate() {
        if w.height <= 0 {
            continue;
        }
        let y = w.row as f32 * m.ch + m.top;
        // 下に別のウィンドウがなければ、ステータス行・コマンドライン・余りの px も含めて窓の下端まで伸ばす。
        // 横分割の上側なら、自分のステータス行も含めて下のウィンドウが始まる行まで伸ばす
        let below = wins
            .iter()
            .filter(|o| o.id != w.id && o.row >= w.row + w.height && o.col < w.col + w.width && o.col + o.width > w.col)
            .map(|o| o.row)
            .min();
        let (x, bw) = if w.col + w.width >= m.cols {
            (m.cols as f32 * m.cw, SCROLLBAR_W)
        } else {
            ((w.col + w.width) as f32 * m.cw, m.cw)
        };
        let h = match below {
            Some(r) => (r - w.row) as f32 * m.ch,
            // 区切り列に重ねるバーは、区切りの終わり (自分のステータス行) まで。その下はコマンドライン
            // (laststatus=3 なら全体のステータス行) で、そこまで伸ばすと文字に線が重なる
            None if bw < SCROLLBAR_W => (w.height + w.status as i64) as f32 * m.ch,
            None => m.client_h - y,
        };
        let (thumb_y, thumb_h) = thumb(w, h);
        out.push(BarGeom {
            x,
            y,
            w: bw,
            h,
            thumb_y,
            thumb_h,
            sep: bw < SCROLLBAR_W,
            scrollable: w.total > w.height && w.height > 0,
            win: i,
        });
    }
    out
}

/// つまみの (上端, 長さ)。最小 24px、スクロール不要ならトラック全体
pub fn thumb(w: &WinInfo, track_h: f32) -> (f32, f32) {
    if w.total <= 0 || w.height <= 0 || w.total <= w.height {
        return (0.0, track_h);
    }
    let len = (track_h * w.height as f32 / w.total as f32).max(24.0).min(track_h);
    let max_top = (w.total - w.height + 1).max(1);
    let frac = if max_top > 1 { (w.topline - 1) as f32 / (max_top - 1) as f32 } else { 0.0 };
    (frac.clamp(0.0, 1.0) * (track_h - len), len)
}

/// つまみ上端 (bar 相対 px) から topline を求める
pub fn topline_from_thumb(w: &WinInfo, bar: &BarGeom, ty: f32) -> i64 {
    let max_top = (w.total - w.height + 1).max(1);
    let span = (bar.h - bar.thumb_h).max(1.0);
    let frac = (ty / span).clamp(0.0, 1.0);
    (1.0 + frac * (max_top - 1) as f32).round() as i64
}

/// (x, y) にあるバー。区切り列の細いバーは左右 3px の余裕を持たせて当たり判定する
pub fn bar_at(bars: &[BarGeom], x: i32, y: i32) -> Option<BarGeom> {
    let (xf, yf) = (x as f32, y as f32);
    bars.iter().copied().find(|b| {
        let tol = if b.sep { 3.0 } else { 0.0 };
        xf >= b.x - tol && xf < b.x + b.w + tol && yf >= b.y && yf < b.y + b.h
    })
}

/// 区切り列のバーで、その位置を押すと幅変更になるか (つまみの外、またはスクロール不要)
pub fn sep_resizable_at(bar: &BarGeom, y: i32) -> bool {
    let yf = y as f32 - bar.y;
    bar.sep && (!bar.scrollable || yf < bar.thumb_y || yf >= bar.thumb_y + bar.thumb_h)
}

/// 区切り列 (縦分割の境目) の画面セル。当たり判定は列の外側にも余裕があるので列に寄せる
pub fn sep_cell(wins: &[WinInfo], m: &Metrics, bar: &BarGeom, y: i32) -> (i64, i64) {
    let w = &wins[bar.win];
    (cell_at(m, 0, y).0, w.col + w.width)
}

/// グリッドの右の余白 (スクロールバー側) か
pub fn in_margin(m: &Metrics, x: i32) -> bool {
    x as f32 >= m.cols as f32 * m.cw
}

/// 横分割の境目 (上のウィンドウのステータス行で、下に別のウィンドウがある) の上か
pub fn on_hsep(wins: &[WinInfo], m: &Metrics, x: i32, y: i32) -> bool {
    if (y as f32) < m.top || in_margin(m, x) {
        return false;
    }
    let (r, c) = cell_at(m, x, y);
    wins.iter().any(|w| {
        w.row + w.height == r
            && c >= w.col
            && c < w.col + w.width
            && wins.iter().any(|o| o.row == r + 1 && o.col < w.col + w.width && o.col + o.width > w.col)
    })
}

/// ドラッグでのリサイズ中: クライアント幅を「セル幅の倍数 + スクロールバー幅」、
/// 高さを「タブバー + セル高の倍数」に吸着させた大きさ (最小 10 列 × 3 行)
pub fn snap_client(client_w: i32, client_h: i32, cw: f32, ch: f32, top: f32) -> (i32, i32) {
    let cols = ((client_w as f32 - SCROLLBAR_W) / cw).floor().max(10.0) as i32;
    let rows = ((client_h as f32 - top) / ch).floor().max(3.0) as i32;
    ((cols as f32 * cw + SCROLLBAR_W) as i32, (rows as f32 * ch + top) as i32)
}

/// columns × lines 文字が入るクライアント領域の大きさ (snap_client と同じ形: 列 + スクロールバー、タブバー + 行)
pub fn client_for(cols: u32, rows: u32, cw: f32, ch: f32, top: f32) -> (i32, i32) {
    ((cols as f32 * cw + SCROLLBAR_W).ceil() as i32, (rows as f32 * ch + top).ceil() as i32)
}

/// 窓 (x, y, w, h) のタイトルバーが作業領域 (left, top, right, bottom) に十分見えていなければ、
/// 作業領域内へ移す (大きすぎれば作業領域の大きさまで縮める)
pub fn fit_rect(r: (i32, i32, i32, i32), work: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let (mut x, mut y, mut w, mut h) = r;
    let (wl, wt, wr, wb) = work;
    // タイトルバー (上端 30px) が作業領域と 100px 以上重なっていれば掴めるのでそのまま
    let ix = x.max(wl)..(x + w).min(wr);
    let iy = y.max(wt)..(y + 30).min(wb);
    if ix.end - ix.start >= 100.min(w) && iy.end > iy.start {
        return r;
    }
    w = w.min(wr - wl);
    h = h.min(wb - wt);
    x = x.clamp(wl, wr - w);
    y = y.clamp(wt, wb - h);
    (x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CW: f32 = 9.0;
    const CH: f32 = 20.0;
    const TOP: f32 = 34.0;

    fn m(cols: i64, rows: i64) -> Metrics {
        Metrics { cw: CW, ch: CH, top: TOP, cols, rows, client_h: TOP + rows as f32 * CH }
    }

    fn win(id: i64, row: i64, col: i64, width: i64, height: i64, topline: i64, total: i64) -> WinInfo {
        WinInfo { id, row, col, width, height, topline, total, status: true }
    }

    // ===== グリッドの大きさ・セル =====

    #[test]
    fn grid_size_leaves_scrollbar_and_tabbar() {
        let (c, r) = grid_size(80.0 * CW + SCROLLBAR_W, TOP + 24.0 * CH, CW, CH, TOP);
        assert_eq!((c, r), (80, 24));
        // 端数は切り捨て
        let (c, r) = grid_size(80.0 * CW + SCROLLBAR_W + 8.0, TOP + 24.0 * CH + 19.0, CW, CH, TOP);
        assert_eq!((c, r), (80, 24));
        // 極端に小さくても 1x1
        assert_eq!(grid_size(1.0, 1.0, CW, CH, TOP), (1, 1));
    }

    #[test]
    fn cell_at_maps_and_clamps() {
        let mm = m(80, 24);
        assert_eq!(cell_at(&mm, 0, TOP as i32), (0, 0));
        assert_eq!(cell_at(&mm, (CW * 3.5) as i32, (TOP + CH * 2.5) as i32), (2, 3));
        // タブバーの上やグリッドの外は端に寄せる
        assert_eq!(cell_at(&mm, -5, 0), (0, 0));
        assert_eq!(cell_at(&mm, 10_000, 10_000), (23, 79));
    }

    // ===== スクロールバーのつまみ =====

    #[test]
    fn thumb_full_when_not_scrollable() {
        let w = win(1, 0, 0, 80, 20, 1, 10);
        assert_eq!(thumb(&w, 400.0), (0.0, 400.0));
        let w = win(1, 0, 0, 80, 20, 1, 20);
        assert_eq!(thumb(&w, 400.0), (0.0, 400.0));
    }

    #[test]
    fn thumb_top_middle_bottom() {
        // 100 行中 20 行表示、topline 1..=81
        let track = 400.0;
        let top = thumb(&win(1, 0, 0, 80, 20, 1, 100), track);
        assert_eq!(top, (0.0, 80.0));
        let bottom = thumb(&win(1, 0, 0, 80, 20, 81, 100), track);
        assert_eq!(bottom, (320.0, 80.0));
        let mid = thumb(&win(1, 0, 0, 80, 20, 41, 100), track);
        assert_eq!(mid, (160.0, 80.0));
        // 範囲外の topline (折り返しなどで) でもトラックからはみ出さない
        let over = thumb(&win(1, 0, 0, 80, 20, 500, 100), track);
        assert_eq!(over.0 + over.1, track);
    }

    #[test]
    fn thumb_min_length() {
        // 10 万行でもつまみは 24px
        let (_, len) = thumb(&win(1, 0, 0, 80, 20, 1, 100_000), 400.0);
        assert_eq!(len, 24.0);
    }

    #[test]
    fn topline_round_trip() {
        // つまみの位置 → topline → つまみの位置 が一致する
        let mm = m(80, 21);
        for total in [21, 50, 100, 1000, 54321] {
            let w0 = win(1, 0, 0, 80, 20, 1, total);
            let b = bars(&[w0], &mm)[0];
            let max_top = (total - 20 + 1).max(1);
            for t in [1, 2, max_top / 2, max_top - 1, max_top] {
                let t = t.max(1);
                let w = WinInfo { topline: t, ..w0 };
                let (ty, _) = thumb(&w, b.h);
                let back = topline_from_thumb(&w, &b, ty);
                assert!((back - t).abs() <= (max_top / 300).max(1), "total {total} t {t} -> {back}");
            }
            // 上端・下端を越えて引っ張ってもはみ出さない
            assert_eq!(topline_from_thumb(&w0, &b, -100.0), 1);
            assert_eq!(topline_from_thumb(&w0, &b, 1e6), max_top);
        }
    }

    // ===== スクロールバーの配置 =====

    #[test]
    fn single_window_bar_in_outer_margin() {
        let mm = m(80, 24);
        let b = bars(&[win(1, 0, 0, 80, 22, 1, 100)], &mm);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].x, 80.0 * CW);
        assert_eq!(b[0].w, SCROLLBAR_W);
        assert!(!b[0].sep);
        // 下にウィンドウがないので窓の下端まで
        assert_eq!(b[0].y + b[0].h, mm.client_h);
    }

    #[test]
    fn vsplit_left_bar_on_separator_column() {
        // :vsp で 39 列 | 区切り | 40 列
        let mm = m(80, 24);
        let wins = [win(1, 0, 0, 39, 22, 1, 100), win(2, 0, 40, 40, 22, 1, 100)];
        let b = bars(&wins, &mm);
        assert_eq!(b[0].x, 39.0 * CW, "左の窓のバーは区切り列");
        // 区切りのバーは自分のステータス行まで (コマンドラインには掛からない)。ステータス行がなければ窓の高さだけ
        assert_eq!(b[0].y + b[0].h, mm.top + 23.0 * CH);
        let no_status = [WinInfo { status: false, ..wins[0] }, wins[1]];
        assert_eq!(bars(&no_status, &mm)[0].h, 22.0 * CH);
        assert_eq!(b[0].w, CW);
        assert!(b[0].sep);
        assert_eq!(b[1].x, 80.0 * CW, "右の窓は外側");
        assert!(!b[1].sep);
    }

    #[test]
    fn hsplit_top_bar_stops_at_lower_window() {
        // :sp で 上 10 行 + ステータス行 / 下 11 行
        let mm = m(80, 24);
        let wins = [win(1, 0, 0, 80, 10, 1, 100), win(2, 11, 0, 80, 11, 1, 100)];
        let b = bars(&wins, &mm);
        assert_eq!(b[0].h, 11.0 * CH, "上の窓はステータス行込みで下の窓の手前まで");
        assert_eq!(b[1].y, TOP + 11.0 * CH);
        assert_eq!(b[1].y + b[1].h, mm.client_h);
    }

    #[test]
    fn zero_height_window_has_no_bar() {
        let b = bars(&[win(1, 0, 0, 80, 0, 1, 10)], &m(80, 24));
        assert!(b.is_empty());
    }

    // ===== 区切りのドラッグ (幅変更とスクロールの振り分け) =====

    fn vsplit() -> (Vec<WinInfo>, Metrics) {
        (vec![win(1, 0, 0, 39, 22, 1, 100), win(2, 0, 40, 40, 22, 1, 5)], m(80, 24))
    }

    #[test]
    fn separator_hit_has_tolerance() {
        let (wins, mm) = vsplit();
        let b = bars(&wins, &mm);
        let sep_x = (39.0 * CW) as i32;
        let y = (TOP + 5.0 * CH) as i32;
        // 列の左右 3px も当たり
        assert_eq!(bar_at(&b, sep_x - 3, y).map(|b| b.win), Some(0));
        assert_eq!(bar_at(&b, sep_x + CW as i32 + 2, y).map(|b| b.win), Some(0));
        assert_eq!(bar_at(&b, sep_x - 5, y), None);
        // 外側のバーには余裕なし
        let outer = (80.0 * CW) as i32;
        assert_eq!(bar_at(&b, outer - 1, y), None);
        assert_eq!(bar_at(&b, outer, y).map(|b| b.win), Some(1));
    }

    #[test]
    fn separator_off_thumb_resizes_on_thumb_does_not() {
        let (wins, mm) = vsplit();
        let b = bars(&wins, &mm)[0];
        let on_thumb = (b.y + b.thumb_y + b.thumb_h / 2.0) as i32;
        let below_thumb = (b.y + b.thumb_y + b.thumb_h + 5.0) as i32;
        assert!(!sep_resizable_at(&b, on_thumb), "つまみの上は向きで決める");
        assert!(sep_resizable_at(&b, below_thumb), "つまみの外は幅変更");
    }

    #[test]
    fn separator_of_short_file_is_all_resize() {
        // スクロールの要らない窓の区切りは全体が幅変更
        let wins = vec![win(1, 0, 0, 39, 22, 1, 5), win(2, 0, 40, 40, 22, 1, 5)];
        let mm = m(80, 24);
        let b = bars(&wins, &mm)[0];
        assert!(!b.scrollable);
        for dy in [1, 50, 200, 400] {
            assert!(sep_resizable_at(&b, b.y as i32 + dy));
        }
    }

    #[test]
    fn outer_bar_never_resizes() {
        let (wins, mm) = vsplit();
        let b = bars(&wins, &mm)[1];
        assert!(!sep_resizable_at(&b, b.y as i32 + 5));
    }

    #[test]
    fn sep_cell_snaps_to_separator_column() {
        let (wins, mm) = vsplit();
        let b = bars(&wins, &mm)[0];
        // 余裕の 3px 分ずれて押しても区切り列 (39) として nvim に送る
        assert_eq!(sep_cell(&wins, &mm, &b, (TOP + 4.0 * CH + 1.0) as i32), (4, 39));
    }

    #[test]
    fn hsep_detection() {
        let mm = m(80, 24);
        let wins = [win(1, 0, 0, 80, 10, 1, 100), win(2, 11, 0, 80, 11, 1, 100)];
        let y_status = (TOP + 10.0 * CH + 5.0) as i32;
        assert!(on_hsep(&wins, &mm, 100, y_status), "上の窓のステータス行");
        assert!(!on_hsep(&wins, &mm, 100, (TOP + 5.0 * CH) as i32), "本文");
        // 一番下のステータス行は境目ではない
        assert!(!on_hsep(&wins, &mm, 100, (TOP + 22.0 * CH + 5.0) as i32));
        // 右の余白は除く
        assert!(!on_hsep(&wins, &mm, (80.0 * CW) as i32 + 2, y_status));
        // タブバーは除く
        assert!(!on_hsep(&wins, &mm, 100, 5));
    }

    #[test]
    fn hsep_only_where_windows_overlap_horizontally() {
        // 左は上下分割、右は 1 枚: 右側の同じ行はステータス行ではない
        let mm = m(80, 24);
        let wins = [win(1, 0, 0, 39, 10, 1, 9), win(2, 11, 0, 39, 11, 1, 9), win(3, 0, 40, 40, 22, 1, 9)];
        let y = (TOP + 10.0 * CH + 5.0) as i32;
        assert!(on_hsep(&wins, &mm, (10.0 * CW) as i32, y));
        assert!(!on_hsep(&wins, &mm, (60.0 * CW) as i32, y));
    }

    // ===== 窓のリサイズの吸着 =====

    #[test]
    fn snap_to_cell_multiples() {
        let (w, h) = snap_client(800, 600, CW, CH, TOP);
        assert_eq!((w as f32 - SCROLLBAR_W) % CW, 0.0);
        assert_eq!((h as f32 - TOP) % CH, 0.0);
        assert!(w <= 800 && h <= 600);
        // 既に吸着済みならそのまま
        assert_eq!(snap_client(w, h, CW, CH, TOP), (w, h));
        // 最小 10 列 × 3 行
        assert_eq!(snap_client(10, 10, CW, CH, TOP), ((10.0 * CW + SCROLLBAR_W) as i32, (3.0 * CH + TOP) as i32));
    }

    #[test]
    fn client_for_fits_exactly_that_many_cells() {
        // [window] columns / lines から求めた大きさは、grid_size でちょうどその文字数になり、吸着でも変わらない
        for (c, r) in [(80u32, 24u32), (120, 40), (10, 3)] {
            let (w, h) = client_for(c, r, CW, CH, TOP);
            assert_eq!(grid_size(w as f32, h as f32, CW, CH, TOP), (c as i64, r as i64));
            assert_eq!(snap_client(w, h, CW, CH, TOP), (w, h));
        }
    }

    // ===== 起動位置 (モニターの外に保存された位置) =====

    const WORK: (i32, i32, i32, i32) = (-1600, 540, 0, 1392);

    #[test]
    fn visible_window_is_left_alone() {
        let r = (-1500, 600, 900, 500);
        assert_eq!(fit_rect(r, WORK), r);
        // 少しはみ出していても、タイトルバーが 100px 以上見えていればそのまま
        let r = (-150, 600, 900, 500);
        assert_eq!(fit_rect(r, WORK), r);
    }

    #[test]
    fn offscreen_window_is_moved_in() {
        // 実際に起きた例: 今はない左のモニターの位置
        let (x, y, w, h) = fit_rect((-3238, 289, 986, 546), WORK);
        assert!(x >= WORK.0 && x + w <= WORK.2 && y >= WORK.1 && y + h <= WORK.3, "{x},{y} {w}x{h}");
        assert_eq!((w, h), (986, 546), "大きさは変えない");
    }

    #[test]
    fn title_bar_above_work_area_is_moved() {
        let (_, y, _, _) = fit_rect((-1500, 100, 900, 500), WORK);
        assert!(y >= WORK.1);
    }

    #[test]
    fn oversized_window_is_shrunk() {
        let (x, y, w, h) = fit_rect((5000, 5000, 4000, 3000), WORK);
        assert_eq!((w, h), (1600, 852));
        assert_eq!((x, y), (WORK.0, WORK.1));
    }

    #[test]
    fn only_a_sliver_visible_is_moved() {
        // 右端 50px だけ作業領域に入っている → 掴めないので移す
        let (x, ..) = fit_rect((-1600 - 850, 600, 900, 500), WORK);
        assert!(x >= WORK.0);
    }
}
