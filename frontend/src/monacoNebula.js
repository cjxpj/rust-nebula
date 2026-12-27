import * as monaco from 'monaco-editor/esm/vs/editor/editor.api'
import 'monaco-editor/esm/vs/editor/browser/widget/codeEditor/codeEditorWidget.js'
import 'monaco-editor/esm/vs/editor/contrib/bracketMatching/browser/bracketMatching.js'
import 'monaco-editor/esm/vs/editor/contrib/clipboard/browser/clipboard.js'
import 'monaco-editor/esm/vs/editor/contrib/comment/browser/comment.js'
import 'monaco-editor/esm/vs/editor/contrib/contextmenu/browser/contextmenu.js'
import 'monaco-editor/esm/vs/editor/contrib/cursorUndo/browser/cursorUndo.js'
import 'monaco-editor/esm/vs/editor/contrib/dnd/browser/dnd.js'
import 'monaco-editor/esm/vs/editor/contrib/find/browser/findController.js'
import 'monaco-editor/esm/vs/editor/contrib/folding/browser/folding.js'
import 'monaco-editor/esm/vs/editor/contrib/hover/browser/hoverContribution.js'
import 'monaco-editor/esm/vs/editor/contrib/indentation/browser/indentation.js'
import 'monaco-editor/esm/vs/editor/contrib/lineSelection/browser/lineSelection.js'
import 'monaco-editor/esm/vs/editor/contrib/linesOperations/browser/linesOperations.js'
import 'monaco-editor/esm/vs/editor/contrib/links/browser/links.js'
import 'monaco-editor/esm/vs/editor/contrib/multicursor/browser/multicursor.js'
import 'monaco-editor/esm/vs/editor/contrib/smartSelect/browser/smartSelect.js'
import 'monaco-editor/esm/vs/editor/contrib/suggest/browser/suggestController.js'
import 'monaco-editor/esm/vs/editor/contrib/inlineCompletions/browser/inlineCompletions.contribution.js'
import 'monaco-editor/esm/vs/editor/contrib/toggleTabFocusMode/browser/toggleTabFocusMode.js'
import 'monaco-editor/esm/vs/editor/contrib/unicodeHighlighter/browser/unicodeHighlighter.js'
import 'monaco-editor/esm/vs/editor/contrib/wordHighlighter/browser/wordHighlighter.js'
import 'monaco-editor/esm/vs/editor/contrib/wordOperations/browser/wordOperations.js'
import 'monaco-editor/esm/vs/editor/contrib/wordPartOperations/browser/wordPartOperations.js'
import 'monaco-editor/esm/vs/basic-languages/css/css.contribution.js'
import 'monaco-editor/esm/vs/basic-languages/html/html.contribution.js'
import { language as htmlMonarch } from 'monaco-editor/esm/vs/basic-languages/html/html.js'
import 'monaco-editor/esm/vs/base/browser/ui/codicons/codicon/codicon.css'
import 'monaco-editor/esm/vs/base/browser/ui/codicons/codicon/codicon-modifiers.css'
import EditorWorker from '../node_modules/monaco-editor/esm/vs/editor/editor.worker.js?worker'
import { ref } from 'vue'
import { apiPost } from '@/api.js'
import dicHighlight from '@/dicHighlight.json'

export { monaco, dicHighlight }

let scopedKeybindingSeq = 0
export function addScopedKeybinding(editor, keybinding, handler, when) {
  if (!editor) return null
  const action = editor.addAction({
    id: 'nebula.scopedKeybinding.' + ++scopedKeybindingSeq,
    label: 'nebula scoped keybinding',
    keybindings: [keybinding],
    precondition: when,
    run: () => handler(),
  })
  editor.onDidDispose(() => action.dispose())
  return action
}

self.MonacoEnvironment = {
  getWorker() {
    return new EditorWorker()
  },
}

monaco.languages.register({ id: 'nebula' })
// 与 vscode-nebula/language-configuration.json 保持一致
monaco.languages.setLanguageConfiguration('nebula', {
  comments: {
    lineComment: '//',
    blockComment: ['/*', '*/'],
  },
  brackets: [
    ['{', '}'],
    ['[', ']'],
    ['(', ')'],
  ],
  autoClosingPairs: [
    { open: '{', close: '}' },
    { open: '[', close: ']' },
    { open: '(', close: ')' },
    { open: '"', close: '"' },
    { open: "'", close: "'" },
    { open: '/*', close: '*/', notIn: ['string'] },
  ],
  surroundingPairs: [
    ['{', '}'],
    ['[', ']'],
    ['(', ')'],
    ['"', '"'],
    ["'", "'"],
  ],
  wordPattern: /(-?\d+(?:\.\d+)?)|([A-Za-z0-9_\u4e00-\u9fff]+)/,
  indentationRules: {
    increaseIndentPattern:
      /^\s*(?:(?:let|var|const)\s+)?(?:如果:|如果是:|否则如果:|匹配:|循环:|条件循环:|遍历:|try=|finally:|事务:|提交:|#:|否则\s*$).*$|^\s*(?:返回\s*)?(?:[^\s:]+\+?:)?@[\w%\u4e00-\u9fff]*[{\[]$|^\s*(?:返回\s*)?(?:[^\s:]+\+?:)?[{\[]$/,
    decreaseIndentPattern: /^\s*(?:如果尾|结束|[}\]])\s*$/,
  },
})
// ==================== 网页词库 .wn ====================
// 与 vscode-nebula/syntaxes/nebula-web.tmLanguage.json 对齐：HTML 外壳 + {{模板字段}}
// + 两个执行块（<?n ... ?> 内联块、<script type="nebula"> 脚本块），执行块内部整段按词库分词。
// 不重写一套 HTML 规则：克隆 monaco 内置 HTML 词法器后只在 root 前面插两条词库规则，
// 标签 / 属性 / <style> / 普通 <script> 的着色与 .html 完全一致（内置语法本来就会把
// <script type="xxx"> 的正文按 xxx 语言内嵌分词，所以脚本块无需额外处理）。
function cloneMonarch(node) {
  if (node instanceof RegExp) return new RegExp(node.source, node.flags)
  if (Array.isArray(node)) return node.map(cloneMonarch)
  if (node && typeof node === 'object') {
    const out = {}
    for (const k of Object.keys(node)) out[k] = cloneMonarch(node[k])
    return out
  }
  return node
}

function buildNebulaWebTokenizer() {
  const lang = cloneMonarch(htmlMonarch)
  lang.tokenPostfix = '.nebula-web'
  lang.tokenizer.root.unshift(
    // {{ }} 模板字段：只在 HTML 文本层出现，抢在标签 / 文本兜底规则之前匹配
    [/(\{\{)([^}\n]*)(\}\})/, ['delimiter', '变量', 'delimiter']],
    // <?n 内联执行块：进入后整段交给 nebula 分词器，遇到 ?> 退回 HTML
    [/<\?n/, { token: 'delimiter', next: '@inlineNebula', nextEmbedded: 'nebula' }],
  )
  // 内嵌状态里必须有一条 nextEmbedded: '@pop' 规则：monarch 靠它定位「在哪离开内嵌语言」
  lang.tokenizer.inlineNebula = [
    [/\?>/, { token: 'delimiter', next: '@pop', nextEmbedded: '@pop' }],
  ]
  return lang
}

monaco.languages.register({
  id: 'nebula-web',
  aliases: ['Nebula Web', '网页词库'],
  extensions: ['.wn'],
})
// 与 vscode-nebula/language-configuration-web.json 保持一致
monaco.languages.setLanguageConfiguration('nebula-web', {
  comments: {
    lineComment: '//',
    blockComment: ['<!--', '-->'],
  },
  brackets: [
    ['{', '}'],
    ['[', ']'],
    ['(', ')'],
  ],
  autoClosingPairs: [
    { open: '{', close: '}' },
    { open: '[', close: ']' },
    { open: '(', close: ')' },
    { open: '"', close: '"' },
    { open: "'", close: "'" },
    { open: '<!--', close: '-->', notIn: ['comment', 'string'] },
  ],
  surroundingPairs: [
    ['{', '}'],
    ['[', ']'],
    ['(', ')'],
    ['"', '"'],
    ["'", "'"],
    ['<', '>'],
  ],
  wordPattern: /(-?\d+(?:\.\d+)?)|([A-Za-z0-9_\u4e00-\u9fff]+)/,
  indentationRules: {
    increaseIndentPattern:
      /<(?!\?|!|area|base|br|col|embed|hr|img|input|link|meta|param|source|track|wbr)([A-Za-z][A-Za-z0-9-]*)(?=\s|>)[^>]*>(?!.*<\/\1>)|\{\{[#^>]|^\s*(?:(?:let|var|const)\s+)?(?:如果:|如果是:|否则如果:|匹配:|循环:|条件循环:|遍历:|try=|finally:).*$|^\s*(?:返回\s*)?(?:[^\s:]+\+?:)?@[\w%\u4e00-\u9fff]*[{\[]$|^\s*(?:返回\s*)?(?:[^\s:]+\+?:)?[{\[]$/,
    decreaseIndentPattern: /^\s*(<\/|\}\}|如果尾|结束|[}\]])/,
  },
})
monaco.languages.setMonarchTokensProvider('nebula-web', buildNebulaWebTokenizer())

