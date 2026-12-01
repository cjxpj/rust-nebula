# 打包 WebAssembly 引擎：nebula.wasm → dist/wasm。
. "$PSScriptRoot/common.ps1"

Write-Step "打包wasm：cargo build -p nebula --lib --release --target wasm32-unknown-unknown"
cargo build -p nebula --lib --release --target wasm32-unknown-unknown
Assert-Ok "cargo build wasm"

New-Dir "dist/wasm"
Copy-Item "target/wasm32-unknown-unknown/release/nebula.wasm" "dist/wasm" -Force
Show-Output "dist/wasm/nebula.wasm"
