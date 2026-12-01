# 打包 Android arm64-v8a 安装包 → dist/android/nebula-android-arm64-v8a.apk。
# 步骤：交叉编译 arm64 静态库 → 重建资源包 → Gradle assembleRelease → 拷出 arm64 拆分包。
param(
    [string]$NdkPath = ""
)

. "$PSScriptRoot/android-common.ps1"

$ndk = Resolve-NdkPath $NdkPath
Assert-Ndk $ndk

Build-AndroidStaticLib $ndk "aarch64-linux-android" "arm64-v8a" "aarch64-linux-android30-clang.cmd"
New-AndroidResPack
Invoke-AndroidGradle $ndk

Copy-AndroidApk "arm64-v8a" "nebula-android-arm64-v8a.apk"
