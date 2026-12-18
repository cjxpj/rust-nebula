# 打包 VS Code 扩展并写入 VSCode插件 云库：调用 vscode-nebula/tools/package.js，
# 输出到 cloud-pkg/VSCode插件/vscode/n-language-<版本>.vsix，替换旧 vsix 并提升该库版本。
. "$PSScriptRoot/common.ps1"

if (-not (Test-Command "node")) {
    Write-Host "缺少 node，请先安装 Node.js" -ForegroundColor Red
    exit 1
}

$pkg = Get-Content -Raw -Encoding UTF8 "vscode-nebula/package.json" | ConvertFrom-Json
$out = "cloud-pkg/VSCode插件/vscode/n-language-$($pkg.version).vsix"

Write-Step "打包 VS Code 扩展 n-language-$($pkg.version).vsix"
node "vscode-nebula/tools/package.js"
Assert-Ok "vscode-nebula/tools/package.js"
Show-Output $out