// 构建 Monarch 分词器：root 顶部追加自定义正则（优先），其后为内置 tokens 规则
// 配对支持两档：内容规则（内部各自独立着色，如 """ 文本块里的 %变量% / $调用$）→
// 内容（兜底统一标记）。开标签可用 开始分组 按捕获组分别着色（如 `名:"""` 的变量 / 运算符）。
// 注意 Monarch 只有 @push / @pop，没有 switch，别用 #状态。
function buildNebulaTokenizer(customRules, tokens) {
  const toRule = (r) => [new RegExp(r.regex), Array.isArray(r.group) ? r.group : r.token]
  const customRoot = (customRules || []).map((r) => [new RegExp(r.regex), r.token])
  const pairs = ((tokens && tokens.pairs) || []).map((p, i) => ({ state: `pair${i}`, ...p }))
  const simpleRules = ((tokens && tokens.rules) || []).map(toRule)

  const tokenizer = {
    root: [
      ...customRoot,
      ...pairs.map((p) => [new RegExp(p.open), p.openGroup || p.token, `@${p.state}`]),
      ...simpleRules,
    ],
  }
  for (const p of pairs) {
    const close = [new RegExp(p.close), p.token, '@pop']
    const inner = [
      ...(p.contentRules || []).map((c) => {
        if (!c.enter) return toRule(c)
        const target = pairs.find((t) => t.name === c.enter)
        return [new RegExp(c.regex), c.token || target.token, `@${target.state}`]
      }),
      ...(p.content || []).map((c) => [new RegExp(c), p.token]),
    ]
    tokenizer[p.state] = [close, ...inner]
  }
  return { defaultToken: '', tokenizer }
}

export const HIGHLIGHT_CONFIG_KEY = 'nebula_dic_highlight_config'
const HEX_COLOR_RE = /^#?([0-9A-Fa-f]{6})([0-9A-Fa-f]{2})?$/

// 正则键同时兼容中文配置（默认 JSON 用 正则）与英文写法（regex）
function ruleRegex(r) {
  return typeof r['正则'] === 'string' && r['正则'] ? r['正则'] : r['regex']
}

// 旧标记名 → 现标记名（v2 把所有块头/块尾都叫「关键字」，v3 拆成 流程控制/声明标签）
const TOKEN_ALIAS = { 关键字: '声明标签' }
function tokenName(name) {
  return TOKEN_ALIAS[name] || name
}

// 正则的捕获组数量（用 `|` 补一个分支，空串也能匹配，不会因锚点失败）
function regexGroupCount(regex) {
  return new RegExp(regex + '|').exec('').length - 1
}

// 校验并规范化 token 识别规则（regex）
function normalizeTokens(tokens) {
  const src = (tokens && typeof tokens === 'object' ? tokens : dicHighlight['分词规则']) || {}
  const rules = (Array.isArray(src['规则']) ? src['规则'] : []).map((r, i) => {
    const regex = r && typeof r === 'object' ? ruleRegex(r) : undefined
    if (typeof regex !== 'string' || !regex) {
      throw new Error(`分词规则.规则[${i}] 需包含 正则`)
    }
    try { new RegExp(regex) } catch (e) { throw new Error(`分词规则.规则[${i}].正则 无效: ${e.message}`) }
    // 分组：一条正则按捕获组分别着色（Monarch 要求所有字符都被捕获组连续覆盖）
    if (Array.isArray(r['分组'])) {
      const group = r['分组'].map((g) => (typeof g === 'string' ? tokenName(g) : ''))
      const need = regexGroupCount(regex)
      if (group.length !== need) {
        throw new Error(`分词规则.规则[${i}].分组 需 ${need} 项（与正则捕获组一一对应），实际 ${group.length} 项`)
      }
      return { regex, group }
    }
    if (typeof r['标记'] !== 'string' || !r['标记']) {
      throw new Error(`分词规则.规则[${i}] 需包含 正则 与 标记（或 分组）`)
    }
    return { regex, token: tokenName(r['标记']) }
  })
  const pairs = (Array.isArray(src['配对']) ? src['配对'] : []).map((p, i) => {
    if (!p || typeof p !== 'object' || typeof p['开始'] !== 'string' || !p['开始'] || typeof p['结束'] !== 'string' || !p['结束']) {
      throw new Error(`分词规则.配对[${i}] 需包含 开始、结束、标记`)
    }
    // 开始分组：开标签按捕获组分别着色（如 `名:"""` 的变量 / 运算符 / 字符串），此时可省 标记
    let openGroup = null
    if (Array.isArray(p['开始分组'])) {
      openGroup = p['开始分组'].map((g) => (typeof g === 'string' ? tokenName(g) : ''))
      const need = regexGroupCount(p['开始'])
      if (openGroup.length !== need) {
        throw new Error(`分词规则.配对[${i}].开始分组 需 ${need} 项（与正则捕获组一一对应），实际 ${openGroup.length} 项`)
      }
    } else if (typeof p['标记'] !== 'string' || !p['标记']) {
      throw new Error(`分词规则.配对[${i}] 需包含 开始、结束、标记`)
    }
    try { new RegExp(p['开始']) } catch (e) { throw new Error(`分词规则.配对[${i}].开始 无效: ${e.message}`) }
    try { new RegExp(p['结束']) } catch (e) { throw new Error(`分词规则.配对[${i}].结束 无效: ${e.message}`) }
    const content = (Array.isArray(p['内容']) ? p['内容'] : (typeof p['内容'] === 'string' && p['内容'] ? [p['内容']] : []))
      .map((c) => {
        if (typeof c !== 'string' || !c) throw new Error(`分词规则.配对[${i}].内容 必须是非空字符串`)
        try { new RegExp(c) } catch (e) { throw new Error(`分词规则.配对[${i}].内容 无效: ${e.message}`) }
        return c
      })
    // 内容规则：配对内部逐条独立着色，排在前面的优先（先于 内容 兜底）。
    // 带 进入 的规则匹配到字符串开头后跳进同名的配对状态（如调用参数里的 "文本"），
    // 这样字符串内部的 %变量% 也能单独着色，和 tmLanguage 的嵌套一致。
    const contentRules = (Array.isArray(p['内容规则']) ? p['内容规则'] : []).map((c, j) => {
      const regex = c && typeof c === 'object' ? ruleRegex(c) : undefined
      if (typeof regex !== 'string' || !regex) {
        throw new Error(`分词规则.配对[${i}].内容规则[${j}] 需包含 正则`)
      }
      if (typeof c['进入'] === 'string' && c['进入']) {
        try { new RegExp(regex) } catch (e) { throw new Error(`分词规则.配对[${i}].内容规则[${j}].正则 无效: ${e.message}`) }
        return { regex, enter: c['进入'] }
      }
      // 分组：一条正则按捕获组分别着色，与顶层 规则 的 分组 同语义
      if (Array.isArray(c['分组'])) {
        const group = c['分组'].map((g) => (typeof g === 'string' ? tokenName(g) : ''))
        const need = regexGroupCount(regex)
        if (group.length !== need) {
          throw new Error(`分词规则.配对[${i}].内容规则[${j}].分组 需 ${need} 项（与正则捕获组一一对应），实际 ${group.length} 项`)
        }
        return { regex, group }
      }
      if (typeof c['标记'] !== 'string' || !c['标记']) {
        throw new Error(`分词规则.配对[${i}].内容规则[${j}] 需包含 正则 与 标记（或 分组）`)
      }
      try { new RegExp(regex) } catch (e) { throw new Error(`分词规则.配对[${i}].内容规则[${j}].正则 无效: ${e.message}`) }
      return { regex, token: tokenName(c['标记']) }
    })
    if (!content.length && !contentRules.length) {
      throw new Error(`分词规则.配对[${i}] 的 内容 与 内容规则 不能同时为空`)
    }
    return {
      name: typeof p['名称'] === 'string' ? p['名称'] : '',
      open: p['开始'],
      openGroup,
      close: p['结束'],
      content,
      contentRules,
      token: tokenName(p['标记'] || ''),
    }
  })
  // 进入 必须指向上面声明过的配对，否则运行时拼不出状态名
  const pairNames = new Set(pairs.map((p) => p.name).filter(Boolean))
  for (const p of pairs) {
    for (const c of p.contentRules) {
      if (c.enter && !pairNames.has(c.enter)) {
        throw new Error(`分词规则.配对 ${p.name || p.open} 的 内容规则 进入了不存在的配对「${c.enter}」`)
      }
    }
  }
  return { rules, pairs }
}

