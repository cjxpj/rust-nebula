<script setup>
import { ref, computed, inject, watch, onMounted, onBeforeUnmount, nextTick } from 'vue'
import {
  Document,
  FolderOpened,
  VideoPlay,
  Close,
  CopyDocument,
  Plus,
  ArrowDown,
  Back,
  FullScreen,
} from '@element-plus/icons-vue'
import * as Blockly from 'blockly'
import * as zhHans from 'blockly/msg/zh-hans'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { monaco, addScopedKeybinding } from '@/monacoNebula.js'
import { setTabDragData } from '@/views/devToolsTabs.js'
import { buildToolbox, setupNebulaBlocks, migrateLegacyBlockJson } from './block/nebulaBlocks.js'
import { registerNebulaRenderer } from './block/nebulaRenderer.js'

Blockly.setLocale(zhHans)

const isDarkMode = inject('isDarkMode')

const LIGHT_THEME = Blockly.Theme.defineTheme('nebulaBlockLight', {
  base: Blockly.Themes.Classic,
  componentStyles: {
    workspaceBackgroundColour: '#fffcf5',
    toolboxBackgroundColour: '#fffdf7',
    toolboxForegroundColour: '#5b4a2f',
    flyoutBackgroundColour: '#fff5e0',
    flyoutForegroundColour: '#5b4a2f',
    flyoutOpacity: 1,
    scrollbarColour: '#e0cfa8',
    scrollbarOpacity: 0.7,
    insertionMarkerColour: '#fc8c04',
    insertionMarkerOpacity: 0.4,
    cursorColour: '#fc8c04',
    markerColour: '#fc8c04',
  },
})
const DARK_THEME = Blockly.Theme.defineTheme('nebulaBlockDark', {
  base: Blockly.Themes.Classic,
  componentStyles: {
    workspaceBackgroundColour: '#1e1e1e',
    toolboxBackgroundColour: '#252526',
    toolboxForegroundColour: '#e5e7eb',
    flyoutBackgroundColour: '#2d2d2d',
    flyoutForegroundColour: '#e5e7eb',
    flyoutOpacity: 1,
    scrollbarColour: '#4b5563',
    scrollbarOpacity: 0.6,
    insertionMarkerColour: '#60a5fa',
    insertionMarkerOpacity: 0.4,
    cursorColour: '#60a5fa',
    markerColour: '#60a5fa',
  },
})

const { isMobile } = useMobile()
const resultVisible = ref(true)

const blocklyEl = ref(null)
let workspace = null
let resizeObserver = null

const editorEl = ref(null)
let editor = null
let suppressCodeChange = false

const dicCode = ref('')
let codeTimer = null
let codeUpdateSeq = 0
let loadSeq = 0

const openTabs = ref([])
const activeDic = ref('')
const running = ref(false)
const saving = ref(false)
const applying = ref(false)
const codeFocused = ref(false)
const RUN_TRIGGER = 'main'
const runResult = ref(null)
const runError = ref('')
const lastPreviewHtml = ref('')

const pickerVisible = ref(false)
const pickerTitle = ref('')
const pickerDir = ref('')
const pickerLoading = ref(false)
const pickerEntries = ref([])
let pickerExts = []
let pickerResolve = null

// 写入最新代码：同步 dicCode 与编辑器（内容一致时不动编辑器，避免重置光标与撤销栈）
function setDicCode(text) {
  const next = text || ''
  dicCode.value = next
  if (editor && editor.getValue() !== next) {
    suppressCodeChange = true
    editor.setValue(next)
    suppressCodeChange = false
  }
}

// 立即把当前积木转成 .n 代码（保存 / 运行前调用，保证拿到最新代码）
async function generateCode() {
  if (!workspace) return
  const state = Blockly.serialization.workspaces.save(workspace) || { languageVersion: 0, blocks: [] }
  const seq = ++codeUpdateSeq
  try {
    const data = await apiPost({ type: 'gen_dic_from_blocks', data: state })
    if (seq !== codeUpdateSeq) return
    setDicCode(data && data.code)
  } catch (e) {
    if (seq !== codeUpdateSeq) return
    setDicCode('')
    ElMessage.warning('生成词库代码失败：' + (e.message || '未知错误'))
  }
}

// 积木变动后防抖生成预览代码（代码面板展示用）
function scheduleCodeUpdate() {
  clearTimeout(codeTimer)
  codeTimer = setTimeout(generateCode, 150)
}

// ================= 积木词库标签页管理 =================

function resetRun(keepPreview = false) {
  runResult.value = null
  runError.value = ''
  if (!keepPreview) lastPreviewHtml.value = ''
}

function tabName(path) {
  return String(path || '').split('/').pop() || path
}

// 持久化当前打开的词库标签到后端 [积木编程] 节（本页独立记录，不与其他开发工具页共用）
function persistTabs() {
  apiPost({
    type: 'save_block_config',
    data: {
      dic: activeDic.value,
      tabs: openTabs.value.slice(),
    },
  }).catch((e) => console.warn('保存积木编程打开记录失败:', e))
}

// 打开词库标签并切换（已存在则直接切换）
function openTab(path) {
  if (!openTabs.value.includes(path)) openTabs.value.push(path)
  if (activeDic.value && activeDic.value !== path) saveViewState(activeDic.value)
  activeDic.value = path
  persistTabs()
  loadDicIntoBlocks(path)
}

function switchTab(path) {
  if (path === activeDic.value) return
  openTab(path)
}

