# 一键发布：升级版本号 → 提交推送 → 打 tag → 创建 GitHub Release → 触发 Linux / Windows / macOS 云端构建上传。
# 用法：
#   ./build/一键发布.ps1            补丁位 +1（如 0.12.4 -> 0.12.5）
#   ./build/一键发布.ps1 0.13.0     升级到指定版本
#   ./build/一键发布.ps1 -NotesFile build/发布说明/v0.13.0.md   指定发布说明文件
# 发布说明查找顺序：-NotesFile → build/发布说明/v<版本>.md → 按上一个 tag 到当前提交自动生成。
param(
    [Parameter(Position = 0)]
    [string]$Version,
    [string]$NotesFile
)

. "$PSScriptRoot/common.ps1"

if (-not (Test-Command "gh")) {
    Write-Host "缺少 gh CLI，请先安装 GitHub CLI 并登录（gh auth login）" -ForegroundColor Red
    exit 1
}

# 读取 Cargo.toml 的 [workspace.package] version。
function Get-CargoVersion {
    $text = [System.IO.File]::ReadAllText((Join-Path $Root "Cargo.toml"), [System.Text.Encoding]::UTF8)
    $m = [regex]::Match($text, '\[workspace\.package\][\s\S]*?version\s*=\s*"([^"]+)"')
    if (-not $m.Success) { return $null }
    return $m.Groups[1].Value
}

$oldVersion = Get-CargoVersion
if (-not $oldVersion) {
    Write-Host "Cargo.toml 未找到 [workspace.package] version，已中止" -ForegroundColor Red
    exit 1
}

Write-Step "升级版本号"
$global:LASTEXITCODE = 0
& "$PSScriptRoot/一键更新版本号.ps1" $Version
if ($LASTEXITCODE -ne 0) { exit 1 }

$newVersion = Get-CargoVersion
if ($newVersion -eq $oldVersion) {
    Write-Host "版本号未变化（$newVersion），已中止" -ForegroundColor Red
    exit 1
}
$tag = "v$newVersion"

git rev-parse -q --verify "refs/tags/$tag" | Out-Null
if ($LASTEXITCODE -eq 0) {
    Write-Host "tag $tag 已存在，已中止" -ForegroundColor Red
    exit 1
}

Write-Step "提交并推送版本改动"
git add -A
Assert-Ok "git add"
git commit -m "chore: 升级版本到 $newVersion"
Assert-Ok "git commit"
git tag -a $tag -m "发布 $tag"
Assert-Ok "git tag"
git push
Assert-Ok "git push"
git push origin $tag
Assert-Ok "git push tag"

# 解析发布说明文件：显式指定优先，其次是 build/发布说明/<tag>.md，最后按提交记录生成临时文件。
function Resolve-NotesFile([string]$Tag) {
    if ($NotesFile) {
        $explicit = if ([System.IO.Path]::IsPathRooted($NotesFile)) { $NotesFile } else { Join-Path $Root $NotesFile }
        if (-not (Test-Path -LiteralPath $explicit -PathType Leaf)) {
            Write-Host "发布说明文件不存在：$NotesFile" -ForegroundColor Red
            exit 1
        }
        return [pscustomobject]@{ Path = (Resolve-Path -LiteralPath $explicit).ProviderPath; Temp = $false }
    }
    $fixed = Join-Path $Root "build/发布说明/$Tag.md"
    if (Test-Path -LiteralPath $fixed -PathType Leaf) {
        return [pscustomobject]@{ Path = $fixed; Temp = $false }
    }
    Write-Host "未找到 build/发布说明/$Tag.md，按提交记录自动生成发布说明" -ForegroundColor DarkYellow
    $prevTag = (& git describe --tags --abbrev=0 "$Tag^" 2>$null)
    $range = if ($LASTEXITCODE -eq 0 -and $prevTag) { "$prevTag..$Tag" } else { $Tag }
    $lines = @(& git log $range --no-merges --pretty=format:"- %s" 2>$null | Where-Object { $_ -and $_ -notmatch '^-\s+chore:\s*升级版本到' })
    $body = @("# $Tag", "", "## 变更") + $lines + @("", "## 版本", "- 产品版本 $oldVersion → $newVersion。")
    $tmp = Join-Path ([System.IO.Path]::GetTempPath()) "nebula-release-$Tag.md"
    [System.IO.File]::WriteAllText($tmp, ($body -join "`n") + "`n", (New-Object System.Text.UTF8Encoding($false)))
    return [pscustomobject]@{ Path = $tmp; Temp = $true }
}

Write-Step "创建 GitHub Release $tag"
$notes = Resolve-NotesFile $tag
gh release create $tag --title $tag --notes-file $notes.Path
Assert-Ok "gh release create"
if ($notes.Temp) { Remove-Item -LiteralPath $notes.Path -Force -ErrorAction SilentlyContinue }

# 工作流按 tag 检出构建，产物由 linux-release / windows-release / macos-release 直接上传到该 Release。
Write-Step "触发云端构建"
gh workflow run linux-release.yml --ref $tag -f "tag=$tag"
Assert-Ok "触发 linux-release.yml"
gh workflow run windows-release.yml --ref $tag -f "tag=$tag"
Assert-Ok "触发 windows-release.yml"
gh workflow run macos-release.yml --ref $tag -f "tag=$tag"
Assert-Ok "触发 macos-release.yml"

Write-Step "完成"
Write-Host "版本 $oldVersion -> $newVersion，已创建 Release $tag 并触发云端构建。" -ForegroundColor Green
gh run list --limit 4
