'use strict';

// 纯数据模块：不依赖 vscode，方便在 Node 里做单测。
// 负责把 LSP / CLI 两种来源的诊断统一成编辑器可用的描述。

const CODES = require('./diagnostic-codes.json');

// 与 crates/nebula-launcher/src/bin/cli/lint.rs 的 ENV_CODES 保持一致：
// 单独打开一个库内文件时，这些「库/资源没装好」的报错不代表源码有错。
const ENV_CODES = new Set([
  'NEB0005', // RESOURCE_LOAD_FAILED
  'NEB0006', // IMPORT_FAILED
  'NEB0010', // IMPORT_ERROR
  'NEB0022', // EXT_LOAD_FAILED
  'NEB0023', // DEP_MISMATCH
]);

// 与块结构相关的诊断码：给出「格式化文档」快速修复。
const FORMAT_CODES = new Set([
  'NEB0011', // 块结构（缩进只影响排版）
  'NEB0043', // 条件里的空格
  'NEB0044', // 方括号空格
]);

const UNUSED_CODES = new Set(['NEB0019']);

// 与 crates/nebula/src/fix.rs 对应的整文件自动修正入口：这些警告总能给出单行等价写法。
// NEB0095 只有部分变体可修（涉及连行删除的保持原样），仍走单条快捷修复。
const FIX_CODES = new Set([
  'NEB0042', // 复合赋值
  'NEB0093', // JSON 点路径
  'NEB0096', // 循环起点 0
  'NEB0098', // ==true
  'NEB0099', // 条件方括号
  'NEB0100', // 触发词锚点
  'NEB0102', // !=true → ! 前缀
  'T3-010', // 单调用 try 折叠成 $!
]);

function rangeOf(value) {
  const start = (value && value.range && value.range.start) || { line: 0, character: 0 };
  const end = (value && value.range && value.range.end) || start;
  return {
    start: {
      line: Math.max(0, Number(start.line) || 0),
      character: Math.max(0, Number(start.character) || 0),
    },
    end: {
      line: Math.max(0, Number(end.line) || 0),
      character: Math.max(0, Number(end.character) || 0),
    },
  };
}

/**
 * LSP publishDiagnostics → 编辑器诊断描述。
 * 顺带做：去重、码表补齐（标题 + 处理建议）、环境类错误过滤/降级、忽略码、数量上限。
 */
function normalizeDiagnostics(list, options) {
  const opts = options || {};
  const environment = opts.environmentErrors || 'hide'; // hide | hint | show
  const ignored = new Set(
    (opts.ignoredCodes || []).map((code) => String(code).toUpperCase())
  );
  const maxCount = Number(opts.maxCount) || 200;
  const seen = new Set();
  const out = [];

  for (const raw of Array.isArray(list) ? list : []) {
    const code = String(raw.code || '').toUpperCase();
    const range = rangeOf(raw);
    let severity = Number(raw.severity) || 2;
    const isEnv = ENV_CODES.has(code);

    if (isEnv) {
      if (environment === 'hide') {
        continue;
      }
      if (environment === 'hint') {
        severity = 3;
      }
    }
    if (ignored.has(code)) {
      continue;
    }

    const original = String(raw.message || '').trim();
    const key = [
      range.start.line,
      range.start.character,
      range.end.line,
      range.end.character,
      code,
      original,
    ].join('|');
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);

    const info = CODES[code];
    let message = original;
    if (isEnv && environment !== 'show') {
      message = `[环境依赖] ${message}（在完整库目录 / 运行时中编译通常能解析，非源码错误）`;
    }
    if (info && info.hint) {
      message += `\n\n处理建议：${info.hint}`;
    }

    out.push({
      range,
      severity, // 1 error / 2 warning / 3 information / 4 hint
      code,
      source: raw.source || 'nebula',
      title: info ? info.title : '',
      message,
      tags: UNUSED_CODES.has(code) ? [1] : [], // 1 = Unnecessary
      quickFix: FORMAT_CODES.has(code) ? 'format' : 'ignore',
      isEnv,
    });
    if (out.length >= maxCount) {
      break;
    }
  }
  return out;
}

/** nebula-cli lint --json 的输出：规则 T3-* 与编译期 NEB* 错误 */
function parseLintJson(stdout) {
  let items;
  try {
    items = JSON.parse(String(stdout || '[]'));
  } catch (error) {
    throw new Error(`lint 输出不是合法 JSON：${error.message}`);
  }
  if (!Array.isArray(items)) {
    throw new Error('lint 输出不是数组');
  }
  return items.map((item) => {
    const code = String(item.code || 'LINT').toUpperCase();
    const lineNo = Math.max(0, Number(item.line || 1) - 1);
    const column = Math.max(0, Number(item.column || 1) - 1);
    const length = Math.max(0, Number(item.length || 0));
    const info = CODES[code];
    let message = String(item.message || '');
    if (item.help) {
      message += `\n\n处理建议：${item.help}`;
    }
    return {
      range: {
        start: { line: lineNo, character: column },
        end: { line: lineNo, character: column + length },
      },
      severity: item.severity === 'error' ? 1 : 2,
      code,
      source: 'nebula-lint',
      title: info ? info.title : '',
      message,
      tags: [],
      quickFix: 'ignore',
      isEnv: false,
    };
  });
}

module.exports = {
  CODES,
  ENV_CODES,
  FIX_CODES,
  FORMAT_CODES,
  normalizeDiagnostics,
  parseLintJson,
};
