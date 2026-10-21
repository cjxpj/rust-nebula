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

// 积木与提示语中文化
Blockly.setLocale(zhHans)

/* ================= 主题 ================= */
const isDarkMode = inject('isDarkMode')

// 亮 / 暗两套积木主题（跟随面板深浅色）
const LIGHT_THEME = Blockly.Theme.defineTheme('nebulaBlockLight', {
  base: Blockly.Themes.Classic,
  componentStyles: {
    // 编程猫风格：暖白工作区 + 暖黄工具箱，护眼柔和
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

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()
const resultVisible = ref(true)

/* ================= DOM 与实例 ================= */
const blocklyEl = ref(null)
let workspace = null
let resizeObserver = null

const editorEl = ref(null) // 词库代码编辑器容器
let editor = null // Monaco 编辑器实例
let suppressCodeChange = false // 回填代码到编辑器时抑制变更回调，避免与 dicCode 互相触发

const dicCode = ref('') // 积木生成的 .n 代码（写回词库 / 运行使用，编辑器可直接编辑）
let codeTimer = null
let codeUpdateSeq = 0 // 代码生成请求序号：丢弃乱序返回的旧结果，避免旧请求覆盖新代码
let loadSeq = 0 // 打开词库请求序号：快速切换标签时丢弃旧文件的解析结果

/* ================= 积木词库标签页（每个标签一个 .n 词库，本页独立记录、不与其他开发工具页共用） ================= */
const openTabs = ref([]) // 打开的 n 词库路径列表（.n）
const activeDic = ref('') // 当前激活的 n 词库路径：积木内容由它生成，运行 / 写回也以它为目标
const running = ref(false)
const saving = ref(false) // 保存词库中（防重复点击 / Ctrl+S 连按）
const applying = ref(false) // 应用代码到积木中（防重复点击）
const codeFocused = ref(false) // 焦点是否在「词库代码」编辑器里（决定 Ctrl+S 保存哪一侧）
const RUN_TRIGGER = 'main' // 运行触发词固定为 main（执行 [f]main）
const runResult = ref(null)
const runError = ref('')
// 上一次可预览输出对应的网页正文：运行期间用它保持「预览」内容不被清空，
// 待运行结束、新结果是否可预览判定完成后，再决定更新预览还是退回「输出」
const lastPreviewHtml = ref('')

// 文件选择弹窗（打开 n 词库）的状态
const pickerVisible = ref(false)
const pickerTitle = ref('')
const pickerDir = ref('')
const pickerLoading = ref(false)
const pickerEntries = ref([])
let pickerExts = []
let pickerResolve = null

/* ================= 代码生成 ================= */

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
  // 前端只负责序列化积木工作区，交给后端统一转 .n；积木 ↔ IR 的映射与格式由后端保证
  const state = Blockly.serialization.workspaces.save(workspace) || { languageVersion: 0, blocks: [] }
  const seq = ++codeUpdateSeq
  try {
    const data = await apiPost({ type: 'gen_dic_from_blocks', data: state })
    if (seq !== codeUpdateSeq) return // 期间已有更新的请求，丢弃本次旧结果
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

/* ================= 积木词库标签页管理 ================= */

function resetRun(keepPreview = false) {
  runResult.value = null
  runError.value = ''
  // 运行开始时保留上一次的预览内容（keepPreview），让「运行」不会立刻把预览藏掉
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
  // 切换前先记录当前词库的视图状态（切换后无法再采集）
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
    openTab(openTabs.value[Math.max(0, idx - 1)]) // 内部会切换激活项并持久化
  } else {
    activeDic.value = ''
    workspace.clear()
    setDicCode('')
    resetRun()
    persistTabs()
  }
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

/* ================= 文件选择弹窗（打开 n 词库） ================= */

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

/* ================= 打开 n 词库 ================= */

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
    return // 用户取消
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
    // 后端直接返回 Blockly 工作区载入状态，前端不做任何转换；
    // 同时取回该词库上次记录的视图状态（可能不存在）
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
    // 保存自动格式化：后端可能已重排缩进，同步内部代码，保证后续运行内容一致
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

/* ================= 应用到积木（编辑器代码 → 积木） ================= */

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

/* ================= 积木视图记录（画布查看位置 + 缩放 + 积木排列坐标） ================= */
// 每个 .n 词库单独记录视图状态，存于后端全局数据库；打开时还原，变动 / 切换时自动保存
let viewTimer = null // 防抖：频繁的拖动 / 缩放只在停下后写一次

// 布局版本：多列列表布局（v3）。记录里的坐标一旦与当前布局算法不一致就作废，
// 只还原缩放、不还原坐标与滚动，让词库重新按多列排布（用户手动调整后重新写入的记录会带上该版本，
// 之后正常还原坐标）。
// v2 是早期的单列整理记录，v3 之前的一批记录还带着排布错误时的坐标，一并作废。
// v4 修正坐标的对应方式：旧记录按「位置顺序」保存，与载入后重新排布的顺序不一致，
// 每次打开都会错位（视图记录看起来总是被重置），故一并作废，改按「积木生成顺序」对应。
const LAYOUT_VERSION = 4

// 采集当前视图状态：画布滚动位置、缩放比例、顶层积木坐标（按积木生成顺序）。
// 必须用「生成顺序」而非「位置顺序」：位置顺序会随拖动改变，而生成顺序（顶层块的建立先后）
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

// 还原视图状态：按积木生成顺序恢复顶层积木坐标，再设置缩放与滚动位置。
// 记录里的布局版本与当前不一致（老记录）时，坐标与滚动都已失效：只还原缩放，
// 并把画面移回布局原点，让整理好的多列排布直接可见。
function applyViewState(view) {
  if (!workspace || !view) return
  const sameLayout = Number(view.layout) === LAYOUT_VERSION
  const targets = sameLayout && Array.isArray(view.blocks) ? view.blocks : []
  // 与采集侧一致，用「生成顺序」取顶层积木，保证按下标对应到同一块积木
  const tops = workspace.getTopBlocks(false)
  // 积木数量不一致说明代码已变化，坐标不再对应，只还原缩放与滚动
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

/* ================= 运行 ================= */

// 运行：先把当前积木生成的代码写回 .n 词库，再运行该词库
async function runCurrent() {
  if (running.value) return
  if (!activeDic.value) {
    ElMessage.warning('请先「打开」')
    return
  }
  running.value = true
  // 保留上一次的预览内容：运行期间不把「预览」页签内容清空，等运行结束判定后再切换
  resetRun(true)
  if (isMobile.value) resultVisible.value = true
  try {
    // 运行前自动导出，保证执行的是当前积木的最新代码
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
    // 运行结束后再按新结果决定是否退出「预览」：新结果不可预览时退回「输出」
    if (!showPreviewTab.value && outputTab.value === 'preview') outputTab.value = 'output'
  }
}

/* ================= 运行输出区（参考「词库调试」：页签 + 复制 / 放大） ================= */
const showOutputFull = ref(false) // 放大查看输出弹窗
const outputTab = ref('output') // output = 输出，problems = 问题，code = 词库代码

// 切到「词库代码」页签时让 Monaco 重新测量尺寸（容器此前处于隐藏状态）
watch(outputTab, (t) => {
  if (t === 'code') nextTick(() => editor?.layout())
})

// 「问题」页签：聚合运行警告与运行报错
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
// 有诊断自动切到「问题」页签；诊断清空时若停在问题页签则退回「输出」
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
// 输出区空态提示
const outputEmptyHint = computed(() => {
  if (!activeDic.value) return '请先「打开」，再点击「运行」'
  if (running.value) return '正在执行…'
  if (runResult.value) return '执行完成，无输出'
  return '点击「运行」查看输出结果'
})
// 输出类型判定：与「词库调试」一致，按响应头 Content-Type 决定是否提供 HTML 预览。
// 运行结果里的响应头由后端收集（本地调试没有真实响应对象），与词库调试同一套字段。
const respContentType = computed(() => {
  const r = runResult.value
  const headers = r && Array.isArray(r.respHeaders) ? r.respHeaders : []
  const hit = headers.find((h) => String(h.key || '').toLowerCase() === 'content-type')
  return hit ? String(hit.value || '').toLowerCase() : ''
})
// 输出是否为可渲染的网页：声明 HTML 类型即为网页；声明 JSON 的输出按源码展示，不提供预览。
const isHtmlOutput = computed(() => {
  const ct = respContentType.value
  if (ct.includes('json')) return false
  if (ct.includes('html') || ct.includes('xhtml')) return true
  return !ct && !!(runResult.value && runResult.value.webDic)
})
// 「预览」页签的可用性：本次输出是可渲染网页时才提供
const showPreviewTab = computed(() => !runError.value && !!runResult.value && isHtmlOutput.value)
// 「预览」页签当前是否显示：本次输出可预览，或运行期间仍保留着上一次的预览内容
const previewTabAvailable = computed(
  () => showPreviewTab.value || (running.value && !!lastPreviewHtml.value),
)
// 预览内容：本次输出可预览时用最新输出；运行期间沿用上一次的预览，避免点「运行」后预览立刻消失
const previewHtml = computed(() => (showPreviewTab.value ? runResult.value.output : lastPreviewHtml.value))
// 输出变成不可预览（换了词库 / 运行了 JSON 结果）时，从「预览」退回「输出」，避免停在空白页签；
// 运行期间先保留「预览」，等运行结束、新结果是否可预览判定完成后再决定是否退回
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

/* ================= 词库代码编辑器（参考「词库调试」的 Monaco 编辑器，可直接编辑） ================= */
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
  // 编辑器里手改代码后同步回 dicCode：保存 / 运行以编辑器内容为准
  editor.onDidChangeModelContent(() => {
    if (suppressCodeChange) return
    dicCode.value = editor.getValue()
  })
  // 记录焦点：Ctrl+S 时据此判断保存「词库代码」还是「积木」
  editor.onDidFocusEditorText(() => {
    codeFocused.value = true
  })
  editor.onDidBlurEditorText(() => {
    codeFocused.value = false
  })
  // Ctrl / Cmd + S：焦点在编辑器里，保存代码并更新积木
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveCodeDic())
}

/* ================= 大型词库分帧载入 ================= */
// Blockly 的 workspaces.load 会一次性同步构建整棵积木树：leveling.n 这种 2800+ 块的词库
// 实测会冻结主线程约 3s。这里改为分帧载入：把整棵树按「块数预算」切成若干段，
// 每段交给 appendInternal 原生递归构建（与原生同价，避免逐块挂接的高开销），
// 累计工作超过一个时间片就让出主线程一帧。leveling.n 实测最坏帧间隔
// 从 ~3000ms 降到 115~240ms（整棵载入总耗时约 3.5~5s，比原生的 ~2.8s 略慢）。

// 每片最多一次交给 appendInternal 原生构建的积木数；越小单次冻结越短，但让出次数越多总耗时越长。
// 实测 50/30 处于同一水平，20 及以下时切片开销反超（总耗时和最坏帧间隔都变差），故取 30。
const LOAD_SUBTREE_BUDGET = 30

// 每个时间片的工作时长：超过就让出主线程一帧（约 60fps 的节奏）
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

// 把一棵超预算的子树切成「一次原生构建的头」+「若干尾任务」。
// 头状态里的积木总数不超过 budget：先纳入本体，再沿 next 链逐块纳入；
// 每块的输入子树能装下就一起原生构建，装不下就摘出来（连同它在链上的位置）。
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

/* ================= 顶层积木多列排布 ================= */
// 顶层积木按「多列列表」排列：算出所有顶层块的总高度，均分成近似方形的若干列，
// 列内纵向堆叠、列间横向排列——块多时自动加列，块少时保持一列。
// 列间距是积木左边缘之外额外留出的空白，用来避开左邻列的注释气泡（气泡固定在积木左侧）。
const COLUMN_GAP = 320

// 载入过程中顶层积木的列高上限（工作区单位）：一列装到这么高就另起一列，
// 免得载入还没结束时先排成一条看不到头的长龙。
const LOAD_COLUMN_HEIGHT = 2600

// 量出一块顶层积木「含整棵子树」的高宽（工作区单位）。
// getBoundingRectangle 不含注释气泡，故行的左边缘以积木左边缘为准，靠 COLUMN_GAP 避开气泡。
function measureTopBlock(block) {
  block.render()
  const r = block.getBoundingRectangle()
  const hw = block.getHeightWidth()
  return { b: block, left: r.left, top: r.top, h: Math.max(r.bottom - r.top, hw.height), w: Math.max(r.right - r.left, hw.width) }
}

// 把一个已建好的顶层积木摆到「多列列表」的下一个位置：列内纵向接在上一块下方，
// 超过列高上限则另起一列。cursor 是列游标 {x, y, width}，就地更新并返回。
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

// 把已载入的全部顶层积木整理成多列列表（替代 Blockly 的 cleanUp() 单列整理）。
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
  // 每列实际占宽 = 列内最宽积木 + 列间距，估算列数时要把间距算进去，否则列数偏多
  const columns = Math.min(items.length, Math.max(1, Math.round(Math.sqrt(totalH / (avgW + COLUMN_GAP)))))
  // 目标列高：把块与块之间的空隙也算进总高，再均摊到各列
  const targetH = (totalH + gap * (items.length - 1)) / columns
  let colIndex = 0
  let colX = 0
  let colY = 0
  let colWidth = 0
  for (const it of items) {
    // 当前列已装了积木、再放这块会明显超出目标列高，且还有列可开，则另起一列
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

// 分帧载入：逐个顶层积木处理——把一棵子树整个建完并摆好，再建下一棵。
// 队列里每一项是「一棵子树 + 要挂到哪个连接上」：能装进预算就整棵交给
// appendInternal 原生递归构建（与原生同价）；装不下就切出预算内的「头」原生构建，
// 尾任务挂到刚建好的积木上继续排队。
// 这样载入过程中积木就一块块排进多列列表，而不是全部叠在原点糊成一团。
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
      // 沿 next 链走到头里第 step 个块，再取它的输入 / 下一个连接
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
    // 期间用户又打开了别的词库（seq 变化）或组件已卸载（workspace 置空）则停止
    if (!workspace || (seq !== undefined && seq !== loadSeq)) return false
    // 每棵顶层积木用独立队列，保证它的整棵子树建完才处理下一棵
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
    // 整棵子树建完，立刻摆到多列列表的下一个位置，让用户看到积木一块块排好
    placeTopBlockInColumn(topBlock, cursor)
  }
  return true
}

/* ================= 视口裁剪（大工作区显示性能） ================= */
// 分帧载入只解决了「载入时冻结」。载入完成后整棵积木树仍留在 SVG 里：leveling.n
// 有 2800+ 块、约 2.5 万个 SVG 节点，平移 / 缩放时浏览器每帧都要重绘整层画布，
// 实测每帧 24~37ms（明显掉帧）——这才是「显示卡」的根因（平移本身 JS 开销仅 0.05ms）。
//
// 这里按视口裁剪：完全落在视口外的顶层积木整棵设为 visibility:hidden，浏览器跳过其绘制。
// 用 visibility 而非 display 是因为几何信息必须保持有效：getBBox / getBoundingRectangle /
// 滚动条范围 / cleanUp() 都依赖它（实测隐藏后 getBoundingRectangle 返回值不变，cleanUp 正常）。
// 实测平移每帧从 ~25ms 降到 ~7ms，掉帧基本消失。

// 视口外额外保留的余量（工作区单位），同时覆盖注释气泡左伸的宽度，避免滚动时积木「闪入」
const CULL_MARGIN = 600

let cullRaf = 0
// 载入期间暂停裁剪，避免干扰已定稿的分帧载入路径
let cullPaused = false

// 同一帧内的多次请求合并成一次裁剪
function scheduleCull() {
  if (cullPaused || cullRaf || !workspace) return
  cullRaf = requestAnimationFrame(() => {
    cullRaf = 0
    cullOffscreenBlocks()
  })
}

// 完全落在视口外的顶层积木整棵隐藏。getBoundingRectangle 包含整棵子树且开销≈0
// （实测 21 个顶层块 0~0.1ms），故按顶层粒度裁剪即可。
function cullOffscreenBlocks() {
  if (!workspace) return
  // getMetrics() 是像素单位，getBoundingRectangle() 是工作区单位，须先统一到工作区单位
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
    // 载入前迁移旧格式（如旧「词块」的 RAW 字段）
    const migrated = migrateLegacyBlockJson(state)
    const appendInternal = Blockly.serialization.blocks && Blockly.serialization.blocks.appendInternal
    const hasVariables = Array.isArray(migrated && migrated.variables) && migrated.variables.length > 0
    // 存在变量表时退回 Blockly 整体载入，避免变量引用失效
    if (!appendInternal || hasVariables) {
      Blockly.serialization.workspaces.load(migrated, workspace)
    } else {
      Blockly.Events.disable()
      workspace.setResizesEnabled(false)
      try {
        await appendStateChunked(migrated, seq)
      } finally {
        // 载入期间组件可能已卸载（workspace 置空），此时无从还原尺寸监听；
        // 但 Events 是全局计数，必须成对恢复，否则其它工作区的事件会一直被吞掉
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
    // 载入结束（含中途失败）后恢复裁剪：此时积木已就位、视图已恢复，
    // rAF 回调会在 cleanUp / applyViewState 之后执行，裁剪结果即为最终布局
    cullPaused = false
    scheduleCull()
  }
}

// 词库转积木后，让每条注释默认展开成气泡。
// Blockly 载入时会剥离注释的 pinned 状态，且注释气泡是懒创建的，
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

// Blockly 默认按「可视面积最大」自动给注释气泡选位，通常会放在积木上方（注释图标位于积木左上角），
// 从而盖住上方叠放的积木。这里统一把气泡固定到积木左侧，避免遮挡上面积木。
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

// 把注释气泡固定在积木左侧：水平方向放到锚点（左上角图标）左侧，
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

/* ================= 工具栏操作 ================= */

// 适应窗口：缩放至全部积木可见
function zoomToFit() {
  workspace?.zoomToFit()
}

/* ================= 初始化 ================= */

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

// 默认词库兜底值（后端 get_block_config 会下发配置里的默认词库，这里仅在后端不可用时使用）
const DEFAULT_DIC = 'private/debug.n'

// 初始化标签页：从后端 [积木编程] 节恢复本页独立记录的打开词库；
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

// 判断事件是否只改变了积木位置（顶层拖放 / 对齐 / 吸附）：这类变化不影响生成的代码，
// 可跳过整体工作区序列化与后端往返，避免积木较多时每次挪动位置都重新生成代码
function isPositionOnlyMove(event) {
  return (
    event.type === Blockly.Events.BLOCK_MOVE &&
    event.oldParentId === event.newParentId &&
    event.oldInputName === event.newInputName
  )
}

// 工作区初始缩放比例；同时用作左侧工具箱弹出面板（flyout）的固定缩放
const WORKSPACE_START_SCALE = 0.85

// 把分类里各分组之间的分割线撑满飞出面板宽度。
// 分割线是用 label 实现的（Blockly 的 sep 没有 DOM，画不出线），而 label 的背景矩形只有文字那么宽，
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
  const PAD = 12 // 线两端距面板左右边缘的留白（工作区单位）
  const THICKNESS = 2 // 线粗
  for (const group of dividers) {
    const rect = group.querySelector('.blocklyFlyoutLabelBackground')
    if (!rect) continue
    // 用屏幕坐标换算，避免依赖飞出面板内部各层 <g> 的平移 / 缩放细节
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
    // 组名居中压在分割线上（文本 text-anchor 为 middle，改 x 到线中点即可）
    const text = group.querySelector('.blocklyFlyoutLabelText')
    if (text) text.setAttribute('x', String(lineLeft + lineWidth / 2))
  }
}

function createWorkspace(funcs) {
  workspace = Blockly.inject(blocklyEl.value, {
    toolbox: buildToolbox(funcs),
    theme: isDarkMode.value ? DARK_THEME : LIGHT_THEME,
    // 在 zelos 基础上修正「值 / 语句」双身份积木的对齐（见 nebulaRenderer.js）
    renderer: registerNebulaRenderer(),
    trashcan: true,
    sounds: false,
    // 本地媒体目录（随前端静态资源一起分发，离线可用）
    media: './blockly-media/',
    zoom: { controls: true, wheel: true, startScale: WORKSPACE_START_SCALE, minScale: 0.3, maxScale: 2 },
    grid: { spacing: 24, length: 3, colour: isDarkMode.value ? '#3a3a3a' : '#efe3c8', snap: false },
    move: { scrollbars: true, drag: true, wheel: true },
  })

  // Blockly 默认让左侧工具箱弹出面板（flyout）跟随工作区缩放一起放大 / 缩小；
  // 这里把它的缩放固定为初始比例，使画布缩放不再影响左侧积木选择面板的显示大小
  const flyout = workspace.getFlyout()
  if (flyout) {
    flyout.getFlyoutScale = () => WORKSPACE_START_SCALE
    // 每次展开分类重建面板后，把分类里的分割线撑满面板宽度。
    // 放到下一帧执行，确保面板已插入 DOM 且可见（否则拿不到有效的屏幕变换矩阵）。
    const origShow = flyout.show.bind(flyout)
    flyout.show = (def) => {
      origShow(def)
      requestAnimationFrame(() => applyFlyoutDividers())
    }
  }

  // 注释气泡统一显示在积木左侧，避免遮住上面积木（须在载入词库展开注释之前安装）
  installCommentBubbleLeftPlacement()

  workspace.addChangeListener((event) => {
    if (event.isUiEvent) {
      if (event.type === Blockly.Events.VIEWPORT_CHANGE) {
        // 视口变化也属于「查看位置」，变化后记录视图状态
        scheduleViewSave()
        // 平移 / 缩放后按新视口重新裁剪
        scheduleCull()
      }
      return
    }
    // 仅位置变化的移动不影响生成的代码，跳过重新生成（积木多时收益明显）
    if (!isPositionOnlyMove(event)) scheduleCodeUpdate()
    scheduleViewSave()
    // 积木增删 / 移动后几何变化，重新裁剪
    scheduleCull()
  })

  initTabs()
}

onMounted(async () => {
  resultVisible.value = !isMobile.value
  const funcs = await loadFuncs()
  setupNebulaBlocks(funcs)
  // Ctrl / Cmd + S 保存词库
  window.addEventListener('keydown', onKeydownSave)
  await nextTick()
  createWorkspace(funcs)
  createCodeEditor()
  // 容器尺寸变化时同步积木画布（侧边栏折叠 / 窗口缩放 / 移动端切换）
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
  // 离开页面时记录当前词库的视图状态（此时工作区尚未销毁）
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

// 手机端切换结果面板时同步积木画布与代码编辑器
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
    <!-- 移动端：结果面板开关（桌面端结果区与积木并列展示，无需切换） -->
    <div v-if="isMobile" class="blockly-actions">
      <ElButton
        size="small"
        :type="resultVisible ? 'primary' : 'default'"
        @click="resultVisible = !resultVisible"
      >
        结果
      </ElButton>
    </div>

    <!-- 词库标签栏：沿用「词库调试」的打开文件标签样式（平铺标签 + 贴右侧「打开词库」入口） -->
    <!-- 每个 .n 词库一个积木工作区（本页独立记录，不与其它开发工具页共用） -->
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

        <!-- 底部面板：页签（问题 / 输出 / 词库代码）+ 复制 / 放大，占满右栏剩余高度 -->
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
            <!-- 整页预览：输出正文只放源码，渲染单独放这里（本次输出可预览，或运行期间保留上一次预览时出现） -->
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
          <!-- 词库代码页签：积木实时生成的 .n 代码，可直接编辑；焦点在此按 Ctrl+S 会保存代码并用它重建积木（用 v-show 保活编辑器） -->
          <div v-show="outputTab === 'code'" class="output-code-wrap">
            <div ref="editorEl" class="blockly-editor"></div>
          </div>
          <!-- 问题页签：聚合运行警告与运行报错 -->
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
          <!-- 预览页签：整页渲染（输出正文只放源码，渲染单独摆在这里） -->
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

    <!-- 放大查看弹窗：完整查看运行输出 -->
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

    <!-- 文件选择弹窗：打开 n 词库 -->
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
/* ==================== 编程猫（CodeMao）风格设计令牌 ==================== */
.blockly-page {
  box-sizing: border-box;
  width: 100%;
  /* 撑满内容区高度，纵向分区（标签栏 + 主体），主体占满剩余空间 */
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  /* 暖黄主色 + 柔和浅色卡片 + 大圆角，护眼清爽 */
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

  /* 让本页 Element Plus 组件跟随暖黄主色（仅作用于本页，弹窗因 teleport 不受影响） */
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
  /* 暗色下主色浅色档改为半透明橙，避免亮底刺眼 */
  --el-color-primary-light-3: rgba(252, 140, 4, 0.7);
  --el-color-primary-light-5: rgba(252, 140, 4, 0.45);
  --el-color-primary-light-7: rgba(252, 140, 4, 0.3);
  --el-color-primary-light-8: rgba(252, 140, 4, 0.2);
  --el-color-primary-light-9: rgba(252, 140, 4, 0.12);
}

/* ==================== Blockly 注释 / 文本输入气泡 ==================== */
/* Blockly 气泡默认浅黄底（--commentFillColour），但气泡内 textarea 未指定文字色，
   会继承本页暗色主题的浅色文字，导致「浅底白字」看不清；此处显式指定文字色。 */
.blockly-page :deep(.blocklyComment .blocklyTextarea),
.blockly-page :deep(.blocklyTextInputBubble .blocklyTextarea) {
  color: #575e75;
}

/* 暗色主题：气泡改用深色底 + 浅色字，与整体主题保持一致 */
.blockly-page.is-dark :deep(.injectionDiv) {
  --commentFillColour: #2f2f31;
  --commentBorderColour: #4a4a4d;
}

.blockly-page.is-dark :deep(.blocklyComment .blocklyTextarea),
.blockly-page.is-dark :deep(.blocklyTextInputBubble .blocklyTextarea) {
  color: var(--nb-text);
}

/* ==================== Blockly 工具箱飞出面板 ==================== */
/* Blockly 内置 CSS 把 .blocklyFlyoutBackground 写死成 #ddd，主题里的 flyoutBackgroundColour
   在工具箱飞出面板上并不总是生效（实测深色主题下仍是浅灰底），会让面板与整体主题割裂、
   浅色的面板文字也跟着看不清。这里显式按主题补齐底色。 */
.blockly-page :deep(.blocklyFlyout.blocklyToolboxFlyout .blocklyFlyoutBackground) {
  fill: #fff5e0;
}

.blockly-page.is-dark :deep(.blocklyFlyout.blocklyToolboxFlyout .blocklyFlyoutBackground) {
  fill: #2d2d2d;
}

/* ==================== Blockly 工具箱分组分割线 ==================== */
/* 「机器人」分类里各平台用一条横向分割线区分，平台名居中压在线上（—— 文字 ——）。
   Blockly 的 sep 只是不可见留白（没有 DOM），画不出线，所以用 label 承载：label 自带的背景矩形
   默认 opacity 为 0，这里把它显出来，并由 applyFlyoutDividers() 在运行时把矩形改写成一条
   铺满面板宽度的细横线、把文本移到线中点。
   注意不能用 CSS 改字号 / 字重 / 字距：label 的宽度是创建时按当时的字体量好的。 */
.blockly-page :deep(.blocklyFlyoutLabel.nebula-flyout-divider) .blocklyFlyoutLabelBackground {
  opacity: 1;
  fill: #5b4a2f;
  fill-opacity: 0.32;
  stroke: none;
}

/* 用与面板底色同色的描边做「光晕」，把文字背后的线断开，避免线与字重叠 */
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

/* 拖动落点指示：竖线标记将插入到该标签前/后 */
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

/* 「打开词库」入口：标签过多时贴在右侧可见区 */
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
  /* 撑满标签栏以下的剩余高度（替代硬编码 100vh 计算，避免底部留白） */
  flex: 1 1 auto;
  min-height: 420px;
}

/* 积木工作区外层容器：承接边框 / 圆角 / 裁剪 */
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

/* 桌面端：积木区与输出区并排紧贴，不留间隔，交界处只保留一条分隔线 */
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

/* 词库代码编辑器：占满剩余高度，可直接编辑 .n 代码（沿用「词库调试」的 Monaco 配置） */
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
  /* 换行时也保持右对齐（保存 / 运行固定在右侧） */
  margin-left: auto;
}

/* ==================== 运行输出区（参考「词库调试」） ==================== */
/* 运行报错提示 */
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

/* 输出区：占满右栏剩余高度，直接贴合右栏（不再套一层卡片边框） */
.output-zone {
  position: relative;
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

/* 面板页签：固定于顶部；右侧留给「放大 / 复制」按钮 */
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

/* 「词库代码」页签：Monaco 编辑器占满剩余高度 */
.output-code-wrap {
  flex: 1 1 auto;
  min-height: 0;
  display: flex;
}

/* 「问题」页签：逐条列出聚合后的诊断 */
.output-problems {
  flex: 1 1 auto;
  min-height: 0;
  overflow: auto;
  padding: 8px 12px 12px;
}

/* 「输出」页签：运行输出可滚动 */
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

/* 输出正文：等宽字体，保留换行 */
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

/* 「预览」页签：整页渲染结果，撑满输出区可用高度 */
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

/* 放大弹窗内的预览：拉高 iframe 让整页渲染看得更完整 */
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

/* 放大查看弹窗正文容器 */
.output-full-body {
  min-height: 120px;
}

/* ==================== 文件选择弹窗 ==================== */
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

/* ==================== 手机端 ==================== */
.blockly-body.is-mobile {
  flex-direction: column;
  /* 移动端按内容自然高度排布，整体交给内容区滚动 */
  flex: none;
  height: auto;
  min-height: 0;
}

.blockly-body.is-mobile .blockly-workspace-wrap {
  height: calc(100vh - 250px);
  /* 移动端地址栏伸缩时 vh 会留白，dvh 跟随可视高度 */
  height: calc(100dvh - 250px);
  min-height: 360px;
}

.blockly-body.is-mobile .blockly-code {
  flex: 0 0 auto;
  min-width: 0;
}

/* 移动端：输出区定高，其内部编辑器随页签自适应填充 */
.blockly-body.is-mobile .output-zone {
  height: 40vh;
}

@media (max-width: 768px) {
  .blockly-actions :deep(.el-button) {
    margin-left: 0;
  }
}
</style>
