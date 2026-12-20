# 打包 Windows 原生库：nebula.dll / 导入库 / nebula.h → dist/win。
. "$PSScriptRoot/common.ps1"

Write-Step "打包dll：cargo build -p nebula --lib --release"
$target = Use-TargetDir "win"
cargo build -p nebula --lib --release --features standard
Assert-Ok "cargo build nebula"

New-Dir "dist/win"
Copy-Item "$target/release/nebula.dll" "dist/win" -Force -ErrorAction SilentlyContinue
Copy-Item "$target/release/nebula.dll.lib" "dist/win" -Force -ErrorAction SilentlyContinue
Copy-Item "crates/nebula/include/nebula.h" "dist/win" -Force

Get-ChildItem "dist/win" | ForEach-Object { Show-Output $_.FullName }
