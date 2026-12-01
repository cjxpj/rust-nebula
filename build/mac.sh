#!/usr/bin/env bash
# 打包 macOS 单文件启动器：内嵌 libnebula.dylib → dist/mac/nebula。
# 必须在 macOS 上执行（交叉编译 macOS 需要本机 Xcode SDK）。
set -euo pipefail
cd "$(dirname "$0")/.."

echo "==> 构建引擎动态库 / 启动器 / 打包器"
cargo build -p nebula --lib --release
cargo build -p nebula-launcher --bin nebula-launcher --release
cargo build -p nebula-launcher --no-default-features --bin nebula-pack --release

echo "==> 内嵌原生库：target/release/libnebula.dylib"
mkdir -p dist/mac
./target/release/nebula-pack \
  --launcher target/release/nebula-launcher \
  --pkg crates/nebula-launcher/assets/pkg \
  --start crates/nebula-launcher/assets/start \
  --dll target/release/libnebula.dylib \
  --out dist/mac/nebula
chmod +x dist/mac/nebula

echo "输出：$(pwd)/dist/mac/nebula（$(du -h dist/mac/nebula | cut -f1)）"
