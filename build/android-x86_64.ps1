# 打包 Android x86_64 安装包（模拟器）→ dist/android/nebula-android-x86_64.apk。
# 步骤：交叉编译 x86_64 静态库 → 重建资源包 → Gradle assembleRelease → 拷出 x86_64 拆分包。
param(
    [string]$NdkPath = ""
)

. "$PSScriptRoot/android-common.ps1"

$ndk = Resolve-NdkPath $NdkPath
Assert-Ndk $ndk

Build-AndroidStaticLib $ndk "x86_64-linux-android" "x86_64" "x86_64-linux-android30-clang.cmd"
New-AndroidResPack
Invoke-AndroidGradle $ndk
Copy-AndroidApk "x86_64" "nebula-android-x86_64.apk"
