<script setup>
// AI 协作页：左侧为词库调试页的 Monaco 编辑器（含运行输出区），右侧为 AI 对话面板。
// 编辑器能力（编辑 / 运行 / 诊断 / 变量 / 标签 / 历史等）与词库调试页保持一致并共享状态。
import { ref, computed, onMounted, onBeforeUnmount, watch, inject, h, nextTick } from 'vue'
import {
  Setting, Expand, Fold, Download, Upload, Close, ArrowDown, ArrowUp,
  ArrowRightBold, ArrowLeftBold, Warning, Plus, Loading, Delete,
  MagicStick, Microphone, VideoPause, FolderOpened, Document,
  DocumentChecked, VideoPlay, FullScreen, Brush, DocumentAdd, FolderAdd, Edit,
} from '@element-plus/icons-vue'
// Monaco 编辑器与 nebula 语言高亮/补全（共享模块）
import {
  monaco,
  dicHighlight,
  HIGHLIGHT_CONFIG_KEY,
  normalizeHighlightConfig,
  applyHighlightConfig,
  loadRawHighlightConfig,
  loadDicFuncs,
  setInjectedGVars,
  addScopedKeybinding,
} from '@/monacoNebula.js'
import { apiPost, onPush, wsSend } from '@/api.js'
import { ensureLoaded, setState, setTabDragData, getTabDragPath, TAB_DRAG_TYPE } from '@/views/devToolsTabs.js'
import { useMobile } from '@/composables/useMobile.js'
import MarkdownIt from 'markdown-it'

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

/* ================= 主题 ================= */
const isDarkMode = inject('isDarkMode')

/* ================= AI 协作所需的最小状态（自词库调试页抽出） ================= */
// 当前词库文件：AI 的上下文、工具调用与改动同步都围绕它进行
const dicForm = ref({
  path: '',
  trigger: 'main',
  g: [],
  timeout: 15,
  historyMax: 50,
})
// 是否已选择词库文件
const hasOpenFile = computed(() => !!dicForm.value.path.trim())
// 当前文件内容：编辑器正文，同时用于拼装 AI 上下文
const dicContent = ref('')
// 是否存在未保存修改：编辑器编辑 / 撤销重做 / 已恢复本地缓存时为 true
const contentDirty = ref(false)
// 已打开的文件标签：仅维护路径，供 AI 改动推送时同步
const openTabs = ref([])
// 本页为独立的 AI 协作页，面板恒显示
const aiVisible = ref(true)
// 网页词库（.wn）：HTML 容器 + 内嵌脚本块，没有触发词，运行后返回渲染完成的整页 HTML（后端以 webDic 标记）
const isWebDic = computed(() => /\.wn$/i.test(dicForm.value.path.trim()))
// 编辑器高亮语言：网页词库（.wn）是整页 HTML，用 html 高亮；普通词库（.n）用 nebula 高亮
const editorLanguage = computed(() => (isWebDic.value ? 'html' : 'nebula'))

/* ================= 运行结果（AI 调用 run_dic / run_web_dic 工具） ================= */
const result = ref(null)
const runError = ref('')
const runWarnings = ref([])

/* ================= 编译 / 运行诊断（供 AI 上下文与页头展示） ================= */
const activeDiagnostics = ref([])
const activeRuntimeErrorLine = ref(null)
const diagnosticsCount = ref(0)
// AI 保存词库（save_dic）时后端随推送带回的诊断：{ path, warnings }
const aiSaveDiagnostics = ref(null)
// AI 改动行缓存：key = 任务ID + '\u0000' + 文件路径，value = 行号数组（1 起）
const aiChangedLinesMap = ref({})

/* ================= 词库目录浏览（选择当前文件） ================= */
const dicBrowseItems = ref([])
const dicBrowseLoading = ref(false)
const dicBrowseDir = ref('private') // 当前浏览目录（相对应用目录）
const dicBrowsePathInput = ref('private')
const openFileVisible = ref(false)

// 计算父目录：private/a/b -> private/a；private -> ''（应用目录根）
function parentDicDir(path) {
  const p = (path || '').trim().replace(/^\/+|\/+$/g, '')
  if (!p) return ''
  const idx = p.lastIndexOf('/')
  return idx < 0 ? '' : p.slice(0, idx)
}

// 读取指定目录下的直接子项（文件夹 + .n / .wn 文件）
async function loadDicDir(path) {
  const p = (path || '').trim().replace(/^\/+|\/+$/g, '')
  dicBrowseLoading.value = true
  try {
    const data = await apiPost({ type: 'get_dic_list', data: { path: p } })
    dicBrowseDir.value = p
    dicBrowsePathInput.value = p
    dicBrowseItems.value = data.entries || []
  } catch (e) {
    console.warn('读取词库目录失败:', e)
  } finally {
    dicBrowseLoading.value = false
  }
}

// 返回上级目录
function goDicParent() {
  loadDicDir(parentDicDir(dicBrowseDir.value))
}

// 跳转到输入框中的目录
function jumpDicDir() {
  loadDicDir(dicBrowsePathInput.value)
}

// 点击条目：文件夹进入下一级，.n / .wn 词库文件直接设为当前文件
function onDicItemClick(item) {
  if (item.dir) {
    loadDicDir(item.path)
  } else {
    openTab(item.path)
    openFileVisible.value = false
  }
}

/* ================= 词库路径 / 诊断 ================= */
// 将词库路径规范为与后端 $引入 编译链一致的规范形式（private/xxx.n）
function normalizeDicPath(p) {
  let s = String(p || '').replace(/\\/g, '/')
  if (!s.startsWith('private/')) s = 'private/' + s
  if (!/\.(n|wn)$/.test(s)) s += '.n'
  return s
}

/* ================= Monaco 编辑器状态 ================= */
const editorEl = ref(null)
let editor = null
let suppressChange = false
let errorDecorations = []
let warningDecorations = []
// AI 改动行标注（与编译/运行诊断高亮互不影响）
let changedDecorations = []

// 清空当前诊断状态与高亮
function resetDiagnostics() {
  activeDiagnostics.value = []
  activeRuntimeErrorLine.value = null
  diagnosticsCount.value = 0
  clearErrorHighlight()
  clearWarningHighlight()
}

// 应用编译/运行诊断：level=error 标红，其余标黄；runtimeErrorLine 追加为红色。
// 只保留当前文件的诊断，避免引入词库的告警串到当前文件；被「无视」的同类警告不再高亮
function applyDiagnostics(issues, runtimeErrorLine) {
  const path = dicForm.value.path.trim()
  const curPath = normalizeDicPath(path)
  const list = (Array.isArray(issues) ? issues : []).filter((w) => !w || !w.file || w.file === curPath)
  activeDiagnostics.value = list
  activeRuntimeErrorLine.value = runtimeErrorLine
  diagnosticsCount.value = list.length + (runtimeErrorLine ? 1 : 0)
  const ignored = path ? new Set(loadIgnoredWarnings(path)) : new Set()
  const errors = list
    .filter((w) => w && w.level === 'error')
    .map((w) => ({ line: w.line, text: w.text }))
  if (runtimeErrorLine) {
    errors.push({ line: runtimeErrorLine, text: `运行错误发生在第 ${runtimeErrorLine} 行` })
  }
  const warnings = list.filter((w) => w && w.level !== 'error' && !ignored.has(w.text))
  if (warnings.length) {
    highlightWarningLines(warnings)
  } else {
    clearWarningHighlight()
  }
  if (errors.length) {
    highlightErrorLines(errors)
  } else {
    clearErrorHighlight()
  }
}

// AI 改动行标注：清空当前编辑器上的改动行装饰
function clearChangedHighlight() {
  if (editor && changedDecorations.length) {
    editor.deltaDecorations(changedDecorations, [])
  }
  changedDecorations = []
}

// AI 改动行标注：把当前任务在当前文件上的改动行用蓝色整行标出
function applyChangedHighlight() {
  if (!editor) return
  clearChangedHighlight()
  const sid = aiSessionId.value
  const path = dicForm.value.path.trim()
  if (!sid || !path) return
  const lines = aiChangedLinesMap.value[sid + '\u0000' + path]
  if (!Array.isArray(lines) || !lines.length) return
  const model = editor.getModel()
  const maxLine = model ? model.getLineCount() : 0
  const valid = lines.filter((n) => n >= 1 && (!maxLine || n <= maxLine))
  if (!valid.length) return
  changedDecorations = editor.deltaDecorations(
    [],
    valid.map((n) => ({
      range: new monaco.Range(n, 1, n, 1),
      options: {
        isWholeLine: true,
        className: 'dic-changed-line',
        overviewRuler: { color: 'rgba(64, 158, 255, 0.6)', position: monaco.editor.OverviewRulerLane.Full },
      },
    }))
  )
}

/* ================= 警告「指定无视」（Monaco 气泡显示 + 气泡内「无视」按钮） ================= */
// Monaco 气泡内「无视」按钮触发的命令 id
const IGNORE_WARNING_COMMAND = 'nebula.dic.ignoreWarning'
// 命令是否已注册（组件多次挂载时避免重复注册）
let ignoreWarningCommandRegistered = false

function ignoreWarningsKey(path) {
  return 'nebula_dic_debug_ignore_' + encodeURIComponent(path)
}

function loadIgnoredWarnings(path) {
  try {
    const raw = localStorage.getItem(ignoreWarningsKey(path))
    const arr = raw ? JSON.parse(raw) : []
    return Array.isArray(arr) ? arr.filter((x) => typeof x === 'string') : []
  } catch (e) {
    return []
  }
}

function saveIgnoredWarnings(path, arr) {
  try {
    localStorage.setItem(ignoreWarningsKey(path), JSON.stringify(arr))
  } catch (e) {
    console.warn('保存无视警告失败:', e)
  }
}

// 将某类警告（按文本）加入无视列表并刷新高亮
function ignoreWarningByText(text) {
  if (!text) return
  const path = dicForm.value.path.trim()
  if (!path) return
  const arr = loadIgnoredWarnings(path)
  if (!arr.includes(text)) arr.push(text)
  saveIgnoredWarnings(path, arr)
  applyDiagnostics(activeDiagnostics.value, activeRuntimeErrorLine.value)
}

// 「已无视警告」管理弹窗：状态与当前文件已无视的警告列表
const ignoredVisible = ref(false)
const ignoredWarningsList = ref([])

function refreshIgnoredWarnings() {
  const path = dicForm.value.path.trim()
  ignoredWarningsList.value = path ? loadIgnoredWarnings(path) : []
}

function openIgnoredDialog() {
  refreshIgnoredWarnings()
  ignoredVisible.value = true
}

// 解除单条无视：从列表移除并刷新高亮
function removeIgnoredWarning(text) {
  const path = dicForm.value.path.trim()
  if (!path) return
  const arr = loadIgnoredWarnings(path)
  const i = arr.indexOf(text)
  if (i >= 0) arr.splice(i, 1)
  saveIgnoredWarnings(path, arr)
  refreshIgnoredWarnings()
  applyDiagnostics(activeDiagnostics.value, activeRuntimeErrorLine.value)
}

// 清除当前文件全部无视状态
function clearAllIgnoredWarnings() {
  const path = dicForm.value.path.trim()
  if (!path) return
  saveIgnoredWarnings(path, [])
  refreshIgnoredWarnings()
  applyDiagnostics(activeDiagnostics.value, activeRuntimeErrorLine.value)
}

// 气泡内「无视」按钮：二次确认后执行无视
function confirmIgnoreWarning(text) {
  if (!text) return
  ElMessageBox.confirm(
    h('div', { class: 'ignore-warning-confirm' }, [
      h('p', { class: 'ignore-warning-text' }, text),
      h('p', { class: 'ignore-warning-tip' }, '确认无视此类警告？确认后同文本警告将不再高亮。'),
    ]),
    '无视警告',
    {
      confirmButtonText: '确认无视',
      cancelButtonText: '取消',
      type: 'warning',
    }
  )
    .then(() => ignoreWarningByText(text))
    .catch(() => {})
}

