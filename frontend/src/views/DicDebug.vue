<script setup>
import { ref, computed, onMounted, onBeforeUnmount, watch, inject, h, nextTick } from 'vue'
import { DocumentChecked, Setting, VideoPlay, ArrowLeftBold, ArrowRightBold, FullScreen, Brush, Close, Plus, Warning, MagicStick, Delete, DocumentAdd, FolderAdd, Edit, Loading, Cpu } from '@element-plus/icons-vue'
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
import { ensureLoaded, setState, setTabDragData } from '@/views/devToolsTabs.js'
import { takePendingDicCode } from '@/dicDebugBridge.js'
import { useMobile } from '@/composables/useMobile.js'

const props = defineProps({
  initialPath: { type: String, default: '' },
})

const { isMobile } = useMobile()

const isDarkMode = inject('isDarkMode')

const DEFAULT_DEBUG_DIC = 'private/debug.n'

const TEST_DIC_PATH = 'private/doc_example.n'
const testPanelOpen = ref(false)
const testCode = ref('')
const testSandbox = ref(false)
const testRunning = ref(false)
const testCodeEl = ref(null)

function resetTestResult() {
  result.value = null
  runError.value = ''
  runWarnings.value = []
  resetDiagnostics()
  resetVarsState()
}

function showTestPanel() {
  if (!testPanelOpen.value) resetTestResult()
  testPanelOpen.value = true
  nextTick(() => {
    testCodeEl.value?.focus()
  })
}

// 从说明文档「试一试」打开：带入示例代码并（可选）自动运行一次
function openTestPanel(code, sandbox) {
  testCode.value = String(code || '')
  testSandbox.value = !!sandbox
  resetTestResult()
  showTestPanel()
}

function closeTestPanel() {
  testPanelOpen.value = false
  testSandbox.value = false
  resetTestResult()
  nextTick(() => editor?.layout())
}

// 测试执行：把输入框里的词库文本直接交给后端运行，全程不写本地文件
async function runTestDic() {
  if (!testCode.value.trim()) {
    ElMessage.warning('请先填写要测试的词库代码')
    return
  }
  testRunning.value = true
  resetTestResult()
  try {
    const runTimeoutSec = Number(dicForm.value.timeout) || 0
    const reqTimeout = runTimeoutSec > 0 ? runTimeoutSec * 1000 + 300000 : 1800000
    const runData = {
      path: TEST_DIC_PATH,
      content: testCode.value,
      trigger: 'main',
      g: parseGInput(dicForm.value.g),
      timeout: runTimeoutSec,
    }
    if (testSandbox.value) runData.docSandbox = true
    const data = await apiPost({ type: 'dic_debug_run', data: runData }, { timeout: reqTimeout })
    result.value = data
    runWarnings.value = (data && data.warnings) ? data.warnings : []
    applyTestDiagnostics(runWarnings.value, data && data.errorLine)
    if (data && data.compileError) runError.value = data.compileError
    if (data && data.timedOut) ElMessage.warning('词库执行超时，已强制中断')
  } catch (e) {
    console.error('测试执行失败:', e)
    runError.value = e.message || '词库运行失败'
    runWarnings.value = []
    result.value = null
  } finally {
    testRunning.value = false
  }
}

const dicBrowseItems = ref([])
const dicBrowseLoading = ref(false)
const dicBrowseDir = ref('private')
const dicBrowsePathInput = ref('private')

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

// 点击条目：文件夹进入下一级，.n / .wn 词库文件直接打开
function onDicItemClick(item) {
  if (item.dir) {
    loadDicDir(item.path)
  } else {
    openTab(item.path)
    openFileVisible.value = false
  }
}

const dicForm = ref({
  path: '',
  trigger: 'main',
  g: [],
  timeout: 15,
  historyMax: 50,
})
const gKeyInput = ref('')
const gValueInput = ref('')
const gKeyInputEl = ref(null)

const saveRun = ref(false)
const autoSave = ref(false)
const autoFormat = ref(true)
const running = ref(false)
const configVisible = ref(false)
const hasOpenFile = computed(() => !!dicForm.value.path.trim())
const isWebDic = computed(() => /\.wn$/i.test(dicForm.value.path.trim()))
const editorLanguage = computed(() => (isWebDic.value ? 'nebula-web' : 'nebula'))

watch(hasOpenFile, (open) => {
  editor?.updateOptions({ readOnly: !open })
})

watch(editorLanguage, (lang) => {
  const model = editor?.getModel()
  if (model) monaco.editor.setModelLanguage(model, lang)
})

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
    !!a.autoFormat === !!b.autoFormat &&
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
  if (saved.autoFormat !== undefined) autoFormat.value = saved.autoFormat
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

const editorEl = ref(null)
let editor = null
let suppressChange = false
let errorDecorations = []
let warningDecorations = []

const activeDiagnostics = ref([])
const activeRuntimeErrorLine = ref(null)
const diagnosticsCount = ref(0)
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

// 避免上一个文件的陈旧诊断污染当前上下文
function resetDiagnostics() {
  activeDiagnostics.value = []
  activeRuntimeErrorLine.value = null
  diagnosticsCount.value = 0
  clearErrorHighlight()
  clearWarningHighlight()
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

// 用于把警告的 file 字段与当前打开文件路径对齐，避免引入词库的警告串到当前文件。
function normalizeDicPath(p) {
  let s = String(p || '').replace(/\\/g, '/')
  if (!s.startsWith('private/')) s = 'private/' + s
  if (!/\.(n|wn)$/.test(s)) s += '.n'
  return s
}

// 先标黄后标红，确保最终滚动定位优先落在第一条红色错误上。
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

// 测试执行没有对应的编辑器文件：诊断只汇总到「问题」页签，不按文件过滤、不落到编辑器
function applyTestDiagnostics(issues, runtimeErrorLine) {
  const list = Array.isArray(issues) ? issues : []
  activeDiagnostics.value = list
  activeRuntimeErrorLine.value = runtimeErrorLine
  diagnosticsCount.value = list.length + (runtimeErrorLine ? 1 : 0)
  clearWarningHighlight()
  clearErrorHighlight()
}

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
  // 行号左侧的 glyph 边距点击设/取消断点
  debugMouseDown = editor.onMouseDown((e) => {
    if (e.target.type !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN) return
    const line = e.target.position && e.target.position.lineNumber
    if (line) toggleBreakpoint(line)
  })
  renderBreakpointDecorations()
  editor.onDidChangeModelContent(() => {
    if (suppressChange) return
    dicContent.value = editor.getValue()
    contentDirty.value = true
    if (dicForm.value.path) {
      persistContentCache(dicForm.value.path, dicContent.value)
    }
    schedulePushHistory()
    scheduleAutoSave()
  })
  editor.onDidChangeCursorPosition(() => schedulePersistViewState())
  editor.onDidScrollChange(() => schedulePersistViewState())
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveContent())
  addScopedKeybinding(editor, monaco.KeyCode.F9, () => toggleBreakpointAtCursor())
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
  // 暂停时悬停求值：对应 DAP 的 supportsEvaluateForHovers，和 VSCode 的悬停查看一致
  if (!debugHover) {
    debugHover = monaco.languages.registerHoverProvider('nebula', {
      provideHover: async (model, position) => {
        if (!debugActive.value || !debugStopped.value) return null
        const hit = expressionAt(model, position)
        if (!hit) return null
        try {
          const data = await debugCall('evaluate', {
            expression: hit.word,
            frameId: debugFrameId.value || 1,
            context: 'hover',
          })
          const body = (data && data.body) || {}
          if (body.result === undefined || body.result === null) return null
          const type = body.type ? `\n\n\`${body.type}\`` : ''
          return {
            range: new monaco.Range(
              position.lineNumber,
              hit.start + 1,
              position.lineNumber,
              hit.end + 1
            ),
            contents: [{ value: `**${hit.word}** = ${body.result}${type}` }],
          }
        } catch (e) {
          return null
        }
      },
    })
  }
}