// 说明：中文键只存在于配置 JSON 层，normalize 后统一转回 Monaco 所需的英文键（base/inherit/rules/colors/token/foreground）
export function normalizeHighlightConfig(cfg) {
  if (!cfg || typeof cfg !== 'object' || !cfg['暗色主题'] || !cfg['亮色主题']) {
    throw new Error('配置必须包含 暗色主题 与 亮色主题 两个主题')
  }
  const normalizeTheme = (t, fallbackBase) => ({
    base: ['vs', 'vs-dark', 'hc-black', 'hc-light'].includes(t?.['基础主题']) ? t['基础主题'] : fallbackBase,
    inherit: t['继承默认'] !== false,
    rules: Array.isArray(t['规则'])
      ? t['规则'].map((r) => ({ token: tokenName(r['标记']), foreground: r['前景色'] }))
      : [],
    colors: t['颜色'] && typeof t['颜色'] === 'object' ? t['颜色'] : {},
  })
  const rawCustom = Array.isArray(cfg['自定义规则']) ? cfg['自定义规则'] : []
  const customRules = rawCustom.map((r, i) => {
    if (!r || typeof r !== 'object') throw new Error(`自定义规则[${i}] 必须是对象`)
    const regex = ruleRegex(r)
    if (typeof regex !== 'string' || !regex) throw new Error(`自定义规则[${i}].正则 不能为空`)
    if (typeof r['颜色'] !== 'string' || !HEX_COLOR_RE.test(r['颜色'])) {
      throw new Error(`自定义规则[${i}].颜色 必须是 6 位十六进制色值（如 #FF5500）`)
    }
    try {
      new RegExp(regex)
    } catch (e) {
      throw new Error(`自定义规则[${i}].正则 无效: ${e.message}`)
    }
    return { token: `custom.${i}`, regex, color: r['颜色'] }
  })
  return {
    dark: normalizeTheme(cfg['暗色主题'], 'vs-dark'),
    light: normalizeTheme(cfg['亮色主题'], 'vs'),
    tokens: normalizeTokens(cfg['分词规则'] ?? dicHighlight['分词规则']),
    customRules,
  }
}

export function applyHighlightConfig(cfg) {
  const customColors = (cfg.customRules || []).map((r) => ({ token: r.token, foreground: r.color }))
  monaco.editor.defineTheme('nebula-dark', { ...cfg.dark, rules: [...cfg.dark.rules, ...customColors] })
  monaco.editor.defineTheme('nebula-light', { ...cfg.light, rules: [...cfg.light.rules, ...customColors] })
  monaco.languages.setMonarchTokensProvider('nebula', buildNebulaTokenizer(cfg.customRules || [], cfg.tokens))
  // .wn 的宿主分词器在进入内嵌块时就把内嵌分词器缓存进了行状态，只换 nebula 的分词器不会让
  // 已打开的 .wn 重新分词；把 nebula-web 再注册一次，触发它的 TokenizationRegistry 变更事件。
  monaco.languages.setMonarchTokensProvider('nebula-web', buildNebulaWebTokenizer())
}

// 读取已保存的原始高亮配置（用于弹窗展示），未保存则回退默认 JSON。
// 配置带 版本 号：本地存的旧版（分词结构改过）不再沿用，只保留用户自己加的自定义规则。
export function loadRawHighlightConfig() {
  try {
    const raw = localStorage.getItem(HIGHLIGHT_CONFIG_KEY)
    if (raw) {
      const saved = JSON.parse(raw)
      const savedVer = Number((saved && saved['版本']) || 0)
      const defVer = Number(dicHighlight['版本'] || 0)
      if (savedVer >= defVer) return saved
      const custom = saved && saved['自定义规则']
      if (Array.isArray(custom) && custom.length) return { ...dicHighlight, 自定义规则: custom }
    }
  } catch (e) {
  }
  return dicHighlight
}

// 读取并规范化高亮配置，失败时回退默认
export function loadHighlightConfig() {
  try {
    return normalizeHighlightConfig(loadRawHighlightConfig())
  } catch (e) {
    return normalizeHighlightConfig(dicHighlight)
  }
}

try {
  applyHighlightConfig(loadHighlightConfig())
} catch (e) {
  // 兜底也只失败时不能让模块抛出去：FileManager 等模块都 import 本模块，
  // 顶层抛错会让整个 chunk 加载失败（表现为「词库高亮加载失败」），宁可丢高亮。
  try {
    applyHighlightConfig(normalizeHighlightConfig(dicHighlight))
  } catch (e2) {
    console.error('词库高亮配置无效，已跳过：', e2)
  }
}

const DIC_CMDS_FLAT = [
  '文本长度', '长度', '复读', '去除左右', '去除左', '去除右', '字符拼接', '查找字',
  '取中间', '截取', '替换', '分割', '字符切片', '大写字母', '小写字母', '中文转拼音',
  '数字格式化', '数字转中文', '数字转中文单位', '四舍五入', '计算',
  '正弦', '余弦', '正切', '反正弦', '反余弦',
  '反正切', '反正切2', '幂运算', '指数', '自然对数',
  '常用对数', '二进制对数', '平方根', '立方根',
  '绝对值', '向上取整', '向下取整',
  '角度转弧度', '弧度转角度', '百分度转弧度',
  '弧度转百分度', '密位转弧度', '弧度转密位',
  '正弦度', '余弦度', '正切度',
  '正弦百分度', '余弦百分度', '正切百分度',
  '正弦密位', '余弦密位', '正切密位',
  '求和', '计数', '平均值', '中位数', '方差', '标准差',
  '净现值', '内部收益率',
  '复数加', '复数减', '复数乘', '复数除', '复数模', '复数共轭',
  '矩阵加', '矩阵减', '矩阵乘', '矩阵转置', '矩阵行列式', '矩阵逆',
  '设置随机种子', '随机小数', '正态分布', '指数分布',
  '随机文本', '随机数', '随机大小字母', '随机大写字母', '随机小写字母',
  '随机大小字母数字', '随机小写字母数字', '随机大写字母数字', '随机数字',
  '全局变量', '临时写', '临时读', '存在变量', '变量文本', '创建JSON',
  '判断', '判断值', '判断空值', '匹配整数', '匹配数字', '延迟', '捕获输出', '拦截输出', 'STOP', '报错', '重启', '跳行',
  '添加定时任务', '删除定时任务', '定时任务列表',
  '读', '写', '写文件', '读文件', '读文件_随机一行', '读文件_行数', '读文件行', '读文件范围', '读文件MD5', '文件后缀', '存在文件', '存在文件夹',
  '存在文件或文件夹', '删除文件', '删除文件夹', '文件夹列表', '文件列表', '随机文件名',
  '随机文件夹名', '文件夹大小', '文件大小', '重命名', '复制粘贴', '下载文件', '设置工作目录', '文件属性', '设置文件属性',
  '日志', '打印',
  '编码', '解码', 'MD5编码', 'B64编码', 'B64解码', 'URL编码', 'URL解码', 'URL链接编码',
  'URL链接解码', 'URL规范编码', 'sha256', 'HMAC_SHA1', 'HMAC_SHA256', 'HMAC_SHA512', 'MD转义', 'MIME类型', '加密词库',
  '字节转文本', '文本转字节', '字节长度', '字节拼接', '字节截取', '字节转整数', '整数转字节', '整数转字节大端',
  '是文本字节',
  '分割匹配', '正则转义', '正则替换', '正则匹配', '正则', '正则全部',
  '哈基米加密', '哈基米解密',
  'AES_CBC加密', 'AES_CBC解密', 'AES_GCM加密', 'AES_GCM解密', 'AES_CTR加密', 'AES_CTR解密',
  'RSA生成密钥', 'RSA加密', 'RSA解密',
  'Ed25519种子大小', 'Ed25519生成密钥', 'Ed25519从种子生成密钥', 'Ed25519签名',
  'Ed25519验证签名', 'Ed25519公钥转换为Curve25519', 'Ed25519私钥转换为Curve25519',
  'Ed25519从Curve25519生成密钥',
  '创建访问', '访问', '访问POST', '访问转发',
  '创建TCP连接', '创建TLS连接',
  '创建终端', '创建Shell终端', 'MC终端颜色',
  '创建mysql', '打开sqlite', '读sqlite', '写sqlite', '关闭数据库',
  'db_写', 'db_读', 'db_删除', 'db_删除文件', 'db_删除文件夹',
  'db_添加', 'db_减少', 'db_设置', 'db_查询', 'db_查询排名', 'db_清空经济系统',
  'JSON解析', 'JSON判断', 'JSON设置', 'JSON设置文本', 'JSON追加', 'JSON追加文本',
  'JSON删', 'JSON存在', 'JSON长度', 'JSON全部键', 'JSON美化', 'JSON重名解析',
  'JSON查找文本', 'JSON模糊查找文本', 'JSON正则查找文本', 'JSON拆分',
  'HTML解析', 'HTML文本', 'HTML编码', 'HTML解码', 'MD转HTML',
  '绘图', '创建画布', '获取画笔颜色', '二维码', '写图片', '读图片',
  '读配置', '写配置', 'GIF拆帧', '图片相似度', '图片最多颜色', '图片平均颜色', '排序', '范围', 'ZIP压缩', 'ZIP解压',
  '创建邮件', '主机', '时间戳转时间', '时间转时间戳', '时间间隔', '腾讯接口', '取前字符', '取后字符',
  '访问上传',
  '调用',
  '执行词库', '执行词库文件', '执行词库函数', '创建执行', '回调', '重定向触发词', '执行PHP网页词库', '执行PHP网页词库文件',
  '执行网页词库', '执行网页词库文件', 'WS连接', '创建WS', '创建服务器', '终止服务器',
  '输入']

