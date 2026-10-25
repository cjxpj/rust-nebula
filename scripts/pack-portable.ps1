# Build a single-file portable launcher:
#   engine DLL + dynamic plugin (dic-build) + SDK, each entry deflated and appended to the launcher.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/pack-portable.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/pack-portable.ps1 -Profile debug
#
# Output: dist/win/nebula-portable.exe
# Dev mode (no bundle): target/release/nebula-launcher.exe --runtime target/portable-stage

param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release",
    [string]$Out = ""
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$isWindows = ($env:OS -eq "Windows_NT")
$profArgs = @()
if ($Profile -eq "release") { $profArgs = @("--release") }

$targetDir = Join-Path $root "target"
if ($Profile -eq "release") {
    $targetDir = Join-Path $targetDir "release"
} else {
    $targetDir = Join-Path $targetDir "debug"
}
$stage = Join-Path $root "target\portable-stage"

if ([string]::IsNullOrWhiteSpace($Out)) {
    $Out = Join-Path $root "dist\win\nebula-portable.exe"
}

Write-Host "[1/7] build engine DLL (--features host-external)"
& cargo build -p nebula-dll --features host-external @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-dll build failed" }

Write-Host "[2/7] build dynamic plugin dic-build (--features dynamic)"
& cargo build -p nebula-plugin-dic-build --features dynamic @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-plugin-dic-build build failed" }

Write-Host "[3/7] build opui facade (cdylib)"
& cargo build -p nebula-plugin-opui-dll @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-plugin-opui-dll build failed" }

Write-Host "[4/7] build launcher and packer"
& cargo build -p nebula-launcher -p nebula-pack @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-launcher / nebula-pack build failed" }

Write-Host "[5/7] prepare stage: $stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $stage "plugins\opui") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $stage "plugins\dic-build") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $stage "sdk") | Out-Null

$engineName = if ($isWindows) { "nebula.dll" } else { "libnebula.so" }
$pluginSrc = if ($isWindows) { "nebula_plugin_dic_build.dll" } else { "libnebula_plugin_dic_build.so" }
$pluginDst = if ($isWindows) { "plugin.dll" } else { "plugin.so" }
$opuiSrc = if ($isWindows) { "nebula_plugin_opui_dll.dll" } else { "libnebula_plugin_opui_dll.so" }

Copy-Item (Join-Path $targetDir $engineName) (Join-Path $stage $engineName) -Force
Copy-Item (Join-Path $targetDir $pluginSrc) (Join-Path $stage "plugins\dic-build\$pluginDst") -Force
Copy-Item (Join-Path $targetDir $opuiSrc) (Join-Path $stage "plugins\opui\$pluginDst") -Force
Copy-Item (Join-Path $root "crates\nebula-dll\include\nebula.h") (Join-Path $stage "sdk\nebula.h") -Force

# Import library for third-party linking: MSVC -> nebula.dll.lib, GNU -> libnebula.dll.a.
$importLibs = @("nebula.dll.lib", "libnebula.dll.a")
foreach ($lib in $importLibs) {
    $p = Join-Path $targetDir $lib
    if (Test-Path $p) {
        Copy-Item $p (Join-Path $stage "sdk\nebula.lib") -Force
        Write-Host "  import library: $lib"
        break
    }
}

# Single-file dic runner, needed by "compile dic". Optional.
$runner = Join-Path $root "dist\win\nebula-dic.exe"
if (Test-Path $runner) {
    Copy-Item $runner (Join-Path $stage "nebula-dic.exe") -Force
    Write-Host "  runner: nebula-dic.exe"
}

$manifest = @'
{
  "name": "dic-build",
  "version": "0.1.0",
  "entry": "plugin.dll",
  "abi": 9,
  "deps": ["opui"],
  "mode": "inproc",
  "enabled": true
}
'@
[System.IO.File]::WriteAllText(
    (Join-Path $stage "plugins\dic-build\plugin.json"),
    $manifest,
    (New-Object System.Text.UTF8Encoding($false))
)

$opuiManifest = @'
{
  "name": "opui",
  "version": "0.1.0",
  "entry": "plugin.dll",
  "abi": 9,
  "deps": [],
  "mode": "inproc",
  "enabled": true
}
'@
[System.IO.File]::WriteAllText(
    (Join-Path $stage "plugins\opui\plugin.json"),
    $opuiManifest,
    (New-Object System.Text.UTF8Encoding($false))
)

Write-Host "[6/7] append runtime bundle"
$launcher = Join-Path $targetDir "nebula-launcher.exe"
$packer = Join-Path $targetDir "nebula-pack.exe"
& $packer --launcher $launcher --stage $stage --out $Out
if ($LASTEXITCODE -ne 0) { throw "pack failed" }

Write-Host "[7/7] done: $Out"
Write-Host ""
Write-Host "Verify:"
Write-Host "  $Out --list"
Write-Host "  $Out --extract-sdk dist\sdk"
Write-Host "  dev mode: $launcher --runtime $stage"
