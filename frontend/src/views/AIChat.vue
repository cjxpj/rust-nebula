<script setup>
import { ref, computed, onMounted, onBeforeUnmount, watch, inject, h, nextTick } from 'vue'
import {
  Setting, Expand, Fold, Download, Upload, Close, ArrowDown, ArrowUp,
  ArrowRightBold, ArrowLeftBold, Warning, Plus, Loading, Delete,
  MagicStick, Microphone, VideoPause, FolderOpened, Document,
  DocumentChecked, VideoPlay, Brush, DocumentAdd, FolderAdd, Edit,
} from '@element-plus/icons-vue'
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
import { panelPrefs, loadPanelPrefs } from '@/panelPrefs.js'
import MarkdownIt from 'markdown-it'

const { isMobile } = useMobile()

// 作为常驻左侧 AI 面板嵌入时，只渲染任务列表与对话区
const props = defineProps({
  panelOnly: { type: Boolean, default: false },
})

const isDarkMode = inject('isDarkMode')

const dicForm = ref({
  path: '',
  trigger: 'main',
  g: [],
  timeout: 15,
  historyMax: 50,
})
const hasOpenFile = computed(() => !!dicForm.value.path.trim())
const dicContent = ref('')
const contentDirty = ref(false)
const openTabs = ref([])
// IDE 模式下隐藏 AI 任务列表 / 对话区；常驻面板模式下始终显示
const workspaceMode = inject('workspaceMode', null)
const aiVisible = computed(() => props.panelOnly || !workspaceMode || workspaceMode.value === 'solo')
const isWebDic = computed(() => /\.wn$/i.test(dicForm.value.path.trim()))
const editorLanguage = computed(() => (isWebDic.value ? 'nebula-web' : 'nebula'))

const result = ref(null)
const runError = ref('')
const runWarnings = ref([])

const activeDiagnostics = ref([])
const activeRuntimeErrorLine = ref(null)
const diagnosticsCount = ref(0)
const aiSaveDiagnostics = ref(null)
const aiChangedLinesMap = ref({})

const dicBrowseItems = ref([])
const dicBrowseLoading = ref(false)
const dicBrowseDir = ref('private')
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

// 词库路径比较用键：统一斜杠并忽略大小写，避免绝对路径 / 相对路径写法不一致误丢诊断
function dicPathKey(p) {
  return String(p || '').replace(/\\/g, '/').replace(/^\.\//, '').toLowerCase()
}

const editorEl = ref(null)
let editor = null
let suppressChange = false
let errorDecorations = []
let warningDecorations = []
let changedDecorations = []

// 清空当前诊断状态与高亮
function resetDiagnostics() {
  activeDiagnostics.value = []
  activeRuntimeErrorLine.value = null
  diagnosticsCount.value = 0
  clearErrorHighlight()
  clearWarningHighlight()
}

// 只保留当前文件的诊断，避免引入词库的告警串到当前文件；被「无视」的同类警告不再高亮
function applyDiagnostics(issues, runtimeErrorLine) {
  const path = dicForm.value.path.trim()
  const curPath = dicPathKey(path)
  const list = (Array.isArray(issues) ? issues : []).filter(
    (w) => !w || !w.file || dicPathKey(w.file) === curPath
  )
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

const IGNORE_WARNING_COMMAND = 'nebula.dic.ignoreWarning'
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
  editor.revealLineInCenter(valid[0].line)
}

// 创建编辑器实例（DOM 就绪后调用一次；未打开文件时只读）
function createEditor() {
  if (editor || !editorEl.value) return
  editor = monaco.editor.create(editorEl.value, {
    value: dicContent.value,
    language: editorLanguage.value,
    readOnly: !hasOpenFile.value,
    theme: isDarkMode.value ? 'nebula-dark' : 'nebula-light',
    automaticLayout: true,
    minimap: { enabled: false },
    fontSize: 13,
    lineHeight: 20,
    glyphMargin: true,
    fontFamily: "'JetBrains Mono', Consolas, 'Courier New', monospace",
    lineNumbers: 'on',
    folding: true,
    scrollBeyondLastLine: false,
    wordWrap: 'on',
    tabSize: 4,
    insertSpaces: false,
    roundedSelection: false,
    renderWhitespace: 'selection',
    scrollbar: { verticalScrollbarSize: 10, horizontalScrollbarSize: 10 },
    padding: { top: 8, bottom: 8 },
    quickSuggestions: false,
    suggestOnTriggerCharacters: true,
    fixedOverflowWidgets: true,
    contextmenu: false,
  })
  editor.onDidChangeModelContent(() => {
    if (suppressChange) return
    dicContent.value = editor.getValue()
    contentDirty.value = true
    if (dicForm.value.path) {
      persistContentCache(dicForm.value.path, dicContent.value)
    }
    schedulePushHistory()
    scheduleAutoSave()
    scheduleLiveCheck()
  })
  editor.onDidChangeCursorPosition(() => schedulePersistViewState())
  editor.onDidScrollChange(() => schedulePersistViewState())
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveContent())
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyZ, () => undoContent())
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyY, () => redoContent())
  addScopedKeybinding(
    editor,
    monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.KeyZ,
    () => redoContent()
  )
  addScopedKeybinding(
    editor,
    monaco.KeyMod.Shift | monaco.KeyMod.Alt | monaco.KeyCode.KeyA,
    () => {}
  )
  editor.onContextMenu((e) => {
    if (e && e.event) e.event.preventDefault()
  })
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

// 光标定位到变更区域起点，并平滑滚动到该位置
function applyHistoryText(target) {
  dicContent.value = target
  if (!editor) return
  const model = editor.getModel()
  const current = editor.getValue()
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
  const pos = model.getPositionAt(offset)
  editor.setPosition(pos)
  editor.revealPositionInCenter(pos)
}

watch(hasOpenFile, (open) => {
  editor?.updateOptions({ readOnly: !open })
})

watch(editorLanguage, (lang) => {
  const model = editor?.getModel()
  if (model) monaco.editor.setModelLanguage(model, lang)
})

watch(isDarkMode, (dark) => {
  editor?.updateOptions({ theme: dark ? 'nebula-dark' : 'nebula-light' })
})

// ================= 词库内容本地缓存 =================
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

const VIEW_STATE_DEBOUNCE = 200
let viewStateTimer = null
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
  nextTick(() => {
    if (!editor) return
    editor.setScrollTop(s.scrollTop || 0)
    editor.setScrollLeft(s.scrollLeft || 0)
  })
}

const contentLoading = ref(false)
const saving = ref(false)
const saveRun = ref(false)
const autoSave = ref(false)
const running = ref(false)
const configVisible = ref(false)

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
  canUndo.value =
    history.index > 0 || (history.index === 0 && history.stack[0] !== '')
  canRedo.value = history.index < history.stack.length - 1
}