const DIC_NO_ARG_CMDS = new Set([
  'STOP', '重启', '捕获输出', '拦截输出', 'Ed25519种子大小', 'Ed25519生成密钥',
  '定时任务列表',
])

const DIC_CLASS_METHODS = {
  '创建窗口': [
    '设置页面标题', '设置语言', '设置样式', '设置背景', '设置元信息', '设置图标', '设置脚本',
    '创建布局', '设置属性', '设置标题', '设置文本', '设置按钮', '设置链接', '设置图片',
    '设置输入框', '设置列表', '设置分割线', '设置原始', '获取', '显示', '刷新', '关闭',
  ],
  '创建WS': ['设置跨域', '监听', '设置访问路径', '设置变量', '设置心跳'],
  '创建执行': ['设置执行模式', '禁用函数', '删除禁用函数', '允许函数', '删除允许函数', '设置变量', '注入函数', '删除注入函数', '清空注入函数', '引入', '执行', '执行文件'],
  '创建服务器': ['启动', '设置路由', '设置变量', '设置跨域', '关闭'],
  '创建访问': ['切换GET', '切换POST', '切换PUT', '切换DELETE', '切换PATCH', '切换HEAD', '切换OPTIONS', '禁用跳转', '启用跳转', '设置头部', '设置超时', 'POST', 'POST文件', '发送', '全部内容', '内容', '内容字节', '获取流式数据'],
  '创建TCP连接': ['写', '读', '读满', '关闭', '已关闭'],
  '创建TLS连接': ['写', '读', '读满', '关闭', '已关闭'],
  '创建终端': ['异步执行', '执行目录', '执行', '解码器', '变量', '断开', '输入'],
  '创建Shell终端': ['异步执行', '执行目录', '执行', '解码器', '变量', '断开', '输入'],
  '创建mysql': ['PING', '执行', '切换数据库', '写', '读', '删除文件', '删除文件夹', '关闭'],
  '打开sqlite': ['写', '读', '执行', '删除文件', '删除文件夹', '关闭'],
  '创建邮件': ['发送', '发送HTML', '设置接收服务器', '接收', '监听', '停止监听'],
  '腾讯接口': ['调用'],
  '创建画布': ['获取', '旋转', '圆角', '灰度', '全图马赛克', '字体', '大小', '设置颜色', '文本', '文本换行', '点', '线', '喷漆', '波浪', '油漆桶', '方形', '方形描边', '椭圆', '椭圆描边', '圆形', '圆形描边', '多边形', '多边形描边', '图片', '圆弧', '随机点', '随机线条', '高斯模糊', '马赛克', '虚线', '二维码', '插图', '圆形裁剪', '伽马值', '模糊', '锐化', '对比度', '亮度', '饱和度'],
  '下载文件': ['进度', '速度', '已下载', '总大小', '状态', '错误'],
  'ZIP工具': ['写', '写文本', '读', '列表', '信息', '解压', '全部解压', '测试', '删除', '关闭'],
  '打开压缩文件': ['写', '写文本', '读', '列表', '信息', '解压', '全部解压', '测试', '删除', '关闭'],
  'ZIP': ['压缩', '解压', '添加', '写入', '读取', '解压条目', '列表', '信息', '测试', '重置', '删除'],
  '飞书': ['设置账号', '群单发', '私聊', '回复', '编辑', '撤回', '表情回复', '发送图片', '私聊图片', '回复图片', '上传图片', '图片', '发送卡片', '私聊卡片', '回复卡片', '上传文件', '发送文件', '私聊文件', '回复文件', '取消息', '获取群信息', '获取群成员列表', '群列表', '用户信息'],
  '云湖': ['设置密钥', '发送', '群单发', '私聊'],
  'QQ官方': [
    '设置基址', '获取账号', '搜索账号', '发送文本', '发送图片', '发送MD', '发送视频', '发送语音', '流式发送',
    '踢', '踢黑', '获取群信息', '获取机器人群内状态', '群信息', '禁', '入群审批', '撤回', '撤回私聊',
    '获取菜单', '设置菜单', '面板列表', '创建面板', '面板详情', '修改面板', '删除面板', '面板关联',
    'IMG', '设置状态', '群单发', '群单发图', '群单发MD', '群单发语音', '群单发视频', '私聊', '私聊图', '私聊MD',
  ],
  'NapCat': [
    '设置接口', '群列表', '获取好友列表', '禁言', '点赞', '戳一戳', '撤回', '全体禁言', '全体解禁',
    '设置群头衔', '设置群管理', '取消群管理', '获取群信息', '获取群成员信息', '获取群成员列表', '踢',
    '设置群名', '设置群成员名字', '获取消息详情', '群单发', '发送视频', '发送语音', '发送音乐卡片',
    '私聊', '构造聊天记录', '发送聊天记录',
  ],
  'Secluded': [
    '设置账号', '群单发', '私聊', '回复', 'SEC打印', '发送语音', '发送视频', '获取群列表', '启动获取群列表',
    'SEC发包', '撤回', '禁', '踢', '邀请加群', '修改群名', '管理员变动', '拍一拍', '群打卡', '群通知处理',
    '灰色消息', '添加好友', '删除好友', '设置好友备注', '获取好友列表', '获取群成员列表', '获取不活跃列表',
    '获取用户信息', '设置消息接收模式', '群待办', 'Xml卡片', 'Json卡片', '空间点赞', '添加群白名单',
    '删除群白名单', '全体禁言', '全体解禁', '贴表情', '创建群聊', '点赞', '加群', 'IMG',
  ],
}

const DIC_CLASS_ALL_METHODS = [...new Set(Object.values(DIC_CLASS_METHODS).flat())]

const DIC_CLASS_NO_ARG_METHODS = new Set([
  '切换GET', '切换HEAD', '切换OPTIONS', '禁用跳转', '启用跳转', '全部内容', '内容', '内容字节', '获取流式数据', '已关闭',
  '异步执行', '断开', 'PING', '关闭', '灰度', '启动',
  '进度', '速度', '已下载', '总大小', '状态', '错误', '设置分割线', '获取',
  '已连接', '账号', '函数列表', '清空菜单', '获取菜单', '清空分组', '刷新',
])