// 取光标处的表达式片段：中文变量名也算词，允许 a.b 这样的链路
const HOVER_WORD_RE = /[一-龥A-Za-z0-9_.]/
function expressionAt(model, position) {
  const line = model.getLineContent(position.lineNumber)
  const col = Math.min(Math.max(position.column - 1, 0), line.length)
  const isWord = (ch) => !!ch && HOVER_WORD_RE.test(ch)
  if (!isWord(line[col]) && !isWord(line[col - 1])) return null
  let start = col
  while (start > 0 && isWord(line[start - 1])) start--
  let end = col
  while (end < line.length && isWord(line[end])) end++
  let word = line.slice(start, end)
  while (word.endsWith('.')) {
    word = word.slice(0, -1)
    end--
  }
  while (word.startsWith('.')) {
    word = word.slice(1)
    start++
  }
  if (!word) return null
  return { word, start, end }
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

const dicContent = ref('')
const contentLoading = ref(false)
const contentDirty = ref(false)
const saving = ref(false)

const diskContentMap = new Map()
const externalChangedMap = ref({})
const activeExternalChanged = computed(
  () => !!externalChangedMap.value[dicForm.value.path.trim()]
)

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
    markDiskSynced(path, dicContent.value)
    applyDiagnostics(data && data.warnings, null)
    ElMessage.success('已重置为文件内容')
  } catch (e) {
    console.warn('重置失败:', e)
    ElMessage.error('重置失败: ' + (e.message || '未知错误'))
  } finally {
    contentLoading.value = false
  }
}

async function loadDicContent(path) {
  if (!path) {
    setEditorValue('')
    contentDirty.value = false
    return
  }
  const cached = getContentCache(path)
  if (cached !== null) {
    setEditorValue(cached)
    restoreViewState(path)
    contentDirty.value = true
    initHistory(path, cached)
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
      // 默认调试词库首次打开时磁盘上还没有这个文件，直接建一个空词库再继续编辑
      if (path === DEFAULT_DEBUG_DIC) {
        try {
          await apiPost({ type: 'file_create', data: { path, content: '' } })
          setEditorValue('')
          initHistory(path, '')
          markDiskSynced(path, '')
          resetDiagnostics()
          return
        } catch (e) {
          console.warn('创建默认调试词库失败:', e)
        }
      }
      clearContentCache(path)
      clearHistory(path)
      clearViewState(path)
      discardExternalState(path)
      const idx = openTabs.value.findIndex((t) => t.path === path)
      if (idx >= 0) {
        const wasActive = dicForm.value.path.trim() === path
        openTabs.value.splice(idx, 1)
        if (wasActive) {
          const next = openTabs.value[Math.min(idx, openTabs.value.length - 1)]
          dicForm.value.path = next ? next.path : ''
        }
        if (!wasActive || !dicForm.value.path.trim()) {
          persistOpenState()
        }
      }
      ElMessage.warning('词库文件不存在: ' + path)
      return
    }
    setEditorValue(data.content || '')
    restoreViewState(path)
    initHistory(path, dicContent.value)
    markDiskSynced(path, dicContent.value)
    if (!testPanelOpen.value) applyDiagnostics(data && data.warnings, null)
  } catch (e) {
    console.warn('读取词库内容失败:', e)
    setEditorValue('')
    initHistory(path, '')
  } finally {
    contentDirty.value = false
    contentLoading.value = false
  }
}

const DIC_POLL_MS = 2000
let dicPollTimer = null
let dicPolling = false

// 设置/清除某标签的外部改动冲突标记
function setExternalChanged(path, val) {
  const p = (path || '').trim()
  if (!p) return
  const map = { ...externalChangedMap.value }
  if (val) {
    if (map[p]) return
    map[p] = true
  } else {
    if (!map[p]) return
    delete map[p]
  }
  externalChangedMap.value = map
}

// 清理某路径的外部变更状态（关闭/删除标签时）
function discardExternalState(path) {
  const p = (path || '').trim()
  if (!p) return
  diskContentMap.delete(p)
  setExternalChanged(p, false)
}

// 标记磁盘内容已同步（打开 / 保存 / 重置后调用）
function markDiskSynced(path, content) {
  const p = (path || '').trim()
  if (!p) return
  diskContentMap.set(p, content ?? '')
  setExternalChanged(p, false)
}

// 原始读取磁盘内容：不走 dic_get_content 的编译诊断，避免轮询反复编译词库
async function readDicRaw(path) {
  const data = await apiPost({ type: 'file_read', data: { path } })
  if (data && data.binary) return null
  return (data && data.content) ?? ''
}

// 无本地未保存修改时，把外部改动直接同步进编辑器
function applyExternalReload(path, content) {
  setEditorValue(content)
  contentDirty.value = false
  clearContentCache(path)
  history = { stack: [content], index: 0 }
  saveHistory(path, history)
  updateUndoState()
  diskContentMap.set(path, content)
  setExternalChanged(path, false)
  resetDiagnostics()
  ElMessage({ message: '词库已在外部更新，已自动重新加载', type: 'info', grouping: true })
}

async function pollDicFile() {
  const path = dicForm.value.path.trim()
  if (!path || contentLoading.value || saving.value) return
  if (dicPolling) return
  dicPolling = true
  try {
    const disk = await readDicRaw(path)
    if (disk === null) return
    if (dicForm.value.path.trim() !== path) return
    const base = diskContentMap.get(path)
    if (base === undefined) {
      diskContentMap.set(path, disk)
      return
    }
    if (disk === base) return
    diskContentMap.set(path, disk)
    if (disk === dicContent.value) {
      contentDirty.value = false
      clearContentCache(path)
      setExternalChanged(path, false)
      return
    }
    if (contentDirty.value) {
      setExternalChanged(path, true)
      return
    }
    applyExternalReload(path, disk)
  } catch (e) {
  } finally {
    dicPolling = false
  }
}

// 冲突时手动重新加载磁盘内容（丢弃本地未保存改动）
async function reloadActiveFromDisk() {
  const path = dicForm.value.path.trim()
  if (!path) return
  try {
    const data = await apiPost({ type: 'dic_get_content', data: { path } })
    if (data && data.status === 'not_found') {
      ElMessage.warning('词库文件不存在: ' + path)
      return
    }
    setEditorValue(data.content || '')
    contentDirty.value = false
    clearContentCache(path)
    history = { stack: [dicContent.value], index: 0 }
    saveHistory(path, history)
    updateUndoState()
    markDiskSynced(path, dicContent.value)
    applyDiagnostics(data && data.warnings, null)
    ElMessage.success('已重新加载词库文件')
  } catch (e) {
    ElMessage.error('重新加载失败: ' + (e.message || '未知错误'))
  }
}

const AUTO_SAVE_DEBOUNCE = 1000
let autoSaveTimer = null

// 编辑停顿后自动写入词库文件（不触发运行、不弹提示）
function scheduleAutoSave() {
  clearTimeout(autoSaveTimer)
  if (!autoSave.value) return
  const path = dicForm.value.path.trim()
  if (!path) return
  if (externalChangedMap.value[path]) return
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
  if (externalChangedMap.value[path]) return
  try {
    const data = await apiPost({
      type: 'dic_save_content',
      data: { path, content: dicContent.value },
    })
    contentDirty.value = false
    clearContentCache(path)
    syncSavedFormat(data && data.content)
    markDiskSynced(path, dicContent.value)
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
      data: { path: dicForm.value.path.trim(), content: dicContent.value },
    })
    contentDirty.value = false
    clearContentCache(dicForm.value.path.trim())
    ElMessage.success('词库已保存')
    syncSavedFormat(data && data.content)
    markDiskSynced(dicForm.value.path.trim(), dicContent.value)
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

const result = ref(null)
const runError = ref('')
const runWarnings = ref([])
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
const showOutputFull = ref(false)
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

