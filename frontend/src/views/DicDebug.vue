<script setup>
import { ref, computed, onMounted, onBeforeUnmount, watch, inject, h, nextTick } from 'vue'
import { DocumentChecked, Setting, VideoPlay, ArrowLeftBold, ArrowRightBold, ArrowDown, ArrowUp, FullScreen, Brush, Close, Plus, Warning, MagicStick, Delete, DocumentAdd, FolderAdd, Edit, Loading, Cpu } from '@element-plus/icons-vue'
// Monaco 编辑器与 nebula 语言高亮/补全（共享模块，QQ 沙箱测试等页面共用）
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
// 积木编程页 → 本页 的代码交接（发送到词库调试）
import { takePendingDicCode } from '@/dicDebugBridge.js'
import { useMobile } from '@/composables/useMobile.js'

/* ================= 外部传入词库路径（文件管理跳转） ================= */
const props = defineProps({
  initialPath: { type: String, default: '' },
})

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

/* ================= 主题 ================= */
const isDarkMode = inject('isDarkMode')

/* ================= 默认调试词库 ================= */
const DEFAULT_DEBUG_DIC = 'private/debug.n'

/* ================= 测试执行面板（代码不落盘） ================= */
// 面板里的代码只随运行请求发送给后端执行：不写入本地词库文件、不进缓存 / 标签页 / 历史。
// 虚拟路径只用于 `$引入` 的相对解析，后端不会读写它。
const TEST_DIC_PATH = 'private/doc_example.n'
const testPanelOpen = ref(false)
const testCode = ref('')
// 说明文档「试一试」以沙箱模式运行：仅允许纯计算类函数，文件 / 网络 / 进程类调用由后端拦截
const testSandbox = ref(false)
const testRunning = ref(false)
const testCodeEl = ref(null)

function resetTestResult() {
  result.value = null
  runError.value = ''
  runWarnings.value = []
  resetDiagnostics()
}

function showTestPanel() {
  // 从文件编辑切进来时清掉上一次文件运行的结果，避免误读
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
  // 编辑器容器从隐藏恢复显示，重新计算布局，避免空白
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
      // 虚拟路径：仅用于相对 `$引入` 解析，不会落盘
      path: TEST_DIC_PATH,
      // 后端按 content 直接编译执行，不读取任何词库文件
      content: testCode.value,
      // 示例片段通常没有 [f]main，引擎走线性脚本兜底
      trigger: 'main',
      g: parseGInput(dicForm.value.g),
      timeout: runTimeoutSec,
    }
    if (testSandbox.value) runData.docSandbox = true
    const data = await apiPost({ type: 'dic_debug_run', data: runData }, { timeout: reqTimeout })
    result.value = data
    runWarnings.value = (data && data.warnings) ? data.warnings : []
    // 诊断汇总到「问题」页签（测试代码没有对应编辑器文件，不落到编辑器高亮）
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

/* ================= 词库目录浏览（逐层列出文件夹与 .n / .wn 文件） ================= */
const dicBrowseItems = ref([])
const dicBrowseLoading = ref(false)
const dicBrowseDir = ref('private') // 当前浏览目录（相对应用目录）
const dicBrowsePathInput = ref('private') // 顶部可编辑路径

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

/* ================= 调试表单 ================= */
const dicForm = ref({
  path: '',
  trigger: 'main',
  g: [],
  // 超时（秒），0 表示不限时
  timeout: 15,
  // 上一步/下一步历史记录最大条数
  historyMax: 50,
})
const gKeyInput = ref('')
const gValueInput = ref('')
const gKeyInputEl = ref(null)

const saveRun = ref(false)
// 实时保存：编辑时自动写入词库文件（不触发运行）
const autoSave = ref(false)
// 保存自动格式化：保存词库（含实时保存/保存运行/运行前保存）时先按块结构自动缩进，默认启用
const autoFormat = ref(true)
const running = ref(false)
const configVisible = ref(false)
// 是否已打开词库文件：未打开时隐藏「保存词库」「运行」按钮，并让编辑器只读
const hasOpenFile = computed(() => !!dicForm.value.path.trim())
// 网页词库（.wn）：HTML 容器 + 内嵌脚本块，没有触发词，运行后返回渲染完成的整页 HTML（后端以 webDic 标记）；
// 格式化由后端 FormatWebDic 按 HTML 结构缩进：<script type="nebula"> 正文按块结构缩进，
// 普通 <script>/<style> 正文整体平移，<pre>/<textarea> 正文逐字节保留
const isWebDic = computed(() => /\.wn$/i.test(dicForm.value.path.trim()))
// 编辑器高亮语言：网页词库（.wn）是整页 HTML，用 html 高亮；普通词库（.n）用 nebula 高亮
const editorLanguage = computed(() => (isWebDic.value ? 'html' : 'nebula'))

