//! タブバーの配置・当たり判定・ドラッグでの並べ替えの計算 (描画や Win32 から切り離した純粋な関数)。

pub const TAB_MAX_W: f32 = 200.0;
pub const TAB_MIN_W: f32 = 100.0;
const GAP: f32 = 2.0;
const PLUS_W: f32 = 28.0;
const LEFT: f32 = 4.0;
/// タブ右端の × の当たり幅
pub const CLOSE_W: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub tabs: Vec<Rect>,
    /// 「+」ボタン
    pub plus: Rect,
    /// バー全体の高さ
    pub h: f32,
}

/// n 枚のタブを幅 client_w に並べる。
/// まず TAB_MAX_W から縮め、TAB_MIN_W を割る枚数になったら段を増やす。
/// 段数が決まったら枚数を段に均等に割り、全タブ同じ幅で段を埋める。+ の分は常に右端に空けておく。
pub fn layout(n: usize, client_w: f32, row_h: f32) -> Layout {
    let right = client_w - 4.0;
    let n1 = n.max(1);
    let avail = (right - LEFT - (PLUS_W + 4.0)).max(TAB_MIN_W);
    let cap = (((avail + GAP) / (TAB_MIN_W + GAP)).floor() as usize).max(1);
    let rows = n1.div_ceil(cap);
    let per_row = n1.div_ceil(rows);
    let tw = ((avail - GAP * (per_row - 1) as f32) / per_row as f32).floor().min(TAB_MAX_W);
    let mut x = LEFT;
    let mut row = 0usize;
    let mut tabs = Vec::with_capacity(n);
    for i in 0..n {
        if i > 0 && i % per_row == 0 {
            row += 1;
            x = LEFT;
        }
        let y0 = row as f32 * row_h;
        tabs.push(Rect { x0: x, x1: x + tw, y0, y1: y0 + row_h });
        x += tw + GAP;
    }
    let plus_y = row as f32 * row_h;
    Layout { tabs, plus: Rect { x0: x + 2.0, x1: x + 2.0 + PLUS_W, y0: plus_y, y1: plus_y + row_h }, h: (row + 1) as f32 * row_h }
}

/// タブバー上の何に当たったか
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Tab(usize),
    /// タブの ×
    Close(usize),
    Plus,
    /// バーの空き
    Bar,
    /// バーの外
    None,
}

pub fn hit(l: &Layout, x: f32, y: f32) -> Hit {
    if y < 0.0 || y >= l.h {
        return Hit::None;
    }
    if let Some(i) = l.tabs.iter().position(|t| t.contains(x, y)) {
        return if x >= l.tabs[i].x1 - CLOSE_W { Hit::Close(i) } else { Hit::Tab(i) };
    }
    if l.plus.contains(x, y) {
        return Hit::Plus;
    }
    Hit::Bar
}

/// ドラッグ中のタブを (x, y) で離したときに入る位置 (0..=n、元の並びでの「この番号の前」)。
/// バーの外なら None。段の中ではタブの中央より左なら前、右なら後ろ。
pub fn drop_slot(l: &Layout, x: f32, y: f32) -> Option<usize> {
    if y < 0.0 || y >= l.h || l.tabs.is_empty() {
        return None;
    }
    // y が属する段のタブ
    let row: Vec<usize> = (0..l.tabs.len()).filter(|&i| y >= l.tabs[i].y0 && y < l.tabs[i].y1).collect();
    let Some(&first) = row.first() else {
        // 最後の段の下の余白などは末尾
        return Some(l.tabs.len());
    };
    for &i in &row {
        let mid = (l.tabs[i].x0 + l.tabs[i].x1) / 2.0;
        if x < mid {
            return Some(i);
        }
    }
    let _ = first;
    Some(row.last().unwrap() + 1)
}

/// 挿入位置の目印を描く x (段の左端ならタブの左、段の末尾ならタブの右) と、その段の y0, y1
pub fn drop_mark(l: &Layout, slot: usize) -> Option<(f32, f32, f32)> {
    if l.tabs.is_empty() {
        return None;
    }
    if slot < l.tabs.len() {
        let t = l.tabs[slot];
        Some((t.x0 - GAP / 2.0, t.y0, t.y1))
    } else {
        let t = l.tabs[l.tabs.len() - 1];
        Some((t.x1 + GAP / 2.0, t.y0, t.y1))
    }
}