const DIC_BUILTIN_VARS = [
  ['时间', '当前时间'],
  ['时间戳', '秒级时间戳'],
  ['毫秒时间戳', '毫秒级时间戳'],
  ['微秒时间戳', '微秒级时间戳'],
  ['纳秒时间戳', '纳秒级时间戳'],
  ['空格', '一个空格'],
  ['换行', '换行符'],
  ['系统', '操作系统类型'],
  ['版本', '程序版本'],
  ['触发词', '当前触发词'],
  ['触发', '匹配到的触发内容'],
  ['行数', '当前执行语句的行号（从 1 起）'],
  ['括号0', '整个消息（正则整组匹配）'],
  ['参数0', '整个消息（空格分割第 0 段）'],
  ['URL编码@变量', '对变量做 URL 编码', 'URL编码@${1:变量}%', 'URL编码'],
  ['B64编码@变量', '对变量做 Base64 编码', 'B64编码@${1:变量}%', 'B64编码'],
  ['URL@变量', '对变量做 URL 解码', 'URL@${1:变量}%', 'URL'],
  ['B64@变量', '对变量做 Base64 解码', 'B64@${1:变量}%', 'B64'],
  ['TYPE@变量', '获取变量类型', 'TYPE@${1:变量}%', 'TYPE'],
  ['!变量', '布尔/数值取反', '!${1:变量}%', '!'],
  ['时间yyyy-MM-dd', '格式化当前时间', '时间${1:yyyy-MM-dd HH:mm:ss}%', '时间'],
  ['随机数1-100', '区间随机数', '随机数${1:1}-${2:100}%', '随机数'],
]
const DIC_BUILTIN_VAR_SET = new Set(DIC_BUILTIN_VARS.map((v) => v[0]))

const DIC_KEYWORDS = [
  ['#私聊#', '私聊段前缀（仅私聊消息触发）', '#私聊#', '#'],
  ['[F]', '函数式触发（插件可调用）', '[F]', '['],
  ['[L]', '内部触发', '[L]', '['],
  ['[函数]', '函数声明', '[函数]', '['],
  ['[函数]主名|额外名', '同一函数体注册多个可调用名（第一段为主名，仅顶层函数）', '[函数]${1:主名}|${2:额外名}', '['],
  ['[变量]名', '变量函数（读取 %名% 且无同名真实变量时执行正文，输出作为值）', '[变量]${1:名}', '['],
  ['[公开变量]名', '公开变量函数（本库裸名读，引入方用 %库名.名%）', '[公开变量]${1:名}', '['],
  ['[变量:类]名', '类成员变量函数（读到 %对象.名% 时执行正文）', '[变量:${1:类名}]${2:名}', '['],
  ['[装饰器]', '构建期装饰器声明（[@] 缩写；[装饰器:变量名]名称 把当前函数指针赋给局部变量；返回值替换函数：函数指针替换实现，其它值替换函数体，无输出默认返回函数指针）', '[装饰器]${1:名称} ${2:参数}', '['],
  ['[@]', '构建期装饰器声明（[装饰器] 的缩写；[@:变量名]名称 把当前函数指针赋给局部变量）', '[@]${1:名称} ${2:参数}', '['],
  ['[JSON]', 'JSON 结构体（仅本库可用，正文写 `键名=类型:默认值` / `键名:默认值`；`键名:@结构体名` 复制该结构体作默认值）', '[JSON]${1:名称}', '['],
  ['[公开JSON]', '公开 JSON 结构体（跨库可直接 `$名称$` 取常量）', '[公开JSON]${1:名称}', '['],
  ['[公开函数]', '公开函数声明（对外公开）', '[公开函数]', '['],
  ['[测试]', '测试词条（发布编译剥离；`-test` 运行）', '[测试]', '['],
  ['[G]', '公开函数声明（缩写）', '[G]', '['],
  ['[类]', '类声明', '[类]', '['],
  ['[函数:类名]', '类方法声明（new 为构造方法）', '[函数:${1:类名}]${2:方法名} ${3:参数}', '['],
  ['[继承:子类]', '类继承（正文取父类名）', '[继承:${1:子类}]${2:父类}', '['],
  ['[静态:类名]', '类静态值（%类.名字% 读取，实例不持有）', '[静态:${1:类名}]${2:名字}', '['],
  ['//@注册 类名.方法', '把顶层函数注入类命名空间（$类.方法 参数$）；多个可调用名写 [f]a|b|c', '//@注册 ${1:类名.方法}', 'manual'],
  ['[类型函数:类型]', '类型函数（$变量.方法$，仅本库可见；接收者用 本值）', '[类型函数:${1:文本}]${2:方法名} ${3:参数}', '['],
  ['[公开类型函数:类型]', '公开类型函数（$变量.方法$，其他库可见）', '[公开类型函数:${1:文本}]${2:方法名} ${3:参数}', '['],
  ['[属性:类名]', '属性访问器（正文写 读 / 写 块）', '[属性:${1:类名}]${2:属性名}', '['],
  ['[接口:名称]', '接口声明（编译期方法签名契约）', '[接口:${1:名称}]', '['],
  ['[实现:类名]', '接口实现声明（check_dic 校验方法齐全）', '[实现:${1:类名}]${2:接口名}', '['],
  ['[枚举:名称]', '枚举声明（正文每个变体一行）', '[枚举:${1:名称}]${2:变体}', '['],
  ['let 变量:值', '声明局部变量（可重赋值）', 'let ${1:变量}:${2:值}', 'manual'],
  ['var 变量:值', '声明函数作用域变量（不跨函数共享）', 'var ${1:变量}:${2:值}', 'manual'],
  ['pub .变量:值', '声明公开库作用域变量（默认私有；公开后跨库用 %库名.变量% 读取）', 'pub .${1:变量}:${2:值}', 'manual'],
  ['pub const .变量:值', '声明公开且锁定的库常量（初始化后不可改写）', 'pub const .${1:变量}:${2:值}', 'manual'],
  ['const 变量:值', '声明常量（锁定，之后同名赋值不再生效）', 'const ${1:变量}:${2:值}', 'manual'],
  ['±图片地址±', '发送图片', '±${1:图片地址}±', 'manual'],
  ['"""多行文本"""', '多行文本内容', '"""\n${1:内容}\n"""', 'manual'],
  ["'''纯文本'''", '纯文本内容（原样，不解析变量）', "'''\n${1:内容}\n'''", 'manual'],
]

const DIC_FLOW_ITEMS = [
  ['如果是:值', '匹配框：case 分支（多值用 | 分隔）', '如果是:${1:值}'],
  ['否则', '匹配框：默认分支'],
  ['>跳过', '跳过当前循环/分支'],
  ['>终止循环', '跳出当前循环'],
  ['>终止遍历', '跳出当前遍历'],
]

const DIC_BOX_ITEMS = [
  ['返回', '结束当前执行体（可带文案）'],
  ['返回 消息', '结束并输出消息', '返回 ${1:消息}'],
  ['"""', '文本框声明（内容插值 %变量%）', '"""\n${1:内容}\n"""'],
  ["'''", '纯文本框声明（内容原样，不解析变量）', "'''\n${1:内容}\n'''"],
  ['[函数', '函数框声明（正文缩进，调用 $变量$ / #:$变量$）', '${1:变量}:[函数]'],
  ['匹配:', '匹配框声明（分支缩进）', '匹配:${1:表达式}'],
  ['如果:', '判断框 / 无条件块（恒真）', '如果:${1:条件}'],
  ['否则如果:', '判断框的否则如果分支', '否则如果:${1:条件}'],
  ['否则', '判断框 / 匹配框的否则分支'],
  ['结束', '闭合当前块（类似 Lua 的 end）'],
  ['循环:', '次数循环（末尾用 结束 闭合）', '循环:${1:变量=次数}'],
  ['遍历:', '遍历框（末尾用 结束 闭合）', '遍历:${1:键,值=数据}'],
  ['条件循环:', '条件循环（无限 / while，末尾用 结束 闭合）', '条件循环:${1:条件}'],
  ['var 循环:', '循环变量写回外层作用域', 'var 循环:${1:变量=次数}'],
  ['var 遍历:', '遍历键值变量写回外层作用域', 'var 遍历:${1:键,值=数据}'],
  ['try=变量:', '报错捕获框（正文缩进，末尾用 结束 闭合）', 'try=${1:变量}:'],
  ['finally:', '清理框（紧跟 try，成功 / 报错都执行一次）'],
  ['事务: 连接', '事务块（正文正常结束提交，报错 / 提前退出回滚）', '事务: ${1:%连接%}'],
  ['提交:', '事务提交成功后执行的分支'],
  ['回滚 变量:', '事务正文报错时执行的分支（变量收到错误对象）', '回滚 ${1:错}:'],
]

// noArg：是否无参数命令（省略则回退到本地硬编码 DIC_NO_ARG_CMDS 判断）
function cmdItem(name, noArg) {
  const isNoArg = noArg !== undefined ? noArg : DIC_NO_ARG_CMDS.has(name)
  return {
    label: name,
    kind: monaco.languages.CompletionItemKind.Function,
    detail: '词库命令',
    sortText: 'a' + name,
    insertText: isNoArg ? name + '$' : name + ' ${1:参数}$',
    insertTextRules: monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet,
  }
}

