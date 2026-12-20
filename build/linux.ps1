# 打包 Linux 单文件启动器：内嵌 dist/linux/sdk/libnebula.so → dist/linux/nebula（依赖 so.ps1）。
. "$PSScriptRoot/common.ps1"

if (-not (Test-Command "cargo-zigbuild")) {
    Write-Host "缺少 cargo-zigbuild：请先安装 cargo-zigbuild 与 zig" -ForegroundColor Red
    exit 1
}

$so = "dist/linux/sdk/libnebula.so"
if (-not (Test-Path $so -PathType Leaf)) {
    Write-Host "缺少原生产物 $so，请先执行 build/so.ps1" -ForegroundColor Red
    exit 1
}

Write-Step "构建 Linux 启动器与打包器"
$target = Use-TargetDir "linux"
cargo zigbuild --target x86_64-unknown-linux-gnu -p nebula-launcher --bin nebula-launcher --release --features standard
Assert-Ok "cargo zigbuild nebula-launcher"
cargo build -p nebula-launcher --no-default-features --bin nebula-pack --release
Assert-Ok "cargo build nebula-pack"

# UPX 必须跑在 nebula-pack 之前：UPX 压缩 ELF 会在尾部追加自身元数据，
# 反过来会让 NEBULABUNDLE-V2 不在最后 16 字节，read_self() 读不到包体（静默不释放资源）。
$launcher = "$target/x86_64-unknown-linux-gnu/release/nebula-launcher"
if (Test-Command "upx") {
    Write-Step "upx -9 启动器（须先于 pack）"
    $launcherUpx = "$target/x86_64-unknown-linux-gnu/release/nebula-launcher.upx"
    Copy-Item $launcher $launcherUpx -Force
    upx -9 $launcherUpx
    Assert-Ok "upx"
    $launcher = $launcherUpx
} else {
    Write-Warning "未找到 upx，跳过压缩"
}

Write-Step "内嵌原生库：$so"
& "$target/release/nebula-pack.exe" --launcher $launcher `
    --pkg crates/nebula-launcher/assets/pkg `
    --start crates/nebula-launcher/assets/start `
    --dll $so `
    --out dist/linux/nebula
Assert-Ok "nebula-pack"
Assert-BundleTail "dist/linux/nebula"

Remove-Item dist/linux/nebula-portable, dist/linux/pkg, dist/linux/start -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item "$target/x86_64-unknown-linux-gnu/release/nebula-launcher.upx" -Force -ErrorAction SilentlyContinue
Remove-Item "$target/release/nebula-pack.exe" -Force -ErrorAction SilentlyContinue
Show-Output "dist/linux/nebula"
