# Build the single-file launcher package: launcher exe + host runtime DLL + plugin DLLs.
# The engine DLL (nebula.dll), SDK and runner are NOT bundled here; see scripts/pack-engine.ps1.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File scripts/pack-launcher.ps1
#   powershell -ExecutionPolicy Bypass -File scripts/pack-launcher.ps1 -Profile debug
#
# Output: dist/win/nebula-portable.exe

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
$stage = Join-Path $root "target\launcher-stage"

if ([string]::IsNullOrWhiteSpace($Out)) {
    $Out = Join-Path $root "dist\win\nebula-portable.exe"
}

Write-Host "[1/6] build host runtime DLL (nebula-host --lib --no-default-features --features dynamic)"
& cargo build -p nebula-host --lib --no-default-features --features dynamic @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-host build failed" }

Write-Host "[2/6] build dynamic plugin dic-build (--features dynamic)"
& cargo build -p nebula-plugin-dic-build --features dynamic @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-plugin-dic-build build failed" }

Write-Host "[3/6] build opui facade (cdylib)"
& cargo build -p nebula-plugin-opui-dll @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-plugin-opui-dll build failed" }

Write-Host "[4/6] build launcher and packer"
& cargo build -p nebula-launcher -p nebula-pack @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-launcher / nebula-pack build failed" }

Write-Host "[5/6] prepare stage: $stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $stage "plugins\opui") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $stage "plugins\dic-build") | Out-Null

$hostName = if ($isWindows) { "nebula_host.dll" } else { "libnebula_host.so" }
$pluginSrc = if ($isWindows) { "nebula_plugin_dic_build.dll" } else { "libnebula_plugin_dic_build.so" }
$pluginDst = if ($isWindows) { "plugin.dll" } else { "plugin.so" }
$opuiSrc = if ($isWindows) { "nebula_plugin_opui_dll.dll" } else { "libnebula_plugin_opui_dll.so" }

Copy-Item (Join-Path $targetDir $hostName) (Join-Path $stage $hostName) -Force
Copy-Item (Join-Path $targetDir $pluginSrc) (Join-Path $stage "plugins\dic-build\$pluginDst") -Force
Copy-Item (Join-Path $targetDir $opuiSrc) (Join-Path $stage "plugins\opui\$pluginDst") -Force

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

Write-Host "[6/6] append runtime bundle"
$launcher = Join-Path $targetDir "nebula-launcher.exe"
$packer = Join-Path $targetDir "nebula-pack.exe"
& $packer --launcher $launcher --stage $stage --out $Out
if ($LASTEXITCODE -ne 0) { throw "pack failed" }

Write-Host "done: $Out"
Write-Host ""
Write-Host "Verify:"
Write-Host "  $Out --list"
Write-Host "  dev mode: $launcher --runtime $stage"