function pushHistory(content) {
  if (history.stack[history.index] === content) return
  history.stack = history.stack.slice(0, history.index + 1)
  history.stack.push(content)
  const max = Math.max(1, Number(dicForm.value.historyMax) || 50)
  if (history.stack.length > max) history.stack.shift()
  history.index = history.stack.length - 1
  saveHistory(dicForm.value.path, history)
  updateUndoState()
}

function schedulePushHistory() {
  clearTimeout(historyTimer)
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
    applyDiagnostics(data && data.warnings, null)
    ElMessage.success('已重置为文件内容')
  } catch (e) {
    console.warn('重置失败:', e)
    ElMessage.error('重置失败: ' + (e.message || '未知错误'))
  } finally {
    contentLoading.value = false
  }
}

const AUTO_SAVE_DEBOUNCE = 1000
let autoSaveTimer = null

const LIVE_CHECK_DEBOUNCE = 700
let liveCheckTimer = null
let liveCheckSeq = 0

// 编辑停顿后做一次编译检查（不运行词库），实时刷新警告 / 错误行高亮
function scheduleLiveCheck() {
  clearTimeout(liveCheckTimer)
  const path = dicForm.value.path.trim()
  if (!path || path.toLowerCase().endsWith('.wn') || contentLoading.value) return
  liveCheckTimer = setTimeout(() => runLiveCheck(path), LIVE_CHECK_DEBOUNCE)
}

async function runLiveCheck(path) {
  if (path !== dicForm.value.path.trim() || contentLoading.value) return
  const seq = ++liveCheckSeq
  try {
    const data = await apiPost({ type: 'dic_check', data: { path, content: dicContent.value } })
    if (seq !== liveCheckSeq || path !== dicForm.value.path.trim()) return
    applyDiagnostics(data && data.warnings, null)
  } catch (e) {
    // 实时检查失败时保留已有标注，下次输入会重试
  }
}

// 编辑停顿后自动写入词库文件（不触发运行、不弹提示）
function scheduleAutoSave() {
  clearTimeout(autoSaveTimer)
  if (!autoSave.value) return
  const path = dicForm.value.path.trim()
  if (!path) return
  autoSaveTimer = setTimeout(() => {
    if (path === dicForm.value.path.trim() && contentDirty.value) {
      doAutoSave(path)
    }
  }, AUTO_SAVE_DEBOUNCE)
}

