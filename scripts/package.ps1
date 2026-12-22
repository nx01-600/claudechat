# Builds the release binaries and packs dist\remoteagent-windows-x64.zip (what goes on GitHub Releases).
#   powershell -ExecutionPolicy Bypass -File scripts\package.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
& cmd /c "`"$root\rs\build.cmd`" cargo build --release"
if ($LASTEXITCODE -ne 0) { throw "build failed" }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'C:\ccb' }
$stage = Join-Path $root 'dist\remoteagent'
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item "$target\release\remoteagent.exe", "$target\release\remoteagent-tray.exe" $stage
Copy-Item "$root\README.md", "$root\LICENSE", "$root\NOTICE" $stage
# Visual C++ runtime, app-local, so the exe starts on PCs without the redistributable.
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath
$crt = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory | Sort-Object FullName | Select-Object -Last 1
Copy-Item "$($crt.FullName)\msvcp140.dll", "$($crt.FullName)\vcruntime140.dll", "$($crt.FullName)\vcruntime140_1.dll" $stage
$zip = Join-Path $root 'dist\remoteagent-windows-x64.zip'
Remove-Item -Force $zip -ErrorAction SilentlyContinue
Compress-Archive -Path "$stage\*" -DestinationPath $zip
Write-Host "packed $zip"
