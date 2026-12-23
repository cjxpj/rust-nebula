'use strict';

// 从 Rust 引擎的 diagnostic.rs 生成 diagnostic-codes.json。
// 用法：node vscode-nebula/tools/sync-codes.js [diagnostic.rs 路径]
// 引擎新增 NEB 诊断码后跑一次即可，避免插件里的说明文案与引擎漂移。

const fs = require('fs');
const path = require('path');

const DEFAULT_SOURCE = path.resolve(
  __dirname,
  '..',
  '..',
  'crates',
  'nebula',
  'src',
  'lang',
  'diagnostic.rs'
);
const TARGET = path.resolve(__dirname, '..', 'diagnostic-codes.json');

function unescapeRustString(raw) {
  return raw
    .replace(/\\"/g, '"')
    .replace(/\\'/g, "'")
    .replace(/\\n/g, '\n')
    .replace(/\\t/g, '\t')
    .replace(/\\\\/g, '\\');
}

function build(sourcePath) {
  const source = fs.readFileSync(sourcePath, 'utf8');

  // pub const UNCLOSED_DOLLAR: &str = "NEB0004";
  const codeByName = new Map();
  const constRe = /pub\s+const\s+([A-Z_0-9]+)\s*:\s*&str\s*=\s*"(NEB\d+)"/g;
  for (const m of source.matchAll(constRe)) {
    codeByName.set(m[1], m[2]);
  }

  // CodeInfo { code: code::XXX, severity: Severity::Warning, title: "…", hint: "…" }
  const stringField = (name) => `${name}\\s*:\\s*"((?:\\\\.|[^"\\\\])*)"`;
  // 双引号字符串整体优先于 `[^}]`：hint 里常写 `变量:@名{ … }`，裸 `[^}]*` 会在字符串内部的花括号处截断。
  const entryRe = /CodeInfo\s*\{((?:"(?:\\.|[^"\\])*"|[^}])*)\}/g;
  const codes = {};
  let count = 0;
  for (const m of source.matchAll(entryRe)) {
    const body = m[1];
    const nameMatch = /code\s*:\s*code::([A-Z_0-9]+)/.exec(body);
    const severityMatch = /severity\s*:\s*Severity::(Warning|Error)/.exec(body);
    const titleMatch = new RegExp(stringField('title')).exec(body);
    const hintMatch = new RegExp(stringField('hint')).exec(body);
    if (!nameMatch || !titleMatch) {
      continue;
    }
    const code = codeByName.get(nameMatch[1]);
    if (!code || codes[code]) {
      continue;
    }
    codes[code] = {
      title: unescapeRustString(titleMatch[1]),
      hint: unescapeRustString(hintMatch ? hintMatch[1] : ''),
      severity: severityMatch ? severityMatch[1].toLowerCase() : 'warning',
    };
    count += 1;
  }
  if (count === 0) {
    throw new Error(`没有从 ${sourcePath} 解析出任何 CodeInfo`);
  }
  return codes;
}

function main() {
  const sourcePath = process.argv[2]
    ? path.resolve(process.argv[2])
    : DEFAULT_SOURCE;
  const codes = build(sourcePath);
  fs.writeFileSync(TARGET, JSON.stringify(codes, null, 2) + '\n', 'utf8');
  console.log(`已生成 ${TARGET}（${Object.keys(codes).length} 个诊断码，来源 ${sourcePath}）`);
}

if (require.main === module) {
  try {
    main();
  } catch (error) {
    console.error(`同步诊断码表失败：${error.message}`);
    process.exit(1);
  }
}

module.exports = { build, unescapeRustString };
