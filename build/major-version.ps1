# 一键大版本更新：产品版本第二位 +1（补丁位归零）、引擎适配号 +1，
# 全部库主版本 +1 并声明新适配版本，同步 README / 管理面板文档总览 / 文档示例。
# 用法：
#   ./build/major-version.ps1            自动升级第二位（如 0.9.0 -> 0.10.0）
#   ./build/major-version.ps1 1.0.0      升级到指定产品版本
param(
    [Parameter(Position = 0)]
    [string]$Version
)

. "$PSScriptRoot/common.ps1"

$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# 转成绝对路径（相对路径按仓库根解析）。
function Resolve-RepoPath([string]$Path) {
    if ([System.IO.Path]::IsPathRooted($Path)) { return $Path }
    return (Join-Path $Root $Path)
}

# 读取 UTF-8 文本（保留原换行）。
function Read-Text([string]$Path) {
    return [System.IO.File]::ReadAllText((Resolve-RepoPath $Path), [System.Text.Encoding]::UTF8)
}

# 以 UTF-8（无 BOM）写回文本。
function Write-Text([string]$Path, [string]$Text) {
    [System.IO.File]::WriteAllText((Resolve-RepoPath $Path), $Text, $Utf8NoBom)
}

# 替换第一处匹配；没有匹配返回 $null。
function Replace-First([string]$Text, [string]$Pattern, [string]$Replacement) {
    $rx = New-Object System.Text.RegularExpressions.Regex($Pattern)
    if (-not $rx.IsMatch($Text)) { return $null }
    return $rx.Replace($Text, $Replacement, 1)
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
    $Version = "{0}.{1}.0" -f $parts[0], ([int]$parts[1] + 1)
}
if ($Version -notmatch '^\d+\.\d+\.\d+$') {
    Write-Host "版本号格式应为 X.Y.Z：$Version" -ForegroundColor Red
    exit 1
}
if ($Version -eq $oldVersion) {
    Write-Host "版本号未变化：$Version" -ForegroundColor Yellow
    exit 1
}

$libRsPath = "crates/nebula/src/lib.rs"
$libRs = Read-Text $libRsPath
$adapterMatch = [regex]::Match($libRs, 'LIB_ADAPTER_VERSION\s*:\s*u32\s*=\s*(\d+)')
if (-not $adapterMatch.Success) {
    Write-Host "$libRsPath 未找到 LIB_ADAPTER_VERSION，已中止" -ForegroundColor Red
    exit 1
}
$oldAdapter = [int]$adapterMatch.Groups[1].Value
$newAdapter = $oldAdapter + 1

# 先扫描全部库并校验清单，确认无误后再开始写文件。
$roots = @("cloud-pkg", "crates/nebula-launcher/assets/pkg")
$libs = @()
foreach ($rootRel in $roots) {
    $rootPath = Resolve-RepoPath $rootRel
    if (-not (Test-Path -LiteralPath $rootPath -PathType Container)) { continue }
    foreach ($dir in (Get-ChildItem -LiteralPath $rootPath -Directory | Sort-Object Name)) {
        $iniFile = Join-Path $dir.FullName "nebula.ini"
        if (-not (Test-Path -LiteralPath $iniFile -PathType Leaf)) { continue }
        $iniText = Read-Text $iniFile
        $vm = [regex]::Match($iniText, '(?m)^\s*版本\s*=\s*(\d+)\.(\d+)\.(\d+)\s*$')
        if (-not $vm.Success) {
            Write-Host ("库 {0} 的 nebula.ini 未找到版本号，已中止" -f $dir.Name) -ForegroundColor Red
            exit 1
        }
        $oldLibVersion = "{0}.{1}.{2}" -f $vm.Groups[1].Value, $vm.Groups[2].Value, $vm.Groups[3].Value
        $newLibVersion = "{0}.0.0" -f ([int]$vm.Groups[1].Value + 1)
        $libs += [pscustomobject]@{
            Name       = $dir.Name
            Dir        = $dir.FullName
            OldVersion = $oldLibVersion
            NewVersion = $newLibVersion
        }
    }
}
if ($libs.Count -eq 0) {
    Write-Host "未找到任何库（cloud-pkg / assets/pkg），已中止" -ForegroundColor Red
    exit 1
}

