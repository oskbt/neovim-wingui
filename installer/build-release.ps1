# リリース用のファイルを dist\ に作る: exe をビルドし、インストーラー (Inno Setup) と zip を作る。
# 手元でも GitHub Actions (.github\workflows\release.yml) でも同じものを使う。
#   powershell -ExecutionPolicy Bypass -File installer\build-release.ps1
# バージョンは Cargo.toml の version (exe に埋め込まれたものを読む)。

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'cargo build に失敗しました' }
$exe = Join-Path $root 'target\release\neovim-wingui.exe'
$version = (Get-Item $exe).VersionInfo.ProductVersion
if (-not $version) { throw "$exe からバージョンを読めません" }

# Inno Setup のコンパイラー: PATH、なければ既定のインストール先
$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    $iscc = @(
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) { throw 'Inno Setup 6 (ISCC.exe) が見つかりません' }

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null
& $iscc /Q "/O$dist" (Join-Path $root 'installer\neovim-wingui.iss')
if ($LASTEXITCODE -ne 0) { throw 'インストーラーのビルドに失敗しました' }

# zip: exe と既定値の設定ファイル、README、LICENSE
$stage = Join-Path ([IO.Path]::GetTempPath()) "neovim-wingui-zip-$PID"
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $stage | Out-Null
Copy-Item $exe, 'assets\neovim-wingui.ini', 'README.md', 'README.ja.md', 'LICENSE' $stage
$zip = Join-Path $dist "neovim-wingui-$version-windows-x64.zip"
Compress-Archive -Path "$stage\*" -DestinationPath $zip -Force
Remove-Item $stage -Recurse -Force

Write-Output "version=$version"
Get-Item (Join-Path $dist "neovim-wingui-$version-*") | ForEach-Object { Write-Output $_.FullName }
