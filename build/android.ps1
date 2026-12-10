# 打包 Android 全部 ABI：交叉编译两种静态库 → 资源包 → Gradle assembleRelease → 拷出拆分包。
# 比 主-android-*.ps1 少跑一次 Gradle，供 build/all.ps1 并行调用。
param(
    [string]$NdkPath = ""
)

. "$PSScriptRoot/android-common.ps1"

$ndk = Resolve-NdkPath $NdkPath
Assert-Ndk $ndk

Build-AndroidStaticLib $ndk "aarch64-linux-android" "arm64-v8a" "aarch64-linux-android30-clang.cmd"
Build-AndroidStaticLib $ndk "x86_64-linux-android" "x86_64" "x86_64-linux-android30-clang.cmd"
New-AndroidResPack
Invoke-AndroidGradle $ndk
Copy-AndroidApk "arm64-v8a" "nebula-android-arm64-v8a.apk"
Copy-AndroidApk "x86_64" "nebula-android-x86_64.apk"
