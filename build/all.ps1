# 一键打包全部平台：管理面板前端 + VS Code 扩展 → Windows / Linux / WASM / Android 并行 + macOS 云端构建。
#
# 为什么现在能并行：每个平台脚本都会调用 common.ps1 的 Use-TargetDir 切到自己的
# target/<平台> 目录，Cargo 的 build directory 锁按 target 根判定，分目录后互不排队；
# nebula-pack 等中间产物也各在各的目录里，不会再出现一个任务删掉另一个正在用的二进制。
# 代价是每个平台各自编一遍依赖（首次多一份全量编译时间与磁盘），之后增量仍然很快。
#
# 面板前端必须先串行构建完：win / linux 的 nebula-pack、android 的资源包与 macOS 云端构建
# 都要内嵌 crates/nebula-launcher/assets/pkg/管理面板/public。
#
# macOS 必须在装有 Xcode SDK 的 macOS 上打包，Windows / Linux 无法本机交叉编译：
# 由 GitHub Actions（.github/workflows/macos-build.yml）在 macOS runner 上构建 x64 / arm64
# 两个产物并下载到 dist/mac，与本地各平台并行。要求当前分支已推送到远端且已安装 gh CLI
# （工作区有未提交改动时云端构建只含已推送提交，会给出警告）；-SkipMac 可跳过。
#
# VS Code 扩展不进 dist，也不作为 Release 产物：由 build/vscode.ps1 写入
# cloud-pkg/VSCode插件/vscode/，由 VSCode插件 云库单独发布。
#
# 用法：
#   ./build/all.ps1                 全量（含面板前端、VS Code 扩展与 macOS 云端构建）
#   ./build/all.ps1 -Clean          先清空 dist 再开始
#   ./build/all.ps1 -SkipFrontend   跳过面板前端（前端没改时）
#   ./build/all.ps1 -SkipVscode     跳过 VS Code 扩展（扩展没改时）
#   ./build/all.ps1 -SkipAndroid    只打桌面三端
#   ./build/all.ps1 -SkipMac        跳过 macOS 云端构建
param(
    [switch]$Clean,
    [switch]$SkipFrontend,
    [switch]$SkipVscode,
    [switch]$SkipWindows,
    [switch]$SkipLinux,
    [switch]$SkipWasm,
    [switch]$SkipAndroid,
    [switch]$SkipMac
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

# 触发 macOS 云端构建（本机无法交叉编译 macOS），成功返回 run id，失败返回 $null。
function Start-MacStage {
    if (-not (Test-Command "gh")) {
        Write-Host "缺少 gh CLI，无法触发 macOS 云端构建（可加 -SkipMac 跳过）" -ForegroundColor Red
        return $null
    }
    $ref = (& git rev-parse --abbrev-ref HEAD 2>$null)
    if ($LASTEXITCODE -ne 0 -or -not $ref -or $ref -eq 'HEAD') {
        Write-Host "无法确定当前分支，无法触发 macOS 云端构建（可加 -SkipMac 跳过）" -ForegroundColor Red
        return $null
    }
    $dirty = & git status --porcelain 2>$null
    if ($dirty) {
        Write-Warning "工作区有未提交改动：macOS 云端构建基于 $ref 的最新提交，不包含本地未提交改动"
    }
    $existing = @(& gh run list --workflow macos-build.yml --branch $ref --limit 20 --json databaseId 2>$null |
        ConvertFrom-Json | ForEach-Object { "$($_.databaseId)" })
    & gh workflow run macos-build.yml --ref $ref
    if ($LASTEXITCODE -ne 0) {
        Write-Host "触发 macos-build.yml 失败（确认该工作流已推送到 $ref）" -ForegroundColor Red
        return $null
    }
    $runId = $null
    for ($i = 0; $i -lt 20 -and -not $runId; $i++) {
        Start-Sleep -Seconds 3
        $runs = & gh run list --workflow macos-build.yml --branch $ref --limit 20 --json databaseId,createdAt 2>$null | ConvertFrom-Json
        $run = $runs | Where-Object { $existing -notcontains "$($_.databaseId)" } |
            Sort-Object createdAt -Descending | Select-Object -First 1
        if ($run) { $runId = "$($run.databaseId)" }
    }
    if (-not $runId) {
        Write-Host "未找到新建的 macOS 云端构建运行" -ForegroundColor Red
        return $null
    }
    Write-Host "macOS 云端构建已触发（$ref，run $runId）" -ForegroundColor DarkGray
    return $runId
}

# 等待 macOS 云端构建完成并把 x64 / arm64 产物下载到 dist/mac。
function Wait-MacStage([string]$RunId) {
    while ($true) {
        $run = & gh run view $RunId --json status,conclusion 2>$null | ConvertFrom-Json
        if (-not $run) {
            Start-Sleep -Seconds 15
            continue
        }
        if ($run.status -eq 'completed') {
            if ($run.conclusion -ne 'success') {
                Write-Host "macOS 云端构建失败（run $RunId，$($run.conclusion)）：gh run view $RunId --log-failed" -ForegroundColor Red
                return $false
            }
            break
        }
        Start-Sleep -Seconds 20
    }
    New-Dir "dist/mac"
    Remove-Item "dist/mac/nebula-macos-x64", "dist/mac/nebula-macos-arm64" -Force -ErrorAction SilentlyContinue
    & gh run download $RunId -n nebula-macos -D "dist/mac"
    if ($LASTEXITCODE -ne 0) {
        Write-Host "下载 macOS 产物失败（run $RunId）" -ForegroundColor Red
        return $false
    }
    $ok = $true
    foreach ($f in @("dist/mac/nebula-macos-x64", "dist/mac/nebula-macos-arm64")) {
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) {
            Write-Host "缺少 macOS 产物：$f" -ForegroundColor Red
            $ok = $false
        }
    }
    return $ok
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

# macOS 云端构建先触发，和本地各平台并行跑。
$macRun = $null
if (-not $SkipMac) {
    $macRun = Start-MacStage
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

if (-not $SkipMac) {
    if ($macRun) {
        Write-Host "等待 macOS 云端构建（run $macRun）..." -ForegroundColor DarkGray
        if (Wait-MacStage $macRun) {
            Write-Host "[macOS] 完成" -ForegroundColor Green
        } else {
            $failed += "macOS"
        }
    } else {
        $failed += "macOS"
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
    "dist/android/nebula-android-x86_64.apk",
    "dist/mac/nebula-macos-x64",
    "dist/mac/nebula-macos-arm64"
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