function closeTab(path) {
  const idx = openTabs.value.findIndex((p) => p === path)
  if (idx < 0) return
  const closing = path === activeDic.value
  openTabs.value.splice(idx, 1)
  if (!closing) {
    persistTabs()
    return
  }
  if (openTabs.value.length) {
    openTab(openTabs.value[Math.max(0, idx - 1)])
  } else {
    activeDic.value = ''
    workspace.clear()
    setDicCode('')
    resetRun()
    persistTabs()
  }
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
    const from = arr.indexOf(tabDragPath.value)
    if (from >= 0) {
      const [item] = arr.splice(from, 1)
      let to = arr.indexOf(path)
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

// 打开选择弹窗，返回用户选中的文件路径（取消返回空串）
function openPicker({ title, dir, exts }) {
  pickerTitle.value = title
  pickerExts = exts
  pickerVisible.value = true
  return new Promise((resolve) => {
    pickerResolve = resolve
    loadPickerDir(dir)
  })
}

// 列出目录内容：保留子目录与后缀匹配的文件
async function loadPickerDir(dir) {
  pickerDir.value = dir || ''
  pickerLoading.value = true
  try {
    const data = await apiPost({ type: 'file_list', data: { path: pickerDir.value } })
    const entries = data && Array.isArray(data.entries) ? data.entries : []
    pickerEntries.value = entries.filter(
      (e) => e.dir || pickerExts.some((x) => String(e.name).toLowerCase().endsWith(x)),
    )
  } catch (e) {
    pickerEntries.value = []
    ElMessage.warning('读取目录失败：' + (e.message || '未知错误'))
  } finally {
    pickerLoading.value = false
  }
}

function pickerUp() {
  const p = pickerDir.value
  const idx = p.lastIndexOf('/')
  loadPickerDir(idx < 0 ? '' : p.slice(0, idx))
}

function pickerSelect(entry) {
  if (entry.dir) {
    loadPickerDir(entry.path)
    return
  }
  closePicker(entry.path)
}

// 关闭弹窗并回传结果（重复调用时只生效一次）
function closePicker(result) {
  const resolve = pickerResolve
  pickerResolve = null
  pickerVisible.value = false
  if (resolve) resolve(result || '')
}

// 打开 n 词库：先二次确认（积木往返会改变代码布局与无法表达的区域），再选文件转换为积木实时编辑
async function openDic() {
  try {
    await ElMessageBox.confirm(
      '打开 n 词库会把它转换成积木来编辑。' +
        '往返转换可能改变代码布局（缩进、空行、分段），注释等无法用积木表达的内容也可能丢失；' +
        '运行时会用当前积木重新写回该 .n 文件。',
      '打开 n 词库',
      { confirmButtonText: '继续打开', cancelButtonText: '取消', type: 'warning' },
    )
  } catch (e) {
    return
  }
  const path = await openPicker({ title: '打开 n 词库', dir: '', exts: ['.n'] })
  if (path) openTab(path)
}

// 读取 .n 词库并转换为积木载入工作区（积木内容始终由当前 .n 生成）
async function loadDicIntoBlocks(path) {
  const seq = ++loadSeq
  clearTimeout(codeTimer)
  workspace.clear()
  setDicCode('')
  resetRun()
  let state = null
  let view = null
  try {
    const [blockResp, viewResp] = await Promise.all([
      apiPost({ type: 'gen_blocks_from_dic', data: { path } }),
      apiPost({ type: 'get_block_view', data: { path } }).catch(() => null),
    ])
    state = blockResp && blockResp.blocks
    view = viewResp && viewResp.view
  } catch (e) {
    if (seq === loadSeq) ElMessage.warning('读取词库文件失败：' + (e.message || '未知错误'))
    return
  }
  if (seq !== loadSeq) return
  if (state) await loadWorkspaceState(state, undefined, seq)
  if (seq !== loadSeq || !workspace) return
  layoutTopBlocksInColumns()
  if (view) applyViewState(view)
  expandAllComments()
  scheduleCodeUpdate()
}

// 把积木生成的代码写入指定 .n 路径（运行前自动调用）
async function exportToPath(path) {
  if (!path) {
    ElMessage.warning('请先「打开」，再点击「运行」')
    return false
  }
  if (!dicCode.value.trim()) {
    ElMessage.warning('还没有生成任何代码')
    return false
  }
  try {
    const saved = await apiPost({ type: 'dic_save_content', data: { path, content: dicCode.value } })
    if (saved && saved.content) setDicCode(saved.content)
    return true
  } catch (e) {
    ElMessage.error('写入词库失败：' + (e.message || '未知错误'))
    return false
  }
}

// 保存积木：立即用当前积木生成最新代码并写回当前 .n（工具栏「保存」按钮 / Ctrl+S）
async function saveDic() {
  if (saving.value) return
  if (!activeDic.value) {
    ElMessage.warning('请先「打开」，再点击「保存」')
    return
  }
  saving.value = true
  try {
    clearTimeout(codeTimer)
    await generateCode()
    if (await exportToPath(activeDic.value)) ElMessage.success('已保存词库：' + activeDic.value)
  } finally {
    saving.value = false
  }
}

// 保存代码：把「词库代码」编辑器里的代码写回当前 .n，并用它重建积木
async function saveCodeDic() {
  if (saving.value) return
  if (!activeDic.value) {
    ElMessage.warning('请先「打开」，再点击「保存」')
    return
  }
  if (!dicCode.value.trim()) {
    ElMessage.warning('没有可保存的代码')
    return
  }
  saving.value = true
  try {
    clearTimeout(codeTimer)
    if (!(await exportToPath(activeDic.value))) return
    ElMessage.success('已保存词库：' + activeDic.value)
    await applyCodeToBlocks()
  } finally {
    saving.value = false
  }
}

// 保存：按焦点决定保存哪一侧——焦点在「词库代码」则保存代码并更新积木，焦点在积木则保存积木生成的代码
function saveByFocus() {
  return codeFocused.value ? saveCodeDic() : saveDic()
}

// Ctrl / Cmd + S 保存（拦掉浏览器默认的「保存网页」），保存哪一侧取决于当前焦点
function onKeydownSave(e) {
  if ((e.ctrlKey || e.metaKey) && !e.altKey && (e.key === 's' || e.key === 'S')) {
    e.preventDefault()
    saveByFocus()
  }
}

// 复制生成的词库代码到剪贴板（代码面板的「复制代码」按钮）
async function copyDicCode() {
  if (!dicCode.value.trim()) {
    ElMessage.warning('还没有生成任何代码')
    return
  }
  try {
    await navigator.clipboard.writeText(dicCode.value)
    ElMessage.success('代码已复制到剪贴板')
  } catch (e) {
    ElMessage.error('复制失败：' + (e.message || '当前环境不支持剪贴板'))
  }
}

// 用编辑器里的代码重建积木：编辑器内容可能尚未落盘，交给后端直接解析为工作区
async function applyCodeToBlocks() {
  if (!workspace || applying.value) return
  if (!dicCode.value.trim()) {
    ElMessage.warning('没有可应用的代码')
    return
  }
  applying.value = true
  try {
    const data = await apiPost({ type: 'gen_blocks_from_code', data: { content: dicCode.value } })
    const state = data && data.blocks
    workspace.clear()
    if (state) await loadWorkspaceState(state, undefined, loadSeq)
    if (!workspace) return
    layoutTopBlocksInColumns()
    expandAllComments()
    ElMessage.success('已应用到积木')
  } catch (e) {
    ElMessage.error('应用到积木失败：' + (e.message || '未知错误'))
  } finally {
    applying.value = false
  }
}

let viewTimer = null

const LAYOUT_VERSION = 4

// 在保存与载入两侧一致，坐标才能准确对应到同一块积木。
function captureViewState() {
  if (!workspace) return null
  const blocks = workspace.getTopBlocks(false).map((b) => {
    const xy = b.getRelativeToSurfaceXY()
    return { x: Math.round(xy.x), y: Math.round(xy.y) }
  })
  return {
    layout: LAYOUT_VERSION,
    scrollX: Math.round(workspace.scrollX),
    scrollY: Math.round(workspace.scrollY),
    scale: Number(workspace.scale.toFixed(4)),
    blocks,
  }
}

// 立即保存视图状态到后端（切换词库 / 页面卸载时调用）
function saveViewState(path) {
  const target = path || activeDic.value
  if (!target) return
  const view = captureViewState()
  if (!view) return
  apiPost({ type: 'save_block_view', data: { path: target, view } }).catch((e) =>
    console.warn('保存积木视图记录失败:', e),
  )
}

// 防抖保存视图状态（积木位置 / 画布滚动 / 缩放变动后调用）
function scheduleViewSave() {
  if (!activeDic.value) return
  clearTimeout(viewTimer)
  viewTimer = setTimeout(saveViewState, 800)
}

// 并把画面移回布局原点，让整理好的多列排布直接可见。
function applyViewState(view) {
  if (!workspace || !view) return
  const sameLayout = Number(view.layout) === LAYOUT_VERSION
  const targets = sameLayout && Array.isArray(view.blocks) ? view.blocks : []
  const tops = workspace.getTopBlocks(false)
  if (targets.length === tops.length) {
    tops.forEach((b, i) => {
      const t = targets[i]
      if (!t) return
      const xy = b.getRelativeToSurfaceXY()
      const dx = Number(t.x) - xy.x
      const dy = Number(t.y) - xy.y
      if (dx || dy) b.moveBy(dx, dy)
    })
  }
  if (Number.isFinite(view.scale)) workspace.setScale(Number(view.scale))
  if (!sameLayout) {
    workspace.scroll(0, 0)
    return
  }
  if (Number.isFinite(view.scrollX) && Number.isFinite(view.scrollY)) {
    workspace.scroll(Number(view.scrollX), Number(view.scrollY))
  }
}

// 运行：先把当前积木生成的代码写回 .n 词库，再运行该词库
async function runCurrent() {
  if (running.value) return
  if (!activeDic.value) {
    ElMessage.warning('请先「打开」')
    return
  }
  running.value = true
  resetRun(true)
  if (isMobile.value) resultVisible.value = true
  try {
    if (!(await exportToPath(activeDic.value))) return
    const data = await apiPost({
      type: 'dic_debug_run',
      data: { path: activeDic.value, trigger: RUN_TRIGGER, g: {}, timeout: 0 },
    }, { timeout: 1800000 })
    runResult.value = data || {}
    runError.value = (data && data.compileError) || ''
  } catch (e) {
    console.error('词库运行失败:', e)
    runError.value = e.message || '词库运行失败'
    runResult.value = null
  } finally {
    running.value = false
    if (!showPreviewTab.value && outputTab.value === 'preview') outputTab.value = 'output'
  }
}

const showOutputFull = ref(false)
const outputTab = ref('output')

watch(outputTab, (t) => {
  if (t === 'code') nextTick(() => editor?.layout())
})

const panelProblems = computed(() => {
  const out = []
  const warnings = (runResult.value && runResult.value.warnings) || []
  for (const w of warnings) {
    if (!w) continue
    out.push({
      line: Number(w.line) || 0,
      text: String(w.text || w.message || ''),
      level: w.level === 'error' ? 'error' : 'warning',
    })
  }
  if (runError.value) out.push({ line: 0, text: runError.value, level: 'error' })
  return out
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
  },
)
const outputEmptyHint = computed(() => {
  if (!activeDic.value) return '请先「打开」，再点击「运行」'
  if (running.value) return '正在执行…'
  if (runResult.value) return '执行完成，无输出'
  return '点击「运行」查看输出结果'
})
const respContentType = computed(() => {
  const r = runResult.value
  const headers = r && Array.isArray(r.respHeaders) ? r.respHeaders : []
  const hit = headers.find((h) => String(h.key || '').toLowerCase() === 'content-type')
  return hit ? String(hit.value || '').toLowerCase() : ''
})
const isHtmlOutput = computed(() => {
  const ct = respContentType.value
  if (ct.includes('json')) return false
  if (ct.includes('html') || ct.includes('xhtml')) return true
  return !ct && !!(runResult.value && runResult.value.webDic)
})
const showPreviewTab = computed(() => !runError.value && !!runResult.value && isHtmlOutput.value)
const previewTabAvailable = computed(
  () => showPreviewTab.value || (running.value && !!lastPreviewHtml.value),
)
const previewHtml = computed(() => (showPreviewTab.value ? runResult.value.output : lastPreviewHtml.value))
watch(showPreviewTab, (v) => {
  if (v && runResult.value) lastPreviewHtml.value = runResult.value.output || ''
  if (!v && !running.value && outputTab.value === 'preview') outputTab.value = 'output'
})

// 复制运行输出到剪贴板（输出区与放大弹窗共用）
async function copyOutput() {
  const text = String((runResult.value && runResult.value.output) || '')
  if (!text) {
    ElMessage.warning('没有可复制的内容')
    return
  }
  try {
    await navigator.clipboard.writeText(text)
    ElMessage.success('已复制到剪贴板')
  } catch (e) {
    ElMessage.error('复制失败：' + (e.message || '未知错误'))
  }
}

// ================= 词库代码编辑器（参考「词库调试」的 Monaco 编辑器，可直接编辑） =================
function createCodeEditor() {
  if (editor || !editorEl.value) return
  editor = monaco.editor.create(editorEl.value, {
    value: dicCode.value,
    language: 'nebula',
    theme: isDarkMode.value ? 'nebula-dark' : 'nebula-light',
    automaticLayout: true,
    minimap: { enabled: false },
    fontSize: 13,
    lineHeight: 20,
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
  })
  editor.onDidChangeModelContent(() => {
    if (suppressCodeChange) return
    dicCode.value = editor.getValue()
  })
  editor.onDidFocusEditorText(() => {
    codeFocused.value = true
  })
  editor.onDidBlurEditorText(() => {
    codeFocused.value = false
  })
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveCodeDic())
}

const LOAD_SUBTREE_BUDGET = 30

const LOAD_FRAME_BUDGET_MS = 12

// 让出主线程，给浏览器绘制新出现的积木的机会
function yieldToBrowser() {
  return new Promise((resolve) => setTimeout(resolve, 0))
}

// 取出积木状态里挂在输入 / 下一个连接上的真实子积木（影子块随本体一起建，不计入）
function childStates(state) {
  const kids = []
  if (state.inputs) {
    for (const key in state.inputs) {
      const cs = state.inputs[key]
      if (cs && cs.block) kids.push(cs.block)
    }
  }
  if (state.next && state.next.block) kids.push(state.next.block)
  return kids
}

// 后序遍历（显式栈，避免深树递归爆栈）算出每个状态的子树积木总数
function computeSubtreeSizes(roots) {
  const size = new Map()
  const stack = []
  for (const r of roots) stack.push({ s: r, i: 0, kids: childStates(r) })
  while (stack.length) {
    const f = stack[stack.length - 1]
    if (f.i < f.kids.length) {
      const kid = f.kids[f.i++]
      stack.push({ s: kid, i: 0, kids: childStates(kid) })
    } else {
      let sum = 1
      for (const k of f.kids) sum += size.get(k) || 0
      size.set(f.s, sum)
      stack.pop()
    }
  }
  return size
}

// 尾任务用 step 定位连接：step 是头里第几个块（0 起算），kind 指明挂到它的输入还是下一个连接。
function sliceForBudget(orig, budget, sizes) {
  const rest = []
  const head = {}
  let used = 0
  let src = orig
  let dst = head
  let step = 0
  for (;;) {
    used += 1
    for (const key in src) if (key !== 'inputs' && key !== 'next') dst[key] = src[key]
    if (src.inputs) {
      const inputs = {}
      for (const name in src.inputs) {
        const cs = src.inputs[name]
        if (cs && cs.block) {
          const sz = sizes.get(cs.block) || 1
          if (used + sz <= budget) {
            inputs[name] = cs
            used += sz
          } else {
            inputs[name] = cs.shadow ? { shadow: cs.shadow } : {}
            rest.push({ orig: cs.block, step, kind: 'input', name })
          }
        } else inputs[name] = cs
      }
      dst.inputs = inputs
    }
    if (!src.next || !src.next.block) break
    if (used >= budget) {
      rest.push({ orig: src.next.block, step, kind: 'next' })
      break
    }
    const stub = {}
    dst.next = src.next.shadow ? { block: stub, shadow: src.next.shadow } : { block: stub }
    src = src.next.block
    dst = stub
    step += 1
  }
  return { head, rest }
}

const COLUMN_GAP = 320

const LOAD_COLUMN_HEIGHT = 2600

// getBoundingRectangle 不含注释气泡，故行的左边缘以积木左边缘为准，靠 COLUMN_GAP 避开气泡。
function measureTopBlock(block) {
  block.render()
  const r = block.getBoundingRectangle()
  const hw = block.getHeightWidth()
  return { b: block, left: r.left, top: r.top, h: Math.max(r.bottom - r.top, hw.height), w: Math.max(r.right - r.left, hw.width) }
}

// appendInternal 只排队渲染，几何（宽高）要等渲染后才有效，故这里先显式 render()。
function placeTopBlockInColumn(block, cursor) {
  const it = measureTopBlock(block)
  if (cursor.y > 0 && cursor.y + it.h > LOAD_COLUMN_HEIGHT) {
    cursor.x += cursor.width + COLUMN_GAP
    cursor.y = 0
    cursor.width = 0
  }
  block.moveBy(cursor.x - it.left, cursor.y - it.top, ['cleanup'])
  const gap = workspace.getRenderer().getConstants().MIN_BLOCK_HEIGHT
  cursor.y += it.h + gap
  cursor.width = Math.max(cursor.width, it.w)
  return cursor
}

// 列数按「总高 / 平均宽」开方取整，得到近似方形的整体形状；再按顺序贪心装列。
function layoutTopBlocksInColumns() {
  if (!workspace) return
  const tops = workspace.getTopBlocks(true)
  if (!tops.length) return
  const gap = workspace.getRenderer().getConstants().MIN_BLOCK_HEIGHT
  const items = tops.map(measureTopBlock)
  let totalH = 0
  let sumW = 0
  for (const it of items) {
    totalH += it.h
    sumW += it.w
  }
  const avgW = sumW / items.length
  const columns = Math.min(items.length, Math.max(1, Math.round(Math.sqrt(totalH / (avgW + COLUMN_GAP)))))
  const targetH = (totalH + gap * (items.length - 1)) / columns
  let colIndex = 0
  let colX = 0
  let colY = 0
  let colWidth = 0
  for (const it of items) {
    if (colY > 0 && colY + it.h > targetH && colIndex < columns - 1) {
      colX += colWidth + COLUMN_GAP
      colY = 0
      colWidth = 0
      colIndex += 1
    }
    it.b.moveBy(colX - it.left, colY - it.top, ['cleanup'])
    colY += it.h + gap
    colWidth = Math.max(colWidth, it.w)
  }
}

// seq 用于取消：期间用户又打开了别的词库则立即停止。
async function appendStateChunked(state, seq) {
  const appendInternal = Blockly.serialization.blocks.appendInternal
  const roots = (state.blocks && Array.isArray(state.blocks.blocks) && state.blocks.blocks) || []
  const sizes = computeSubtreeSizes(roots)
  const cursor = { x: 0, y: 0, width: 0 }
  let frameStart = performance.now()

  // 把切片出的尾任务解析成「挂到刚建好那棵子树的某个连接上」的队列项
  const pushRest = (queue, rest, block) => {
    for (const r of rest) {
      let live = block
      for (let i = 0; i < r.step && live; i++) live = live.nextConnection && live.nextConnection.targetBlock()
      if (!live) continue
      const input = r.kind === 'input' ? live.getInput(r.name) : null
      const conn = r.kind === 'next' ? live.nextConnection : input && input.connection
      if (!conn) {
        console.warn(`积木 ${live.type} 没有可用的${r.kind === 'next' ? '下一个连接' : `输入 ${r.name}`}，已忽略其子积木`)
        continue
      }
      queue.push({ orig: r.orig, conn, size: sizes.get(r.orig) || 1 })
    }
  }

  for (const root of roots) {
    if (!workspace || (seq !== undefined && seq !== loadSeq)) return false
    const queue = []
    const rootSliced = (sizes.get(root) || 1) > LOAD_SUBTREE_BUDGET ? sliceForBudget(root, LOAD_SUBTREE_BUDGET, sizes) : null
    const topBlock = appendInternal(rootSliced ? rootSliced.head : root, workspace, { recordUndo: false })
    if (rootSliced) pushRest(queue, rootSliced.rest, topBlock)
    let head = 0
    while (head < queue.length) {
      if (!workspace || (seq !== undefined && seq !== loadSeq)) return false
      const item = queue[head++]
      const sliced = item.size > LOAD_SUBTREE_BUDGET ? sliceForBudget(item.orig, LOAD_SUBTREE_BUDGET, sizes) : null
      const block = appendInternal(
        sliced ? sliced.head : item.orig,
        workspace,
        { parentConnection: item.conn, recordUndo: false },
      )
      if (sliced) pushRest(queue, sliced.rest, block)
      if (performance.now() - frameStart >= LOAD_FRAME_BUDGET_MS) {
        await yieldToBrowser()
        frameStart = performance.now()
      }
    }
    placeTopBlockInColumn(topBlock, cursor)
  }
  return true
}

const CULL_MARGIN = 600

let cullRaf = 0
let cullPaused = false

// 同一帧内的多次请求合并成一次裁剪
function scheduleCull() {
  if (cullPaused || cullRaf || !workspace) return
  cullRaf = requestAnimationFrame(() => {
    cullRaf = 0
    cullOffscreenBlocks()
  })
}

// （实测 21 个顶层块 0~0.1ms），故按顶层粒度裁剪即可。
function cullOffscreenBlocks() {
  if (!workspace) return
  const scale = workspace.scale || 1
  const m = workspace.getMetrics()
  const left = m.viewLeft / scale - CULL_MARGIN
  const top = m.viewTop / scale - CULL_MARGIN
  const right = (m.viewLeft + m.viewWidth) / scale + CULL_MARGIN
  const bottom = (m.viewTop + m.viewHeight) / scale + CULL_MARGIN
  for (const block of workspace.getTopBlocks(false)) {
    const svg = block.getSvgRoot()
    if (!svg) continue
    const r = block.getBoundingRectangle()
    const offscreen = r.right < left || r.left > right || r.bottom < top || r.top > bottom
    const visibility = offscreen ? 'hidden' : ''
    if (svg.style.visibility !== visibility) svg.style.visibility = visibility
  }
}

async function loadWorkspaceState(state, tip, seq) {
  if (!workspace) return false
  cullPaused = true
  try {
    const migrated = migrateLegacyBlockJson(state)
    const appendInternal = Blockly.serialization.blocks && Blockly.serialization.blocks.appendInternal
    const hasVariables = Array.isArray(migrated && migrated.variables) && migrated.variables.length > 0
    if (!appendInternal || hasVariables) {
      Blockly.serialization.workspaces.load(migrated, workspace)
    } else {
      Blockly.Events.disable()
      workspace.setResizesEnabled(false)
      try {
        await appendStateChunked(migrated, seq)
      } finally {
        if (workspace) workspace.setResizesEnabled(true)
        Blockly.Events.enable()
      }
    }
    if (tip) ElMessage.success(tip)
    return true
  } catch (e) {
    console.warn('积木工作区载入失败:', e)
    ElMessage.error('积木工作区载入失败：' + (e.message || '未知错误'))
    return false
  } finally {
    cullPaused = false
    scheduleCull()
  }
}

// 需在载入完成后主动调用 setBubbleVisible 才会真正生成气泡。
function expandAllComments() {
  if (!workspace) return
  const type = Blockly.icons && Blockly.icons.CommentIcon && Blockly.icons.CommentIcon.TYPE
  if (!type) return
  for (const block of workspace.getAllBlocks(false)) {
    const icon = block.getIcon(type)
    if (icon && !icon.bubbleIsVisible()) icon.setBubbleVisible(true)
  }
}

// 从而盖住上方叠放的积木。
function installCommentBubbleLeftPlacement() {
  const CommentIcon = Blockly.icons && Blockly.icons.CommentIcon
  if (!CommentIcon || CommentIcon.prototype.nebulaLeftPlaced) return
  const createBubble = CommentIcon.prototype.createBubble
  CommentIcon.prototype.createBubble = function () {
    createBubble.call(this)
    pinCommentBubbleToLeft(this.getBubble())
  }
  CommentIcon.prototype.nebulaLeftPlaced = true
}

// 纵向与锚点对齐（气泡顶边不低于锚点，即不会伸到积木上方）。
function pinCommentBubbleToLeft(bubble) {
  if (!bubble || bubble.nebulaLeftPlaced) return
  bubble.nebulaLeftPlaced = true
  const placeLeft = (b) => {
    const size = b.getSize()
    b.setPositionRelativeToAnchor(-size.width - 30, 0)
  }
  const positionByRect = bubble.positionByRect
  bubble.positionByRect = function (rect) {
    positionByRect.call(this, rect)
    placeLeft(this)
  }
  const setSize = bubble.setSize
  bubble.setSize = function (size, relayout) {
    setSize.call(this, size, relayout)
    placeLeft(this)
  }
  placeLeft(bubble)
}

// 适应窗口：缩放至全部积木可见
function zoomToFit() {
  workspace?.zoomToFit()
}

// 读取后端实时函数清单（含参数规则），注册内置函数积木并生成工具箱
async function loadFuncs() {
  try {
    const data = await apiPost({ type: 'get_dic_funcs' })
    const funcs = data && Array.isArray(data.cmds) ? data.cmds : []
    return funcs
  } catch (e) {
    console.warn('读取词库函数列表失败:', e)
    ElMessage.warning('读取内置函数列表失败，本次仅提供基础积木')
    return []
  }
}

const DEFAULT_DIC = 'private/debug.n'

// 无记录时默认打开配置里的默认词库（与「词库调试」默认词库一致）
async function initTabs() {
  let cfg = {}
  try {
    cfg = (await apiPost({ type: 'get_block_config' })) || {}
  } catch (e) {
    console.warn('读取积木编程打开记录失败:', e)
  }
  const tabs = (Array.isArray(cfg.tabs) ? cfg.tabs : []).map(String).filter(Boolean)
  if (!tabs.length) {
    const path = String(cfg.dic || '') || String(cfg.defaultDic || '') || DEFAULT_DIC
    openTabs.value = [path]
    activeDic.value = path
    persistTabs()
    loadDicIntoBlocks(path)
    return
  }
  openTabs.value = tabs
  const active = tabs.includes(cfg.dic) ? String(cfg.dic) : tabs[0]
  activeDic.value = active
  loadDicIntoBlocks(active)
}

// 可跳过整体工作区序列化与后端往返，避免积木较多时每次挪动位置都重新生成代码
function isPositionOnlyMove(event) {
  return (
    event.type === Blockly.Events.BLOCK_MOVE &&
    event.oldParentId === event.newParentId &&
    event.oldInputName === event.newInputName
  )
}

const WORKSPACE_START_SCALE = 0.85

// 面板宽度又会随所选分类的内容变化，所以只能在每次渲染后按实际几何重设矩形的 x / 宽度。
function applyFlyoutDividers() {
  const root = blocklyEl.value
  if (!root) return
  const flyoutEl = root.querySelector('.blocklyToolboxFlyout')
  if (!flyoutEl) return
  const dividers = flyoutEl.querySelectorAll('.blocklyFlyoutLabel.nebula-flyout-divider')
  if (!dividers.length) return
  const bg = flyoutEl.querySelector('.blocklyFlyoutBackground')
  const bgToScreen = bg && bg.getScreenCTM()
  if (!bgToScreen) return
  const bgBox = bg.getBBox()
  if (!bgBox.width) return
  const midY = bgBox.y + bgBox.height / 2
  const PAD = 12
  const THICKNESS = 2
  for (const group of dividers) {
    const rect = group.querySelector('.blocklyFlyoutLabelBackground')
    if (!rect) continue
    const rectToScreen = rect.getScreenCTM()
    if (!rectToScreen) continue
    const inv = rectToScreen.inverse()
    const left = new DOMPoint(bgBox.x, midY).matrixTransform(bgToScreen).matrixTransform(inv).x
    const right = new DOMPoint(bgBox.x + bgBox.width, midY).matrixTransform(bgToScreen).matrixTransform(inv).x
    const lineLeft = left + PAD
    const lineWidth = Math.max(THICKNESS, right - left - PAD * 2)
    const height = parseFloat(rect.getAttribute('height')) || THICKNESS
    rect.setAttribute('x', String(lineLeft))
    rect.setAttribute('width', String(lineWidth))
    rect.setAttribute('y', String(height / 2 - THICKNESS / 2))
    rect.setAttribute('height', String(THICKNESS))
    rect.setAttribute('rx', '1')
    const text = group.querySelector('.blocklyFlyoutLabelText')
    if (text) text.setAttribute('x', String(lineLeft + lineWidth / 2))
  }
}

function createWorkspace(funcs) {
  workspace = Blockly.inject(blocklyEl.value, {
    toolbox: buildToolbox(funcs),
    theme: isDarkMode.value ? DARK_THEME : LIGHT_THEME,
    renderer: registerNebulaRenderer(),
    trashcan: true,
    sounds: false,
    media: `${import.meta.env.BASE_URL}assets/blockly-media/`,
    zoom: { controls: true, wheel: true, startScale: WORKSPACE_START_SCALE, minScale: 0.3, maxScale: 2 },
    grid: { spacing: 24, length: 3, colour: isDarkMode.value ? '#3a3a3a' : '#efe3c8', snap: false },
    move: { scrollbars: true, drag: true, wheel: true },
  })

  const flyout = workspace.getFlyout()
  if (flyout) {
    flyout.getFlyoutScale = () => WORKSPACE_START_SCALE
    const origShow = flyout.show.bind(flyout)
    flyout.show = (def) => {
      origShow(def)
      requestAnimationFrame(() => applyFlyoutDividers())
    }
  }

  installCommentBubbleLeftPlacement()

  workspace.addChangeListener((event) => {
    if (event.isUiEvent) {
      if (event.type === Blockly.Events.VIEWPORT_CHANGE) {
        scheduleViewSave()
        scheduleCull()
      }
      return
    }
    if (!isPositionOnlyMove(event)) scheduleCodeUpdate()
    scheduleViewSave()
    scheduleCull()
  })

  initTabs()
}

onMounted(async () => {
  resultVisible.value = !isMobile.value
  const funcs = await loadFuncs()
  setupNebulaBlocks(funcs)
  window.addEventListener('keydown', onKeydownSave)
  await nextTick()
  createWorkspace(funcs)
  createCodeEditor()
  if (window.ResizeObserver && blocklyEl.value) {
    resizeObserver = new ResizeObserver(() => {
      if (workspace) Blockly.svgResize(workspace)
      scheduleCull()
    })
    resizeObserver.observe(blocklyEl.value)
  }
})

onBeforeUnmount(() => {
  clearTimeout(codeTimer)
  clearTimeout(viewTimer)
  saveViewState()
  window.removeEventListener('keydown', onKeydownSave)
  resizeObserver?.disconnect()
  resizeObserver = null
  editor?.dispose()
  editor = null
  cancelAnimationFrame(cullRaf)
  cullRaf = 0
  workspace?.dispose()
  workspace = null
})

watch(isDarkMode, (dark) => {
  workspace?.setTheme(dark ? DARK_THEME : LIGHT_THEME)
  editor?.updateOptions({ theme: dark ? 'nebula-dark' : 'nebula-light' })
})

watch(resultVisible, () => {
  nextTick(() => {
    if (workspace) Blockly.svgResize(workspace)
    scheduleCull()
    editor?.layout()
  })
})
</script>

<template>
  <div class="page blockly-page" :class="{ 'is-dark': isDarkMode }">
    <div v-if="isMobile" class="blockly-actions">
      <ElButton
        size="small"
        :type="resultVisible ? 'primary' : 'default'"
        @click="resultVisible = !resultVisible"
      >
        结果
      </ElButton>
    </div>

    <div class="blockly-tabs">
      <div
        v-for="path in openTabs"
        :key="path"
        class="blockly-tab"
        :class="{
          active: path === activeDic,
          'tab-drop-before': tabDropTarget === path && !tabDropAfter,
          'tab-drop-after': tabDropTarget === path && tabDropAfter,
        }"
        :title="path"
        draggable="true"
        @click="switchTab(path)"
        @dragstart="onTabDragStart(path, $event)"
        @dragover="onTabDragOver(path, $event)"
        @drop="onTabDrop(path, $event)"
        @dragend="resetTabDrag"
      >
        <span class="blockly-tab-name">{{ tabName(path) }}</span>
        <ElIcon class="blockly-tab-close" @click.stop="closeTab(path)">
          <Close />
        </ElIcon>
      </div>
      <div class="blockly-tab-add" title="打开 n 词库文件（.n），用积木实时编辑" @click="openDic">
        <ElIcon><Plus /></ElIcon>
        <span>打开</span>
      </div>
    </div>

    <div class="blockly-body" :class="{ 'is-mobile': isMobile }">
      <div class="blockly-workspace-wrap">
        <div ref="blocklyEl" class="blockly-workspace"></div>
      </div>

      <div v-show="!isMobile || resultVisible" class="blockly-code">
        <div class="blockly-code-head">
          <div class="blockly-code-actions">
            <ElButton
              size="small"
              :icon="CopyDocument"
              :disabled="!dicCode.trim()"
              @click="copyDicCode"
            >
              复制代码
            </ElButton>
            <ElButton
              size="small"
              :icon="Document"
              :loading="saving"
              :disabled="!activeDic || !dicCode.trim()"
              title="保存到当前 n 词库（Ctrl+S：焦点在词库代码则保存代码并更新积木，焦点在积木则保存积木）"
              @click="saveByFocus"
            >
              保存
            </ElButton>
            <ElButton size="small" type="primary" :icon="VideoPlay" :loading="running" @click="runCurrent">
              运行
            </ElButton>
          </div>
        </div>

        <div class="output-zone">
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
              v-if="previewTabAvailable"
              class="output-tab"
              :class="{ active: outputTab === 'preview' }"
              @click="outputTab = 'preview'"
            >预览</div>
            <div
              class="output-tab"
              :class="{ active: outputTab === 'code' }"
              @click="outputTab = 'code'"
            >词库代码</div>
            <div class="output-tab-actions">
              <template v-if="runResult || runError">
                <ElButton
                  size="small"
                  type="primary"
                  plain
                  :icon="FullScreen"
                  @click="showOutputFull = true"
                >
                  放大
                </ElButton>
                <ElButton v-if="!runError" size="small" type="primary" plain @click="copyOutput">
                  复制
                </ElButton>
              </template>
            </div>
          </div>
          <div v-show="outputTab === 'code'" class="output-code-wrap">
            <div ref="editorEl" class="blockly-editor"></div>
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
          <div v-else-if="outputTab === 'output'" class="output-pane">
            <div v-if="runError" class="error-box">{{ runError }}</div>
            <pre v-else-if="runResult && runResult.output" class="webdic-source">{{ runResult.output }}</pre>
            <div v-else class="output-placeholder">
              <ElEmpty :description="outputEmptyHint" :image-size="60" />
            </div>
          </div>
          <div v-else-if="outputTab === 'preview'" class="output-preview">
            <iframe
              class="webdic-frame"
              :srcdoc="previewHtml"
              sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-modals"
            />
          </div>
        </div>
      </div>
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
        <div v-else-if="runResult && outputTab === 'preview'" class="output-preview output-preview-full">
          <iframe
            class="webdic-frame"
            :srcdoc="runResult.output"
            sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-modals"
          />
        </div>
        <pre v-else-if="runResult && runResult.output" class="webdic-source">{{ runResult.output }}</pre>
        <div v-else class="output-placeholder">
          <ElEmpty description="暂无输出结果" :image-size="60" />
        </div>
      </div>
      <template #footer>
        <ElButton @click="copyOutput">复制文本</ElButton>
        <ElButton type="primary" @click="showOutputFull = false">关闭</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="pickerVisible"
      :title="pickerTitle"
      :width="isMobile ? '92%' : '480px'"
      append-to-body
      @close="closePicker('')"
    >
      <div class="blockly-picker">
        <div class="blockly-picker-bar">
          <ElButton size="small" :icon="Back" :disabled="!pickerDir" @click="pickerUp">上级</ElButton>
          <span class="blockly-picker-dir" :title="pickerDir || '（应用目录）'">{{ pickerDir || '（应用目录）' }}</span>
        </div>
        <div v-loading="pickerLoading" class="blockly-picker-list">
          <div v-if="!pickerLoading && !pickerEntries.length" class="blockly-picker-empty">
            该目录下没有可选择的文件
          </div>
          <div
            v-for="entry in pickerEntries"
            :key="entry.path"
            class="blockly-picker-item"
            :class="{ dir: entry.dir }"
            :title="entry.path"
            @click="pickerSelect(entry)"
          >
            <ElIcon class="blockly-picker-icon">
              <FolderOpened v-if="entry.dir" />
              <Document v-else />
            </ElIcon>
            <span class="blockly-picker-name">{{ entry.name }}</span>
            <ElIcon v-if="entry.dir" class="blockly-picker-arrow"><ArrowDown /></ElIcon>
          </div>
        </div>
      </div>
    </ElDialog>
  </div>