// 未打开文件时编辑器只读，打开后恢复可编辑
watch(hasOpenFile, (open) => {
  editor?.updateOptions({ readOnly: !open })
})

// 切换文件时同步编辑器语言（同一 model 复用，需显式改语言才会重新分词）
watch(editorLanguage, (lang) => {
  const model = editor?.getModel()
  if (model) monaco.editor.setModelLanguage(model, lang)
})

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

/* ================= Monaco 编辑器 ================= */
const editorEl = ref(null)
let editor = null
let suppressChange = false
let errorDecorations = []
let warningDecorations = []

/* ================= 警告「指定无视」（Monaco 气泡显示 + 气泡内「无视」按钮） ================= */
// 缓存最近一次编译/运行诊断，用于无视后立即刷新高亮
// 当前编译/运行诊断（error 红、其余黄）：面板「问题」页签要逐条展示，故用响应式
const activeDiagnostics = ref([])
const activeRuntimeErrorLine = ref(null)
// 诊断数量的响应式镜像：含运行报错行，供模板展示诊断数量
const diagnosticsCount = ref(0)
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

// 清空当前诊断状态与高亮：切换/关闭词库文件或运行失败时调用，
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


// 将词库路径规范为与后端 $引入 编译链一致的规范形式（private/xxx.n），
// 用于把警告的 file 字段与当前打开文件路径对齐，避免引入词库的警告串到当前文件。
function normalizeDicPath(p) {
  let s = String(p || '').replace(/\\/g, '/')
  if (!s.startsWith('private/')) s = 'private/' + s
  if (!/\.(n|wn)$/.test(s)) s += '.n'
  return s
}