/// from 番目 (0 始まり) のタブを slot に入れるための `:tabmove N` の N。動かないなら None。
/// :tabmove N は「今のタブを (今の番号で) N 番目のタブの後ろへ」。0 なら先頭。
pub fn tabmove_arg(from: usize, slot: usize) -> Option<usize> {
    if slot == from || slot == from + 1 {
        None
    } else {
        Some(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW_H: f32 = 30.0;

    #[test]
    fn single_tab_uses_max_width() {
        let l = layout(1, 1200.0, ROW_H);
        assert_eq!(l.tabs.len(), 1);
        assert_eq!(l.tabs[0].x1 - l.tabs[0].x0, TAB_MAX_W);
        assert_eq!(l.h, ROW_H);
        // + はタブのすぐ右
        assert!(l.plus.x0 > l.tabs[0].x1);
    }

    #[test]
    fn tabs_shrink_before_wrapping() {
        // 1200px なら 200px 幅は 5 枚程度まで、それを超えると縮むが 1 段のまま
        let l = layout(8, 1200.0, ROW_H);
        assert_eq!(l.h, ROW_H, "1 段");
        let w = l.tabs[0].x1 - l.tabs[0].x0;
        assert!(w < TAB_MAX_W && w >= TAB_MIN_W, "{w}");
        // 全部同じ幅、重ならない
        for t in &l.tabs {
            assert_eq!(t.x1 - t.x0, w);
        }
        for p in l.tabs.windows(2) {
            assert!(p[0].x1 <= p[1].x0);
        }
    }

    #[test]
    fn wraps_to_rows_when_below_min_width() {
        let l = layout(30, 1200.0, ROW_H);
        assert!(l.h > ROW_H, "複数段");
        let rows = (l.h / ROW_H) as usize;
        for t in &l.tabs {
            assert!(t.x1 - t.x0 >= TAB_MIN_W);
            assert!(t.x1 <= 1200.0 - 4.0 - PLUS_W, "+ の分を空ける {t:?}");
        }
        // 段に均等に割る (各段の枚数の差は 1 以内)
        let mut per: Vec<usize> = vec![0; rows];
        for t in &l.tabs {
            per[(t.y0 / ROW_H) as usize] += 1;
        }
        assert!(per.iter().max().unwrap() - per.iter().min().unwrap() <= 1, "{per:?}");
    }

    #[test]
    fn zero_tabs() {
        let l = layout(0, 800.0, ROW_H);
        assert!(l.tabs.is_empty());
        assert_eq!(l.h, ROW_H);
    }

    #[test]
    fn narrow_window_still_one_tab_per_row() {
        let l = layout(3, 50.0, ROW_H);
        assert_eq!(l.tabs.len(), 3);
        assert_eq!(l.h, 3.0 * ROW_H);
    }

    #[test]
    fn hit_tab_close_plus_bar() {
        let l = layout(3, 1200.0, ROW_H);
        let t = l.tabs[1];
        assert_eq!(hit(&l, t.x0 + 5.0, 10.0), Hit::Tab(1));
        assert_eq!(hit(&l, t.x1 - 5.0, 10.0), Hit::Close(1));
        assert_eq!(hit(&l, l.plus.x0 + 3.0, 10.0), Hit::Plus);
        assert_eq!(hit(&l, 1150.0, 10.0), Hit::Bar);
        assert_eq!(hit(&l, 10.0, ROW_H + 1.0), Hit::None);
        assert_eq!(hit(&l, 10.0, -1.0), Hit::None);
    }

    #[test]
    fn drop_slot_by_midpoint() {
        let l = layout(4, 1200.0, ROW_H);
        let t = &l.tabs;
        // 1 枚目の左半分 → 0、右半分 → 1
        assert_eq!(drop_slot(&l, t[0].x0 + 1.0, 10.0), Some(0));
        assert_eq!(drop_slot(&l, t[0].x1 - 1.0, 10.0), Some(1));
        assert_eq!(drop_slot(&l, t[2].x0 + 1.0, 10.0), Some(2));
        // 最後のタブより右 (+ や空き) → 末尾
        assert_eq!(drop_slot(&l, 1150.0, 10.0), Some(4));
        assert_eq!(drop_slot(&l, 0.0, 10.0), Some(0));
        // バーの外
        assert_eq!(drop_slot(&l, 10.0, ROW_H + 5.0), None);
        assert_eq!(drop_slot(&l, 10.0, -5.0), None);
    }

    #[test]
    fn drop_slot_on_second_row() {
        let l = layout(30, 1200.0, ROW_H);
        let second: Vec<usize> = (0..30).filter(|&i| l.tabs[i].y0 == ROW_H).collect();
        let a = second[0];
        let b = *second.last().unwrap();
        assert_eq!(drop_slot(&l, l.tabs[a].x0 + 1.0, ROW_H + 5.0), Some(a));
        assert_eq!(drop_slot(&l, l.tabs[b].x1 - 1.0, ROW_H + 5.0), Some(b + 1));
    }

    #[test]
    fn drop_mark_positions() {
        let l = layout(3, 1200.0, ROW_H);
        let (x, y0, y1) = drop_mark(&l, 0).unwrap();
        assert!(x < l.tabs[0].x0 + 0.01 && y0 == 0.0 && y1 == ROW_H);
        let (x, ..) = drop_mark(&l, 3).unwrap();
        assert!(x > l.tabs[2].x1);
        assert_eq!(drop_mark(&layout(0, 800.0, ROW_H), 0), None);
    }

    #[test]
    fn tabmove_args() {
        // 自分の前後に落としても動かない
        assert_eq!(tabmove_arg(1, 1), None);
        assert_eq!(tabmove_arg(1, 2), None);
        // 先頭へ
        assert_eq!(tabmove_arg(2, 0), Some(0));
        // 右へ (0 番目を 2 番目の前 = 元の 2 枚目の後ろ)
        assert_eq!(tabmove_arg(0, 2), Some(2));
        // 末尾へ
        assert_eq!(tabmove_arg(0, 3), Some(3));
    }

    #[test]
    fn tabmove_in_real_nvim() {
        // :tabmove N の解釈を素の nvim で確かめる: from を slot に入れた結果の並び
        let mut lua = String::from(
            "local res = {}\nlocal function run(n, from, arg)\n  vim.cmd('silent! tabonly')\n  for i = 2, n do vim.cmd('tabnew') end\n  for i, t in ipairs(vim.api.nvim_list_tabpages()) do vim.t[t].id = i - 1 end\n  vim.api.nvim_set_current_tabpage(vim.api.nvim_list_tabpages()[from + 1])\n  vim.cmd('tabmove ' .. arg)\n  local o = {}\n  for _, t in ipairs(vim.api.nvim_list_tabpages()) do table.insert(o, vim.t[t].id) end\n  table.insert(res, table.concat(o, ''))\nend\n",
        );
        let mut expected = Vec::new();
        for n in 2..=5usize {
            for from in 0..n {
                for slot in 0..=n {
                    let Some(arg) = tabmove_arg(from, slot) else { continue };
                    lua.push_str(&format!("run({n}, {from}, {arg})\n"));
                    // 期待: 元の並びから from を抜き、slot (元の番号) の前に入れる
                    let mut v: Vec<usize> = (0..n).collect();
                    let x = v.remove(from);
                    let at = if slot > from { slot - 1 } else { slot };
                    v.insert(at, x);
                    expected.push(v.iter().map(|d| d.to_string()).collect::<String>());
                }
            }
        }
        lua.push_str("io.stdout:write('RES=' .. table.concat(res, ',') .. '\\n')\n");
        let Some(out) = crate::keys::tests::run_nvim_lua(&lua) else {
            eprintln!("nvim がないので飛ばす");
            return;
        };
        let got = out.lines().find_map(|l| l.strip_prefix("RES=")).unwrap_or("").to_string();
        assert_eq!(got, expected.join(","), "{out}");
    }
}
