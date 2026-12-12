# wingnvim

Website: <https://oskbt.github.io/wingnvim/>

A Neovim GUI for Windows. One small native exe, written in Rust on Win32 + Direct2D.

[日本語版 README](README.ja.md)

## Why

Mac users have plenty of Neovim GUI apps to choose from, but I felt there was no GUI on Windows that Windows users could be happy with. For example, I wanted to:

- Drag the scrollbar thumb to scroll, with a scrollbar for each split
- Show Japanese IME composition text at the cursor, on the command line too
- Use a light GUI that starts quickly and fills the whole window
- Drag tabs to reorder them, like in a browser

gvim handled all of these. I wanted to enjoy Neovim on Windows too, so I built this.

## What it does

- **Real scrollbars**: drag the thumb. One per split window, right next to it
- **Real mouse**: wheel and clicks are sent with `nvim_input_mouse` as mouse events, never translated into keys
- **Inline IME**: composition text is drawn at the cursor, in insert mode and on the command line (IMM32)
- **Browser-style tab bar**: numbered tabs, full path on hover, tabs shrink and then wrap to extra rows when they do not fit. Drag a tab to reorder it, onto another window to move it, or anywhere else to spawn a new window (unsaved changes and undo history come along; if the buffer is also shown in other tabs, those stay as read-only views that reload when the moved copy is saved), and a window that runs out of tabs closes itself
- **Pre-launch (tray standby)**: keeps a hidden window with Neovim and your plugins already loaded, so opening a window does not wait for startup (see below)
- **Single instance**: double-clicking a file opens it in a new tab of the window you already have (`--new-window` to force a new one)
- **Drag and drop**: a dropped file opens in the pane you dropped it on
- **Modeless selection**: drag over the command line, the message line, or anywhere with Shift held, and the screen text is highlighted and copied to the clipboard on release (Ctrl+C copies it again). Like gvim, for the text Neovim will not let you select otherwise
- **Close confirmation**: for each modified buffer, the GUI switches to its tab and asks Yes / No / Cancel in a dialog. No more answering a command-line prompt for every buffer
- **Title bar**: Windows 11 dark title bar, colored to match your color scheme background
- `guifont` with a comma-separated fallback list (missing fonts are skipped), window position and size remembered
- F13 to F24, the numeric keypad, and keys that have no Vim name (Muhenkan, Henkan, Eisu, the Apps key, media keys) all reach Neovim (see below)
- **Keys work like gvim**: Ctrl+symbol follows the characters your keyboard layout produces (on the Japanese layout Ctrl+6 is `<C-6>` and Ctrl+Shift+6 is `<C-^>`). A US keyboard used with the Windows Japanese layout setting can be read as US through the settings file
- **WSL files** (`\\wsl.localhost\...`): saving keeps the execute bit, new files are LF, and symbolic links are followed
- **Settings file** `wingnvim.ini`: font, line spacing, initial size and tray standby are known before Neovim starts (see below)

Only `ext_linegrid` and `ext_tabline` are used, so what Neovim draws is almost exactly what you get in a terminal. Plugin compatibility problems are rare.

## Install