// 只替换变化区域（保持光标与滚动位置不跳动），并抑制 change 事件避免重新标脏；结果写入历史保证撤销链完整
function syncSavedFormat(content) {
  if (!content || content === dicContent.value) return
  flushPendingHistory()
  dicContent.value = content
  if (editor) {
    const model = editor.getModel()
    const current = editor.getValue()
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
  if (contentLoading.value) return
  try {
    const data = await apiPost({
      type: 'dic_save_content',
      data: { path, content: dicContent.value, format: panelPrefs.formatOnSave },
    })
    contentDirty.value = false
    clearContentCache(path)
    syncSavedFormat(data && data.content)
    applyDiagnostics(data && data.warnings, null)
    if (saveRun.value) {
      const scrollY = window.scrollY
      await runDic(true)
      window.scrollTo(0, scrollY)
    }
  } catch (e) {
    console.warn('自动保存词库失败:', e)
  }
}

async function saveContent() {
  if (!dicForm.value.path.trim()) {
    ElMessage.warning('请先选择词库文件')
    return
  }
  if (contentLoading.value) {
    ElMessage.warning('内容加载中，请稍候再保存')
    return
  }
  saving.value = true
  try {
    const data = await apiPost({
      type: 'dic_save_content',
      data: { path: dicForm.value.path.trim(), content: dicContent.value, format: panelPrefs.formatOnSave },
    })
    contentDirty.value = false
    clearContentCache(dicForm.value.path.trim())
    ElMessage.success('词库已保存')
    syncSavedFormat(data && data.content)
    applyDiagnostics(data && data.warnings, null)
    if (saveRun.value) {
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

const NEVER_ASK_CONFIG_KEY = 'nebula_dic_debug_never_ask'
const configDirty = ref(false)
let configSnapshot = null
let configLoadSeq = 0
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
    JSON.stringify(a.g || []) === JSON.stringify(b.g || [])
  )
}

// 应用配置对象到表单
function applyConfig(saved) {
  if (!saved) return
  if (saved.trigger !== undefined) dicForm.value.trigger = saved.trigger
  if (saved.g !== undefined) {
    dicForm.value.g = Array.isArray(saved.g)
      ? saved.g.filter(Boolean)
      : String(saved.g).split('\n').map((s) => s.trim()).filter(Boolean)
    setInjectedGVars(dicForm.value.g)
  }
  if (saved.saveRun !== undefined) saveRun.value = saved.saveRun
  if (saved.autoSave !== undefined) autoSave.value = saved.autoSave
  if (saved.timeout !== undefined) dicForm.value.timeout = saved.timeout
  if (saved.historyMax && saved.historyMax > 0) {
    dicForm.value.historyMax = saved.historyMax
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
    if (seq !== configLoadSeq) return
    if (data && Object.keys(data).length > 0 && !configDirty.value) {
      applyConfig(data)
      applied = true
    }
  } catch (e) {
    console.warn('读取运行配置失败:', e)
  } finally {
    if (seq === configLoadSeq && applied) {
      configSnapshot = buildConfig()
      configDirty.value = false
    }
  }
}

// 构造配置对象（词库文件由标签栏「打开」选择，不纳入运行配置）
function buildConfig() {
  return {
    trigger: dicForm.value.trigger,
    g: [...dicForm.value.g],
    saveRun: saveRun.value,
    autoSave: autoSave.value,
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

watch(
  [
    () => dicForm.value.trigger,
    () => dicForm.value.g,
    saveRun,
    autoSave,
    // timeout 也参与脏检测，否则只改超时时不会触发保存
    () => dicForm.value.timeout,
    // 历史记录数量同样参与脏检测
    () => dicForm.value.historyMax,
  ],
  () => {
    configDirty.value = !configsEqual(buildConfig(), configSnapshot)
    setInjectedGVars(dicForm.value.g)
  },
  { deep: true }
)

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
      discardAndClose()
    })
}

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
    }
  }
  clearViewState(oldPath)
  tab.path = newPath
  if (lastActivePath === oldPath) lastActivePath = newPath
  if (dicForm.value.path.trim() === oldPath) {
    dicForm.value.path = newPath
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
  const cached = getContentCache(path)
  if (cached !== null) {
    setEditorValue(cached)
    restoreViewState(path)
    contentDirty.value = true
    initHistory(path, cached)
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
    applyDiagnostics(data && data.warnings, null)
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

const isWebDicResult = computed(() => !!(result.value && result.value.webDic))
const webDicWarnings = computed(() => {
  const r = result.value
  return r && r.webDic && Array.isArray(r.warnings) ? r.warnings : []
})
const webDicNotice = computed(() => {
  const r = result.value
  if (!r || !r.webDic || !r.renderNote) return ''
  return (webDicWarnings.value.length || !r.scriptBlockCount) ? r.renderNote : ''
})
const respHeaders = computed(() => {
  const r = result.value
  return r && Array.isArray(r.respHeaders) ? r.respHeaders : []
})
const respStatus = computed(() => {
  const r = result.value
  return r && r.respStatus ? String(r.respStatus) : '200'
})
const respContentType = computed(() => {
  const hit = respHeaders.value.find((h) => String(h.key || '').toLowerCase() === 'content-type')
  return hit ? String(hit.value || '').toLowerCase() : ''
})
const visibleRespHeaders = computed(() =>
  respHeaders.value.filter((h) => {
    if (String(h.key || '').toLowerCase() !== 'content-type') return true
    const v = String(h.value || '').toLowerCase()
    return !(v.includes('html') || v.includes('xhtml'))
  })
)
const showRespBar = computed(() => visibleRespHeaders.value.length > 0 || respStatus.value !== '200')
const isHtmlOutput = computed(() => {
  const ct = respContentType.value
  if (ct.includes('json')) return false
  if (ct.includes('html') || ct.includes('xhtml')) return true
  return !ct && isWebDicResult.value
})
const outputRenderMode = computed(() => {
  const ct = respContentType.value
  if (ct.includes('json')) return 'json'
  if (isWebDicResult.value) return 'source'
  return ct.includes('html') || ct.includes('xhtml') ? 'source' : 'segments'
})
const respJsonText = computed(() => {
  const raw = String((result.value && result.value.output) || '')
  try {
    return JSON.stringify(JSON.parse(raw), null, 2)
  } catch (e) {
    return raw
  }
})

const OUTPUT_HEIGHT_KEY = 'nebula_dic_debug_output_height'
const OUTPUT_MIN_HEIGHT = 80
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

const outputTab = ref('output')
const showPreviewTab = computed(() => !runError.value && !!result.value && isHtmlOutput.value)
watch(showPreviewTab, (v) => {
  if (!v && outputTab.value === 'preview') outputTab.value = 'output'
})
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
  const value = gValueInput.value.replace(/\s+$/, '')
  if (!key) {
    ElMessage.warning('键名不能为空')
    return
  }
  if (!/^[一-龥A-Za-z0-9_]+$/.test(key)) {
    ElMessage.warning('键名只能包含中文、字母、数字和下划线')
    return
  }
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

// ================= 运行词库 =================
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
    if (!skipSave) {
      const saved = await apiPost({
        type: 'dic_save_content',
        data: {
          path: dicForm.value.path.trim(),
          content: dicContent.value,
          format: panelPrefs.formatOnSave,
        },
      })
      contentDirty.value = false
      clearContentCache(dicForm.value.path.trim())
      syncSavedFormat(saved && saved.content)
    }
    const runTimeoutSec = Number(dicForm.value.timeout) || 0
    const reqTimeout = runTimeoutSec > 0 ? runTimeoutSec * 1000 + 300000 : 1800000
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
    if (data && data.webDic) {
      runWarnings.value = (data && data.warnings) ? data.warnings : []
      if (!data.path || data.path === dicForm.value.path.trim()) {
        applyDiagnostics(runWarnings.value, data && data.errorLine)
      }
      if (data.timedOut) ElMessage.warning('网页词库执行超时，已强制中断')
      return
    }
    runWarnings.value = (data && data.warnings) ? data.warnings : []
    applyDiagnostics(runWarnings.value, data && data.errorLine)
    if (data && data.compileError) {
      runError.value = data.compileError
    }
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

const outputSegments = computed(() => {
  const r = result.value
  if (!r) return []
  if (Array.isArray(r.segments)) return r.segments
  return parseOutputSegments(String(r.output || ''))
})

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

watch(contentDirty, (v) => {
  const tab = activeTab()
  if (tab) tab.dirty = v
})

// 拼接当前浏览目录下的相对路径（浏览根为空表示应用目录根）
function joinBrowsePath(name) {
  const dir = (dicBrowseDir.value || '').trim().replace(/^\/+|\/+$/g, '')
  return dir ? dir + '/' + name : name
}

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
    return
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
  result.value = { ...d }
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
  if (!d.path || d.path === dicForm.value.path.trim()) {
    resetDiagnostics()
    applyDiagnostics(runWarnings.value, d.errorLine)
  }
  if (d.timedOut) ElMessage.warning('AI 运行词库超时，已强制中断')
}

const aiLoading = ref(false)
const aiInput = ref('')
const aiInputImages = ref([])
const aiImageUploading = ref(0)
const aiComposerDragging = ref(false)
const aiImageURLs = ref({})
const aiImageLoading = {}
const aiMessages = ref([])
const aiListEl = ref(null)

const aiStreamSeq = ref(0)
const aiStreamId = ref('')
const aiStreamPhase = ref('')
const aiStreamElapsed = ref(0)
let aiStreamStartAt = 0
let aiStreamTimer = null
let offAIStreamPush = null
const aiStreamSessionId = ref('')
let aiStreamMsgs = null
const aiStopping = ref(false)
let aiAdoptedStreamId = ''

const aiApprovals = ref([])
let offAIToolApprovalPush = null
let offAIFileChangedPush = null
let offAIFileDiffPush = null
const aiChangedFiles = ref([])
const aiChangedOpen = ref(true)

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
  if (m.reasoning && !Array.isArray(m.reasoningBlocks)) m.reasoningBlocks = aiSplitReasoning(m.reasoning)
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

// 每轮思考、每次工具调用各成一块；思考文字直接平铺，工具调用块折叠查看
function aiSplitReasoning(text) {
  return String(text || '')
    .split(/\n{2,}/)
    .map((t) => t.trim())
    .filter((t) => t)
    .map((t) => ({ text: t, open: false }))
}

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

let aiRetryTimer = null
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

const aiBusyInCurrentSession = computed(
  () => aiLoading.value && aiStreamSessionId.value === aiSessionId.value
)

const aiBusySessionId = computed(() =>
  aiLoading.value && aiStreamSessionId.value ? aiStreamSessionId.value : ''
)

const aiBusyOtherSession = computed(() => aiLoading.value && !aiBusyInCurrentSession.value)

const aiStoppingInCurrentSession = computed(() => aiStopping.value && aiBusyInCurrentSession.value)

const aiBusySessionTitle = computed(() => {
  const s = aiSessions.value.find((x) => x.id === aiBusySessionId.value)
  return (s && s.title) || '其它任务'
})

// 最终界面随后端响应返回的会话快照刷新（见 applyAIChatResult）。
async function cancelAIGeneration() {
  if (aiStopping.value) return
  const streamId = aiStreamSessionId.value === aiSessionId.value ? aiStreamId.value : ''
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
  finishAIAdoptedStream(streamId)
}

// 收尾：以 ai_stream_end 的最终内容为准，记录思考与整体耗时
function finishAIStreamMsg(msg, data) {
  if (data && typeof data.content === 'string') msg.content = data.content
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

let aiResumeTimer = null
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
    return
  }
  if (aiResumeSessionId !== id || aiSessionId.value !== id) return
  if (!data || data.status !== 'ok' || !data.session) return
  const remote = (data.session.messages || []).map(normalizeAIMsg)
  const remoteLast = remote[remote.length - 1]
  const stillDraft = !!(remoteLast && remoteLast.role === 'assistant' && remoteLast.draft)
  if (!stillDraft) {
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
    localLast.content = remoteLast.content
    if (remoteLast.reasoning !== localLast.reasoning) aiSetReasoning(localLast, remoteLast.reasoning)
    localLast.streaming = true
    localLast.reasoningStreaming = true
  } else {
    remoteLast.streaming = true
    remoteLast.reasoningStreaming = true
    if (remoteLast.reasoning) aiSetReasoning(remoteLast, remoteLast.reasoning)
    aiSession.value = data.session
    aiMessages.value = remote
  }
  if (remoteLast.content) {
    if (aiWaitState && aiWaitState.sessionId === id) clearAIWaitState()
    aiStreamPhase.value = '生成中'
  } else {
    aiStreamPhase.value = '思考中'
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
  applyAIWaitPhase()
  startAIStreamTimer(startAtMs)
  if (aiResumeTimer) clearInterval(aiResumeTimer)
  aiResumeTimer = setInterval(pollAISessionDraft, 1500)
}

// 打开任务后判断是否需要恢复：末尾仍是未收尾的草稿消息，说明后端还在生成
function maybeResumeAIGeneration() {
  if (aiLoading.value && aiStreamSessionId.value === aiSessionId.value) {
    applyAIWaitPhase()
    return
  }
  const last = aiMessages.value[aiMessages.value.length - 1]
  if (!last || last.role !== 'assistant' || !last.draft) {
    if (aiWaitState && aiWaitState.sessionId === aiSessionId.value) clearAIWaitState()
    return
  }
  last.streaming = true
  last.reasoningStreaming = true
  if (last.reasoning) aiSetReasoning(last, last.reasoning)
  startAIResumeWatch(aiSessionId.value, last.time ? last.time * 1000 : 0)
  aiStreamPhase.value = last.content ? '生成中' : '思考中'
  applyAIWaitPhase()
  scrollAIToBottom()
}

// 与页面自己发起的请求表现一致（「终止」按钮、耗时计时同样可用）
function adoptAIStream(streamId) {
  if (aiResumeTimer) {
    clearInterval(aiResumeTimer)
    aiResumeTimer = null
  }
  aiResumeSessionId = ''
  aiAdoptedStreamId = streamId
  aiStreamId.value = streamId
  aiStreamSessionId.value = aiSessionId.value
  clearAIWaitState()
  aiStreamPhase.value = '思考中'
  startAIStreamTimer()
  aiLoading.value = true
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
  if (type === 'ai_stream_auto_continue_paused') {
    if (!data.session_id || data.session_id === aiSessionId.value) {
      ElMessage.warning(`已连续自动继续 ${Number(data.max) || 0} 次，自动继续已暂停，可手动点击「继续」`)
    }
    return
  }
  if (!aiStreamId.value || id !== aiStreamId.value) {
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
  if (type === 'ai_stream_dic_run') {
    applyAIRunResult(data)
    clearAIWaitState()
    aiStreamPhase.value = '生成中'
    return
  }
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
      startAIWaitCountdown(data, 'retry')
      return
    }
    if (data.kind === 'wait') {
      startAIWaitCountdown(data, 'wait')
      return
    }
    const text = String(data.text || '')
    if (!text) return
    if (data.kind === 'reasoning') {
      if (!msg.reasoningAt) msg.reasoningAt = Date.now()
      msg.reasoning = (msg.reasoning || '') + text
      aiAppendReasoning(msg, text)
      msg.reasoningStreaming = true
    } else {
      if (!msg.reasoningEndAt) msg.reasoningEndAt = Date.now()
      msg.reasoningStreaming = false
      msg.content = (msg.content || '') + text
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

// 同步编辑器内容、标签路径与文件树，避免编辑器停留在旧内容、随后点运行时又把旧内容写回磁盘。
function handleAIFileChangedPush(msg) {
  if (!msg || msg.type !== 'ai_file_changed') return
  const d = msg.data || {}
  const action = d.action
  const path = (d.path || '').trim()
  const newPath = (d.new_path || '').trim()
  if (!path) return
  const isActive = dicForm.value.path.trim() === path
  refreshAIChangedFiles()

  if (action === 'delete') {
    dropTabsUnder(path, true)
    loadDicDir(dicBrowseDir.value)
    return
  }

  if (action === 'rename' || action === 'move') {
    if (!newPath) return
    const prefix = path.replace(/\/+$/, '') + '/'
    const childTabs = openTabs.value.filter((t) => t.path.startsWith(prefix)).map((t) => t.path)
    for (const cp of childTabs) {
      migrateTabPath(cp, newPath.replace(/\/+$/, '') + '/' + cp.slice(prefix.length))
    }
    migrateTabPath(path, newPath)
    loadDicDir(dicBrowseDir.value)
    return
  }

  loadDicDir(dicBrowseDir.value)
  const hasPushedWarnings = Array.isArray(d.warnings)
  const pushed = hasPushedWarnings ? d.warnings : []
  const curPath = dicPathKey(path)
  const list = pushed.filter((w) => w && (!w.file || dicPathKey(w.file) === curPath))
  const errCount = list.filter((w) => w.level === 'error').length
  const warnCount = list.length - errCount
  const tab = openTabs.value.find((t) => t.path === path)
  if (tab && (tab.dirty || (isActive && contentDirty.value))) {
    ElMessage.warning(`AI 已更新 ${path}，但编辑器里还有未保存的修改，本次改动未自动同步`)
    return
  }
  clearContentCache(path)
  if (isActive) {
    loadDicContent(path)
  } else if (/\.(n|wn)$/i.test(path)) {
    openChangedFile(path)
  }
  if (hasPushedWarnings) {
    aiSaveDiagnostics.value = list.length ? { path, warnings: list } : null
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
  if (!aiStreamSessionId.value || aiStreamSessionId.value === aiSessionId.value) {
    aiMessages.value.push({ role: 'assistant', content: errText, error: true, time: Math.floor(Date.now() / 1000) })
  }
}

// 判断是否为 WebSocket 连接中断错误（区别于业务错误/超时）：此时后端可能仍在生成，应转轮询恢复而非标错
function isAIConnectionError(e) {
  const msg = String((e && e.message) || '')
  return msg.includes('WebSocket disconnected') || msg.includes('WebSocket connection closed')
}

// 返回后端响应（失败返回 null，错误已就地标注；连接中断则转轮询恢复）。
async function postAIChatStream(payload) {
  const streamId = 'ais' + Date.now() + '_' + ++aiStreamSeq.value
  const sid = payload.session_id || aiSessionId.value
  const ownerId = sid || aiSessionId.value
  aiStreamId.value = streamId
  aiStreamSessionId.value = aiSessionId.value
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
  aiStreamMsgs = aiMessages.value
  scrollAIToBottom()

  let recovered = false
  try {
    const data = await apiPost(
      { type: 'ai_chat', data: { ...payload, stream_id: streamId } },
      { noRetry: true, timeout: 720000 }
    )
    if (!data || data.status !== 'ok') {
      markAIChatError(streamId, (data && data.error) || 'AI 请求失败')
      return null
    }
    applyAIChatResult(data, streamId, ownerId)
    return data
  } catch (e) {
    if (isAIConnectionError(e) && sid) {
      recovered = true
      startAIResumeWatch(sid, aiStreamStartAt)
      return null
    }
    markAIChatError(streamId, e.message || 'AI 请求失败')
    return null
  } finally {
    if (aiStreamId.value === streamId) aiStreamId.value = ''
    if (recovered) {
      scrollAIToBottom()
    } else {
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

const aiSessions = ref([])
const aiTasksCollapsed = ref(false)

// 任务列表宽度：拖动右边缘调整，宽度记在 localStorage
const AI_TASK_WIDTH_KEY = 'nebula_ai_task_width'
const AI_TASK_MIN_WIDTH = 140
const AI_TASK_MAX_WIDTH = 340

function clampAiTaskWidth(width) {
  const w = Number(width)
  const base = Number.isFinite(w) && w > 0 ? w : props.panelOnly ? 170 : 190
  return Math.min(AI_TASK_MAX_WIDTH, Math.max(AI_TASK_MIN_WIDTH, base))
}

let storedAiTaskWidth = 0
try {
  storedAiTaskWidth = Number(localStorage.getItem(AI_TASK_WIDTH_KEY)) || 0
} catch (e) {
  storedAiTaskWidth = 0
}
const aiTaskWidth = ref(storedAiTaskWidth > 0 ? clampAiTaskWidth(storedAiTaskWidth) : 0)
let aiTaskResize = null

function startAiTaskResize(e) {
  if (e.button !== 0) return
  const panel = e.currentTarget.previousElementSibling
  const containerWidth = e.currentTarget.parentElement?.clientWidth || window.innerWidth
  aiTaskResize = {
    startX: e.clientX,
    // 尚未手动设置宽度时，取当前布局实际宽度作为起点
    startWidth:
      aiTaskWidth.value ||
      panel?.getBoundingClientRect().width ||
      (props.panelOnly ? 170 : 190),
    // 给右侧对话区留出最小宽度
    maxWidth: Math.max(AI_TASK_MIN_WIDTH, Math.min(AI_TASK_MAX_WIDTH, containerWidth - 260)),
  }
  document.body.style.userSelect = 'none'
  document.addEventListener('mousemove', onAiTaskResizeMove)
  document.addEventListener('mouseup', stopAiTaskResize)
  e.preventDefault()
}

function onAiTaskResizeMove(e) {
  if (!aiTaskResize) return
  const next = aiTaskResize.startWidth + (e.clientX - aiTaskResize.startX)
  aiTaskWidth.value = Math.min(aiTaskResize.maxWidth, Math.max(AI_TASK_MIN_WIDTH, next))
}

function stopAiTaskResize() {
  aiTaskResize = null
  document.body.style.userSelect = ''
  document.removeEventListener('mousemove', onAiTaskResizeMove)
  document.removeEventListener('mouseup', stopAiTaskResize)
}

watch(aiTaskWidth, (width) => {
  try {
    localStorage.setItem(AI_TASK_WIDTH_KEY, String(Math.round(width)))
  } catch (e) {
    // 忽略隐私模式 / 配额不足导致的写入失败
  }
})

onBeforeUnmount(() => {
  stopAiTaskResize()
})

const aiTaskDrawers = ref([])
const aiTaskOrder = ref({})
const aiTaskDrawerId = ref('')
let aiTaskLayoutSaving = false
let aiTaskLayoutDirty = false

const aiTaskDrag = ref(null)
const aiTaskDragVisible = ref(false)
let aiTaskDragStart = null
let aiTaskDragMoved = false
let aiTaskDragSuppressClick = false
const AI_TASK_DRAG_TOLERANCE = 4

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
const aiSession = ref(null)
const aiSessionUsage = ref(null)
const aiCompactedCount = computed(() => {
  const s = aiSession.value
  return s && Number(s.compacted_up_to) > 0 ? Number(s.compacted_up_to) : 0
})
const aiUsageText = computed(() => {
  const u = aiSessionUsage.value
  if (!u || !u.context_length) return ''
  return `上下文 ${Math.round(Number(u.ratio || 0) * 100)}%`
})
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
const aiEditingIndex = ref(-1)
const aiSettingsVisible = ref(false)
const aiSettingsForm = ref({ title: '', dic_path: '', model: '', context_mode: 'auto', permission_mode: 'auto', auto_continue: true, auto_continue_max: 8, memory: '', reasoning_mode: 'inherit', reasoning_effort: '' })
const aiCompressing = ref(false)
const aiImportInputEl = ref(null)
const aiThinkingSaving = ref(false)
const aiGlobalReasoning = ref(false)

const aiAgents = ref([])
const aiAgentsLoading = ref(false)
const aiDefaultAgentId = ref('')
const aiAgentManagerVisible = ref(false)
const aiAgentDialogVisible = ref(false)
const aiAgentDialogEditing = ref(false)
const aiAgentDialogSaving = ref(false)
const aiAgentDialogForm = ref(newAIAgentForm())
const aiBuiltinSkillOptions = ref([])
const aiSkillViewVisible = ref(false)
const aiSkillViewForm = ref({ name: '', description: '', content: '' })
const currentAgent = computed(() => aiAgentMatch((aiSession.value && aiSession.value.agent_id) || ''))

// 按 id 找智能体，找不到（空值 / 已失效 / 列表未加载）时回退到默认智能体
function aiAgentMatch(id) {
  const key = String(id || '')
  const hit = key ? aiAgents.value.find((a) => a.id === key) : null
  return hit || aiAgents.value.find((a) => a.id === aiDefaultAgentId.value) || null
}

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

const aiAgentModelOptions = computed(() => aiModelSelectOptions.value)

const AI_AGENT_CONTEXT_LABEL = { auto: '按需附带', always: '每轮附带', never: '从不附带' }

// 智能体上下文策略 → 中文标签
function agentContextLabel(v) {
  return AI_AGENT_CONTEXT_LABEL[v] || AI_AGENT_CONTEXT_LABEL.auto
}

const AI_COMPOSER_PLACEHOLDER = '帮你编写代码、调试 Bug、优化性能等开发工作，交付生产级代码产物。'
const aiComposerPlaceholder = AI_COMPOSER_PLACEHOLDER
const aiInputFocused = ref(false)
const aiOptimizing = ref(false)
const aiModelOptions = ref([])
const aiVoiceListening = ref(false)
const aiVoiceSupported = ref(false)
let aiVoiceRecognition = null
let aiVoiceBase = ''

const aiComposerModel = computed({
  get: () => (aiSession.value && aiSession.value.model) || '',
  set: (v) => { aiSelectComposerModel(v) },
})

const aiModelSelectOptions = computed(() => {
  const list = [...aiModelOptions.value]
  const cur = (aiSession.value && aiSession.value.model) || ''
  if (cur && !list.includes(cur)) list.push(cur)
  return list
})

const aiContextMode = computed(() => (aiSession.value && aiSession.value.context_mode) || 'auto')

const aiPermissionMode = computed(() => (aiSession.value && aiSession.value.permission_mode) || 'auto')
const aiPermissionLabel = computed(() => {
  const m = aiPermissionMode.value
  if (m === 'manual') return '手动审批'
  if (m === 'full') return '完全访问'
  return '自动审批'
})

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

const AI_IMAGE_MAX_BYTES = 20 * 1024 * 1024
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

const aiImageFileInput = ref(null)
function pickAIImages() {
  if (aiImageFileInput.value) aiImageFileInput.value.click()
}

function onAIImageFilePicked(e) {
  const files = (e.target && e.target.files) || []
  uploadAIImages(files)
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

// 写文件类工具只允许作用于编辑器已打开的文件：未打开时先确认打开
async function ensureWriteTargetOpened(tool, argsJSON) {
  const name = String(tool || '')
  if (name !== 'write_file' && name !== 'save_dic') return true
  let a = {}
  try {
    a = JSON.parse(argsJSON || '{}') || {}
  } catch (e) {
    a = {}
  }
  const path = String(a.path || '').trim()
  if (!path) return true
  if (openTabs.value.some((t) => t.path === path)) return true
  try {
    await ElMessageBox.confirm(
      `「${path}」还没有在编辑器中打开，AI 只能写入已打开的文件。是否打开该文件？`,
      '需要打开文件',
      { confirmButtonText: '打开文件', cancelButtonText: '拒绝写入', type: 'warning' },
    )
  } catch (e) {
    return false
  }
  openTab(path)
  return true
}

// 审批请求推送：后端在需要人工放行时推送，插入内联卡片等待用户答复
function handleAIToolApprovalPush(msg) {
  if (!msg || msg.type !== 'ai_tool_approval') return
  const d = msg.data || {}
  const id = String(d.id || '')
  if (!id) return
  if (aiSessionId.value && d.session_id && d.session_id !== aiSessionId.value) return
  if (aiApprovals.value.some((x) => x.id === id)) return
  const item = {
    id,
    session_id: d.session_id || '',
    tool: d.tool || '',
    args: d.args || '',
    time: d.time || 0,
  }
  ensureWriteTargetOpened(item.tool, item.args).then((ok) => {
    if (!ok) {
      respondAIToolApproval(item, false)
      return
    }
    if (aiApprovals.value.some((x) => x.id === id)) return
    aiApprovals.value.push(item)
    if (aiLoading.value) aiStreamPhase.value = '等待授权'
    scrollAIToBottom()
  })
}

// 用户在内联卡片上放行 / 拒绝后回传结果，唤醒后端阻塞中的对话协程
async function respondAIToolApproval(item, allow) {
  if (!item || !item.id) return
  if (allow && !(await ensureWriteTargetOpened(item.tool, item.args))) return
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

const hasDiagnostics = computed(() => diagnosticsCount.value > 0)

// 折叠/展开左侧任务列表
function toggleAITasks() {
  aiTasksCollapsed.value = !aiTasksCollapsed.value
}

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

const aiSessionMap = computed(() => {
  const m = new Map()
  for (const s of aiSessions.value) m.set(s.id, s)
  return m
})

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

const aiRootTasks = computed(() => aiTasksIn(''))
const aiOpenDrawer = computed(() => aiTaskDrawers.value.find((d) => d.id === aiTaskDrawerId.value) || null)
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
    return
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
  if (!item) return { container, index: -1 }
  const dragId = aiTaskDrag.value ? aiTaskDrag.value.id : ''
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
    if (sid !== aiSessionId.value) return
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
      if (dicForm.value.path.trim() === p) loadDicContent(p)
    } else {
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
    if (aiStreamSessionId.value === id && aiStreamMsgs) {
      aiMessages.value = aiMessages.value.filter((m) => !m.draft)
      const live = aiStreamMsgs.find((m) => m.streamId && m.streamId === aiStreamId.value)
      if (live && !aiMessages.value.some((m) => m.streamId === live.streamId)) {
        aiMessages.value.push(live)
      }
    }
    aiEditingIndex.value = -1
    await loadAIPendingApprovals(id)
    await refreshAIChangedFiles()
    applyChangedHighlight()
    maybeResumeAIGeneration()
    scrollAIToBottom()
  } catch (e) {
    ElMessage.error(e.message || '加载任务失败')
  }
}

// agentID 指定新任务选用的智能体，缺省时沿用当前任务的智能体
async function createAISession(title, agentID) {
  try {
    await refreshAISessions()
    const blank = aiSessions.value.find((s) => !s.message_count)
    if (blank) {
      await openAISession(blank.id)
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
    aiMoveTaskTo(data.session.id, '', 0)
    saveAITaskLayout()
    aiSession.value = data.session
    aiSessionUsage.value = null
    aiMessages.value = []
    aiApprovals.value = []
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
      aiChangedFiles.value = []
      clearChangedHighlight()
    }
    await refreshAISessions()
    aiForgetTask(id)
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
  if (!msg || msg.role !== 'user' || aiBusyInCurrentSession.value) return
  aiInput.value = msg.content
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
  if (aiBusyInCurrentSession.value || !aiSessionId.value) return
  const msg = aiMessages.value[idx]
  if (!msg) return
  const keep = msg.role === 'assistant' ? idx : idx + 1
  aiLoading.value = true
  try {
    await apiPost({ type: 'truncate_ai_messages', data: { id: aiSessionId.value, keep } }, { noRetry: true })
    aiMessages.value = aiMessages.value.slice(0, keep)
    scrollAIToBottom()
    const lastUser = [...aiMessages.value].reverse().find((m) => m.role === 'user')
    const payload = { session_id: aiSessionId.value }
    if (shouldAttachAIContext(lastUser ? lastUser.content : '')) payload.context = dicAIContext()
    await postAIChatStream(payload)
  } catch (e) {
    aiMessages.value.push({ role: 'assistant', content: e.message || 'AI 请求失败', error: true, time: Math.floor(Date.now() / 1000) })
  } finally {
    if (!aiResumeSessionId && !aiStreamId.value) {
      clearAIWaitState()
      finishAIBusy()
    }
    scrollAIToBottom()
  }
}

// streamId 非空时，把流式占位消息上的思考链与耗时迁移到刷新后的最后一条 AI 消息
function applyAIChatResult(data, streamId, ownerId) {
  const owner = ownerId || aiStreamSessionId.value
  if (owner && owner !== aiSessionId.value) return
  const streamed = streamId ? findAIStreamMsg(streamId) : null
  const streamMeta = streamed && {
    reasoning: streamed.reasoning,
    reasoningMs:
      streamed.reasoningMs ||
      (streamed.reasoningAt ? (streamed.reasoningEndAt || Date.now()) - streamed.reasoningAt : 0),
    elapsedMs: streamed.elapsedMs || (aiStreamStartAt ? Date.now() - aiStreamStartAt : 0),
  }
  if (data.session) {
    const live =
      aiAdoptedStreamId && aiAdoptedStreamId === aiStreamId.value
        ? aiMessages.value.find((m) => m.streamId && m.streamId === aiAdoptedStreamId)
        : null
    aiSession.value = data.session
    aiSessionUsage.value = data.usage || null
    let msgs = (data.session.messages || []).map(normalizeAIMsg)
    if (live) {
      if (msgs.length && msgs[msgs.length - 1].role === 'assistant' && msgs[msgs.length - 1].draft) {
        msgs = msgs.slice(0, -1)
      }
      msgs.push(live)
    }
    aiMessages.value = msgs
    const reasoning = (streamMeta && streamMeta.reasoning) || data.reasoning
    if (reasoning) {
      for (let i = aiMessages.value.length - 1; i >= 0; i--) {
        const m = aiMessages.value[i]
        if (m.role === 'assistant') {
          aiSetReasoning(m, reasoning)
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

// 输入框快捷键：回车直接发送，Ctrl/Cmd+Enter 换行（便于输入多行内容）
function onAIComposerKeydown(e) {
  if (e.key !== 'Enter') return
  if (e.ctrlKey || e.metaKey) return
  if (e.isComposing) return
  e.preventDefault()
  sendAIMessage()
}

async function sendAIMessage(preset) {
  if (aiBusyInCurrentSession.value || aiStopping.value) return
  const text = (typeof preset === 'string' ? preset : aiInput.value).trim()
  const images = typeof preset === 'string' ? [] : aiInputImages.value.slice()
  if (!text && !images.length) return
  if (!dicForm.value.path.trim()) {
    ElMessage.warning('请先打开词库文件')
    return
  }
  let sess = aiSession.value
  try {
    if (aiEditingIndex.value >= 0 && sess) {
      await apiPost(
        { type: 'truncate_ai_messages', data: { id: sess.id, keep: aiEditingIndex.value } },
        { noRetry: true }
      )
      aiMessages.value = aiMessages.value.slice(0, aiEditingIndex.value)
      aiEditingIndex.value = -1
    }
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
watch(
  () => dicForm.value.path,
  (path) => {
    const p = (path || '').trim()
    if (lastActivePath && lastActivePath !== p) {
      persistViewState(lastActivePath)
    }
    lastActivePath = p
    if (p !== path) {
      dicForm.value.path = p
      return
    }
    if (p) {
      if (!openTabs.value.some((t) => t.path === p)) {
        openTabs.value.push({ path: p, dirty: false })
      }
      loadDicContent(p)
      persistTabs()
      const tab = openTabs.value.find((t) => t.path === p)
      if (tab) tab.dirty = contentDirty.value
      result.value = null
      runError.value = ''
      runWarnings.value = []
      resetDiagnostics()
      scrollActiveTabIntoView()
    } else {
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

onMounted(async () => {
  loadConfig()
  loadPanelPrefs()
  loadDicFuncs()
  createEditor()
  offDeleteConfirmPush = onPush(handleDeleteConfirmPush)
  document.addEventListener('touchstart', onDocTouchStart, { passive: true })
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
  const sessionPath = ((aiSession.value && aiSession.value.dic_path) || '').trim()
  if (!dicForm.value.path.trim() && sessionPath) openTab(sessionPath)
})

onBeforeUnmount(() => {
  document.removeEventListener('touchstart', onDocTouchStart)
  aiTaskDragCleanup()
  clearTimeout(historyTimer)
  clearTimeout(autoSaveTimer)
  clearTimeout(liveCheckTimer)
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
    }
    aiVoiceRecognition = null
  }
})
</script>

<template>
  <div class="page" :class="{ 'ai-panel-only': panelOnly }">
    <div v-if="!panelOnly" class="page-header page-header-flex">
      <div class="page-header-actions">
        <ElButton :icon="Setting" text title="运行配置" @click="configVisible = true" />
        <ElButton :icon="Brush" text title="高亮配置" @click="openHighlightConfig" />
        <ElButton :icon="Warning" text title="已无视的警告" @click="openIgnoredDialog" />
        <span v-if="diagnosticsCount" class="ai-chat-diag" title="当前文件的编译 / 运行诊断数量">
          <el-icon><Warning /></el-icon>
          {{ diagnosticsCount }}
        </span>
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

    <div v-if="!panelOnly" ref="dicTabsEl" class="dic-tabs">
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

        <div v-if="!panelOnly" class="editor-col">
          <div ref="editorEl" class="dic-editor" />

          <div class="output-zone" :style="outputZoneStyle">
            <div
              v-if="!isMobile"
              class="output-resizer"
              :class="{ active: outputResizing }"
              @pointerdown="startOutputResize"
              @pointermove="onOutputResizeMove"
              @pointerup="stopOutputResize"
              @pointercancel="stopOutputResize"
            />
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
              <div
                v-if="showPreviewTab"
                class="output-tab"
                :class="{ active: outputTab === 'preview' }"
                @click="outputTab = 'preview'"
              >预览</div>
              <div class="output-tab-actions">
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
            <div v-else-if="outputTab === 'preview'" class="output-preview">
              <iframe
                class="webdic-frame"
                :srcdoc="result.output"
                sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-modals"
              />
            </div>
            <template v-else>
              <div v-if="runError" class="error-box">{{ runError }}</div>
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

        <Transition name="ai-slide" appear>
        <div
          v-if="aiVisible && !aiTasksCollapsed"
          class="ai-task-panel"
          :style="aiTaskWidth ? { flexBasis: aiTaskWidth + 'px' } : null"
        >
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
        <div
          v-if="aiVisible && !aiTasksCollapsed"
          class="ai-task-resizer"
          title="拖动调整任务列表宽度"
          @mousedown="startAiTaskResize"
        ></div>
        <div
          v-if="aiTaskDragVisible && aiTaskDrag"
          class="ai-task-drag-ghost"
          :style="{ left: aiTaskDrag.x + 'px', top: aiTaskDrag.y + 'px' }"
        >
          {{ aiTaskDrag.title }}
        </div>
        <Transition name="ai-slide" appear>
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
                  <div v-if="msg.interrupted" class="ai-msg-interrupted">
                    <el-icon class="ai-msg-interrupted-icon"><Warning /></el-icon>
                    <span>本次生成被中断，内容可能不完整，可点击「重试」重新生成。</span>
                  </div>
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
                    <div v-show="aiReasoningOpen(msg)" class="ai-reasoning-list">
                      <template v-for="(blk, bi) in msg.reasoningBlocks" :key="bi">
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
                        <div
                          v-else
                          v-show="blk.text"
                          class="ai-reasoning-plain"
                          :class="{ 'is-streaming': msg.reasoningStreaming && bi === msg.reasoningBlocks.length - 1 }"
                        >{{ blk.text }}</div>
                      </template>
                    </div>
                  </div>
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
                <div
                  v-if="aiCompactedCount && idx === aiCompactedCount - 1"
                  class="ai-compacted-divider"
                >
                  <span class="ai-compacted-divider-text">
                    以上 {{ aiCompactedCount }} 条较早对话已折叠进任务记忆，原文仍保留可回看
                  </span>
                </div>
                </template>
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
                    <input
                      ref="aiImageFileInput"
                      class="ai-composer-file"
                      type="file"
                      accept="image/*"
                      multiple
                      @change="onAIImageFilePicked"
                    />
                  </div>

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
          </div>
          <span class="timeout-hint">保存时是否自动格式化词库，在「设置 → 面板配置 → 保存自动格式化」里配置</span>
        </ElFormItem>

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

    <ElDialog
      v-model="highlightVisible"
      title="高亮配置"
      :width="isMobile ? '92%' : 560"
      destroy-on-close
    >
      <div class="highlight-dialog-body">
        <p class="highlight-tip">
          自定义词库编辑器语法高亮。暗色主题 / 亮色主题 为主题配色（规则 为 标记 颜色，颜色 为编辑器颜色）；
          分词规则 为标记识别规则（规则 单条正则、配对 成对定界符；配对内可用 内容规则 细化内部标记，
          如 """ 文本块里的 %变量% 单独着色），自定义规则 为额外正则高亮。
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

.dic-tabs {
  display: flex;
  align-items: flex-end;
  gap: 4px;
  flex: none;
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

.editor-vars-layout {
  display: flex;
  align-items: stretch;
  gap: 0;
  flex: 1 1 auto;
  min-height: 300px;
}

.editor-col {
  display: flex;
  flex-direction: column;
  flex: 1 1 0;
  min-width: 240px;
  min-height: 0;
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

.editor-col .output-zone {
  margin-top: 0;
  flex: 0 1 auto;
}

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

/* 任务列表右边缘拖动条：1px 分割线 + 两侧扩展的拖动热区 */
.editor-vars-layout.has-ai .ai-task-resizer {
  order: 1;
  flex: 0 0 1px;
  min-width: 1px;
  cursor: col-resize;
  background: var(--el-border-color-lighter);
  position: relative;
  z-index: 1;
}

.ai-task-resizer::before {
  content: '';
  position: absolute;
  top: 0;
  bottom: 0;
  left: -3px;
  right: -3px;
}

.ai-task-resizer:hover {
  background: var(--el-color-primary);
}

/* 常驻左侧 AI 面板：只渲染任务列表 + 对话区，宽度由外层停靠栏控制 */
.page.ai-panel-only .editor-vars-layout.has-ai {
  min-height: 0;
}

.page.ai-panel-only .editor-vars-layout.has-ai .ai-task-panel {
  flex: 0 0 140px;
  min-width: 110px;
}

.page.ai-panel-only .editor-vars-layout.has-ai .ai-panel {
  flex: 1 1 0;
  min-width: 200px;
}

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
  /* 任务列表宽度用内联 flex-basis 记录，进场/离场时仍要从 0 开始 */
  flex-basis: 0 !important;
  opacity: 0;
  transform: translateX(-24px);
}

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

.output-zone {
  position: relative;
  flex: 0 0 auto;
  min-height: 80px;
  margin-top: 0;
  overflow: auto;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  background: var(--el-fill-color-light);
}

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

.webdic-preview {
  display: flex;
  flex-direction: column;
  min-height: 100%;
  box-sizing: border-box;
}

.output-preview {
  display: flex;
  min-height: 100%;
  box-sizing: border-box;
}

.output-preview .webdic-frame {
  min-height: 100%;
}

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

.ai-panel {
  box-sizing: border-box;
  display: flex;
  flex: 0 1 460px;
  min-width: 280px;
  flex-direction: column;
  gap: 0;
  padding: 0;
  border: 1px solid var(--el-border-color-lighter);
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

.ai-task-toggle.is-on {
  color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

.ai-memory-tag {
  margin-left: 6px;
  vertical-align: middle;
}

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

.ai-task-panel {
  box-sizing: border-box;
  display: flex;
  flex: 0 1 190px;
  min-width: 150px;
  flex-direction: column;
  border: 1px solid var(--el-border-color-lighter);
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

.ai-task-head-btn {
  font-size: 14px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
  transition: color 0.15s;
}

.ai-task-head-btn:hover {
  color: var(--el-color-primary);
}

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

.ai-task-item.is-dragging {
  visibility: hidden;
}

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

.ai-msg-footer {
  display: flex;
  align-items: center;
  gap: 8px;
  align-self: stretch;
  min-height: 18px;
}

.ai-msg-tools {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-left: auto;
  opacity: 0;
  transition: opacity 0.15s;
}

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

.ai-msg-text {
  padding: 2px 0;
  font-size: 12px;
  line-height: 1.7;
  word-break: break-word;
}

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

.ai-msg-markdown {
  color: var(--el-text-color-primary);
}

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

.ai-reasoning {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.ai-reasoning-head.ai-reasoning-head-total {
  font-weight: 600;
  color: var(--el-text-color-regular);
  cursor: pointer;
}

.ai-reasoning-head.ai-reasoning-head-total:hover {
  color: var(--el-color-primary);
}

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

.ai-composer.is-focus {
  border-color: var(--el-color-primary);
  box-shadow: 0 0 0 1px var(--el-color-primary-light-7) inset;
}

.ai-composer.is-dragging {
  border-color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

.ai-composer-file {
  display: none;
}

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

.ai-composer-field :deep(.el-textarea),
.ai-composer-field :deep(.el-textarea__inner) {
  width: 100%;
}

.ai-composer-field :deep(.el-textarea__inner) {
  padding: 0;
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

.skill-pick-view {
  margin-left: 8px;
  font-size: 12px;
  color: var(--el-color-primary);
  cursor: pointer;
}

.skill-pick-view:hover {
  text-decoration: underline;
}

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

.ai-send-btn.is-stop {
  background: var(--el-color-danger);
}

.ai-send-btn.is-stop:hover:not(:disabled) {
  background: var(--el-color-danger-light-3);
}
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

  .page-header-actions {
    flex-wrap: wrap;
  }

  .editor-vars-layout {
    flex-direction: column;
    min-height: 0;
  }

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
