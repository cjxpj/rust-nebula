# 一键打包全部平台：管理面板前端 + VS Code 扩展 → Windows / Linux / WASM / Android 并行。
#
# 为什么现在能并行：每个平台脚本都会调用 common.ps1 的 Use-TargetDir 切到自己的
# target/<平台> 目录，Cargo 的 build directory 锁按 target 根判定，分目录后互不排队；
# nebula-pack 等中间产物也各在各的目录里，不会再出现一个任务删掉另一个正在用的二进制。
# 代价是每个平台各自编一遍依赖（首次多一份全量编译时间与磁盘），之后增量仍然很快。
#
# 面板前端必须先串行构建完：win / linux 的 nebula-pack 与 android 的资源包都要内嵌
# crates/nebula-launcher/assets/pkg/管理面板/public。
#
# VS Code 扩展不进 dist，也不作为 Release 产物：由 build/vscode.ps1 写入
# cloud-pkg/VSCode插件/vscode/，由 VSCode插件 云库单独发布。
#
# 用法：
#   ./build/all.ps1                 全量并行（含面板前端与 VS Code 扩展）
#   ./build/all.ps1 -Clean          先清空 dist 再开始
#   ./build/all.ps1 -SkipFrontend   跳过面板前端（前端没改时）
#   ./build/all.ps1 -SkipVscode     跳过 VS Code 扩展（扩展没改时）
#   ./build/all.ps1 -SkipAndroid    只打桌面三端
param(
    [switch]$Clean,
    [switch]$SkipFrontend,
    [switch]$SkipVscode,
    [switch]$SkipWindows,
    [switch]$SkipLinux,
    [switch]$SkipWasm,
    [switch]$SkipAndroid
)

. "$PSScriptRoot/common.ps1"

$totalWatch = [System.Diagnostics.Stopwatch]::StartNew()

# RC_PATH：受限环境（沙箱拦 reg.exe）下 winresource 探测不到 Windows SDK，
# 会拼出相对路径 bin\x64\rc.exe 报 os error 3。这里直接按版本号找 rc.exe
# 并写进环境变量 —— release 的启动器与 debug 的 nebula-res-pack 都读它。
function Resolve-RcPath {
    if ($env:RC_PATH -and (Test-Path -LiteralPath $env:RC_PATH)) { return $env:RC_PATH }
    $roots = @(
        "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
        "$env:ProgramFiles\Windows Kits\10\bin"
    )
    foreach ($root in $roots) {
        if (-not (Test-Path -LiteralPath $root)) { continue }
        $ver = Get-ChildItem -LiteralPath $root -Directory -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -match '^10\.\d+\.\d+' } |
            Sort-Object { [version]$_.Name } -Descending |
            Select-Object -First 1
        if ($ver) {
            $rc = Join-Path $ver.FullName "x64\rc.exe"
            if (Test-Path -LiteralPath $rc) { return $rc }
        }
    }
    return $null
}

# 阶段标题：与 common.ps1 的 Write-Step（==>）区分开，方便在长日志里定位。
function Step([string]$No, [string]$Name) {
    Write-Host ""
    Write-Host "===== [$No] $Name =====" -ForegroundColor Magenta
}

# 把多个脚本拼成一条子进程命令：任一脚本退出码非 0 就整体退出。
function Join-Scripts([string[]]$Paths) {
    $parts = foreach ($p in $Paths) { "& '" + $p + "'" }
    return ($parts -join '; if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }; ')
}

# 在独立 powershell 子进程里跑一个平台阶段；子进程与父进程共用控制台，日志实时可见。
# 不用 Start-Process -PassThru：PS 5.1 下它的 ExitCode 在 WaitForExit 之后取不到，
# 失败会被当成成功，这里直接用 System.Diagnostics.Process 拿真实退出码。
function Start-Stage([string]$Name, [string]$Command) {
    Write-Host "启动 [$Name]" -ForegroundColor DarkGray
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = "powershell"
    $psi.Arguments = '-NoProfile -ExecutionPolicy Bypass -Command "' + $Command + '"'
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $false
    return [pscustomobject]@{
        Name    = $Name
        Process = [System.Diagnostics.Process]::Start($psi)
    }
}

