param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release",
    [string]$Out = "",
    [switch]$NoDic,
    [switch]$Upx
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
    $outName = if ($Upx) { "nebula-portable-upx.exe" } else { "nebula-portable.exe" }
    $Out = Join-Path $root "dist\$outName"
}

Write-Host "[1/3] build launcher (宿主静态链接) / packer / dic runner"
& cargo build -p nebula-launcher -p nebula-pack -p nebula-dic @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-launcher / nebula-pack / nebula-dic build failed" }

Write-Host "[2/3] prepare stage: $stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null

$runnerName = if ($isWindows) { "nebula-dic.exe" } else { "nebula-dic" }
if ($NoDic) {
    Write-Host "skip $runnerName (dic compile feature off, saves ~6 MB)"
} else {
    $runner = Join-Path $targetDir $runnerName
    if (Test-Path $runner) {
        Copy-Item $runner (Join-Path $stage $runnerName) -Force
    }
}

if (-not (Test-Path (Join-Path $root "pkg"))) { throw "missing pkg/ libraries" }
Copy-Item (Join-Path $root "pkg") (Join-Path $stage "pkg") -Recurse -Force
if (-not (Test-Path (Join-Path $root "start.n"))) { throw "missing start.n" }
Copy-Item (Join-Path $root "start.n") (Join-Path $stage "start.n") -Force

Write-Host "[3/3] append runtime bundle"
$exeSuffix = if ($isWindows) { ".exe" } else { "" }
$launcher = Join-Path $targetDir "nebula-launcher$exeSuffix"
$packer = Join-Path $targetDir "nebula-pack$exeSuffix"
& $packer --launcher $launcher --stage $stage --out $Out
if ($LASTEXITCODE -ne 0) { throw "pack failed" }

Write-Host "done: $Out"
if ($Upx) {
    $upxExe = Get-Command upx -ErrorAction SilentlyContinue
    if (-not $upxExe) { throw "upx not found; install UPX or drop -Upx" }
    & $upxExe.Source --best --lzma $Out
    if ($LASTEXITCODE -ne 0) { throw "upx compress failed" }
    Write-Host ("done: {0} ({1:N1} MB after upx)" -f $Out, ((Get-Item $Out).Length / 1MB))
}
Write-Host ""
Write-Host "Verify:"
Write-Host "  $Out --list"
Write-Host "  dev mode: $launcher --runtime $stage"
