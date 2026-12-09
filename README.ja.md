# neovim-wingui

Windows 用の Neovim GUI フロントエンド。Rust + Win32 + Direct2D で書いた、一枚岩の小さな exe です。

## なぜ作ったか

Mac ユーザー向けには多くの Neovim GUI アプリがある一方で、Windows ユーザーが満足できる GUI 環境はないと感じていました。たとえば、こんなことがしたかったのです。

- スクロールバーのつまみをドラッグしてスクロールしたい。分割したウィンドウごとにスクロールバーがほしい
- 日本語 IME の未確定文字列を、コマンドラインも含めてカーソル位置に表示したい
- 軽くてすぐ起動し、ウィンドウいっぱいに表示したい
- ブラウザのようにタブをドラッグして並べ替えたい

どれも gvim では当たり前にできていたことです。Windows でも気持ちよく Neovim を使いたかったので、自分で作りました。

## できること

- **本物のスクロールバー**: つまみを掴んでドラッグできる。分割ウィンドウごとに、その隣に付く
- **本物のマウス**: ホイール・クリックは `nvim_input_mouse` でマウスイベントとして送る。キーに化けない
- **IME インライン表示**: 挿入モードもコマンドラインも、未確定文字列をカーソル位置に描く (IMM32)
- **ブラウザ風タブバー**: タブ番号付き、ホバーでフルパス表示、入り切らなければ縮めて段を増やす。タブをドラッグして並べ替え、別ウィンドウへ移動、外に落とせば新しいウィンドウ (未保存の変更も undo の履歴ごと持っていく。同じバッファをほかのタブにも表示していれば、そちらは読み取り専用で残り、移した先で保存すると読み直す)、空になったウィンドウは閉じる
- **事前起動 (タスクトレイ待機)**: nvim をプラグイン込みで起動済みの隠れたウィンドウを用意しておき、起動を待たずに開く (下記)
- **単一インスタンス**: ファイルをダブルクリックすると既に開いているウィンドウの新しいタブで開く (`--new-window` で別ウィンドウ)
- **ファイルのドロップ**: 落とした場所のペインで開く
- **モードレス選択**: コマンドライン・メッセージ行、または Shift を押しながらならどこでも、ドラッグで画面の文字を選んで離すとクリップボードに入る (Ctrl+C でもう一度コピー)。nvim が選ばせてくれない文字のための gvim 相当の機能
- **閉じるときの確認**: 変更のあるバッファごとにそのタブへ切り替えて、はい／いいえ／キャンセルのダイアログで訊く
- **タイトルバーの色**: Windows 11 のダークタイトルバーに対応し、カラースキームの背景色に追従
- `guifont` の尊重 (カンマ区切りで候補を書ける。無いフォントは飛ばす)、ウィンドウ位置とサイズの記憶
- F13〜F24、テンキー、英数・無変換・変換などの名前のないキーも nvim に届く (下記)
- **キー入力は gvim と同じ考え方**: Ctrl+記号はキーボード配列が出す文字に従う (日本語配列の Ctrl+6 は `<C-6>`、Ctrl+Shift+6 は `<C-^>`)。US キーボードを日本語配列の設定のまま使うときは、設定ファイルで US 配列として読める
- **WSL のファイル** (`\\wsl.localhost\...`): 保存で実行権限を落とさない・新しいファイルは LF・シンボリックリンクをたどって開く
- **設定ファイル** `neovim-wingui.ini`: フォント・行間・起動時の大きさ・トレイ待機などを nvim より先に決められる (下記)

ext_linegrid と ext_tabline だけを使うので、nvim 側の表示は端末とほぼ同じです。プラグインの相性問題がほとんど起きません。

## インストール