Grab a build from [Releases](https://github.com/oskbt/wingnvim/releases).

- `wingnvim-<version>-setup.exe`: installer. Start menu entry, uninstaller, optional "Edit with wingnvim" in the file context menu, optional PATH entry. Works without admin rights
- `wingnvim-<version>-windows-x64.zip`: just the exe. Put it anywhere

The installer and the exe are not code-signed, so when you run a downloaded copy, Microsoft Defender SmartScreen may stop it with "Windows protected your PC". Click "More info" on that screen, then "Run anyway".
For the zip, right-click it before extracting, choose Properties, and tick "Unblock" so the exe does not get the warning (or run `Unblock-File .\wingnvim-<version>-windows-x64.zip` in PowerShell).

Neovim 0.10 or later is required. `nvim.exe` is looked up in this order: the `NVIMGUI_NVIM` environment variable, `nvim` on `PATH`, then `C:\Program Files\Neovim\bin\nvim.exe`.

The default font is Myrica M 12pt (a Japanese programming font); if it is not installed the GUI falls back to Consolas, Courier New, then MS Gothic. Change it in the settings file or with `:set guifont=Cascadia\ Code:h11`.

## Usage

```
wingnvim.exe [nvim arguments...] [files...]
```

| Option | Meaning |
|---|---|
| `--new-window` | Always open a new window instead of handing the files to an existing one |
| `--pos=x,y` | Window position |
| `NVIMGUI_LOG=<path>` (environment variable) | Append a debug log |

Inside Neovim `g:nvimgui` is set to 1, so you can keep GUI-only settings in your config.
Example: `if exists('g:nvimgui') | let g:scrollview_disabled = 1 | endif` (nvim-scrollview duplicates the native scrollbar, so turn it off).

## Settings file (wingnvim.ini)

These are the GUI's own settings, read before Neovim starts, so they apply from the first frame. A file with every default written out ships with both downloads.

- zip: `wingnvim.ini` next to the exe
- installer: `%USERPROFILE%\wingnvim.ini`. An existing file is never overwritten, and uninstalling keeps it

Open it in Notepad from the "wingnvim settings" Start menu entry, the tray icon menu, or `wingnvim.exe --config` (it is created with the defaults if missing). Anything you leave out keeps its default.

```ini
[font]
name = Cascadia Code, Consolas   ; comma-separated candidates, the first installed one wins
size = 12
wide = BIZ UDGothic              ; font for double-width characters (guifontwide)
linespace = 0                    ; extra pixels between lines

[window]
columns = 120                    ; initial size in characters; without it, the size the window last closed at
lines = 40

[tray]
enabled = true                   ; stay in the tray to make startup instant (default false)
autostart = true                 ; start the tray when you sign in to Windows

[keyboard]
layout = us                      ; auto (default: follow the Windows layout) / us

[ime]
off_in_normal = true             ; turn the IME off when you go back to Normal mode (default true)

[wsl]
fix = true                       ; WSL file fixes (default true)

[gvimrc]
file = ~\.vim\_gnvimrc           ; GUI settings file (default: none)
```

- Font and line spacing are also set as Neovim options, so `set guifont=` / `guifontwide=` / `linespace=` in your config still win
- Mistakes are reported in a dialog when the window appears; the offending lines are ignored
- `layout = us` reads key positions as the US layout even if Windows is set to the Japanese layout. Symbols typed while the IME is composing follow the IME. If you only ever use a US keyboard, setting the hardware keyboard to "English keyboard (101/102 keys)" in Windows is more thorough, and `auto` then gives you US
- Settings window: "設定..." in the tray menu (or `wingnvim.exe --settings`) edits the items of `wingnvim.ini` with their choices and a description. Only the lines you changed are rewritten; other lines and comments are kept.
- Info dump: the "情報" page of the settings window, or `:WingnvimInfo` in Neovim, lists the config files that were loaded, fonts, mappings and more in a new buffer, ready to paste into a bug report.
- `wide_glyphs` (`[font]`): what to do with characters whose glyph is full-width although Neovim counts them as one cell (circled digits such as ❹, arrows and so on; which ones depends on the font). The default `fit` draws them as they are when a blank follows and squeezes them into one cell when text follows, so they never overlap the next character. `double` tells Neovim that every character whose glyph is at least 1.75 cells wide takes two cells (`setcellwidths()`): emoji sequences that cannot be widened per character (keycaps such as `1️⃣`) get one blank of inline virtual text after them. They are drawn full-width and the cursor moves two cells, but programs inside `:term` will disagree about columns. Characters used in `listchars` / `fillchars`, and those listed in `keep_narrow = ↵`, stay one cell wide
- `[gvimrc] file`: Neovim does not read a gvimrc, so wingnvim sources this file after Neovim has finished loading its own config (`init.vim`), and puts its path in `$MYGVIMRC`. You can point it at a gvim `_gvimrc`: lines Neovim does not know (`guioptions` and the like) are skipped. It is safer to use a copy with gvim-only logic removed, such as code that saves the window position
- `off_in_normal`: leaving Insert, Replace, the command line or a terminal for Normal, Visual and the like turns the IME off, as gvim does. Neovim's `'iminsert'` does not drive the Windows IME, so the GUI does it

## Pre-launch (tray standby)

With many plugins Neovim can take seconds to start. Pick "Stay in the notification area" in the installer (selected by default), or set `[tray] enabled = true`, and the GUI stays in the notification area and keeps one hidden window with Neovim already started.
A normal launch (including double-clicking a file) hands its working directory and files to that window, shows it, and the tray immediately prepares the next one.

- Start it by hand with `wingnvim.exe --tray`. Double-click the tray icon for a new window
- `autostart = true` registers a Task Scheduler task that runs at log on (named `wingnvim`). Unlike the Startup (Run key) entries, it starts right after you sign in
- If no standby window is ready and a window starts normally, it shows a "starting" notice in the middle until Neovim finishes loading
- Launches with Neovim options such as `-d` start normally, because those options only work at startup
- The standby Neovim starts in your home directory and `:cd`s to the launch directory when shown
- Editing the settings file makes the tray rebuild the standby window; `enabled = false` makes the tray exit
- Editing your Neovim config (`init.vim`, `_vimrc`, ...: the scripts the standby Neovim sourced, plus the `.vim` / `.lua` files next to them) also rebuilds the standby window. If that happens again within a minute, the next one waits a minute

### Note on elevated windows

Keys produced by non-elevated tools such as PowerToys Keyboard Manager never reach a window that runs as administrator (Windows UIPI). If you remap keys to F13 and friends with PowerToys, start wingnvim without elevation, or run PowerToys as administrator.

## Keys that have no Vim name

Eisu, Katakana/Hiragana, Muhenkan, Henkan, Hankaku/Zenkaku, the Apps (menu) key, Pause, Scroll Lock, and the browser and media keys have no key name in Neovim. The GUI sends them as `<Char-0xE000 + virtual key code>` (add 0x100 for Shift, 0x200 for Ctrl, 0x400 for Alt). They only take effect when a mapping exists for the current mode; otherwise nothing happens, so stray characters never end up in your buffer. F13 to F24 and the keypad (`<k0>` to `<k9>`, `<kPlus>` and so on) are sent under their normal names.

| Key | Virtual key | Mapping |
|---|---|---|
| Muhenkan | 0x1D | `<Char-0xE01D>` |
| Henkan | 0x1C | `<Char-0xE01C>` |
| Katakana/Hiragana | 0xF2 | `<Char-0xE0F2>` |
| Eisu | 0xF0 | `<Char-0xE0F0>` |
| Hankaku/Zenkaku | 0x19 | `<Char-0xE019>` |
| Apps (menu) | 0x5D | `<Char-0xE05D>` |

Examples: `nnoremap <Char-0xE01D> :nohlsearch<CR>`, `inoremap <Char-0xE01C> <Esc>`.

## Build

Stable Rust and the Windows SDK are all you need. Dependencies are the `windows` crate and a msgpack library; no C++ toolchain.

```powershell
cargo build --release
.\target\release\wingnvim.exe
```

The installer is built with [Inno Setup](https://jrsoftware.org/isinfo.php) from `installer\wingnvim.iss`. `installer\build-release.ps1` builds the exe, the installer and the zip into `dist\`. The version comes from `Cargo.toml` only.

Releases are built by GitHub Actions: bump `version` in `Cargo.toml` and push, then push a tag `v<version>`. The workflow builds and tests it and attaches the installer and the zip to a draft release; publish it from the Releases page after writing the notes.

Run the tests with `cargo test --release` (the Lua side is checked with `nvim --clean` when Neovim is installed, and file I/O on WSL when WSL is). The end-to-end tests that open real windows run with `cargo test --release -- --ignored --test-threads=1`.

## Limitations

- Windows only. There is no plan to port it
- In buffers with many folds or wrapped lines, the scrollbar thumb position is an approximation based on line numbers
- With the Windows Japanese layout setting, the <code>`</code> key of a US keyboard is taken by the IME as Hankaku/Zenkaku
- `:popup` menus, `ext_cmdline` and the other extended UIs are not used

## License

MIT
