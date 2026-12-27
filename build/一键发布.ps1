# 一键发布：升级版本号 → 提交推送 → 打 tag → 创建 GitHub Release → 触发 Linux / Windows / macOS 云端构建上传。
# 用法：
#   ./build/一键发布.ps1            补丁位 +1（如 0.12.4 -> 0.12.5）
#   ./build/一键发布.ps1 0.13.0     升级到指定版本
param(
    [Parameter(Position = 0)]
    [string]$Version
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

Write-Step "创建 GitHub Release $tag"
gh release create $tag --title $tag --generate-notes
Assert-Ok "gh release create"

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
