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

if ([string]::IsNullOrWhiteSpace($Out)) {
    $Out = Join-Path $root "dist\nebula"
}

Write-Host "[1/2] build nebula (cdylib) + single-dic runner"
& cargo build -p nebula --lib @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula build failed" }
& cargo build -p nebula-launcher --no-default-features --bin nebula-dic @profArgs
if ($LASTEXITCODE -ne 0) { throw "nebula-dic build failed" }

Write-Host "[2/2] stage engine package: $Out"
if (Test-Path $Out) { Remove-Item -Recurse -Force $Out }
New-Item -ItemType Directory -Force -Path $Out | Out-Null

$engineName = if ($isWindows) { "nebula.dll" } else { "libnebula.so" }
Copy-Item (Join-Path $targetDir $engineName) (Join-Path $Out $engineName) -Force
Copy-Item (Join-Path $root "crates\nebula\include\nebula.h") (Join-Path $Out "nebula.h") -Force

foreach ($lib in @("nebula.dll.lib", "libnebula.dll.a")) {
    $p = Join-Path $targetDir $lib
    if (Test-Path $p) {
        Copy-Item $p (Join-Path $Out "nebula.lib") -Force
        Write-Host "  import library: $lib"
        break
    }
}

$runnerName = if ($isWindows) { "nebula-dic.exe" } else { "nebula-dic" }
Copy-Item (Join-Path $targetDir $runnerName) (Join-Path $Out $runnerName) -Force

$zip = Join-Path $root "dist\nebula.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $Out "*") -DestinationPath $zip

Write-Host "done: $Out"
Write-Host "zip : $zip"
