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

Write-Host "[1/3] build launcher (内置 nebula + JIT) / dic runner / packer / np"
& cargo build -p nebula-launcher --bin nebula-launcher @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-launcher build failed" }
& cargo build -p nebula-launcher --no-default-features --bin nebula-dic --bin nebula-pack @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-dic / nebula-pack build failed" }
& cargo build -p nebula-pkg --bin np @profArgs
if ($LASTEXITCODE -ne 0) { throw "np build failed" }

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

$npName = if ($isWindows) { "np.exe" } else { "np" }
$np = Join-Path $targetDir $npName
if (Test-Path $np) {
    Copy-Item $np (Join-Path $stage $npName) -Force
} else {
    throw "missing $npName"
}

if (-not (Test-Path (Join-Path $root "pkg"))) { throw "missing pkg/ libraries" }
Copy-Item (Join-Path $root "pkg") (Join-Path $stage "pkg") -Recurse -Force
$startTemplate = Join-Path $root "dev\host-runtime\start.n"
if (-not (Test-Path $startTemplate)) { throw "missing dev/host-runtime/start.n" }
Copy-Item $startTemplate (Join-Path $stage "start.n") -Force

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