[Releases](https://github.com/oskbt/neovim-wingui/releases) から。

- `neovim-wingui-<version>-setup.exe`: インストーラー。スタートメニューとアンインストーラー付き。「プログラムから開く」に登録される
- `neovim-wingui-<version>-windows-x64.zip`: exe だけ。好きな場所に置いて使う

インストーラーと exe はコード署名をしていないので、ダウンロードして実行すると Microsoft Defender SmartScreen が「Windows によって PC が保護されました」と表示して止めることがあります。その画面の「詳細情報」を押すと出る「実行」で起動できます。
zip の exe は、展開する前に zip を右クリック →「プロパティ」→「許可する」にチェックを入れておくと警告が出ません (PowerShell なら `Unblock-File .\neovim-wingui-<version>-windows-x64.zip`)。

Neovim 0.10 以降が必要です。`nvim.exe` は PATH、または環境変数 `NVIMGUI_NVIM` のフルパス、または `C:\Program Files\Neovim\bin\nvim.exe` の順に探します。

既定フォントは Myrica M 12pt で、無ければ Consolas → Courier New → MS Gothic に落ちます。設定ファイルか、`:set guifont=HackGen:h11` のように変えられます。

## 使い方

```
neovim-wingui.exe [nvim の引数...] [ファイル...]
```

| オプション | 意味 |
|---|---|
| `--new-window` | 既存のウィンドウに渡さず、必ず新しいウィンドウで開く |
| `--pos=x,y` | ウィンドウの位置 |
| `NVIMGUI_LOG=<path>` (環境変数) | デバッグログを追記する |

nvim 側では `g:nvimgui` が 1 になっているので、GUI のときだけの設定を書けます。
例: `if exists('g:nvimgui') | let g:scrollview_disabled = 1 | endif` (nvim-scrollview はこちらのバーと重複するので切る)。

## 設定ファイル (neovim-wingui.ini)

GUI 自身の設定で、nvim より先に読むので起動時から効きます。既定値を書いたものが同梱されています。

- zip 版: exe と同じフォルダの `neovim-wingui.ini`
- インストーラー版: `%USERPROFILE%\neovim-wingui.ini` (例: `C:\Users\you\neovim-wingui.ini`)。既にあれば上書きせず、アンインストールでも消しません

スタートメニューの「neovim-wingui の設定」、トレイアイコンの右クリック →「設定ファイルを開く」、または `neovim-wingui.exe --config` でメモ帳で開きます (なければ既定値で作ります)。書いていない項目は既定値です。

```ini
[font]
name = Myrica M        ; カンマ区切りで候補を並べられる (最初に見つかったもの)
size = 12
wide = BIZ UDゴシック   ; 全角文字のフォント (guifontwide)
linespace = 0          ; 行の間に足す px

[window]
columns = 120          ; 起動時の大きさ (文字数)。書かなければ前回閉じたときの大きさ
lines = 40

[tray]
enabled = true         ; タスクトレイに待機して起動を速くする (既定 false)
autostart = true       ; Windows のサインイン時にトレイ待機を始める

[keyboard]
layout = us            ; auto (既定: Windows の配列に従う) / us

[ime]
off_in_normal = true   ; 挿入モードなどからノーマルモードに戻ったら IME を切る (既定 true)

[wsl]
fix = true             ; WSL のファイルの補正 (既定 true)
```

- フォント・行間は nvim のオプションにも入るので、`_vimrc` の `set guifont=` / `guifontwide=` / `linespace=` があればそちらが勝ちます
- 書き間違いは、ウィンドウが表示されたときにダイアログで知らせます (その行は無視)
- `layout = us`: Windows の設定が日本語配列のままでも、キーの位置を US 配列として読みます。IME で日本語入力中の記号は IME に従います。US キーボードしか使わないなら、Windows の設定でハードウェアキーボードを「英語キーボード (101/102 キー)」にするのが確実です (その場合は `auto` のままで US 配列になります)
- `off_in_normal`: 挿入・置換・コマンドライン・ターミナルから、ノーマル・ビジュアルなどのモードに戻ったら IME をオフにします (gvim と同じ動き)。nvim の `'iminsert'` は Windows の IME を動かさないので、GUI 側で切ります

## 事前起動 (タスクトレイ待機)

プラグインが多いと nvim の起動に何秒もかかります。インストーラーの「タスクトレイに待機して起動を速くする」を選ぶか (既定で選択)、`[tray] enabled = true` にすると、タスクトレイに常駐して、nvim を起動済みの隠れたウィンドウを 1 つ用意しておきます。
普通に起動すると (ファイルのダブルクリックなども)、その待機ウィンドウにカレントディレクトリとファイルを渡して表示し、すぐ次の待機ウィンドウを用意します。

- `neovim-wingui.exe --tray` で手動でも始められます。トレイアイコンのダブルクリックで新しいウィンドウ
- `-d` などの nvim のオプション付きの起動は、起動時にしか効かないので待機ウィンドウを使わず普通に起動します
- 待機ウィンドウの nvim はホームディレクトリで起動します (表示するときに起動側のディレクトリへ `:cd` します)
- 設定ファイルを書き換えると、トレイが待機ウィンドウを新しい設定で作り直します。`enabled = false` にするとトレイは終わります
- nvim の設定 (`init.vim`・`_vimrc` など、待機ウィンドウの nvim が読み込んだスクリプトと、それと同じフォルダの `.vim` / `.lua`) を書き換えたときも、待機ウィンドウを作り直します。1 分以内に続けて起きたときは、次を作るのを 1 分待ちます
- `autostart = true` の自動開始は、タスクスケジューラの「ログオン時」のタスク (名前 `neovim-wingui`) で登録します。スタートアップ (Run キー) と違ってサインイン直後に始まります
- 待機ウィンドウが間に合わずに普通に起動したときは、nvim の読み込みが終わるまで窓の中央に「起動しています」と表示します

### 注意: 管理者権限

管理者として起動したウィンドウには、PowerToys Keyboard Manager などの通常権限のツールが作るキーは届きません (Windows の UIPI)。F13 などを PowerToys で作っている場合は、neovim-wingui を通常権限で起動するか、PowerToys を管理者として実行してください。

## 名前のないキーの割り当て

英数・カタカナひらがな・無変換・変換・半角/全角・アプリ・Pause・ScrollLock・ブラウザやメディアのキーは
nvim に名前がないので、`<Char-0xE000 + 仮想キーコード>` として送ります (Shift は +0x100、Ctrl は +0x200、Alt は +0x400)。
割り当てがあるときだけ効き、なければ何も起きません。F13〜F24 とテンキー (`<k0>`〜`<k9>`, `<kPlus>` など) はそのままの名前で送ります。

| キー | 仮想キー | 書き方 |
|---|---|---|
| 無変換 | 0x1D | `<Char-0xE01D>` |
| 変換 | 0x1C | `<Char-0xE01C>` |
| カタカナひらがな | 0xF2 | `<Char-0xE0F2>` |
| 英数 | 0xF0 | `<Char-0xE0F0>` |
| 半角/全角 | 0x19 | `<Char-0xE019>` |
| アプリ (メニュー) | 0x5D | `<Char-0xE05D>` |

例: `nnoremap <Char-0xE01D> :nohlsearch<CR>` (無変換で検索ハイライトを消す)、
`inoremap <Char-0xE01C> <Esc>` (変換でノーマルモードへ)。

## ビルド

Rust (stable) と Windows SDK があれば `cargo build --release` だけです。依存は `windows` クレートと msgpack 周りのみで、C++ のビルドツールは要りません。

```powershell
cargo build --release
.\target\release\neovim-wingui.exe
```

インストーラーは [Inno Setup](https://jrsoftware.org/isinfo.php) で `installer\neovim-wingui.iss` をコンパイルします。`installer\build-release.ps1` で exe・インストーラー・zip をまとめて `dist\` に作れます。バージョンは `Cargo.toml` の version だけで決まります。

リリースは GitHub Actions で作ります: `Cargo.toml` の version を上げて push し、タグ `v<version>` を push すると、ビルド・テストしてインストーラーと zip を下書きのリリースに添付します。リリースノートを書いてから Releases の画面で公開します。

テストは `cargo test --release` (nvim があれば `nvim --clean` で Lua 側も、WSL があれば WSL 上のファイルの読み書きも確かめます)。
実際にウィンドウを出す E2E テストは `cargo test --release -- --ignored --test-threads=1` です。

## 制限・未対応

- Windows 専用。他 OS に移す予定はありません
- 折り畳みや折り返しが多いバッファでは、つまみの位置が行番号ベースの近似になります
- US キーボードの <code>`</code> キーは、Windows が日本語配列の設定だと「半角/全角」として IME に取られます
- `:popup` メニューや ext_cmdline などの拡張 UI は使っていません

## ライセンス

MIT