// 应用编译/运行诊断：level=error 标红，其余标黄；runtimeErrorLine 追加为红色。
// 先标黄后标红，确保最终滚动定位优先落在第一条红色错误上。
function applyDiagnostics(issues, runtimeErrorLine) {
  const path = dicForm.value.path.trim()
  const curPath = normalizeDicPath(path)
  // 只高亮当前打开文件的诊断：引入词库（$引入）产生的错误/警告会携带 file 字段，
  // 若不按文件过滤会把其它词库的问题串到当前文件，导致行号对不上。
  const list = (Array.isArray(issues) ? issues : []).filter((w) => !w || !w.file || w.file === curPath)
  activeDiagnostics.value = list
  activeRuntimeErrorLine.value = runtimeErrorLine
  diagnosticsCount.value = list.length + (runtimeErrorLine ? 1 : 0)
  // 被「无视」的同类警告（按文本）不再高亮；错误始终显示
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
const dicContent = ref('')
const contentLoading = ref(false)
const contentDirty = ref(false)
const saving = ref(false)

/* ================= 外部变更检测 ================= */
// 各标签最后一次从磁盘读到/写入的内容（路径 → 内容），用于判断文件是否被外部修改
const diskContentMap = new Map()
// 外部改动与本地未保存改动冲突的标签（路径 → true）
const externalChangedMap = ref({})
// 当前激活标签是否存在外部改动冲突
const activeExternalChanged = computed(
  () => !!externalChangedMap.value[dicForm.value.path.trim()]
)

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
    markDiskSynced(path, dicContent.value)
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

async function loadDicContent(path) {
  if (!path) {
    setEditorValue('')
    contentDirty.value = false
    return
  }
  // 优先恢复本地缓存（未保存的编辑），避免丢失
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
    // 文件不存在：关闭该标签，避免停留在「已打开」的空编辑状态
    if (data && data.status === 'not_found') {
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
        // 关闭非激活标签不会触发 path watcher，需显式持久化；全部关闭也需持久化空列表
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
    // 编译检测：打开词库文件时编译一次，高亮错误（红）/ 警告（黄）；
    // 测试执行面板打开时编辑器不可见，不要把文件的诊断盖到测试结果上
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

/* ================= 外部变更同步 ================= */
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
  // 外部内容已成为新的基准，历史也从头开始，避免撤销回到已被覆盖的旧版本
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
    // 已切换标签：丢弃本次结果
    if (dicForm.value.path.trim() !== path) return
    const base = diskContentMap.get(path)
    if (base === undefined) {
      // 首次（如恢复了本地缓存的未保存内容）只建立基线，不判定为外部改动
      diskContentMap.set(path, disk)
      return
    }
    if (disk === base) return
    // 磁盘内容已变化
    diskContentMap.set(path, disk)
    if (disk === dicContent.value) {
      // 本地内容恰好与磁盘一致：视为已同步
      contentDirty.value = false
      clearContentCache(path)
      setExternalChanged(path, false)
      return
    }
    if (contentDirty.value) {
      // 本地有未保存改动：不覆盖，提示用户手动重新加载
      setExternalChanged(path, true)
      return
    }
    applyExternalReload(path, disk)
  } catch (e) {
    // 文件可能被临时占用/删除，忽略本次轮询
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
  // 外部改动冲突未处理前不自动写盘，避免静默覆盖外部修改
  if (externalChangedMap.value[path]) return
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
  // 外部改动冲突未处理：不自动覆盖
  if (externalChangedMap.value[path]) return
  try {
    const data = await apiPost({
      type: 'dic_save_content',
      data: { path, content: dicContent.value },
    })
    contentDirty.value = false
    clearContentCache(path)
    // 保存自动格式化：后端可能已重排缩进，同步编辑器内容
    syncSavedFormat(data && data.content)
    markDiskSynced(path, dicContent.value)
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
    markDiskSynced(dicForm.value.path.trim(), dicContent.value)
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

/* ================= 运行结果 ================= */
const result = ref(null)
const runError = ref('')
const runWarnings = ref([])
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
// 本地调试没有真实响应对象，由后端收集后随运行结果返回，
// 普通词库（.n）与网页词库（.wn）走同一套字段。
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
      markDiskSynced(dicForm.value.path.trim(), dicContent.value)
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

/* ================= 多开标签页（多文件编辑） ================= */
// 已打开的标签页：{ path, dirty }，dirty 表示存在未保存修改（内容已缓存本地，重新打开可恢复）
const openTabs = ref([])
const openFileVisible = ref(false)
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

// 打开词库文件：新增标签并切换到该文件（内容加载由 path watch 统一处理）
function openTab(path) {
  const p = (path || '').trim()
  if (!p) return
  // 打开本地词库文件时收起测试执行面板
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
  // 切回文件编辑时收起测试执行面板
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
    // 激活标签位于左侧可视区外，向左滚动；位于右侧（或被吸顶「打开」按钮遮挡）则向右滚动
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
    // 关闭非激活标签不会触发 path watcher，需显式持久化；全部关闭也需持久化空列表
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

/* ================= 标签左右拖动排序 ================= */
// 正在拖动的标签路径，以及当前落点（含落点在目标前/后半区）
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

// 同步当前激活标签的修改标记
watch(contentDirty, (v) => {
  const tab = activeTab()
  if (tab) tab.dirty = v
})

/* ================= 切换词库时重新加载内容 ================= */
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
      // 记住当前打开的标签页到后端
      persistOpenState()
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

/* ================= 初始化 ================= */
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

  // 先恢复已保存的全部标签（直接入列，避免逐个 openTab 触发多次加载/持久化）
  for (const p of tabs) {
    if (!openTabs.value.some((t) => t.path === p)) {
      openTabs.value.push({ path: p, dirty: false })
    }
  }

  let target = ''
  const pending = takePendingDicCode()
  // 说明文档「试一试」：代码只进测试执行面板，不写缓存 / 本地文件
  const pendingTest = !!(pending && pending.test)
  if (pending && !pending.test) {
    // 积木编程发送过来的代码：写入本地缓存，按「未保存的新词库」打开（点运行即自动保存到该路径）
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
    // 触发 path watcher 加载内容并持久化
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
  // 外部变更检测：编辑期间定时比对磁盘内容
  dicPollTimer = setInterval(pollDicFile, DIC_POLL_MS)
  // 订阅删除操作确认推送（词库运行中后端请求删除文件 / 文件夹时弹窗）
  offDeleteConfirmPush = onPush(handleDeleteConfirmPush)
  restoreInitialFile()
  // 触摸图片外区域时隐藏「复制图片」按钮
  document.addEventListener('touchstart', onDocTouchStart, { passive: true })
  // 仅手机端默认折叠变量区域；电脑端保持展开显示
  if (isMobile.value) {
    varsCollapsed.value = true
    // 内容区高度置 0，避免折叠状态下内容撑开面板
    if (varsBodyEl.value) varsBodyEl.value.style.height = '0px'
  }
})

onBeforeUnmount(() => {
  document.removeEventListener('touchstart', onDocTouchStart)
  clearTimeout(historyTimer)
  clearTimeout(autoSaveTimer)
  if (dicPollTimer) {
    clearInterval(dicPollTimer)
    dicPollTimer = null
  }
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
        <!-- 右侧操作区：内容状态 + 移动端撤销/重做 + 保存词库 + 运行 -->
        <span class="header-right-actions">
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
          <!-- 格式化词库：普通词库缩进块结构，网页词库缩进 HTML 结构与执行块正文 -->
          <ElButton
            v-if="hasOpenFile && !testPanelOpen"
            :icon="MagicStick"
            :title="isWebDic ? '格式化网页词库（缩进 HTML 结构与执行块正文）' : '格式化词库（自动缩进块结构）'"
            @click="formatContent"
          >
            格式化
          </ElButton>
          <!-- 实时保存开启时由编辑自动写盘，隐藏手动保存按钮；未打开文件时同样隐藏 -->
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
            title="运行词库"
            @click="runDic"
          >运行</ElButton>
        </span>
      </div>
    </div>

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

    <!-- 打开词库弹窗 -->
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


    <!-- 多开标签栏：多标签切换编辑词库文件 -->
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
        <!-- 编辑器列：文件编辑器 / 测试执行面板二选一 -->
        <div class="editor-col">
          <!-- 测试执行面板：直接执行输入框里的词库文本，不写入本地文件，可随时关闭 -->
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

        <!-- 右侧：变量面板
             用 v-show 保留 DOM，避免手机端折叠态的高度内联样式丢失
             仅手机端支持整卡折叠，电脑端始终展开 -->
        <div class="vars-panel" :class="{ collapsed: varsCollapsed }">
          <!-- 折叠头部：仅手机端显示 -->
          <div v-if="isMobile" class="vars-panel-header" @click="toggleVarsPanel">
            <span class="vars-panel-title">变量</span>
            <el-icon class="vars-panel-toggle">
              <ArrowDown v-if="varsCollapsed" />
              <ArrowUp v-else />
            </el-icon>
          </div>
          <!-- 高度由 JS 控制以实现弹性展开/收起动画 -->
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
        </div>


      </div>

    <!-- 运行输出（页面底部通栏） -->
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
      <!-- 问题页签：聚合编译 / 运行诊断、网页词库检查、保存后的编译检测与运行报错 -->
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
          <!-- 词库设置的响应状态 / 响应头：本地调试没有真实响应对象，收集后摆在这里；
               默认的 200 与 text/html 不占位，只有非默认状态或其它头部才显示 -->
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

    <!-- 放大查看弹窗 -->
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
          <!-- 词库设置的响应状态 / 响应头：本地调试没有真实响应对象，收集后摆在这里；
               默认的 200 与 text/html 不占位，只有非默认状态或其它头部才显示 -->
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
/* ElMessage 中「重置」按钮（消息渲染在 body，需 :global 命中） */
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

/* ==================== 页面骨架 ==================== */
/* 填满内容区，纵向分区 */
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

/* 顶部命令栏（平铺，无卡片外框） */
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

/* ==================== 多开标签栏 ==================== */
.dic-tabs {
  display: flex;
  align-items: flex-end;
  gap: 4px;
  flex: none;
  /* 标签栏与下方编辑面板贴合，不留间隔 */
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

.dic-tab-dirty {
  flex-shrink: 0;
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--el-color-warning);
}

/* 外部变更冲突提示：位于标签栏与编辑区之间 */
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

/* 打开词库弹窗：目录浏览 */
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

/* ==================== 编辑器工作区（编辑器 | 变量） ==================== */
/* 编辑器列：编辑器在上 */
.editor-col {
  display: flex;
  flex-direction: column;
  flex: 1 1 0;
  min-width: 240px;
  min-height: 0;
  /* 编辑器与运行输出贴合排列，不再留上下间距（高度由输出区顶部拖拽条调整） */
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

/* 编辑器列内的运行输出：与其他卡片贴边间距由 gap 控制 */
.editor-col .output-zone {
  margin-top: 0;
  flex: 0 1 auto;
}

.editor-vars-layout {
  display: flex;
  align-items: stretch;
  /* 各面板卡片之间不留间隔，贴合排列 */
  gap: 0;
  flex: 1 1 auto;
  min-height: 300px;
}

/* ==================== 测试执行面板 ==================== */
/* 顶部「测试执行」按钮的激活态 */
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

/* ==================== 变量面板 ==================== */
.vars-panel {
  box-sizing: border-box;
  display: flex;
  flex: 0 1 288px;
  min-width: 200px;
  flex-direction: column;
  padding: 0;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  overflow: hidden;
  background: var(--el-bg-color);
}

/* 折叠时只保留头部高度（需覆盖移动端 media 的 min-height，否则会撑出空白） */
.vars-panel.collapsed {
  align-self: flex-start;
  height: auto;
  min-height: 0;
  overflow: hidden;
}

.vars-panel-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 9px 12px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  background: var(--el-fill-color-lighter);
  cursor: pointer;
  user-select: none;
}

.vars-panel.collapsed .vars-panel-header {
  border-bottom: none;
}

.vars-panel-title {
  font-size: 13px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.vars-panel-toggle {
  font-size: 14px;
  color: var(--el-text-color-secondary);
}

.vars-panel-body {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 14px;
  min-height: 0;
  overflow-y: auto;
  padding: 12px;
}

.vars-panel .vars-box {
  max-height: none;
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

/* ==================== 运行结果 ==================== */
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

/* 输出区域：高度由拖拽条控制（见 outputHeight），避免挤压编辑器 */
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

/* 面板头部页签：吸顶固定，长输出滚动时仍可切换；右侧留白给「放大 / 复制」按钮；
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

/* 响应信息条：词库里的 $设置头部$ 与全局变量 输出头部 / 响应状态，
   在真实 HTTP 链路会写进响应，本地调试改为在此呈现；默认的 200 与 text/html 不显示 */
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

/* 中等屏幕：收窄侧栏，避免挤压编辑器 */
@media (min-width: 769px) and (max-width: 1180px) {
  .editor-vars-layout {
    gap: 0;
  }

  .editor-col {
    min-width: 0;
  }

  .dic-editor {
    min-width: 0;
  }

  .vars-panel {
    flex: 0 1 220px;
    min-width: 170px;
  }

}

@media (max-width: 768px) {
  .panel-card {
    padding: 20px 16px;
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
  .vars-panel {
    flex: none;
    width: 100%;
    height: 50vh;
    min-height: 300px;
  }

  .vars-panel.collapsed {
    align-self: stretch;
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

  .dic-editor,
  .vars-panel {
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

<style>
/* DIC 调试报错行高亮（Monaco 编辑器装饰器，需非 scoped） */
.dic-error-line {
  background-color: rgba(255, 0, 0, 0.15) !important;
  border-left: 3px solid #e74c3c !important;
}
.dic-error-glyph {
  background: #e74c3c;
  width: 3px !important;
  margin-left: 3px;
}
/* DIC 调试警告行高亮（黄色） */
.dic-warning-line {
  background-color: rgba(230, 162, 60, 0.15) !important;
  border-left: 3px solid #e6a23c !important;
}
.dic-warning-glyph {
  background: #e6a23c;
  width: 3px !important;
  margin-left: 3px;
}
/* 无视警告二次确认弹窗内容（渲染在 body，需非 scoped） */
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
