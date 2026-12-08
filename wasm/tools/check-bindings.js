#!/usr/bin/env node
// 校验 wasm 产物与源码导出是否一致。
//
// 背景：产物由 wasm-pack 构建、且不入库（wasm/pkg/.gitignore 为 *），
// 改了 wasm/src/lib.rs 却忘了重新构建时，JS 侧会拿到旧接口且毫无提示。
// 这个脚本把「源码里有、产物里没有」和「产物里有、源码里已删」都判为失败。
//
// 用法：node wasm/tools/check-bindings.js

const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..');
const srcPath = path.join(root, 'src', 'lib.rs');
const dtsPath = path.join(root, 'pkg', 'nebula_wasm.d.ts');

function fail(msg) {
  console.error(`check-bindings: ${msg}`);
  process.exit(1);
}

if (!fs.existsSync(srcPath)) fail(`找不到源码 ${srcPath}`);
if (!fs.existsSync(dtsPath)) {
  fail(`找不到产物声明 ${dtsPath}\n先执行：cd wasm && wasm-pack build --target web`);
}

const src = fs.readFileSync(srcPath, 'utf8');
const dts = fs.readFileSync(dtsPath, 'utf8');

// 源码：`#[wasm_bindgen]` / `#[wasm_bindgen(...)]` 紧跟的 `pub fn 名字`
const fromSource = new Set(
  [...src.matchAll(/#\[wasm_bindgen[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*pub\s+fn\s+(\w+)/g)].map(
    (m) => m[1],
  ),
);

// 产物：`.d.ts` 里 `export function 名字`
// wasm-bindgen 会自带初始化函数，不属于我们的导出，比较时排除。
const GENERATED = new Set(['init', 'initSync', '__wbg_init']);
const fromPkg = new Set(
  [...dts.matchAll(/^export function (\w+)/gm)]
    .map((m) => m[1])
    .filter((n) => !GENERATED.has(n)),
);

if (fromSource.size === 0) fail('源码里没解析到任何 #[wasm_bindgen] pub fn，正则可能需要更新');

const missing = [...fromSource].filter((n) => !fromPkg.has(n));
const extra = [...fromPkg].filter((n) => !fromSource.has(n));

if (missing.length || extra.length) {
  if (missing.length) console.error(`产物缺少（源码有）：${missing.join(', ')}`);
  if (extra.length) console.error(`产物多余（源码已删）：${extra.join(', ')}`);
  fail('wasm 产物与源码不一致，请重新构建：cd wasm && wasm-pack build --target web');
}

console.log(`check-bindings: ${fromSource.size} 个导出一致（${[...fromSource].join(', ')}）`);
