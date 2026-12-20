# Android 打包共用：NDK 定位、ABI 静态库编译、资源包、Gradle 与 APK 拷贝。
. "$PSScriptRoot/common.ps1"

# Android 两个 ABI 共用 target/android，Gradle 一次 assembleRelease 出全部分包；
# 与 win / linux / wasm 并行时互不抢 Cargo 锁。
$target = Use-TargetDir "android"

# 解析 NDK 路径：显式参数 → ANDROID_NDK_HOME → 本机默认目录。
function Resolve-NdkPath([string]$NdkPath) {
    if (-not [string]::IsNullOrWhiteSpace($NdkPath)) { return $NdkPath }
    if ($env:ANDROID_NDK_HOME) { return $env:ANDROID_NDK_HOME }
    return "E:\android-sdk\ndk"
}

# 校验 NDK 工具链目录存在。
function Assert-Ndk([string]$NdkPath) {
    if (-not (Test-Path $NdkPath)) {
        Write-Host "找不到 NDK：$NdkPath（可用 -NdkPath 或 ANDROID_NDK_HOME 指定）" -ForegroundColor Red
        exit 1
    }
    $toolBin = Join-Path $NdkPath "toolchains\llvm\prebuilt\windows-x86_64\bin"
    if (-not (Test-Path $toolBin)) {
        Write-Host "找不到 NDK 工具链目录：$toolBin" -ForegroundColor Red
        exit 1
    }
}

# 交叉编译指定 ABI 的 libnebula.a，并放到 CMake 的 prebuilt 目录。
function Build-AndroidStaticLib([string]$NdkPath, [string]$RustTarget, [string]$Abi, [string]$ClangName) {
    $toolBin = Join-Path $NdkPath "toolchains\llvm\prebuilt\windows-x86_64\bin"
    $clang = Join-Path $toolBin $ClangName
    if (-not (Test-Path $clang)) {
        Write-Host "缺少 NDK 编译器：$clang" -ForegroundColor Red
        exit 1
    }
    # minSdk 30 与 android/app/build.gradle.kts 保持一致（clang 名里的 30）
    $upper = $RustTarget.ToUpper().Replace("-", "_")
    $lower = $RustTarget.Replace("-", "_")
    Set-Item -Path "env:CARGO_TARGET_${upper}_LINKER" -Value $clang
    Set-Item -Path "env:CC_$lower" -Value $clang
    Set-Item -Path "env:AR_$lower" -Value (Join-Path $toolBin "llvm-ar.exe")

    Write-Step "编译静态库 $RustTarget（$Abi）"
    cargo rustc -p nebula --features full,standard --release --lib --target $RustTarget --crate-type staticlib
    Assert-Ok "cargo rustc $RustTarget"
    Copy-Item "$target/$RustTarget/release/libnebula.a" "android/app/src/main/cpp/prebuilt/$Abi/libnebula.a" -Force
}

# 重建内置词库资源包（pkg/ + start/ 的 zstd 归档）。
function New-AndroidResPack {
    Write-Step "重建内置词库资源包 android/app/src/main/assets/nebula-res.bin"
    cargo run -q -p nebula-launcher --bin nebula-res-pack -- --in crates/nebula-launcher/assets --out android/app/src/main/assets/nebula-res.bin
    Assert-Ok "nebula-res-pack"
}

# 执行 Gradle 打包（生成所有 ABI 拆分包）。
function Invoke-AndroidGradle([string]$NdkPath) {
    Write-Step "Gradle assembleRelease"
    $env:ANDROID_NDK_HOME = $NdkPath
    Push-Location "android"
    try {
        ./gradlew.bat :app:assembleRelease --console=plain
        Assert-Ok "gradlew assembleRelease"
    } finally {
        Pop-Location
    }
}

# 拷贝指定 ABI 的拆分包到 dist/android，并可指定输出文件名。
function Copy-AndroidApk([string]$Abi, [string]$FileName) {
    New-Dir "dist/android"
    $src = "android/app/build/outputs/apk/release/app-$Abi-release.apk"
    $dst = "dist/android/$FileName"
    Copy-Item $src $dst -Force
    Show-Output $dst
}