// 对象方法补全项（$变量.方法$）
function methodItem(name) {
  const isNoArg = DIC_CLASS_NO_ARG_METHODS.has(name)
  return {
    label: name,
    kind: monaco.languages.CompletionItemKind.Method,
    detail: '对象方法',
    sortText: 'a' + name,
    insertText: isNoArg ? name + '$' : name + ' ${1:参数}$',
    insertTextRules: monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet,
  }
}

function varItem(name, detail, snippet, filterText) {
  return {
    label: name,
    kind: monaco.languages.CompletionItemKind.Variable,
    detail: detail || '词库变量',
    sortText: 'b' + name,
    filterText: filterText || name,
    insertText: snippet || name + '%',
    insertTextRules: snippet
      ? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet
      : undefined,
  }
}

function kwItem(name, detail, insert) {
  const isSnippet = !!insert && insert.includes('$')
  return {
    label: name,
    kind: monaco.languages.CompletionItemKind.Keyword,
    detail: detail || '词库关键字',
    sortText: 'c' + name,
    insertText: insert || name,
    insertTextRules: isSnippet
      ? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet
      : undefined,
  }
}

let injectedGVarList = []

// 页面同步已注入的全局变量键名列表（调试运行的 g 列表）
export function setInjectedGVars(list) {
  injectedGVarList = Array.isArray(list) ? list : []
}

function injectedGVars() {
  const names = []
  for (const item of injectedGVarList) {
    const t = String(item).trim()
    if (!t || t.startsWith('#')) continue
    const idx = t.indexOf('=')
    if (idx > 0) names.push(t.slice(0, idx).trim())
  }
  return names
}

// 扫描当前词库内容中出现的 %变量%
function scanDicVars(text) {
  const set = new Set()
  const re = /%([^%\n]+)%/g
  let m
  while ((m = re.exec(text))) {
    const v = m[1].trim()
    if (v) set.add(v)
  }
  return set
}

// 判断光标前的触发字符（$ 命令、% 变量、# 段、[ 前缀、> 流程/框）
function detectTrigger(model, position) {
  const line = model.getLineContent(position.lineNumber)
  const before = line.slice(0, position.column - 1)
  for (let i = before.length - 1; i >= 0; i--) {
    const ch = before[i]
    if (ch === '$') return 'cmd'
    if (ch === '%') return 'var'
    if (ch === '#') return 'kw'
    if (ch === '[') return 'prefix'
    if (ch === '>') return 'flow'
    if (ch === ' ' || ch === '\t') break
  }
  return 'all'
}

