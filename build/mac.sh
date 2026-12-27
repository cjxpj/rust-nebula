#!/usr/bin/env bash
# 打包 macOS 单文件启动器：内嵌 libnebula.dylib → dist/mac/nebula。
# 必须在 macOS 上执行（交叉编译 macOS 需要本机 Xcode SDK）。
# 用法：
#   ./build/mac.sh                                        原生架构 → dist/mac/nebula
#   ./build/mac.sh x86_64-apple-darwin dist/mac/nebula-x64 指定目标三元组与输出路径
set -euo pipefail
cd "$(dirname "$0")/.."
# macOS 独占 target/mac，和 win / linux / android 并行时不抢 Cargo 的 build directory 锁。
export CARGO_TARGET_DIR="$PWD/target/mac"

TARGET="${1:-}"
OUT="${2:-dist/mac/nebula}"

echo "==> 构建引擎动态库 / 启动器 / 打包器"
if [ -n "$TARGET" ]; then
  BIN_DIR="$CARGO_TARGET_DIR/$TARGET/release"
  cargo build -p nebula --lib --release --features standard --target "$TARGET"
  cargo build -p nebula-launcher --bin nebula-launcher --release --features standard --target "$TARGET"
else
  BIN_DIR="$CARGO_TARGET_DIR/release"
  cargo build -p nebula --lib --release --features standard
  cargo build -p nebula-launcher --bin nebula-launcher --release --features standard
fi
cargo build -p nebula-launcher --no-default-features --bin nebula-pack --release

echo "==> 内嵌原生库：$BIN_DIR/libnebula.dylib"
mkdir -p "$(dirname "$OUT")"
"$CARGO_TARGET_DIR/release/nebula-pack" \
  --launcher "$BIN_DIR/nebula-launcher" \
  --pkg crates/nebula-launcher/assets/pkg \
  --start crates/nebula-launcher/assets/start \
  --dll "$BIN_DIR/libnebula.dylib" \
  --out "$OUT"
chmod +x "$OUT"

echo "输出：$(pwd)/${OUT}（$(du -h "$OUT" | cut -f1)）"
