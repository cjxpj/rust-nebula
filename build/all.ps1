# 一键打包全部平台：管理面板前端 → Windows → Linux → WASM → Android。
#
# 为什么串行而不并行：Cargo 对整个 target/ 只有一把 build directory 锁，
# 不同 triple 的 cargo 并发也会排队（日志刷 Blocking waiting for file lock on
# build directory），并行只会让日志交错、总耗时基本不变。真要并行，得先让
# win.ps1 / linux.ps1 不再写死 target/... 路径、支持独立 CARGO_TARGET_DIR。
#
# 用法：
#   ./build/all.ps1                 全量（含面板前端）
#   ./build/all.ps1 -Clean          先清空 dist 再开始
#   ./build/all.ps1 -SkipFrontend   跳过面板前端（前端没改时）
#   ./build/all.ps1 -SkipAndroid    只打桌面三端
param(
    [switch]$Clean,
    [switch]$SkipFrontend,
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

$rc = Resolve-RcPath
if ($rc) {
    $env:RC_PATH = $rc
    Write-Host "RC_PATH = $rc" -ForegroundColor DarkGray
} else {
    Write-Warning "未找到 rc.exe（Windows SDK 10），Windows 图标与版本信息会嵌入失败"
}

if ($Clean) {
    Step "0/5" "清空 dist"
    if (Test-Path -LiteralPath "dist") {
        Get-ChildItem -LiteralPath "dist" -Force | ForEach-Object {
            Remove-Item -LiteralPath $_.FullName -Recurse -Force -Confirm:$false
        }
    }
}

if (-not $SkipFrontend) {
    Step "1/5" "管理面板前端 → pkg/管理面板/public"
    Push-Location "frontend"
    try {
        npm run build:panel
        Assert-Ok "npm run build:panel"
    } finally {
        Pop-Location
    }
}

if (-not $SkipWindows) {
    Step "2/5" "Windows：nebula.dll → nebula.exe"
    & "$PSScriptRoot/dll.ps1"
    & "$PSScriptRoot/win.ps1"
}

if (-not $SkipLinux) {
    Step "3/5" "Linux：libnebula.so → nebula-linux-x64"
    & "$PSScriptRoot/so.ps1"
    & "$PSScriptRoot/linux.ps1"
    # 发布资产名由 GitHub Release 决定（nebula-linux-x64），脚本产物仍叫 nebula
    Copy-Item "dist/linux/nebula" "dist/linux/nebula-linux-x64" -Force
}

if (-not $SkipWasm) {
    Step "4/5" "WebAssembly：wasm-pack → nebula-wasm.zip"
    & "$PSScriptRoot/wasm.ps1"
}

if (-not $SkipAndroid) {
    Step "5/5" "Android：双 ABI 静态库 → 资源包 → Gradle"
    # 直接复用 android-common 的构件，避免再走主-android-*.ps1 重编一遍静态库
    . "$PSScriptRoot/android-common.ps1"
    $ndk = Resolve-NdkPath ""
    Assert-Ndk $ndk
    Build-AndroidStaticLib $ndk "aarch64-linux-android" "arm64-v8a" "aarch64-linux-android30-clang.cmd"
    Build-AndroidStaticLib $ndk "x86_64-linux-android" "x86_64" "x86_64-linux-android30-clang.cmd"
    New-AndroidResPack
    Invoke-AndroidGradle $ndk
    Copy-AndroidApk "arm64-v8a" "nebula-android-arm64-v8a.apk"
    Copy-AndroidApk "x86_64" "nebula-android-x86_64.apk"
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
Write-Host ("总耗时 {0:N1} 分钟" -f $totalWatch.Elapsed.TotalMinutes) -ForegroundColor Cyan