// 有断点时「运行」改走调试会话：先落盘再交给 DAP，命中后暂停，结束后回填输出（等同 VSCode F5）
async function runDicWithBreakpoints(skipSave) {
  runError.value = ''
  runWarnings.value = []
  resetDiagnostics()
  resetVarsState()
  if (!skipSave) {
    running.value = true
    try {
      const saved = await apiPost({
        type: 'dic_save_content',
        data: { path: dicForm.value.path.trim(), content: dicContent.value },
      })
      contentDirty.value = false
      clearContentCache(dicForm.value.path.trim())
      syncSavedFormat(saved && saved.content)
      markDiskSynced(dicForm.value.path.trim(), dicContent.value)
    } catch (e) {
      runError.value = '保存失败: ' + (e.message || '未知错误')
      ElMessage.error(runError.value)
      running.value = false
      return
    }
    running.value = false
  }
  await startDebug({ stopOnEntry: false, fromRun: true })
}

async function runDic(skipSave = false) {
  if (!dicForm.value.path.trim()) {
    ElMessage.warning('请先选择词库文件')
    return
  }
  // 调试会话进行中不重复执行（自动保存后的「保存即运行」也要让位给会话）
  if (debugActive.value) return
  // 与 VSCode 一致：设了断点就别想「静默跑完」，运行同样会停在断点上
  if (!isWebDic.value && debugBreakpoints.value.length) {
    await runDicWithBreakpoints(skipSave)
    return
  }
  running.value = true
  runError.value = ''
  runWarnings.value = []
  resetDiagnostics()
  resetVarsState()
  try {
    if (!skipSave) {
      const saved = await apiPost({
        type: 'dic_save_content',
        data: { path: dicForm.value.path.trim(), content: dicContent.value },
      })
      contentDirty.value = false
      clearContentCache(dicForm.value.path.trim())
      syncSavedFormat(saved && saved.content)
      markDiskSynced(dicForm.value.path.trim(), dicContent.value)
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

// ================= 断点调试会话（WS→DAP 桥） =================
// 后端把命令 JSON 以十六进制放在 data.h：词库层 $...$ 按空格拆参数，
// 直接传 JSON 会被拆坏。暂停时左侧列表改用实时 scopes，不再是运行后快照。
const DEBUG_POLL_MS = 250
const debugActive = ref(false)
const debugStopped = ref(false)
const debugLine = ref(0)
const debugScopes = ref([])
const debugFrames = ref([])
const debugFrameId = ref(0)
const debugOutput = ref('')
const debugError = ref('')
const debugBusy = ref(false)
const debugBreakpoints = ref([])
// 「运行」在存在断点时改走调试会话（等同 VSCode F5），结束后把输出回填到结果面板
const debugRunMode = ref(false)
const WATCH_KEY = 'nebula_dic_debug_watch'
const debugWatch = ref(readWatchList())
const watchValues = ref({})
const watchInput = ref('')
// 侧栏四个分区默认全展开，和 VSCode 调试侧栏一致
const debugSections = ref({ vars: true, watch: true, stack: true, bps: true })
let debugPollTimer = null
let debugPolling = false
let debugMouseDown = null
let debugHover = null
let bpDecorations = []
let stoppedDecorations = []

function readWatchList() {
  try {
    const raw = localStorage.getItem(WATCH_KEY)
    const arr = raw ? JSON.parse(raw) : []
    return Array.isArray(arr) ? arr.filter((x) => typeof x === 'string' && x.trim()) : []
  } catch (e) {
    return []
  }
}

function persistWatchList() {
  try {
    localStorage.setItem(WATCH_KEY, JSON.stringify(debugWatch.value))
  } catch (e) {
    console.warn('保存监视表达式失败:', e)
  }
}

// 断点按文件持久化（VSCode 的断点列表同样是跨会话、按文件记的）
function bpStoreKey(path) {
  return 'nebula_dic_debug_bp_' + encodeURIComponent(path)
}

function loadBreakpoints(path) {
  const p = (path || '').trim()
  if (!p) return []
  try {
    const arr = JSON.parse(localStorage.getItem(bpStoreKey(p)) || '[]')
    if (!Array.isArray(arr)) return []
    return arr.filter((n) => Number.isInteger(n) && n > 0).sort((a, b) => a - b)
  } catch (e) {
    return []
  }
}

function saveBreakpoints(path, list) {
  const p = (path || '').trim()
  if (!p) return
  try {
    localStorage.setItem(bpStoreKey(p), JSON.stringify(list))
  } catch (e) {
    console.warn('保存断点失败:', e)
  }
}

function toggleDebugSection(key) {
  debugSections.value = { ...debugSections.value, [key]: !debugSections.value[key] }
}

function hexEncode(text) {
  const bytes = new TextEncoder().encode(String(text))
  let out = ''
  for (const byte of bytes) out += byte.toString(16).padStart(2, '0')
  return out
}

function debugRequest(action, extra = {}) {
  const payload = JSON.stringify({ action, ...extra })
  // start 有副作用，不能让网络层的自动重试重复建会话
  return apiPost({ type: 'dic_debug_session', data: { h: hexEncode(payload) } }, { noRetry: true })
}

async function debugCall(action, extra) {
  const data = await debugRequest(action, extra)
  if (!data || data.ok === false) {
    throw new Error((data && data.error) || `调试命令 ${action} 失败`)
  }
  return data
}

function renderBreakpointDecorations() {
  if (!editor) return
  bpDecorations = editor.deltaDecorations(bpDecorations, debugBreakpoints.value.map((line) => ({
    range: new monaco.Range(line, 1, line, 1),
    options: {
      glyphMarginClassName: 'dic-bp-glyph',
      glyphMarginHoverMessage: { value: `断点：第 ${line} 行` },
      overviewRuler: { color: '#e24b4a', position: monaco.editor.OverviewRulerLane.Full },
    },
  })))
}

function renderStoppedLine(line) {
  if (!editor) return
  stoppedDecorations = editor.deltaDecorations(stoppedDecorations, line > 0 ? [{
    range: new monaco.Range(line, 1, line, 1),
    options: {
      isWholeLine: true,
      className: 'dic-debug-current-line',
      glyphMarginClassName: 'dic-debug-current-glyph',
    },
  }] : [])
  if (line > 0) editor.revealLineInCenter(line)
}

function toggleBreakpoint(line) {
  const list = debugBreakpoints.value.slice()
  const idx = list.indexOf(line)
  if (idx >= 0) list.splice(idx, 1)
  else list.push(line)
  debugBreakpoints.value = list.sort((a, b) => a - b)
  renderBreakpointDecorations()
  saveBreakpoints(dicForm.value.path, debugBreakpoints.value)
  if (debugActive.value) {
    debugCall('setBreakpoints', { breakpoints: debugBreakpoints.value.slice() })
      .catch((e) => { debugError.value = e.message })
  }
}

// 断点列表点击：跳到源码对应行（VSCode 断点面板的默认行为）
function jumpToBreakpoint(line) {
  if (!editor) return
  editor.revealLineInCenter(line)
  editor.setPosition({ lineNumber: line, column: 1 })
  editor.focus()
}

// 光标行下/删断点：F9 与断点分区右上角的「＋」都走这里（VSCode 同款快捷键）
function toggleBreakpointAtCursor() {
  const line = editor && editor.getPosition() ? editor.getPosition().lineNumber : 0
  if (!line) return
  toggleBreakpoint(line)
}

function stopDebugPoll() {
  if (debugPollTimer) {
    clearInterval(debugPollTimer)
    debugPollTimer = null
  }
}

function startDebugPoll() {
  stopDebugPoll()
  debugPollTimer = setInterval(pollDebug, DEBUG_POLL_MS)
}

async function finishDebug() {
  stopDebugPoll()
  debugActive.value = false
  debugStopped.value = false
  debugLine.value = 0
  debugScopes.value = []
  debugFrames.value = []
  debugFrameId.value = 0
  watchValues.value = {}
  renderStoppedLine(0)
  try {
    await debugRequest('stop')
  } catch (e) {
    // 会话可能已被适配器结束，忽略。
  }
}

// 会话结束：先把最后一次暂停的变量留作快照，再从「运行」入口把输出回填到结果面板
async function endDebugSession() {
  const lastScopes = debugScopes.value
  const fromRun = debugRunMode.value
  debugRunMode.value = false
  await finishDebug()
  if (fromRun) {
    result.value = { output: debugOutput.value, vars: lastScopes }
    runWarnings.value = []
    outputTab.value = 'output'
  }
}

async function refreshDebugScopes(frameId) {
  const data = await debugCall('scopes', frameId ? { frameId } : {})
  debugScopes.value = Array.isArray(data.scopes) ? data.scopes : []
  debugFrames.value = Array.isArray(data.frames) ? data.frames : []
  debugFrameId.value = Number(data.frameId) || 0
  debugLine.value = Number(data.line) || 0
  renderStoppedLine(debugLine.value)
  resetVarsState()
  await refreshWatch()
}

// 监视表达式：只在暂停时求值，逐个走 DAP evaluate（界面同 VSCode 的「监视」）
async function refreshWatch() {
  if (!debugStopped.value || !debugWatch.value.length) {
    watchValues.value = {}
    return
  }
  const next = {}
  for (const expr of debugWatch.value) {
    try {
      const data = await debugCall('evaluate', {
        expression: expr,
        frameId: debugFrameId.value || 1,
        context: 'watch',
      })
      const body = (data && data.body) || {}
      next[expr] = { value: String(body.result ?? ''), type: String(body.type || '') }
    } catch (e) {
      next[expr] = { error: e.message || '求值失败' }
    }
  }
  watchValues.value = next
}

function watchText(expr) {
  const hit = watchValues.value[expr]
  if (!hit) return debugStopped.value ? '…' : '未求值'
  return hit.error ? hit.error : hit.value
}

function watchTitle(expr) {
  const hit = watchValues.value[expr]
  if (!hit) return expr
  if (hit.error) return expr + '：' + hit.error
  return expr + (hit.type ? ' ： ' + hit.type : '')
}

function addWatch() {
  const expr = watchInput.value.trim()
  if (!expr) return
  if (debugWatch.value.includes(expr)) {
    ElMessage.warning('该表达式已在监视列表中')
    return
  }
  debugWatch.value = [...debugWatch.value, expr]
  watchInput.value = ''
  persistWatchList()
  if (debugStopped.value) refreshWatch()
}

function removeWatch(expr) {
  debugWatch.value = debugWatch.value.filter((x) => x !== expr)
  persistWatchList()
  const next = { ...watchValues.value }
  delete next[expr]
  watchValues.value = next
}

// 点栈帧：重新取该帧的作用域（适配器目前所有帧共用同一份暂停现场，行号会保持一致）
async function selectDebugFrame(frame) {
  if (!frame || !frame.id || frame.id === debugFrameId.value) return
  try {
    await refreshDebugScopes(frame.id)
  } catch (e) {
    debugError.value = e.message
  }
}

async function pollDebug() {
  if (!debugActive.value || debugPolling) return
  debugPolling = true
  try {
    const state = await debugCall('poll')
    const events = Array.isArray(state.events) ? state.events : []
    for (const ev of events) {
      if (ev.event === 'stopped') {
        debugStopped.value = true
        await refreshDebugScopes()
      } else if (ev.event === 'terminated' || ev.event === 'exited') {
        debugOutput.value = state.output || ''
        await endDebugSession()
        return
      }
    }
    if (state.finished) {
      debugOutput.value = state.output || ''
      await endDebugSession()
    }
  } catch (e) {
    debugError.value = e.message
    await finishDebug()
  } finally {
    debugPolling = false
  }
}

// opts.stopOnEntry：断点调试默认在首个可执行行前暂停（VSCode 默认 launch 配置）
// opts.fromRun：由「运行」按钮发起，结束后把 DAP 输出回填到结果面板
async function startDebug(opts = {}) {
  if (debugActive.value) return
  if (!hasOpenFile.value || isWebDic.value) {
    ElMessage.warning('断点调试只支持已打开的 .n 词库')
    return
  }
  const fromRun = !!(opts && opts.fromRun)
  const stopOnEntry = opts && opts.stopOnEntry !== undefined ? !!opts.stopOnEntry : true
  debugBusy.value = true
  debugError.value = ''
  debugRunMode.value = fromRun
  try {
    await debugCall('start', {
      path: dicForm.value.path.trim(),
      content: editor ? editor.getValue() : dicContent.value,
      trigger: dicForm.value.trigger,
      breakpoints: debugBreakpoints.value.slice(),
      stopOnEntry,
    })
    debugActive.value = true
    debugStopped.value = false
    debugScopes.value = []
    debugFrames.value = []
    debugFrameId.value = 0
    watchValues.value = {}
    debugOutput.value = ''
    debugLine.value = 0
    renderStoppedLine(0)
    startDebugPoll()
  } catch (e) {
    const message = e.message || '调试会话启动失败'
    debugRunMode.value = false
    debugError.value = message
    // 启动失败（编译不过、适配器起不来）也要落到页面底部的「问题/输出」里，
    // 不能只弹一个 toast——和 VSCode 把报错写进调试控制台是一个意思
    runError.value = message
    result.value = null
    outputTab.value = 'problems'
    ElMessage.error(message)
  } finally {
    debugBusy.value = false
  }
}

async function continueDebug(command = 'continue') {
  if (!debugActive.value) return
  try {
    await debugCall(command, {})
    debugStopped.value = false
    debugScopes.value = []
    debugFrames.value = []
    debugFrameId.value = 0
    watchValues.value = {}
    debugLine.value = 0
    renderStoppedLine(0)
  } catch (e) {
    debugError.value = e.message
    ElMessage.error(e.message)
  }
}

async function stopDebug() {
  if (!debugActive.value) return
  // 手动停止：先取一次最新输出，再复用统一的收尾逻辑（运行模式会把输出回填到结果面板）
  try {
    const state = await debugCall('poll')
    if (state && state.output) debugOutput.value = state.output
  } catch (e) {
    // 会话可能已结束，忽略。
  }
  await endDebugSession()
}

watch(() => dicForm.value.path, (path) => {
  if (debugActive.value) finishDebug()
  // 断点按文件记忆，切换标签后重新载入（VSCode 的断点面板同样跨文件保留）
  debugBreakpoints.value = loadBreakpoints(path)
  renderBreakpointDecorations()
})

// ================= 运行后变量快照（左侧折叠列表） =================
// 后端 dic_debug_run 返回的 vars 与 DAP scopes 同名：局部 / 参数 / 全局。
// 每个节点带 children，列表按折叠状态展开成可见行。
const VARS_VALUE_LIMIT = 100
// useMobile() 的 isMobile 初始为 false，只在 onMounted 后才根据窗口宽度赋值；
// 不能直接拿 isMobile.value 当初值，否则手机端永远不会默认收起。
const varsCollapsed = ref(false)
watch(isMobile, (mobile) => {
  if (mobile) varsCollapsed.value = true
})
const expandedVarValues = ref({})
const collapsedVarNodes = ref({})
const collapsedVarScopes = ref({})

const resultScopes = computed(() => {
  // 调试会话进行中用暂停现场的实时作用域；否则用运行结束后的快照。
  const scopes = debugActive.value ? debugScopes.value : (result.value && result.value.vars)
  return Array.isArray(scopes) ? scopes.filter((s) => s && typeof s === 'object') : []
})
const varTotal = computed(() =>
  resultScopes.value.reduce((n, s) => n + (Array.isArray(s.vars) ? s.vars.length : 0), 0)
)

function resetVarsState() {
  expandedVarValues.value = {}
  collapsedVarNodes.value = {}
  collapsedVarScopes.value = {}
}

function toggleVarsCol() {
  varsCollapsed.value = !varsCollapsed.value
  nextTick(() => editor?.layout())
}

function scopeCollapsed(key) {
  return !!collapsedVarScopes.value[key]
}

function toggleScope(key) {
  collapsedVarScopes.value = { ...collapsedVarScopes.value, [key]: !scopeCollapsed(key) }
}

// 有子成员的节点默认折叠，避免一次刷出整棵树
function nodeCollapsed(id) {
  const v = collapsedVarNodes.value[id]
  return v === undefined ? true : !!v
}

function toggleNode(id) {
  collapsedVarNodes.value = { ...collapsedVarNodes.value, [id]: !nodeCollapsed(id) }
}

function valueExpanded(id) {
  return !!expandedVarValues.value[id]
}

function toggleValue(id) {
  expandedVarValues.value = { ...expandedVarValues.value, [id]: !valueExpanded(id) }
}

function collectVarRow(scopeKey, node, depth, path, out) {
  const id = scopeKey + ':' + path.join('.')
  const kids = Array.isArray(node.children) ? node.children : []
  const full = node.v === undefined || node.v === null ? '' : String(node.v)
  const long = full.length > VARS_VALUE_LIMIT
  const shown = long && !valueExpanded(id) ? full.slice(0, VARS_VALUE_LIMIT) + '…' : full
  const collapsed = nodeCollapsed(id)
  out.push({
    id,
    name: String(node.name ?? ''),
    type: String(node.type || ''),
    full,
    shown,
    long,
    depth,
    hasChildren: kids.length > 0,
    collapsed,
  })
  if (kids.length && !collapsed) {
    for (const child of kids) {
      collectVarRow(scopeKey, child, depth + 1, [...path, String(child.name ?? '')], out)
    }
  }
}

const rowsByScope = computed(() => {
  const map = {}
  for (const scope of resultScopes.value) {
    const key = String(scope.key || scope.name || '')
    const rows = []
    for (const node of Array.isArray(scope.vars) ? scope.vars : []) {
      collectVarRow(key, node, 0, [String(node.name ?? '')], rows)
    }
    map[key] = rows
  }
  return map
})

function scopeKey(scope) {
  return String(scope.key || scope.name || '')
}

function scopeRows(scope) {
  return rowsByScope.value[scopeKey(scope)] || []
}

const openTabs = ref([])
const openFileVisible = ref(false)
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

// 打开词库文件：新增标签并切换到该文件（内容加载由 path watch 统一处理）
function openTab(path) {
  const p = (path || '').trim()
  if (!p) return
  if (testPanelOpen.value) closeTestPanel()
  if (!openTabs.value.some((t) => t.path === p)) {
    openTabs.value.push({ path: p, dirty: false })
  }
  dicForm.value.path = p
}

// 记住当前打开的全部标签页与激活标签到共享状态（四个开发工具页共用，并写入后端）
function persistOpenState() {
  setState(openTabs.value.map((t) => t.path), dicForm.value.path)
}

function switchTab(path) {
  if (testPanelOpen.value) closeTestPanel()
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

// 关闭标签：关闭激活标签时自动切换到相邻标签；有未保存修改时需确认（内容已缓存，重新打开可恢复）
function closeTab(path) {
  const idx = openTabs.value.findIndex((t) => t.path === path)
  if (idx < 0) return
  const tab = openTabs.value[idx]
  const doClose = () => {
    const wasActive = dicForm.value.path.trim() === path
    openTabs.value.splice(idx, 1)
    discardExternalState(path)
    if (wasActive) {
      const next = openTabs.value[Math.min(idx, openTabs.value.length - 1)]
      dicForm.value.path = next ? next.path : ''
    }
    if (!wasActive || !dicForm.value.path.trim()) {
      persistOpenState()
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

// 悬停在某标签上：按指针位于左/右半区决定插入到其前/后，并高亮落点
function onTabDragOver(path, e) {
  if (!tabDragPath.value || tabDragPath.value === path) return
  e.preventDefault()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'move'
  const rect = e.currentTarget.getBoundingClientRect()
  tabDropAfter.value = e.clientX > rect.left + rect.width / 2
  tabDropTarget.value = path
}

// 释放：把拖动标签移动到落点前/后，并持久化新顺序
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
      persistOpenState()
    }
  }
  resetTabDrag()
}

function resetTabDrag() {
  tabDragPath.value = ''
  tabDropTarget.value = ''
  tabDropAfter.value = false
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
    persistOpenState()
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

// 删除磁盘文件/文件夹后，关闭对应已打开标签并清理本地缓存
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
    discardExternalState(p)
  }
  if (removed.includes(lastActivePath)) lastActivePath = ''
  if (activeRemoved) {
    const next = openTabs.value[openTabs.value.length - 1]
    dicForm.value.path = next ? next.path : ''
  }
  if (activeRemoved || !dicForm.value.path.trim()) persistOpenState()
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

watch(contentDirty, (v) => {
  const tab = activeTab()
  if (tab) tab.dirty = v
})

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
      persistOpenState()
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

// 恢复初始打开的词库标签：优先恢复共享的标签列表与当前文件，其次外部传入，最后默认调试词库
async function restoreInitialFile() {
  let tabs = []
  let last = ''
  try {
    const shared = await ensureLoaded()
    tabs = shared.tabs
    last = shared.path
  } catch (e) {
    console.warn('读取上次打开词库失败:', e)
  }

  for (const p of tabs) {
    if (!openTabs.value.some((t) => t.path === p)) {
      openTabs.value.push({ path: p, dirty: false })
    }
  }

  let target = ''
  const pending = takePendingDicCode()
  const pendingTest = !!(pending && pending.test)
  if (pending && !pending.test) {
    persistContentCache(pending.path, pending.code)
    if (!openTabs.value.some((t) => t.path === pending.path)) {
      openTabs.value.push({ path: pending.path, dirty: false })
    }
    target = pending.path
  } else if (props.initialPath) {
    target = props.initialPath.trim()
    if (target && !openTabs.value.some((t) => t.path === target)) {
      openTabs.value.push({ path: target, dirty: false })
    }
  } else if (tabs.length) {
    target = tabs.includes(last) ? last : tabs[tabs.length - 1]
  } else if (last) {
    target = last
  }

  if (target) {
    dicForm.value.path = target
  } else if (!pendingTest && !dicForm.value.path.trim()) {
    openTab(DEFAULT_DEBUG_DIC)
  }

  if (pendingTest) {
    openTestPanel(pending.code, pending.sandbox)
    if (pending.autoRun) nextTick(() => runTestDic())
  }
}

onMounted(() => {
  loadConfig()
  loadDicFuncs()
  createEditor()
  dicPollTimer = setInterval(pollDicFile, DIC_POLL_MS)
  offDeleteConfirmPush = onPush(handleDeleteConfirmPush)
  restoreInitialFile()
  document.addEventListener('touchstart', onDocTouchStart, { passive: true })
})

onBeforeUnmount(() => {
  document.removeEventListener('touchstart', onDocTouchStart)
  clearTimeout(historyTimer)
  clearTimeout(autoSaveTimer)
  if (dicPollTimer) {
    clearInterval(dicPollTimer)
    dicPollTimer = null
  }
  // 离开页面时结束调试会话，避免后端残留子进程与临时词库
  stopDebugPoll()
  if (debugActive.value) debugRequest('stop').catch(() => {})
  debugMouseDown?.dispose()
  debugMouseDown = null
  debugHover?.dispose()
  debugHover = null
  flushViewState()
  if (offDeleteConfirmPush) { offDeleteConfirmPush(); offDeleteConfirmPush = null }
  editor?.dispose()
  editor = null
})
</script>

<template>
  <div class="page">
    <div class="page-header page-header-flex">
      <div class="page-header-actions">
        <ElButton :icon="Setting" text title="运行配置" @click="configVisible = true" />
        <ElButton :icon="Brush" text title="高亮配置" @click="openHighlightConfig" />
        <ElButton :icon="Warning" text title="已无视的警告" @click="openIgnoredDialog" />
        <ElButton
          :icon="Cpu"
          text
          :class="{ 'test-mode-active': testPanelOpen }"
          title="测试执行（代码只在本页运行，不保存到本地）"
          @click="showTestPanel"
        >
          测试执行
        </ElButton>
        <span class="header-right-actions">
          <template v-if="!debugActive">
            <ElButton
              :icon="Cpu"
              text
              :loading="debugBusy"
              :disabled="!hasOpenFile || isWebDic"
              title="启动调试会话：在首个可执行行前暂停（等同 VSCode 默认 launch 配置）"
              @click="startDebug({ stopOnEntry: true })"
            >断点调试</ElButton>
          </template>
          <template v-else>
            <span class="debug-state" :class="{ 'is-paused': debugStopped }">
              {{ debugStopped ? `已暂停 · 第 ${debugLine} 行` : '调试运行中' }}
            </span>
            <ElButton text :disabled="!debugStopped" title="继续（VSCode: F5）" @click="continueDebug('continue')">继续</ElButton>
            <ElButton text :disabled="!debugStopped" title="单步跳过（VSCode: F10）" @click="continueDebug('next')">跳过</ElButton>
            <ElButton text :disabled="!debugStopped" title="单步进入（VSCode: F11）" @click="continueDebug('stepIn')">进入</ElButton>
            <ElButton text :disabled="!debugStopped" title="单步跳出（VSCode: Shift+F11）" @click="continueDebug('stepOut')">跳出</ElButton>
            <ElButton text title="停止调试（VSCode: Shift+F5）" @click="stopDebug">停止</ElButton>
          </template>
          <span v-if="contentDirty && !testPanelOpen" class="dirty-tip">内容已修改，运行前将自动保存</span>
          <ElButton
            v-if="isMobile && !testPanelOpen"
            :icon="ArrowLeftBold"
            :disabled="!canUndo"
            @click="undoContent"
          >
            上一步
          </ElButton>
          <ElButton
            v-if="isMobile && !testPanelOpen"
            :icon="ArrowRightBold"
            :disabled="!canRedo"
            @click="redoContent"
          >
            下一步
          </ElButton>
          <ElButton
            v-if="hasOpenFile && !testPanelOpen"
            :icon="MagicStick"
            :title="isWebDic ? '格式化网页词库（缩进 HTML 结构与执行块正文）' : '格式化词库（自动缩进块结构）'"
            @click="formatContent"
          >
            格式化
          </ElButton>
          <ElButton
            v-if="!autoSave && hasOpenFile && !testPanelOpen"
            type="success"
            :icon="DocumentChecked"
            :loading="saving"
            @click="saveContent"
          >
            保存词库
          </ElButton>
          <ElButton
            v-if="hasOpenFile && !testPanelOpen"
            class="run-btn"
            type="primary"
            :icon="VideoPlay"
            :loading="running"
            :disabled="debugActive"
            title="运行词库"
            @click="runDic"
          >运行</ElButton>
        </span>
      </div>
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
            <ElSwitch
              v-model="autoFormat"
              inline-prompt
              active-text="自动格式化"
              inactive-text="自动格式化"
            />
          </div>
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
      <ElAlert
        v-if="activeExternalChanged"
        type="warning"
        :closable="false"
        show-icon
        class="dic-external-alert"
      >
        <span>该词库已在外部被修改，当前编辑内容存在未保存改动。</span>
        <ElButton link type="primary" size="small" @click="reloadActiveFromDisk">
          重新加载
        </ElButton>
      </ElAlert>
      <div class="editor-vars-layout">
        <div class="vars-col" :class="{ collapsed: varsCollapsed }">
          <div
            class="vars-col-head"
            :title="varsCollapsed ? '展开调试侧栏' : '折叠调试侧栏'"
            @click="toggleVarsCol"
          >
            <span class="vars-col-chevron">{{ varsCollapsed ? (isMobile ? '▾' : '›') : (isMobile ? '▴' : '‹') }}</span>
            <span v-show="!varsCollapsed || isMobile" class="vars-col-title">{{ debugActive ? '调试' : '变量' }}</span>
            <span v-show="!varsCollapsed && varTotal" class="vars-col-count">{{ varTotal }}</span>
          </div>
          <div v-show="!varsCollapsed" class="vars-col-body">
            <div v-if="debugError" class="vars-note">{{ debugError }}</div>

            <section class="dbg-sec">
              <div class="dbg-sec-head" @click="toggleDebugSection('vars')">
                <span class="vars-arrow">{{ debugSections.vars ? '▾' : '▸' }}</span>
                <span class="dbg-sec-title">变量</span>
                <span class="vars-scope-count">{{ varTotal }}</span>
              </div>
              <div v-show="debugSections.vars" class="dbg-sec-body">
                <div v-if="!resultScopes.length" class="vars-empty">
                  {{ debugActive ? (debugStopped ? '暂停现场无变量' : '等待断点命中…') : '运行词库后显示变量快照' }}
                </div>
                <div v-for="scope in resultScopes" :key="scopeKey(scope)" class="vars-scope">
                  <div class="vars-scope-head" @click="toggleScope(scopeKey(scope))">
                    <span class="vars-arrow">{{ scopeCollapsed(scopeKey(scope)) ? '▸' : '▾' }}</span>
                    <span>{{ scope.name }}</span>
                    <span class="vars-scope-count">{{ (scope.vars || []).length }}</span>
                  </div>
                  <div v-show="!scopeCollapsed(scopeKey(scope))" class="vars-scope-body">
                    <div v-if="scope.note" class="vars-note">{{ scope.note }}</div>
                    <div
                      v-for="row in scopeRows(scope)"
                      :key="row.id"
                      class="vars-row"
                      :style="{ paddingLeft: (6 + row.depth * 12) + 'px' }"
                    >
                      <span
                        v-if="row.hasChildren"
                        class="vars-arrow vars-node-arrow"
                        @click="toggleNode(row.id)"
                      >{{ row.collapsed ? '▸' : '▾' }}</span>
                      <span v-else class="vars-arrow vars-arrow-placeholder" />
                      <span class="vars-name" :title="row.name">{{ row.name }}</span>
                      <span v-if="row.type" class="vars-type">{{ row.type }}</span>
                      <span
                        class="vars-value"
                        :class="{ 'is-long': row.long }"
                        :title="row.long ? (valueExpanded(row.id) ? '点击收起' : '点击展开完整值') : row.full"
                        @click="row.long && toggleValue(row.id)"
                      >{{ row.shown }}</span>
                    </div>
                    <div v-if="!scopeRows(scope).length" class="vars-empty">暂无{{ scope.name }}变量</div>
                  </div>
                </div>
              </div>
            </section>

            <section class="dbg-sec">
              <div class="dbg-sec-head" @click="toggleDebugSection('watch')">
                <span class="vars-arrow">{{ debugSections.watch ? '▾' : '▸' }}</span>
                <span class="dbg-sec-title">监视</span>
                <span class="vars-scope-count">{{ debugWatch.length }}</span>
              </div>
              <div v-show="debugSections.watch" class="dbg-sec-body">
                <div class="dbg-watch-add">
                  <input
                    v-model="watchInput"
                    class="dbg-watch-input"
                    placeholder="添加监视表达式"
                    spellcheck="false"
                    @keydown.enter.prevent="addWatch"
                  />
                  <button class="dbg-watch-btn" title="添加监视" @click="addWatch">+</button>
                </div>
                <div v-if="!debugWatch.length" class="vars-empty">还没有监视表达式</div>
                <div v-for="expr in debugWatch" :key="expr" class="dbg-watch-row" :title="watchTitle(expr)">
                  <span class="dbg-watch-expr">{{ expr }}</span>
                  <span class="dbg-watch-val" :class="{ 'is-error': watchValues[expr] && watchValues[expr].error }">
                    {{ watchText(expr) }}
                  </span>
                  <span class="dbg-watch-del" title="删除监视" @click="removeWatch(expr)">✕</span>
                </div>
                <div v-if="debugWatch.length && !debugStopped" class="dbg-hint">
                  {{ debugActive ? '暂停后自动求值' : '启动调试后自动求值' }}
                </div>
              </div>
            </section>

            <section class="dbg-sec">
              <div class="dbg-sec-head" @click="toggleDebugSection('stack')">
                <span class="vars-arrow">{{ debugSections.stack ? '▾' : '▸' }}</span>
                <span class="dbg-sec-title">调用堆栈</span>
                <span class="vars-scope-count">{{ debugFrames.length }}</span>
              </div>
              <div v-show="debugSections.stack" class="dbg-sec-body">
                <div v-if="!debugFrames.length" class="vars-empty">
                  {{ debugActive ? (debugStopped ? '当前没有栈帧' : '运行中…') : '暂停后显示调用栈' }}
                </div>
                <div
                  v-for="frame in debugFrames"
                  :key="frame.id"
                  class="dbg-frame"
                  :class="{ active: frame.id === debugFrameId }"
                  @click="selectDebugFrame(frame)"
                >
                  <span class="dbg-frame-name" :title="frame.name">{{ frame.name }}</span>
                  <span class="dbg-frame-line">:{{ frame.line }}</span>
                </div>
              </div>
            </section>

            <section class="dbg-sec">
              <div class="dbg-sec-head" @click="toggleDebugSection('bps')">
                <span class="vars-arrow">{{ debugSections.bps ? '▾' : '▸' }}</span>
                <span class="dbg-sec-title">断点</span>
                <span
                  class="dbg-sec-action"
                  title="在当前行下断点（F9）"
                  @click.stop="toggleBreakpointAtCursor"
                >＋</span>
                <span class="vars-scope-count">{{ debugBreakpoints.length }}</span>
              </div>
              <div v-show="debugSections.bps" class="dbg-sec-body">
                <div v-if="!debugBreakpoints.length" class="vars-empty">
                  {{ hasOpenFile ? '在光标行按 F9，或点行号左侧窄条下断点' : '先打开一个 .n 词库' }}
                </div>
                <div
                  v-for="line in debugBreakpoints"
                  :key="line"
                  class="dbg-bp"
                  :title="`跳到第 ${line} 行`"
                  @click="jumpToBreakpoint(line)"
                >
                  <span class="dbg-bp-dot" />
                  <span class="dbg-bp-name">{{ tabLabel(dicForm.path) }}</span>
                  <span class="dbg-bp-line">:{{ line }}</span>
                  <span class="dbg-bp-del" title="移除断点" @click.stop="toggleBreakpoint(line)">✕</span>
                </div>
              </div>
            </section>
          </div>
        </div>
        <div class="editor-col">
          <div v-if="testPanelOpen" class="test-panel">
            <div class="test-panel-bar">
              <span class="test-panel-title">测试执行</span>
              <span class="test-panel-tip">代码只在本页执行，不会保存到本地</span>
              <span v-if="testSandbox" class="test-panel-sandbox">文档示例沙箱：仅纯计算类函数可执行</span>
              <div class="test-panel-actions">
                <ElButton type="primary" :icon="VideoPlay" :loading="testRunning" @click="runTestDic">
                  运行
                </ElButton>
                <ElButton :icon="Close" @click="closeTestPanel">关闭</ElButton>
              </div>
            </div>
            <textarea
              ref="testCodeEl"
              v-model="testCode"
              class="test-panel-code"
              spellcheck="false"
              placeholder="在这里粘贴或输入要测试的词库代码（不会保存到本地）"
            />
          </div>
          <div v-show="!testPanelOpen" ref="editorEl" class="dic-editor" />
        </div>

      </div>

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
          <pre v-if="debugActive && debugOutput" class="webdic-source">{{ debugOutput }}</pre>
          <ElEmpty v-else :description="isWebDic ? '点击运行查看网页词库渲染结果' : '选择词库并输入触发文本后点击运行'" :image-size="60" />
        </div>
      </template>
    </div>

    <ElDialog
      v-model="showOutputFull"
      title="运行输出"
      :width="isMobile ? '96%' : '80%'"
      :top="isMobile ? '2vh' : '5vh'"
      destroy-on-close
    >
      <div class="output-full-body">
        <div v-if="runError" class="error-box">{{ runError }}</div>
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
  </div>
</template>

<style scoped>
:global(.cache-reset-btn) {
  margin-left: 10px;
  padding: 3px 10px;
  font-size: 12px;
  color: var(--el-color-primary);
  border: 1px solid var(--el-color-primary);
  border-radius: 999px;
  cursor: pointer;
  user-select: none;
  transition: background-color 0.2s, color 0.2s;
}

:global(.cache-reset-btn:hover) {
  background-color: var(--el-color-primary);
  color: #fff;
}

.page {
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow-y: auto;
  overflow-x: hidden;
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

.page-header-actions .header-right-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-left: auto;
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

.panel-card {
  min-width: 0;
  padding: 28px 32px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  transition: border-color 0.25s cubic-bezier(0.4, 0, 0.2, 1), box-shadow 0.25s cubic-bezier(0.4, 0, 0.2, 1);
}

.panel-card:hover {
  border-color: var(--el-color-primary-light-5);
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.06);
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

.dic-external-alert {
  flex: none;
  margin: 8px 4px 0;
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

.debug-state {
  display: inline-flex;
  align-items: center;
  padding: 2px 10px;
  border-radius: 999px;
  font-size: 12px;
  line-height: 18px;
  white-space: nowrap;
  background: var(--el-color-info-light-9);
  color: var(--el-color-info);
}

.debug-state.is-paused {
  background: var(--el-color-danger-light-9);
  color: var(--el-color-danger);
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

.editor-vars-layout {
  display: flex;
  align-items: stretch;
  gap: 8px;
  /* basis 必须是 0：侧栏四个分区展开后内容很高，用 auto 会把整行撑到上千像素，
     把底部输出区顶出可视区（页面只能滚动才能看到运行结果） */
  flex: 1 1 0;
  min-height: 300px;
}

/* 左侧折叠变量列表：与 DAP scopes 同名，运行后展示快照 */
.vars-col {
  box-sizing: border-box;
  display: flex;
  flex-direction: column;
  flex: 0 0 250px;
  width: 250px;
  min-width: 0;
  min-height: 0;
  overflow: hidden;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  background: var(--el-bg-color);
  transition: flex-basis 0.2s ease, width 0.2s ease;
}

.vars-col.collapsed {
  flex-basis: 32px;
  width: 32px;
}

.vars-col-head {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: none;
  height: 32px;
  padding: 0 8px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  background: var(--el-fill-color-light);
  cursor: pointer;
  user-select: none;
}

.vars-col.collapsed .vars-col-head {
  justify-content: center;
  padding: 0;
}

.vars-col-chevron {
  font-size: 15px;
  line-height: 1;
  color: var(--el-text-color-secondary);
}

.vars-col-title {
  font-size: 12px;
  font-weight: 500;
  color: var(--el-text-color-primary);
  white-space: nowrap;
}

.vars-col-count {
  margin-left: auto;
  padding: 0 6px;
  font-size: 11px;
  line-height: 16px;
  border-radius: 8px;
  background: var(--el-color-primary-light-9);
  color: var(--el-color-primary);
}

.vars-col-body {
  flex: 1 1 auto;
  min-height: 0;
  overflow: auto;
  padding: 4px 0 8px;
}

/* 调试侧栏分区：变量 / 监视 / 调用堆栈 / 断点，与 VSCode 调试侧栏一一对应 */
.dbg-sec {
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.dbg-sec:last-child {
  border-bottom: none;
}

.dbg-sec-head {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 5px 8px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.4px;
  color: var(--el-text-color-secondary);
  background: var(--el-fill-color-lighter);
  cursor: pointer;
  user-select: none;
}

.dbg-sec-head:hover {
  background: var(--el-fill-color);
}

.dbg-sec-title {
  white-space: nowrap;
}

.dbg-sec-action {
  margin-left: auto;
  width: 16px;
  font-size: 13px;
  line-height: 1;
  color: var(--el-text-color-secondary);
  text-align: center;
  border-radius: 3px;
}

.dbg-sec-action:hover {
  color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

/* 分区标题里的计数不要吃掉 action 的 margin-left:auto */
.dbg-sec-action + .vars-scope-count {
  margin-left: 4px;
}

.dbg-sec-body {
  max-height: 240px;
  overflow: auto;
  padding: 2px 0 4px;
}

.dbg-hint {
  padding: 2px 10px 4px;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.dbg-watch-add {
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 4px 8px 6px;
}

.dbg-watch-input {
  flex: 1 1 auto;
  min-width: 0;
  height: 24px;
  padding: 0 6px;
  font-size: 12px;
  color: var(--el-text-color-primary);
  background: var(--el-fill-color-blank);
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  outline: none;
}

.dbg-watch-input:focus {
  border-color: var(--el-color-primary);
}

.dbg-watch-btn {
  flex: none;
  width: 24px;
  height: 24px;
  font-size: 14px;
  line-height: 1;
  color: var(--el-text-color-regular);
  background: var(--el-fill-color-light);
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  cursor: pointer;
}

.dbg-watch-btn:hover {
  color: var(--el-color-primary);
  border-color: var(--el-color-primary);
}

.dbg-watch-row {
  display: flex;
  align-items: baseline;
  gap: 6px;
  padding: 3px 8px 3px 12px;
  font-size: 12px;
  line-height: 1.5;
}

.dbg-watch-row:hover {
  background: var(--el-fill-color-light);
}

.dbg-watch-expr {
  flex: 0 1 auto;
  max-width: 50%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--el-text-color-primary);
}

.dbg-watch-val {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--el-color-success);
}

.dbg-watch-val.is-error {
  color: var(--el-color-danger);
}

.dbg-watch-del {
  flex: none;
  width: 14px;
  font-size: 11px;
  color: var(--el-text-color-placeholder);
  text-align: center;
  cursor: pointer;
}

.dbg-watch-del:hover {
  color: var(--el-color-danger);
}

.dbg-frame {
  display: flex;
  align-items: baseline;
  gap: 4px;
  padding: 3px 8px 3px 12px;
  font-size: 12px;
  line-height: 1.6;
  cursor: pointer;
}

.dbg-frame:hover {
  background: var(--el-fill-color-light);
}

.dbg-frame.active {
  background: var(--el-color-primary-light-9);
  color: var(--el-color-primary);
}

.dbg-frame-name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.dbg-frame-line {
  flex: none;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.dbg-bp {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 3px 8px 3px 12px;
  font-size: 12px;
  line-height: 1.6;
  cursor: pointer;
}

.dbg-bp:hover {
  background: var(--el-fill-color-light);
}

.dbg-bp-dot {
  flex: none;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: #e24b4a;
}

.dbg-bp-name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.dbg-bp-line {
  flex: none;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.dbg-bp-del {
  flex: none;
  width: 14px;
  font-size: 11px;
  color: var(--el-text-color-placeholder);
  text-align: center;
}

.dbg-bp-del:hover {
  color: var(--el-color-danger);
}

.vars-empty {
  padding: 12px 10px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  text-align: center;
}

.vars-scope {
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.vars-scope:last-child {
  border-bottom: none;
}

.vars-scope-head {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 8px;
  font-size: 12px;
  font-weight: 500;
  color: var(--el-text-color-primary);
  cursor: pointer;
  user-select: none;
}

.vars-scope-head:hover {
  background: var(--el-fill-color-light);
}

.vars-scope-count {
  margin-left: auto;
  font-size: 11px;
  font-weight: 400;
  color: var(--el-text-color-secondary);
}

.vars-arrow {
  display: inline-block;
  width: 12px;
  flex: none;
  font-size: 11px;
  line-height: 1;
  color: var(--el-text-color-secondary);
  text-align: center;
}

.vars-node-arrow {
  cursor: pointer;
}

.vars-arrow-placeholder {
  visibility: hidden;
}

.vars-scope-body {
  padding: 0 4px 6px;
}

.vars-note {
  padding: 4px 6px;
  margin: 0 2px 4px;
  font-size: 11px;
  line-height: 1.5;
  color: var(--el-color-warning);
  background: var(--el-color-warning-light-9);
  border-radius: 4px;
}

.vars-row {
  display: flex;
  align-items: baseline;
  gap: 5px;
  min-height: 22px;
  padding-right: 6px;
  font-size: 12px;
  line-height: 1.6;
  border-radius: 4px;
}

.vars-row:hover {
  background: var(--el-fill-color-light);
}

.vars-name {
  flex: none;
  max-width: 96px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--el-color-primary);
}

.vars-type {
  flex: none;
  font-size: 10px;
  color: var(--el-text-color-secondary);
  opacity: 0.75;
}

.vars-value {
  flex: 1 1 auto;
  min-width: 0;
  overflow-wrap: anywhere;
  color: var(--el-text-color-regular);
}

.vars-value.is-long {
  cursor: pointer;
  color: var(--el-color-primary);
}

.test-mode-active {
  color: var(--el-color-primary);
}

.test-panel {
  box-sizing: border-box;
  display: flex;
  flex: 1 1 auto;
  min-height: 300px;
  flex-direction: column;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  overflow: hidden;
  background: var(--el-bg-color);
}

.test-panel-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  flex: none;
  padding: 8px 12px;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.test-panel-title {
  font-size: 13px;
  font-weight: 600;
}

.test-panel-tip {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.test-panel-sandbox {
  padding: 1px 8px;
  font-size: 12px;
  color: var(--el-color-warning);
  border: 1px solid var(--el-color-warning-light-5);
  border-radius: 999px;
}

.test-panel-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-left: auto;
}

.test-panel-code {
  box-sizing: border-box;
  flex: 1 1 auto;
  min-height: 0;
  width: 100%;
  padding: 12px;
  border: none;
  outline: none;
  resize: none;
  background: transparent;
  color: var(--el-text-color-primary);
  font-family: Consolas, 'Courier New', monospace;
  font-size: 13px;
  line-height: 1.6;
  tab-size: 4;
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

.auto-run-wrap {
  display: flex;
  align-items: center;
  gap: 8px;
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

.output-text-full {
  padding: 0;
  max-height: 70vh;
  overflow: auto;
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

@media (min-width: 769px) and (max-width: 1180px) {
  .editor-col {
    min-width: 0;
  }

  .dic-editor {
    min-width: 0;
  }

}

@media (max-width: 768px) {
  .panel-card {
    padding: 20px 16px;
  }

  .page-header-actions {
    flex-wrap: wrap;
  }

  .editor-vars-layout {
    flex-direction: column;
    /* 手机端是竖排固定高度，让它按内容长高，别被桌面的 flex-basis:0 压扁 */
    flex: 0 0 auto;
  }

  .vars-col,
  .vars-col.collapsed {
    flex: none;
    width: 100%;
    max-height: 260px;
    border-radius: 10px;
  }

  .vars-col.collapsed .vars-col-head {
    justify-content: flex-start;
    padding: 0 8px;
  }

  .vars-col-body {
    max-height: 220px;
  }

  .editor-col {
    flex: none;
    width: 100%;
  }

  .dic-editor {
    flex: none;
    width: 100%;
    height: 50vh;
    min-height: 300px;
  }

  .auto-run-inline {
    justify-content: flex-end;
  }

  .output-zone {
    height: auto;
    min-height: 220px;
  }
}

@media (max-width: 480px) {
  .panel-card {
    padding: 16px 12px;
    border-radius: 8px;
  }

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

  .dic-editor {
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

<style>
.dic-error-line {
  background-color: rgba(255, 0, 0, 0.15) !important;
  border-left: 3px solid #e74c3c !important;
}
/* 断点与当前暂停行：Monaco 动态生成的节点带不上 scoped 属性，样式必须放这里 */
.dic-bp-glyph {
  background: #e24b4a;
  width: 10px !important;
  height: 10px !important;
  margin: 5px 0 0 5px;
  border-radius: 50%;
  cursor: pointer;
}
.dic-debug-current-line {
  background-color: rgba(230, 162, 60, 0.22) !important;
  border-left: 3px solid #e6a23c !important;
}
.dic-debug-current-glyph {
  background: #e6a23c;
  width: 0 !important;
  height: 0 !important;
  margin: 4px 0 0 5px;
  border-top: 6px solid transparent;
  border-bottom: 6px solid transparent;
  border-left: 9px solid #e6a23c;
}
.dic-error-glyph {
  background: #e74c3c;
  width: 3px !important;
  margin-left: 3px;
}
.dic-warning-line {
  background-color: rgba(230, 162, 60, 0.15) !important;
  border-left: 3px solid #e6a23c !important;
}
.dic-warning-glyph {
  background: #e6a23c;
  width: 3px !important;
  margin-left: 3px;
}
.ignore-warning-confirm {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.ignore-warning-text {
  margin: 0;
  font-size: 14px;
  color: var(--el-text-color-primary);
  word-break: break-all;
}
.ignore-warning-tip {
  margin: 0;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}
</style>
