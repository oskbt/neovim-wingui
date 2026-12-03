//! nvim 側に仕込む Lua (SETUP_LUA) のテスト。素の nvim (--clean: _vimrc もプラグインも読まない) で動かす。
//! nvim が PATH になければ飛ばす。

use crate::keys::tests::run_nvim_lua;

/// SETUP_LUA を読み込んだ nvim で body を実行し、失敗があれば panic する
pub(crate) fn lua_test(body: &str) {
    let harness = r#"
local fails = {}
function eq(name, got, want)
  if not vim.deep_equal(got, want) then
    table.insert(fails, name .. ': ' .. vim.inspect(got) .. ' ~= ' .. vim.inspect(want))
  end
end
function ok(name, cond) if not cond then table.insert(fails, name) end end
function reset()
  vim.cmd('silent! tabonly!')
  vim.cmd('silent! only!')
  vim.cmd('silent! %bwipeout!')
end
-- テスト用の作業ディレクトリ (終わったら消す)
TMP = vim.fn.tempname()
vim.fn.mkdir(TMP, 'p')
function path(name) return TMP .. '\\' .. name end
function write(name, lines) vim.fn.writefile(lines, path(name)) return path(name) end
function same_path(a, b) return vim.fs.normalize(a):lower() == vim.fs.normalize(b):lower() end
function bufname() return vim.api.nvim_buf_get_name(0) end
"#;
    let tail = r#"
vim.fn.delete(TMP, 'rf')
io.stdout:write('FAILS=' .. #fails .. '\n' .. table.concat(fails, '\n') .. '\n')
"#;
    let lua = format!("{}\n{harness}\nlocal ok_, err = pcall(function()\n{body}\nend)\nif not ok_ then table.insert(fails, 'error: ' .. tostring(err)) end\n{tail}", crate::SETUP_LUA);
    let Some(out) = run_nvim_lua(&lua) else {
        eprintln!("nvim がないので飛ばす");
        return;
    };
    assert!(out.contains("FAILS=0"), "{out}");
}

// ===== ファイルのドロップ (nvimgui_open_at) =====

#[test]
fn open_at_opens_first_and_lists_rest() {
    lua_test(r#"
      local a = write('a.txt', { 'A' })
      local b = write('b.txt', { 'B' })
      nvimgui_open_at(-1, -1, a, b)
      ok('先頭のファイルを開く', same_path(bufname(), a))
      ok('2 つ目はバッファリストに入る', vim.fn.buflisted(vim.fn.bufnr(b)) == 1)
      eq('2 つ目はまだ表示しない', #vim.api.nvim_list_wins(), 1)
    "#);
}

#[test]
fn open_at_does_not_expand_special_chars() {
    // ファイル名の % # [ ] スペース 日本語 を展開・解釈しない
    lua_test(r#"
      for _, n in ipairs({ 'a b.txt', '100%.txt', '#x.txt', '[x].txt', '日本語 ファイル.txt', 'a$HOME.txt', '{a,b}.txt' }) do
        reset()
        local p = write(n, { n })
        nvimgui_open_at(-1, -1, p)
        ok('開く: ' .. n, same_path(bufname(), p))
        eq('中身: ' .. n, vim.api.nvim_buf_get_lines(0, 0, -1, false), { n })
      end
    "#);
}

#[test]
fn open_at_targets_window_under_cursor() {
    // 縦分割の右の窓の上に落としたら右の窓で開く
    lua_test(r#"
      vim.cmd('vsplit')
      local wins = vim.api.nvim_tabpage_list_wins(0)
      local right
      for _, w in ipairs(wins) do if vim.fn.win_screenpos(w)[2] > 1 then right = w end end
      vim.api.nvim_set_current_win(wins[1] == right and wins[2] or wins[1])
      local p = write('r.txt', { 'R' })
      local col = vim.fn.win_screenpos(right)[2] - 1 + 2
      nvimgui_open_at(3, col, p)
      eq('右の窓に移る', vim.api.nvim_get_current_win(), right)
      ok('右の窓で開く', same_path(vim.api.nvim_buf_get_name(vim.api.nvim_win_get_buf(right)), p))
    "#);
}

#[test]
fn open_at_outside_windows_uses_current() {
    lua_test(r#"
      local p = write('c.txt', { 'C' })
      local cur = vim.api.nvim_get_current_win()
      nvimgui_open_at(999, 999, p)
      eq('現在の窓', vim.api.nvim_get_current_win(), cur)
      ok('開く', same_path(bufname(), p))
      nvimgui_open_at(0, 0)
      ok('空の一覧は何もしない', same_path(bufname(), p))
    "#);
}

// ===== タブを別ウィンドウへ移す: 送る側 (nvimgui_take_tab) =====

#[test]
fn take_tab_named_unmodified() {
    lua_test(r#"
      local p = write('t.txt', { 'x' })
      vim.cmd('edit ' .. vim.fn.fnameescape(p))
      vim.cmd('tabnew ' .. vim.fn.fnameescape(write('u.txt', { 'y' })))
      local tab = vim.api.nvim_get_current_tabpage()
      local buf = vim.api.nvim_get_current_buf()
      local r = nvimgui_take_tab(tab)
      ok('名前はフルパス', same_path(r[1], path('u.txt')))
      eq('未変更', r[2], false)
      eq('移す前のタブ数', r[3], 2)
      eq('バッファを閉じた', r[4], true)
      eq('無名ではない', r[5], nil)
      ok('バッファが消える (スワップも消える)', not vim.api.nvim_buf_is_valid(buf) or vim.fn.buflisted(buf) == 0)
      eq('タブも閉じる', #vim.api.nvim_list_tabpages(), 1)
    "#);
}

#[test]
fn take_tab_modified_is_kept() {
    lua_test(r#"
      vim.cmd('edit ' .. vim.fn.fnameescape(write('m.txt', { 'x' })))
      vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'changed' })
      local buf = vim.api.nvim_get_current_buf()
      local r = nvimgui_take_tab(vim.api.nvim_get_current_tabpage())
      eq('変更あり', r[2], true)
      eq('閉じない', r[4], false)
      ok('バッファは残る', vim.api.nvim_buf_is_loaded(buf))
      eq('変更も残る', vim.api.nvim_buf_get_lines(buf, 0, -1, false), { 'changed' })
    "#);
}

#[test]
fn take_tab_unnamed_carries_text() {
    lua_test(r#"
      vim.cmd('tabnew')
      vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'line1', '', 'line3 <tab>', '日本語' })
      local r = nvimgui_take_tab(vim.api.nvim_get_current_tabpage())
      eq('無名', r[1], '')
      eq('中身', r[5], 'line1\n\nline3 <tab>\n日本語')
      eq('閉じた', r[4], true)
      eq('タブも閉じる', #vim.api.nvim_list_tabpages(), 1)
    "#);
}

#[test]
fn take_tab_buffer_shown_elsewhere_is_not_deleted() {
    lua_test(r#"
      local p = write('s.txt', { 's' })
      vim.cmd('edit ' .. vim.fn.fnameescape(p))
      vim.cmd('tab split')
      local buf = vim.api.nvim_get_current_buf()
      local r = nvimgui_take_tab(vim.api.nvim_get_current_tabpage())
      eq('他のタブで表示中なので閉じない', r[4], false)
      ok('バッファは残る', vim.api.nvim_buf_is_loaded(buf))
    "#);
}

#[test]
fn take_last_tab() {
    lua_test(r#"
      vim.cmd('edit ' .. vim.fn.fnameescape(write('last.txt', { 'z' })))
      local r = nvimgui_take_tab(vim.api.nvim_get_current_tabpage())
      eq('タブ 1 枚', r[3], 1)
      eq('閉じた', r[4], true)
      eq('タブは残る (空バッファ)', #vim.api.nvim_list_tabpages(), 1)
      eq('空バッファ', bufname(), '')
    "#);
}

// ===== タブを受け取る側 (nvimgui_receive_tab / nvimgui_receive_text) =====

#[test]
fn receive_tab_opens_new_tabs() {
    lua_test(r#"
      local a = write('ra.txt', { 'a' })
      local b = write('#r [b] 100%.txt', { 'b' })
      nvimgui_receive_tab(a, b)
      eq('タブが 2 枚増える', #vim.api.nvim_list_tabpages(), 3)
      ok('最後に開いたタブ', same_path(bufname(), b))
      eq('中身', vim.api.nvim_buf_get_lines(0, 0, -1, false), { 'b' })
    "#);
}

#[test]
fn text_round_trip_between_windows() {
    // 送る側で取り出した無名バッファの中身を、受け取る側で同じ行に戻せる
    lua_test(r#"
      local cases = {
        { 'a' },
        { '' },
        { 'a', '', '' },
        { '  indent', '\ttab', 'crlf?\r', '<lt> <CR> %s #', '絵文字 😀 𠮷' },
      }
      for i, lines in ipairs(cases) do
        reset()
        vim.cmd('tabnew')
        vim.api.nvim_buf_set_lines(0, 0, -1, false, lines)
        local r = nvimgui_take_tab(vim.api.nvim_get_current_tabpage())
        nvimgui_receive_text(r[5], true)
        eq('行 ' .. i, vim.api.nvim_buf_get_lines(0, 0, -1, false), lines)
        eq('無名のまま ' .. i, bufname(), '')
      end
    "#);
}

#[test]
fn receive_text_into_current_buffer() {
    lua_test(r#"
      nvimgui_receive_text('x\ny', false)
      eq('タブは増えない', #vim.api.nvim_list_tabpages(), 1)
      eq('中身', vim.api.nvim_buf_get_lines(0, 0, -1, false), { 'x', 'y' })
      eq('未保存扱い', vim.bo.modified, true)
    "#);
}

// ===== 閉じるときの保存確認 (nvimgui_modified / nvimgui_show_buf / nvimgui_write_buf) =====

#[test]
fn modified_lists_only_normal_buffers() {
    lua_test(r#"
      vim.cmd('edit ' .. vim.fn.fnameescape(write('m1.txt', { '1' })))
      vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'changed' })
      local m1 = vim.api.nvim_get_current_buf()
      vim.cmd('enew')
      vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'noname' })
      local noname = vim.api.nvim_get_current_buf()
      -- scratch (nofile) は対象外
      vim.cmd('enew')
      vim.bo.buftype = 'nofile'
      vim.api.nvim_buf_set_lines(0, 0, -1, false, { 'scratch' })
      -- 未変更は対象外
      vim.cmd('edit ' .. vim.fn.fnameescape(write('clean.txt', { 'c' })))
      local list = nvimgui_modified()
      local nums = {}
      for _, e in ipairs(list) do nums[#nums + 1] = e[1] end
      table.sort(nums)
      local want = { m1, noname }
      table.sort(want)
      eq('変更のある通常バッファだけ', nums, want)
    "#);
}

#[test]
fn show_buf_switches_or_opens_tab() {
    lua_test(r#"
      vim.cmd('edit ' .. vim.fn.fnameescape(write('sb1.txt', { '1' })))
      local b1 = vim.api.nvim_get_current_buf()
      vim.cmd('tabnew')
      nvimgui_show_buf(b1)
      eq('表示中の窓へ移る', vim.api.nvim_get_current_buf(), b1)
      eq('1 枚目のタブ', vim.api.nvim_tabpage_get_number(0), 1)
      vim.cmd('badd ' .. vim.fn.fnameescape(write('sb2.txt', { '2' })))
      local b2 = vim.fn.bufnr(path('sb2.txt'))
      local n = #vim.api.nvim_list_tabpages()
      nvimgui_show_buf(b2)
      eq('表示されていなければ新しいタブで', #vim.api.nvim_list_tabpages(), n + 1)
      eq('そのバッファ', vim.api.nvim_get_current_buf(), b2)
    "#);
}

#[test]
fn write_buf_saves_and_reports_errors() {
    lua_test(r#"
      vim.cmd('edit ' .. vim.fn.fnameescape(write('w.txt', { 'old' })))
      local b = vim.api.nvim_get_current_buf()
      vim.api.nvim_buf_set_lines(b, 0, -1, false, { 'new' })
      eq('現在の名前で保存', nvimgui_write_buf(b, ''), '')
      eq('中身', vim.fn.readfile(path('w.txt')), { 'new' })
      eq('未変更になる', vim.bo[b].modified, false)
      -- 無名バッファに名前を付けて保存 (名前に % # を含む)
      vim.cmd('enew')
      local nb = vim.api.nvim_get_current_buf()
      vim.api.nvim_buf_set_lines(nb, 0, -1, false, { 'saved' })
      eq('名前を付けて保存', nvimgui_write_buf(nb, path('as %#.txt')), '')
      eq('保存先', vim.fn.readfile(path('as %#.txt')), { 'saved' })
      -- 保存できない場所はエラー文字列を返す
      vim.cmd('enew')
      local eb = vim.api.nvim_get_current_buf()
      vim.api.nvim_buf_set_lines(eb, 0, -1, false, { 'x' })
      local err = nvimgui_write_buf(eb, path('no\\such\\dir\\x.txt'))
      ok('失敗の理由を返す: ' .. err, err ~= '')
      eq('変更は残る', vim.bo[eb].modified, true)
    "#);
}

// ===== スクロールバーのドラッグ (nvimgui_scroll_to) =====

#[test]
fn scroll_to_sets_topline_and_keeps_cursor_visible() {
    lua_test(r#"
      local lines = {}
      for i = 1, 200 do lines[i] = 'line ' .. i end
      vim.api.nvim_buf_set_lines(0, 0, -1, false, lines)
      vim.wo.wrap = false
      vim.o.scrolloff = 3
      local w = vim.api.nvim_get_current_win()
      local h = vim.api.nvim_win_get_height(w)
      vim.api.nvim_win_set_cursor(w, { 1, 0 })
      nvimgui_scroll_to(w, 50)
      eq('topline', vim.fn.line('w0'), 50)
      local cur = vim.fn.line('.')
      ok('カーソルは画面内 (scrolloff 込み): ' .. cur, cur >= 50 + 3 and cur <= 50 + h - 1 - 3)
      -- 上端
      nvimgui_scroll_to(w, 1)
      eq('先頭', vim.fn.line('w0'), 1)
      -- 範囲外はつまみの下端扱い: 最終行が画面の一番下
      nvimgui_scroll_to(w, 10000)
      eq('最終行が見える', vim.fn.line('w$'), 200)
      -- 0 以下は先頭
      nvimgui_scroll_to(w, -5)
      eq('負は先頭', vim.fn.line('w0'), 1)
    "#);
}

#[test]
fn scroll_to_bottom_with_wrapped_lines() {
    // 折り返しのある長い行でも、つまみを最下端にすると最終行が見える
    lua_test(r#"
      local lines = {}
      for i = 1, 60 do lines[i] = string.rep('x', i % 7 == 0 and 400 or 10) end
      vim.api.nvim_buf_set_lines(0, 0, -1, false, lines)
      vim.wo.wrap = true
      local w = vim.api.nvim_get_current_win()
      local h = vim.api.nvim_win_get_height(w)
      nvimgui_scroll_to(w, #lines - h + 1)
      eq('最終行', vim.fn.line('w$'), 60)
      local cur = vim.fn.line('.')
      ok('カーソルは画面内', cur >= vim.fn.line('w0') and cur <= vim.fn.line('w$'))
    "#);
}

#[test]
fn scroll_to_invalid_window_is_ignored() {
    lua_test(r#"
      nvimgui_scroll_to(99999, 10)
      ok('落ちない', true)
    "#);
}

// ===== 名前のないキー (nvimgui_rawkey) =====

#[test]
fn rawkey_only_when_mapped() {
    // nvim_input は入力待ちのときに処理されるので、ここでは送ったかどうかを記録して確かめる。
    // モードも差し替えて、モードごとの割り当てを見ているかを確かめる
    lua_test(r#"
      local sent = {}
      vim.api.nvim_input = function(k) table.insert(sent, k) return #k end
      local mode = 'n'
      vim.api.nvim_get_mode = function() return { mode = mode, blocking = false } end
      local key = '<Char-0xE01D>'
      for _, m in ipairs({ 'n', 'i', 'R', 'v', 'V', '\22', 'c', 't', 'no' }) do
        mode = m
        sent = {}
        nvimgui_rawkey(key)
        eq('割り当てなしは送らない: ' .. m, sent, {})
      end
      -- モードごとの割り当て: n / i / v / c / t
      local map_mode = { n = 'n', i = 'i', R = 'i', v = 'v', V = 'v', ['\22'] = 'v', c = 'c', t = 't', no = 'n' }
      for m, mm in pairs(map_mode) do
        vim.keymap.set(mm, key, '<Nop>')
        mode = m
        sent = {}
        nvimgui_rawkey(key)
        eq('割り当てがあれば送る: ' .. m, sent, { key })
        vim.keymap.del(mm, key)
        -- 他のモードの割り当てでは送らない
        local other = mm == 'n' and 'i' or 'n'
        vim.keymap.set(other, key, '<Nop>')
        sent = {}
        nvimgui_rawkey(key)
        eq('他のモードの割り当ては無関係: ' .. m, sent, {})
        vim.keymap.del(other, key)
      end
    "#);
}

// ===== スクロールバー用のウィンドウ情報 (nvimgui_wins) =====

#[test]
fn wins_report_geometry() {
    lua_test(r#"
      local lines = {}
      for i = 1, 120 do lines[i] = tostring(i) end
      vim.api.nvim_buf_set_lines(0, 0, -1, false, lines)
      vim.cmd('vsplit')
      vim.cmd('split')
      -- 浮動ウィンドウは含めない
      vim.api.nvim_open_win(vim.api.nvim_create_buf(false, true), false, { relative = 'editor', row = 1, col = 1, width = 5, height = 2 })
      local list = nvimgui_wins()
      eq('通常の窓 3 つ', #list, 3)
      for _, e in ipairs(list) do
        local w = e[1]
        local pos = vim.fn.win_screenpos(w)
        eq('行', e[2], pos[1] - 1)
        eq('列', e[3], pos[2] - 1)
        eq('幅', e[4], vim.api.nvim_win_get_width(w))
        eq('高さ', e[5], vim.api.nvim_win_get_height(w))
        eq('総行数', e[7], 120)
      end
    "#);
}

// ===== WSL のパスの解釈 (WSL がなくても動く部分) =====

#[test]
fn wsl_path_parsing() {
    lua_test(r#"
      local i = nvimgui_wsl_info([[\\wsl.localhost\Ubuntu\home\u\a b.txt]])
      eq('distro', i.distro, 'Ubuntu')
      eq('linux', i.linux, '/home/u/a b.txt')
      eq('prefix', i.prefix, [[\\wsl.localhost\Ubuntu]])
      local j = nvimgui_wsl_info('//wsl$/Alma-10/etc/hosts')
      eq('wsl$ とスラッシュ', { j.distro, j.linux }, { 'Alma-10', '/etc/hosts' })
      eq('ルート', nvimgui_wsl_info([[\\wsl.localhost\Ubuntu]]).linux, '/')
      eq('WSL 以外', nvimgui_wsl_info([[C:\x.txt]]), nil)
      eq('他の UNC', nvimgui_wsl_info([[\\server\share\x]]), nil)
      eq('空', nvimgui_wsl_info(''), nil)
      eq('Linux → UNC', nvimgui_wsl_to_win(i, '/etc/hosts'), [[\\wsl.localhost\Ubuntu\etc\hosts]])
      eq('/mnt/c → C:', nvimgui_wsl_to_win(i, '/mnt/c/Users/x.txt'), [[C:\Users\x.txt]])
      eq('/mnt/d', nvimgui_wsl_to_win(i, '/mnt/d'), [[D:\]])
    "#);
}

#[test]
fn wsl_fix_can_be_turned_off() {
    // [wsl] fix = false (neovim-wingui.ini) なら WSL の autocmd を作らない。既定 (引数なし) では作る
    let body = format!(
        r#"
      local src = [=====[{}]=====]
      ok('既定は補正する', #vim.api.nvim_get_autocmds({{ group = 'nvimgui_wsl' }}) > 0)
      assert(load(src))({{ wsl_fix = false }})
      eq('fix = false', #vim.api.nvim_get_autocmds({{ group = 'nvimgui_wsl' }}), 0)
      assert(load(src))({{ wsl_fix = true }})
      ok('fix = true', #vim.api.nvim_get_autocmds({{ group = 'nvimgui_wsl' }}) > 0)
    "#,
        crate::SETUP_LUA
    );
    lua_test(&body);
}