$rc = Resolve-RcPath
if ($rc) {
    $env:RC_PATH = $rc
    Write-Host "RC_PATH = $rc" -ForegroundColor DarkGray
} else {
    Write-Warning "未找到 rc.exe（Windows SDK 10），Windows 图标与版本信息会嵌入失败"
}

if ($Clean) {
    Step "0/6" "清空 dist"
    if (Test-Path -LiteralPath "dist") {
        Get-ChildItem -LiteralPath "dist" -Force | ForEach-Object {
            Remove-Item -LiteralPath $_.FullName -Recurse -Force -Confirm:$false
        }
    }
}

if (-not $SkipFrontend) {
    Step "1/6" "管理面板前端 → pkg/管理面板/public"
    Push-Location "frontend"
    try {
        npm run build:panel
        Assert-Ok "npm run build:panel"
    } finally {
        Pop-Location
    }
}

if (-not $SkipVscode) {
    Step "2/6" "VS Code 扩展 → cloud-pkg/VSCode插件/vscode"
    & "$PSScriptRoot/vscode.ps1"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

# 各平台互不依赖，前端构建完后一次性并行启动。
$running = @()
if (-not $SkipWindows) {
    $running += Start-Stage "Windows" (Join-Scripts @("$PSScriptRoot/dll.ps1", "$PSScriptRoot/win.ps1"))
}
if (-not $SkipLinux) {
    $running += Start-Stage "Linux" (Join-Scripts @("$PSScriptRoot/so.ps1", "$PSScriptRoot/linux.ps1"))
}
if (-not $SkipWasm) {
    $running += Start-Stage "WASM" (Join-Scripts @("$PSScriptRoot/wasm.ps1"))
}
if (-not $SkipAndroid) {
    $running += Start-Stage "Android" (Join-Scripts @("$PSScriptRoot/android.ps1"))
}

$failed = @()
foreach ($stage in $running) {
    $stage.Process.WaitForExit()
    if ($stage.Process.ExitCode -ne 0) {
        Write-Host ("[$($stage.Name)] 失败（退出码 $($stage.Process.ExitCode)）") -ForegroundColor Red
        $failed += $stage.Name
    } else {
        Write-Host ("[$($stage.Name)] 完成") -ForegroundColor Green
    }
}

if (-not $SkipLinux -and (Test-Path "dist/linux/nebula" -PathType Leaf)) {
    # 发布资产名由 GitHub Release 决定（nebula-linux-x64），脚本产物仍叫 nebula
    Copy-Item "dist/linux/nebula" "dist/linux/nebula-linux-x64" -Force
}

if ($failed.Count -gt 0) {
    Write-Host ("并行打包失败：$($failed -join ' / ')") -ForegroundColor Red
    exit 1
}

Step "完成" "产物汇总"
$assets = @(
    "dist/nebula.exe",
    "dist/linux/nebula-linux-x64",
    "dist/wasm/nebula-wasm.zip",
    "dist/android/nebula-android-arm64-v8a.apk",
    "dist/android/nebula-android-x86_64.apk"
)
foreach ($a in $assets) {
    if (Test-Path -LiteralPath $a -PathType Leaf) {
        Show-Output $a
    } else {
        Write-Host "缺少：$a" -ForegroundColor Yellow
    }
}
$vsix = Get-ChildItem "cloud-pkg/VSCode插件/vscode" -Filter *.vsix -File -ErrorAction SilentlyContinue |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if ($vsix) {
    Show-Output $vsix.FullName
} else {
    Write-Host "缺少：cloud-pkg/VSCode插件/vscode/*.vsix" -ForegroundColor Yellow
}
Write-Host ("总耗时 {0:N1} 分钟" -f $totalWatch.Elapsed.TotalMinutes) -ForegroundColor Cyan