$global:LASTEXITCODE = 0
& "$PSScriptRoot/version.ps1" $Version
if ($global:LASTEXITCODE -ne 0) { exit 1 }

$libRs = (New-Object System.Text.RegularExpressions.Regex('(LIB_ADAPTER_VERSION\s*:\s*u32\s*=\s*)\d+')).Replace($libRs, "`${1}$newAdapter", 1)
Write-Text $libRsPath $libRs

$iniVersionRx = New-Object System.Text.RegularExpressions.Regex('(?m)^(\s*版本\s*=\s*)[^\r\n]+')
$iniAdapterRx = New-Object System.Text.RegularExpressions.Regex('(?m)^(\s*适配版本\s*=\s*)\d+')
$iniInsertRx = New-Object System.Text.RegularExpressions.Regex('(?m)^(\s*版本\s*=\s*[^\r\n]+)')

foreach ($lib in $libs) {
    $iniPath = Join-Path $lib.Dir "nebula.ini"
    $iniText = Read-Text $iniPath
    $iniText = $iniVersionRx.Replace($iniText, "`${1}$($lib.NewVersion)", 1)
    if ($iniAdapterRx.IsMatch($iniText)) {
        $iniText = $iniAdapterRx.Replace($iniText, "`${1}$newAdapter", 1)
    } else {
        $nl = "`n"
        if ($iniText.Contains("`r`n")) { $nl = "`r`n" }
        $iniText = $iniInsertRx.Replace($iniText, "`$1$nl适配版本 = $newAdapter", 1)
    }
    Write-Text $iniPath $iniText

    foreach ($docRel in @("README.md", "管理面板/文档/总览.md")) {
        $docPath = Join-Path $lib.Dir $docRel
        if (-not (Test-Path -LiteralPath $docPath -PathType Leaf)) { continue }
        $original = Read-Text $docPath
        $docText = $original
        $updated = Replace-First $docText '(?m)^(\s*-\s*版本[：:]\s*)[0-9]+(?:\.[0-9]+)*' "`${1}$($lib.NewVersion)"
        if ($null -ne $updated) { $docText = $updated }
        $updated = Replace-First $docText '(?m)^(\s*-\s*适配版本[：:]\s*)\d+' "`${1}$newAdapter"
        if ($null -ne $updated) { $docText = $updated }
        if ($docText -ne $original) { Write-Text $docPath $docText }
    }
    Write-Host ("{0}: {1} -> {2}（适配版本 = {3}）" -f $lib.Name, $lib.OldVersion, $lib.NewVersion, $newAdapter) -ForegroundColor Green
}

# 文档示例里的 `适配版本 = N` 一并改成新适配号。
$mdFiles = @()
foreach ($rootRel in $roots) {
    $rootPath = Resolve-RepoPath $rootRel
    if (Test-Path -LiteralPath $rootPath -PathType Container) {
        $mdFiles += Get-ChildItem -LiteralPath $rootPath -Recurse -Filter *.md -File
    }
}
$adapterExampleRx = New-Object System.Text.RegularExpressions.Regex('(适配版本\s*=\s*)\d+')
foreach ($file in $mdFiles) {
    $text = Read-Text $file.FullName
    if (-not $adapterExampleRx.IsMatch($text)) { continue }
    $updated = $adapterExampleRx.Replace($text, "`${1}$newAdapter")
    if ($updated -ne $text) {
        Write-Text $file.FullName $updated
        $rel = $file.FullName.Substring($Root.Length).TrimStart('\', '/')
        Write-Host ("文档示例适配版本 -> {0}: {1}" -f $newAdapter, $rel) -ForegroundColor DarkGray
    }
}

Write-Host ("产品版本 {0} -> {1}，适配号 {2} -> {3}，升级 {4} 个库" -f $oldVersion, $Version, $oldAdapter, $newAdapter, $libs.Count) -ForegroundColor Green
Write-Host "提示：提交前请运行 cargo check 与 doc --check，再按需打包发布。" -ForegroundColor Yellow
