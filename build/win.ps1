# 打包 Windows 单文件启动器：内嵌 dist/win/nebula.dll → dist/nebula.exe（依赖 dll.ps1）。
. "$PSScriptRoot/common.ps1"

$dll = "dist/win/nebula.dll"
if (-not (Test-Path $dll -PathType Leaf)) {
    Write-Host "缺少原生产物 $dll，请先执行 build/dll.ps1" -ForegroundColor Red
    exit 1
}

Write-Step "构建启动器与打包器"
$target = Use-TargetDir "win"
cargo build -p nebula-launcher --bin nebula-launcher --release --features standard
Assert-Ok "cargo build nebula-launcher"
cargo build -p nebula-launcher --no-default-features --bin nebula-pack --release
Assert-Ok "cargo build nebula-pack"

# UPX 必须跑在 nebula-pack 之前：包体一旦先追加，尾部能否保住取决于 UPX 对 PE overlay 的处理，
# 顺序反了就只是在赌它原样保留（Windows 正确、ELF 直接坏）。先压缩启动器副本再追加包体，
# NEBULABUNDLE-V2 就一定落在文件最后 16 字节，与 Linux / CI 顺序保持一致。
$launcher = "$target/release/nebula-launcher.exe"
if (Test-Command "upx") {
    Write-Step "upx --lzma -9 启动器（须先于 pack）"
    $launcherUpx = "$target/release/nebula-launcher.upx.exe"
    Copy-Item $launcher $launcherUpx -Force
    upx --lzma -9 $launcherUpx
    Assert-Ok "upx"
    $launcher = $launcherUpx
} else {
    Write-Warning "未找到 upx，跳过压缩"
}

Write-Step "内嵌原生库：$dll"
& "$target/release/nebula-pack.exe" --launcher $launcher `
    --pkg crates/nebula-launcher/assets/pkg `
    --start crates/nebula-launcher/assets/start `
    --dll $dll `
    --out dist/nebula.exe
Assert-Ok "nebula-pack"

# 启动器已内嵌 pkg / start，尾部魔数缺失即说明包体没写进去（release 下会静默不释放资源）。
Assert-BundleTail "dist/nebula.exe"

Remove-Item dist/nebula-portable.exe, dist/pkg, dist/start, dist/nebula.dll -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item "$target/release/nebula-launcher.exe", "$target/release/nebula-launcher.upx.exe", "$target/release/nebula-pack.exe" -Force -ErrorAction SilentlyContinue
Show-Output "dist/nebula.exe"