</template>

<style scoped>
.blockly-page {
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  --nb-primary: #ffb445;
  --nb-bg: #fffbf2;
  --nb-surface: #ffffff;
  --nb-surface-soft: #fffdf7;
  --nb-border: #f0e4cd;
  --nb-text: #383838;
  --nb-text-sub: #8a7c68;
  --nb-success: #1bc514;
  --nb-danger: #f14952;
  --nb-radius: 14px;
  --nb-shadow: 0 6px 24px rgba(196, 150, 60, 0.12);

  --el-color-primary: #fc8c04;
  --el-color-primary-light-3: #fdaf4f;
  --el-color-primary-light-5: #fec682;
  --el-color-primary-light-7: #feddb4;
  --el-color-primary-light-8: #fee8cd;
  --el-color-primary-light-9: #fff4e6;
  --el-color-primary-dark-2: #ca7003;
  --el-border-radius-base: 10px;
  color: var(--nb-text);
}

.blockly-page.is-dark {
  --nb-bg: #1e1e1e;
  --nb-surface: #252526;
  --nb-surface-soft: #2a2a2b;
  --nb-border: #3a3a3a;
  --nb-text: #e5e7eb;
  --nb-text-sub: #9ca3af;
  --nb-shadow: 0 6px 24px rgba(0, 0, 0, 0.45);
  --el-color-primary-light-3: rgba(252, 140, 4, 0.7);
  --el-color-primary-light-5: rgba(252, 140, 4, 0.45);
  --el-color-primary-light-7: rgba(252, 140, 4, 0.3);
  --el-color-primary-light-8: rgba(252, 140, 4, 0.2);
  --el-color-primary-light-9: rgba(252, 140, 4, 0.12);
}

