# 打包 Linux 原生库：libnebula.so → dist/linux/sdk（需要 cargo-zigbuild）。
. "$PSScriptRoot/common.ps1"

if (-not (Test-Command "cargo-zigbuild")) {
    Write-Host "缺少 cargo-zigbuild：请先安装 cargo-zigbuild 与 zig" -ForegroundColor Red
    exit 1
}

Write-Step "打包so：cargo zigbuild --target x86_64-unknown-linux-gnu -p nebula --lib --release"
$target = Use-TargetDir "linux"
cargo zigbuild --target x86_64-unknown-linux-gnu -p nebula --lib --release --features standard
Assert-Ok "cargo zigbuild nebula"

New-Dir "dist/linux/sdk"
Copy-Item "$target/x86_64-unknown-linux-gnu/release/libnebula.so" "dist/linux/sdk" -Force
Show-Output "dist/linux/sdk/libnebula.so"
