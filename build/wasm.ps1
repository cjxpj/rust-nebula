# 打包 WebAssembly 平台端：wasm/ 独立工程 → dist/wasm/nebula-wasm.zip。
#
# 不要改回 `cargo build -p nebula --target wasm32`：引擎侧的 wasm_api.rs 已删，
# 直接编引擎只会得到一个没有任何 wasm-bindgen 导出的 cdylib（约 0.3 MB），
# 加载时找不到 dic_run。导出层的唯一实现在 wasm/src/lib.rs。
. "$PSScriptRoot/common.ps1"

if (-not (Test-Command "wasm-pack")) {
    Write-Host "缺少 wasm-pack：cargo install wasm-pack --locked" -ForegroundColor Red
    exit 1
}

Write-Step "构建 wasm 包：wasm-pack build --target web"
Push-Location "wasm"
try {
    wasm-pack build --target web
    Assert-Ok "wasm-pack build"

    # 源码与产物导出一旦漂移就在这里拦住（README 约定：改 src/lib.rs 必须重跑）
    Write-Step "校验导出绑定：node tools/check-bindings.js"
    node "tools/check-bindings.js"
    Assert-Ok "check-bindings"
} finally {
    Pop-Location
}

Write-Step "打包 dist/wasm/nebula-wasm.zip"
New-Dir "dist/wasm"
$zip = "dist/wasm/nebula-wasm.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }

# wasm-bindgen 的 JS 胶水与 .d.ts 必须和 .wasm 一起发，单发 .wasm 加载不了；
# wasm-pack 顺手写的 .gitignore 不进发布包。
$files = @(
    "wasm/pkg/nebula_wasm.js",
    "wasm/pkg/nebula_wasm.d.ts",
    "wasm/pkg/nebula_wasm_bg.wasm",
    "wasm/pkg/nebula_wasm_bg.wasm.d.ts",
    "wasm/pkg/package.json",
    "wasm/pkg/README.md"
)
foreach ($f in $files) {
    if (-not (Test-Path $f -PathType Leaf)) {
        Write-Host "缺少 wasm 产物：$f（wasm-pack 构建可能未完成）" -ForegroundColor Red
        exit 1
    }
}
Compress-Archive -Path $files -DestinationPath $zip -CompressionLevel Optimal
Show-Output $zip