// 转义 markdown 行内特殊字符，避免警告文本破坏气泡渲染或命令链接
function escapeMarkdownInline(s) {
  return String(s).replace(/([\\`*_[\]()<>#+\-.!|{}~])/g, '\\$1')
}

// 生成警告气泡内容：警告文本 + 右侧「无视」按钮（Monaco command 链接）
function warningHoverMarkdown(text) {
  const args = encodeURIComponent(JSON.stringify([text]))
  return `${escapeMarkdownInline(text)}  [无视](command:${IGNORE_WARNING_COMMAND}?${args})`
}

/* ================= 错误 / 警告行高亮 ================= */
// 清除错误行高亮
function clearErrorHighlight() {
  if (editor && errorDecorations.length) {
    editor.deltaDecorations(errorDecorations, [])
    errorDecorations = []
  }
}

// 清除警告行高亮
function clearWarningHighlight() {
  if (editor && warningDecorations.length) {
    editor.deltaDecorations(warningDecorations, [])
    warningDecorations = []
  }
}

// 高亮错误行（红色背景），支持多行；触摸/悬停红色区域时显示错误文本
function highlightErrorLines(errors) {
  if (!editor || !errors || !errors.length) return
  clearErrorHighlight()
  const valid = errors.filter((e) => e && e.line >= 1)
  if (!valid.length) return
  errorDecorations = editor.deltaDecorations([], valid.map((e) => ({
    range: new monaco.Range(e.line, 1, e.line, 1),
    options: {
      isWholeLine: true,
      className: 'dic-error-line',
      glyphMarginClassName: 'dic-error-glyph',
      hoverMessage: { value: e.text },
      overviewRuler: { color: 'rgba(255, 0, 0, 0.6)', position: monaco.editor.OverviewRulerLane.Full },
    },
  })))
  // 滚动到第一条错误行并居中
  editor.revealLineInCenter(valid[0].line)
}

// 高亮警告行（黄色背景），支持多行；Monaco 原生气泡显示警告文本 + 「无视」按钮
function highlightWarningLines(warnings) {
  if (!editor || !warnings || !warnings.length) return
  clearWarningHighlight()
  const valid = warnings.filter((w) => w && w.line >= 1)
  if (!valid.length) return
  warningDecorations = editor.deltaDecorations([], valid.map((w) => ({
    range: new monaco.Range(w.line, 1, w.line, 1),
    options: {
      isWholeLine: true,
      className: 'dic-warning-line',
      glyphMarginClassName: 'dic-warning-glyph',
      hoverMessage: { value: warningHoverMarkdown(w.text), isTrusted: true },
      overviewRuler: { color: 'rgba(230, 162, 60, 0.6)', position: monaco.editor.OverviewRulerLane.Full },
    },
  })))
  // 滚动到第一条警告行并居中
  editor.revealLineInCenter(valid[0].line)
}

/* ================= Monaco 编辑器 ================= */
// 创建编辑器实例（DOM 就绪后调用一次；未打开文件时只读）
function createEditor() {
  if (editor || !editorEl.value) return
  editor = monaco.editor.create(editorEl.value, {
    value: dicContent.value,
    language: editorLanguage.value,
    // 未打开词库文件时编辑器只读，避免误编辑
    readOnly: !hasOpenFile.value,
    theme: isDarkMode.value ? 'nebula-dark' : 'nebula-light',
    automaticLayout: true,
    minimap: { enabled: false },
    fontSize: 13,
    lineHeight: 20,
    // 开启字形边距：错误 / 警告在行号旁显示标记
    glyphMargin: true,
    fontFamily: "'JetBrains Mono', Consolas, 'Courier New', monospace",
    lineNumbers: 'on',
    folding: true,
    scrollBeyondLastLine: false,
    wordWrap: 'on',
    tabSize: 4,
    insertSpaces: false,
    // 圆角选区会在斜边处额外渲染一个 10px 小蓝块，依赖编辑器背景色做反向圆角裁剪；
    // 本页编辑器背景为透明，裁剪失效会漏出独立小蓝块，故关闭圆角选区
    roundedSelection: false,
    renderWhitespace: 'selection',
    scrollbar: { verticalScrollbarSize: 10, horizontalScrollbarSize: 10 },
    padding: { top: 8, bottom: 8 },
    // 关闭输入即弹出补全：仅 $ % # [ 触发字符触发
    quickSuggestions: false,
    suggestOnTriggerCharacters: true,
    // 悬浮提示（如警告）用 fixed 定位，避免被编辑器容器 overflow:hidden 裁剪导致第一行提示不可见
    fixedOverflowWidgets: true,
    // 关闭 Monaco 默认右键菜单，改为自定义「警告无视」菜单（长按/右键）
    contextmenu: false,
  })
  // 编辑器内容变更同步到 dicContent 并缓存到本地
  editor.onDidChangeModelContent(() => {
    if (suppressChange) return
    dicContent.value = editor.getValue()
    contentDirty.value = true
    if (dicForm.value.path) {
      persistContentCache(dicForm.value.path, dicContent.value)
    }
    schedulePushHistory()
    // 实时保存：开启后编辑停顿自动写盘
    scheduleAutoSave()
  })
  // 记住光标与滚动位置：变化后防抖保存到本地
  editor.onDidChangeCursorPosition(() => schedulePersistViewState())
  editor.onDidScrollChange(() => schedulePersistViewState())
  // Ctrl/Cmd + S 保存词库
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveContent())
  // Ctrl/Cmd + Z / Y（含 Ctrl/Cmd + Shift + Z）走自定义历史的上一步/下一步，
  // 覆盖 monaco 原生 undo/redo，避免两套撤销栈不一致
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyZ, () => undoContent())
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyY, () => redoContent())
  addScopedKeybinding(
    editor,
    monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.KeyZ,
    () => redoContent()
  )
  // 禁用 Shift+Alt+A 块注释快捷键（块注释不提供快捷键）
  addScopedKeybinding(
    editor,
    monaco.KeyMod.Shift | monaco.KeyMod.Alt | monaco.KeyCode.KeyA,
    () => {}
  )
  // 关闭 Monaco 默认右键菜单并抑制浏览器原生右键菜单
  editor.onContextMenu((e) => {
    if (e && e.event) e.event.preventDefault()
  })
  // 注册气泡内「无视」按钮命令（仅注册一次）
  if (!ignoreWarningCommandRegistered) {
    ignoreWarningCommandRegistered = true
    monaco.editor.addCommand({
      id: IGNORE_WARNING_COMMAND,
      run: (_accessor, text) => {
        confirmIgnoreWarning(text)
      },
    })
  }
}

// 销毁编辑器实例（组件卸载时释放，避免 Monaco 内存泄漏）
function disposeEditor() {
  editor?.dispose()
  editor = null
}

function setEditorValue(text) {
  dicContent.value = text
  if (editor) {
    suppressChange = true
    editor.setValue(text)
    suppressChange = false
  }
}

// 应用历史文本（撤销/重做）：计算新旧文本的变更区域，
// 光标定位到变更区域起点，并平滑滚动到该位置
function applyHistoryText(target) {
  dicContent.value = target
  if (!editor) return
  const model = editor.getModel()
  const current = editor.getValue()
  // 最长公共前缀/后缀定位变更区域（避免重复内容重叠计算）
  const max = Math.min(current.length, target.length)
  let start = 0
  while (start < max && current[start] === target[start]) start++
  let end = 0
  const maxEnd = max - start
  while (
    end < maxEnd &&
    current[current.length - 1 - end] === target[target.length - 1 - end]
  ) {
    end++
  }
  // 内容无变化时保持原光标位置；否则光标落在变更区域起点（目标文本内）
  let offset
  if (current === target) {
    const pos0 = editor.getPosition()
    offset = pos0 ? model.getOffsetAt(pos0) : 0
  } else {
    offset = start
  }
  offset = Math.min(offset, target.length)
  suppressChange = true
  editor.setValue(target)
  suppressChange = false
  // 光标跟随变更区域，并平滑滚动到编辑位置
  const pos = model.getPositionAt(offset)
  editor.setPosition(pos)
  editor.revealPositionInCenter(pos)
}

// 未打开文件时编辑器只读，打开后恢复可编辑
watch(hasOpenFile, (open) => {
  editor?.updateOptions({ readOnly: !open })
})

// 切换文件时同步编辑器语言（同一 model 复用，需显式改语言才会重新分词）
watch(editorLanguage, (lang) => {
  const model = editor?.getModel()
  if (model) monaco.editor.setModelLanguage(model, lang)
})

// 主题切换同步
watch(isDarkMode, (dark) => {
  editor?.updateOptions({ theme: dark ? 'nebula-dark' : 'nebula-light' })
})

/* ================= 词库内容本地缓存 ================= */
function contentCacheKey(path) {
  return 'nebula_dic_debug_content_' + encodeURIComponent(path)
}

function persistContentCache(path, content) {
  try {
    localStorage.setItem(contentCacheKey(path), content)
  } catch (e) {
    console.warn('缓存词库内容失败:', e)
  }
}

function getContentCache(path) {
  try {
    return localStorage.getItem(contentCacheKey(path))
  } catch (e) {
    return null
  }
}

function clearContentCache(path) {
  try {
    localStorage.removeItem(contentCacheKey(path))
  } catch (e) {
    console.warn('清除词库缓存失败:', e)
  }
}

/* ================= 光标与滚动位置记忆 ================= */
const VIEW_STATE_DEBOUNCE = 200
let viewStateTimer = null
// 上一个激活词库路径：切换标签时用于保存其离开时的编辑位置
let lastActivePath = ''

function viewStateKey(path) {
  return 'nebula_dic_debug_view_' + encodeURIComponent(path)
}

// 读取当前编辑器的光标与滚动位置
function currentViewState() {
  if (!editor) return null
  const pos = editor.getPosition()
  return {
    line: pos ? pos.lineNumber : 1,
    column: pos ? pos.column : 1,
    scrollTop: editor.getScrollTop() || 0,
    scrollLeft: editor.getScrollLeft() || 0,
  }
}

function persistViewState(path) {
  const p = (path || '').trim()
  if (!p) return
  const s = currentViewState()
  if (!s) return
  try {
    localStorage.setItem(viewStateKey(p), JSON.stringify(s))
  } catch (e) {
    console.warn('保存编辑位置失败:', e)
  }
}

function getViewState(path) {
  try {
    const raw = localStorage.getItem(viewStateKey(path))
    if (!raw) return null
    const s = JSON.parse(raw)
    if (s && typeof s.line === 'number') return s
  } catch (e) {
    console.warn('读取编辑位置失败:', e)
  }
  return null
}

function clearViewState(path) {
  try {
    localStorage.removeItem(viewStateKey(path))
  } catch (e) {
    console.warn('清除编辑位置失败:', e)
  }
}

// 光标/滚动变化后防抖保存（避免频繁写 localStorage）
function schedulePersistViewState() {
  clearTimeout(viewStateTimer)
  const path = dicForm.value.path.trim()
  if (!path) return
  viewStateTimer = setTimeout(() => {
    if (path === dicForm.value.path.trim()) persistViewState(path)
  }, VIEW_STATE_DEBOUNCE)
}

// 立即保存上一个激活词库的编辑位置（切换标签前调用）
function flushViewState() {
  clearTimeout(viewStateTimer)
  viewStateTimer = null
  if (lastActivePath) persistViewState(lastActivePath)
}

// 恢复指定词库的编辑位置（光标 + 滚动）
function restoreViewState(path) {
  const s = getViewState(path)
  if (!s || !editor) return
  const model = editor.getModel()
  const lineCount = model ? model.getLineCount() : 0
  const line = Math.min(Math.max(1, s.line || 1), lineCount || 1)
  const maxCol = model ? model.getLineMaxColumn(line) : s.column || 1
  editor.setPosition({ lineNumber: line, column: Math.min(Math.max(1, s.column || 1), maxCol) })
  // 等编辑器完成一次布局后再恢复滚动，避免初始布局未完成导致滚动失效
  nextTick(() => {
    if (!editor) return
    editor.setScrollTop(s.scrollTop || 0)
    editor.setScrollLeft(s.scrollLeft || 0)
  })
}

/* ================= 词库内容编辑 ================= */
const contentLoading = ref(false)
const saving = ref(false)
const saveRun = ref(false)
// 实时保存：编辑时自动写入词库文件（不触发运行）
const autoSave = ref(false)
// 保存自动格式化：保存词库（含实时保存/保存运行/运行前保存）时先按块结构自动缩进，默认启用
const autoFormat = ref(true)
const running = ref(false)
const configVisible = ref(false)

/* ================= 编辑历史（上一步/下一步，持久化到本地） ================= */
const HISTORY_DEBOUNCE = 800
const canUndo = ref(false)
const canRedo = ref(false)
let history = { stack: [''], index: 0 }
let historyTimer = null

function historyKey(path) {
  return 'nebula_dic_debug_history_' + encodeURIComponent(path)
}

function loadHistory(path) {
  try {
    const raw = localStorage.getItem(historyKey(path))
    if (raw) {
      const h = JSON.parse(raw)
      if (Array.isArray(h.stack) && h.stack.length > 0 && typeof h.index === 'number') {
        return h
      }
    }
  } catch (e) {
    console.warn('读取编辑历史失败:', e)
  }
  return { stack: [''], index: 0 }
}

function saveHistory(path, h) {
  try {
    localStorage.setItem(historyKey(path), JSON.stringify(h))
  } catch (e) {
    console.warn('保存编辑历史失败:', e)
  }
}

function clearHistory(path) {
  try {
    localStorage.removeItem(historyKey(path))
  } catch (e) {
    console.warn('清除编辑历史失败:', e)
  }
}

function updateUndoState() {
  // 上一步：非第一步可撤销；或处于第一步但内容非空时也可撤销（回到初始空状态）
  canUndo.value =
    history.index > 0 || (history.index === 0 && history.stack[0] !== '')
  canRedo.value = history.index < history.stack.length - 1
}

function pushHistory(content) {
  if (history.stack[history.index] === content) return
  history.stack = history.stack.slice(0, history.index + 1)
  history.stack.push(content)
  // 条数上限取自运行配置（自定义历史记录数量）
  const max = Math.max(1, Number(dicForm.value.historyMax) || 50)
  if (history.stack.length > max) history.stack.shift()
  history.index = history.stack.length - 1
  saveHistory(dicForm.value.path, history)
  updateUndoState()
}

function schedulePushHistory() {
  clearTimeout(historyTimer)
  // 记录触发时的路径：切换标签后旧标签的历史不再写入
  const path = dicForm.value.path.trim()
  if (!path) return
  historyTimer = setTimeout(() => {
    if (path === dicForm.value.path.trim() && dicContent.value !== history.stack[history.index]) {
      pushHistory(dicContent.value)
    }
  }, HISTORY_DEBOUNCE)
}

function initHistory(path, currentContent) {
  history = loadHistory(path)
  if (history.stack[history.index] !== currentContent) {
    pushHistory(currentContent)
  } else {
    updateUndoState()
  }
}

// 撤销/重做后同步状态：更新本地缓存与修改标记（setEditorValue 会抑制 change 事件，需手动处理）
function syncAfterHistoryEdit() {
  contentDirty.value = true
  if (dicForm.value.path) {
    persistContentCache(dicForm.value.path, dicContent.value)
  }
  saveHistory(dicForm.value.path, history)
  updateUndoState()
}

// 撤销/重做前落定待写入的历史（输入防抖期间按下快捷键时也能立即回退到最新内容）
function flushPendingHistory() {
  clearTimeout(historyTimer)
  historyTimer = null
  if (dicForm.value.path && dicContent.value !== history.stack[history.index]) {
    pushHistory(dicContent.value)
  }
}

function undoContent() {
  flushPendingHistory()
  if (history.index <= 0) return
  history.index--
  applyHistoryText(history.stack[history.index])
  syncAfterHistoryEdit()
}

function redoContent() {
  flushPendingHistory()
  if (history.index >= history.stack.length - 1) return
  history.index++
  applyHistoryText(history.stack[history.index])
  syncAfterHistoryEdit()
}

// 重置为文件内容：清除本地缓存并重新读取词库文件
async function handleReset() {
  const path = dicForm.value.path
  if (!path) return
  clearContentCache(path)
  clearHistory(path)
  clearViewState(path)
  contentLoading.value = true
  try {
    const data = await apiPost({ type: 'dic_get_content', data: { path } })
    setEditorValue(data.content || '')
    contentDirty.value = false
    initHistory(path, dicContent.value)
    // 编译检测：读取文件内容后高亮错误（红）/ 警告（黄）
    applyDiagnostics(data && data.warnings, null)
    ElMessage.success('已重置为文件内容')
  } catch (e) {
    console.warn('重置失败:', e)
    ElMessage.error('重置失败: ' + (e.message || '未知错误'))
  } finally {
    contentLoading.value = false
  }
}

/* ================= 实时保存 ================= */
const AUTO_SAVE_DEBOUNCE = 1000
let autoSaveTimer = null

// 编辑停顿后自动写入词库文件（不触发运行、不弹提示）
function scheduleAutoSave() {
  clearTimeout(autoSaveTimer)
  if (!autoSave.value) return
  // 记录触发时的路径：切换标签后旧标签的自动保存作废，避免写错文件
  const path = dicForm.value.path.trim()
  if (!path) return
  autoSaveTimer = setTimeout(() => {
    if (path === dicForm.value.path.trim() && contentDirty.value) {
      doAutoSave(path)
    }
  }, AUTO_SAVE_DEBOUNCE)
}

// 保存自动格式化：后端落盘前已按块结构重排，若结果与编辑器内容不同则同步过来，避免界面与实际文件不一致。
// 只替换变化区域（保持光标与滚动位置不跳动），并抑制 change 事件避免重新标脏；结果写入历史保证撤销链完整
function syncSavedFormat(content) {
  if (!content || content === dicContent.value) return
  // 先把输入防抖期间尚未落定的内容写入历史，再追加格式化结果
  flushPendingHistory()
  dicContent.value = content
  if (editor) {
    const model = editor.getModel()
    const current = editor.getValue()
    // 最长公共前缀/后缀定位变化区域，仅替换该区域
    const max = Math.min(current.length, content.length)
    let start = 0
    while (start < max && current[start] === content[start]) start++
    let end = 0
    const maxEnd = max - start
    while (
      end < maxEnd &&
      current[current.length - 1 - end] === content[content.length - 1 - end]
    ) {
      end++
    }
    suppressChange = true
    editor.executeEdits('dic-auto-format', [
      {
        range: monaco.Range.fromPositions(
          model.getPositionAt(start),
          model.getPositionAt(current.length - end)
        ),
        text: content.slice(start, content.length - end),
      },
    ])
    suppressChange = false
  }
  pushHistory(content)
}

async function doAutoSave(path) {
  if (!path) return
  // 内容加载中：编辑器里还是上一个词库的内容，此刻写盘会把旧内容写到新路径，跳过本次
  if (contentLoading.value) return
  try {
    const data = await apiPost({
      type: 'dic_save_content',
      data: { path, content: dicContent.value },
    })
    contentDirty.value = false
    clearContentCache(path)
    // 保存自动格式化：后端可能已重排缩进，同步编辑器内容
    syncSavedFormat(data && data.content)
    // 编译检测：保存后立即高亮错误（红）/ 警告（黄）
    applyDiagnostics(data && data.warnings, null)
    // 与「保存运行」配合：自动保存完成后也自动运行，实时查看效果
    if (saveRun.value) {
      // 保持页面停留在原地，避免结果区更新引起的滚动跳动
      const scrollY = window.scrollY
      await runDic(true)
      window.scrollTo(0, scrollY)
    }
  } catch (e) {
    // 自动保存失败不打扰用户，继续编辑会再次触发重试
    console.warn('自动保存词库失败:', e)
  }
}

async function saveContent() {
  if (!dicForm.value.path.trim()) {
    ElMessage.warning('请先选择词库文件')
    return
  }
  // 切换标签后内容仍在异步加载：此时编辑器里是上一个词库的内容，
  // 直接保存会把旧内容误写到新路径，必须拦截
  if (contentLoading.value) {
    ElMessage.warning('内容加载中，请稍候再保存')
    return
  }
  saving.value = true
  try {
    const data = await apiPost({
      type: 'dic_save_content',
      data: { path: dicForm.value.path.trim(), content: dicContent.value },
    })
    contentDirty.value = false
    clearContentCache(dicForm.value.path.trim())
    ElMessage.success('词库已保存')
    // 保存自动格式化：后端可能已重排缩进，同步编辑器内容
    syncSavedFormat(data && data.content)
    // 编译检测：保存后立即高亮错误（红）/ 警告（黄）
    applyDiagnostics(data && data.warnings, null)
    // 保存运行：开启后保存完成自动运行（内容已保存，跳过重复保存）
    if (saveRun.value) {
      // 保持页面停留在原地，避免结果区更新引起的滚动跳动
      const scrollY = window.scrollY
      await runDic(true)
      window.scrollTo(0, scrollY)
    }
  } catch (e) {
    ElMessage.error('保存失败: ' + (e.message || '未知错误'))
  } finally {
    saving.value = false
  }
}

// 格式化词库：按块结构自动缩进（4 空格/层）。算法统一由后端 dic_format 实现，前端不重复实现，
// 保证调试界面与命令行 -format 结果一致；结果仍纳入历史/实时保存链路
async function formatContent() {
  if (!hasOpenFile.value) {
    ElMessage.warning('请先打开词库文件')
    return
  }
  const path = dicForm.value.path
  if (!path) {
    ElMessage.warning('请先选择词库文件')
    return
  }
  try {
    const data = await apiPost({
      type: 'dic_format',
      data: { path, content: dicContent.value },
    })
    if (!data || !data.changed) {
      ElMessage.info('当前词库已是最佳缩进')
      return
    }
    // 先把输入防抖期间尚未落定的内容写入历史，再追加格式化结果，保证撤销链完整
    flushPendingHistory()
    setEditorValue(data.content)
    contentDirty.value = true
    persistContentCache(path, data.content)
    pushHistory(data.content)
    scheduleAutoSave()
    ElMessage.success('词库已格式化')
  } catch (e) {
    ElMessage.error('格式化失败: ' + (e.message || '未知错误'))
  }
}

/* ================= 高亮配置（localStorage 自定义高亮 JSON） ================= */
const highlightVisible = ref(false)
const highlightText = ref('')
const highlightError = ref('')

function openHighlightConfig() {
  highlightError.value = ''
  try {
    highlightText.value = JSON.stringify(loadRawHighlightConfig(), null, 2)
  } catch (e) {
    highlightText.value = JSON.stringify(dicHighlight, null, 2)
  }
  highlightVisible.value = true
}

function saveHighlightConfig() {
  let raw
  try {
    raw = JSON.parse(highlightText.value)
  } catch (e) {
    highlightError.value = 'JSON 解析失败: ' + (e.message || '')
    return
  }
  let cfg
  try {
    cfg = normalizeHighlightConfig(raw)
  } catch (e) {
    highlightError.value = e.message || '配置校验失败'
    return
  }
  try {
    applyHighlightConfig(cfg)
    localStorage.setItem(HIGHLIGHT_CONFIG_KEY, JSON.stringify(raw))
  } catch (e) {
    highlightError.value = '保存失败: ' + (e.message || '未知错误')
    return
  }
  ElMessage.success('高亮配置已保存')
  highlightVisible.value = false
}

function resetHighlightConfig() {
  try {
    localStorage.removeItem(HIGHLIGHT_CONFIG_KEY)
    const def = normalizeHighlightConfig(dicHighlight)
    applyHighlightConfig(def)
    highlightText.value = JSON.stringify(dicHighlight, null, 2)
    highlightError.value = ''
    ElMessage.success('已恢复默认高亮')
  } catch (e) {
    highlightError.value = '恢复失败: ' + (e.message || '未知错误')
  }
}

/* ================= 运行配置（仅存后端：打开时读取，关闭时确认保存） ================= */
const NEVER_ASK_CONFIG_KEY = 'nebula_dic_debug_never_ask'
const configDirty = ref(false)
let configSnapshot = null // 打开弹窗时的配置快照，用于检测修改与「不保存」时恢复
let configLoadSeq = 0 // 读取请求序号：丢弃过期响应，防止旧请求覆盖新读取
const neverAsk = ref(false)

// 判断当前配置是否与快照一致（精确比较，避免 applyConfig 的异步时序误标为已修改）
function configsEqual(a, b) {
  if (!a || !b) return false
  return (
    (a.trigger || '') === (b.trigger || '') &&
    Number(a.timeout || 0) === Number(b.timeout || 0) &&
    Number(a.historyMax || 0) === Number(b.historyMax || 0) &&
    !!a.saveRun === !!b.saveRun &&
    !!a.autoSave === !!b.autoSave &&
    !!a.autoFormat === !!b.autoFormat &&
    JSON.stringify(a.g || []) === JSON.stringify(b.g || [])
  )
}

// 应用配置对象到表单
function applyConfig(saved) {
  if (!saved) return
  if (saved.trigger !== undefined) dicForm.value.trigger = saved.trigger
  if (saved.g !== undefined) {
    // 兼容旧数据（字符串，每行 key=value）与新数据（数组）
    dicForm.value.g = Array.isArray(saved.g)
      ? saved.g.filter(Boolean)
      : String(saved.g).split('\n').map((s) => s.trim()).filter(Boolean)
    // 同步注入全局变量到共享补全模块
    setInjectedGVars(dicForm.value.g)
  }
  if (saved.saveRun !== undefined) saveRun.value = saved.saveRun
  if (saved.autoSave !== undefined) autoSave.value = saved.autoSave
  if (saved.autoFormat !== undefined) autoFormat.value = saved.autoFormat
  if (saved.timeout !== undefined) dicForm.value.timeout = saved.timeout
  if (saved.historyMax && saved.historyMax > 0) {
    dicForm.value.historyMax = saved.historyMax
    // 设置生效后立即截断已超出上限的历史
    if (history.stack.length > saved.historyMax) {
      history.stack = history.stack.slice(-saved.historyMax)
      history.index = history.stack.length - 1
      if (dicForm.value.path) saveHistory(dicForm.value.path, history)
      updateUndoState()
    }
  }
}

// 读取运行配置：每次从后端读取最新配置（不缓存到本地）
async function loadConfig() {
  const seq = ++configLoadSeq
  let applied = false
  try {
    const data = await apiPost({ type: 'get_dic_config' })
    if (seq !== configLoadSeq) return // 已有更新的读取请求，丢弃过期结果
    // 若用户已开始编辑（configDirty），不覆盖表单，避免读取结果冲掉用户输入
    if (data && Object.keys(data).length > 0 && !configDirty.value) {
      applyConfig(data)
      applied = true
    }
  } catch (e) {
    console.warn('读取运行配置失败:', e)
  } finally {
    if (seq === configLoadSeq && applied) {
      // 只有成功应用配置才同步基线；用户已修改时保留其修改与 dirty 标记
      configSnapshot = buildConfig()
      configDirty.value = false
    }
  }
}

// 构造配置对象（词库文件由标签栏「打开」选择，不纳入运行配置）
function buildConfig() {
  return {
    trigger: dicForm.value.trigger,
    // g 需拷贝一份，避免快照与表单共享同一数组引用导致脏检测失效
    g: [...dicForm.value.g],
    saveRun: saveRun.value,
    autoSave: autoSave.value,
    autoFormat: autoFormat.value,
    timeout: dicForm.value.timeout,
    historyMax: dicForm.value.historyMax,
  }
}

// 保存运行配置到后端
async function saveConfig() {
  let res
  try {
    res = await apiPost({ type: 'save_dic_config', data: buildConfig() })
  } catch (e) {
    ElMessage.error('保存运行配置失败')
    throw e
  }
  if (!res || res.status !== 'ok') {
    ElMessage.error('保存运行配置失败')
    throw new Error('save_dic_config failed')
  }
  configSnapshot = buildConfig()
  configDirty.value = false
}

// 配置变化时精确比对快照，判断是否真正修改
watch(
  [
    () => dicForm.value.trigger,
    () => dicForm.value.g,
    saveRun,
    autoSave,
    autoFormat,
    // timeout 也参与脏检测，否则只改超时时不会触发保存
    () => dicForm.value.timeout,
    // 历史记录数量同样参与脏检测
    () => dicForm.value.historyMax,
  ],
  () => {
    configDirty.value = !configsEqual(buildConfig(), configSnapshot)
    // 同步注入全局变量到共享补全模块（$变量% 补全候选）
    setInjectedGVars(dicForm.value.g)
  },
  { deep: true }
)

// 每次打开弹窗时重新读取后端最新配置
watch(configVisible, (v) => {
  if (v) loadConfig()
})

// 关闭弹窗：有修改时询问是否保存（可勾选下次不再提示）
function handleConfigClose(done) {
  // 保存成功后关闭（configSnapshot 已在 saveConfig 中同步）
  const persistAndClose = () => {
    saveConfig()
      .then(() => {
        ElMessage.success('运行配置已保存')
        done()
      })
      .catch(() => {
        // 保存失败：保留修改，不关闭弹窗，让用户重试
        ElMessage.error('保存失败，配置未保存，请重试')
      })
  }
  // 不保存：恢复为打开时的配置，避免内存残留导致下次读到"改了一半"的值
  const discardAndClose = () => {
    if (configSnapshot) {
      applyConfig(configSnapshot)
    }
    configDirty.value = false
    done()
  }
  if (!configDirty.value) {
    done()
    return
  }
  // 已勾选不再提示：直接保存后关闭
  if (localStorage.getItem(NEVER_ASK_CONFIG_KEY) === '1') {
    persistAndClose()
    return
  }
  neverAsk.value = false
  ElMessageBox.confirm(
    h('div', { class: 'config-save-confirm' }, [
      h('p', { class: 'config-save-text' }, '运行配置已修改，是否保存？'),
      h('label', { class: 'config-save-ask' }, [
        h('input', {
          type: 'checkbox',
          onChange: (e) => (neverAsk.value = e.target.checked),
        }),
        h('span', '下次不再提示，直接保存'),
      ]),
    ]),
    '运行配置',
    {
      confirmButtonText: '保存',
      cancelButtonText: '不保存',
      type: 'warning',
    }
  )
    .then(() => {
      if (neverAsk.value) {
        try {
          localStorage.setItem(NEVER_ASK_CONFIG_KEY, '1')
        } catch (e) {}
      }
      persistAndClose()
    })
    .catch(() => {
      // 用户点「不保存」或关闭确认框：恢复为打开时的配置
      discardAndClose()
    })
}

/* ================= 文件标签（四个开发工具页共用） ================= */
// 本页的改动会写入共享标签状态（并持久化到后端），供其它页恢复
function persistTabs() {
  setState(openTabs.value.map((t) => t.path), dicForm.value.path)
}

// 设为当前文件（内容加载由 path watch 统一处理）
function openTab(path) {
  const p = (path || '').trim()
  if (!p) return
  if (!openTabs.value.some((t) => t.path === p)) {
    openTabs.value.push({ path: p, dirty: false })
  }
  dicForm.value.path = p
  persistTabs()
}

// 标签显示名：取路径最后一段（薄封装 tabLabel，兼容既有模板调用）
function tabName(path) {
  return tabLabel(path)
}

// 关闭标签：关闭激活标签时自动切换到相邻标签；有未保存修改时需确认（内容已缓存，重新打开可恢复）
function closeTab(path) {
  const idx = openTabs.value.findIndex((t) => t.path === path)
  if (idx < 0) return
  const tab = openTabs.value[idx]
  const doClose = () => {
    const wasActive = dicForm.value.path.trim() === path
    openTabs.value.splice(idx, 1)
    if (wasActive) {
      const next = openTabs.value[Math.min(idx, openTabs.value.length - 1)]
      dicForm.value.path = next ? next.path : ''
    }
    // 关闭非激活标签不会触发 path watcher，需显式持久化；全部关闭也需持久化空列表
    if (!wasActive || !dicForm.value.path.trim()) {
      persistTabs()
    }
  }
  if (!tab.dirty) {
    doClose()
    return
  }
  ElMessageBox.confirm(
    '该词库有未保存的修改（已缓存在本地，重新打开可恢复），确定关闭？',
    '关闭词库',
    { confirmButtonText: '关闭', cancelButtonText: '取消', type: 'warning' }
  )
    .then(doClose)
    .catch(() => {})
}

/* ================= 标签左右拖动排序 ================= */
const tabDragPath = ref('')
const tabDropTarget = ref('')
const tabDropAfter = ref(false)

function onTabDragStart(path, e) {
  tabDragPath.value = path
  setTabDragData(e, path)
}

function onTabDragOver(path, e) {
  if (!tabDragPath.value || tabDragPath.value === path) return
  e.preventDefault()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'move'
  const rect = e.currentTarget.getBoundingClientRect()
  tabDropAfter.value = e.clientX > rect.left + rect.width / 2
  tabDropTarget.value = path
}

function onTabDrop(path, e) {
  if (!tabDragPath.value) return
  e.preventDefault()
  if (tabDragPath.value !== path) {
    const arr = openTabs.value.slice()
    const from = arr.findIndex((t) => t.path === tabDragPath.value)
    if (from >= 0) {
      const [item] = arr.splice(from, 1)
      let to = arr.findIndex((t) => t.path === path)
      if (to < 0) to = arr.length
      if (tabDropAfter.value) to += 1
      arr.splice(to, 0, item)
      openTabs.value = arr
      persistTabs()
    }
  }
  resetTabDrag()
}

function resetTabDrag() {
  tabDragPath.value = ''
  tabDropTarget.value = ''
  tabDropAfter.value = false
}

// 重命名后同步已打开的标签与本地缓存（未保存内容 / 历史 / 编辑位置），避免标签停留在旧路径
function migrateTabPath(oldPath, newPath) {
  const tab = openTabs.value.find((t) => t.path === oldPath)
  if (!tab) return
  const cached = getContentCache(oldPath)
  if (cached !== null) persistContentCache(newPath, cached)
  clearContentCache(oldPath)
  saveHistory(newPath, loadHistory(oldPath))
  clearHistory(oldPath)
  const vs = getViewState(oldPath)
  if (vs) {
    try {
      localStorage.setItem(viewStateKey(newPath), JSON.stringify(vs))
    } catch (e) {
      /* 忽略 */
    }
  }
  clearViewState(oldPath)
  tab.path = newPath
  if (lastActivePath === oldPath) lastActivePath = newPath
  if (dicForm.value.path.trim() === oldPath) {
    dicForm.value.path = newPath // 触发 watcher 重新加载（命中迁移后的缓存）
  } else {
    persistTabs()
  }
}

// 删除磁盘文件/文件夹后，关闭对应已打开标签并清理本地缓存 / 历史 / 编辑位置
function dropTabsUnder(target, isDir) {
  const prefix = isDir ? target.replace(/\/+$/, '') + '/' : ''
  const removed = openTabs.value
    .filter((t) => (isDir ? t.path === target || t.path.startsWith(prefix) : t.path === target))
    .map((t) => t.path)
  if (!removed.length) return
  const activeRemoved = removed.includes(dicForm.value.path.trim())
  openTabs.value = openTabs.value.filter((t) => !removed.includes(t.path))
  for (const p of removed) {
    clearContentCache(p)
    clearHistory(p)
    clearViewState(p)
  }
  if (removed.includes(lastActivePath)) lastActivePath = ''
  if (activeRemoved) {
    const next = openTabs.value[openTabs.value.length - 1]
    dicForm.value.path = next ? next.path : ''
  }
  if (activeRemoved || !dicForm.value.path.trim()) persistTabs()
}

// 读取当前文件内容并刷新诊断（编辑器版：缓存恢复 + 历史 + 编辑位置）
async function loadDicContent(path) {
  if (!path) {
    setEditorValue('')
    contentDirty.value = false
    resetDiagnostics()
    return
  }
  // 优先恢复本地缓存（未保存的编辑），避免丢失
  const cached = getContentCache(path)
  if (cached !== null) {
    setEditorValue(cached)
    restoreViewState(path)
    contentDirty.value = true
    initHistory(path, cached)
    // 当前文件若已有 AI 改动行标注，恢复高亮
    applyChangedHighlight()
    ElMessage({
      message: '已恢复上次未保存的编辑内容',
      type: 'info',
      duration: 0,
      showClose: true,
      action: h('span', { class: 'cache-reset-btn', onClick: () => handleReset(path) }, '重置'),
    })
    return
  }
  contentLoading.value = true
  try {
    const data = await apiPost({ type: 'dic_get_content', data: { path } })
    // 文件不存在：关闭该标签，避免停留在「已打开」的空编辑状态
    if (data && data.status === 'not_found') {
      clearContentCache(path)
      clearHistory(path)
      clearViewState(path)
      const idx = openTabs.value.findIndex((t) => t.path === path)
      if (idx >= 0) {
        const wasActive = dicForm.value.path.trim() === path
        openTabs.value.splice(idx, 1)
        if (wasActive) {
          const next = openTabs.value[Math.min(idx, openTabs.value.length - 1)]
          dicForm.value.path = next ? next.path : ''
        }
        // 关闭非激活标签不会触发 path watcher，需显式持久化；全部关闭也需持久化空列表
        if (!wasActive || !dicForm.value.path.trim()) {
          persistTabs()
        }
      }
      ElMessage.warning('词库文件不存在: ' + path)
      return
    }
    setEditorValue(data.content || '')
    restoreViewState(path)
    initHistory(path, dicContent.value)
    // 编译检测：打开词库文件时编译一次，高亮错误（红）/ 警告（黄）
    applyDiagnostics(data && data.warnings, null)
    // 当前文件若已有 AI 改动行标注，恢复高亮
    applyChangedHighlight()
  } catch (e) {
    console.warn('读取词库内容失败:', e)
    setEditorValue('')
    initHistory(path, '')
    resetDiagnostics()
  } finally {
    contentDirty.value = false
    contentLoading.value = false
  }
}

/* ================= 运行结果（网页词库 / 响应信息 / 输出展示方式） ================= */
// 运行结果是否为网页词库（.wn）渲染结果：由后端 webDic 标记，
// 决定输出正文按源码展示、并默认提供「预览」页签（见 isHtmlOutput）
const isWebDicResult = computed(() => !!(result.value && result.value.webDic))
// 网页词库运行的静态检查结论：执行块变量 / 模板键 / 执行块外语法。
// 只看源码/预览都看不出「语句没写进执行块」，把这些结论摆出来，用户不必逐行读 HTML 就能看出页面其实什么都没执行。
const webDicWarnings = computed(() => {
  const r = result.value
  return r && r.webDic && Array.isArray(r.warnings) ? r.warnings : []
})
// 渲染摘要（执行块数量 / 模板键）：健康运行不显示，出问题时才作为补充说明
const webDicNotice = computed(() => {
  const r = result.value
  if (!r || !r.webDic || !r.renderNote) return ''
  return (webDicWarnings.value.length || !r.scriptBlockCount) ? r.renderNote : ''
})
// 词库设置的响应信息：$设置头部 key value$ 与全局变量 输出头部 / 响应状态。
// 本地调试没有真实响应对象，由后端收集后随运行结果返回，普通词库（.n）与网页词库（.wn）走同一套字段。
const respHeaders = computed(() => {
  const r = result.value
  return r && Array.isArray(r.respHeaders) ? r.respHeaders : []
})
const respStatus = computed(() => {
  const r = result.value
  return r && r.respStatus ? String(r.respStatus) : '200'
})
// 响应头里的 Content-Type（头名大小写不敏感）
const respContentType = computed(() => {
  const hit = respHeaders.value.find((h) => String(h.key || '').toLowerCase() === 'content-type')
  return hit ? String(hit.value || '').toLowerCase() : ''
})
// 响应信息条只展示「有信息量」的头部：Content-Type 是 HTML 类（网页词库的默认类型）时不展示，
// 其余（Location / Cache-Control / 自定义头等）照常展示。
const visibleRespHeaders = computed(() =>
  respHeaders.value.filter((h) => {
    if (String(h.key || '').toLowerCase() !== 'content-type') return true
    const v = String(h.value || '').toLowerCase()
    return !(v.includes('html') || v.includes('xhtml'))
  })
)
// 响应信息条：状态码非 200、或存在值得看的头部时才显示（默认的 200 与 text/html 不占位）
const showRespBar = computed(() => visibleRespHeaders.value.length > 0 || respStatus.value !== '200')
// 输出是否为可渲染的网页：网页词库（.wn）默认整页 HTML；普通词库（.n）只有显式声明 HTML 类型才算；
// 声明了 JSON 的输出按 JSON 展示，不提供网页预览。
const isHtmlOutput = computed(() => {
  const ct = respContentType.value
  if (ct.includes('json')) return false
  if (ct.includes('html') || ct.includes('xhtml')) return true
  return !ct && isWebDicResult.value
})
// 输出正文的展示方式：
//   json     → 美化后的 JSON
//   source   → 源码（网页词库的整页 HTML、或普通词库显式声明 HTML 类型时）
//   segments → 原有文本分段展示（含图片，普通词库的默认方式）
// 渲染预览不占用正文，改为输出区独立的「预览」页签（见 showPreviewTab）。
const outputRenderMode = computed(() => {
  const ct = respContentType.value
  if (ct.includes('json')) return 'json'
  if (isWebDicResult.value) return 'source'
  return ct.includes('html') || ct.includes('xhtml') ? 'source' : 'segments'
})
// JSON 模式下的展示文本：能解析就美化，失败则原样展示（语法不完整时也让用户看到实际输出）
const respJsonText = computed(() => {
  const raw = String((result.value && result.value.output) || '')
  try {
    return JSON.stringify(JSON.parse(raw), null, 2)
  } catch (e) {
    return raw
  }
})
const showOutputFull = ref(false) // 放大查看输出弹窗

/* ================= 运行输出面板：高度可上下拖拽（记忆到 localStorage） ================= */
const OUTPUT_HEIGHT_KEY = 'nebula_dic_debug_output_height'
const OUTPUT_MIN_HEIGHT = 80 // 拖拽下限，保证至少能看到一行输出
// 默认高度沿用原 CSS 的 clamp(150px, 22vh, 260px)
function defaultOutputHeight() {
  return Math.min(Math.max(Math.round(window.innerHeight * 0.22), 150), 260)
}
function readOutputHeight() {
  try {
    const v = Number(localStorage.getItem(OUTPUT_HEIGHT_KEY))
    return v > 0 ? v : defaultOutputHeight()
  } catch (e) {
    return defaultOutputHeight()
  }
}
const outputHeight = ref(readOutputHeight())
const outputResizing = ref(false)
let outputResizeStartY = 0
let outputResizeStartH = 0
let outputResizeMaxH = 0
// 移动端高度由媒体查询自适应（height:auto），故不下发内联高度、也不显示拖拽条
const outputZoneStyle = computed(() => (isMobile.value ? null : { height: outputHeight.value + 'px' }))
// 拖拽上限：占满父容器但给编辑器留 80px，避免把编辑器完全挤没
function maxOutputHeight(zoneEl) {
  const parentH = zoneEl?.parentElement?.clientHeight || 0
  const limit = parentH ? parentH - 80 : Math.round(window.innerHeight * 0.8)
  return Math.max(OUTPUT_MIN_HEIGHT + 40, limit)
}
// 拖拽期间在拖拽条上做指针捕获，指针划出面板（如经过网页词库 iframe）时事件仍能回到拖拽条
function startOutputResize(e) {
  if (isMobile.value) return
  e.preventDefault()
  const el = e.currentTarget
  if (el && el.setPointerCapture) {
    try {
      el.setPointerCapture(e.pointerId)
    } catch (err) {
      /* 捕获失败不影响拖拽（事件仍会冒泡到 document） */
    }
  }
  outputResizing.value = true
  outputResizeStartY = e.clientY
  outputResizeStartH = outputHeight.value
  outputResizeMaxH = maxOutputHeight(el.closest('.output-zone'))
  document.body.style.userSelect = 'none'
}
function onOutputResizeMove(e) {
  if (!outputResizing.value) return
  // 向上拖拽（clientY 变小）为增高
  const next = outputResizeStartH + (outputResizeStartY - e.clientY)
  outputHeight.value = Math.min(Math.max(next, OUTPUT_MIN_HEIGHT), outputResizeMaxH)
}
function stopOutputResize() {
  if (!outputResizing.value) return
  outputResizing.value = false
  document.body.style.userSelect = ''
  try {
    localStorage.setItem(OUTPUT_HEIGHT_KEY, String(outputHeight.value))
  } catch (e) {
    console.warn('保存输出面板高度失败:', e)
  }
}

/* ================= 运行面板页签：问题 / 输出 / 预览 ================= */
// 面板顶部不再显示「文件路径 · 触发词 · 网页词库」信息条（路径与文件类型在标签栏、
// 表单区已可见），改为页签：诊断集中在「问题」，运行结果集中在「输出」，
// 整页渲染单独放「预览」（仅当本次输出是可渲染的网页时出现）
const outputTab = ref('output')
// 「预览」页签的可用性：本次输出是可渲染网页时才提供
const showPreviewTab = computed(() => !runError.value && !!result.value && isHtmlOutput.value)
// 输出变成不可预览（换了词库 / 运行了 JSON 结果）时，从「预览」退回「输出」，避免停在空白页签
watch(showPreviewTab, (v) => {
  if (!v && outputTab.value === 'preview') outputTab.value = 'output'
})
// 「问题」页签聚合的全部诊断：编译 / 运行诊断、运行报错行、网页词库检查结论、
// save_dic 保存后的编译检测、运行失败原因。同一行同一文本只保留一条，避免多来源重复。
const panelProblems = computed(() => {
  const out = []
  const push = (line, text, level) => {
    if (!text) return
    out.push({ line: Number(line) || 0, text: String(text), level: level === 'error' ? 'error' : 'warning' })
  }
  for (const w of activeDiagnostics.value) {
    if (w) push(w.line, w.text, w.level)
  }
  if (activeRuntimeErrorLine.value) push(activeRuntimeErrorLine.value, '运行错误发生在此行', 'error')
  for (const w of webDicWarnings.value) {
    if (w) push(w.line, w.text, w.level)
  }
  push(0, webDicNotice.value, 'warning')
  if (runError.value) push(0, runError.value, 'error')
  const seen = new Set()
  return out.filter((p) => {
    const k = p.line + '\u0000' + p.text
    if (seen.has(k)) return false
    seen.add(k)
    return true
  })
})
const panelErrorCount = computed(() => panelProblems.value.filter((p) => p.level === 'error').length)
// 有诊断就自动切到「问题」页签，避免诊断藏在页签后又被忽略；
// 诊断清空只在「当前停在问题页签」时退回「输出」，不打断用户自己选的页签（如「预览」）
watch(
  () => panelProblems.value.length,
  (n, o) => {
    if (n === 0) {
      if (outputTab.value === 'problems') outputTab.value = 'output'
    } else if (n > (o || 0)) {
      outputTab.value = 'problems'
    }
  }
)

/* ================= 变量面板（局部 / 全局 / 线程变量） ================= */
// 长字符串变量展开状态：节点 id -> true
const expandedVars = ref({})
// 类对象成员折叠状态：节点 id -> true（默认折叠，点击展开查看成员变量）
const collapsedClasses = ref({})
// 变量区域整个卡片折叠（仅手机端显示折叠功能，默认收起）
const varsCollapsed = ref(false)
// 线程变量列折叠（默认展开）
const threadVarsCollapsed = ref(false)
// 变量面板内容区 DOM（用于高度动画）
const varsBodyEl = ref(null)
// 「查看变量」弹窗显隐：本页 AI 面板常显，变量改为弹窗查看
const varsDialogVisible = ref(false)

// 展开/收起弹性动画：展开用 back 缓动（轻微过冲），收起用标准缓动
function toggleVarsPanel() {
  const el = varsBodyEl.value
  if (!el) return
  const opening = varsCollapsed.value
  // 清除可能遗留的过渡，避免抖动
  el.style.transition = 'none'
  el.style.overflow = 'hidden'
  if (opening) {
    // 展开：先置 0，双 rAF 后设置过渡与目标高度，确保浏览器触发动画
    el.style.height = '0px'
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        el.style.transition = 'height 0.45s cubic-bezier(0.34, 1.56, 0.64, 1)'
        el.style.height = el.scrollHeight + 'px'
        varsCollapsed.value = false
      })
    })
  } else {
    // 收起
    el.style.height = el.scrollHeight + 'px'
    void el.offsetHeight
    el.style.transition = 'height 0.3s cubic-bezier(0.4, 0, 0.2, 1)'
    el.style.height = '0px'
    varsCollapsed.value = true
  }
  const onEnd = () => {
    el.style.transition = 'none'
    el.style.overflow = ''
    // 展开动画结束后恢复为自适应高度，保证内容完整显示
    if (!varsCollapsed.value) el.style.height = 'auto'
    el.removeEventListener('transitionend', onEnd)
  }
  el.addEventListener('transitionend', onEnd, { once: true })
}

// 折叠/展开线程变量列
function toggleThreadVars() {
  threadVarsCollapsed.value = !threadVarsCollapsed.value
}

// 变量值超长折叠：超过 100 字符显示省略并支持展开/收起
const VAR_LIMIT = 100

// 生成变量的唯一标识（作用域 + 层级路径），用于折叠/展开状态
function varNodeId(scope, path) {
  return scope + ':' + path.join('.')
}

function isVarExpanded(id) {
  return !!expandedVars.value[id]
}

function toggleVar(id) {
  expandedVars.value[id] = !expandedVars.value[id]
}

function isVarLong(val) {
  const s = val && val.v
  return typeof s === 'string' && s.length > VAR_LIMIT
}

function displayVarVal(id, val) {
  const s = val && val.v !== undefined ? val.v : String(val)
  if (isVarExpanded(id) || !isVarLong(val)) return s
  return s.slice(0, VAR_LIMIT) + '…'
}

// 是否为可折叠的类对象（含成员变量）
function isClassVal(val) {
  return (
    val &&
    val.children &&
    typeof val.children === 'object' &&
    !Array.isArray(val.children) &&
    Object.keys(val.children).length > 0
  )
}

function isClassCollapsed(id) {
  return !!collapsedClasses.value[id]
}

function toggleClass(id) {
  if (collapsedClasses.value[id]) {
    delete collapsedClasses.value[id]
  } else {
    collapsedClasses.value[id] = true
  }
}

// 将某个作用域（局部/全局）的变量树展开为可见行，类对象成员按折叠状态展开
function collectVarRows(scope, vars) {
  const rows = []
  const walk = (key, val, depth, path) => {
    const id = varNodeId(scope, path)
    const hasChildren = isClassVal(val)
    const collapsed = hasChildren && isClassCollapsed(id)
    rows.push({ key, val, depth, id, hasChildren, collapsed })
    if (hasChildren && !collapsed) {
      for (const [ck, cv] of Object.entries(val.children)) {
        walk(ck, cv, depth + 1, [...path, ck])
      }
    }
  }
  for (const [key, val] of Object.entries(vars || {})) {
    walk(key, val, 0, [key])
  }
  return rows
}

// 局部/全局/线程变量可见行（类对象折叠后成员不再显示）
const varRowsP = computed(() => collectVarRows('P', result.value?.vars?.P))
const varRowsG = computed(() => collectVarRows('G', result.value?.vars?.G))
const varRowsGV = computed(() => collectVarRows('GV', result.value?.vars?.GV))

// 变量列配置：右侧内联展示
const varCols = computed(() => [
  { key: 'P', title: '局部变量', rows: varRowsP.value, empty: '暂无局部变量', collapsible: false },
  { key: 'G', title: '全局变量', rows: varRowsG.value, empty: '暂无全局变量', collapsible: false },
  { key: 'GV', title: '线程变量', rows: varRowsGV.value, empty: '暂无线程变量', collapsible: true },
])

/* ================= 全局变量标签（键名 + 键值输入） ================= */
const gKeyInput = ref('')
const gValueInput = ref('')
const gKeyInputEl = ref(null)

// 解析全局变量列表（每项 key=value，# 开头为注释）
function parseGInput(gVars) {
  const g = {}
  for (const item of gVars || []) {
    const t = String(item).trim()
    if (!t || t.startsWith('#')) continue
    const idx = t.indexOf('=')
    if (idx <= 0) continue
    // 值保持原样（可能包含换行），不做 trim
    g[t.slice(0, idx).trim()] = t.slice(idx + 1)
  }
  return g
}

// 全局变量标签展示：值中的换行显示为 ⏎，超长截断（完整内容见悬浮 title）
function displayGItem(item) {
  const eq = item.indexOf('=')
  const key = eq > 0 ? item.slice(0, eq) : item
  const val = eq > 0 ? item.slice(eq + 1) : ''
  const flat = val.replace(/\r?\n/g, '⏎')
  const shown = flat.length > 20 ? flat.slice(0, 20) + '…' : flat
  return key + '=' + shown
}

// 添加全局变量标签（键名 + 键值两个输入框）
function addGVar() {
  const key = gKeyInput.value.trim()
  // 值允许包含换行/空格，仅去掉末尾多余的空白
  const value = gValueInput.value.replace(/\s+$/, '')
  if (!key) {
    ElMessage.warning('键名不能为空')
    return
  }
  // 键名规范：仅中文、字母、数字、下划线
  if (!/^[一-龥A-Za-z0-9_]+$/.test(key)) {
    ElMessage.warning('键名只能包含中文、字母、数字和下划线')
    return
  }
  // __ 前缀保留给系统全局变量
  if (key.startsWith('__')) {
    ElMessage.warning('键名不能以 __ 开头（系统保留）')
    return
  }
  const item = key + '=' + value
  if (dicForm.value.g.includes(item)) {
    ElMessage.warning('该变量已存在')
    return
  }
  dicForm.value.g.push(item)
  gKeyInput.value = ''
  gValueInput.value = ''
}

// 删除全局变量标签
function removeGVar(idx) {
  dicForm.value.g.splice(idx, 1)
}

// 点击标签进入编辑：拆分回填到输入框并移除原标签，修改后点「添加」重新加入
function editGVar(idx) {
  const item = dicForm.value.g[idx]
  if (!item) return
  const eq = item.indexOf('=')
  gKeyInput.value = eq > 0 ? item.slice(0, eq) : item
  gValueInput.value = eq > 0 ? item.slice(eq + 1) : ''
  dicForm.value.g.splice(idx, 1)
  nextTick(() => gKeyInputEl.value?.focus())
}

/* ================= 删除操作人工确认（词库调试运行期间） ================= */
let offDeleteConfirmPush = null

// 后端在词库运行中请求删除文件 / 文件夹时推送确认请求，弹窗由用户放行或拒绝
async function handleDeleteConfirmPush(msg) {
  if (!msg || msg.type !== 'dic_delete_confirm') return
  const { id, action, target } = msg.data || {}
  if (!id) return
  let confirm = false
  try {
    await ElMessageBox.confirm(
      h('div', { class: 'dic-delete-confirm' }, [
        h('p', null, `词库运行中请求执行「${action}」操作，是否允许？`),
        h('p', { class: 'dic-delete-target' }, target),
      ]),
      '删除操作确认',
      {
        confirmButtonText: '允许删除',
        cancelButtonText: '拒绝',
        type: 'warning',
        distinguishCancelAndClose: true,
      }
    )
    confirm = true
  } catch (e) {
    confirm = false
  }
  wsSend({ type: 'dic_delete_confirm_result', data: { id, confirm } })
}

/* ================= 运行词库 ================= */
async function runDic(skipSave = false) {
  if (!dicForm.value.path.trim()) {
    ElMessage.warning('请先选择词库文件')
    return
  }
  running.value = true
  runError.value = ''
  runWarnings.value = []
  resetDiagnostics()
  try {
    // 实时生效：运行前自动保存当前编辑的词库内容（由保存运行触发时已保存过，跳过）
    if (!skipSave) {
      const saved = await apiPost({
        type: 'dic_save_content',
        data: { path: dicForm.value.path.trim(), content: dicContent.value },
      })
      contentDirty.value = false
      clearContentCache(dicForm.value.path.trim())
      // 保存自动格式化：后端可能已重排缩进，同步编辑器内容
      syncSavedFormat(saved && saved.content)
    }
    const runTimeoutSec = Number(dicForm.value.timeout) || 0
    // 运行时可能需要弹窗等待人工确认删除操作，请求超时在脚本超时基础上放宽，避免误判断线触发重试
    const reqTimeout = runTimeoutSec > 0 ? runTimeoutSec * 1000 + 300000 : 1800000
    // 网页词库（.wn）没有触发词概念，不传 trigger；后端按其脚本块依次执行并完成模板渲染
    const runData = {
      path: dicForm.value.path.trim(),
      g: parseGInput(dicForm.value.g),
      timeout: runTimeoutSec,
    }
    if (!isWebDic.value) runData.trigger = dicForm.value.trigger
    const data = await apiPost({
      type: 'dic_debug_run',
      data: runData,
    }, { timeout: reqTimeout })
    result.value = data
    // 不主动改页签：保持用户的查看位置（例如盯着「预览」反复调页面时，不被踢回「输出」）。
    // 只有当新结果不再提供「预览」页签时，才由 showPreviewTab 的 watch 兜底退回「输出」。
    // 网页词库没有编译诊断，但脚本块 / 模板检查会给出行级告警：
    // 一并高亮到编辑器，让「语句写在脚本块外」「模板键不存在」这类静默失效在源码上一眼可见
    if (data && data.webDic) {
      runWarnings.value = (data && data.warnings) ? data.warnings : []
      if (!data.path || data.path === dicForm.value.path.trim()) {
        applyDiagnostics(runWarnings.value, data && data.errorLine)
      }
      if (data.timedOut) ElMessage.warning('网页词库执行超时，已强制中断')
      return
    }
    // 编译问题（error 红 / warning 黄）+ 运行报错行：统一应用到编辑器高亮
    runWarnings.value = (data && data.warnings) ? data.warnings : []
    applyDiagnostics(runWarnings.value, data && data.errorLine)
    // 编译存在 error 级诊断：后端已拒绝运行，这里显示原因（错误行已由 applyDiagnostics 高亮）
    if (data && data.compileError) {
      runError.value = data.compileError
    }
    // 超时：提示用户词库执行被强行打断
    if (data && data.timedOut) {
      ElMessage.warning('词库执行超时，已强制中断')
    }
  } catch (e) {
    console.error('词库运行失败:', e)
    runError.value = e.message || '词库运行失败'
    runWarnings.value = []
    resetDiagnostics()
    result.value = null
  } finally {
    running.value = false
  }
}

/* ================= 输出图片复制 / 输出分段 ================= */
// 是否支持复制图片（需要 ClipboardItem 剪贴板图片 API，仅 Chromium 内核支持）
const canCopyImage = !!(navigator.clipboard && window.ClipboardItem)

// 从图片地址读取图片 Blob（支持 data URI / http(s) 地址）；失败返回 null
async function fetchImageBlob(src) {
  try {
    const resp = await fetch(src)
    if (!resp.ok) return null
    const blob = await resp.blob()
    if (blob.type && blob.type.startsWith('image/')) return blob
    return null
  } catch {
    return null
  }
}

// 兜底：把图片绘制到 canvas 再导出 PNG Blob（部分环境对 data URI 直接 fetch 不生效）
function canvasImageBlob(src) {
  return new Promise((resolve) => {
    const img = new Image()
    img.crossOrigin = 'anonymous'
    img.onload = () => {
      try {
        const canvas = document.createElement('canvas')
        canvas.width = img.naturalWidth
        canvas.height = img.naturalHeight
        const ctx = canvas.getContext('2d')
        if (!ctx) return resolve(null)
        ctx.drawImage(img, 0, 0)
        canvas.toBlob((b) => resolve(b), 'image/png')
      } catch {
        resolve(null)
      }
    }
    img.onerror = () => resolve(null)
    img.src = src
  })
}

// 把单张图片写入剪贴板（fetch Blob 优先，canvas 兜底）
async function writeImageToClipboard(src) {
  let blob = await fetchImageBlob(src)
  if (!blob) blob = await canvasImageBlob(src)
  if (!blob) throw new Error('无法读取图片数据')
  await navigator.clipboard.write([new ClipboardItem({ [blob.type]: blob })])
}

// 复制运行输出：文本分段模式下按分段拼接、图片位置用 [图片] 占位；
// HTML / JSON / 文本模式直接复制原始输出（否则 JSON 会被拆掉结构）
async function copyOutput() {
  const r = result.value
  if (!r) return
  const text = outputRenderMode.value === 'segments'
    ? outputSegments.value
      .map((s) => (s.type === 'img' ? '[图片]' : s.text))
      .join('')
    : String(r.output || '')
  try {
    if (!text) {
      ElMessage.warning('没有可复制的内容')
      return
    }
    await navigator.clipboard.writeText(text)
    ElMessage.success('已复制到剪贴板')
  } catch (e) {
    console.warn('复制失败:', e)
    ElMessage.error('复制失败: ' + (e.message || '未知错误'))
  }
}

// 复制输出中的单张图片到剪贴板
async function copyImage(src) {
  try {
    await writeImageToClipboard(src)
    ElMessage.success('图片已复制到剪贴板')
  } catch (e) {
    console.warn('复制图片失败:', e)
    ElMessage.error('复制图片失败: ' + (e.message || '未知错误'))
  }
}

// 触摸图片时显示右上角「复制图片」按钮（触摸别处自动隐藏；桌面端用 hover 显示）
function onImgTouchStart(e) {
  e.stopPropagation()
  e.currentTarget.classList.add('img-btn-show')
}
function onDocTouchStart(e) {
  document.querySelectorAll('.output-img-wrap.img-btn-show').forEach((wrap) => {
    if (!wrap.contains(e.target)) wrap.classList.remove('img-btn-show')
  })
}

// 解析输出文本中的图片标记为分段（旧后端无 segments 时的兜底）：±img= / <img src> / ![alt](url)
const OUTPUT_IMG_RE = /±img=([^±]+)±|<img[^>]*\bsrc=["']([^"']+)["'][^>]*>|!\[[^\]]*\]\(([^)\s]+)\)/g

function parseOutputSegments(text) {
  if (!text) return []
  const segs = []
  let last = 0
  let m
  OUTPUT_IMG_RE.lastIndex = 0
  while ((m = OUTPUT_IMG_RE.exec(text))) {
    if (m.index > last) segs.push({ type: 'text', text: text.slice(last, m.index) })
    const src = m[1] || m[2] || m[3] || ''
    segs.push({ type: 'img', src })
    last = m.index + m[0].length
  }
  if (last < text.length) segs.push({ type: 'text', text: text.slice(last) })
  if (!segs.length) segs.push({ type: 'text', text })
  return segs
}

// 运行输出分段（支持图片显示）：优先使用后端解析结果
const outputSegments = computed(() => {
  const r = result.value
  if (!r) return []
  if (Array.isArray(r.segments)) return r.segments
  return parseOutputSegments(String(r.output || ''))
})

/* ================= 标签页切换补充（标签栏 / 激活标签 / 滚动可见） ================= */
// 标签栏滚动容器：切换/打开标签时用于把激活标签滚动到可视区域
const dicTabsEl = ref(null)

function activeTab() {
  const p = dicForm.value.path.trim()
  return openTabs.value.find((t) => t.path === p) || null
}

// 标签显示名：路径最后一段
function tabLabel(path) {
  const idx = path.lastIndexOf('/')
  return idx >= 0 ? path.slice(idx + 1) : path
}

function switchTab(path) {
  if (dicForm.value.path !== path) dicForm.value.path = path
}

// 把激活标签横向滚动到可视区域：标签过多溢出时，保证当前标签始终可见
function scrollActiveTabIntoView() {
  nextTick(() => {
    const container = dicTabsEl.value
    if (!container) return
    const active = container.querySelector('.dic-tab.active')
    if (!active) return
    const c = container.getBoundingClientRect()
    const a = active.getBoundingClientRect()
    const margin = 8
    // 激活标签位于左侧可视区外，向左滚动；位于右侧（或被吸顶「打开」按钮遮挡）则向右滚动
    if (a.left < c.left) {
      container.scrollBy({ left: a.left - c.left - margin, behavior: 'smooth' })
    } else if (a.right > c.right) {
      container.scrollBy({ left: a.right - c.right + margin, behavior: 'smooth' })
    }
  })
}

// 打开词库弹窗：默认进入 private 目录开始浏览
function openFileDialog() {
  openFileVisible.value = true
  loadDicDir('private')
}

// 关闭弹窗时清空浏览状态
function onOpenFileClosed() {
  dicBrowseItems.value = []
}

// 同步当前激活标签的修改标记
watch(contentDirty, (v) => {
  const tab = activeTab()
  if (tab) tab.dirty = v
})

/* ================= 词库文件管理（新建 / 重命名 / 删除） ================= */
// 拼接当前浏览目录下的相对路径（浏览根为空表示应用目录根）
function joinBrowsePath(name) {
  const dir = (dicBrowseDir.value || '').trim().replace(/^\/+|\/+$/g, '')
  return dir ? dir + '/' + name : name
}

// 新建词库文件（未写后缀时自动补 .n；明确写 .wn 则创建网页词库），创建后直接打开为标签
const dicCreateVisible = ref(false)
const dicCreateName = ref('')
const dicCreateSaving = ref(false)

function openDicCreate() {
  dicCreateName.value = ''
  dicCreateVisible.value = true
}

async function saveDicCreate() {
  let name = dicCreateName.value.trim()
  if (!name) {
    ElMessage.error('请输入词库文件名')
    return
  }
  if (name.includes('/') || name.includes('\\')) {
    ElMessage.error('文件名不能包含路径分隔符')
    return
  }
  // 词库后缀：未填写时自动补齐 .n；已明确写 .n / .wn 则保持原样
  if (!/\.(n|wn)$/i.test(name)) name += '.n'
  const path = joinBrowsePath(name)
  dicCreateSaving.value = true
  try {
    await apiPost({ type: 'file_create', data: { path, content: '' } })
    ElMessage.success('词库已创建')
    dicCreateVisible.value = false
    await loadDicDir(dicBrowseDir.value)
    openTab(path)
    openFileVisible.value = false
  } catch (e) {
    console.error('创建词库失败:', e)
    ElMessage.error('创建词库失败: ' + (e.message || '未知错误'))
  } finally {
    dicCreateSaving.value = false
  }
}

// 新建文件夹
const dicMkdirVisible = ref(false)
const dicMkdirName = ref('')
const dicMkdirSaving = ref(false)

function openDicMkdir() {
  dicMkdirName.value = ''
  dicMkdirVisible.value = true
}

async function saveDicMkdir() {
  const name = dicMkdirName.value.trim()
  if (!name) {
    ElMessage.error('请输入文件夹名')
    return
  }
  if (name.includes('/') || name.includes('\\')) {
    ElMessage.error('文件夹名不能包含路径分隔符')
    return
  }
  const path = joinBrowsePath(name)
  dicMkdirSaving.value = true
  try {
    await apiPost({ type: 'file_mkdir', data: { path } })
    ElMessage.success('文件夹已创建')
    dicMkdirVisible.value = false
    await loadDicDir(dicBrowseDir.value)
  } catch (e) {
    console.error('创建文件夹失败:', e)
    ElMessage.error('创建文件夹失败: ' + (e.message || '未知错误'))
  } finally {
    dicMkdirSaving.value = false
  }
}

// 重命名词库文件 / 文件夹
async function renameDicEntry(item) {
  let value
  try {
    ;({ value } = await ElMessageBox.prompt('请输入新的名称', '重命名', {
      confirmButtonText: '确定',
      cancelButtonText: '取消',
      inputValue: item.name,
      inputValidator: (v) => {
        const t = (v || '').trim()
        if (!t) return '名称不能为空'
        if (t === '.' || t === '..' || t.includes('/') || t.includes('\\')) return '名称不能包含路径分隔符'
        return true
      },
    }))
  } catch (e) {
    return // 取消或关闭
  }
  const newName = value.trim()
  if (!newName || newName === item.name) return
  try {
    await apiPost({ type: 'file_rename', data: { path: item.path, newName } })
    ElMessage.success('重命名成功')
    if (!item.dir) migrateTabPath(item.path, joinBrowsePath(newName))
    await loadDicDir(dicBrowseDir.value)
  } catch (e) {
    console.error('重命名失败:', e)
    ElMessage.error('重命名失败: ' + (e.message || '未知错误'))
  }
}

// 删除词库文件 / 文件夹（二次确认）
async function deleteDicEntry(item) {
  const label = item.dir ? '文件夹' : '词库'
  const tip = item.dir ? '其内部所有词库都会被删除，' : ''
  try {
    await ElMessageBox.confirm(`确定删除${label}「${item.name}」吗？${tip}此操作不可恢复`, `删除${label}`, {
      confirmButtonText: '删除',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  try {
    await apiPost({ type: 'file_delete', data: { path: item.path } })
    ElMessage.success('已删除')
    dropTabsUnder(item.path, item.dir)
    await loadDicDir(dicBrowseDir.value)
  } catch (e) {
    console.error('删除失败:', e)
    ElMessage.error('删除失败: ' + (e.message || '未知错误'))
  }
}

const md = new MarkdownIt({ html: false, linkify: true, breaks: true })

// 围栏代码块渲染：语言标签 + 行号栏 + 复制按钮。
// 复制按钮放在 v-html 内容里无法绑定 Vue 事件，改由消息列表做点击代理（见 onAIMarkdownClick）。
md.renderer.rules.fence = (tokens, idx) => {
  const token = tokens[idx]
  const lang = (token.info || '').trim().split(/\s+/)[0] || 'text'
  const code = token.content.replace(/\n$/, '')
  const lineCount = code ? code.split('\n').length : 1
  let gutter = ''
  for (let i = 1; i <= lineCount; i++) gutter += `<span>${i}</span>`
  return (
    '<div class="ai-code-block">' +
    '<div class="ai-code-head">' +
    `<span class="ai-code-lang">${md.utils.escapeHtml(lang)}</span>` +
    '<button type="button" class="ai-code-copy">复制</button>' +
    '</div>' +
    '<div class="ai-code-body">' +
    `<div class="ai-code-gutter">${gutter}</div>` +
    `<pre class="ai-code-pre"><code>${md.utils.escapeHtml(code)}</code></pre>` +
    '</div>' +
    '</div>'
  )
}

function renderAIMarkdown(content) {
  try {
    return md.render(String(content ?? ''))
  } catch {
    return String(content ?? '')
  }
}

// 点击 AI 消息内「复制」按钮：从同代码块取出纯代码写入剪贴板（事件代理，兼容流式重渲染）
async function onAIMarkdownClick(e) {
  const btn = e.target.closest?.('.ai-code-copy')
  if (!btn) return
  const code = btn.closest('.ai-code-block')?.querySelector('.ai-code-pre code')?.textContent || ''
  if (!code) return
  try {
    await navigator.clipboard.writeText(code)
    btn.textContent = '已复制'
    btn.classList.add('is-copied')
    setTimeout(() => {
      btn.textContent = '复制'
      btn.classList.remove('is-copied')
    }, 1500)
  } catch (err) {
    console.warn('复制代码失败:', err)
    ElMessage.error('复制失败: ' + (err.message || '未知错误'))
  }
}
// AI 通过 run_dic（.n）/ run_web_dic（.wn）工具运行词库：把执行结果接入「运行结果」面板，与手动运行保持一致
function applyAIRunResult(data) {
  const d = data || {}
  if (!d.path && !d.output && !d.compileError && !(d.segments && d.segments.length)) return
  result.value = { ...d, vars: d.vars || { P: {}, G: {}, GV: {} } }
  // 与手动运行一致：不主动改页签，保持用户当前查看位置
  // 网页词库（.wn）：没有编译诊断，但脚本块 / 模板检查的告警同样要显示出来，
  // 否则「AI 说渲染正常、页面其实什么都没执行」时面板上看不到任何异常信号
  if (d.webDic) {
    runWarnings.value = d.warnings || []
    runError.value = ''
    resetDiagnostics()
    if (!d.path || d.path === dicForm.value.path.trim()) {
      applyDiagnostics(runWarnings.value, d.errorLine)
    }
    if (d.timedOut) ElMessage.warning('AI 运行网页词库超时，已强制中断')
    return
  }
  runWarnings.value = d.warnings || []
  runError.value = d.compileError || ''
  // 仅当运行的就是当前编辑器打开的词库时，才把编译诊断高亮应用到编辑器，避免串到别的文件
  if (!d.path || d.path === dicForm.value.path.trim()) {
    resetDiagnostics()
    applyDiagnostics(runWarnings.value, d.errorLine)
  }
  if (d.timedOut) ElMessage.warning('AI 运行词库超时，已强制中断')
}

/* ================= AI 助手（对接服务端配置的 DeepSeek 等 OpenAI 兼容接口） ================= */
// 对话记录：{ role: 'user' | 'assistant', content: string, code?: string, error?: boolean }
const aiLoading = ref(false)
const aiInput = ref('')
// 待发送的图片（来自 + 菜单上传 / 粘贴 / 拖拽）：元素为后端落盘后的相对路径
const aiInputImages = ref([])
// 正在上传的图片数量：用于输入框内的加载占位
const aiImageUploading = ref(0)
// 正有图片拖到输入卡片上：显示高亮提示
const aiComposerDragging = ref(false)
// 图片路径 → data URI 缓存：输入框缩略图与历史消息回显共用，避免重复读取
const aiImageURLs = ref({})
// 正在读取中的图片路径（非响应式）：防止同一张图并发重复请求
const aiImageLoading = {}
const aiMessages = ref([])
const aiListEl = ref(null)

// ---- Codex 式流式渲染：思考链与正文由 WS 推送逐字增量渲染 ----
const aiStreamSeq = ref(0) // 流式请求序号，用于生成唯一 streamId
const aiStreamId = ref('') // 进行中的流 id，用于匹配推送
const aiStreamPhase = ref('') // 当前阶段文案（思考中 / 生成中）
const aiStreamElapsed = ref(0) // 本轮已耗时（秒）
let aiStreamStartAt = 0 // 本轮开始时间戳
let aiStreamTimer = null // 耗时计时器
let offAIStreamPush = null // 流式推送取消订阅
const aiStreamSessionId = ref('') // 流式所属任务 id：把「思考中」等状态限定在该任务内
let aiStreamMsgs = null // 流式所属任务的消息数组：切走后仍持续写入，切回可恢复
const aiStopping = ref(false) // 已发出终止请求，等待后端收尾：此期间按钮显示加载并禁用
// 后端自行发起的流 id（后台自动继续）：前端没有对应的本地请求，需在收尾时自行结束忙碌态
let aiAdoptedStreamId = ''

// ---- 工具调用审批（盾牌权限）：等待用户批示的内联卡片 ----
const aiApprovals = ref([])
let offAIToolApprovalPush = null // 审批请求推送取消订阅
let offAIFileChangedPush = null // AI 磁盘文件变更推送取消订阅
let offAIFileDiffPush = null // AI 改动行（逐行标注）推送取消订阅
// ---- 当前任务待确认的改动文件（可逐个 / 全部确认保存或驳回） ----
const aiChangedFiles = ref([]) // 当前任务待确认的改动文件列表（后端返回，按最近改动倒序）
const aiChangedOpen = ref(true) // 改动文件列表是否展开

// 耗时格式化：不足一分钟显示秒，超过则显示 m s
function formatAIDuration(ms) {
  const s = Math.max(0, Math.round((ms || 0) / 1000))
  if (s < 60) return s + 's'
  return Math.floor(s / 60) + 'm' + (s % 60) + 's'
}

// 消息时间记录：今天只显示时分秒，跨天补上日期
function formatAIMsgTime(ts) {
  const n = Number(ts) || 0
  if (n <= 0) return ''
  const d = new Date(n * 1000)
  const two = (v) => String(v).padStart(2, '0')
  const hms = two(d.getHours()) + ':' + two(d.getMinutes()) + ':' + two(d.getSeconds())
  const now = new Date()
  const sameDay =
    d.getFullYear() === now.getFullYear() && d.getMonth() === now.getMonth() && d.getDate() === now.getDate()
  return sameDay ? hms : two(d.getMonth() + 1) + '-' + two(d.getDate()) + ' ' + hms
}

// 把后端消息的持久化耗时字段映射为界面使用的本地字段，保证刷新/切回任务后耗时仍能展示
function normalizeAIMsg(m) {
  if (!m || typeof m !== 'object') return m
  m.elapsedMs = m.elapsedMs || m.duration_ms || 0
  m.reasoningMs = m.reasoningMs || m.reasoning_ms || 0
  // 持久化的思考内容按「连续空行」还原成多块（后端 appendReasoning 的块边界随文本一起存下来）
  if (m.reasoning && !Array.isArray(m.reasoningBlocks)) m.reasoningBlocks = aiSplitReasoning(m.reasoning)
  // 图片消息：仅存了落盘路径，按需读取为 data URI 后回显
  m.images = Array.isArray(m.images) ? m.images : []
  for (const p of m.images) loadAIImage(p)
  return m
}

// 思维链折叠标题：取首个非空行作为摘要，去除 Markdown 标记并截断
function aiReasoningSummary(text) {
  const first = String(text || '').split('\n').find((l) => l.trim()) || ''
  const clean = first.replace(/[*`#>]/g, '').trim()
  if (!clean) return '思考过程'
  return clean.length > 40 ? clean.slice(0, 40) + '…' : clean
}

// 思考内容分块：与后端 appendReasoning 的约定一致，以「连续空行」为块边界，
// 每轮思考、每次工具调用各成一块；思考文字直接平铺，工具调用块折叠查看
function aiSplitReasoning(text) {
  return String(text || '')
    .split(/\n{2,}/)
    .map((t) => t.trim())
    .filter((t) => t)
    .map((t) => ({ text: t, open: false }))
}

// 按流式增量维护思考块：尾部未定型的块继续追加，命中空行边界后自动开新块，
// 避免多轮思考与工具调用过程被粘成一整块
function aiAppendReasoning(msg, text) {
  if (!Array.isArray(msg.reasoningBlocks)) msg.reasoningBlocks = aiSplitReasoning(msg.reasoning)
  const blocks = msg.reasoningBlocks
  if (!blocks.length) blocks.push({ text: '', open: false })
  const last = blocks[blocks.length - 1]
  const parts = (String(last.text) + text).split(/\n{2,}/)
  last.text = parts[0]
  for (let i = 1; i < parts.length; i++) blocks.push({ text: parts[i], open: false })
}

// 用完整思考文本重设分块：收尾 / 刷新恢复时以最终内容为准，块边界不丢
function aiSetReasoning(msg, text) {
  msg.reasoning = String(text || '')
  msg.reasoningBlocks = aiSplitReasoning(msg.reasoning)
  if (msg.reasoningOpen === undefined) msg.reasoningOpen = true
}

// 收起全部思考块：收尾 / 终止 / 出错后恢复默认折叠
function aiCollapseReasoning(msg) {
  if (Array.isArray(msg.reasoningBlocks)) msg.reasoningBlocks.forEach((b) => (b.open = false))
}

// 工具调用块识别：后端把每次工具调用推送成以「▸ 调用工具」开头的独立块（标题 + 结果摘要），
// 这类块可折叠；其余为模型的思考文字，直接平铺显示不折叠
function aiIsToolBlock(text) {
  return /^▸\s*调用工具/.test(String(text || '').trim())
}

// 工具调用块数量：用于总头标题说明本次用了多少次工具
function aiToolBlockCount(msg) {
  return (msg.reasoningBlocks || []).filter((b) => aiIsToolBlock(b.text)).length
}

// 思考区是否展开：总头箭头方向与内容显隐据此判断；未设置时视为展开（思考文字默认平铺可见）
function aiReasoningOpen(msg) {
  return msg.reasoningOpen !== false
}

// 总头点击：一次折叠 / 展开整个思考区（平铺的思考文字与全部工具调用块一起收起）
function aiToggleReasoning(msg) {
  msg.reasoningOpen = !aiReasoningOpen(msg)
}

// 总头标题：有工具调用时说明次数，纯思考时只作提示
function aiReasoningGroupTitle(msg) {
  const n = aiToolBlockCount(msg)
  return n ? '使用工具 ' + n + ' 次' : '思考过程'
}

// 计时起点可传入：断线重连 / 刷新后恢复生成时沿用原起点，避免计时从 0 重新计（看起来像「丢失」）
function startAIStreamTimer(startAt) {
  aiStreamStartAt = Number(startAt) || Date.now()
  aiStreamElapsed.value = Math.max(0, Math.round((Date.now() - aiStreamStartAt) / 1000))
  if (aiStreamTimer) clearInterval(aiStreamTimer)
  aiStreamTimer = setInterval(() => {
    aiStreamElapsed.value = Math.round((Date.now() - aiStreamStartAt) / 1000)
  }, 1000)
}

function stopAIStreamTimer() {
  if (aiStreamTimer) {
    clearInterval(aiStreamTimer)
    aiStreamTimer = null
  }
  stopAIRetryTimer()
}

// ---- 排队等待 / 上游限流退避倒计时 ----
// 状态条文案是全局单例，且后端只在等待开始时下发一次：若只写 aiStreamPhase，
// 切到其它任务再切回来就再也看不到「排队等待中」了。故等待状态按任务留存，
// 切回该任务时按剩余秒数还原文案与倒计时。
let aiRetryTimer = null // 倒计时句柄
let aiWaitState = null // { sessionId, kind: 'wait' | 'retry', reason, attempt, untilMs }

function stopAIRetryTimer() {
  if (aiRetryTimer) {
    clearInterval(aiRetryTimer)
    aiRetryTimer = null
  }
}

function clearAIWaitState() {
  stopAIRetryTimer()
  aiWaitState = null
}

// 倒计时归零后文案仍保留（「排队等待中…」/「正在第 N 次重试…」），
// 直到本轮真正产出内容、收尾或终止时才由 clearAIWaitState 清掉
function aiWaitPhaseText() {
  if (!aiWaitState) return ''
  const left = Math.max(0, Math.ceil((aiWaitState.untilMs - Date.now()) / 1000))
  if (aiWaitState.kind === 'retry') {
    return left > 0
      ? `${aiWaitState.reason}，正在第 ${aiWaitState.attempt} 次重试（${left} 秒后重发）…`
      : `${aiWaitState.reason}，正在第 ${aiWaitState.attempt} 次重试…`
  }
  return left > 0 ? `${aiWaitState.reason}，${left} 秒后发送…` : `${aiWaitState.reason}，排队等待中…`
}

// 等待文案只在「等待所属任务」被查看时写入状态条：切在别的任务上时状态条本就隐藏，
// 照写反而会把那个任务自己的阶段文案冲掉
function applyAIWaitPhase() {
  if (aiWaitState && aiWaitState.sessionId === aiSessionId.value) {
    aiStreamPhase.value = aiWaitPhaseText()
  }
}

// 后端只下发等待原因与秒数，这里逐秒递减渲染，状态条上的数字才会实时跳动
function startAIWaitCountdown(data, kind) {
  const seconds = Math.max(0, Math.round(Number(data && data.seconds) || 0))
  stopAIRetryTimer()
  aiWaitState = {
    // 归属取流式槽位的所属任务：等待期间用户可能已切到别的任务
    sessionId: aiStreamSessionId.value || aiSessionId.value,
    kind,
    reason: String((data && data.reason) || (kind === 'retry' ? '上游繁忙' : '模型频率限制')),
    attempt: Math.max(1, Number(data && data.attempt) || 1),
    untilMs: Date.now() + seconds * 1000,
  }
  applyAIWaitPhase()
  if (seconds <= 0) return
  aiRetryTimer = setInterval(() => {
    if (!aiWaitState) {
      stopAIRetryTimer()
      return
    }
    applyAIWaitPhase()
    if (Date.now() >= aiWaitState.untilMs) stopAIRetryTimer()
  }, 1000)
}
// 找到当前流对应的 assistant 占位消息（在流式所属任务的消息数组里查找，避免串到其它任务）
function findAIStreamMsg(id) {
  const list = aiStreamMsgs || aiMessages.value
  return list.find((m) => m.streamId && m.streamId === id)
}

// 生成结束：统一清理忙碌态（任务内的加载标记与流式消息引用）
function finishAIBusy() {
  aiLoading.value = false
  aiStopping.value = false
  aiStreamSessionId.value = ''
  aiStreamMsgs = null
}

// 当前任务是否正在生成：流式状态是全局的，须按所属任务门控，避免「思考中」串到其它任务
const aiBusyInCurrentSession = computed(
  () => aiLoading.value && aiStreamSessionId.value === aiSessionId.value
)

// 正在执行中的任务 id：供任务列表打「执行中」标记（流式全局唯一，取所属任务）
const aiBusySessionId = computed(() =>
  aiLoading.value && aiStreamSessionId.value ? aiStreamSessionId.value : ''
)

// 生成发生在「别的任务」：当前任务的按钮必须退回「发送」态（不再显示「终止」），
// 但仍可正常发送——发送后当前任务的流会接管全局流式槽位，原先那个任务的结果由后端
// 落盘，切回该任务时按快照 / 草稿轮询恢复
const aiBusyOtherSession = computed(() => aiLoading.value && !aiBusyInCurrentSession.value)

// 正在生成 / 正在终止的是否就是当前任务：终止态同样只跟着所属任务走
const aiStoppingInCurrentSession = computed(() => aiStopping.value && aiBusyInCurrentSession.value)

// 正在生成的任务名：用于在其它任务里说明「谁在跑」，引导切回该任务终止
const aiBusySessionTitle = computed(() => {
  const s = aiSessions.value.find((x) => x.id === aiBusySessionId.value)
  return (s && s.title) || '其它任务'
})

// 终止当前生成：通知后端取消对应的上游请求（含工具调用与审批等待），
// 已产生的思考与正文由后端收尾保留；本地立即标记占位消息为已终止，
// 最终界面随后端响应返回的会话快照刷新（见 applyAIChatResult）。
async function cancelAIGeneration() {
  if (aiStopping.value) return
  // 流式槽位可能已被其它任务的流接管（当前任务是恢复轮询态）：此时不能按 stream_id 取消，
  // 否则会掐掉别的任务的生成，退回按任务取消
  const streamId = aiStreamSessionId.value === aiSessionId.value ? aiStreamId.value : ''
  // 流式状态全局唯一：优先用其所属任务，尚未登记归属时退回当前任务，交由后端按 session 兜底取消
  const sessionId = aiStreamSessionId.value || aiSessionId.value
  if (!streamId && !sessionId) return
  aiStopping.value = true
  clearAIWaitState()
  aiStreamPhase.value = '正在终止…'
  const msg = streamId ? findAIStreamMsg(streamId) : null
  if (msg) {
    msg.streaming = false
    msg.reasoningStreaming = false
    aiCollapseReasoning(msg)
    if (!msg.content) msg.content = '（已终止生成）'
  }
  try {
    await apiPost(
      { type: 'cancel_ai_chat', data: { stream_id: streamId, session_id: sessionId } },
      { noRetry: true }
    )
  } catch (e) {
    console.warn('终止生成失败:', e)
  }
  // 后端对「终止」不推送收尾事件（已按终止态就地收尾）：本页发起的流由响应兜底复位，
  // 后台接管的流没有本地请求兜底，须在此复位忙碌态
  finishAIAdoptedStream(streamId)
}

// 收尾：以 ai_stream_end 的最终内容为准，记录思考与整体耗时
function finishAIStreamMsg(msg, data) {
  if (data && typeof data.content === 'string') msg.content = data.content
  // 收尾时以后端返回的完整思考文本重设分块，保证块边界与最终内容一致
  if (data && typeof data.reasoning === 'string' && data.reasoning) aiSetReasoning(msg, data.reasoning)
  else aiCollapseReasoning(msg)
  if (data && data.code) msg.code = data.code
  if (msg.reasoning && msg.reasoningAt) {
    msg.reasoningMs = (msg.reasoningEndAt || Date.now()) - msg.reasoningAt
  }
  msg.elapsedMs = Date.now() - aiStreamStartAt
  msg.streaming = false
  msg.reasoningStreaming = false
  stopAIStreamTimer()
  clearAIWaitState()
  aiStreamPhase.value = ''
  scrollAIToBottom()
}

// ---- 刷新后恢复「生成中」：后端仍在生成，轮询任务详情把草稿增量接回视图 ----
let aiResumeTimer = null // 轮询句柄
let aiResumeSessionId = '' // 正在恢复生成的任务 id

function stopAIResumeWatch() {
  if (aiResumeTimer) {
    clearInterval(aiResumeTimer)
    aiResumeTimer = null
  }
  if (aiResumeSessionId) {
    aiResumeSessionId = ''
    aiStreamPhase.value = ''
    stopAIStreamTimer()
    clearAIWaitState()
    finishAIBusy()
  }
}

// 拉取任务详情：后端返回的末尾消息仍带 draft 标记说明还在生成，继续轮询，收尾后结束
async function pollAISessionDraft() {
  const id = aiResumeSessionId
  if (!id) return
  let data = null
  try {
    data = await apiPost({ type: 'get_ai_session', data: { id } }, { noRetry: true })
  } catch (e) {
    return // 网络抖动：忽略，下一轮再试
  }
  if (aiResumeSessionId !== id || aiSessionId.value !== id) return
  if (!data || data.status !== 'ok' || !data.session) return
  const remote = (data.session.messages || []).map(normalizeAIMsg)
  const remoteLast = remote[remote.length - 1]
  const stillDraft = !!(remoteLast && remoteLast.role === 'assistant' && remoteLast.draft)
  if (!stillDraft) {
    // 已收尾：用后端快照刷新，结束恢复
    aiSession.value = data.session
    aiSessionUsage.value = data.usage || null
    aiMessages.value = remote
    stopAIResumeWatch()
    refreshAISessions()
    scrollAIToBottom()
    return
  }
  const localLast = aiMessages.value[aiMessages.value.length - 1]
  if (localLast && localLast.role === 'assistant' && aiMessages.value.length === remote.length) {
    // 就地更新，避免整列表重建导致滚动位置与交互状态抖动
    localLast.content = remoteLast.content
    // 草稿思考按空行重新分块；文本未变化时保持现状，不打断用户已展开的块
    if (remoteLast.reasoning !== localLast.reasoning) aiSetReasoning(localLast, remoteLast.reasoning)
    localLast.streaming = true
    localLast.reasoningStreaming = true
  } else {
    remoteLast.streaming = true
    remoteLast.reasoningStreaming = true
    // 恢复生成中的思考内容，块边界与折叠状态按默认处理
    if (remoteLast.reasoning) aiSetReasoning(remoteLast, remoteLast.reasoning)
    aiSession.value = data.session
    aiMessages.value = remote
  }
  // 草稿仍在生成：按是否已产出正文切换阶段，重连后「思考中」状态不丢
  if (remoteLast.content) {
    // 已有正文说明早已越过排队等待：清掉残留的等待状态，避免状态条停在「排队等待中」
    if (aiWaitState && aiWaitState.sessionId === id) clearAIWaitState()
    aiStreamPhase.value = '生成中'
  } else {
    aiStreamPhase.value = '思考中'
    // 仍在排队等待（模型并发 / 频率限制）时等待文案优先，否则每轮轮询都会把它冲掉
    applyAIWaitPhase()
  }
  scrollAIToBottom()
}

function startAIResumeWatch(id, startAtMs) {
  if (!id) return
  aiResumeSessionId = id
  aiLoading.value = true
  aiStreamSessionId.value = id
  aiStreamPhase.value = '生成中'
  // 该任务仍在排队等待（模型并发已满等）时，等待倒计时文案优先于「生成中」
  applyAIWaitPhase()
  startAIStreamTimer(startAtMs)
  if (aiResumeTimer) clearInterval(aiResumeTimer)
  aiResumeTimer = setInterval(pollAISessionDraft, 1500)
}

// 打开任务后判断是否需要恢复：末尾仍是未收尾的草稿消息，说明后端还在生成
function maybeResumeAIGeneration() {
  // 本页发起的流仍在跑（切走再切回时占位消息与流式槽位都还在）：保持实时增量渲染，
  // 只把该任务的排队等待文案接回来
  if (aiLoading.value && aiStreamSessionId.value === aiSessionId.value) {
    applyAIWaitPhase()
    return
  }
  const last = aiMessages.value[aiMessages.value.length - 1]
  if (!last || last.role !== 'assistant' || !last.draft) {
    // 该任务已不在生成：清掉可能残留的排队等待状态（流式槽位若已被其它任务的流接管，
    // 上一轮的收尾事件不会再走到这里，状态会一直留着）
    if (aiWaitState && aiWaitState.sessionId === aiSessionId.value) clearAIWaitState()
    return
  }
  last.streaming = true
  last.reasoningStreaming = true
  // 恢复生成中的思考内容，块边界按空行还原
  if (last.reasoning) aiSetReasoning(last, last.reasoning)
  // 刷新页面后本地计时起点已丢失：以后端草稿消息的创建时间为起点，计时接着走
  startAIResumeWatch(aiSessionId.value, last.time ? last.time * 1000 : 0)
  // 尚未产出正文说明仍处于思考阶段，恢复到「思考中」而非直接显示「生成中」
  aiStreamPhase.value = last.content ? '生成中' : '思考中'
  applyAIWaitPhase()
  scrollAIToBottom()
}

// 接管后端自行发起的流（后台自动继续）：该流在前端没有对应的本地请求，
// 这里补上「思考中」状态与占位消息，后续增量按 streamId 落到该消息上，
// 与页面自己发起的请求表现一致（「终止」按钮、耗时计时同样可用）
function adoptAIStream(streamId) {
  // 恢复轮询与新流二选一：轮询返回的草稿是这一轮已持久化的内容，改为实时增量渲染后不再需要它
  if (aiResumeTimer) {
    clearInterval(aiResumeTimer)
    aiResumeTimer = null
  }
  aiResumeSessionId = ''
  aiAdoptedStreamId = streamId
  aiStreamId.value = streamId
  aiStreamSessionId.value = aiSessionId.value
  // 新的一轮已开始，上一轮的排队等待状态随即失效
  clearAIWaitState()
  aiStreamPhase.value = '思考中'
  startAIStreamTimer()
  aiLoading.value = true
  // 轮询期间带入的草稿消息与即将接管的这一轮是同一轮内容，去掉草稿避免重复展示
  if (aiMessages.value.some((m) => m.draft)) {
    aiMessages.value = aiMessages.value.filter((m) => !m.draft)
  }
  aiMessages.value.push({
    role: 'assistant',
    content: '',
    code: '',
    reasoning: '',
    reasoningBlocks: [],
    streaming: true,
    streamId,
    time: Math.floor(Date.now() / 1000),
  })
  aiStreamMsgs = aiMessages.value
  scrollAIToBottom()
}

// 后端自行发起的流收尾：没有本地请求的 finally 兜底，忙碌态必须在此复位
function finishAIAdoptedStream(streamId) {
  if (!streamId || aiAdoptedStreamId !== streamId) return
  aiAdoptedStreamId = ''
  if (aiStreamId.value === streamId) aiStreamId.value = ''
  aiStreamPhase.value = ''
  stopAIStreamTimer()
  clearAIWaitState()
  finishAIBusy()
  refreshAISessions()
}

// 流式推送处理：按 streamId 匹配占位消息，就地追加思考 / 正文增量
function handleAIStreamPush(payload) {
  const type = payload && payload.type
  if (typeof type !== 'string' || !type.startsWith('ai_stream_')) return
  const data = (payload && payload.data) || {}
  const id = data.id
  // 后端已达自动继续上限而暂停：与具体某一轮流无关，须先于 id 匹配处理
  if (type === 'ai_stream_auto_continue_paused') {
    if (!data.session_id || data.session_id === aiSessionId.value) {
      ElMessage.warning(`已连续自动继续 ${Number(data.max) || 0} 次，自动继续已暂停，可手动点击「继续」`)
    }
    return
  }
  if (!aiStreamId.value || id !== aiStreamId.value) {
    // 后端在无页面/无连接时自行接续了新的一轮：打开的任务与之一致时接管该流，
    // 使「思考中/生成中」与增量照常展示，无需刷新页面。
    // 本地旧流可能尚未收到本次响应（收尾事件先到、响应后到），故以「占位消息是否仍在流式渲染」判断，
    // 仍在渲染说明是本页自己发起的请求，不抢占
    if (type === 'ai_stream_start' && id && data.session_id === aiSessionId.value) {
      const cur = aiStreamId.value ? findAIStreamMsg(aiStreamId.value) : null
      if (!cur || !cur.streaming) {
        adoptAIStream(id)
      }
    }
    return
  }
  if (type === 'ai_stream_start') {
    clearAIWaitState()
    aiStreamPhase.value = '思考中'
    return
  }
  // AI 调用 run_dic 运行词库：把执行结果写入「运行结果」面板（先于占位消息查找处理）
  if (type === 'ai_stream_dic_run') {
    applyAIRunResult(data)
    clearAIWaitState()
    aiStreamPhase.value = '生成中'
    return
  }
  // 上下文超出压力阈值：后端已把较早对话折叠进任务记忆（原文仍保留在会话中），
  // 这里即时更新压缩边界，使消息列表的分隔提示与标题栏标记立刻生效
  if (type === 'ai_stream_compacted') {
    const sid = data.session_id
    if (aiSession.value && (!sid || aiSession.value.id === sid)) {
      aiSession.value = { ...aiSession.value, compacted_up_to: Number(data.compacted_up_to) || 0 }
    }
    ElMessage.info('对话较长，较早内容已折叠进任务记忆（原文仍保留可回看）')
    return
  }
  const msg = findAIStreamMsg(id)
  if (!msg) return
  if (type === 'ai_stream_delta') {
    if (data.kind === 'retry') {
      // 上游限流/过载退避重试：底部状态条逐秒倒计时，不写入消息内容
      startAIWaitCountdown(data, 'retry')
      return
    }
    if (data.kind === 'wait') {
      // 命中模型自身的频率 / 并发限制，排队等待后再发起：底部状态条提示，不写入消息内容
      startAIWaitCountdown(data, 'wait')
      return
    }
    const text = String(data.text || '')
    if (!text) return
    if (data.kind === 'reasoning') {
      if (!msg.reasoningAt) msg.reasoningAt = Date.now()
      msg.reasoning = (msg.reasoning || '') + text
      // 按空行边界拆成多块：每轮思考、每次工具调用各成一块，生成中自动展开最新块
      aiAppendReasoning(msg, text)
      msg.reasoningStreaming = true
    } else {
      if (!msg.reasoningEndAt) msg.reasoningEndAt = Date.now()
      msg.reasoningStreaming = false
      msg.content = (msg.content || '') + text
      // 已产出正文说明排到队了：等待文案随之失效
      clearAIWaitState()
      aiStreamPhase.value = '生成中'
    }
    scrollAIToBottom()
    return
  }
  if (type === 'ai_stream_end') {
    finishAIStreamMsg(msg, data)
    finishAIAdoptedStream(id)
    return
  }
  if (type === 'ai_stream_error') {
    msg.streaming = false
    msg.reasoningStreaming = false
    aiCollapseReasoning(msg)
    if (!msg.content) {
      msg.content = String(data.error || 'AI 请求失败')
      msg.error = true
    }
    stopAIStreamTimer()
    clearAIWaitState()
    aiStreamPhase.value = ''
    finishAIAdoptedStream(id)
  }
}

// AI 改动了磁盘上的文件（写入 / 保存 / 删除 / 重命名 / 移动）：
// 同步编辑器内容、标签路径与文件树，避免编辑器停留在旧内容、随后点运行时又把旧内容写回磁盘。
function handleAIFileChangedPush(msg) {
  if (!msg || msg.type !== 'ai_file_changed') return
  const d = msg.data || {}
  const action = d.action
  const path = (d.path || '').trim()
  const newPath = (d.new_path || '').trim()
  if (!path) return
  const isActive = dicForm.value.path.trim() === path
  // 文件被 AI 改动：刷新当前任务的「改动文件」列表
  refreshAIChangedFiles()

  if (action === 'delete') {
    // 传 true 同时覆盖「删除目录」与「删除单个文件」两种情况
    dropTabsUnder(path, true)
    loadDicDir(dicBrowseDir.value)
    return
  }

  if (action === 'rename' || action === 'move') {
    if (!newPath) return
    // 目录改名/移动：先迁移其下已打开的子文件标签
    const prefix = path.replace(/\/+$/, '') + '/'
    const childTabs = openTabs.value.filter((t) => t.path.startsWith(prefix)).map((t) => t.path)
    for (const cp of childTabs) {
      migrateTabPath(cp, newPath.replace(/\/+$/, '') + '/' + cp.slice(prefix.length))
    }
    migrateTabPath(path, newPath)
    loadDicDir(dicBrowseDir.value)
    return
  }

  // 写入 / 保存：刷新内容
  loadDicDir(dicBrowseDir.value)
  // 保存类操作（save_dic）会随推送带回后端自动编译的诊断：这里把它当作一次「编译检测结果」，
  // 既刷到编辑器行高亮（红 / 黄），也在「运行结果」面板里列出，用户不必等重载完成或点运行才能看到
  const hasPushedWarnings = Array.isArray(d.warnings)
  const pushed = hasPushedWarnings ? d.warnings : []
  const curPath = normalizeDicPath(path)
  const list = pushed.filter((w) => w && (!w.file || w.file === curPath))
  const errCount = list.filter((w) => w.level === 'error').length
  const warnCount = list.length - errCount
  const tab = openTabs.value.find((t) => t.path === path)
  // 本地有未保存的修改时绝不覆盖，也不清缓存，避免丢掉用户的编辑
  if (tab && (tab.dirty || (isActive && contentDirty.value))) {
    ElMessage.warning(`AI 已更新 ${path}，但编辑器里还有未保存的修改，本次改动未自动同步`)
    return
  }
  clearContentCache(path)
  if (isActive) {
    loadDicContent(path)
  } else if (/\.(n|wn)$/i.test(path)) {
    // AI 编辑的词库自动打开：新标签切到该文件，省去手动去改动列表里翻
    openChangedFile(path)
  }
  if (hasPushedWarnings) {
    // 面板展示的保存诊断：按文件缓存，切回该文件仍可见（切到别的文件由 currentSaveDiagnostics 过滤掉）
    aiSaveDiagnostics.value = list.length ? { path, warnings: list } : null
    // 编辑器行高亮：当前文件直接按推送结果标注，不依赖 loadDicContent 的往返结果
    if (isActive) applyDiagnostics(list, null)
  }
  if (errCount > 0) {
    ElMessage.error(`AI 保存 ${path} 后编译报错 ${errCount} 处，警告 ${warnCount} 条`)
  } else if (warnCount > 0) {
    ElMessage.warning(`AI 保存 ${path} 后有 ${warnCount} 条编译警告`)
  }
}

// AI 改动了文件的若干行：按「任务 + 文件」记录改动行号，当前任务的当前文件即时刷新标注
function handleAIFileDiffPush(msg) {
  if (!msg || msg.type !== 'ai_file_diff') return
  const d = msg.data || {}
  const sid = String(d.session_id || '')
  const path = String(d.path || '').trim()
  if (!sid || !path) return
  const lines = Array.isArray(d.changed_lines) ? d.changed_lines.filter((n) => n >= 1) : []
  aiChangedLinesMap.value = { ...aiChangedLinesMap.value, [sid + '\u0000' + path]: lines }
  if (sid === aiSessionId.value && path === dicForm.value.path.trim()) {
    applyChangedHighlight()
  }
  // 有文件被改动：刷新当前任务的「改动文件」列表
  if (sid === aiSessionId.value) refreshAIChangedFiles()
}

// 本轮请求失败/中断：保留已流出的内容，并标注原因
function markAIChatError(streamId, errText) {
  const m = findAIStreamMsg(streamId)
  if (m) {
    m.streaming = false
    m.reasoningStreaming = false
    aiCollapseReasoning(m)
    m.content = m.content ? m.content + '\n\n（中断：' + errText + '）' : errText
    m.error = true
    return
  }
  // 兜底：仅当错误属于当前任务时才追加提示，避免把失败信息串到其它任务
  if (!aiStreamSessionId.value || aiStreamSessionId.value === aiSessionId.value) {
    aiMessages.value.push({ role: 'assistant', content: errText, error: true, time: Math.floor(Date.now() / 1000) })
  }
}

// 判断是否为 WebSocket 连接中断错误（区别于业务错误/超时）：此时后端可能仍在生成，应转轮询恢复而非标错
function isAIConnectionError(e) {
  const msg = String((e && e.message) || '')
  return msg.includes('WebSocket disconnected') || msg.includes('WebSocket connection closed')
}

// 发起一次带流式的对话请求：先插入占位消息，再由 WS 推送就地增量渲染。
// 返回后端响应（失败返回 null，错误已就地标注；连接中断则转轮询恢复）。
async function postAIChatStream(payload) {
  const streamId = 'ais' + Date.now() + '_' + ++aiStreamSeq.value
  const sid = payload.session_id || aiSessionId.value
  // 本流归属的任务：响应回来时可能已切走或被别的流改指，写回视图必须以此为准
  const ownerId = sid || aiSessionId.value
  aiStreamId.value = streamId
  aiStreamSessionId.value = aiSessionId.value
  // 新的一轮发起：上一轮的排队等待状态随即失效
  clearAIWaitState()
  aiStreamPhase.value = '思考中'
  startAIStreamTimer()
  aiMessages.value.push({
    role: 'assistant',
    content: '',
    code: '',
    reasoning: '',
    reasoningBlocks: [],
    streaming: true,
    streamId,
    time: Math.floor(Date.now() / 1000),
  })
  // 记住本流所属的消息数组：切换任务后增量仍写入原任务，切回可恢复完整过程
  aiStreamMsgs = aiMessages.value
  scrollAIToBottom()

  let recovered = false
  try {
    const data = await apiPost(
      { type: 'ai_chat', data: { ...payload, stream_id: streamId } },
      // 非完全访问时可能阻塞等待用户在对话流内放行工具调用，超时须覆盖后端审批等待（10 分钟）
      { noRetry: true, timeout: 720000 }
    )
    if (!data || data.status !== 'ok') {
      markAIChatError(streamId, (data && data.error) || 'AI 请求失败')
      return null
    }
    applyAIChatResult(data, streamId, ownerId)
    return data
  } catch (e) {
    // 连接断开但后端仍在生成：不标错、不重发，转轮询草稿恢复（复用刷新后的恢复逻辑）
    if (isAIConnectionError(e) && sid) {
      recovered = true
      // 沿用本轮原始计时起点，重连后计时继续累加
      startAIResumeWatch(sid, aiStreamStartAt)
      return null
    }
    markAIChatError(streamId, e.message || 'AI 请求失败')
    return null
  } finally {
    if (aiStreamId.value === streamId) aiStreamId.value = ''
    if (recovered) {
      // 已转轮询恢复：aiLoading / phase / timer 交由 startAIResumeWatch 管理
      scrollAIToBottom()
    } else {
      // 忙碌态可能已被其它流接管（后端自行接续的下一轮、其它任务新发起的流）：槽位另有主人时
      // 不能清扫，否则会清掉别人正在用的「终止」入口
      if (!aiStreamId.value && aiStreamSessionId.value === ownerId) {
        aiStreamPhase.value = ''
        stopAIStreamTimer()
        clearAIWaitState()
        finishAIBusy()
      }
      scrollAIToBottom()
    }
  }
}

// ---- 多任务（会话）：每个任务拥有独立记忆、系统提示与模型，后端私有目录持久化 ----
const aiSessions = ref([]) // 任务列表（元信息）
const aiTasksCollapsed = ref(false) // 左侧任务列表是否收起（收起后整栏完全隐藏）

// ---- 任务列表「抽屉」：把任务分组收纳，可打开查看、拖拽归置 ----
// 会话列表按更新时间倒序返回，无法表达手工排序，因此抽屉与各容器内的任务顺序单独持久化在后端
const aiTaskDrawers = ref([]) // 抽屉列表 [{ id, name }]
const aiTaskOrder = ref({}) // 各容器内的任务顺序：键为空串表示根列表（未归组），否则为抽屉 id
const aiTaskDrawerId = ref('') // 当前打开的抽屉 id（空串表示停留在根列表）
let aiTaskLayoutSaving = false // 布局保存中：避免并发提交
let aiTaskLayoutDirty = false // 保存期间又发生改动，落盘后需要再补一次

// 拖拽：按住任务并移动即进入拖拽态，可上下排序或拖入抽屉（无长按等待）
const aiTaskDrag = ref(null) // 拖拽态 { id, title, x, y, overContainer, overIndex }，null 表示未拖拽
const aiTaskDragVisible = ref(false) // 是否已进入拖拽态
let aiTaskDragStart = null // 按下时的起点 { x, y, id, title }
let aiTaskDragMoved = false // 拖拽过程中是否发生过移动（未移动则视为普通点击）
let aiTaskDragSuppressClick = false // 拖拽结束后抑制随之而来的 click，避免误开任务
const AI_TASK_DRAG_TOLERANCE = 4 // 超过该位移即视为拖拽（避免手抖把点击变成拖拽）

// 当前任务 id：持久化到本地，刷新页面后仍回到原来的任务，而不是退化成「最近更新」的任务
const AI_SESSION_CONFIG_KEY = 'nebula_dic_debug_ai_session'
function readAISessionId() {
  try {
    return localStorage.getItem(AI_SESSION_CONFIG_KEY) || ''
  } catch (e) {
    return ''
  }
}
const aiSessionId = ref(readAISessionId())
watch(aiSessionId, (v) => {
  try {
    localStorage.setItem(AI_SESSION_CONFIG_KEY, v || '')
  } catch (e) {
    console.warn('保存当前 AI 任务失败:', e)
  }
})
const aiSession = ref(null) // 当前任务完整信息
// 上下文占用估算（后端按「任务记忆 + 未折叠消息」估算），用于用量提示
const aiSessionUsage = ref(null)
// 压缩边界条数（>0 表示发生过上下文压缩，前 N 条已折叠进任务记忆：原文仍保留，仅不再送模型）
const aiCompactedCount = computed(() => {
  const s = aiSession.value
  return s && Number(s.compacted_up_to) > 0 ? Number(s.compacted_up_to) : 0
})
// 上下文用量短标签（悬浮显示明细）
const aiUsageText = computed(() => {
  const u = aiSessionUsage.value
  if (!u || !u.context_length) return ''
  return `上下文 ${Math.round(Number(u.ratio || 0) * 100)}%`
})
// 上下文用量明细
const aiUsageTip = computed(() => {
  const u = aiSessionUsage.value
  if (!u || !u.context_length) return ''
  const parts = [
    `本次请求上下文约 ${aiTokenText(u.used_tokens)} / ${aiTokenText(u.context_length)} token`,
    `未折叠消息 ${u.pending_messages} 条（共 ${u.message_count} 条）`,
  ]
  if (u.compacted_up_to) parts.push(`已折叠 ${u.compacted_up_to} 条较早对话`)
  parts.push('接近上下文上限时，较早对话会自动折叠进任务记忆')
  return parts.join('\n')
})
function aiTokenText(n) {
  const v = Number(n) || 0
  return v >= 1000 ? (v / 1000).toFixed(1) + 'K' : String(v)
}
const aiEditingIndex = ref(-1) // 编辑重发中的用户消息下标（-1 表示非编辑态）
const aiSettingsVisible = ref(false) // 任务设置弹窗
const aiSettingsForm = ref({ title: '', dic_path: '', model: '', context_mode: 'auto', permission_mode: 'auto', auto_continue: true, auto_continue_max: 8, memory: '', reasoning_mode: 'inherit', reasoning_effort: '' })
const aiCompressing = ref(false) // 手动压缩中
const aiImportInputEl = ref(null) // 隐藏的文件选择框（导入任务）
const aiThinkingSaving = ref(false) // 输入框旁「深度思考」快捷开关保存中
const aiGlobalReasoning = ref(false) // 全局思考模式默认值（任务级为 inherit 时用于计算开关状态）

// ---- 智能体：可复用的任务预设，由每个任务各自选用，同一个智能体可被多个任务共用 ----
// 各类词库场景由不同智能体负责：工作提示词声明它负责什么、怎么干，声明的内置技能进入「可用技能」清单
const aiAgents = ref([]) // 智能体列表
const aiAgentsLoading = ref(false) // 智能体列表加载中
const aiDefaultAgentId = ref('') // 出厂默认智能体 id（由后端下发，列表按更新时间排序，客户端无法自行判断）
const aiAgentManagerVisible = ref(false) // 智能体管理弹窗（列表 + 增删改）
const aiAgentDialogVisible = ref(false) // 添加 / 编辑智能体弹窗
const aiAgentDialogEditing = ref(false) // 弹窗是否处于编辑态
const aiAgentDialogSaving = ref(false) // 弹窗保存中
const aiAgentDialogForm = ref(newAIAgentForm())
const aiBuiltinSkillOptions = ref([]) // 可勾选的内置技能（来自后端技能列表）
const aiSkillViewVisible = ref(false) // 内置技能正文查看弹窗（只读）
const aiSkillViewForm = ref({ name: '', description: '', content: '' })
// 当前任务选用的智能体：任务始终有明确归属，取不到时按默认智能体处理，不出现「未选用」的空态
const currentAgent = computed(() => aiAgentMatch((aiSession.value && aiSession.value.agent_id) || ''))

// 按 id 找智能体，找不到（空值 / 已失效 / 列表未加载）时回退到默认智能体
function aiAgentMatch(id) {
  const key = String(id || '')
  const hit = key ? aiAgents.value.find((a) => a.id === key) : null
  return hit || aiAgents.value.find((a) => a.id === aiDefaultAgentId.value) || null
}

// 输入框底部按钮文案：已归属某智能体时显示其名称
const aiAgentSwitchLabel = computed(() => (currentAgent.value ? currentAgent.value.name : '智能体'))

// 任务列表里展示该任务选用的智能体名
function aiAgentNameOf(id) {
  const a = aiAgentMatch(id)
  return (a && a.name) || '默认智能体'
}

function newAIAgentForm() {
  return {
    id: '',
    name: '',
    system: '',
    prompt: '',
    skills: [],
    model: '',
    context_mode: 'auto',
    reasoning_mode: 'inherit',
    reasoning_effort: '',
    reasoning_model: '',
  }
}

// 拉取内置技能清单，供智能体弹窗勾选「可用技能」
async function loadAIBuiltinSkills() {
  try {
    const data = await apiPost({ type: 'list_ai_skills', data: {} }, { noRetry: true })
    aiBuiltinSkillOptions.value = ((data && data.list) || []).filter((s) => s.builtin)
  } catch (e) {
    aiBuiltinSkillOptions.value = []
  }
}

// 查看内置技能正文（只读）
function openAISkillView(sk) {
  aiSkillViewForm.value = {
    name: sk.name || '',
    description: sk.description || '',
    content: sk.content || '',
  }
  aiSkillViewVisible.value = true
}

// 智能体模型候选：复用输入框模型下拉的候选项
const aiAgentModelOptions = computed(() => aiModelSelectOptions.value)

const AI_AGENT_CONTEXT_LABEL = { auto: '按需附带', always: '每轮附带', never: '从不附带' }

// 智能体上下文策略 → 中文标签
function agentContextLabel(v) {
  return AI_AGENT_CONTEXT_LABEL[v] || AI_AGENT_CONTEXT_LABEL.auto
}

// ---- 输入框（对话框）状态 ----
const AI_COMPOSER_PLACEHOLDER = '帮你编写代码、调试 Bug、优化性能等开发工作，交付生产级代码产物。'
const aiComposerPlaceholder = AI_COMPOSER_PLACEHOLDER
const aiInputFocused = ref(false) // 输入框聚焦态：用于卡片边框高亮
const aiOptimizing = ref(false) // 星标「优化输出」：正在润色输入框内容
const aiModelOptions = ref([]) // 模型下拉候选（来自服务端 AI 配置的默认模型与推理模型）
const aiVoiceListening = ref(false) // 语音输入中
const aiVoiceSupported = ref(false) // 浏览器是否支持语音识别
let aiVoiceRecognition = null // 语音识别实例
let aiVoiceBase = '' // 语音输入前的已有文本

// 输入框底部模型下拉：直接读写当前任务模型（任务始终使用具体模型，新建时落为全局默认模型）
const aiComposerModel = computed({
  get: () => (aiSession.value && aiSession.value.model) || '',
  set: (v) => { aiSelectComposerModel(v) },
})

// 候选 = 服务端配置模型 + 当前任务已选模型（去重）
const aiModelSelectOptions = computed(() => {
  const list = [...aiModelOptions.value]
  const cur = (aiSession.value && aiSession.value.model) || ''
  if (cur && !list.includes(cur)) list.push(cur)
  return list
})

// 当前任务的上下文附带策略（+ 菜单）
const aiContextMode = computed(() => (aiSession.value && aiSession.value.context_mode) || 'auto')

// 当前任务的工具调用权限（盾牌菜单）：manual 手动审批 | auto 自动审批 | full 完全访问
const aiPermissionMode = computed(() => (aiSession.value && aiSession.value.permission_mode) || 'auto')
const aiPermissionLabel = computed(() => {
  const m = aiPermissionMode.value
  if (m === 'manual') return '手动审批'
  if (m === 'full') return '完全访问'
  return '自动审批'
})

// 当前任务的思考模式是否生效：任务级 on/off 优先，inherit 时跟随全局
const aiThinkingEffective = computed(() => {
  const s = aiSession.value
  if (!s) return false
  const mode = s.reasoning_mode || 'inherit'
  if (mode === 'on') return true
  if (mode === 'off') return false
  return aiGlobalReasoning.value
})

// 读取全局 AI 配置：「思考模式」默认值（展示快捷开关状态）与模型候选（输入框模型下拉）
async function loadAIGlobalReasoning() {
  try {
    const data = await apiPost({ type: 'get_ai_config', data: {} }, { noRetry: true })
    aiGlobalReasoning.value = Boolean(data && data.reasoning)
    const list = []
    const push = (v) => {
      const m = String(v || '').trim()
      if (m && !list.includes(m)) list.push(m)
    }
    // 候选取自「基础配置 → AI」的完整模型列表（而非仅当前默认模型）
    const models = data && Array.isArray(data.models) ? data.models : []
    for (const item of models) push(item && item.model)
    push(data && data.model)
    push(data && data.reasoning_model)
    aiModelOptions.value = list
  } catch (e) {
    aiGlobalReasoning.value = false
    aiModelOptions.value = []
  }
}

// 输入框旁快捷开关：把当前任务的思考模式显式设为 开启/关闭（覆盖全局）
async function toggleAIThinking() {
  const s = aiSession.value
  if (!s) {
    ElMessage.info('请先新建或选择一个任务')
    return
  }
  if (aiThinkingSaving.value) return
  const next = aiThinkingEffective.value ? 'off' : 'on'
  aiThinkingSaving.value = true
  try {
    const data = await apiPost({ type: 'save_ai_session', data: { id: s.id, reasoning_mode: next } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '切换失败')
    if (aiSession.value && aiSession.value.id === s.id) aiSession.value.reasoning_mode = next
    const row = aiSessions.value.find((x) => x.id === s.id)
    if (row) row.reasoning_mode = next
    ElMessage.success(next === 'on' ? '已开启深度思考' : '已关闭深度思考')
  } catch (e) {
    ElMessage.error(e.message || '切换失败')
  } finally {
    aiThinkingSaving.value = false
  }
}

// 输入框底部模型下拉：写回当前任务模型
async function aiSelectComposerModel(v) {
  const s = aiSession.value
  if (!s) return
  const model = String(v || '').trim()
  if ((s.model || '') === model) return
  try {
    const data = await apiPost({ type: 'save_ai_session', data: { id: s.id, model } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '切换模型失败')
    if (aiSession.value && aiSession.value.id === s.id) aiSession.value.model = model
    const row = aiSessions.value.find((x) => x.id === s.id)
    if (row) row.model = model
    ElMessage.success(model ? `已切换模型：${model}` : '已恢复全局默认模型')
  } catch (e) {
    ElMessage.error(e.message || '切换模型失败')
  }
}

// 输入框底部「+」菜单：上传图片 / 新建任务 / 关联当前词库 / 上下文策略 / 任务设置
async function onAIComposerAdd(cmd) {
  if (cmd === 'upload-image') {
    pickAIImages()
    return
  }
  if (cmd === 'new') {
    await createAISession()
    return
  }
  if (cmd === 'link-dic') {
    await aiLinkCurrentDic()
    return
  }
  if (typeof cmd === 'string' && cmd.startsWith('context-')) {
    await onAIComposerContext(cmd.slice('context-'.length))
    return
  }
  if (cmd === 'settings') {
    openAISettings()
  }
}

// ---- 图片输入：+ 菜单上传 / 粘贴 / 拖拽，统一交给 uploadAIImages 落盘 ----

// 单张图片大小上限（与后端一致），超出直接提示、不发请求
const AI_IMAGE_MAX_BYTES = 20 * 1024 * 1024
// 单条消息可附带的图片数量上限（与后端一致）
const AI_IMAGE_MAX_COUNT = 6

// 读取一张已落盘的图片并缓存为 data URI（输入框缩略图与历史消息回显按需加载）
async function loadAIImage(rel) {
  const p = String(rel || '').trim()
  if (!p || aiImageURLs.value[p] || aiImageLoading[p]) return
  aiImageLoading[p] = true
  try {
    const data = await apiPost({ type: 'file_image', data: { path: p } }, { noRetry: true })
    if (data && data.data) aiImageURLs.value[p] = `data:${data.mime || 'image/png'};base64,${data.data}`
  } catch (e) {
    console.warn('读取对话图片失败:', p, e)
  } finally {
    delete aiImageLoading[p]
  }
}

// 把图片文件读成纯 base64（去掉 data URI 前缀），交给后端落盘
function readImageBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      const s = String(reader.result || '')
      const i = s.indexOf(',')
      resolve(i >= 0 ? s.slice(i + 1) : '')
    }
    reader.onerror = () => reject(new Error('读取图片失败'))
    reader.readAsDataURL(file)
  })
}

// 上传图片：读为 base64 → 后端 ai_upload_image 落盘 → 记入待发送列表
async function uploadAIImages(files) {
  const list = Array.from(files || []).filter((f) => f && String(f.type || '').startsWith('image/'))
  if (!list.length) return
  const room = AI_IMAGE_MAX_COUNT - aiInputImages.value.length - aiImageUploading.value
  if (room <= 0) {
    ElMessage.warning(`单条消息最多 ${AI_IMAGE_MAX_COUNT} 张图片`)
    return
  }
  const accepted = list.slice(0, room)
  if (accepted.length < list.length) ElMessage.warning(`单条消息最多 ${AI_IMAGE_MAX_COUNT} 张图片，多余的已忽略`)
  const sid = (aiSession.value && aiSession.value.id) || ''
  for (const file of accepted) {
    if (file.size > AI_IMAGE_MAX_BYTES) {
      ElMessage.warning(`${file.name || '图片'} 超过 ${AI_IMAGE_MAX_BYTES >> 20}MB，已忽略`)
      continue
    }
    aiImageUploading.value++
    try {
      const b64 = await readImageBase64(file)
      if (!b64) throw new Error('读取图片失败')
      const res = await apiPost(
        { type: 'ai_upload_image', data: { session_id: sid, data: b64 } },
        { noRetry: true, timeout: 120000 }
      )
      if (!res || res.status !== 'ok' || !res.path) throw new Error((res && res.error) || '图片上传失败')
      aiInputImages.value.push(res.path)
      // 本地已有原图，直接用对象 URL 缓存，省一次回读
      aiImageURLs.value[res.path] = URL.createObjectURL(file)
    } catch (e) {
      ElMessage.error((e && e.message) || '图片上传失败')
    } finally {
      aiImageUploading.value--
    }
  }
}

// 移除一张待发送的图片
function removeAIImage(idx) {
  aiInputImages.value.splice(idx, 1)
}

// 从剪贴板 / 拖拽数据中取出图片文件（兼容只提供 items 的场景）
function imagesFromDataTransfer(dt) {
  if (!dt) return []
  const out = Array.from(dt.files || []).filter((f) => f && String(f.type || '').startsWith('image/'))
  if (out.length) return out
  for (const item of Array.from(dt.items || [])) {
    if (item.kind !== 'file' || !String(item.type || '').startsWith('image/')) continue
    const f = item.getAsFile()
    if (f) out.push(f)
  }
  return out
}

// 粘贴图片：剪贴板里有图片则拦截（不把文件路径当文本粘进输入框），纯文本粘贴保持默认行为
function onAIComposerPaste(e) {
  const files = imagesFromDataTransfer(e.clipboardData)
  if (!files.length) return
  e.preventDefault()
  uploadAIImages(files)
}

// 拖拽到输入卡片：拖入图片即上传、拖入文件标签即引用（设为任务关联词库）
function onAIComposerDragOver(e) {
  const dt = e.dataTransfer
  if (!dt) return
  const types = Array.from(dt.types || [])
  if (!types.includes('Files') && !types.includes(TAB_DRAG_TYPE)) return
  e.preventDefault()
  dt.dropEffect = 'copy'
  aiComposerDragging.value = true
}

function onAIComposerDragLeave() {
  aiComposerDragging.value = false
}

function onAIComposerDrop(e) {
  aiComposerDragging.value = false
  const dt = e.dataTransfer
  if (!dt) return
  const types = Array.from(dt.types || [])
  // 文件标签拖入：引用该文件（切换为当前文件并设为任务关联词库）
  if (types.includes(TAB_DRAG_TYPE)) {
    const path = getTabDragPath(e)
    if (path) {
      e.preventDefault()
      referenceTabToAI(path)
      return
    }
  }
  if (!types.includes('Files')) return
  e.preventDefault()
  const files = imagesFromDataTransfer(dt)
  if (files.length) uploadAIImages(files)
  else ElMessage.warning('仅支持拖入图片文件')
}

// 把文件标签拖入 AI 输入框：切换为当前文件，并关联到当前任务（等同「+ → 关联当前词库」）
async function referenceTabToAI(path) {
  const p = (path || '').trim()
  if (!p) return
  if (!dicForm.value.path.trim() || dicForm.value.path.trim() !== p) switchTab(p)
  await aiLinkCurrentDic()
}

// 「+ → 上传图片」：转发到隐藏的文件选择框
const aiImageFileInput = ref(null)
function pickAIImages() {
  if (aiImageFileInput.value) aiImageFileInput.value.click()
}

function onAIImageFilePicked(e) {
  const files = (e.target && e.target.files) || []
  uploadAIImages(files)
  // 清空选择值：同一张图再次选择也要能触发
  if (e.target) e.target.value = ''
}

// 把当前打开的词库文件关联到当前任务
async function aiLinkCurrentDic() {
  const s = aiSession.value
  if (!s) {
    ElMessage.info('请先新建或选择一个任务')
    return
  }
  const path = dicForm.value.path.trim()
  if (!path) {
    ElMessage.warning('请先打开词库文件')
    return
  }
  if ((s.dic_path || '') === path) {
    ElMessage.info('当前任务已关联该词库')
    return
  }
  try {
    const data = await apiPost({ type: 'save_ai_session', data: { id: s.id, dic_path: path } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '关联失败')
    if (aiSession.value && aiSession.value.id === s.id) aiSession.value.dic_path = path
    ElMessage.success('已关联当前词库')
  } catch (e) {
    ElMessage.error(e.message || '关联失败')
  }
}

// 「+」菜单：切换当前任务的上下文附带策略
async function onAIComposerContext(mode) {
  const s = aiSession.value
  if (!s) {
    ElMessage.info('请先新建或选择一个任务')
    return
  }
  if (aiContextMode.value === mode) return
  try {
    const data = await apiPost({ type: 'save_ai_session', data: { id: s.id, context_mode: mode } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '切换失败')
    if (aiSession.value && aiSession.value.id === s.id) aiSession.value.context_mode = mode
    const row = aiSessions.value.find((x) => x.id === s.id)
    if (row) row.context_mode = mode
    ElMessage.success('上下文策略已更新')
  } catch (e) {
    ElMessage.error(e.message || '切换失败')
  }
}

/* ================= 工具调用权限（盾牌菜单）与内联审批卡片 ================= */

const AI_TOOL_LABELS = {
  list_files: '列出文件',
  search_files: '搜索文件',
  read_file: '读取文件',
  write_file: '写入文件',
  delete_file: '删除文件',
  rename_file: '重命名文件',
  move_file: '移动文件',
  read_dic: '读取词库',
  read_dic_doc: '查阅函数文档',
  search_docs: '搜索文档',
  read_skill: '读取技能',
  save_dic: '保存词库',
  save_dic_ir: '保存词库 IR',
  edit_dic: '精确替换词库',
  check_dic: '检查词库',
  run_dic: '运行词库',
  run_web_dic: '运行网页词库',
  view_image: '查看图片',
  switch_agent: '切换智能体',
}

// 工具名 → 中文标签
function aiToolLabel(name) {
  return AI_TOOL_LABELS[name] || name || '未知操作'
}

// 审批卡片副标题：把工具参数提炼为「路径 · 触发词 · 内容字数」等可读信息
function aiToolArgsText(argsJSON) {
  let a = {}
  try {
    a = JSON.parse(argsJSON || '{}') || {}
  } catch (e) {
    a = {}
  }
  const parts = []
  if (Array.isArray(a.paths) && a.paths.length) parts.push(a.paths.join('、'))
  else if (a.path) parts.push(String(a.path))
  if (a.target) parts.push('移入 ' + (a.target === '' ? '应用目录根' : a.target))
  if (a.new_name) parts.push('改名为 ' + a.new_name)
  if (a.keyword) parts.push('关键字：' + a.keyword)
  if (a.trigger) parts.push('触发词：' + a.trigger)
  if (typeof a.content === 'string') parts.push('内容 ' + [...a.content].length + ' 字')
  if (typeof a.old_string === 'string') {
    const from = [...a.old_string].length
    const to = typeof a.new_string === 'string' ? [...a.new_string].length : 0
    parts.push('替换 ' + from + ' 字 → ' + to + ' 字')
  }
  return parts.join('  ·  ')
}

// 盾牌菜单：切换当前任务的工具调用权限（手动审批 / 自动审批 / 完全访问）
async function onAIComposerPermission(mode) {
  const s = aiSession.value
  if (!s) {
    ElMessage.info('请先新建或选择一个任务')
    return
  }
  if (aiPermissionMode.value === mode) return
  try {
    const data = await apiPost({ type: 'save_ai_session', data: { id: s.id, permission_mode: mode } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '切换失败')
    if (aiSession.value && aiSession.value.id === s.id) aiSession.value.permission_mode = mode
    const row = aiSessions.value.find((x) => x.id === s.id)
    if (row) row.permission_mode = mode
    const label = mode === 'auto' ? '自动审批' : mode === 'full' ? '完全访问' : '手动审批'
    ElMessage.success('工具权限已更新：' + label)
  } catch (e) {
    ElMessage.error(e.message || '切换失败')
  }
}

// 审批请求推送：后端在需要人工放行时推送，插入内联卡片等待用户答复
function handleAIToolApprovalPush(msg) {
  if (!msg || msg.type !== 'ai_tool_approval') return
  const d = msg.data || {}
  const id = String(d.id || '')
  if (!id) return
  // 非当前任务的审批请求忽略，切回该任务时会通过 list_ai_approvals 恢复
  if (aiSessionId.value && d.session_id && d.session_id !== aiSessionId.value) return
  if (aiApprovals.value.some((x) => x.id === id)) return
  aiApprovals.value.push({
    id,
    session_id: d.session_id || '',
    tool: d.tool || '',
    args: d.args || '',
    time: d.time || 0,
  })
  if (aiLoading.value) aiStreamPhase.value = '等待授权'
  scrollAIToBottom()
}

// 用户在内联卡片上放行 / 拒绝后回传结果，唤醒后端阻塞中的对话协程
function respondAIToolApproval(item, allow) {
  if (!item || !item.id) return
  wsSend({ type: 'ai_tool_approval_result', data: { id: item.id, allow } })
  aiApprovals.value = aiApprovals.value.filter((x) => x.id !== item.id)
  if (aiLoading.value) aiStreamPhase.value = allow ? '已允许，执行中' : '已拒绝，继续生成'
  scrollAIToBottom()
}

// 拉取该任务下仍在等待审批的工具调用（刷新 / 切换任务后恢复内联卡片）
async function loadAIPendingApprovals(id) {
  if (!id) {
    aiApprovals.value = []
    return
  }
  try {
    const data = await apiPost({ type: 'list_ai_approvals', data: { session_id: id } }, { noRetry: true })
    const list = (data && data.list) || []
    aiApprovals.value = list.map((x) => ({
      id: String(x.id || ''),
      session_id: x.session_id || '',
      tool: x.tool || '',
      args: x.args || '',
      time: x.time || 0,
    }))
  } catch (e) {
    aiApprovals.value = []
  }
}


/* ================= 智能体：切换 / 管理 ================= */

// 拉取智能体列表
async function loadAIAgents() {
  aiAgentsLoading.value = true
  try {
    const data = await apiPost({ type: 'list_ai_agents', data: {} }, { noRetry: true })
    aiAgents.value = (data && data.list) || []
    aiDefaultAgentId.value = String((data && data.default_id) || '')
  } catch (e) {
    aiAgents.value = []
    aiDefaultAgentId.value = ''
  } finally {
    aiAgentsLoading.value = false
  }
}

// 输入框底部「@」菜单：切换智能体（command 为智能体 id，manage 打开管理弹窗）
async function onAIComposerCommand(cmd) {
  if (cmd === 'manage') {
    openAIAgentManager()
    return
  }
  if (cmd === 'create') {
    openAddAIAgentDialog()
    return
  }
  const agent = aiAgents.value.find((a) => a.id === cmd)
  if (agent) await switchAIAgent(agent)
}

// 给当前任务选用指定智能体：后端把该智能体的预设套用到本任务（对话与记忆保持不动）
async function switchAIAgent(agent) {
  if (!agent || !agent.id) return
  if (currentAgent.value && currentAgent.value.id === agent.id) return
  // 尚无任务时先建一个再套用该智能体
  if (!aiSessionId.value) {
    await createAISession('', agent.id)
    return
  }
  try {
    const data = await apiPost(
      {
        type: 'set_session_agent',
        data: { id: agent.id, session_id: aiSessionId.value, dic_path: dicForm.value.path.trim() },
      },
      { noRetry: true }
    )
    if (!data || data.status !== 'ok' || !data.session) throw new Error((data && data.error) || '切换智能体失败')
    await refreshAISessions()
    await loadAIAgents()
    await openAISession(data.session.id)
    ElMessage.success(`本任务已选用智能体：${(data.agent && data.agent.name) || agent.name}`)
  } catch (e) {
    ElMessage.error(e.message || '切换智能体失败')
  }
}

// 打开智能体管理弹窗（列表 + 增删改）
function openAIAgentManager() {
  aiAgentManagerVisible.value = true
  loadAIAgents()
}

// 打开添加智能体弹窗：默认以当前任务配置为模板，便于快速创建相似智能体
function openAddAIAgentDialog() {
  aiAgentDialogEditing.value = false
  aiAgentDialogForm.value = newAIAgentForm()
  const s = aiSession.value
  if (s) {
    aiAgentDialogForm.value.system = s.system || ''
    aiAgentDialogForm.value.model = s.model || ''
    aiAgentDialogForm.value.context_mode = s.context_mode || 'auto'
    aiAgentDialogForm.value.reasoning_mode = s.reasoning_mode || 'inherit'
    aiAgentDialogForm.value.reasoning_effort = s.reasoning_effort || ''
    aiAgentDialogForm.value.reasoning_model = s.reasoning_model || ''
  }
  aiAgentDialogVisible.value = true
}

// 打开编辑智能体弹窗（回填已有配置）
function openEditAIAgentDialog(a) {
  if (!a) return
  aiAgentDialogEditing.value = true
  aiAgentDialogForm.value = { ...newAIAgentForm(), ...a }
  aiAgentDialogVisible.value = true
}

// 保存智能体（新增 / 编辑）
async function onAIAgentDialogConfirm() {
  const f = aiAgentDialogForm.value
  if (!f.name || !f.name.trim()) {
    ElMessage.warning('请填写智能体名称')
    return
  }
  aiAgentDialogSaving.value = true
  try {
    const data = await apiPost(
      {
        type: 'save_ai_agent',
        data: {
          id: f.id || '',
          name: f.name.trim(),
          system: f.system || '',
          prompt: f.prompt || '',
          skills: Array.isArray(f.skills) ? f.skills : [],
          model: f.model || '',
          context_mode: f.context_mode || 'auto',
          reasoning_mode: f.reasoning_mode || 'inherit',
          reasoning_effort: f.reasoning_effort || '',
          reasoning_model: f.reasoning_model || '',
        },
      },
      { noRetry: true }
    )
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '保存失败')
    await loadAIAgents()
    aiAgentDialogVisible.value = false
    ElMessage.success(aiAgentDialogEditing.value ? '智能体已更新' : '智能体已创建')
  } catch (e) {
    ElMessage.error(e.message || '保存失败')
  } finally {
    aiAgentDialogSaving.value = false
  }
}

// 删除智能体：仅移除这套预设，已选用它的任务会退回默认智能体；内置智能体后端拒绝删除
async function deleteAIAgent(a) {
  if (!a || !a.id) return
  try {
    await ElMessageBox.confirm(
      `确定删除智能体「${a.name || '未命名智能体'}」吗？已选用它的任务会退回默认智能体，对话与记忆不受影响。`,
      '删除智能体',
      { confirmButtonText: '删除', cancelButtonText: '取消', type: 'warning' }
    )
  } catch (e) {
    return
  }
  try {
    const data = await apiPost({ type: 'delete_ai_agent', data: { id: a.id } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '删除失败')
    await loadAIAgents()
    ElMessage.success('智能体已删除')
  } catch (e) {
    ElMessage.error(e.message || '删除失败')
  }
}

// 语音输入：基于浏览器 Web Speech API，把识别结果追加进输入框
function initAIVoice() {
  const SR = window.SpeechRecognition || window.webkitSpeechRecognition
  if (!SR) return
  aiVoiceSupported.value = true
  const rec = new SR()
  rec.lang = 'zh-CN'
  rec.interimResults = true
  rec.continuous = false
  rec.onstart = () => {
    aiVoiceBase = aiInput.value ? aiInput.value.replace(/\s+$/, '') + ' ' : ''
  }
  rec.onresult = (e) => {
    let text = ''
    for (let i = 0; i < e.results.length; i++) text += e.results[i][0].transcript
    aiInput.value = aiVoiceBase + text
  }
  rec.onend = () => { aiVoiceListening.value = false }
  rec.onerror = () => { aiVoiceListening.value = false }
  aiVoiceRecognition = rec
}

function toggleAIVoice() {
  if (!aiVoiceSupported.value || !aiVoiceRecognition) {
    ElMessage.info('当前浏览器不支持语音输入')
    return
  }
  if (aiVoiceListening.value) {
    aiVoiceRecognition.stop()
    return
  }
  try {
    aiVoiceRecognition.start()
    aiVoiceListening.value = true
  } catch (e) {
    aiVoiceListening.value = false
  }
}

// 当前是否存在编译/运行诊断（用 diagnosticsCount 镜像驱动，含运行报错行）
const hasDiagnostics = computed(() => diagnosticsCount.value > 0)

// 折叠/展开左侧任务列表
function toggleAITasks() {
  aiTasksCollapsed.value = !aiTasksCollapsed.value
}

// ---------- 任务列表抽屉：加载 / 保存 ----------

// 读取抽屉布局（抽屉列表 + 各容器内的任务顺序）
async function loadAITaskLayout() {
  try {
    const data = await apiPost({ type: 'get_ai_task_layout', data: {} }, { noRetry: true })
    const layout = (data && data.layout) || {}
    aiTaskDrawers.value = Array.isArray(layout.drawers) ? layout.drawers : []
    aiTaskOrder.value = layout.order && typeof layout.order === 'object' ? layout.order : {}
  } catch (e) {
    console.warn('加载任务抽屉布局失败:', e)
  }
  // 布局里已不存在的抽屉若正被打开，退回根列表，避免停留在空视图
  if (aiTaskDrawerId.value && !aiTaskDrawers.value.some((d) => d.id === aiTaskDrawerId.value)) {
    aiTaskDrawerId.value = ''
  }
}

// 保存抽屉布局：整体提交当前抽屉列表与顺序；保存期间的再次改动会在结束后补交一次
async function saveAITaskLayout() {
  if (aiTaskLayoutSaving) {
    aiTaskLayoutDirty = true
    return
  }
  aiTaskLayoutSaving = true
  try {
    do {
      aiTaskLayoutDirty = false
      await apiPost(
        {
          type: 'save_ai_task_layout',
          data: { layout: { version: 1, drawers: aiTaskDrawers.value, order: aiTaskOrder.value } },
        },
        { noRetry: true }
      )
    } while (aiTaskLayoutDirty)
  } catch (e) {
    console.warn('保存任务抽屉布局失败:', e)
  } finally {
    aiTaskLayoutSaving = false
  }
}

// ---------- 任务列表抽屉：顺序与归属 ----------

// 会话 id -> 元信息
const aiSessionMap = computed(() => {
  const m = new Map()
  for (const s of aiSessions.value) m.set(s.id, s)
  return m
})

// 任务 id -> 所属容器 id（未登记的任务不在表中，视为根列表）
const aiTaskContainerMap = computed(() => {
  const m = new Map()
  for (const [key, ids] of Object.entries(aiTaskOrder.value || {})) {
    for (const id of ids || []) if (!m.has(id)) m.set(id, key)
  }
  return m
})

// 某容器内的任务（按手工顺序）：根列表会把尚未登记归属的任务按列表默认顺序补在末尾
function aiTasksIn(containerId) {
  const map = aiSessionMap.value
  const used = new Set()
  const out = []
  for (const id of (aiTaskOrder.value || {})[containerId] || []) {
    const s = map.get(id)
    if (s && !used.has(id)) {
      out.push(s)
      used.add(id)
    }
  }
  if (containerId === '') {
    const belongs = aiTaskContainerMap.value
    for (const s of aiSessions.value) {
      if (used.has(s.id) || belongs.has(s.id)) continue
      out.push(s)
    }
  }
  return out
}

const aiRootTasks = computed(() => aiTasksIn('')) // 根列表（未归组的任务 + 抽屉行）
const aiOpenDrawer = computed(() => aiTaskDrawers.value.find((d) => d.id === aiTaskDrawerId.value) || null)
// 当前打开抽屉内的任务；未打开抽屉时为空
const aiDrawerTasks = computed(() => (aiTaskDrawerId.value ? aiTasksIn(aiTaskDrawerId.value) : []))

// 抽屉内的任务数（用于抽屉行右侧计数）
function aiDrawerTaskCount(drawerId) {
  return aiTasksIn(drawerId).length
}

// 把任务移动到指定容器（抽屉 id，空串表示根列表）的第 index 位；index < 0 或越界时追加到末尾
function aiMoveTaskTo(sessionId, containerId, index = -1) {
  if (!sessionId) return
  const order = {}
  for (const [key, ids] of Object.entries(aiTaskOrder.value || {})) {
    order[key] = (ids || []).filter((id) => id !== sessionId)
  }
  const target = Array.isArray(order[containerId]) ? order[containerId].slice() : []
  const at = index < 0 || index > target.length ? target.length : index
  target.splice(at, 0, sessionId)
  order[containerId] = target
  aiTaskOrder.value = order
}

// 从布局中彻底移除某个任务（任务被删除时调用）
function aiForgetTask(sessionId) {
  let changed = false
  const order = {}
  for (const [key, ids] of Object.entries(aiTaskOrder.value || {})) {
    const list = (ids || []).filter((id) => id !== sessionId)
    if (list.length !== (ids || []).length) changed = true
    order[key] = list
  }
  if (changed) {
    aiTaskOrder.value = order
    saveAITaskLayout()
  }
}

// ---------- 任务列表抽屉：增删与打开 ----------

// 新建抽屉并立即进入（抽屉只做分组，不新建会话）
async function createAITaskDrawer() {
  let value
  try {
    ;({ value } = await ElMessageBox.prompt('请输入抽屉名称', '新建抽屉', {
      confirmButtonText: '创建',
      cancelButtonText: '取消',
      inputValue: `抽屉 ${aiTaskDrawers.value.length + 1}`,
      inputValidator: (v) => ((v || '').trim() ? true : '名称不能为空'),
    }))
  } catch (e) {
    return // 取消或关闭
  }
  const name = String(value || '').trim()
  if (!name) return
  const id = `drw${Date.now()}${Math.random().toString(16).slice(2, 6)}`
  aiTaskDrawers.value = [...aiTaskDrawers.value, { id, name }]
  aiTaskOrder.value = { ...aiTaskOrder.value, [id]: [] }
  aiTaskDrawerId.value = id
  await saveAITaskLayout()
}

// 打开抽屉：右侧列出该抽屉内的任务
function openAITaskDrawer(id) {
  if (!id) return
  aiTaskDrawerId.value = id
}

// 返回任务列表根视图
function closeAITaskDrawer() {
  aiTaskDrawerId.value = ''
}

// 删除抽屉：抽屉内的任务回到根列表（不删除任务本身）
async function deleteAITaskDrawer(drawerId) {
  const drawer = aiTaskDrawers.value.find((d) => d.id === drawerId)
  if (!drawer) return
  try {
    await ElMessageBox.confirm(`确定删除抽屉「${drawer.name}」吗？抽屉内的任务会回到任务列表，不会被删除。`, '删除抽屉', {
      confirmButtonText: '删除',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  const order = {}
  for (const [key, ids] of Object.entries(aiTaskOrder.value || {})) order[key] = (ids || []).slice()
  const root = Array.isArray(order['']) ? order[''] : []
  for (const id of order[drawerId] || []) if (!root.includes(id)) root.push(id)
  order[''] = root
  delete order[drawerId]
  aiTaskOrder.value = order
  aiTaskDrawers.value = aiTaskDrawers.value.filter((d) => d.id !== drawerId)
  if (aiTaskDrawerId.value === drawerId) aiTaskDrawerId.value = ''
  await saveAITaskLayout()
}

// 把任务移出抽屉，回到根列表末尾
function removeAITaskFromDrawer(sessionId) {
  if (!sessionId) return
  aiMoveTaskTo(sessionId, '', -1)
  saveAITaskLayout()
}

// ---------- 任务列表：拖拽 ----------

// 拖拽中经过的元素 -> 放置目标：抽屉行整体作为容器，任务项按中点决定插入位置
function aiDropTargetAt(x, y) {
  const el = document.elementFromPoint(x, y)
  if (!el) return null
  const drawerRow = el.closest('[data-ai-drawer-id]')
  if (drawerRow) return { container: drawerRow.getAttribute('data-ai-drawer-id') || '', index: -1 }
  const item = el.closest('[data-ai-task-id]')
  const listEl = el.closest('[data-ai-task-list]')
  if (!listEl) return null
  const container = listEl.getAttribute('data-ai-task-list') || ''
  if (!item) return { container, index: -1 } // 空白区域：追加到容器末尾
  const dragId = aiTaskDrag.value ? aiTaskDrag.value.id : ''
  // 排除被拖项后再定位，插入下标即不会因移除自身而偏移
  const ids = Array.from(listEl.querySelectorAll('[data-ai-task-id]'))
    .map((n) => n.getAttribute('data-ai-task-id'))
    .filter((id) => id && id !== dragId)
  const idx = ids.indexOf(item.getAttribute('data-ai-task-id'))
  const rect = item.getBoundingClientRect()
  const before = y < rect.top + rect.height / 2
  return { container, index: before ? idx : idx + 1 }
}

// 清理拖拽监听与拖拽态
function aiTaskDragCleanup() {
  window.removeEventListener('pointermove', onAITaskPointerMove)
  window.removeEventListener('pointerup', onAITaskPointerUp)
  window.removeEventListener('pointercancel', onAITaskPointerUp)
  aiTaskDragStart = null
  aiTaskDrag.value = null
  aiTaskDragVisible.value = false
  if (aiTaskDragSuppressClick) {
    // 紧随 pointerup 的 click 需要被抑制；下一个事件循环恢复，避免误伤后续的普通点击
    setTimeout(() => {
      aiTaskDragSuppressClick = false
    }, 0)
  }
}

function onAITaskPointerDown(e, session) {
  if (e.button !== undefined && e.button !== 0) return
  aiTaskDragMoved = false
  aiTaskDragStart = { x: e.clientX, y: e.clientY, id: session.id, title: session.title || '未命名任务' }
  window.addEventListener('pointermove', onAITaskPointerMove)
  window.addEventListener('pointerup', onAITaskPointerUp)
  window.addEventListener('pointercancel', onAITaskPointerUp)
}

function onAITaskPointerMove(e) {
  if (!aiTaskDragStart) return
  if (!aiTaskDragVisible.value) {
    // 位移超过阈值即立刻进入拖拽态，无需等待；未超过则仍可能是普通点击
    if (
      Math.abs(e.clientX - aiTaskDragStart.x) <= AI_TASK_DRAG_TOLERANCE &&
      Math.abs(e.clientY - aiTaskDragStart.y) <= AI_TASK_DRAG_TOLERANCE
    ) {
      return
    }
    aiTaskDragVisible.value = true
    aiTaskDragSuppressClick = true
    aiTaskDrag.value = {
      id: aiTaskDragStart.id,
      title: aiTaskDragStart.title,
      x: e.clientX,
      y: e.clientY,
      overContainer: null,
      overIndex: -1,
    }
  }
  if (e.cancelable) e.preventDefault()
  aiTaskDragMoved = true
  const target = aiDropTargetAt(e.clientX, e.clientY)
  aiTaskDrag.value = {
    ...aiTaskDrag.value,
    x: e.clientX,
    y: e.clientY,
    overContainer: target ? target.container : null,
    overIndex: target ? target.index : -1,
  }
}

function onAITaskPointerUp() {
  const drag = aiTaskDrag.value
  const moved = aiTaskDragMoved
  aiTaskDragCleanup()
  if (drag && moved && drag.overContainer !== null) {
    aiMoveTaskTo(drag.id, drag.overContainer, drag.overIndex)
    saveAITaskLayout()
  }
}

// 点击任务项：拖拽刚结束时抑制这次 click，避免误切换任务
function onAITaskItemClick(session) {
  if (aiTaskDragSuppressClick) {
    aiTaskDragSuppressClick = false
    return
  }
  openAISession(session.id)
}

// 某任务项是否应显示「插入到此处之前 / 末尾」的落点提示
function aiTaskDropPos(containerId, renderedIndex, orderedList) {
  const drag = aiTaskDrag.value
  if (!drag || drag.overContainer !== containerId) return ''
  let before = 0
  let lastOther = -1
  let total = 0
  for (let i = 0; i < orderedList.length; i++) {
    const s = orderedList[i]
    if (!s || s.id === drag.id) continue
    if (i < renderedIndex) before++
    lastOther = i
    total++
  }
  if (drag.overIndex >= total) return renderedIndex === lastOther ? 'end' : ''
  return drag.overIndex === before ? 'before' : ''
}

// 进入 AI 模式：加载会话列表、智能体列表、内置技能清单与全局思考设置，并打开当前/首个会话
async function enterAIMode() {
  await Promise.all([refreshAISessions(), loadAITaskLayout(), loadAIAgents(), loadAIBuiltinSkills(), loadAIGlobalReasoning()])
  const cur = aiSessions.value.find((s) => s.id === aiSessionId.value)
  if (cur) {
    await openAISession(aiSessionId.value)
  } else if (aiSessions.value.length) {
    await openAISession(aiSessions.value[0].id)
  } else {
    aiSessionId.value = ''
    aiSession.value = null
    aiSessionUsage.value = null
    aiMessages.value = []
  }
}

// 刷新任务列表；尽量保持当前选中项
async function refreshAISessions() {
  try {
    const data = await apiPost({ type: 'list_ai_sessions', data: {} }, { noRetry: true })
    aiSessions.value = (data && data.list) || []
  } catch (e) {
    aiSessions.value = []
  }
}

// 刷新当前任务的「改动文件」列表（AI 本任务内编辑过的文件）
async function refreshAIChangedFiles() {
  const sid = aiSessionId.value
  if (!sid) {
    aiChangedFiles.value = []
    return
  }
  try {
    const data = await apiPost({ type: 'list_ai_file_changes', data: { session_id: sid } }, { noRetry: true })
    if (sid !== aiSessionId.value) return // 期间切换了任务，丢弃过期结果
    aiChangedFiles.value = data && data.status === 'ok' && Array.isArray(data.list) ? data.list : []
  } catch (e) {
    console.warn('加载改动文件列表失败:', e)
  }
}

// 动作名 -> 中文标签
function aiFileActionLabel(action) {
  switch (action) {
    case 'write': return '写入'
    case 'save': return '保存'
    case 'delete': return '删除'
    case 'rename': return '重命名'
    case 'move': return '移动'
    default: return action || '改动'
  }
}

// 驳回后收尾：清掉对应文件的改动行标注、重载打开的标签、刷新列表与文件树
function afterRevertFiles(paths) {
  const sid = aiSessionId.value
  const list = Array.isArray(paths) ? paths : []
  if (sid && list.length) {
    const next = { ...aiChangedLinesMap.value }
    for (const p of list) delete next[sid + '\u0000' + p]
    aiChangedLinesMap.value = next
  }
  clearChangedHighlight()
  for (const p of list) {
    clearContentCache(p)
    if (openTabs.value.some((t) => t.path === p)) {
      // 该文件已打开：重载驳回后的内容
      if (dicForm.value.path.trim() === p) loadDicContent(p)
    } else {
      // 驳回 AI 新建的文件会将其删除，关闭可能残留的标签
      dropTabsUnder(p, false)
    }
  }
  loadDicDir(dicBrowseDir.value)
  refreshAIChangedFiles()
  applyChangedHighlight()
}

// 驳回单个文件：恢复到本任务改动前的内容
async function revertAIFile(path) {
  const sid = aiSessionId.value
  if (!sid || !path) return
  try {
    await ElMessageBox.confirm(`确定驳回 ${path} 的改动、恢复到本任务改动前的内容吗？`, '驳回改动', {
      confirmButtonText: '驳回',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  try {
    const data = await apiPost({ type: 'revert_ai_file_changes', data: { session_id: sid, path } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '驳回失败')
    afterRevertFiles([path])
    ElMessage.success('已驳回 ' + path)
  } catch (e) {
    ElMessage.error(e.message || '驳回失败')
  }
}

// 驳回本任务改动过的全部文件（恢复到改动前）
async function revertAIAllFiles() {
  const sid = aiSessionId.value
  if (!sid || !aiChangedFiles.value.length) return
  try {
    await ElMessageBox.confirm(`确定驳回本任务改动过的全部 ${aiChangedFiles.value.length} 个文件吗？`, '全部驳回', {
      confirmButtonText: '全部驳回',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  const paths = aiChangedFiles.value.map((f) => f.path)
  try {
    const data = await apiPost({ type: 'revert_ai_file_changes', data: { session_id: sid } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '驳回失败')
    afterRevertFiles(paths)
    const fails = Array.isArray(data.fails) ? data.fails : []
    if (fails.length) {
      ElMessage.warning(`已驳回 ${data.reverted_count} 个文件，${fails.length} 个失败`)
    } else {
      ElMessage.success(`已驳回 ${data.reverted_count} 个文件`)
    }
  } catch (e) {
    ElMessage.error(e.message || '驳回失败')
  }
}

// 确认后收尾：清掉对应文件的改动行标注（磁盘内容不变，无需重载），并刷新待确认列表
function afterConfirmFiles(paths) {
  const sid = aiSessionId.value
  const list = Array.isArray(paths) ? paths : []
  if (sid && list.length) {
    const next = { ...aiChangedLinesMap.value }
    for (const p of list) delete next[sid + '\u0000' + p]
    aiChangedLinesMap.value = next
  }
  applyChangedHighlight()
  refreshAIChangedFiles()
}

// 确认单个文件改动无误：接受该改动并移出待确认列表
async function confirmAIFile(path) {
  const sid = aiSessionId.value
  if (!sid || !path) return
  try {
    const data = await apiPost({ type: 'confirm_ai_file_changes', data: { session_id: sid, path } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '确认失败')
    afterConfirmFiles([path])
    ElMessage.success('已确认 ' + path)
  } catch (e) {
    ElMessage.error(e.message || '确认失败')
  }
}

// 一键确认本任务全部改动无误
async function confirmAIAllFiles() {
  const sid = aiSessionId.value
  if (!sid || !aiChangedFiles.value.length) return
  const paths = aiChangedFiles.value.map((f) => f.path)
  try {
    const data = await apiPost({ type: 'confirm_ai_file_changes', data: { session_id: sid } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '确认失败')
    afterConfirmFiles(paths)
    ElMessage.success(`已确认 ${data.confirmed_count} 个文件`)
  } catch (e) {
    ElMessage.error(e.message || '确认失败')
  }
}

// 打开改动文件：新增/切换到对应标签（内容与改动行标注由 path watch → loadDicContent 统一刷新）
function openChangedFile(path) {
  const p = String(path || '').trim()
  if (!p) return
  const same = dicForm.value.path.trim() === p
  openTab(p)
  // 已停留在该文件时 path 不变、不会触发 watch，需手动重刷标注
  if (same) applyChangedHighlight()
}

// 打开指定任务，加载其消息与记忆
async function openAISession(id) {
  if (!id) return
  try {
    const data = await apiPost({ type: 'get_ai_session', data: { id } }, { noRetry: true })
    if (!data || data.status !== 'ok' || !data.session) throw new Error((data && data.error) || '加载任务失败')
    aiSessionId.value = id
    aiSession.value = data.session
    aiSessionUsage.value = data.usage || null
    aiMessages.value = (data.session.messages || []).map(normalizeAIMsg)
    // 切回正在生成的任务：把尚未落库的流式占位消息接回视图，思考与增量得以继续展示
    if (aiStreamSessionId.value === id && aiStreamMsgs) {
      // 后端也会把生成中的内容写成草稿消息，本地已有实时占位消息时丢弃草稿，避免重复展示
      aiMessages.value = aiMessages.value.filter((m) => !m.draft)
      const live = aiStreamMsgs.find((m) => m.streamId && m.streamId === aiStreamId.value)
      if (live && !aiMessages.value.some((m) => m.streamId === live.streamId)) {
        aiMessages.value.push(live)
      }
    }
    aiEditingIndex.value = -1
    await loadAIPendingApprovals(id)
    // 加载本任务改动过的文件列表，并按新任务刷新编辑器改动行标注
    await refreshAIChangedFiles()
    applyChangedHighlight()
    // 切到仍在生成的任务（刷新后尤其常见）：进入恢复轮询，继续展示「思考中」与计时
    maybeResumeAIGeneration()
    scrollAIToBottom()
  } catch (e) {
    ElMessage.error(e.message || '加载任务失败')
  }
}

// 新建任务并切换过去；若已存在空白任务（尚无任何消息）则直接复用，避免反复堆积空任务
// agentID 指定新任务选用的智能体，缺省时沿用当前任务的智能体
async function createAISession(title, agentID) {
  try {
    // 先取最新列表，确保「是否已有空白任务」的判断准确
    await refreshAISessions()
    const blank = aiSessions.value.find((s) => !s.message_count)
    if (blank) {
      await openAISession(blank.id)
      // 复用空白任务时同样要套用调用方指定的智能体，否则「新建即选定」会被静默丢掉
      const want = String(agentID || '')
      const cur = String((aiSession.value && aiSession.value.agent_id) || '')
      if (want && want !== cur) await switchAIAgent({ id: want })
      return aiSession.value
    }
    const agent = agentID || (currentAgent.value ? currentAgent.value.id : '')
    const data = await apiPost(
      {
        type: 'create_ai_session',
        data: { title: typeof title === 'string' ? title : '', dic_path: dicForm.value.path.trim(), agent_id: agent },
      },
      { noRetry: true }
    )
    if (!data || data.status !== 'ok' || !data.session) throw new Error((data && data.error) || '新建任务失败')
    await refreshAISessions()
    aiEditingIndex.value = -1
    aiSessionId.value = data.session.id
    // 新任务置于任务列表最前，避免分组后新任务落在折叠区域下方不易发现
    aiMoveTaskTo(data.session.id, '', 0)
    saveAITaskLayout()
    aiSession.value = data.session
    aiSessionUsage.value = null
    aiMessages.value = []
    aiApprovals.value = []
    // 新任务尚无改动文件
    aiChangedFiles.value = []
    clearChangedHighlight()
    return data.session
  } catch (e) {
    ElMessage.error(e.message || '新建任务失败')
    return null
  }
}

// 删除任务
async function deleteAISession(id) {
  if (!id) return
  try {
    await ElMessageBox.confirm('确定删除该任务吗？其对话与记忆将一并删除，且不可恢复。', '删除任务', {
      confirmButtonText: '删除',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  try {
    await apiPost({ type: 'delete_ai_session', data: { id } }, { noRetry: true })
    if (aiSessionId.value === id) {
      aiSessionId.value = ''
      aiSession.value = null
      aiSessionUsage.value = null
      aiMessages.value = []
      aiApprovals.value = []
      // 任务已删除，其改动文件记录与标注一并清除
      aiChangedFiles.value = []
      clearChangedHighlight()
    }
    await refreshAISessions()
    // 任务已不存在，从抽屉布局中一并移除，避免残留无效条目
    aiForgetTask(id)
    // 同步刷新智能体列表，保证新任务的智能体名能正确展示
    await loadAIAgents()
    if (!aiSessionId.value && aiSessions.value.length) await openAISession(aiSessions.value[0].id)
    ElMessage.success('任务已删除')
    aiSettingsVisible.value = false
  } catch (e) {
    ElMessage.error(e.message || '删除任务失败')
  }
}

// 打开任务设置弹窗（回填当前任务配置）
function openAISettings() {
  const s = aiSession.value
  if (!s) {
    ElMessage.info('请先新建或选择一个任务')
    return
  }
  aiSettingsForm.value = {
    title: s.title || '',
    dic_path: s.dic_path || '',
    model: s.model || '',
    context_mode: s.context_mode || 'auto',
    permission_mode: s.permission_mode || 'auto',
    auto_continue: !!s.auto_continue,
    auto_continue_max: Number(s.auto_continue_max) > 0 ? Math.floor(Number(s.auto_continue_max)) : 0,
    memory: s.memory || '',
    reasoning_mode: s.reasoning_mode || 'inherit',
    reasoning_effort: s.reasoning_effort || '',
  }
  aiSettingsVisible.value = true
}

// 保存任务设置（标题、关联词库、模型、工具权限、上下文策略、记忆）
async function saveAISessionSettings() {
  const id = aiSessionId.value
  if (!id) return
  try {
    const f = aiSettingsForm.value
    const data = await apiPost(
      {
        type: 'save_ai_session',
        data: {
          id,
          title: f.title,
          dic_path: f.dic_path,
          model: f.model,
          context_mode: f.context_mode,
          permission_mode: f.permission_mode,
          auto_continue: !!f.auto_continue,
          auto_continue_max: Number(f.auto_continue_max) > 0 ? Math.floor(Number(f.auto_continue_max)) : 0,
          memory: f.memory,
          reasoning_mode: f.reasoning_mode,
          reasoning_effort: f.reasoning_effort,
        },
      },
      { noRetry: true }
    )
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '保存失败')
    await refreshAISessions()
    await openAISession(id)
    aiSettingsVisible.value = false
    ElMessage.success('任务设置已保存')
  } catch (e) {
    ElMessage.error(e.message || '保存失败')
  }
}

// 手动触发记忆压缩（把较早消息交给 AI 归纳为任务记忆；原文仍保留在会话中）
async function aiCompressNow() {
  const id = aiSessionId.value
  if (!id || aiCompressing.value) return
  aiCompressing.value = true
  try {
    const data = await apiPost({ type: 'compress_ai_session', data: { id } }, { noRetry: true, timeout: 180000 })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '压缩失败')
    aiSettingsForm.value.memory = data.memory || ''
    if (data.compressed) {
      await openAISession(id)
      ElMessage.success(`已将较早的 ${data.compacted_up_to || 0} 条对话折叠进任务记忆`)
    } else {
      ElMessage.info('较早对话已在任务记忆中，暂无需压缩')
    }
  } catch (e) {
    ElMessage.error(e.message || '压缩失败')
  } finally {
    aiCompressing.value = false
  }
}

// 导出全部任务（JSON，可再次导入）
async function aiExportAll() {
  try {
    const data = await apiPost({ type: 'export_ai_sessions', data: {} }, { noRetry: true })
    if (!data || data.status !== 'ok' || !data.data) throw new Error((data && data.error) || '导出失败')
    downloadTextFile(data.data, `nebula-ai-tasks-${aiDateStamp()}.json`, 'application/json')
    ElMessage.success('已导出全部任务')
  } catch (e) {
    ElMessage.error(e.message || '导出失败')
  }
}

// 导出当前对话为可读的 Markdown
function aiExportMarkdown() {
  const s = aiSession.value
  if (!s) return
  const lines = [`# ${s.title || 'AI 任务'}`, '']
  if (s.dic_path) lines.push(`- 关联词库：${s.dic_path}`)
  lines.push(`- 导出时间：${new Date().toLocaleString()}`, '')
  if (s.memory) lines.push('## 任务记忆', '', s.memory, '')
  lines.push('## 对话记录', '')
  ;(aiMessages.value || []).forEach((m) => {
    lines.push(m.role === 'user' ? '**用户**' : '**AI**', '', m.content || '', '')
  })
  downloadTextFile(lines.join('\n'), `${(s.title || 'AI任务').replace(/[\\/:*?"<>|]/g, '_')}-${aiDateStamp()}.md`, 'text/markdown')
  ElMessage.success('已导出当前对话')
}

// 触发导入文件选择
function aiTriggerImport() {
  const el = aiImportInputEl.value
  if (el) {
    el.value = ''
    el.click()
  }
}

// 读取导入文件并提交（统一分配新 ID，不会覆盖现有任务）
async function aiOnImportFile(e) {
  const file = e.target.files && e.target.files[0]
  if (!file) return
  try {
    const text = await file.text()
    const data = await apiPost({ type: 'import_ai_sessions', data: { data: text } }, { noRetry: true })
    if (!data || data.status !== 'ok') throw new Error((data && data.error) || '导入失败')
    await refreshAISessions()
    ElMessage.success(`已导入 ${data.count || 0} 个任务`)
  } catch (err) {
    ElMessage.error(err.message || '导入失败')
  }
}

// 生成文件名用的时间戳
function aiDateStamp() {
  const d = new Date()
  const p = (n) => String(n).padStart(2, '0')
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}`
}

// 触发浏览器下载文本文件
function downloadTextFile(text, filename, type) {
  const url = URL.createObjectURL(new Blob([text], { type: type || 'text/plain;charset=utf-8' }))
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  document.body.appendChild(a)
  a.click()
  document.body.removeChild(a)
  URL.revokeObjectURL(url)
}

// 清空当前任务的消息与记忆（保留任务本身）
async function clearAIChat() {
  const id = aiSessionId.value
  if (!id) {
    aiMessages.value = []
    return
  }
  try {
    await apiPost({ type: 'clear_ai_session', data: { id } }, { noRetry: true })
    aiMessages.value = []
    aiApprovals.value = []
    aiEditingIndex.value = -1
    if (aiSession.value) aiSession.value.memory = ''
    await refreshAISessions()
  } catch (e) {
    ElMessage.error(e.message || '清空失败')
  }
}

function scrollAIToBottom() {
  nextTick(() => {
    const el = aiListEl.value
    if (!el) return
    el.scrollTop = el.scrollHeight
    // 思考内容超出自身高度后会出现内部滚动条：生成中让它实时跟随到底部，始终显示最新思考
    const reasoning = el.querySelector('.ai-reasoning .is-streaming')
    if (reasoning) reasoning.scrollTop = reasoning.scrollHeight
  })
}

// 超长内容截断，避免把整个大词库塞进请求
function clipAIText(s, max) {
  const str = String(s || '')
  return str.length > max ? str.slice(0, max) + '\n...(内容过长已截断)' : str
}

// 汇总当前编译/运行诊断文本（作为 AI 上下文）
function dicDiagnosticsText() {
  const list = Array.isArray(activeDiagnostics.value) ? activeDiagnostics.value : []
  const lines = list.filter(Boolean).map((w) => {
    const level = w.level === 'error' ? '错误' : '警告'
    return `第 ${w.line} 行 [${level}] ${w.text}`
  })
  if (activeRuntimeErrorLine.value) {
    lines.push(`运行错误发生在第 ${activeRuntimeErrorLine.value} 行`)
  }
  return lines.join('\n')
}

// 构造当前词库上下文（文件、诊断、代码），每次请求现取，保证与编辑器一致
function dicAIContext() {
  const path = dicForm.value.path.trim() || '未命名.n'
  const parts = [`当前词库文件：${path}`]
  const diag = dicDiagnosticsText()
  if (diag) parts.push(`编译/运行诊断：\n${diag}`)
  parts.push('当前词库代码：\n```\n' + clipAIText(dicContent.value, 30000) + '\n```')
  return parts.join('\n\n')
}

// 上下文「按需附带」策略：always 每轮附带；never 从不附带；auto 仅首轮/有诊断/涉及代码时附带
function shouldAttachAIContext(text) {
  const mode = (aiSession.value && aiSession.value.context_mode) || 'auto'
  if (mode === 'never') return false
  if (mode === 'always') return true
  // 任务已绑定当前词库：默认附带，避免模型看不到当前文件而四处 list/search
  if (String((aiSession.value && aiSession.value.dic_path) || '').trim()) return true
  const userTurns = aiMessages.value.filter((m) => m.role === 'user').length
  if (userTurns <= 1) return true
  if (hasDiagnostics.value) return true
  return /代码|函数|修复|错误|报错|警告|优化|重构|实现|语法|词库|运行|变量|报错/.test(String(text || ''))
}

// 从 AI 回复中提取首个代码块，供「插入 / 替换」使用
function extractAICode(text) {
  const m = String(text || '').match(/```[a-zA-Z0-9_-]*\n([\s\S]*?)```/)
  return m ? m[1].replace(/\s+$/, '') : ''
}

// 进入编辑重发：把该条用户消息回填到输入框，发送时先截断其后内容
function editAIMessage(idx) {
  const msg = aiMessages.value[idx]
  // 只拦「当前任务正在生成」：其它任务在生成与本任务的编辑重发无关
  if (!msg || msg.role !== 'user' || aiBusyInCurrentSession.value) return
  aiInput.value = msg.content
  // 该条消息附带的图片一并带回输入框，重发时不丢图
  aiInputImages.value = (msg.images || []).slice()
  aiEditingIndex.value = idx
}

function cancelAIEdit() {
  aiEditingIndex.value = -1
  aiInput.value = ''
  aiInputImages.value = []
}

// 重试：丢弃该条 AI 回复起的消息，基于此前的用户消息重新生成
async function retryAIMessage(idx) {
  // 同上：只拦当前任务自身正在生成的情况
  if (aiBusyInCurrentSession.value || !aiSessionId.value) return
  const msg = aiMessages.value[idx]
  if (!msg) return
  const keep = msg.role === 'assistant' ? idx : idx + 1
  aiLoading.value = true
  try {
    await apiPost({ type: 'truncate_ai_messages', data: { id: aiSessionId.value, keep } }, { noRetry: true })
    aiMessages.value = aiMessages.value.slice(0, keep)
    scrollAIToBottom()
    // 用被重试的那条用户消息文本参与判定，保证与「直接发送」附带上下文的策略一致
    const lastUser = [...aiMessages.value].reverse().find((m) => m.role === 'user')
    const payload = { session_id: aiSessionId.value }
    if (shouldAttachAIContext(lastUser ? lastUser.content : '')) payload.context = dicAIContext()
    await postAIChatStream(payload)
  } catch (e) {
    aiMessages.value.push({ role: 'assistant', content: e.message || 'AI 请求失败', error: true, time: Math.floor(Date.now() / 1000) })
  } finally {
    // 连接断开已转轮询恢复时，忙碌态交由 startAIResumeWatch 收尾时统一 finishAIBusy；
    // 自动继续已在上一轮收尾的同一批微任务里接续发起新流（aiStreamId 已易主）时不能清扫，
    // 否则新生成会丢掉「终止」入口：按钮退回「发送」且点了也无法取消
    if (!aiResumeSessionId && !aiStreamId.value) {
      clearAIWaitState()
      finishAIBusy()
    }
    scrollAIToBottom()
  }
}

// 用后端返回的会话快照刷新界面（消息、记忆）
// streamId 非空时，把流式占位消息上的思考链与耗时迁移到刷新后的最后一条 AI 消息
function applyAIChatResult(data, streamId, ownerId) {
  // 流式结果只写回其所属任务：切走后到达的响应不得覆盖当前任务视图（切回时由后端快照恢复）。
  // 归属以发起时记录的任务为准——全局 aiStreamSessionId 可能已被别的流或恢复轮询改指
  const owner = ownerId || aiStreamSessionId.value
  if (owner && owner !== aiSessionId.value) return
  const streamed = streamId ? findAIStreamMsg(streamId) : null
  // ai_stream_end 推送与本次响应存在竞态，耗时可能在收到响应时尚未写入，这里用时间戳兜底
  const streamMeta = streamed && {
    reasoning: streamed.reasoning,
    reasoningMs:
      streamed.reasoningMs ||
      (streamed.reasoningAt ? (streamed.reasoningEndAt || Date.now()) - streamed.reasoningAt : 0),
    elapsedMs: streamed.elapsedMs || (aiStreamStartAt ? Date.now() - aiStreamStartAt : 0),
  }
  if (data.session) {
    // 后端可能已自行接续下一轮（本轮响应与下一轮的推送存在竞态）：保留后台流的占位消息，
    // 否则新流的增量会因为找不到占位消息而全部丢失（页面自己发起的流由本轮快照覆盖，无需保留）
    const live =
      aiAdoptedStreamId && aiAdoptedStreamId === aiStreamId.value
        ? aiMessages.value.find((m) => m.streamId && m.streamId === aiAdoptedStreamId)
        : null
    aiSession.value = data.session
    aiSessionUsage.value = data.usage || null
    let msgs = (data.session.messages || []).map(normalizeAIMsg)
    if (live) {
      // 快照可能已包含这一轮的草稿占位（后端落盘时间早于本响应的取快照时点）：实时增量已在渲染，去掉草稿避免重复
      if (msgs.length && msgs[msgs.length - 1].role === 'assistant' && msgs[msgs.length - 1].draft) {
        msgs = msgs.slice(0, -1)
      }
      msgs.push(live)
    }
    aiMessages.value = msgs
    // 思维链不写入任务历史（不持久化），仅挂到本轮最后一条 AI 消息上展示
    const reasoning = (streamMeta && streamMeta.reasoning) || data.reasoning
    if (reasoning) {
      for (let i = aiMessages.value.length - 1; i >= 0; i--) {
        const m = aiMessages.value[i]
        if (m.role === 'assistant') {
          // 思考内容按空行还原成多块（默认折叠），刷新后块边界不丢
          aiSetReasoning(m, reasoning)
          // 本轮本地实测的耗时优先；缺失时沿用后端持久化的耗时，刷新后不丢
          m.reasoningMs = (streamMeta && streamMeta.reasoningMs) || m.reasoningMs || 0
          m.elapsedMs = (streamMeta && streamMeta.elapsedMs) || m.elapsedMs || 0
          break
        }
      }
    }
  } else if (data.content) {
    const m = { role: 'assistant', content: data.content, code: data.code || '', time: Math.floor(Date.now() / 1000) }
    aiSetReasoning(m, data.reasoning || '')
    aiMessages.value.push(m)
  }
}

// 判断助手消息是否为「达到轮数/时间上限、可回复「继续」接着处理」的收尾提示
function aiHasContinueHint(msg) {
  if (!msg || msg.role !== 'assistant') return false
  const c = String(msg.content || '')
  return c.includes('回复「继续」') || c.includes('已达到轮数/时间上限')
}

// 自动续跑已改为后端驱动（命中收尾提示时由后端直接发起下一轮），
// 不再依赖页面存活；前端只负责接管并展示后端自行发起的流

// 输入框快捷键：回车直接发送，Ctrl/Cmd+Enter 换行（便于输入多行内容）
function onAIComposerKeydown(e) {
  if (e.key !== 'Enter') return
  // 带 Ctrl/Cmd 的回车交给默认行为：插入换行
  if (e.ctrlKey || e.metaKey) return
  // 中文输入法组词中，回车用于选词，不触发发送
  if (e.isComposing) return
  e.preventDefault()
  sendAIMessage()
}

async function sendAIMessage(preset) {
  // 只拦「当前任务正在生成」：其它任务在生成时本任务照样可以发（后端各流互不影响）
  if (aiBusyInCurrentSession.value || aiStopping.value) return
  const text = (typeof preset === 'string' ? preset : aiInput.value).trim()
  // 预设指令（如「继续」）不携带输入框里暂存的图片；手动发送时允许「只有图片没有文字」
  const images = typeof preset === 'string' ? [] : aiInputImages.value.slice()
  if (!text && !images.length) return
  if (!dicForm.value.path.trim()) {
    ElMessage.warning('请先打开词库文件')
    return
  }
  let sess = aiSession.value
  try {
    // 编辑重发：先截断该条及之后的消息
    if (aiEditingIndex.value >= 0 && sess) {
      await apiPost(
        { type: 'truncate_ai_messages', data: { id: sess.id, keep: aiEditingIndex.value } },
        { noRetry: true }
      )
      aiMessages.value = aiMessages.value.slice(0, aiEditingIndex.value)
      aiEditingIndex.value = -1
    }
    // 尚无任务时自动创建一个（标题取首条消息，只有图片时用「图片消息」）
    if (!sess) {
      sess = await createAISession((text || '图片消息').slice(0, 20))
      if (!sess) return
    }
  } catch (e) {
    ElMessage.error(e.message || '操作失败')
    return
  }
  const attachContext = shouldAttachAIContext(text)
  aiInput.value = ''
  aiInputImages.value = []
  aiMessages.value.push({ role: 'user', content: text, images, time: Math.floor(Date.now() / 1000) })
  aiLoading.value = true
  scrollAIToBottom()
  try {
    const payload = { session_id: sess.id, message: text }
    if (images.length) payload.images = images
    if (attachContext) payload.context = dicAIContext()
    const data = await postAIChatStream(payload)
    if (data) refreshAISessions()
  } catch (e) {
    aiMessages.value.push({ role: 'assistant', content: e.message || 'AI 请求失败', error: true, time: Math.floor(Date.now() / 1000) })
  } finally {
    // 连接断开已转轮询恢复时，忙碌态交由 startAIResumeWatch 收尾时统一 finishAIBusy；
    // 自动继续已在上一轮收尾的同一批微任务里接续发起新流（aiStreamId 已易主）时不能清扫，
    // 否则新生成会丢掉「终止」入口：按钮退回「发送」且点了也无法取消
    if (!aiResumeSessionId && !aiStreamId.value) {
      clearAIWaitState()
      finishAIBusy()
    }
    scrollAIToBottom()
  }
}

// 星标「优化输出」：把输入框内容交给 AI 润色优化，并用优化结果替换输入框内容（不改动对话与词库）
async function optimizeAIInput() {
  if (aiOptimizing.value) return
  const draft = aiInput.value.trim()
  if (!draft) {
    ElMessage.warning('请先在输入框写下需要优化的内容')
    return
  }
  aiOptimizing.value = true
  try {
    // 走无状态单轮对话：不写入任务历史，纯做一次改写
    const res = await apiPost(
      {
        type: 'ai_chat',
        data: {
          system:
            '你是中文写作与 Nebula 词库开发助手。请在不改变原意的前提下优化用户给出的内容，使其更准确、清晰、规范；' +
            '若内容属于 Nebula 词库代码，请同时遵循词库最佳实践（主动执行入口写 [f]main，功能触发词按语义命名）。' +
            '只输出优化后的完整结果，不要输出任何解释、说明或 Markdown 代码围栏。',
          messages: [{ role: 'user', content: draft }],
        },
      },
      { noRetry: true, timeout: 300000 }
    )
    if (!res || res.status !== 'ok' || !String(res.content || '').trim()) {
      throw new Error((res && res.error) || 'AI 未返回优化结果')
    }
    let out = String(res.content).trim()
    // 兜底去掉整体包裹的 Markdown 代码围栏
    const fence = out.match(/^```[a-zA-Z0-9_-]*\n([\s\S]*?)\n?```$/)
    if (fence) out = fence[1].trim()
    aiInput.value = out
    ElMessage.success('已优化并替换输入框内容')
  } catch (e) {
    ElMessage.error((e && e.message) || '优化失败')
  } finally {
    aiOptimizing.value = false
  }
}
/* ================= 切换词库时重新加载内容 ================= */
// 当前文件变化时重新读取内容与诊断，保证 AI 上下文始终对应当前文件
watch(
  () => dicForm.value.path,
  (path) => {
    // 归一化路径：去掉首尾空格，避免缓存/历史键与保存路径不一致
    const p = (path || '').trim()
    // 切换词库前保存上一个词库的光标与滚动位置
    if (lastActivePath && lastActivePath !== p) {
      persistViewState(lastActivePath)
    }
    lastActivePath = p
    if (p !== path) {
      dicForm.value.path = p
      return
    }
    if (p) {
      // 确保该文件已在标签栏打开
      if (!openTabs.value.some((t) => t.path === p)) {
        openTabs.value.push({ path: p, dirty: false })
      }
      loadDicContent(p)
      // 记住当前打开的标签页到后端（四个开发工具页共用）
      persistTabs()
      // 同步新标签的修改标记（内容加载可能不改变 contentDirty 值，需手动对齐）
      const tab = openTabs.value.find((t) => t.path === p)
      if (tab) tab.dirty = contentDirty.value
      // 切换词库后清除上次结果与诊断（诊断按文件隔离，避免串到新文件）
      result.value = null
      runError.value = ''
      runWarnings.value = []
      resetDiagnostics()
      // 标签过多时把激活标签滚动到可视区域
      scrollActiveTabIntoView()
    } else {
      // 关闭全部标签：清空编辑器与历史
      setEditorValue('')
      contentDirty.value = false
      history = { stack: [''], index: 0 }
      updateUndoState()
      result.value = null
      runError.value = ''
      runWarnings.value = []
      resetDiagnostics()
    }
  }
)

// 切换任务时采用该任务关联的词库作为当前文件（首次进入页面时以共享的当前文件为准）
let aiSessionReady = false
watch(aiSession, (s) => {
  if (!aiSessionReady) return
  const p = ((s && s.dic_path) || '').trim()
  if (p && p !== dicForm.value.path.trim()) openTab(p)
})

// 收起运行结果条
function clearAIRunResult() {
  result.value = null
  runError.value = ''
  runWarnings.value = []
}

/* ================= 生命周期 ================= */
onMounted(async () => {
  // 初始化编辑器所需的运行配置与函数表，并在 DOM 就绪后创建 Monaco 编辑器
  loadConfig()
  loadDicFuncs()
  createEditor()
  // 订阅删除操作确认推送（词库运行中后端请求删除文件 / 文件夹时弹窗）
  offDeleteConfirmPush = onPush(handleDeleteConfirmPush)
  // 触摸图片外区域时隐藏「复制图片」按钮
  document.addEventListener('touchstart', onDocTouchStart, { passive: true })
  // 先恢复共享的标签列表与当前文件（四个开发工具页共用）
  const shared = await ensureLoaded()
  openTabs.value = shared.tabs.map((p) => ({ path: p, dirty: false }))
  if (shared.path) {
    if (!openTabs.value.some((t) => t.path === shared.path)) {
      openTabs.value.push({ path: shared.path, dirty: false })
    }
    dicForm.value.path = shared.path
  }
  loadDicDir(dicBrowseDir.value)
  initAIVoice()
  offAIStreamPush = onPush(handleAIStreamPush)
  offAIToolApprovalPush = onPush(handleAIToolApprovalPush)
  offAIFileChangedPush = onPush(handleAIFileChangedPush)
  offAIFileDiffPush = onPush(handleAIFileDiffPush)
  await enterAIMode()
  aiSessionReady = true
  // 共享里没有当前文件时，沿用当前任务关联的词库
  const sessionPath = ((aiSession.value && aiSession.value.dic_path) || '').trim()
  if (!dicForm.value.path.trim() && sessionPath) openTab(sessionPath)
  // 仅手机端默认折叠变量区域；电脑端保持展开显示
  if (isMobile.value) {
    varsCollapsed.value = true
    // 内容区高度置 0，避免折叠状态下内容撑开面板
    if (varsBodyEl.value) varsBodyEl.value.style.height = '0px'
  }
})

onBeforeUnmount(() => {
  document.removeEventListener('touchstart', onDocTouchStart)
  aiTaskDragCleanup()
  clearTimeout(historyTimer)
  clearTimeout(autoSaveTimer)
  // 立即落定编辑位置与待写入历史，避免退出丢失
  flushViewState()
  flushPendingHistory()
  if (offDeleteConfirmPush) {
    offDeleteConfirmPush()
    offDeleteConfirmPush = null
  }
  disposeEditor()
  if (offAIStreamPush) offAIStreamPush()
  if (offAIToolApprovalPush) offAIToolApprovalPush()
  if (offAIFileChangedPush) offAIFileChangedPush()
  if (offAIFileDiffPush) offAIFileDiffPush()
  stopAIStreamTimer()
  stopAIResumeWatch()
  if (aiVoiceRecognition) {
    try {
      aiVoiceRecognition.abort()
    } catch (e) {
      /* 忽略 */
    }
    aiVoiceRecognition = null
  }
})
</script>

<template>
  <div class="page">
    <div class="page-header page-header-flex">
      <div class="page-header-actions">
        <!-- 左侧：与词库调试页一致的运行 / 高亮 / 无视警告 / 变量入口 -->
        <ElButton :icon="Setting" text title="运行配置" @click="configVisible = true" />
        <ElButton :icon="Brush" text title="高亮配置" @click="openHighlightConfig" />
        <ElButton :icon="Warning" text title="已无视的警告" @click="openIgnoredDialog" />
        <ElButton :icon="Expand" text title="查看变量" @click="varsDialogVisible = true" />
        <span v-if="diagnosticsCount" class="ai-chat-diag" title="当前文件的编译 / 运行诊断数量">
          <el-icon><Warning /></el-icon>
          {{ diagnosticsCount }}
        </span>
        <!-- 右侧操作区：内容状态 + 移动端撤销/重做 + 格式化 + 保存词库 + 运行 -->
        <span class="header-right-actions">
          <span v-if="contentDirty" class="dirty-tip">内容已修改，运行前将自动保存</span>
          <ElButton v-if="isMobile" :icon="ArrowLeftBold" :disabled="!canUndo" @click="undoContent">
            上一步
          </ElButton>
          <ElButton v-if="isMobile" :icon="ArrowRightBold" :disabled="!canRedo" @click="redoContent">
            下一步
          </ElButton>
          <ElButton
            v-if="hasOpenFile"
            :icon="MagicStick"
            :title="isWebDic ? '格式化网页词库（缩进 HTML 结构与执行块正文）' : '格式化词库（自动缩进块结构）'"
            @click="formatContent"
          >
            格式化
          </ElButton>
          <!-- 实时保存开启时由编辑自动写盘，隐藏手动保存按钮；未打开文件时同样隐藏 -->
          <ElButton
            v-if="!autoSave && hasOpenFile"
            type="success"
            :icon="DocumentChecked"
            :loading="saving"
            @click="saveContent"
          >
            保存词库
          </ElButton>
          <ElButton
            v-if="hasOpenFile"
            class="run-btn"
            type="primary"
            :icon="VideoPlay"
            :loading="running"
            title="运行词库"
            @click="runDic"
          >运行</ElButton>
        </span>
      </div>
    </div>

    <!-- 已打开文件标签：与词库调试 / 积木编程 / 沙箱测试共用同一份标签状态 -->
    <div ref="dicTabsEl" class="dic-tabs">
      <div
        v-for="tab in openTabs"
        :key="tab.path"
        class="dic-tab"
        :class="{
          active: tab.path === dicForm.path.trim(),
          'tab-drop-before': tabDropTarget === tab.path && !tabDropAfter,
          'tab-drop-after': tabDropTarget === tab.path && tabDropAfter,
        }"
        :title="tab.path"
        draggable="true"
        @click="switchTab(tab.path)"
        @dragstart="onTabDragStart(tab.path, $event)"
        @dragover="onTabDragOver(tab.path, $event)"
        @drop="onTabDrop(tab.path, $event)"
        @dragend="resetTabDrag"
      >
        <span class="dic-tab-name">{{ tabLabel(tab.path) }}</span>
        <span v-if="tab.dirty" class="dic-tab-dirty" title="有未保存的修改" />
        <el-icon class="dic-tab-close" @click.stop="closeTab(tab.path)">
          <Close />
        </el-icon>
      </div>
      <div class="dic-tab-add" @click="openFileDialog">
        <el-icon><Plus /></el-icon>
        <span>打开</span>
      </div>
    </div>

    <div class="editor-vars-layout has-ai">

        <!-- 编辑器列（Monaco 编辑器 + 运行输出区）：视觉上排在右侧，位置由 .has-ai 的 order 决定 -->
        <div class="editor-col">
          <div ref="editorEl" class="dic-editor" />

          <!-- 运行输出（编辑器下方，高度由顶部拖拽条调整） -->
          <div class="output-zone" :style="outputZoneStyle">
            <!-- 顶部拖拽条：上下拖动调整输出区高度（移动端由媒体查询自适应，不显示） -->
            <div
              v-if="!isMobile"
              class="output-resizer"
              :class="{ active: outputResizing }"
              @pointerdown="startOutputResize"
              @pointermove="onOutputResizeMove"
              @pointerup="stopOutputResize"
              @pointercancel="stopOutputResize"
            />
            <!-- 面板头部：页签（问题 / 输出 / 预览）与右侧操作 -->
            <div class="output-tabs">
              <div
                class="output-tab"
                :class="{ active: outputTab === 'problems' }"
                @click="outputTab = 'problems'"
              >
                问题
                <span
                  v-if="panelProblems.length"
                  class="output-tab-badge"
                  :class="{ 'is-error': panelErrorCount > 0 }"
                >{{ panelProblems.length }}</span>
              </div>
              <div
                class="output-tab"
                :class="{ active: outputTab === 'output' }"
                @click="outputTab = 'output'"
              >输出</div>
              <!-- 整页预览：输出正文只放源码，渲染单独放这里（仅当本次输出是可渲染网页时出现） -->
              <div
                v-if="showPreviewTab"
                class="output-tab"
                :class="{ active: outputTab === 'preview' }"
                @click="outputTab = 'preview'"
              >预览</div>
              <div class="output-tab-actions">
                <!-- 清空：仅清除 AI 运行词库带回的结果，不影响编辑器内容 -->
                <ElButton
                  v-if="runError || runWarnings.length || (result && result.output)"
                  size="small"
                  plain
                  @click="clearAIRunResult"
                >
                  清空
                </ElButton>
                <template v-if="result">
                  <ElButton
                    size="small"
                    type="primary"
                    plain
                    :icon="FullScreen"
                    @click="showOutputFull = true"
                  >
                    放大
                  </ElButton>
                  <ElButton
                    v-if="!runError"
                    size="small"
                    type="primary"
                    plain
                    @click="copyOutput"
                  >
                    复制
                  </ElButton>
                </template>
              </div>
            </div>
            <!-- 问题页签：聚合编译 / 运行诊断与网页词库检查 -->
            <div v-if="outputTab === 'problems'" class="output-problems">
              <div
                v-for="(p, i) in panelProblems"
                :key="i"
                class="output-problem"
                :class="{ 'is-error': p.level === 'error' }"
              >
                <span class="output-problem-level">{{ p.level === 'error' ? '错误' : '警告' }}</span>
                <span v-if="p.line" class="output-problem-line">第 {{ p.line }} 行</span>
                <span class="output-problem-text">{{ p.text }}</span>
              </div>
              <div v-if="!panelProblems.length" class="output-problems-empty">
                <ElEmpty description="没有发现问题" :image-size="60" />
              </div>
            </div>
            <!-- 预览页签：整页渲染（输出正文只放源码，渲染单独摆在这里） -->
            <div v-else-if="outputTab === 'preview'" class="output-preview">
              <iframe
                class="webdic-frame"
                :srcdoc="result.output"
                sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-modals"
              />
            </div>
            <template v-else>
              <div v-if="runError" class="error-box">{{ runError }}</div>
              <!-- 运行输出：按响应头 Content-Type 决定正文展示方式（JSON 美化 / 源码 / 文本分段） -->
              <div v-else-if="result" class="webdic-preview">
                <div v-if="showRespBar" class="webdic-resp">
                  <span v-if="respStatus !== '200'" class="webdic-resp-status">{{ respStatus }}</span>
                  <span v-for="(h, i) in visibleRespHeaders" :key="i" class="webdic-resp-item">
                    {{ h.key }}: {{ h.value }}
                  </span>
                </div>
                <pre v-if="outputRenderMode === 'json'" class="webdic-source">{{ respJsonText }}</pre>
                <pre v-else-if="outputRenderMode === 'source'" class="webdic-source">{{ result.output }}</pre>
                <div v-else class="output-text">
                  <template v-for="(seg, idx) in outputSegments" :key="idx">
                    <span v-if="seg.type === 'text'">{{ seg.text }}</span>
                    <div v-else class="output-img-wrap" @touchstart="onImgTouchStart">
                      <img
                        :src="seg.src"
                        class="output-img"
                        :alt="'词库图片'"
                        :title="seg.src"
                      />
                      <ElButton
                        v-if="canCopyImage"
                        class="img-copy-btn"
                        size="small"
                        plain
                        @click.stop="copyImage(seg.src)"
                      >
                        复制图片
                      </ElButton>
                    </div>
                  </template>
                </div>
              </div>
              <div v-else class="output-placeholder">
                <ElEmpty :description="isWebDic ? '点击运行查看网页词库渲染结果' : '选择词库并输入触发文本后点击运行'" :image-size="60" />
              </div>
            </template>
          </div>
        </div>

        <!-- 任务列表：AI 模式下独立左栏（多任务协作，每个任务独立记忆/系统提示/模型）
             收起时整栏完全隐藏（折叠开关移至对话栏「设置」旁） -->
        <Transition name="ai-slide">
        <div v-if="aiVisible && !aiTasksCollapsed" class="ai-task-panel">
          <!-- 抽屉视图：展示抽屉内的任务，可「返回」回到任务列表 -->
          <template v-if="aiOpenDrawer">
            <div class="ai-task-panel-head">
              <el-icon class="ai-task-head-btn" title="返回任务列表" @click="closeAITaskDrawer">
                <ArrowLeftBold />
              </el-icon>
              <span class="ai-task-panel-title" :title="aiOpenDrawer.name">{{ aiOpenDrawer.name }}</span>
              <span class="ai-task-list-count">{{ aiDrawerTasks.length }}</span>
              <el-icon class="ai-task-head-btn" title="删除抽屉" @click="deleteAITaskDrawer(aiOpenDrawer.id)">
                <Delete />
              </el-icon>
            </div>
            <div class="ai-task-list-body" :data-ai-task-list="aiTaskDrawerId">
              <div v-if="!aiDrawerTasks.length" class="ai-task-empty">
                抽屉还是空的<br />把任务拖进来即可归入
              </div>
              <div
                v-for="(s, i) in aiDrawerTasks"
                :key="s.id"
                class="ai-task-item"
                :class="[
                  {
                    active: s.id === aiSessionId,
                    'is-dragging': aiTaskDragVisible && aiTaskDrag && aiTaskDrag.id === s.id,
                  },
                  aiTaskDropPos(aiTaskDrawerId, i, aiDrawerTasks),
                ]"
                :data-ai-task-id="s.id"
                :title="s.title || '未命名任务'"
                @pointerdown.stop="onAITaskPointerDown($event, s)"
                @click="onAITaskItemClick(s)"
              >
                <span class="ai-task-item-title">{{ s.title || '未命名任务' }}</span>
                <span class="ai-task-item-meta">
                  <template v-if="aiBusySessionId === s.id">
                    <el-icon class="is-loading ai-task-item-busy-icon"><Loading /></el-icon>
                    <span class="ai-task-item-busy-text">执行中</span>
                  </template>
                  <template v-else>
                    {{ s.message_count }} 条{{ s.compacted_up_to ? ' · 已折叠' : (s.has_memory ? ' · 记忆' : '') }}
                  </template>
                </span>
                <span class="ai-task-item-agent" :title="`智能体：${aiAgentNameOf(s.agent_id)}`">
                  {{ aiAgentNameOf(s.agent_id) }}
                </span>
                <el-icon class="ai-task-item-out" title="移出抽屉" @click.stop="removeAITaskFromDrawer(s.id)">
                  <Upload />
                </el-icon>
                <el-icon class="ai-task-item-del" title="删除任务" @click.stop="deleteAISession(s.id)">
                  <Delete />
                </el-icon>
              </div>
            </div>
          </template>
          <!-- 根视图：抽屉行 + 未归入抽屉的任务，按住任务拖动即可上下排序或拖入抽屉 -->
          <template v-else>
            <div class="ai-task-panel-head">
              <span class="ai-task-panel-title">任务</span>
              <span class="ai-task-list-count">{{ aiSessions.length }}</span>
              <el-icon class="ai-task-head-btn" title="新建抽屉" @click="createAITaskDrawer">
                <FolderAdd />
              </el-icon>
            </div>
            <div class="ai-task-list-body" data-ai-task-list="">
              <div v-if="!aiTaskDrawers.length && !aiRootTasks.length" class="ai-task-empty">
                暂无任务<br />点击顶部「+」新建
              </div>
              <div
                v-for="d in aiTaskDrawers"
                :key="d.id"
                class="ai-task-drawer"
                :class="{ 'drop-target': aiTaskDrag && aiTaskDrag.overContainer === d.id }"
                :data-ai-drawer-id="d.id"
                :title="d.name"
                @click="openAITaskDrawer(d.id)"
              >
                <el-icon class="ai-task-drawer-icon"><FolderOpened /></el-icon>
                <span class="ai-task-drawer-name">{{ d.name }}</span>
                <span class="ai-task-drawer-count">{{ aiDrawerTaskCount(d.id) }}</span>
                <el-icon class="ai-task-drawer-del" title="删除抽屉" @click.stop="deleteAITaskDrawer(d.id)">
                  <Delete />
                </el-icon>
              </div>
              <div
                v-for="(s, i) in aiRootTasks"
                :key="s.id"
                class="ai-task-item"
                :class="[
                  {
                    active: s.id === aiSessionId,
                    'is-dragging': aiTaskDragVisible && aiTaskDrag && aiTaskDrag.id === s.id,
                  },
                  aiTaskDropPos('', i, aiRootTasks),
                ]"
                :data-ai-task-id="s.id"
                :title="s.title || '未命名任务'"
                @pointerdown.stop="onAITaskPointerDown($event, s)"
                @click="onAITaskItemClick(s)"
              >
                <span class="ai-task-item-title">{{ s.title || '未命名任务' }}</span>
                <span class="ai-task-item-meta">
                  <template v-if="aiBusySessionId === s.id">
                    <el-icon class="is-loading ai-task-item-busy-icon"><Loading /></el-icon>
                    <span class="ai-task-item-busy-text">执行中</span>
                  </template>
                  <template v-else>
                    {{ s.message_count }} 条{{ s.compacted_up_to ? ' · 已折叠' : (s.has_memory ? ' · 记忆' : '') }}
                  </template>
                </span>
                <span class="ai-task-item-agent" :title="`智能体：${aiAgentNameOf(s.agent_id)}`">
                  {{ aiAgentNameOf(s.agent_id) }}
                </span>
                <el-icon class="ai-task-item-del" title="删除任务" @click.stop="deleteAISession(s.id)">
                  <Delete />
                </el-icon>
              </div>
            </div>
          </template>
        </div>
        </Transition>
        <!-- 拖拽时跟随指针的浮层 -->
        <div
          v-if="aiTaskDragVisible && aiTaskDrag"
          class="ai-task-drag-ghost"
          :style="{ left: aiTaskDrag.x + 'px', top: aiTaskDrag.y + 'px' }"
        >
          {{ aiTaskDrag.title }}
        </div>
        <Transition name="ai-slide">
        <div v-if="aiVisible" class="ai-panel">
          <div class="ai-panel-header">
            <span class="ai-panel-title">
              <span class="ai-panel-name">{{ (aiSession && aiSession.title) || 'AI 协作' }}</span>
              <ElTag v-if="aiSession && aiSession.memory" size="small" type="success" class="ai-memory-tag">有记忆</ElTag>
              <ElTag
                v-if="aiCompactedCount"
                size="small"
                type="warning"
                class="ai-memory-tag"
                :title="aiUsageTip"
              >已折叠 {{ aiCompactedCount }} 条</ElTag>
              <!-- 顶部菜单：为当前任务选用智能体（只换预设，不动任务与对话）；智能体的增删改在「基础配置 → AI」 -->
              <ElDropdown trigger="click" placement="bottom-start" @command="onAIComposerCommand">
                <button class="ai-agent-switch" type="button" :title="`本任务智能体：${aiAgentSwitchLabel}`">
                  <svg viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
                    <path
                      fill="currentColor"
                      d="M12 2a1.2 1.2 0 0 1 1.2 1.2v1.4h3.3A2.5 2.5 0 0 1 19 7.1v1.3h.3a1.7 1.7 0 0 1 1.7 1.7v2.6a1.7 1.7 0 0 1-1.7 1.7H19v1.5a2.5 2.5 0 0 1-2.5 2.5h-9A2.5 2.5 0 0 1 5 15.9v-1.5h-.3A1.7 1.7 0 0 1 3 12.7v-2.6a1.7 1.7 0 0 1 1.7-1.7H5V7.1a2.5 2.5 0 0 1 2.5-2.5h3.3V3.2A1.2 1.2 0 0 1 12 2zM9 8.6a1.15 1.15 0 1 0 0 2.3 1.15 1.15 0 0 0 0-2.3zm6 0a1.15 1.15 0 1 0 0 2.3 1.15 1.15 0 0 0 0-2.3z"
                    />
                  </svg>
                  <span class="ai-agent-switch-name">{{ aiAgentSwitchLabel }}</span>
                  <el-icon class="ai-tool-caret"><ArrowDown /></el-icon>
                </button>
                <template #dropdown>
                  <ElDropdownMenu>
                    <ElDropdownItem v-if="!aiAgents.length" disabled>暂无智能体，请在「基础配置 → AI」中添加</ElDropdownItem>
                    <ElDropdownItem
                      v-for="a in aiAgents"
                      :key="a.id"
                      :command="a.id"
                      :disabled="currentAgent && currentAgent.id === a.id"
                    >{{ a.name || '未命名智能体' }}</ElDropdownItem>
                  </ElDropdownMenu>
                </template>
              </ElDropdown>
            </span>
            <span v-if="aiUsageText" class="ai-usage-hint" :title="aiUsageTip">{{ aiUsageText }}</span>
            <span class="ai-panel-actions">
              <el-icon class="ai-panel-btn" title="新建任务" @click="createAISession()"><Plus /></el-icon>
              <el-icon class="ai-panel-btn" title="任务设置" @click="openAISettings"><Setting /></el-icon>
              <el-icon
                class="ai-panel-btn ai-task-toggle"
                :class="{ 'is-on': !aiTasksCollapsed }"
                :title="aiTasksCollapsed ? '展开任务列表' : '收起任务列表'"
                @click="toggleAITasks"
              >
                <Expand v-if="aiTasksCollapsed" />
                <Fold v-else />
              </el-icon>
              <el-icon class="ai-panel-btn" title="导出全部任务" @click="aiExportAll"><Download /></el-icon>
              <el-icon class="ai-panel-btn" title="导入任务" @click="aiTriggerImport"><Upload /></el-icon>
              <ElButton link size="small" :disabled="!aiMessages.length || aiBusyInCurrentSession" @click="clearAIChat">
                清空
              </ElButton>
            </span>
          </div>

          <div class="ai-panel-body">
            <div class="ai-panel-main">
              <div ref="aiListEl" class="ai-msg-list" @click="onAIMarkdownClick">
                <div v-if="!aiMessages.length" class="ai-empty">
                  <p>与 AI 协作开发当前词库代码。</p>
                  <p v-if="aiSession && aiSession.memory" class="ai-memory-hint">
                    本任务已积累记忆，AI 会延续此前的上下文与结论。
                  </p>
                  <p v-else>每个任务独立记忆，接近上下文上限时较早对话会自动折叠为任务记忆。</p>
                </div>
                <template v-for="(msg, idx) in aiMessages" :key="idx">
                <div
                  class="ai-msg"
                  :class="msg.role === 'user' ? 'ai-msg-user' : 'ai-msg-ai'"
                >
                  <!-- 上一轮生成被中断（进程重启/超时/限流等）：提示内容可能不完整 -->
                  <div v-if="msg.interrupted" class="ai-msg-interrupted">
                    <el-icon class="ai-msg-interrupted-icon"><Warning /></el-icon>
                    <span>本次生成被中断，内容可能不完整，可点击「重试」重新生成。</span>
                  </div>
                  <!-- 思考过程：模型思考文字直接平铺，工具调用块折叠展示；总头可一次折叠/展开整个思考区 -->
                  <div v-if="msg.reasoningBlocks && msg.reasoningBlocks.length" class="ai-reasoning">
                    <div
                      class="ai-reasoning-head ai-reasoning-head-total"
                      @click="aiToggleReasoning(msg)"
                    >
                      <el-icon
                        class="ai-reasoning-icon"
                        :class="{ 'is-open': aiReasoningOpen(msg) }"
                      ><ArrowRightBold /></el-icon>
                      <span class="ai-reasoning-title">{{ aiReasoningGroupTitle(msg) }}</span>
                      <span
                        v-if="msg.streaming || msg.elapsedMs"
                        class="ai-reasoning-time"
                      >本次任务耗时 {{ formatAIDuration(msg.streaming ? aiStreamElapsed * 1000 : msg.elapsedMs) }}</span>
                    </div>
                    <!-- 总头折叠时整块内容一起收起（含平铺的思考文字与全部工具调用块） -->
                    <div v-show="aiReasoningOpen(msg)" class="ai-reasoning-list">
                      <template v-for="(blk, bi) in msg.reasoningBlocks" :key="bi">
                        <!-- 工具调用块：标题行摘要 + 结果，点击卡片头独立展开 -->
                        <div v-if="aiIsToolBlock(blk.text)" v-show="blk.text" class="ai-reasoning-item">
                          <div class="ai-reasoning-head" @click="blk.open = !blk.open">
                            <el-icon class="ai-reasoning-icon" :class="{ 'is-open': blk.open }"><ArrowRightBold /></el-icon>
                            <span class="ai-reasoning-title">{{ aiReasoningSummary(blk.text) }}</span>
                          </div>
                          <div
                            v-show="blk.open"
                            class="ai-reasoning-body"
                            :class="{ 'is-streaming': msg.reasoningStreaming && bi === msg.reasoningBlocks.length - 1 }"
                          >{{ blk.text }}</div>
                        </div>
                        <!-- 思考文字：平铺显示，不折叠 -->
                        <div
                          v-else
                          v-show="blk.text"
                          class="ai-reasoning-plain"
                          :class="{ 'is-streaming': msg.reasoningStreaming && bi === msg.reasoningBlocks.length - 1 }"
                        >{{ blk.text }}</div>
                      </template>
                    </div>
                  </div>
                  <!-- 用户消息：图片缩略图 + 纯文本；AI 消息：全宽 Markdown -->
                  <div
                    v-if="msg.role === 'user'"
                    class="ai-msg-text"
                    :class="{ 'ai-msg-error': msg.error }"
                  >
                    <div v-if="msg.images && msg.images.length" class="ai-msg-images">
                      <ElImage
                        v-for="(p, pi) in msg.images"
                        :key="p + '-' + pi"
                        class="ai-msg-image"
                        :src="aiImageURLs[p]"
                        :preview-src-list="msg.images.map((x) => aiImageURLs[x]).filter(Boolean)"
                        :initial-index="pi"
                        :preview-teleported="true"
                        fit="cover"
                      />
                    </div>
                    <span v-if="msg.content">{{ msg.content }}</span>
                  </div>
                  <div
                    v-else
                    class="ai-msg-text ai-msg-markdown"
                    :class="{ 'ai-msg-error': msg.error }"
                    v-html="renderAIMarkdown(msg.content)"
                  ></div>
                  <!-- 底部：时间记录常显，操作按钮悬停该条消息时显示；收尾提示的「继续」也放在这一行右侧 -->
                  <div class="ai-msg-footer">
                    <span class="ai-msg-time">{{ formatAIMsgTime(msg.time) }}</span>
                    <span class="ai-msg-tools">
                      <template v-if="msg.role === 'user'">
                        <ElButton link size="small" :disabled="aiBusyInCurrentSession" @click="editAIMessage(idx)">编辑重发</ElButton>
                      </template>
                      <template v-else>
                        <ElButton
                          v-if="aiHasContinueHint(msg)"
                          link
                          size="small"
                          type="primary"
                          :disabled="aiBusyInCurrentSession"
                          @click="sendAIMessage('继续')"
                        >继续</ElButton>
                        <ElButton link size="small" :disabled="aiBusyInCurrentSession || msg.streaming" @click="retryAIMessage(idx)">重试</ElButton>
                      </template>
                    </span>
                  </div>
                </div>
                <!-- 压缩边界：此前的较早对话已折叠进任务记忆（原文仍保留在上方，仅不再重复送模型） -->
                <div
                  v-if="aiCompactedCount && idx === aiCompactedCount - 1"
                  class="ai-compacted-divider"
                >
                  <span class="ai-compacted-divider-text">
                    以上 {{ aiCompactedCount }} 条较早对话已折叠进任务记忆，原文仍保留可回看
                  </span>
                </div>
                </template>
                <!-- 工具调用审批：待用户放行 / 拒绝后再继续（手动审批、查阅文档已全局放行；自动审批下项目内读写与运行词库也已放行，仅删除/移动/重命名类操作需确认） -->
                <div v-for="ap in aiApprovals" :key="'apv-' + ap.id" class="ai-approval">
                  <div class="ai-approval-head">
                    <el-icon class="ai-approval-icon"><Warning /></el-icon>
                    <span class="ai-approval-title">AI 请求{{ aiToolLabel(ap.tool) }}</span>
                  </div>
                  <div v-if="aiToolArgsText(ap.args)" class="ai-approval-args">{{ aiToolArgsText(ap.args) }}</div>
                  <div class="ai-approval-tip">该操作会作用于应用目录内的文件，是否允许？</div>
                  <div class="ai-approval-actions">
                    <ElButton size="small" type="primary" @click="respondAIToolApproval(ap, true)">允许</ElButton>
                    <ElButton size="small" @click="respondAIToolApproval(ap, false)">拒绝</ElButton>
                  </div>
                </div>
                <!-- 底部状态：spinner + 阶段 + 计时（仅当前任务在生成时显示，避免串到其它任务） -->
                <div v-if="aiBusyInCurrentSession" class="ai-status">
                  <el-icon class="is-loading ai-status-spin"><Loading /></el-icon>
                  <span class="ai-status-text">{{ aiStreamPhase || '思考中' }}</span>
                  <span class="ai-status-time">{{ aiStreamElapsed }}s</span>
                </div>
              </div>

              <div v-if="aiEditingIndex >= 0" class="ai-edit-tip">
                <span>正在编辑第 {{ aiEditingIndex + 1 }} 条消息，发送后将替换其后的对话</span>
                <ElButton link size="small" @click="cancelAIEdit">取消编辑</ElButton>
              </div>

              <!-- 当前任务待确认的改动文件：可逐个保存（确认无误）或驳回，也可一键确认全部 / 全部驳回 -->
              <div v-if="aiChangedFiles.length" class="ai-changed-files">
                <div class="ai-changed-files-head" @click="aiChangedOpen = !aiChangedOpen">
                  <el-icon class="ai-changed-files-caret" :class="{ 'is-open': aiChangedOpen }"><ArrowRightBold /></el-icon>
                  <span class="ai-changed-files-title">改动文件</span>
                  <span class="ai-changed-files-count">{{ aiChangedFiles.length }}</span>
                  <div class="ai-changed-files-ops">
                    <ElButton
                      link
                      size="small"
                      type="primary"
                      title="确认本任务全部改动无误，移出待确认列表"
                      @click.stop="confirmAIAllFiles"
                    >确认无误</ElButton>
                    <ElButton
                      link
                      size="small"
                      type="danger"
                      title="驳回本任务全部改动，恢复到改动前"
                      @click.stop="revertAIAllFiles"
                    >全部驳回</ElButton>
                  </div>
                </div>
                <div v-show="aiChangedOpen" class="ai-changed-files-body">
                  <div v-for="f in aiChangedFiles" :key="f.path" class="ai-changed-file" :title="f.path">
                    <span class="ai-changed-file-action" :class="'is-' + f.action">{{ aiFileActionLabel(f.action) }}</span>
                    <span class="ai-changed-file-path" @click="openChangedFile(f.path)">{{ f.path }}</span>
                    <span class="ai-changed-file-edits" :title="`本任务共改动 ${f.edits} 次`">×{{ f.edits }}</span>
                    <ElButton
                      link
                      size="small"
                      type="primary"
                      title="确认该文件改动无误，移出待确认列表"
                      @click.stop="confirmAIFile(f.path)"
                    >保存</ElButton>
                    <ElButton
                      link
                      size="small"
                      type="danger"
                      :disabled="f.no_snapshot"
                      :title="f.no_snapshot ? '改动前内容未保存快照（二进制或体积过大），无法驳回' : '驳回该文件改动，恢复到改动前'"
                      @click.stop="revertAIFile(f.path)"
                    >驳回</ElButton>
                  </div>
                </div>
              </div>

              <div class="ai-input-row">
                <div
                  class="ai-composer"
                  :class="{ 'is-focus': aiInputFocused, 'is-dragging': aiComposerDragging }"
                  @dragover="onAIComposerDragOver"
                  @dragleave="onAIComposerDragLeave"
                  @drop="onAIComposerDrop"
                >
                  <!-- 输入区：待发送图片缩略图 + 多行占位文案 + 右上角星标 -->
                  <div class="ai-composer-field" @paste="onAIComposerPaste">
                    <div v-if="aiInputImages.length || aiImageUploading" class="ai-composer-images">
                      <div v-for="(p, i) in aiInputImages" :key="p + '-' + i" class="ai-composer-image">
                        <img :src="aiImageURLs[p]" :alt="'图片' + (i + 1)" />
                        <button
                          class="ai-composer-image-del"
                          type="button"
                          title="移除图片"
                          @click="removeAIImage(i)"
                        >
                          <el-icon><Close /></el-icon>
                        </button>
                      </div>
                      <div v-if="aiImageUploading" class="ai-composer-image is-loading" title="图片上传中">
                        <el-icon class="is-loading"><Loading /></el-icon>
                      </div>
                    </div>
                    <ElInput
                      v-model="aiInput"
                      type="textarea"
                      :rows="3"
                      resize="none"
                      :placeholder="aiComposerPlaceholder"
                      @focus="aiInputFocused = true"
                      @blur="aiInputFocused = false"
                      @keydown="onAIComposerKeydown"
                    />
                    <button
                      class="ai-composer-spark"
                      type="button"
                      :class="{ 'is-disabled': !aiInput.trim(), 'is-loading': aiOptimizing }"
                      title="优化输出：润色输入框内容并替换"
                      @click="optimizeAIInput"
                    >
                      <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
                        <path
                          fill="currentColor"
                          d="M12 2.4l1.75 5.35a3.6 3.6 0 0 0 2.5 2.5L21.6 12l-5.35 1.75a3.6 3.6 0 0 0-2.5 2.5L12 21.6l-1.75-5.35a3.6 3.6 0 0 0-2.5-2.5L2.4 12l5.35-1.75a3.6 3.6 0 0 0 2.5-2.5z"
                        />
                      </svg>
                    </button>
                    <!-- 隐藏的图片选择框：由「+ → 上传图片」触发 -->
                    <input
                      ref="aiImageFileInput"
                      class="ai-composer-file"
                      type="file"
                      accept="image/*"
                      multiple
                      @change="onAIImageFilePicked"
                    />
                  </div>

                  <!-- 底部工具栏：+ / 盾牌 / 模型 / 深度思考 / 语音 / 发送 -->
                  <div class="ai-composer-bar">
                    <div class="ai-composer-bar-left">
                      <ElDropdown trigger="click" placement="top-start" @command="onAIComposerAdd">
                        <button
                          class="ai-tool-btn"
                          type="button"
                          title="添加：上传图片 / 新建任务 / 关联词库 / 上下文策略 / 任务设置"
                        >
                          <el-icon><Plus /></el-icon>
                        </button>
                        <template #dropdown>
                          <ElDropdownMenu>
                            <ElDropdownItem command="upload-image">上传图片</ElDropdownItem>
                            <ElDropdownItem command="new" divided>新建任务</ElDropdownItem>
                            <ElDropdownItem command="link-dic" :disabled="!hasOpenFile">关联当前词库</ElDropdownItem>
                            <ElDropdownItem command="context-auto" divided :disabled="aiContextMode === 'auto'">上下文：按需附带</ElDropdownItem>
                            <ElDropdownItem command="context-always" :disabled="aiContextMode === 'always'">上下文：每轮附带</ElDropdownItem>
                            <ElDropdownItem command="context-never" :disabled="aiContextMode === 'never'">上下文：从不附带</ElDropdownItem>
                            <ElDropdownItem command="settings" divided :disabled="!aiSession">任务设置…</ElDropdownItem>
                          </ElDropdownMenu>
                        </template>
                      </ElDropdown>

                      <!-- 盾牌：工具调用权限（手动审批 / 自动审批 / 完全访问） -->
                      <ElDropdown trigger="click" placement="top-start" @command="onAIComposerPermission">
                        <button
                          class="ai-tool-btn ai-tool-btn-wide"
                          type="button"
                          :class="{ 'is-on': aiPermissionMode !== 'manual' }"
                          :title="`工具权限：${aiPermissionLabel}`"
                        >
                          <svg viewBox="0 0 24 24" width="15" height="15" aria-hidden="true">
                            <path
                              fill="currentColor"
                              d="M12 2.3l7.2 3.05v6.1c0 4.66-3.02 8.42-7.2 9.65-4.18-1.23-7.2-4.99-7.2-9.65v-6.1z"
                            />
                          </svg>
                          <span class="ai-tool-label">{{ aiPermissionLabel }}</span>
                          <el-icon class="ai-tool-caret"><ArrowDown /></el-icon>
                        </button>
                        <template #dropdown>
                          <ElDropdownMenu>
                            <ElDropdownItem command="manual" :disabled="aiPermissionMode === 'manual'">手动审批（查阅文档放行，其余每次确认）</ElDropdownItem>
                            <ElDropdownItem command="auto" :disabled="aiPermissionMode === 'auto'">自动审批（项目内读写与运行放行，删除/移动需确认）</ElDropdownItem>
                            <ElDropdownItem command="full" :disabled="aiPermissionMode === 'full'">完全访问（全部自动执行）</ElDropdownItem>
                          </ElDropdownMenu>
                        </template>
                      </ElDropdown>
                    </div>

                    <div class="ai-composer-bar-right">
                      <ElSelect
                        v-model="aiComposerModel"
                        class="ai-composer-model"
                        size="small"
                        placeholder="默认模型"
                        :disabled="!aiSession"
                        filterable
                        allow-create
                        default-first-option
                      >
                        <ElOption v-for="m in aiModelSelectOptions" :key="m" :label="m" :value="m" />
                      </ElSelect>

                      <ElTooltip content="开启后本任务启用思考模式并使用任务的推理强度，覆盖全局默认；关闭表示本任务不使用" placement="top">
                        <button
                          class="ai-tool-btn"
                          type="button"
                          :class="{ 'is-on': aiThinkingEffective }"
                          :disabled="aiThinkingSaving"
                          title="深度思考"
                          @click="toggleAIThinking"
                        >
                          <el-icon><MagicStick /></el-icon>
                        </button>
                      </ElTooltip>

                      <button
                        class="ai-tool-btn"
                        type="button"
                        :class="{ 'is-recording': aiVoiceListening }"
                        :title="aiVoiceSupported ? (aiVoiceListening ? '停止语音输入' : '语音输入') : '当前浏览器不支持语音输入'"
                        @click="toggleAIVoice"
                      >
                        <el-icon><Microphone /></el-icon>
                      </button>

                      <button
                        class="ai-send-btn"
                        type="button"
                        :class="{ 'is-stop': aiBusyInCurrentSession && !aiStoppingInCurrentSession }"
                        :disabled="
                          aiStopping || (!aiBusyInCurrentSession && !aiInput.trim())
                        "
                        :title="
                          aiStoppingInCurrentSession
                            ? '正在终止…'
                            : aiBusyOtherSession
                              ? `「${aiBusySessionTitle}」正在生成中，仍可发送；切回该任务可终止它`
                              : aiBusyInCurrentSession
                                ? '终止生成'
                                : '发送（Enter，Ctrl+Enter 换行）'
                        "
                        @click="
                          aiBusyInCurrentSession && !aiStoppingInCurrentSession
                            ? cancelAIGeneration()
                            : sendAIMessage()
                        "
                      >
                        <el-icon v-if="aiStoppingInCurrentSession" class="is-loading"><Loading /></el-icon>
                        <el-icon v-else-if="aiBusyInCurrentSession"><VideoPause /></el-icon>
                        <el-icon v-else><ArrowUp /></el-icon>
                      </button>
                    </div>
                  </div>
                </div>
              </div>
            </div>
          </div>

          <!-- 隐藏的文件选择框：导入任务 JSON -->
          <input
            ref="aiImportInputEl"
            type="file"
            accept=".json,application/json"
            class="ai-import-input"
            @change="aiOnImportFile"
          />
        </div>
        </Transition>
    </div>

    <!-- 放大查看运行输出弹窗 -->
    <ElDialog
      v-model="showOutputFull"
      title="运行输出"
      :width="isMobile ? '96%' : '80%'"
      :top="isMobile ? '2vh' : '5vh'"
      destroy-on-close
    >
      <div class="output-full-body">
        <div v-if="runError" class="error-box">{{ runError }}</div>
        <!-- 放大查看：跟随输出区当前页签（预览页签放大渲染结果，输出页签放大正文） -->
        <div v-else-if="result" class="webdic-preview webdic-preview-full">
          <div v-if="webDicWarnings.length || webDicNotice" class="webdic-diagnostics">
            <div v-for="(w, i) in webDicWarnings" :key="i" class="webdic-diagnostic">
              第 {{ w.line }} 行：{{ w.text }}
            </div>
            <div v-if="webDicNotice" class="webdic-diagnostic webdic-diagnostic-note">{{ webDicNotice }}</div>
          </div>
          <div v-if="showRespBar" class="webdic-resp">
            <span v-if="respStatus !== '200'" class="webdic-resp-status">{{ respStatus }}</span>
            <span v-for="(h, i) in visibleRespHeaders" :key="i" class="webdic-resp-item">
              {{ h.key }}: {{ h.value }}
            </span>
          </div>
          <div v-if="outputTab === 'preview'" class="output-preview">
            <iframe
              class="webdic-frame"
              :srcdoc="result.output"
              sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-modals"
            />
          </div>
          <pre v-else-if="outputRenderMode === 'json'" class="webdic-source">{{ respJsonText }}</pre>
          <pre v-else-if="outputRenderMode === 'source'" class="webdic-source">{{ result.output }}</pre>
          <div v-else class="output-text output-text-full">
            <template v-for="(seg, idx) in outputSegments" :key="idx">
              <span v-if="seg.type === 'text'">{{ seg.text }}</span>
              <div v-else class="output-img-wrap" @touchstart="onImgTouchStart">
                <img
                  :src="seg.src"
                  class="output-img"
                  :alt="'词库图片'"
                  :title="seg.src"
                />
                <ElButton
                  v-if="canCopyImage"
                  class="img-copy-btn"
                  size="small"
                  plain
                  @click.stop="copyImage(seg.src)"
                >
                  复制图片
                </ElButton>
              </div>
            </template>
          </div>
        </div>
        <div v-else class="output-placeholder">
          <ElEmpty description="暂无输出结果" :image-size="60" />
        </div>
      </div>
      <template #footer>
        <ElButton @click="copyOutput">复制文本</ElButton>
        <ElButton type="primary" @click="showOutputFull = false">关闭</ElButton>
      </template>
    </ElDialog>

    <!-- 已无视警告弹窗 -->
    <ElDialog
      v-model="ignoredVisible"
      title="已无视的警告"
      :width="isMobile ? '92%' : 420"
      destroy-on-close
    >
      <div v-if="ignoredWarningsList.length" class="ignored-list">
        <div v-for="text in ignoredWarningsList" :key="text" class="ignored-item">
          <span class="ignored-text">{{ text }}</span>
          <ElButton size="small" text type="primary" @click="removeIgnoredWarning(text)">恢复</ElButton>
        </div>
      </div>
      <ElEmpty v-else description="暂无已无视的警告" :image-size="60" />
      <template #footer>
        <ElButton @click="ignoredVisible = false">关闭</ElButton>
        <ElButton type="danger" :disabled="!ignoredWarningsList.length" @click="clearAllIgnoredWarnings">清除全部</ElButton>
      </template>
    </ElDialog>

    <!-- 运行配置弹窗 -->
    <ElDialog
      v-model="configVisible"
      title="运行配置"
      :width="isMobile ? '92%' : 480"
      destroy-on-close
      :before-close="handleConfigClose"
    >
      <ElForm :model="dicForm" :label-position="isMobile ? 'top' : 'right'">
        <ElFormItem label="保存方式">
          <div class="auto-run-inline">
            <ElSwitch
              v-model="saveRun"
              inline-prompt
              active-text="保存运行"
              inactive-text="保存运行"
            />
            <ElSwitch
              v-model="autoSave"
              inline-prompt
              active-text="实时保存"
              inactive-text="实时保存"
            />
            <ElSwitch
              v-model="autoFormat"
              inline-prompt
              active-text="自动格式化"
              inactive-text="自动格式化"
            />
          </div>
        </ElFormItem>

        <!-- 触发文本：仅普通词库（.n）需要；网页词库（.wn）没有触发词概念 -->
        <ElFormItem label="触发文本">
          <ElInput
            v-if="!isWebDic"
            v-model="dicForm.trigger"
            type="textarea"
            :rows="3"
            placeholder="请输入触发文本，例如：你好"
          />
          <span v-else class="timeout-hint">网页词库（.wn）没有触发词，运行时会依次执行页面内的执行块（&lt;?n ... ?&gt; 内联块 / &lt;script type="nebula"&gt; 脚本块）</span>
        </ElFormItem>

        <ElFormItem label="超时限制">
          <ElInputNumber
            v-model="dicForm.timeout"
            :min="0"
            :max="3600"
            :step="1"
            :controls="false"
            style="width: 120px"
          />
          <span class="timeout-hint">秒，0 表示不限时</span>
        </ElFormItem>

        <ElFormItem label="历史记录数量">
          <ElInputNumber
            v-model="dicForm.historyMax"
            :min="1"
            :max="500"
            :step="1"
            :controls="false"
            style="width: 120px"
          />
          <span class="timeout-hint">条，上一步/下一步最大步数</span>
        </ElFormItem>

        <ElFormItem label="全局变量">
          <div class="g-tag-wrap">
            <div class="g-tag-input">
              <ElInput
                ref="gKeyInputEl"
                v-model="gKeyInput"
                size="small"
                placeholder="键名（中文/字母/数字/下划线）"
                @keyup.enter="addGVar"
              />
              <ElInput
                v-model="gValueInput"
                type="textarea"
                :autosize="{ minRows: 1, maxRows: 3 }"
                resize="none"
                size="small"
                placeholder="键值（可包含换行）"
                @keydown.ctrl.enter.prevent="addGVar"
              />
              <ElButton size="small" type="primary" @click="addGVar">
                添加
              </ElButton>
            </div>
            <div v-if="dicForm.g.length" class="g-tag-list">
              <ElTag
                v-for="(item, idx) in dicForm.g"
                :key="idx"
                closable
                :title="item"
                @close="removeGVar(idx)"
                @click="editGVar(idx)"
              >
                {{ displayGItem(item) }}
              </ElTag>
            </div>
          </div>
        </ElFormItem>
      </ElForm>
    </ElDialog>

    <!-- 打开词库弹窗：浏览目录并选中文件作为 AI 的「当前文件」 -->
    <ElDialog
      v-model="openFileVisible"
      title="打开词库"
      :width="isMobile ? '92%' : 480"
      destroy-on-close
      @closed="onOpenFileClosed"
    >
      <div class="open-file-body">
        <div class="open-file-bar">
          <ElButton size="small" :disabled="!dicBrowseDir" @click="goDicParent">上级</ElButton>
          <ElInput
            v-model="dicBrowsePathInput"
            placeholder="目录路径，如 private"
            clearable
            @keyup.enter="jumpDicDir"
          />
          <ElButton size="small" type="primary" :icon="DocumentAdd" @click="openDicCreate">新建词库</ElButton>
          <ElButton size="small" :icon="FolderAdd" @click="openDicMkdir">新建文件夹</ElButton>
        </div>
        <div v-if="dicBrowseLoading" class="open-file-loading">加载中…</div>
        <div v-else-if="dicBrowseItems.length" class="open-file-results">
          <div
            v-for="item in dicBrowseItems"
            :key="item.path"
            class="open-file-item"
            :class="{ 'is-dir': item.dir }"
            @click="onDicItemClick(item)"
          >
            <span class="open-file-item-name">{{ item.name }}</span>
            <span class="open-file-item-ops">
              <el-icon title="重命名" @click.stop="renameDicEntry(item)"><Edit /></el-icon>
              <el-icon title="删除" @click.stop="deleteDicEntry(item)"><Delete /></el-icon>
            </span>
          </div>
        </div>
        <div v-else class="open-file-empty">空目录</div>
      </div>
      <template #footer>
        <ElButton @click="openFileVisible = false">取消</ElButton>
      </template>
    </ElDialog>

    <!-- 新建词库弹窗 -->
    <ElDialog
      v-model="dicCreateVisible"
      title="新建词库"
      :width="isMobile ? '92%' : 420"
      append-to-body
      destroy-on-close
    >
      <ElInput
        v-model="dicCreateName"
        placeholder="词库文件名，如 my.n / page.wn（缺省补 .n）"
        clearable
        @keyup.enter="saveDicCreate"
      />
      <template #footer>
        <ElButton @click="dicCreateVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="dicCreateSaving" @click="saveDicCreate">确定</ElButton>
      </template>
    </ElDialog>

    <!-- 新建文件夹弹窗 -->
    <ElDialog
      v-model="dicMkdirVisible"
      title="新建文件夹"
      :width="isMobile ? '92%' : 420"
      append-to-body
      destroy-on-close
    >
      <ElInput
        v-model="dicMkdirName"
        placeholder="文件夹名，如 private"
        clearable
        @keyup.enter="saveDicMkdir"
      />
      <template #footer>
        <ElButton @click="dicMkdirVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="dicMkdirSaving" @click="saveDicMkdir">确定</ElButton>
      </template>
    </ElDialog>

    <!-- 高亮配置弹窗 -->
    <ElDialog
      v-model="highlightVisible"
      title="高亮配置"
      :width="isMobile ? '92%' : 560"
      destroy-on-close
    >
      <div class="highlight-dialog-body">
        <p class="highlight-tip">
          自定义词库编辑器语法高亮。暗色主题 / 亮色主题 为主题配色（规则 为 标记 颜色，颜色 为编辑器颜色）；
          分词规则 为标记识别规则（规则 单条正则、配对 成对定界符），自定义规则 为额外正则高亮。
          正则按 JS 语法，JSON 中反斜杠需写成 \\（例如 \\$）。颜色 中的键为 Monaco 编辑器颜色 ID（如 editor.background），保持英文。
        </p>
        <ElInput
          v-model="highlightText"
          type="textarea"
          :rows="18"
          resize="vertical"
          spellcheck="false"
          placeholder="请输入高亮 JSON 配置"
        />
        <div v-if="highlightError" class="highlight-error">{{ highlightError }}</div>
      </div>
      <template #footer>
        <ElButton @click="resetHighlightConfig">恢复默认</ElButton>
        <ElButton @click="highlightVisible = false">取消</ElButton>
        <ElButton type="primary" @click="saveHighlightConfig">保存</ElButton>
      </template>
    </ElDialog>

    <!-- 变量查看弹窗：本页 AI 面板常显，变量改为弹窗查看 -->
    <ElDialog
      v-model="varsDialogVisible"
      title="变量"
      :width="isMobile ? '92%' : 520"
      destroy-on-close
    >
      <div ref="varsBodyEl" class="vars-panel-body">
        <div v-for="col in varCols" :key="col.key" class="vars-col">
          <div
            class="vars-col-title"
            :class="{ 'vars-col-title-row': col.collapsible }"
            @click="col.collapsible && toggleThreadVars()"
          >
            <span v-if="col.collapsible" class="var-arrow">{{ threadVarsCollapsed ? '▶' : '▼' }}</span>
            <span>{{ col.title }}</span>
          </div>
          <template v-if="!col.collapsible || !threadVarsCollapsed">
            <div v-if="col.rows.length" class="vars-box">
              <div
                v-for="row in col.rows"
                :key="row.id"
                class="var-row"
                :style="{ paddingLeft: 12 + row.depth * 14 + 'px' }"
              >
                <span
                  v-if="row.hasChildren"
                  class="var-arrow"
                  @click="toggleClass(row.id)"
                >{{ row.collapsed ? '▶' : '▼' }}</span>
                <span class="var-key">{{ row.key }}</span>
                <ElTag class="var-type" size="small" type="info">{{ row.val.t || '未知' }}</ElTag>
                <div class="var-val-wrap">
                  <span class="var-val">{{ displayVarVal(row.id, row.val) }}</span>
                  <ElButton
                    v-if="isVarLong(row.val)"
                    class="var-toggle"
                    link
                    type="primary"
                    size="small"
                    @click="toggleVar(row.id)"
                  >
                    {{ isVarExpanded(row.id) ? '收起' : '展开' }}
                  </ElButton>
                </div>
              </div>
            </div>
            <div v-else class="vars-empty">
              <ElEmpty :description="col.empty" :image-size="60" />
            </div>
          </template>
        </div>
      </div>
    </ElDialog>


    <!-- AI 任务设置弹窗：任务级标题/关联词库/模型/上下文策略/记忆 -->
    <ElDialog
      v-model="aiSettingsVisible"
      title="AI 任务设置"
      :width="isMobile ? '92%' : 560"
      destroy-on-close
    >
      <ElForm :model="aiSettingsForm" label-position="top">
        <ElFormItem label="任务标题">
          <ElInput v-model="aiSettingsForm.title" maxlength="40" show-word-limit placeholder="用于在任务列表中区分" />
        </ElFormItem>
        <ElFormItem label="关联词库文件">
          <ElInput v-model="aiSettingsForm.dic_path" placeholder="如 private/xxx.n，留空则不限定" />
        </ElFormItem>
        <ElFormItem label="所属智能体">
          <ElInput :model-value="aiAgentSwitchLabel" disabled />
          <div class="ai-settings-tip">
            本任务选用的智能体，其工作提示词与可用技能随对话动态生效；同一个智能体可被多个任务共用，在面板顶部菜单切换只套用它那套预设，本任务的对话与记忆保持不变。
          </div>
        </ElFormItem>
        <ElFormItem label="模型">
          <ElInput v-model="aiSettingsForm.model" placeholder="留空则使用全局默认模型" />
        </ElFormItem>
        <ElFormItem label="思考模式">
          <ElSelect v-model="aiSettingsForm.reasoning_mode" style="width: 100%">
            <ElOption label="跟随全局设置" value="inherit" />
            <ElOption label="开启" value="on" />
            <ElOption label="关闭" value="off" />
          </ElSelect>
          <div class="ai-settings-tip">
            开启后 AI 先推理再回答，支持的服务商会返回思维链（可展开查看）。
          </div>
        </ElFormItem>
        <ElFormItem label="推理强度">
          <ElSelect v-model="aiSettingsForm.reasoning_effort" style="width: 100%">
            <ElOption label="跟随全局设置" value="" />
            <ElOption label="低" value="low" />
            <ElOption label="中" value="medium" />
            <ElOption label="高" value="high" />
            <ElOption label="最高（max）" value="max" />
          </ElSelect>
        </ElFormItem>
        <ElFormItem label="工具权限">
          <ElSelect v-model="aiSettingsForm.permission_mode" style="width: 100%">
            <ElOption label="手动审批（查阅文档放行，其余每次确认）" value="manual" />
            <ElOption label="自动审批（项目内读写与运行放行，删除/移动需确认）" value="auto" />
            <ElOption label="完全访问（全部自动执行）" value="full" />
          </ElSelect>
          <div class="ai-settings-tip">
            控制 AI 调用工具时的放行方式；需确认的操作会在对话流中插入审批卡片等待你放行或拒绝。
          </div>
        </ElFormItem>
        <ElFormItem label="自动继续">
          <ElSwitch v-model="aiSettingsForm.auto_continue" inline-prompt active-text="开启" inactive-text="关闭" />
          <div class="ai-settings-tip">
            开启后 AI 因轮数/时间上限收尾时会自动发送「继续」接着处理，无需手动点击。
          </div>
        </ElFormItem>
        <ElFormItem label="自动继续次数">
          <ElInputNumber
            v-model="aiSettingsForm.auto_continue_max"
            :min="0"
            :max="999"
            :step="1"
            :controls="false"
            :disabled="!aiSettingsForm.auto_continue"
            style="width: 120px"
          />
          <div class="ai-settings-tip">连续自动继续的次数上限，0 表示不限制；达到上限仍未结束时暂停并提示。</div>
        </ElFormItem>
        <ElFormItem label="上下文策略">
          <ElSelect v-model="aiSettingsForm.context_mode" style="width: 100%">
            <ElOption label="按需附带（推荐）" value="auto" />
            <ElOption label="每轮附带" value="always" />
            <ElOption label="从不附带" value="never" />
          </ElSelect>
          <div class="ai-settings-tip">
            按需附带：仅首轮、存在编译/运行诊断或提问涉及代码时附带当前词库内容，可节省 token。
          </div>
        </ElFormItem>
        <ElFormItem label="任务记忆">
          <ElInput
            v-model="aiSettingsForm.memory"
            type="textarea"
            :rows="5"
            resize="vertical"
            placeholder="较早对话被压缩后的摘要，可手动编辑"
          />
          <div class="ai-settings-tip">
            <ElButton link size="small" type="primary" :loading="aiCompressing" @click="aiCompressNow">
              立即压缩较早对话
            </ElButton>
            <span class="ai-settings-tip-text">把较早的消息交给 AI 归纳为一段记忆，减少送往模型的上下文长度；原文仍保留在会话中可回看。</span>
          </div>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton type="danger" plain :disabled="!aiSessionId" @click="deleteAISession(aiSessionId)">删除任务</ElButton>
        <ElButton @click="aiSettingsVisible = false">取消</ElButton>
        <ElButton type="primary" @click="saveAISessionSettings">保存</ElButton>
      </template>
    </ElDialog>

    <!-- 智能体管理弹窗：列出全部智能体，支持添加 / 编辑 / 删除与切换 -->
    <ElDialog
      v-model="aiAgentManagerVisible"
      title="智能体管理"
      :width="isMobile ? '92%' : 620"
      destroy-on-close
    >
      <div class="agent-manager-head">
        <span class="agent-manager-tip">智能体是可复用的任务预设，由每个任务各自选用，同一个智能体可被多个任务共用</span>
        <ElButton type="primary" size="small" @click="openAddAIAgentDialog">添加智能体</ElButton>
      </div>
      <div v-loading="aiAgentsLoading" class="agent-manager-list">
        <ElEmpty v-if="!aiAgents.length" description="暂无智能体，点击右上角「添加智能体」" />
        <div v-for="a in aiAgents" :key="a.id" class="agent-manager-item">
          <div class="agent-manager-item-main">
            <div class="agent-manager-item-title">
              <span class="agent-manager-item-name">{{ a.name || '未命名智能体' }}</span>
              <ElTag v-if="a.builtin" type="info" size="small">内置</ElTag>
              <ElTag v-if="currentAgent && currentAgent.id === a.id" type="success" size="small">当前任务已选用</ElTag>
            </div>
            <div class="agent-manager-item-meta">
              <span>模型：{{ a.model || '全局默认' }}</span>
              <span>上下文：{{ agentContextLabel(a.context_mode) }}</span>
              <span>工作提示词：{{ a.prompt ? '已设置' : '未设置' }}</span>
              <span>可用技能：{{ (a.skills || []).length ? (a.skills || []).join('、') : '仅自建技能' }}</span>
            </div>
          </div>
          <div class="agent-manager-item-actions">
            <ElButton
              size="small"
              :disabled="currentAgent && currentAgent.id === a.id"
              @click="switchAIAgent(a)"
            >选用</ElButton>
            <ElButton size="small" @click="openEditAIAgentDialog(a)">编辑</ElButton>
            <ElButton v-if="!a.builtin" size="small" type="danger" plain @click="deleteAIAgent(a)">删除</ElButton>
          </div>
        </div>
      </div>
    </ElDialog>

    <!-- 添加 / 编辑智能体弹窗 -->
    <ElDialog
      v-model="aiAgentDialogVisible"
      :title="aiAgentDialogEditing ? '编辑智能体' : '添加智能体'"
      :width="isMobile ? '92%' : 640"
      destroy-on-close
    >
      <ElForm :model="aiAgentDialogForm" label-position="top">
        <ElFormItem label="名称">
          <ElInput v-model="aiAgentDialogForm.name" maxlength="40" show-word-limit placeholder="如：前端代码审查" />
        </ElFormItem>
        <ElFormItem label="系统提示">
          <ElInput
            v-model="aiAgentDialogForm.system"
            type="textarea"
            :rows="4"
            resize="vertical"
            placeholder="为该智能体设定角色与约束，可留空"
          />
        </ElFormItem>
        <ElFormItem label="工作提示词">
          <ElInput
            v-model="aiAgentDialogForm.prompt"
            type="textarea"
            :rows="8"
            resize="vertical"
            placeholder="本智能体负责的词库场景与工作方式，如：先读取哪个技能、菜单与触发词怎么写、有哪些硬性要求"
          />
          <div class="agent-form-hint">随系统提示注入，仅对该智能体的任务生效；留空则不注入</div>
        </ElFormItem>
        <ElFormItem label="模型">
          <ElSelect
            v-model="aiAgentDialogForm.model"
            style="width: 100%"
            placeholder="留空则使用全局默认模型"
            filterable
            allow-create
            default-first-option
          >
            <ElOption label="全局默认模型" value="" />
            <ElOption v-for="m in aiAgentModelOptions" :key="m" :label="m" :value="m" />
          </ElSelect>
        </ElFormItem>
        <ElFormItem label="上下文策略">
          <ElSelect v-model="aiAgentDialogForm.context_mode" style="width: 100%">
            <ElOption label="按需附带（推荐）" value="auto" />
            <ElOption label="每轮附带" value="always" />
            <ElOption label="从不附带" value="never" />
          </ElSelect>
        </ElFormItem>
        <ElFormItem label="思考模式">
          <ElSelect v-model="aiAgentDialogForm.reasoning_mode" style="width: 100%">
            <ElOption label="跟随全局设置" value="inherit" />
            <ElOption label="开启" value="on" />
            <ElOption label="关闭" value="off" />
          </ElSelect>
        </ElFormItem>
        <ElFormItem label="推理强度">
          <ElSelect v-model="aiAgentDialogForm.reasoning_effort" style="width: 100%">
            <ElOption label="跟随全局设置" value="" />
            <ElOption label="低" value="low" />
            <ElOption label="中" value="medium" />
            <ElOption label="高" value="high" />
            <ElOption label="最高（max）" value="max" />
          </ElSelect>
        </ElFormItem>
        <ElFormItem label="推理模型">
          <ElInput v-model="aiAgentDialogForm.reasoning_model" placeholder="如 deepseek-flash，留空跟随全局" />
        </ElFormItem>
        <ElFormItem label="可用技能">
          <ElCheckboxGroup v-model="aiAgentDialogForm.skills" class="skill-pick-group">
            <ElCheckbox v-for="sk in aiBuiltinSkillOptions" :key="sk.name" :value="sk.name">
              <span class="skill-pick-name">{{ sk.name }}</span>
              <span class="skill-pick-desc">{{ sk.description }}</span>
              <a class="skill-pick-view" @click.stop.prevent="openAISkillView(sk)">查看正文</a>
            </ElCheckbox>
          </ElCheckboxGroup>
          <div class="agent-form-hint">勾选的内置技能会进入本智能体的「可用技能」清单，AI 按需读取其正文；技能列表中的自建技能始终全部可用，无需勾选</div>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="aiAgentDialogVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="aiAgentDialogSaving" @click="onAIAgentDialogConfirm">保存</ElButton>
      </template>
    </ElDialog>

    <!-- 内置技能正文查看弹窗：只读，随程序分发不可修改 -->
    <ElDialog
      v-model="aiSkillViewVisible"
      :title="`查看技能（内置，只读）：${aiSkillViewForm.name}`"
      :width="isMobile ? '92%' : 640"
      append-to-body
    >
      <ElForm label-position="top">
        <ElFormItem label="名称">
          <ElInput v-model="aiSkillViewForm.name" readonly />
        </ElFormItem>
        <ElFormItem label="描述">
          <ElInput v-model="aiSkillViewForm.description" type="textarea" :rows="3" resize="vertical" readonly />
        </ElFormItem>
        <ElFormItem label="正文">
          <ElInput v-model="aiSkillViewForm.content" type="textarea" :rows="14" resize="vertical" readonly />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton type="primary" @click="aiSkillViewVisible = false">关闭</ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<style scoped>
/* ==================== 页面骨架 ==================== */
.page {
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.page-header {
  flex: none;
  margin: 0 0 8px;
  padding: 0 4px;
}

.page-header-flex {
  display: flex;
  align-items: center;
  justify-content: flex-start;
  gap: 12px;
}

.page-header-actions {
  flex: 1;
  display: flex;
  align-items: center;
  gap: 8px;
}

.ai-chat-diag {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  font-size: 13px;
  color: var(--el-color-warning);
}

/* ==================== 已打开文件标签（与词库调试 / 积木编程 / 沙箱测试统一风格） ==================== */
.dic-tabs {
  display: flex;
  align-items: flex-end;
  gap: 4px;
  flex: none;
  /* 标签栏与下方编辑器面板贴合，不留间隔 */
  margin: 0;
  padding: 0 4px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  overflow-x: auto;
  overflow-y: hidden;
  scrollbar-width: thin;
}

.dic-tab {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  flex-shrink: 0;
  max-width: 220px;
  margin-bottom: -1px;
  padding: 7px 12px;
  border: none;
  border-bottom: 2px solid transparent;
  border-radius: 8px 8px 0 0;
  background: transparent;
  font-size: 13px;
  color: var(--el-text-color-regular);
  cursor: pointer;
  user-select: none;
  transition: background-color 0.2s, color 0.2s, border-color 0.2s;
}

.dic-tab:hover {
  background: var(--el-fill-color-light);
  color: var(--el-text-color-primary);
}

.dic-tab.active {
  background: var(--el-fill-color-light);
  border-bottom-color: var(--el-color-primary);
  color: var(--el-color-primary);
  font-weight: 600;
}

/* 拖动落点指示：竖线标记将插入到该标签前/后 */
.dic-tab.tab-drop-before {
  box-shadow: inset 2px 0 0 var(--el-color-primary);
}
.dic-tab.tab-drop-after {
  box-shadow: inset -2px 0 0 var(--el-color-primary);
}

.dic-tab-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 未保存标记：标签右侧小圆点 */
.dic-tab-dirty {
  flex-shrink: 0;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--el-color-warning);
}

.dic-tab-close {
  flex-shrink: 0;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  border-radius: 4px;
}

.dic-tab-close:hover {
  color: var(--el-color-danger);
  background: var(--el-fill-color-darker);
}

.dic-tab-add {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  flex-shrink: 0;
  /* 标签过多时始终贴在右侧可见区，保证「打开」按钮不被滚出视口 */
  position: sticky;
  right: 0;
  z-index: 1;
  margin-bottom: 2px;
  padding: 6px 10px;
  border: 1px dashed var(--el-border-color);
  border-radius: 6px;
  background: var(--el-bg-color);
  font-size: 13px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
  user-select: none;
  transition: color 0.2s, border-color 0.2s, background-color 0.2s;
}

.dic-tab-add:hover {
  color: var(--el-color-primary);
  border-color: var(--el-color-primary-light-5);
  background: var(--el-fill-color-light);
}

/* ==================== 编辑器工作区（编辑器 | 任务列表 | 对话栏） ==================== */
.editor-vars-layout {
  display: flex;
  align-items: stretch;
  /* 各面板卡片之间不留间隔，贴合排列 */
  gap: 0;
  flex: 1 1 auto;
  min-height: 300px;
}

/* 编辑器列：Monaco 编辑器在上，运行输出区在下，占满剩余宽度 */
.editor-col {
  display: flex;
  flex-direction: column;
  flex: 1 1 0;
  min-width: 240px;
  min-height: 0;
  /* 编辑器与运行输出贴合排列（高度由输出区顶部拖拽条调整） */
  gap: 0;
}

.dic-editor {
  box-sizing: border-box;
  flex: 1 1 0;
  min-width: 240px;
  min-height: 0;
  width: 100%;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  overflow: hidden;
  background: var(--el-bg-color);
}

/* 编辑器列内的运行输出：与上方编辑器贴合，间距由输出区顶部拖拽条控制 */
.editor-col .output-zone {
  margin-top: 0;
  flex: 0 1 auto;
}

/* AI 协作版式：任务列表 + 对话栏在左，编辑器在右
   （DOM 顺序仍为 编辑器 → 任务列表 → 对话栏，用 order 调换视觉位置） */
.editor-vars-layout.has-ai .ai-task-panel {
  order: 1;
  flex: 0 1 190px;
  min-width: 150px;
}

.editor-vars-layout.has-ai .ai-panel {
  order: 2;
  flex: 0 1 460px;
  min-width: 280px;
}

.editor-vars-layout.has-ai .editor-col {
  order: 3;
}

/* 滑入 / 滑出过渡（与原页面一致） */
.ai-panel.ai-slide-enter-active,
.ai-panel.ai-slide-leave-active,
.ai-task-panel.ai-slide-enter-active,
.ai-task-panel.ai-slide-leave-active {
  transition: flex-basis 0.3s ease, opacity 0.3s ease, transform 0.3s ease;
}

.ai-panel.ai-slide-enter-from,
.ai-panel.ai-slide-leave-to,
.ai-task-panel.ai-slide-enter-from,
.ai-task-panel.ai-slide-leave-to {
  flex-basis: 0;
  opacity: 0;
  transform: translateX(-24px);
}

/* ==================== 运行输出区（与词库调试页一致） ==================== */
.error-box {
  padding: 12px 14px;
  border: 1px solid var(--el-color-danger-light-5);
  background: var(--el-color-danger-light-9);
  border-radius: 8px;
  color: var(--el-color-danger);
  font-size: 13px;
  white-space: pre-wrap;
  word-break: break-all;
}

/* 输出区域：高度由拖拽条控制（见 outputZoneStyle），避免挤压编辑器 */
.output-zone {
  position: relative;
  flex: 0 0 auto;
  min-height: 80px;
  /* 与上方编辑器 / 工具栏贴合，间距由外层 gap 控制 */
  margin-top: 0;
  overflow: auto;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  background: var(--el-fill-color-light);
}

/* 输出区顶部拖拽条：上下拖动调整输出区高度；吸顶常驻，长输出滚动时也能拖 */
.output-resizer {
  position: sticky;
  top: 0;
  z-index: 3;
  height: 6px;
  cursor: row-resize;
  touch-action: none;
  background: var(--el-fill-color-light);
}

.output-resizer::after {
  content: '';
  display: block;
  width: 34px;
  height: 3px;
  margin: 1px auto 0;
  border-radius: 2px;
  background: var(--el-border-color);
  transition: background 0.2s;
}

.output-resizer:hover::after,
.output-resizer.active::after {
  background: var(--el-color-primary);
}

/* 面板头部页签：吸顶固定，长输出滚动时仍可切换；右侧留给「清空 / 放大 / 复制」按钮；
   top 与顶部拖拽条等高，避免滚动时被拖拽条盖住 */
.output-tabs {
  position: sticky;
  top: 6px;
  z-index: 2;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 6px 8px;
  background: var(--el-fill-color-light);
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.output-tab {
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 3px 10px;
  border-radius: 6px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
  user-select: none;
}

.output-tab:hover {
  color: var(--el-color-primary);
}

.output-tab.active {
  color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
  font-weight: 600;
}

/* 问题数量角标：红色表示含错误，橙色表示仅警告 */
.output-tab-badge {
  min-width: 16px;
  padding: 0 5px;
  border-radius: 8px;
  font-size: 11px;
  line-height: 16px;
  text-align: center;
  color: #fff;
  background: var(--el-color-warning);
}

.output-tab-badge.is-error {
  background: var(--el-color-danger);
}

.output-tab-actions {
  margin-left: auto;
  display: flex;
  align-items: center;
  gap: 8px;
}

/* 「问题」页签：逐条列出聚合后的诊断 */
.output-problems {
  padding: 8px 12px 12px;
}

.output-problem {
  display: flex;
  align-items: baseline;
  gap: 8px;
  padding: 4px 0;
  font-size: 12px;
  line-height: 1.6;
  color: var(--el-color-warning);
}

.output-problem + .output-problem {
  border-top: 1px dashed var(--el-border-color-lighter);
}

.output-problem.is-error {
  color: var(--el-color-danger);
}

.output-problem-level {
  flex: 0 0 auto;
  padding: 0 5px;
  border: 1px solid currentColor;
  border-radius: 4px;
  font-size: 11px;
}

.output-problem-line {
  flex: 0 0 auto;
  opacity: 0.85;
}

.output-problem-text {
  flex: 1 1 auto;
  word-break: break-all;
  white-space: pre-wrap;
}

.output-problems-empty {
  padding-top: 8px;
}

.output-text {
  padding: 12px 76px 12px 14px;
  font-size: 13px;
  font-family: 'JetBrains Mono', Consolas, 'Courier New', monospace;
  color: var(--el-text-color-regular);
  white-space: pre-wrap;
  word-break: break-all;
  min-height: 100%;
  box-sizing: border-box;
}

/* 放大弹窗内输出：取消右侧留白，无高度限制 */
.output-text-full {
  padding: 0;
  max-height: 70vh;
  overflow: auto;
}

/* 运行结果容器：响应信息条 + 正文（源码 / 美化 JSON / 文本分段）纵向排布 */
.webdic-preview {
  display: flex;
  flex-direction: column;
  min-height: 100%;
  box-sizing: border-box;
}

/* 「预览」页签：整页渲染结果，撑满输出区可用高度（放大弹窗内由 .webdic-preview-full 提高下限） */
.output-preview {
  display: flex;
  min-height: 100%;
  box-sizing: border-box;
}

.output-preview .webdic-frame {
  min-height: 100%;
}

/* 响应信息条：词库里的 $设置头部$ 与全局变量输出头部 / 响应状态；
   默认的 200 与 text/html 不显示 */
.webdic-resp {
  flex: 0 0 auto;
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px 10px;
  padding: 8px 12px 0;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.webdic-resp-status {
  padding: 1px 6px;
  border-radius: 4px;
  font-weight: 600;
  color: var(--el-text-color-regular);
  background: var(--el-fill-color);
}

.webdic-resp-item {
  word-break: break-all;
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
}

/* 网页词库检查结论：渲染预览看不出「语句没写进脚本块」，结论摆在预览上方才看得见 */
.webdic-diagnostics {
  flex: 0 0 auto;
  padding: 8px 12px 0;
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.webdic-diagnostic {
  padding: 6px 10px;
  border-radius: 4px;
  font-size: 12px;
  line-height: 1.6;
  word-break: break-all;
  color: #b88230;
  background: rgba(230, 162, 60, 0.12);
  border-left: 3px solid var(--el-color-warning);
}

.webdic-diagnostic-note {
  color: var(--el-text-color-regular);
  background: var(--el-fill-color-light);
  border-left-color: var(--el-border-color);
}

.webdic-frame {
  flex: 1 1 auto;
  width: 100%;
  min-height: 420px;
  border: 0;
  background: #fff;
}

.webdic-source {
  flex: 1 1 auto;
  margin: 0;
  padding: 12px 14px;
  font-size: 13px;
  font-family: 'JetBrains Mono', Consolas, 'Courier New', monospace;
  color: var(--el-text-color-regular);
  white-space: pre-wrap;
  word-break: break-all;
}

.webdic-preview-full .webdic-frame {
  min-height: 70vh;
}

.output-full-body {
  min-height: 120px;
}

.output-placeholder {
  display: flex;
  align-items: center;
  justify-content: center;
  min-height: 100%;
  box-sizing: border-box;
}

.output-img-wrap {
  position: relative;
  display: block;
  width: fit-content;
  max-width: 100%;
  margin: 6px 0;
}

.output-img-wrap .output-img {
  margin: 0;
}

/* 复制图片按钮默认隐藏，hover 图片（桌面）或触摸图片（触屏）时显示，叠加在图片右上角 */
.img-copy-btn {
  position: absolute;
  top: 8px;
  right: 8px;
  z-index: 1;
  opacity: 0;
  pointer-events: none;
  transition: opacity 0.2s;
  background-color: rgba(255, 255, 255, 0.9);
  box-shadow: 0 1px 4px rgba(0, 0, 0, 0.2);
}

.output-img-wrap:hover .img-copy-btn,
.output-img-wrap.img-btn-show .img-copy-btn {
  opacity: 1;
  pointer-events: auto;
}

.output-img {
  display: block;
  max-width: 100%;
  max-height: 280px;
  border-radius: 8px;
  border: 1px solid var(--el-border-color-lighter);
  background: var(--el-fill-color);
}

/* ==================== 变量面板（弹窗内展示） ==================== */
.vars-panel-body {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 14px;
  min-height: 0;
  /* 弹窗内展示：限制整体高度，超出后内部滚动，避免长变量列表撑爆弹窗 */
  max-height: 60vh;
  overflow-y: auto;
}

.vars-col-title {
  margin-bottom: 8px;
  font-size: 12px;
  font-weight: 600;
  color: var(--el-text-color-secondary);
}

.vars-col-title-row {
  display: flex;
  align-items: center;
  gap: 8px;
  cursor: pointer;
  user-select: none;
}

.vars-box {
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  overflow: hidden;
  max-height: 320px;
  overflow-y: auto;
}

.var-row {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding: 6px 10px;
  font-size: 12px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  transition: background-color 0.15s;
}

.var-row:hover {
  background: var(--el-fill-color-light);
}

.var-row:last-child {
  border-bottom: none;
}

.var-key {
  flex-shrink: 0;
  color: var(--el-color-primary);
  font-weight: 600;
}

/* 类对象成员折叠箭头 */
.var-arrow {
  flex-shrink: 0;
  width: 14px;
  text-align: center;
  cursor: pointer;
  color: var(--el-text-color-secondary);
  font-size: 11px;
  line-height: 1.5;
  user-select: none;
}

.var-type {
  flex-shrink: 0;
  margin-top: 1px;
  font-size: 11px;
}

.var-val-wrap {
  flex: 1;
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 2px;
  min-width: 0;
}

.var-val {
  color: var(--el-text-color-regular);
  word-break: break-all;
  white-space: pre-wrap;
}

.var-toggle {
  padding: 0;
  height: auto;
  font-size: 11px;
}

.vars-empty {
  border: 1px dashed var(--el-border-color);
  border-radius: 8px;
  padding: 8px;
}

/* ==================== 打开词库弹窗（目录浏览） ==================== */
.open-file-body {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.open-file-bar {
  display: flex;
  align-items: center;
  gap: 8px;
}

.open-file-bar .el-input {
  flex: 1;
}

.open-file-loading {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  padding: 4px 2px;
}

.open-file-empty {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  padding: 16px 2px;
  text-align: center;
}

.open-file-results {
  max-height: 240px;
  overflow-y: auto;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 6px;
  background: var(--el-fill-color-blank);
}

.open-file-item {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  font-size: 13px;
  color: var(--el-text-color-regular);
  cursor: pointer;
  border-bottom: 1px solid var(--el-border-color-lighter);
  word-break: break-all;
  transition: background-color 0.2s;
}

.open-file-item-name {
  flex: 1;
  min-width: 0;
}

.open-file-item-ops {
  flex: none;
  display: flex;
  align-items: center;
  gap: 10px;
  color: var(--el-text-color-secondary);
  opacity: 0;
  transition: opacity 0.2s;
}

.open-file-item:hover .open-file-item-ops {
  opacity: 1;
}

.open-file-item-ops .el-icon {
  font-size: 15px;
}

.open-file-item-ops .el-icon:hover {
  color: var(--el-color-primary);
}

.open-file-item.is-dir {
  font-weight: 600;
  color: var(--el-color-primary);
}

.open-file-item:last-child {
  border-bottom: none;
}

.open-file-item:hover {
  background: var(--el-fill-color-light);
  color: var(--el-color-primary);
}

/* ==================== 运行配置等弹窗内的零散元素 ==================== */
.auto-run-inline {
  display: flex;
  align-items: center;
  gap: 8px;
  white-space: nowrap;
}

.g-tag-wrap {
  width: 100%;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.g-tag-list {
  display: flex;
  flex-direction: column;
  gap: 6px;
  align-items: flex-start;
}

.g-tag-list .el-tag {
  cursor: pointer;
}

.g-tag-input {
  display: flex;
  gap: 8px;
  align-items: flex-start;
}

.g-tag-input .el-input,
.g-tag-input .el-textarea {
  flex: 1;
}

.timeout-hint {
  margin-left: 8px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* 已无视警告弹窗 */
.ignored-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
  max-height: 320px;
  overflow-y: auto;
}

.ignored-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 8px 10px;
  background: var(--el-fill-color-light);
  border-radius: 6px;
}

.ignored-text {
  font-size: 13px;
  color: var(--el-text-color-primary);
  word-break: break-all;
  line-height: 1.5;
}

/* 关闭运行配置弹窗时的保存确认框 */
.config-save-confirm {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.config-save-text {
  margin: 0;
  font-size: 14px;
  color: var(--el-text-color-regular);
}

.config-save-ask {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
  user-select: none;
}

.config-save-ask input {
  cursor: pointer;
}

/* 删除操作人工确认框 */
.dic-delete-confirm {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.dic-delete-confirm p {
  margin: 0;
  font-size: 14px;
  color: var(--el-text-color-regular);
}

.dic-delete-target {
  word-break: break-all;
  font-family: Consolas, Monaco, monospace;
  color: var(--el-color-danger);
}

/* 高亮配置弹窗 */
.highlight-dialog-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.highlight-tip {
  margin: 0;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  line-height: 1.5;
}

.highlight-error {
  font-size: 13px;
  color: var(--el-color-danger);
}

/* ==================== 页头操作区与内容状态提示 ==================== */
.page-header-actions .header-right-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-left: auto;
}

.dirty-tip {
  display: inline-flex;
  align-items: center;
  padding: 2px 10px;
  border-radius: 999px;
  background: var(--el-color-warning-light-9);
  color: var(--el-color-warning);
  font-size: 12px;
  line-height: 18px;
  white-space: nowrap;
}

/* ================= AI 助手侧栏 ================= */
.ai-panel {
  box-sizing: border-box;
  display: flex;
  flex: 0 1 460px;
  min-width: 280px;
  flex-direction: column;
  gap: 0;
  padding: 0;
  border: 1px solid var(--el-border-color-lighter);
  /* 与本页整体方正的编辑器区保持一致，不做圆角 */
  border-radius: 0;
  background: var(--el-bg-color);
  overflow: hidden;
}

.ai-panel-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex: none;
  padding: 9px 12px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  background: var(--el-fill-color-lighter);
}

.ai-panel-title {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.ai-panel-name {
  overflow: hidden;
  min-width: 0;
  max-width: 220px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 顶部菜单里的智能体切换按钮 */
.ai-agent-switch {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  flex: 0 0 auto;
  height: 22px;
  max-width: 150px;
  margin-left: 6px;
  padding: 0 8px;
  border: 1px solid var(--el-border-color);
  border-radius: 11px;
  background: var(--el-fill-color-blank);
  color: var(--el-text-color-regular);
  font-size: 12px;
  font-weight: 400;
  line-height: 1;
  cursor: pointer;
  transition: border-color 0.2s, color 0.2s, background-color 0.2s;
}

.ai-agent-switch:hover {
  color: var(--el-color-primary);
  border-color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

.ai-agent-switch-name {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}

.ai-panel-actions {
  display: flex;
  align-items: center;
  gap: 2px;
}

.ai-panel-close {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  border-radius: 6px;
  cursor: pointer;
  color: var(--el-text-color-secondary);
  transition: background-color 0.2s, color 0.2s;
}

.ai-panel-close:hover {
  color: var(--el-color-danger);
  background: var(--el-fill-color);
}

.ai-panel-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border-radius: 6px;
  cursor: pointer;
  font-size: 15px;
  color: var(--el-text-color-secondary);
  transition: background-color 0.2s, color 0.2s;
}

.ai-panel-btn:hover {
  color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

/* 任务列表展开时，「设置」旁的任务列表开关高亮 */
.ai-task-toggle.is-on {
  color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

.ai-memory-tag {
  margin-left: 6px;
  vertical-align: middle;
}

/* 上下文用量提示：标题栏右侧的短标签，明细走 title 悬浮 */
.ai-usage-hint {
  margin-left: auto;
  margin-right: 8px;
  padding: 1px 6px;
  font-size: 11px;
  color: var(--el-text-color-secondary);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  white-space: nowrap;
  cursor: default;
}

/* 压缩边界分隔：提示以上较早对话已折叠进任务记忆（原文仍保留可回看） */
.ai-compacted-divider {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 10px 0;
  color: var(--el-text-color-secondary);
  font-size: 11px;
  text-align: center;
}

.ai-compacted-divider::before,
.ai-compacted-divider::after {
  content: '';
  flex: 1;
  height: 1px;
  background: var(--el-border-color-lighter);
}

.ai-compacted-divider-text {
  white-space: nowrap;
}

/* 面板主体：对话区 */
.ai-panel-body {
  display: flex;
  flex: 1;
  min-height: 0;
}

.ai-panel-main {
  display: flex;
  flex: 1;
  min-width: 0;
  min-height: 0;
  flex-direction: column;
}

/* 任务列表左栏：收起时整栏移除，不再保留窄条 */
.ai-task-panel {
  box-sizing: border-box;
  display: flex;
  flex: 0 1 190px;
  min-width: 150px;
  flex-direction: column;
  border: 1px solid var(--el-border-color-lighter);
  /* 与本页整体方正的编辑器区保持一致，不做圆角 */
  border-radius: 0;
  background: var(--el-fill-color-lighter);
  overflow: hidden;
}

.ai-task-panel-head {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: none;
  padding: 6px 8px;
  font-size: 12px;
  font-weight: 600;
  color: var(--el-text-color-secondary);
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.ai-task-panel-title {
  font-size: 12px;
  font-weight: 600;
}

.ai-task-list-count {
  margin-right: auto;
  padding: 0 6px;
  border-radius: 999px;
  background: var(--el-fill-color);
  font-size: 11px;
  font-weight: 400;
}

.ai-task-list-body {
  display: flex;
  flex: 1;
  min-height: 0;
  flex-direction: column;
  gap: 2px;
  overflow-y: auto;
  padding: 6px;
}

.ai-task-item {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: 2px;
  padding: 6px 8px;
  border-radius: 6px;
  cursor: pointer;
  transition: background-color 0.15s, color 0.15s;
}

.ai-task-item:hover {
  background: var(--el-fill-color);
}

.ai-task-item.active {
  background: var(--el-color-primary-light-9);
  color: var(--el-color-primary);
}

.ai-task-item-title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
  font-weight: 600;
}

.ai-task-item-meta {
  display: flex;
  align-items: center;
  gap: 4px;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

/* 任务当前选用的智能体：同一智能体可被多个任务共用，这里仅作提示 */
.ai-task-item-agent {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.ai-task-item.active .ai-task-item-agent {
  color: inherit;
  opacity: 0.8;
}

/* 执行中标记：任务正在生成时替换计数文案，便于切到其它任务后仍能看出谁在跑 */
.ai-task-item-busy-text {
  color: var(--el-color-primary);
  font-weight: 600;
}

.ai-task-item-busy-icon {
  font-size: 11px;
  color: var(--el-color-primary);
}

.ai-task-item.active .ai-task-item-meta {
  color: inherit;
  opacity: 0.8;
}

.ai-task-item-del {
  position: absolute;
  top: 6px;
  right: 6px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  opacity: 0;
  transition: opacity 0.15s, color 0.15s;
}

.ai-task-item:hover .ai-task-item-del {
  opacity: 1;
}

.ai-task-item-del:hover {
  color: var(--el-color-danger);
}

.ai-task-empty {
  padding: 12px 6px;
  font-size: 11px;
  line-height: 1.6;
  text-align: center;
  color: var(--el-text-color-secondary);
}

/* 任务列表头部按钮：新建抽屉 / 返回 / 删除抽屉 */
.ai-task-head-btn {
  font-size: 14px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
  transition: color 0.15s;
}

.ai-task-head-btn:hover {
  color: var(--el-color-primary);
}

/* 抽屉行：任务的收纳分组，点击进入抽屉查看其内任务 */
.ai-task-drawer {
  position: relative;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 8px;
  border-radius: 6px;
  cursor: pointer;
  transition: background-color 0.15s, color 0.15s, box-shadow 0.15s;
}

.ai-task-drawer:hover {
  background: var(--el-fill-color);
}

/* 拖动任务经过抽屉时高亮，提示可放入 */
.ai-task-drawer.drop-target {
  background: var(--el-color-primary-light-9);
  box-shadow: inset 0 0 0 1px var(--el-color-primary-light-5);
  color: var(--el-color-primary);
}

.ai-task-drawer-icon {
  flex: none;
  font-size: 13px;
  color: var(--el-color-warning);
}

.ai-task-drawer-name {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
  font-weight: 600;
}

.ai-task-drawer-count {
  flex: none;
  padding: 0 6px;
  border-radius: 999px;
  background: var(--el-fill-color);
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.ai-task-drawer-del {
  position: absolute;
  top: 50%;
  right: 6px;
  transform: translateY(-50%);
  font-size: 13px;
  color: var(--el-text-color-secondary);
  opacity: 0;
  transition: opacity 0.15s, color 0.15s;
}

.ai-task-drawer:hover .ai-task-drawer-del {
  opacity: 1;
}

.ai-task-drawer-del:hover {
  color: var(--el-color-danger);
}

/* 抽屉内任务的「移出抽屉」按钮：位于删除按钮左侧 */
.ai-task-item-out {
  position: absolute;
  top: 6px;
  right: 24px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  opacity: 0;
  transition: opacity 0.15s, color 0.15s;
}

.ai-task-item:hover .ai-task-item-out {
  opacity: 1;
}

.ai-task-item-out:hover {
  color: var(--el-color-primary);
}

/* 拖拽中的任务：原位置保留占位但不可见，避免命中原元素自身 */
.ai-task-item.is-dragging {
  visibility: hidden;
}

/* 插入落点提示：在目标位置画一条指示线 */
.ai-task-item.before::before,
.ai-task-item.end::after {
  content: '';
  position: absolute;
  left: 6px;
  right: 6px;
  height: 2px;
  border-radius: 1px;
  background: var(--el-color-primary);
}

.ai-task-item.before::before {
  top: -2px;
}

.ai-task-item.end::after {
  bottom: -2px;
}

/* 拖拽时跟随指针的浮层 */
.ai-task-drag-ghost {
  position: fixed;
  z-index: 3000;
  max-width: 160px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  padding: 4px 8px;
  border: 1px solid var(--el-color-primary-light-5);
  border-radius: 6px;
  background: var(--el-bg-color-overlay, #fff);
  box-shadow: 0 4px 12px rgb(0 0 0 / 15%);
  font-size: 12px;
  font-weight: 600;
  color: var(--el-color-primary);
  pointer-events: none;
  transform: translate(12px, 12px);
}

.ai-memory-hint {
  color: var(--el-color-success);
}

.ai-edit-tip {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin: 0 12px 10px;
  padding: 6px 10px;
  border-radius: 8px;
  background: var(--el-color-warning-light-9);
  color: var(--el-color-warning);
  font-size: 12px;
}

/* 当前任务改动文件：AI 本任务内改动过、待用户确认的文件列表，可逐个 / 全部确认保存或驳回 */
.ai-changed-files {
  margin: 0 12px 10px;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  overflow: hidden;
  font-size: 12px;
}

.ai-changed-files-head {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 10px;
  background: var(--el-fill-color-light);
  cursor: pointer;
  user-select: none;
}

.ai-changed-files-caret {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  transition: transform 0.15s;
}

.ai-changed-files-caret.is-open {
  transform: rotate(90deg);
}

.ai-changed-files-title {
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.ai-changed-files-count {
  min-width: 16px;
  padding: 0 5px;
  border-radius: 8px;
  background: var(--el-color-primary-light-8);
  color: var(--el-color-primary);
  text-align: center;
  line-height: 16px;
}

.ai-changed-files-ops {
  display: flex;
  align-items: center;
  margin-left: auto;
}

.ai-changed-files-ops .el-button + .el-button {
  margin-left: 6px;
}

.ai-changed-files-body {
  max-height: 180px;
  overflow-y: auto;
  padding: 4px 0;
}

.ai-changed-file {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 3px 10px;
}

.ai-changed-file:hover {
  background: var(--el-fill-color-lighter);
}

/* 行内「保存 / 驳回」紧挨着，收窄 Element 默认的按钮间距 */
.ai-changed-file .el-button + .el-button {
  margin-left: 2px;
}

.ai-changed-file-action {
  flex: none;
  padding: 0 4px;
  border-radius: 4px;
  font-size: 11px;
  line-height: 16px;
  background: var(--el-fill-color);
  color: var(--el-text-color-secondary);
}

.ai-changed-file-action.is-delete {
  background: var(--el-color-danger-light-9);
  color: var(--el-color-danger);
}

.ai-changed-file-action.is-write,
.ai-changed-file-action.is-save {
  background: var(--el-color-primary-light-9);
  color: var(--el-color-primary);
}

.ai-changed-file-path {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  cursor: pointer;
  color: var(--el-text-color-regular);
}

.ai-changed-file-path:hover {
  color: var(--el-color-primary);
  text-decoration: underline;
}

.ai-changed-file-edits {
  flex: none;
  color: var(--el-text-color-placeholder);
}

.ai-import-input {
  display: none;
}
.ai-settings-tip {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px;
  margin-top: 4px;
  font-size: 12px;
  line-height: 1.6;
  color: var(--el-text-color-secondary);
}

.ai-msg-list {
  display: flex;
  flex: 1;
  min-height: 0;
  flex-direction: column;
  gap: 12px;
  overflow-y: auto;
  padding: 12px;
}

.ai-empty {
  font-size: 12px;
  line-height: 1.8;
  color: var(--el-text-color-secondary);
}

/* 工具调用审批卡片（对话流内联，等用户放行 / 拒绝） */
.ai-approval {
  display: flex;
  flex-direction: column;
  gap: 6px;
  padding: 10px 12px;
  border: 1px solid var(--el-color-warning-light-5);
  border-radius: 8px;
  background: var(--el-color-warning-light-9);
}

.ai-approval-head {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  font-weight: 600;
  color: var(--el-color-warning-dark-2);
}

.ai-approval-icon {
  font-size: 15px;
}

.ai-approval-title {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}

.ai-approval-args {
  word-break: break-all;
  font-size: 12px;
  line-height: 1.6;
  color: var(--el-text-color-primary);
}

.ai-approval-tip {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.ai-approval-actions {
  display: flex;
  gap: 8px;
  margin-top: 2px;
}

.ai-empty p {
  margin: 0;
}

.ai-empty kbd {
  display: inline-block;
  min-width: 14px;
  padding: 1px 5px;
  border: 1px solid var(--el-border-color);
  border-bottom-width: 2px;
  border-radius: 4px;
  background: var(--el-fill-color-light);
  font-family: inherit;
  font-size: 11px;
}

.ai-msg {
  display: flex;
  flex-direction: column;
  gap: 4px;
  width: 100%;
  max-width: 100%;
}

/* 消息底部行：时间记录常显，操作按钮悬停显示（Codex 式）；整行铺满，操作按钮靠右 */
.ai-msg-footer {
  display: flex;
  align-items: center;
  gap: 8px;
  align-self: stretch;
  min-height: 18px;
}

/* 操作按钮默认隐藏，悬停该条消息时才显示 */
.ai-msg-tools {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-left: auto;
  opacity: 0;
  transition: opacity 0.15s;
}

/* 时间记录：常显，弱化配色 */
.ai-msg-time {
  font-size: 11px;
  line-height: 18px;
  color: var(--el-text-color-placeholder);
  white-space: nowrap;
}

.ai-msg:hover .ai-msg-tools,
.ai-msg-tools:focus-within {
  opacity: 1;
}

/* 消息正文：AI 消息全宽流式排版，用户消息右对齐气泡 */
.ai-msg-text {
  padding: 2px 0;
  font-size: 12px;
  line-height: 1.7;
  word-break: break-word;
}

/* 用户消息：内容靠右，气泡宽度随内容收缩 */
.ai-msg-user {
  align-items: flex-end;
}

.ai-msg-user .ai-msg-footer {
  align-self: flex-end;
}

.ai-msg-user .ai-msg-text {
  max-width: 85%;
  padding: 7px 10px;
  border-right: 2px solid var(--el-color-primary);
  border-radius: 8px 0 0 8px;
  background: var(--el-color-primary-light-9);
  color: var(--el-text-color-primary);
  white-space: pre-wrap;
}

/* 用户消息附带的图片：缩略图网格，点击可放大预览 */
.ai-msg-images {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  margin-bottom: 6px;
}

.ai-msg-image {
  width: 120px;
  height: 120px;
  border-radius: 8px;
  overflow: hidden;
  cursor: pointer;
}

/* AI 消息：全宽 Markdown，无气泡背景 */
.ai-msg-markdown {
  color: var(--el-text-color-primary);
}

/* Markdown 排版：段落/标题/列表/代码块/引用 */
.ai-msg-markdown :deep(p) {
  margin: 0 0 6px;
}

.ai-msg-markdown :deep(p:last-child) {
  margin-bottom: 0;
}

.ai-msg-markdown :deep(h1),
.ai-msg-markdown :deep(h2),
.ai-msg-markdown :deep(h3),
.ai-msg-markdown :deep(h4) {
  margin: 8px 0 4px;
  font-size: 13px;
  font-weight: 600;
  line-height: 1.5;
}

.ai-msg-markdown :deep(ul),
.ai-msg-markdown :deep(ol) {
  margin: 0 0 6px;
  padding-left: 18px;
}

.ai-msg-markdown :deep(li) {
  margin: 1px 0;
}

.ai-msg-markdown :deep(code) {
  padding: 1px 4px;
  border-radius: 3px;
  background: var(--el-fill-color);
  font-family: Consolas, Monaco, 'Courier New', monospace;
  font-size: 11px;
}

.ai-msg-markdown :deep(pre) {
  margin: 6px 0;
  padding: 8px 10px;
  border-radius: 6px;
  background: var(--el-fill-color);
  overflow-x: auto;
}

.ai-msg-markdown :deep(pre code) {
  padding: 0;
  background: transparent;
  font-size: 11px;
  line-height: 1.6;
}

/* 围栏代码块：语言标签 + 行号栏 + 复制按钮 */
.ai-msg-markdown :deep(.ai-code-block) {
  margin: 8px 0;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 6px;
  overflow: hidden;
  background: var(--el-fill-color-light);
}

.ai-msg-markdown :deep(.ai-code-head) {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 4px 8px 4px 10px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  background: var(--el-fill-color);
}

.ai-msg-markdown :deep(.ai-code-lang) {
  color: var(--el-text-color-secondary);
  font-size: 11px;
  line-height: 1;
  user-select: none;
}

.ai-msg-markdown :deep(.ai-code-copy) {
  min-width: 44px;
  padding: 2px 8px;
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  background: var(--el-bg-color);
  color: var(--el-text-color-regular);
  font-size: 11px;
  line-height: 1.4;
  text-align: center;
  cursor: pointer;
  transition: color 0.15s, border-color 0.15s;
}

.ai-msg-markdown :deep(.ai-code-copy:hover) {
  border-color: var(--el-color-primary);
  color: var(--el-color-primary);
}

.ai-msg-markdown :deep(.ai-code-copy.is-copied) {
  border-color: var(--el-color-success);
  color: var(--el-color-success);
}

.ai-msg-markdown :deep(.ai-code-body) {
  display: flex;
  align-items: stretch;
}

.ai-msg-markdown :deep(.ai-code-gutter) {
  flex: none;
  padding: 8px 6px 8px 10px;
  border-right: 1px solid var(--el-border-color-lighter);
  color: var(--el-text-color-placeholder);
  font-family: Consolas, Monaco, 'Courier New', monospace;
  font-size: 11px;
  line-height: 1.6;
  text-align: right;
  user-select: none;
  -webkit-user-select: none;
}

.ai-msg-markdown :deep(.ai-code-gutter span) {
  display: block;
}

.ai-msg-markdown :deep(.ai-code-pre) {
  flex: 1;
  min-width: 0;
  margin: 0;
  padding: 8px 10px;
  border-radius: 0;
  background: transparent;
  overflow-x: auto;
}

.ai-msg-markdown :deep(blockquote) {
  margin: 6px 0;
  padding: 2px 10px;
  border-left: 3px solid var(--el-border-color);
  color: var(--el-text-color-secondary);
}

.ai-msg-markdown :deep(table) {
  border-collapse: collapse;
  margin: 6px 0;
  font-size: 11px;
}

.ai-msg-markdown :deep(th),
.ai-msg-markdown :deep(td) {
  padding: 3px 8px;
  border: 1px solid var(--el-border-color-lighter);
}

.ai-msg-markdown :deep(a) {
  color: var(--el-color-primary);
}

.ai-msg-error {
  color: var(--el-color-danger);
}

/* 生成被中断提示：内容可能不完整，需要用户留意 */
.ai-msg-interrupted {
  display: flex;
  align-items: center;
  gap: 6px;
  margin: 6px 0;
  padding: 6px 10px;
  border: 1px solid var(--el-color-warning-light-5);
  border-radius: 4px;
  background: var(--el-color-warning-light-9);
  color: var(--el-color-warning-dark-2);
  font-size: 12px;
  line-height: 1.5;
}

.ai-msg-interrupted-icon {
  flex-shrink: 0;
}

/* 底部状态指示：spinner + 阶段 + 计时（Codex 式单行指示器） */
.ai-status {
  display: flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.ai-status-time {
  color: var(--el-text-color-placeholder);
}

/* 思考过程：模型思考文字平铺，工具调用块折叠成卡片；总头显示工具次数与本次任务耗时 */
.ai-reasoning {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

/* 总头：一次折叠 / 展开整个思考区（平铺的思考文字 + 全部工具调用块） */
.ai-reasoning-head.ai-reasoning-head-total {
  font-weight: 600;
  color: var(--el-text-color-regular);
  cursor: pointer;
}

.ai-reasoning-head.ai-reasoning-head-total:hover {
  color: var(--el-color-primary);
}

/* 思考区内容容器：总头收起时整体隐藏 */
.ai-reasoning-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.ai-reasoning-item {
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  overflow: hidden;
  background: var(--el-fill-color-lighter);
}

/* 思考文字：直接平铺，不折叠 */
.ai-reasoning-plain {
  padding: 8px 10px;
  font-size: 12px;
  line-height: 1.7;
  color: var(--el-text-color-secondary);
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 260px;
  overflow-y: auto;
}

.ai-reasoning-head {
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 5px 8px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
  user-select: none;
}

.ai-reasoning-head:hover {
  color: var(--el-color-primary);
}

/* 折叠标题：首行摘要（占满剩余宽度并省略）+ 耗时 */
.ai-reasoning-title {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ai-reasoning-time {
  flex: none;
  color: var(--el-text-color-placeholder);
  font-size: 11px;
}

.ai-reasoning-icon {
  transition: transform 0.2s;
}

.ai-reasoning-icon.is-open {
  transform: rotate(90deg);
}

.ai-reasoning-body {
  padding: 8px 10px;
  border-top: 1px solid var(--el-border-color-lighter);
  font-size: 12px;
  line-height: 1.7;
  color: var(--el-text-color-secondary);
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 260px;
  overflow-y: auto;
}

/* ================= AI 输入框（对话框）：卡片式输入 + 底部工具栏 ================= */
.ai-input-row {
  display: flex;
  flex: none;
  flex-direction: column;
  align-items: stretch;
  padding: 10px 12px;
  border-top: 1px solid var(--el-border-color-lighter);
  background: var(--el-fill-color-blank);
}

.ai-composer {
  display: flex;
  flex-direction: column;
  border: 1px solid var(--el-border-color);
  border-radius: 12px;
  background: var(--el-fill-color-light);
  transition: border-color 0.2s, box-shadow 0.2s;
}

/* 聚焦时高亮卡片边框 */
.ai-composer.is-focus {
  border-color: var(--el-color-primary);
  box-shadow: 0 0 0 1px var(--el-color-primary-light-7) inset;
}

/* 有图片拖到输入卡片上：整卡高亮，提示可以松手 */
.ai-composer.is-dragging {
  border-color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

/* 隐藏的图片选择框：由「+ → 上传图片」触发 */
.ai-composer-file {
  display: none;
}

/* 待发送图片缩略图：可单张移除，上传中显示加载占位 */
.ai-composer-images {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  padding-bottom: 8px;
}

.ai-composer-image {
  position: relative;
  width: 56px;
  height: 56px;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  overflow: hidden;
  background: var(--el-fill-color-blank);
}

.ai-composer-image img {
  display: block;
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.ai-composer-image.is-loading {
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--el-text-color-secondary);
}

.ai-composer-image-del {
  position: absolute;
  top: 0;
  right: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 16px;
  height: 16px;
  padding: 0;
  border: none;
  border-radius: 0 0 0 8px;
  background: rgba(0, 0, 0, 0.55);
  color: #fff;
  font-size: 10px;
  line-height: 1;
  cursor: pointer;
}

.ai-composer-image-del:hover {
  background: rgba(0, 0, 0, 0.75);
}

.ai-composer-field {
  position: relative;
  padding: 8px 12px 0;
}

/* 输入域融入卡片：去掉 textarea 自身的边框与底色 */
.ai-composer-field :deep(.el-textarea),
.ai-composer-field :deep(.el-textarea__inner) {
  width: 100%;
}

.ai-composer-field :deep(.el-textarea__inner) {
  padding: 0;
  /* 右侧留出星标位置，避免正文被「优化输出」按钮遮挡 */
  padding-right: 26px;
  border: none;
  box-shadow: none;
  background: transparent;
  font-size: 13px;
  line-height: 1.6;
  color: var(--el-text-color-primary);
}

.ai-composer-field :deep(.el-textarea__inner:focus) {
  box-shadow: none;
}

/* 右上角星标：优化输出（把输入框内容交给 AI 改写优化） */
.ai-composer-spark {
  position: absolute;
  top: 8px;
  right: 12px;
  display: inline-flex;
  padding: 0;
  border: none;
  background: transparent;
  color: var(--el-color-primary);
  opacity: 0.85;
  cursor: pointer;
  transition: opacity 0.2s, transform 0.2s;
}

.ai-composer-spark:hover {
  opacity: 1;
  transform: scale(1.1);
}

.ai-composer-spark.is-disabled {
  opacity: 0.35;
  cursor: not-allowed;
  transform: none;
}

/* 优化中：星标旋转，且不接受再次点击 */
.ai-composer-spark.is-loading {
  opacity: 1;
  cursor: default;
  animation: ai-spark-spin 1s linear infinite;
}

@keyframes ai-spark-spin {
  to {
    transform: rotate(360deg);
  }
}

/* 底部工具栏 */
.ai-composer-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  min-width: 0;
  padding: 4px 8px 8px;
}

.ai-composer-bar-left,
.ai-composer-bar-right {
  display: flex;
  align-items: center;
  gap: 2px;
  min-width: 0;
}

.ai-composer-bar-right {
  flex: 0 1 auto;
  justify-content: flex-end;
  gap: 4px;
}

/* 工具栏图标按钮 */
.ai-tool-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 2px;
  height: 26px;
  min-width: 26px;
  padding: 0 5px;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--el-text-color-regular);
  font-size: 13px;
  cursor: pointer;
  transition: background-color 0.2s, color 0.2s;
}

.ai-tool-btn:hover {
  background: var(--el-fill-color-dark);
  color: var(--el-text-color-primary);
}

.ai-tool-btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}

.ai-tool-btn.is-on {
  color: var(--el-color-primary);
}

.ai-tool-btn.is-recording {
  color: var(--el-color-danger);
  background: var(--el-color-danger-light-9);
}

/* 带文字的按钮（盾牌 / 智能体切换）：允许收缩，避免窄面板溢出 */
.ai-tool-btn-wide {
  flex: 0 1 auto;
  min-width: 0;
}

.ai-tool-label {
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font-size: 12px;
}

.ai-tool-caret {
  font-size: 10px;
  opacity: 0.7;
}

/* ---- 智能体管理弹窗 ---- */
.agent-manager-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 12px;
}

.agent-manager-tip {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.agent-manager-list {
  min-height: 80px;
}

.agent-manager-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 12px;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  margin-bottom: 8px;
  background: var(--el-fill-color-blank);
}

.agent-manager-item-main {
  min-width: 0;
}

.agent-manager-item-title {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.agent-manager-item-name {
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}

.agent-manager-item-meta {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 14px;
  margin-top: 4px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.agent-manager-item-actions {
  flex: 0 0 auto;
  display: flex;
  gap: 6px;
}

/* 智能体弹窗：字段补充说明与内置技能勾选 */
.agent-form-hint {
  margin-top: 4px;
  font-size: 12px;
  line-height: 1.6;
  color: var(--el-text-color-secondary);
}

.skill-pick-group {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 6px;
  width: 100%;
}

.skill-pick-group :deep(.el-checkbox) {
  height: auto;
  margin-right: 0;
  white-space: normal;
  align-items: flex-start;
}

.skill-pick-name {
  font-weight: 600;
}

.skill-pick-desc {
  margin-left: 6px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* 内置技能「查看正文」入口：不触发展开/勾选，仅打开只读弹窗 */
.skill-pick-view {
  margin-left: 8px;
  font-size: 12px;
  color: var(--el-color-primary);
  cursor: pointer;
}

.skill-pick-view:hover {
  text-decoration: underline;
}

/* 模型下拉：融入工具栏的无边框选择器 */
.ai-composer-model {
  flex: 0 1 auto;
  width: 132px;
  min-width: 0;
}

.ai-composer-model :deep(.el-select__wrapper) {
  min-height: 26px;
  padding: 0 6px;
  border: none;
  box-shadow: none;
  background: transparent;
}

.ai-composer-model :deep(.el-select__wrapper.is-focused) {
  box-shadow: none;
}

.ai-composer-model :deep(.el-select__placeholder),
.ai-composer-model :deep(.el-select__selected-item) {
  font-size: 12px;
  color: var(--el-text-color-regular);
}

/* 发送按钮：圆角方块 + 上箭头 */
.ai-send-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 30px;
  padding: 0;
  border: none;
  border-radius: 8px;
  background: var(--el-color-primary);
  color: #fff;
  font-size: 15px;
  cursor: pointer;
  transition: background-color 0.2s, opacity 0.2s;
}

.ai-send-btn:hover:not(:disabled) {
  background: var(--el-color-primary-light-3);
}

.ai-send-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

/* 生成中：发送按钮切换为「终止」，用警示色区分 */
.ai-send-btn.is-stop {
  background: var(--el-color-danger);
}

.ai-send-btn.is-stop:hover:not(:disabled) {
  background: var(--el-color-danger-light-3);
}
/* ==================== 本页布局覆盖（任务列表 + 对话栏在左，编辑器在右） ==================== */
.editor-vars-layout.has-ai .ai-task-panel {
  flex: 0 1 200px;
  min-width: 150px;
}

@media (min-width: 769px) and (max-width: 1180px) {
  .editor-col {
    min-width: 0;
  }

  .dic-editor {
    min-width: 0;
  }

  .editor-vars-layout.has-ai .ai-task-panel {
    flex: 0 1 160px;
    min-width: 130px;
  }

  .editor-vars-layout.has-ai .ai-panel {
    flex: 0 1 340px;
    min-width: 260px;
  }
}

@media (max-width: 768px) {
  .page {
    overflow-y: auto;
  }

  /* 操作按钮增多时允许换行，避免顶部栏横向溢出 */
  .page-header-actions {
    flex-wrap: wrap;
  }

  /* 窄屏下改为纵向堆叠 */
  .editor-vars-layout {
    flex-direction: column;
    min-height: 0;
  }

  /* 编辑器高度随视口自适应，并占满整行 */
  .editor-col {
    flex: none;
    width: 100%;
  }

  .dic-editor,
  .editor-vars-layout.has-ai .ai-panel {
    flex: none;
    width: 100%;
    height: 50vh;
    min-height: 300px;
  }

  .editor-vars-layout.has-ai .ai-task-panel {
    flex: none;
    width: 100%;
    height: 32vh;
    min-height: 180px;
  }

  .output-zone {
    height: auto;
    min-height: 220px;
  }
}

@media (max-width: 480px) {
  .page-header-flex {
    flex-direction: column;
    align-items: stretch;
    gap: 10px;
  }

  .page-header-actions {
    width: 100%;
  }

  .page-header-actions .el-button {
    flex: 1;
    margin-left: 0;
  }

  .dic-editor,
  .editor-vars-layout.has-ai .ai-panel {
    height: 45vh;
    min-height: 260px;
  }

  .output-zone {
    min-height: 200px;
  }

  /* 全局变量输入：两输入框与按钮改为纵向排列 */
  .g-tag-input {
    flex-direction: column;
    align-items: stretch;
  }

  .g-tag-input .el-input,
  .g-tag-input .el-textarea {
    flex: none;
    width: 100%;
  }

  .g-tag-input .el-button {
    align-self: flex-end;
    width: 100%;
  }
}
</style>