// 判断光标前是否为 $变量. 形式（对象方法调用），是则返回变量名，否则返回 null
function detectClassMethodTrigger(model, position) {
  const line = model.getLineContent(position.lineNumber)
  const before = line.slice(0, position.column - 1)
  const m = before.match(/\$([^\s$%#\[.]+)\.$/)
  return m ? m[1] : null
}

// （识别 变量:$创建函数 … 与插件类库的 变量:new $类名$）
function buildClassVarMap(model) {
  const map = new Map()
  const text = model.getValue()
  const re = /([A-Za-z0-9_\u4e00-\u9fa5]+)\s*:\s*\$([^\s$%]+)/g
  let m
  while ((m = re.exec(text)) !== null) {
    if (DIC_CLASS_METHODS[m[2]]) {
      map.set(m[1], m[2])
    }
  }
  const reNew = /([A-Za-z0-9_\u4e00-\u9fa5]+)\s*:\s*new\s+\$([A-Za-z0-9_\u4e00-\u9fa5]+)/g
  while ((m = reNew.exec(text)) !== null) {
    if (DIC_CLASS_METHODS[m[2]]) {
      map.set(m[1], m[2])
    }
  }
  return map
}

// 否则已输入的触发字符会残留，出现 [[F]、##私聊# 的重复符号
function getReplaceRange(model, position, trigger) {
  if (trigger !== 'prefix' && trigger !== 'kw') return undefined
  const line = model.getLineContent(position.lineNumber)
  const before = line.slice(0, position.column - 1)
  const ch = trigger === 'prefix' ? '[' : '#'
  let start = -1
  for (let i = before.length - 1; i >= 0; i--) {
    if (before[i] === ch) {
      start = i
      break
    }
    if (before[i] === ' ' || before[i] === '\t') break
  }
  if (start < 0) return undefined
  return new monaco.Range(position.lineNumber, start + 1, position.lineNumber, position.column)
}

// 可避免补全后残留重复的 > 或框关键字（如 >>终止）。
function getFlowReplaceRange(model, position) {
  const line = model.getLineContent(position.lineNumber)
  const before = line.slice(0, position.column - 1)
  let tokenStart = 0
  for (let i = before.length - 1; i >= 0; i--) {
    if (before[i] === ' ' || before[i] === '\t') {
      tokenStart = i + 1
      break
    }
  }
  return new monaco.Range(position.lineNumber, tokenStart + 1, position.lineNumber, position.column)
}

export const dicFuncs = ref([])

export async function loadDicFuncs() {
  try {
    const data = await apiPost({ type: 'get_dic_funcs' })
    if (data && Array.isArray(data.cmds)) {
      dicFuncs.value = data.cmds
    }
  } catch (e) {
    console.warn('读取词库函数列表失败，回退本地补全:', e)
  }
}

monaco.languages.registerCompletionItemProvider('nebula', {
  triggerCharacters: ['$', '%', '#', '[', '.', '>'],
  provideCompletionItems(model, position, context) {
    const triggerChar = context?.triggerCharacter
    const classVarName = detectClassMethodTrigger(model, position)
    if (classVarName !== null) {
      const classVarMap = buildClassVarMap(model)
      const createFn = classVarMap.get(classVarName)
      const methods = createFn ? DIC_CLASS_METHODS[createFn] || DIC_CLASS_ALL_METHODS : DIC_CLASS_ALL_METHODS
      return { suggestions: methods.map(methodItem) }
    }
    if (triggerChar === '.') {
      return { suggestions: [] }
    }
    const isTriggerChar =
      context?.triggerKind === monaco.languages.CompletionTriggerKind.TriggerCharacter
    const trigger = isTriggerChar ? detectTrigger(model, position) : 'all'
    const insertRange = getReplaceRange(model, position, trigger)
    const flowRange = trigger === 'flow' ? getFlowReplaceRange(model, position) : undefined
    const text = model.getValue()
    const items = []

    const showCmd = trigger === 'all' || trigger === 'cmd'
    const showVar = trigger === 'all' || trigger === 'var'
    const showKw = trigger === 'all' || trigger === 'kw'
    const showPrefix = trigger === 'all' || trigger === 'prefix'
    const showFlow = trigger === 'all' || trigger === 'flow'

    if (showCmd) {
      const funcs = dicFuncs.value
      if (Array.isArray(funcs) && funcs.length) {
        for (const f of funcs) {
          if (f && f.name) items.push(cmdItem(f.name, !!f.no_arg))
        }
      } else {
        for (const name of DIC_CMDS_FLAT) {
          items.push(cmdItem(name))
        }
      }
    }

    if (showKw || showPrefix) {
      for (const [name, detail, insert, cat] of DIC_KEYWORDS) {
        if (trigger === 'all') items.push(kwItem(name, detail, insert))
        else if (cat === '#' && showKw) items.push(kwItem(name, detail, insert))
        else if (cat === '[' && showPrefix) items.push(kwItem(name, detail, insert))
      }
    }

    if (showFlow) {
      for (const [name, detail, insert] of DIC_FLOW_ITEMS) {
        items.push(kwItem(name, detail, insert))
      }
      for (const [name, detail, insert] of DIC_BOX_ITEMS) {
        items.push(kwItem(name, detail, insert))
      }
    }

    if (showVar) {
      for (const [name, detail, snippet, filterText] of DIC_BUILTIN_VARS) {
        items.push(varItem(name, detail, snippet, filterText))
      }

      const seen = new Set()
      for (const v of scanDicVars(text)) {
        if (!DIC_BUILTIN_VAR_SET.has(v) && !seen.has(v)) {
          seen.add(v)
          items.push(varItem(v, '词库中已使用'))
        }
      }

      for (const name of injectedGVars()) {
        if (!DIC_BUILTIN_VAR_SET.has(name) && !seen.has(name)) {
          seen.add(name)
          items.push(varItem(name, '已注入的全局变量'))
        }
      }
    }

    if (flowRange) {
      for (const item of items) item.range = flowRange
    } else if (insertRange) {
      for (const item of items) item.range = insertRange
    }

    return { suggestions: items }
  },
})

// ================= 变量类型预测（悬停显示） =================
// 与 LSP 保持同一套保守规则：类型标注 / 字面量 / 函数参数 / 循环与错误绑定 /
// 已知返回类型；推断不出时显示「任意」。
const VAR_RESERVED = new Set(['如果', '否则如果', '匹配', '条件循环', '循环', '遍历', 'finally'])
const VAR_WORD_RE = /[A-Za-z0-9_\u4e00-\u9fa5]/

function isVarWord(ch) {
  return !!ch && VAR_WORD_RE.test(ch)
}

function isValidVarName(name) {
  if (!name || !isVarWord(name[0]) || /^[0-9]/.test(name)) return false
  return [...name].every(isVarWord)
}

// 顶层分隔符下标（跳过引号与 [] {} ()）
function varTopLevelIndex(s, delim) {
  let depth = 0
  let quote = ''
  for (let i = 0; i < s.length; i++) {
    const ch = s[i]
    if (quote) {
      if (ch === quote) quote = ''
      continue
    }
    if (ch === '"' || ch === "'") {
      quote = ch
      continue
    }
    if (ch === '[' || ch === '{' || ch === '(') depth++
    else if (ch === ']' || ch === '}' || ch === ')') depth = Math.max(0, depth - 1)
    else if (depth === 0 && s.startsWith(delim, i)) return i
  }
  return -1
}

function parseVarEntryHead(line) {
  const m = line.match(/^\[([^\]]+)\]([^\s]*)(?:\s+([\s\S]*))?$/)
  if (!m) return null
  const tag = m[1].trim()
  const name = (m[2] || '').trim()
  if (!name) return null
  const colon = tag.indexOf(':')
  let category = (colon >= 0 ? tag.slice(0, colon) : tag).trim()
  const cls = colon >= 0 ? tag.slice(colon + 1).trim() : ''
  if (category === 'f' || category === 'F') category = '函数'
  else if (category === 'g' || category === 'G') category = '公开函数'
  else if (category === 'l' || category === 'L') category = '内部'
  return { category, class: cls, name, param: (m[3] || '').trim() }
}

function splitVarReturn(line) {
  const at = varTopLevelIndex(line, '=>')
  if (at < 0) return { head: line, ret: '' }
  return { head: line.slice(0, at).trimEnd(), ret: line.slice(at + 2).trim() }
}

function parseVarParams(param) {
  const out = []
  for (const part of String(param || '').split(/\s+/)) {
    if (!part) continue
    let head = part
    let ty = ''
    const eq = varTopLevelIndex(head, '=')
    if (eq > 0) head = head.slice(0, eq)
    const colon = varTopLevelIndex(head, ':')
    if (colon > 0) {
      ty = head.slice(colon + 1).trim()
      head = head.slice(0, colon)
    }
    const name = head.trim()
    if (!isValidVarName(name)) continue
    out.push({ name, ty })
  }
  return out
}

// 赋值行：let/var/const [类型=]名:值 / 名::值（JSON 字段 名:=? 返回 null）
function parseVarAssign(line) {
  let body = line
  let decl = ''
  for (const kw of ['let ', 'var ', 'const ']) {
    if (body.startsWith(kw)) {
      decl = kw.trim()
      body = body.slice(kw.length)
      break
    }
  }
  let ty = ''
  if (decl) {
    const eq = varTopLevelIndex(body, '=')
    if (eq > 0) {
      ty = body.slice(0, eq).trim()
      body = body.slice(eq + 1)
    }
  }
  const colon = varTopLevelIndex(body, ':')
  if (colon <= 0) return null
  const key = body.slice(0, colon).trim()
  const rest = body.slice(colon)
  let op = ':'
  let value = ''
  if (rest.startsWith('::')) {
    op = '::'
    value = rest.slice(2)
  } else if (rest.startsWith(':=')) {
    return null
  } else {
    value = rest.slice(1)
  }
  return { decl, ty, key, op, value: value.trim() }
}

function mergeVarType(map, name, ty) {
  const t = String(ty || '').trim()
  if (!name || !t) return
  if (!map.has(name)) map.set(name, t)
  else if (map.get(name) !== t) map.set(name, '任意')
}

function addVarBinding(names, declared, name, ty) {
  if (!isValidVarName(name)) return
  names.add(name)
  mergeVarType(declared, name, ty)
}

function skipVarTextBox(line, state) {
  for (const q of ['"""', "'''"]) {
    if (!line.startsWith(q)) continue
    const rest = line.slice(q.length)
    if (rest.endsWith(q) && rest.length >= q.length) return true
    state.inText = !state.inText
    return true
  }
  return false
}

function inferVarValue(expr, known, returns) {
  const e = String(expr || '').trim()
  if (!e || e === '?') return null
  if (e.startsWith('$') && e.endsWith('$') && e.length >= 2) {
    const head = e.slice(1, -1).trim().split(/\s+/)[0] || ''
    if (head === 'new') return '面对象'
    if (head === '创建JSON') return '对象'
    if (head === '创建函数') return '函数'
    if (head === '创建任务' || head === '创建定时任务') return '任务'
    if (head === '创建错误') return '错误'
    const dot = head.indexOf('.')
    if (dot >= 0) {
      const recvTy = known.get(head.slice(0, dot))
      const method = head.slice(dot + 1)
      if (!recvTy) return null
      if (recvTy === '文本' && method === '长度') return '整数'
      if (recvTy === '列表' && (method === '数量' || method === '长度')) return '整数'
      if (recvTy === '对象' && method === '长度') return '整数'
      if (recvTy === '对象' && (method === '键列表' || method === '键')) return '列表'
      if ((recvTy === '文本' || recvTy === '字节') && ['转PNG', '转JPG', '转JPEG', '转ICO'].includes(method)) return '字节'
      if (recvTy === '文本' && ['大写', '小写', '取'].includes(method)) return '文本'
      return null
    }
    return returns.get(head) || null
  }
  if (e === 'true' || e === 'false') return '布尔'
  if (/^-?\d+$/.test(e)) return '整数'
  if (/^-?\d+(\.\d+)?([eE][-+]?\d+)?$/.test(e) && (e.includes('.') || /[eE]/.test(e))) return '浮点'
  if (
    (e.startsWith('"') && e.endsWith('"') && e.length >= 2) ||
    (e.startsWith("'") && e.endsWith("'") && e.length >= 2)
  ) {
    return '文本'
  }
  if (e.startsWith('new ')) return '面对象'
  if (e.startsWith('%') && e.endsWith('%') && e.length >= 2) {
    let name = e.slice(1, -1).trim()
    const at = name.lastIndexOf('@')
    if (at >= 0) name = name.slice(at + 1)
    name = name.replace(/^!+/, '')
    return known.get(name.split('.')[0].trim()) || null
  }
  if (e.startsWith('[') && e.endsWith(']')) return '列表'
  if ((e.startsWith('{') && e.endsWith('}')) || e.startsWith('@')) return '对象'
  return '文本'
}

// 静态预测当前词库里的变量类型；返回 { names:Set, types:Map }
function inferVariables(text) {
  const names = new Set()
  const declared = new Map()
  const values = []
  const returns = new Map()
  const lines = String(text || '').split(/\r?\n/)

  for (const raw of lines) {
    const t = raw.trim()
    if (!t.startsWith('[')) continue
    const { head: headText, ret } = splitVarReturn(t)
    const head = parseVarEntryHead(headText)
    if (!head) continue
    if (!['函数', '公开函数', '广播函数', '静态函数', '类型函数', '公开类型函数'].includes(head.category)) {
      continue
    }
    if ((head.category === '类型函数' || head.category === '公开类型函数') && head.class) {
      names.add('本值')
      mergeVarType(declared, '本值', head.class)
    }
    for (const p of parseVarParams(head.param)) {
      names.add(p.name)
      if (p.ty) mergeVarType(declared, p.name, p.ty)
    }
    if (head.category !== '广播函数' && ret) {
      for (const alias of head.name.split('|')) {
        const a = alias.trim()
        if (a) returns.set(a, ret)
      }
    }
  }

  const state = { inText: false }
  for (const raw of lines) {
    const t = raw.trim()
    if (skipVarTextBox(t, state)) continue
    if (state.inText || !t || t.startsWith('//') || t.startsWith('[')) continue
    if (t.endsWith(';') || t.endsWith('{') || t.endsWith('}') || t.includes('://')) continue
    const body = t.startsWith('var ') ? t.slice(4) : t
    if (body.startsWith('循环:')) {
      addVarBinding(names, declared, body.slice(3).split('=')[0].trim(), '整数')
      continue
    }
    if (body.startsWith('遍历:')) {
      for (const seg of body.slice(3).split('=')[0].split(',')) {
        addVarBinding(names, declared, seg.trim(), '任意')
      }
      continue
    }
    if (body.startsWith('try=')) {
      addVarBinding(names, declared, body.slice(4).split(':')[0].trim(), '错误')
      continue
    }
    if (body.startsWith('回滚')) {
      addVarBinding(names, declared, body.slice(2).trim().split(':')[0].trim(), '错误')
      continue
    }
    const a = parseVarAssign(t)
    if (!a) continue
    if (VAR_RESERVED.has(a.key)) continue
    const multi = a.key.includes(',')
    for (const rawKey of a.key.split(',')) {
      const key = rawKey.trim()
      if (!isValidVarName(key)) continue
      names.add(key)
      if (a.ty) {
        mergeVarType(declared, key, a.ty)
        continue
      }
      if (multi) continue
      if (a.op === '::') {
        mergeVarType(declared, key, '文本')
        continue
      }
      values.push([key, a.value])
    }
  }

  const annotated = new Set(declared.keys())
  const resolved = new Map(declared)
  for (let pass = 0; pass < 8; pass++) {
    let changed = false
    for (const [name, value] of values) {
      if (annotated.has(name)) continue
      const inferred = inferVarValue(value, resolved, returns)
      if (!resolved.has(name)) {
        if (inferred) {
          resolved.set(name, inferred)
          changed = true
        }
        continue
      }
      const old = resolved.get(name)
      if (old === '任意') continue
      if (!inferred || inferred !== old) {
        resolved.set(name, '任意')
        changed = true
      }
    }
    if (!changed) break
  }
  return { names, types: resolved }
}

function varTokenBounds(line, idx) {
  if (!line) return null
  let i = Math.min(idx, line.length - 1)
  if (i < 0) return null
  if (!isVarWord(line[i])) {
    if (i > 0 && isVarWord(line[i - 1])) i--
    else return null
  }
  let start = i
  while (start > 0 && isVarWord(line[start - 1])) start--
  let end = i + 1
  while (end < line.length && isVarWord(line[end])) end++
  return { start, end, token: line.slice(start, end) }
}

// 成对的 %...% 区间，避免把两个插值之间的文本误判成变量
function varPercentSpan(line, idx) {
  let open = -1
  for (let i = 0; i < line.length; i++) {
    if (line[i] !== '%') continue
    if (open < 0) open = i
    else {
      if (idx > open && idx < i) return [open, i]
      open = -1
    }
  }
  return null
}

function varPercentRoot(inner) {
  let name = String(inner || '').trim()
  const at = name.lastIndexOf('@')
  if (at >= 0) name = name.slice(at + 1)
  name = name.replace(/^!+/, '')
  return name.split('.')[0].trim()
}

function isVarAssignTarget(line, start, end, token) {
  if (VAR_RESERVED.has(token)) return false
  let j = end
  while (j < line.length && line[j] === ' ') j++
  if (line[j] !== ':') return false
  if (line[j + 1] === ':' || line[j + 1] === '=') return false
  const prefix = line.slice(0, start).trim()
  if (!prefix) return true
  for (const kw of ['let ', 'var ', 'const ']) {
    if (prefix.startsWith(kw)) {
      const rest = prefix.slice(kw.length).trim()
      return rest.endsWith('=') && rest.length > 1
    }
  }
  return false
}

function isVarPosition(line, start, end, token, vars) {
  const span = varPercentSpan(line, start)
  if (span && varPercentRoot(line.slice(span[0] + 1, span[1])) === token) return true
  if (isVarAssignTarget(line, start, end, token)) return true
  if (line[end] === '.' && vars.names.has(token)) {
    return line.slice(0, start).trimEnd().endsWith('$')
  }
  return false
}

function varHoverDoc(vars, name) {
  return '**变量 `' + name + '`**\n\n类型：' + (vars.types.get(name) || '任意')
}

monaco.languages.registerHoverProvider('nebula', {
  provideHover(model, position) {
    const line = model.getLineContent(position.lineNumber)
    const bounds = varTokenBounds(line, position.column - 1)
    if (!bounds) return null
    const vars = inferVariables(model.getValue())
    const { start, end, token } = bounds
    if (!isVarPosition(line, start, end, token, vars) && !vars.names.has(token)) return null
    return {
      range: new monaco.Range(position.lineNumber, start + 1, position.lineNumber, end + 1),
      contents: [{ value: varHoverDoc(vars, token) }],
    }
  },
})

// 收集全部命令候选（后端实时列表优先，失败回退本地硬编码）
function collectCmdCandidates() {
  const funcs = dicFuncs.value
  if (Array.isArray(funcs) && funcs.length) {
    return funcs.map((f) => ({ name: f.name, noArg: !!f.no_arg }))
  }
  const out = []
  for (const name of DIC_CMDS_FLAT) out.push({ name, noArg: DIC_NO_ARG_CMDS.has(name) })
  return out
}

// 判断光标前的虚影补全上下文：触发类型 + 已输入前缀 + 触发字符下标
function detectInlineContext(model, position) {
  const line = model.getLineContent(position.lineNumber)
  const before = line.slice(0, position.column - 1)
  for (let i = before.length - 1; i >= 0; i--) {
    const ch = before[i]
    if (ch === '$') return { type: 'cmd', prefix: before.slice(i + 1), startIdx: i }
    if (ch === '%') return { type: 'var', prefix: before.slice(i + 1), startIdx: i }
    if (ch === '#') return { type: 'kw', prefix: before.slice(i + 1), startIdx: i }
    if (ch === '[') return { type: 'prefix', prefix: before.slice(i + 1), startIdx: i }
    if (ch === '>') return { type: 'flow', prefix: before.slice(i + 1), startIdx: i }
    if (ch === ' ' || ch === '\t') break
  }
  return null
}

// 前缀匹配变量名：内置变量 → 词库已使用 → 注入全局变量
function findVarName(prefix, text) {
  for (const v of DIC_BUILTIN_VARS) {
    const name = v[0]
    const ft = v[3] || name
    if (name.startsWith(prefix) || ft.startsWith(prefix)) return name
  }
  const seen = new Set()
  for (const name of scanDicVars(text)) {
    if (!DIC_BUILTIN_VAR_SET.has(name) && name.startsWith(prefix) && !seen.has(name)) {
      return name
    }
  }
  for (const name of injectedGVars()) {
    if (!DIC_BUILTIN_VAR_SET.has(name) && name.startsWith(prefix) && !seen.has(name)) {
      return name
    }
  }
  return null
}

// 前缀匹配段/前缀标记（# 段、[ 前缀），返回含触发字符的完整名
function findKeyword(prefix, type) {
  const cat = type === 'kw' ? '#' : '['
  for (const [name, , , c] of DIC_KEYWORDS) {
    if (c === cat && name.startsWith(cat + prefix)) return name
  }
  return null
}

// 前缀匹配流程控制关键字（> 前缀），返回含触发字符的完整名
function findFlow(prefix) {
  for (const [name] of DIC_FLOW_ITEMS) {
    if (name.startsWith('>' + prefix)) return name
  }
  return null
}

let aiInlineHandler = null

// 注册/注销 AI 内联补全处理器；传入 null 表示注销
export function setAIInlineHandler(fn) {
  aiInlineHandler = typeof fn === 'function' ? fn : null
}

monaco.languages.registerInlineCompletionsProvider('nebula', {
  provideInlineCompletions(model, position, context) {
    const triggerKind = monaco.languages.InlineCompletionTriggerKind
    if (context && triggerKind && context.triggerKind === triggerKind.Explicit) {
      return aiInlineHandler ? aiInlineHandler(model, position) : { items: [] }
    }

    const ctx = detectInlineContext(model, position)
    if (!ctx || !ctx.prefix) return { items: [] }

    const prefix = ctx.prefix
    const range = new monaco.Range(
      position.lineNumber,
      position.column,
      position.lineNumber,
      position.column
    )

    let insertText = ''
    if (ctx.type === 'cmd') {
      const hit = collectCmdCandidates().find((c) => c.name.startsWith(prefix))
      if (!hit) return { items: [] }
      insertText = (hit.noArg ? hit.name + '$' : hit.name + ' ').slice(prefix.length)
    } else if (ctx.type === 'var') {
      const name = findVarName(prefix, model.getValue())
      if (!name) return { items: [] }
      insertText = (name + '%').slice(prefix.length)
    } else if (ctx.type === 'flow') {
      const name = findFlow(prefix)
      if (!name) return { items: [] }
      insertText = name.slice(1 + prefix.length)
    } else {
      const name = findKeyword(prefix, ctx.type)
      if (!name) return { items: [] }
      insertText = name.slice(1 + prefix.length)
    }

    return { items: [{ insertText, range }] }
  },
  // 缺失会导致 ghost 装饰 dispose 中断、虚影残留
  freeInlineCompletions() {},
})
