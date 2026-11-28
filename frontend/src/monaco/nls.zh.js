/**
 * Monaco 中文化覆盖层。
 *
 * Monaco 的 ESM 版本不带语言包：`nls.localize(data, message)` 在源码模式下
 * `data` 是字符串，函数直接返回 `message`（英文原文），根本没有可供替换的索引表。
 * 所以汉化只能在 localize 这一层做「英文原文 → 中文」的映射。
 *
 * 由 vite.config.js 里的 `monacoNlsZh()` 把 monaco 内部对 `nls.js` 的导入重定向到本文件，
 * 因此右键菜单、命令面板、菜单栏等所有走 localize 的文案都会经过这里。
 *
 * 注意：本文件**不能 import 任何东西**（包括 monaco 自己的 nls.messages.js）——
 * monaco 是被 Vite 预构建的，一旦这里引用了包名，预构建就会多出一个入口并反复重建缓存。
 * getNLSMessages / getNLSLanguage 的实现与 monaco 的 nls.messages.js 完全一致，直接内联。
 *
 * 约定：
 * - 键必须是 monaco 源码里 localize() 的**第二个参数原文**（含标点、大小写都要一致）；
 * - 查不到就原样返回英文，不会报错，升级 monaco 后新词条最多是英文，不会白屏；
 * - 带 `&&` 的是桌面版菜单栏助记符，Web 下面板用不到，不收录。
 */

export function getNLSMessages() {
  return globalThis._VSCODE_NLS_MESSAGES
}

export function getNLSLanguage() {
  return globalThis._VSCODE_NLS_LANGUAGE
}

