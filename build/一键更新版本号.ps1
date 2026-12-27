# 一键升级产品版本号：Cargo 清单与锁文件、Android versionCode/versionName、Release 工作流默认 tag 同步。
# 用法：
#   ./build/一键更新版本号.ps1            自动补丁位 +1（如 0.8.3 -> 0.8.4）
#   ./build/一键更新版本号.ps1 0.9.0      升级到指定版本
param(
    [Parameter(Position = 0)]
    [string]$Version
)

. "$PSScriptRoot/common.ps1"

# 读取 UTF-8 文本。
function Read-Text([string]$Path) {
    return [System.IO.File]::ReadAllText((Join-Path $Root $Path), [System.Text.Encoding]::UTF8)
}

# 以 UTF-8（无 BOM）写回文本。
function Write-Text([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText((Join-Path $Root $Path), $Text, (New-Object System.Text.UTF8Encoding($false)))
}

# 在指定文件做正则替换；未命中时直接报错，避免文件格式变化后静默漏改。
function Replace-InFile([string]$Path, [string]$Pattern, [string]$Replacement, [string]$What) {
    $text = Read-Text $Path
    $rx = New-Object System.Text.RegularExpressions.Regex($Pattern)
    if (-not $rx.IsMatch($text)) {
        Write-Host "$Path 未找到$What，已中止" -ForegroundColor Red
        exit 1
    }
    Write-Text $Path ($rx.Replace($text, $Replacement))
}

$cargoToml = Read-Text "Cargo.toml"
$match = [regex]::Match($cargoToml, '\[workspace\.package\][\s\S]*?version\s*=\s*"([^"]+)"')
if (-not $match.Success) {
    Write-Host "Cargo.toml 未找到 [workspace.package] version，已中止" -ForegroundColor Red
    exit 1
}
$oldVersion = $match.Groups[1].Value

if (-not $Version) {
    $parts = $oldVersion.Split('.')
    if ($parts.Count -ne 3) {
        Write-Host "当前版本号格式异常：$oldVersion" -ForegroundColor Red
        exit 1
    }
    $Version = "{0}.{1}.{2}" -f $parts[0], $parts[1], ([int]$parts[2] + 1)
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    Write-Host "版本号格式应为 X.Y.Z：$Version" -ForegroundColor Red
    exit 1
}
if ($Version -eq $oldVersion) {
    Write-Host "版本号未变化：$Version" -ForegroundColor Yellow
    exit 0
}

$parts = $Version.Split('.')
$versionCode = [int]$parts[0] * 10000 + [int]$parts[1] * 100 + [int]$parts[2]

Replace-InFile "Cargo.toml" '(\[workspace\.package\][\s\S]*?version\s*=\s*")[^"]+(")' "`${1}$Version`${2}" "[workspace.package] version"
Replace-InFile "Cargo.lock" '(\[\[package\]\]\r?\nname = "nebula"\r?\nversion = ")[^"]+(")' "`${1}$Version`${2}" "nebula 版本"
Replace-InFile "Cargo.lock" '(\[\[package\]\]\r?\nname = "nebula-launcher"\r?\nversion = ")[^"]+(")' "`${1}$Version`${2}" "nebula-launcher 版本"
Replace-InFile "wasm/Cargo.lock" '(\[\[package\]\]\r?\nname = "nebula"\r?\nversion = ")[^"]+(")' "`${1}$Version`${2}" "nebula 版本"
Replace-InFile "android/app/build.gradle.kts" '(?m)^(\s*versionCode\s*=\s*)\d+' "`${1}$versionCode" "versionCode"
Replace-InFile "android/app/build.gradle.kts" '(?m)^(\s*versionName\s*=\s*")[^"]+(")' "`${1}$Version`${2}" "versionName"

foreach ($wf in @(".github/workflows/linux-release.yml", ".github/workflows/windows-release.yml", ".github/workflows/macos-release.yml")) {
    if (-not (Test-Path (Join-Path $Root $wf))) { continue }
    $workflow = Read-Text $wf
    if ($workflow.Contains("v$oldVersion")) {
        Write-Text $wf ($workflow.Replace("v$oldVersion", "v$Version"))
    } else {
        Write-Host "$wf 未找到 v$oldVersion，已跳过" -ForegroundColor Yellow
    }
}

Write-Host "版本号 $oldVersion -> $Version（Android versionCode = $versionCode）" -ForegroundColor Green