.blockly-page :deep(.blocklyComment .blocklyTextarea),
.blockly-page :deep(.blocklyTextInputBubble .blocklyTextarea) {
  color: #575e75;
}

.blockly-page.is-dark :deep(.injectionDiv) {
  --commentFillColour: #2f2f31;
  --commentBorderColour: #4a4a4d;
}

.blockly-page.is-dark :deep(.blocklyComment .blocklyTextarea),
.blockly-page.is-dark :deep(.blocklyTextInputBubble .blocklyTextarea) {
  color: var(--nb-text);
}

.blockly-page :deep(.blocklyFlyout.blocklyToolboxFlyout .blocklyFlyoutBackground) {
  fill: #fff5e0;
}

.blockly-page.is-dark :deep(.blocklyFlyout.blocklyToolboxFlyout .blocklyFlyoutBackground) {
  fill: #2d2d2d;
}

.blockly-page :deep(.blocklyFlyoutLabel.nebula-flyout-divider) .blocklyFlyoutLabelBackground {
  opacity: 1;
  fill: #5b4a2f;
  fill-opacity: 0.32;
  stroke: none;
}

.blockly-page :deep(.blocklyFlyoutLabel.nebula-flyout-divider) .blocklyFlyoutLabelText {
  fill: #5b4a2f;
  paint-order: stroke;
  stroke: #fff5e0;
  stroke-width: 6;
  stroke-linejoin: round;
}