const ZH = new Map(
  Object.entries({
    // ── 剪贴板 ────────────────────────────────────────────────
    Cut: '剪切',
    Copy: '复制',
    Paste: '粘贴',
    'Copy As': '复制为',
    Share: '共享',
    'Copy With Syntax Highlighting': '复制为带语法高亮的内容',

    // ── 查找 / 替换 ───────────────────────────────────────────
    Find: '查找',
    Replace: '替换',
    'Find Next': '查找下一个',
    'Find Previous': '查找上一个',
    'Find With Selection': '使用选定内容查找',
    'Find With Arguments': '带参数查找',
    'Find Next Selection': '查找下一个选定内容',
    'Find Previous Selection': '查找上一个选定内容',
    'Go to Match...': '转到匹配项...',
    'Go to Line/Column...': '转到行/列...',
    'Change All Occurrences': '更改所有匹配项',
    'Select All Occurrences of Find Match': '选择所有查找匹配项',
    'Add Selection To Next Find Match': '将选择添加到下一个查找匹配项',
    'Add Selection To Previous Find Match': '将选择添加到上一个查找匹配项',
    'Move Last Selection To Next Find Match': '将最后一个选择移到下一个查找匹配项',
    'Move Last Selection To Previous Find Match': '将最后一个选择移到上一个查找匹配项',

    // ── 多光标 ────────────────────────────────────────────────
    'Add Cursor Above': '在上面添加光标',
    'Add Cursor Below': '在下面添加光标',
    'Add Cursors to Line Ends': '在行尾添加光标',
    'Add Cursors To Top': '在顶部添加光标',
    'Add Cursors To Bottom': '在底部添加光标',
    'Focus Next Cursor': '聚焦下一个光标',
    'Focus Previous Cursor': '聚焦上一个光标',

    // ── 行操作 ────────────────────────────────────────────────
    'Copy Line Up': '向上复制行',
    'Copy Line Down': '向下复制行',
    'Move Line Up': '向上移动行',
    'Move Line Down': '向下移动行',
    'Duplicate Selection': '复制选定内容',
    'Sort Lines Ascending': '按升序排序行',
    'Sort Lines Descending': '按降序排序行',
    'Delete Duplicate Lines': '删除重复行',
    'Trim Trailing Whitespace': '删除尾随空格',
    'Delete Line': '删除行',
    'Indent Line': '缩进行',
    'Outdent Line': '减少行缩进',
    'Insert Line Above': '在上面插入行',
    'Insert Line Below': '在下面插入行',
    'Delete All Left': '删除左侧所有内容',
    'Delete All Right': '删除右侧所有内容',
    'Join Lines': '合并行',
    'Transpose Characters around the Cursor': '转置光标两侧字符',
    'Transform to Uppercase': '转换为大写',
    'Transform to Lowercase': '转换为小写',
    'Transform to Title Case': '转换为词首大写',
    'Transform to Snake Case': '转换为蛇形命名',
    'Transform to Camel Case': '转换为驼峰命名',
    'Transform to Pascal Case': '转换为帕斯卡命名',
    'Transform to Kebab Case': '转换为短横线命名',

    // ── 注释 ──────────────────────────────────────────────────
    'Toggle Line Comment': '切换行注释',
    'Toggle Block Comment': '切换块注释',
    'Add Line Comment': '添加行注释',
    'Remove Line Comment': '删除行注释',

    // ── 代码操作 / 格式化 / 重命名 ─────────────────────────────
    'Quick Fix...': '快速修复...',
    'Refactor...': '重构...',
    'Source Action...': '源代码操作...',
    'Organize Imports': '组织导入',
    'Fix All': '全部修复',
    'Auto Fix...': '自动修复...',
    'Format Document': '格式化文档',
    'Format Selection': '格式化选定内容',
    'Rename Symbol': '重命名符号',

    // ── 导航 / 速览 ───────────────────────────────────────────
    Peek: '速览',
    'Peek Definition': '速览定义',
    'Peek Declaration': '速览声明',
    'Peek Type Definition': '速览类型定义',
    'Peek Implementations': '速览实现',
    'Peek References': '速览引用',
    'Go to Definition': '转到定义',
    'Go to Declaration': '转到声明',
    'Go to Type Definition': '转到类型定义',
    'Go to Implementation': '转到实现',
    'Go to References': '转到引用',
    'Go to Any Symbol': '转到任意符号',
    'Open Definition to the Side': '在侧边打开定义',
    'Go to Next Problem in Files (Error, Warning, Info)':
      '转到文件中的下一个问题 (错误、警告、信息)',
    'Go to Previous Problem in Files (Error, Warning, Info)':
      '转到文件中的上一个问题 (错误、警告、信息)',
    'Go to Next Problem (Error, Warning, Info)': '转到下一个问题 (错误、警告、信息)',
    'Go to Previous Problem (Error, Warning, Info)': '转到上一个问题 (错误、警告、信息)',

    // ── 选择 / 折叠 / 建议 ────────────────────────────────────
    'Expand Selection': '扩大选定内容',
    'Shrink Selection': '缩小选定内容',
    'Fold Region': '折叠区域',
    'Unfold Region': '展开区域',
    'Toggle Fold': '切换折叠',
    'Fold All': '全部折叠',
    'Unfold All': '全部展开',
    'Fold All Block Comments': '折叠所有块注释',
    'Fold All Except Selected': '折叠除所选内容之外的所有区域',
    'Unfold All Except Selected': '展开除所选内容之外的所有区域',
    'Fold All Marker Regions': '折叠所有标记区域',
    'Unfold All Marker Regions': '展开所有标记区域',
    'Trigger Suggest': '触发建议',
    'Reset Suggest Widget Size': '重置建议小组件大小',

    // ── 其他编辑器界面 ────────────────────────────────────────
    'Command Palette': '命令面板',
    'Developer: Inspect Tokens': '开发人员: 检查令牌',
    'Toggle Tab Key Moves Focus': '切换 Tab 键移动焦点',
    'Show Accessibility Help': '显示辅助功能帮助',
    'Show Editor Context Menu': '显示编辑器上下文菜单',
    'Show Hover': '显示悬停提示',
    'Show Problems': '显示问题',
  }),
)

function format(message, args) {
  if (typeof message !== 'string' || args.length === 0) return message
  return message.replace(/\{(\d+)\}/g, (match, rest) => {
    const arg = args[rest[0]]
    if (typeof arg === 'string') return arg
    if (typeof arg === 'number' || typeof arg === 'boolean' || arg === undefined || arg === null) {
      return String(arg)
    }
    return match
  })
}

function translate(text) {
  if (typeof text !== 'string') return text
  const zh = ZH.get(text)
  return typeof zh === 'string' ? zh : text
}

export function localize(data, message, ...args) {
  if (typeof data === 'number') {
    // 构建版（amd/min）才有索引表，保持兼容；ESM 源码模式走不到这里。
    const table = getNLSMessages()
    const built = table && table[data]
    return format(translate(typeof built === 'string' ? built : message), args)
  }
  return format(translate(message), args)
}

export function localize2(data, originalMessage, ...args) {
  let message = originalMessage
  if (typeof data === 'number') {
    const table = getNLSMessages()
    const built = table && table[data]
    if (typeof built === 'string') message = built
  }
  const value = format(translate(message), args)
  return {
    value,
    original: originalMessage === message ? value : format(originalMessage, args),
  }
}
