; neovim-wingui のインストーラー (Inno Setup 6)
; ビルド: installer\build-release.ps1 (exe・インストーラー・zip を dist\ に作る)。
; これだけなら ISCC.exe installer\neovim-wingui.iss (リポジトリのルートで、先に cargo build --release)

#define MyAppName "neovim-wingui"
; バージョンは exe (Cargo.toml の version を build.rs が埋め込む) から読む。Cargo.toml だけ書き換えればよい
#define MyAppVersion GetStringFileInfo(AddBackslash(SourcePath) + "..\target\release\neovim-wingui.exe", "ProductVersion")
#if MyAppVersion == ""
  #error target\release\neovim-wingui.exe からバージョンを読めません (先に cargo build --release)
#endif
#define MyAppPublisher "oskbt"
#define MyAppURL "https://github.com/oskbt/neovim-wingui"
#define MyAppExeName "neovim-wingui.exe"

[Setup]
AppId={{7D2B9C1E-5C0A-4B7F-9E52-2A4F6E3C1B10}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\dist
OutputBaseFilename={#MyAppName}-{#MyAppVersion}-setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ChangesAssociations=yes
ChangesEnvironment=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"

[CustomMessages]
english.TaskGroupOther=Other:
english.TaskAddToPath=Add to PATH (run neovim-wingui from the command line)
english.TaskOpenWith=Register in "Open with"
english.TaskContextMenu=Add "Edit with neovim-wingui" to the file context menu
english.MenuEditWith=Edit with neovim-wingui
english.MenuOpenHere=Open neovim-wingui here
english.TaskTray=Stay in the notification area so windows open instantly (also starts when you sign in)
english.SettingsShortcut=neovim-wingui settings
japanese.TaskGroupOther=その他:
japanese.TaskAddToPath=PATH に追加する (コマンドラインから neovim-wingui で起動できる)
japanese.TaskOpenWith=「プログラムから開く」に登録する
japanese.TaskContextMenu=ファイルの右クリックメニューに「neovim-wingui で編集」を追加する
japanese.MenuEditWith=neovim-wingui で編集
japanese.MenuOpenHere=ここで neovim-wingui を開く
japanese.TaskTray=タスクトレイに待機して起動を速くする (Windows のサインイン時にも開始)
japanese.SettingsShortcut=neovim-wingui の設定

[Tasks]
Name: "tray"; Description: "{cm:TaskTray}"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addtopath"; Description: "{cm:TaskAddToPath}"; GroupDescription: "{cm:TaskGroupOther}"
Name: "openwith"; Description: "{cm:TaskOpenWith}"; GroupDescription: "{cm:TaskGroupOther}"
Name: "contextmenu"; Description: "{cm:TaskContextMenu}"; GroupDescription: "{cm:TaskGroupOther}"

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
; 既定値の設定ファイル。Program Files はユーザーが書き換えられないので %USERPROFILE% に置く。
; 既にあれば上書きしない・アンインストールでも消さない (ユーザーの設定)
Source: "..\assets\neovim-wingui.ini"; DestDir: "{%USERPROFILE}"; Flags: onlyifdoesntexist uninsneveruninstall

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
; 設定ファイル (neovim-wingui.ini) を開く (なければひな形を作る)
Name: "{group}\{cm:SettingsShortcut}"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--config"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
; 「プログラムから開く」の一覧に出す (Applications キー)
Root: HKA; Subkey: "Software\Classes\Applications\{#MyAppExeName}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#MyAppName}"; Flags: uninsdeletekey; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\Applications\{#MyAppExeName}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\Applications\{#MyAppExeName}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"; Tasks: openwith
; すべてのファイルの右クリックメニュー (Windows 11 では「その他のオプションを確認」の中にも出る)
Root: HKA; Subkey: "Software\Classes\*\shell\neovim-wingui"; ValueType: string; ValueName: ""; ValueData: "{cm:MenuEditWith}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\*\shell\neovim-wingui"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\*\shell\neovim-wingui\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""; Tasks: contextmenu
; フォルダの右クリック (そのフォルダをカレントにして開く)
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\neovim-wingui"; ValueType: string; ValueName: ""; ValueData: "{cm:MenuOpenHere}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\neovim-wingui"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\{#MyAppExeName}"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\Directory\Background\shell\neovim-wingui\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" --new-window"; Tasks: contextmenu
; ユーザー PATH に追加 (重複しないよう Code で確認)
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath(ExpandConstant('{app}'))
; タスクトレイ待機の自動開始の旧方式 (1.0.1 まで、Run キー) の登録をアンインストールで消す
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "neovim-wingui"; Flags: uninsdeletevalue dontcreatekey

[Run]
; タスクトレイ待機: 設定ファイルで有効にしてすぐ始める (インストールした本人の設定に書く)
Filename: "{app}\{#MyAppExeName}"; Parameters: "--enable-tray"; Tasks: tray; Flags: runasoriginaluser runhidden waituntilterminated
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; タスクトレイ待機の自動開始 (neovim-wingui.ini の [tray] autostart で本体がタスクスケジューラに登録する) を消す
Filename: "{sys}\schtasks.exe"; Parameters: "/delete /tn neovim-wingui /f"; Flags: runhidden; RunOnceId: "DelAutostartTask"

[Code]
// 動いているタスクトレイ待機を終わらせる (exe が使用中だと置き換え・削除できない)。
// トレイのメニューの「終了」(WM_COMMAND 3) を送る: 待機ウィンドウも閉じる。古い版の exe を呼ばずに済むよう窓に直接送る
procedure ExitTray();
var
  I: Integer;
begin
  if FindWindowByClassName('neovim-wingui-tray') = 0 then
    exit;
  PostMessage(FindWindowByClassName('neovim-wingui-tray'), $0111, 3, 0);
  I := 0;
  while (FindWindowByClassName('neovim-wingui-tray') <> 0) and (I < 100) do
  begin
    Sleep(100);
    I := I + 1;
  end;
  // 待機ウィンドウの nvim が終わるのを待つ
  Sleep(1500);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  ExitTray();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    ExitTray();
end;

function NeedsAddPath(Param: string): boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', OrigPath) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Param) + ';', ';' + Uppercase(OrigPath) + ';') = 0;
end;