.blockly-page.is-dark :deep(.blocklyFlyoutLabel.nebula-flyout-divider) .blocklyFlyoutLabelBackground {
  fill: #e5e7eb;
}

.blockly-page.is-dark :deep(.blocklyFlyoutLabel.nebula-flyout-divider) .blocklyFlyoutLabelText {
  fill: #e5e7eb;
  stroke: #2d2d2d;
}

.blockly-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  margin-bottom: 10px;
}

.blockly-tabs {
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

.blockly-tab {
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

.blockly-tab:hover {
  background: var(--el-fill-color-light);
  color: var(--el-text-color-primary);
}

.blockly-tab.active {
  background: var(--el-fill-color-light);
  border-bottom-color: var(--el-color-primary);
  color: var(--el-color-primary);
  font-weight: 600;
}

.blockly-tab.tab-drop-before {
  box-shadow: inset 2px 0 0 var(--el-color-primary);
}
.blockly-tab.tab-drop-after {
  box-shadow: inset -2px 0 0 var(--el-color-primary);
}

.blockly-tab-name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.blockly-tab-close {
  flex-shrink: 0;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  border-radius: 4px;
}

.blockly-tab-close:hover {
  color: var(--el-color-danger);
  background: var(--el-fill-color-darker);
}

.blockly-tab-add {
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

.blockly-tab-add:hover {
  color: var(--el-color-primary);
  border-color: var(--el-color-primary-light-5);
  background: var(--el-fill-color-light);
}

.blockly-body {
  display: flex;
  gap: 12px;
  flex: 1 1 auto;
  min-height: 420px;
}

.blockly-workspace-wrap {
  position: relative;
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  border: 1px solid var(--nb-border);
  border-radius: var(--nb-radius);
  overflow: hidden;
  background: var(--nb-surface);
  box-shadow: var(--nb-shadow);
}

.blockly-workspace {
  flex: 1 1 auto;
  min-width: 0;
}

.blockly-code {
  flex: 0 0 38%;
  min-width: 280px;
  display: flex;
  flex-direction: column;
  border: 1px solid var(--nb-border);
  border-radius: var(--nb-radius);
  overflow: hidden;
  background: var(--nb-surface);
  box-shadow: var(--nb-shadow);
}

.blockly-body:not(.is-mobile) {
  gap: 0;
}

.blockly-body:not(.is-mobile) .blockly-workspace-wrap {
  border-top-right-radius: 0;
  border-bottom-right-radius: 0;
}

.blockly-body:not(.is-mobile) .blockly-code {
  border-top-left-radius: 0;
  border-bottom-left-radius: 0;
  border-left: none;
}

.blockly-code-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 8px 12px;
  border-bottom: 1px solid var(--nb-border);
  background: var(--nb-surface-soft);
  flex-wrap: wrap;
}

.blockly-editor {
  box-sizing: border-box;
  flex: 1 1 0;
  min-height: 0;
  margin: 10px 10px 6px;
  border: 1px solid var(--nb-border);
  border-radius: 10px;
  overflow: hidden;
  background: var(--nb-surface);
}

.blockly-code-actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
  margin-left: auto;
}

.error-box {
  margin: 8px 12px;
  padding: 12px 14px;
  border: 1px solid var(--el-color-danger-light-5);
  border-radius: 8px;
  background: var(--el-color-danger-light-9);
  color: var(--el-color-danger);
  font-size: 13px;
  white-space: pre-wrap;
  word-break: break-all;
}

.output-zone {
  position: relative;
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.output-tabs {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 6px 8px;
  background: var(--nb-surface-soft);
  border-bottom: 1px solid var(--nb-border);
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

.output-code-wrap {
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
}

.output-problems {
  flex: 1 1 auto;
  min-height: 0;
  overflow: auto;
  padding: 8px 12px 12px;
}

.output-pane {
  flex: 1 1 auto;
  min-height: 0;
  overflow: auto;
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

.output-preview {
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  box-sizing: border-box;
}

.output-preview .webdic-frame {
  min-height: 100%;
}

.webdic-frame {
  flex: 1 1 auto;
  width: 100%;
  min-height: 320px;
  border: 0;
  background: #fff;
}

.output-preview-full .webdic-frame {
  min-height: 70vh;
}

.output-placeholder {
  display: flex;
  align-items: center;
  justify-content: center;
  min-height: 100%;
  box-sizing: border-box;
}

.output-full-body {
  min-height: 120px;
}

.blockly-picker-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  padding-bottom: 8px;
  margin-bottom: 8px;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.blockly-picker-dir {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.blockly-picker-list {
  height: 320px;
  overflow: auto;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
}

.blockly-picker-item {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 12px;
  font-size: 13px;
  color: var(--el-text-color-regular);
  cursor: pointer;
  transition: background-color 0.15s, color 0.15s;
}

.blockly-picker-item:hover {
  background: rgba(252, 140, 4, 0.09);
  color: #fc8c04;
}

.blockly-picker-item.dir {
  font-weight: 600;
}

.blockly-picker-icon {
  flex-shrink: 0;
  font-size: 15px;
  color: var(--el-text-color-secondary);
}

.blockly-picker-item.dir .blockly-picker-icon {
  color: #fc8c04;
}

.blockly-picker-name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.blockly-picker-arrow {
  flex-shrink: 0;
  transform: rotate(-90deg);
  color: var(--el-text-color-placeholder);
}

.blockly-picker-empty {
  padding: 24px 0;
  text-align: center;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

.blockly-body.is-mobile {
  flex-direction: column;
  flex: none;
  height: auto;
  min-height: 0;
}

.blockly-body.is-mobile .blockly-workspace-wrap {
  height: calc(100vh - 250px);
  height: calc(100dvh - 250px);
  min-height: 360px;
}

.blockly-body.is-mobile .blockly-code {
  flex: 0 0 auto;
  min-width: 0;
}

.blockly-body.is-mobile .output-zone {
  height: 40vh;
}

@media (max-width: 768px) {
  .blockly-actions :deep(.el-button) {
    margin-left: 0;
  }
}
</style>
