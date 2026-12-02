// IDE（资源管理器 + 编辑区）的调试状态：左侧「运行和调试」侧栏与编辑区底部面板共用。
//
// 后端只有一条 WS→DAP 桥（`dic_debug_session`，进程内单会话），所以状态集中放这里，
// 两个组件都 import 同一个 reactive 对象，不靠层层 provide/inject。
import { reactive } from 'vue'
import { apiPost } from '@/api.js'
import { tempDicOf } from '@/tempDic.js'

const BP_KEY = 'nebula_ide_breakpoints'
const WATCH_KEY = 'nebula_ide_watch'
const POLL_MS = 250

// 底部输出面板拖到顶部标签栏时使用的自定义类型。
// 只写这一种类型：写 text/plain 会被 Monaco 的拖放当成文本插进正在编辑的文件。
export const OUTPUT_TAB_DRAG_TYPE = 'application/x-nebula-run-output'

function readStore(key, fallback) {
  try {
    const raw = localStorage.getItem(key)
    if (!raw) return fallback
    const val = JSON.parse(raw)
    return val && typeof val === 'object' ? val : fallback
  } catch (e) {
    return fallback
  }
}

function writeStore(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value))
  } catch (e) {
    console.warn('保存调试状态失败:', key, e)
  }
}

export const ideDebug = reactive({
  path: '',
  // idle / running / paused
  session: 'idle',
  line: 0,
  error: '',
  output: '',
  // 后端把输出切成文本 / 图片段（词库返回图片字节时是 `±img=…±` 信封），
  // 输出面板按它渲染成图片，而不是刷一屏 base64。
  segments: [],
  // 运行期间的帧推流画面（data URI）：库把画布帧推到 `frame_poll`，前端轮询后实时显示。
  liveFrame: '',
  problems: [],
  problemPath: '',
  panelOpen: false,
  panelTab: 'output',
  frames: [],
  frameId: 0,
  scopes: [],
  watch: Array.isArray(readStore(WATCH_KEY, [])) ? readStore(WATCH_KEY, []) : [],
  watchValues: {},
  // 断点按文件存：{ 'private/a.n': [3, 8] }
  breakpoints: readStore(BP_KEY, {}),
})

let pollTimer = null
let polling = false

function hexEncode(text) {
  const bytes = new TextEncoder().encode(String(text))
  let out = ''
  for (const byte of bytes) out += byte.toString(16).padStart(2, '0')
  return out
}

function bridge(action, extra = {}) {
  const payload = JSON.stringify({ action, ...extra })
  // start 有副作用，不能让网络层自动重试重复建会话
  return apiPost({ type: 'dic_debug_session', data: { h: hexEncode(payload) } }, { noRetry: true })
}

async function call(action, extra) {
  const data = await bridge(action, extra)
  if (!data || data.ok === false) {
    throw new Error((data && data.error) || `调试命令 ${action} 失败`)
  }
  return data
}

// ---------------- 断点 ----------------

export function breakpointsOf(path) {
  const list = ideDebug.breakpoints[path]
  return Array.isArray(list) ? list.slice().sort((a, b) => a - b) : []
}

export function hasBreakpoints(path) {
  return breakpointsOf(path).length > 0
}

export function toggleBreakpoint(path, line) {
  const n = Number(line)
  if (!path || !n) return
  const list = breakpointsOf(path)
  const idx = list.indexOf(n)
  if (idx >= 0) list.splice(idx, 1)
  else list.push(n)
  ideDebug.breakpoints[path] = list.sort((a, b) => a - b)
  writeStore(BP_KEY, ideDebug.breakpoints)
  if (ideDebug.session !== 'idle' && ideDebug.path === path) {
    call('setBreakpoints', { breakpoints: list }).catch(() => {})
  }
}

export function clearBreakpoints(path) {
  if (!path) return
  delete ideDebug.breakpoints[path]
  writeStore(BP_KEY, ideDebug.breakpoints)
}

// ---------------- 监视 ----------------

export function addWatch(expr) {
  const text = String(expr || '').trim()
  if (!text || ideDebug.watch.includes(text)) return
  ideDebug.watch.push(text)
  writeStore(WATCH_KEY, ideDebug.watch)
  if (ideDebug.session === 'paused') refreshWatch()
}

export function removeWatch(expr) {
  ideDebug.watch = ideDebug.watch.filter((x) => x !== expr)
  writeStore(WATCH_KEY, ideDebug.watch)
  const next = { ...ideDebug.watchValues }
  delete next[expr]
  ideDebug.watchValues = next
}

export async function refreshWatch() {
  if (ideDebug.session !== 'paused' || !ideDebug.watch.length) {
    ideDebug.watchValues = {}
    return
  }
  const next = {}
  for (const expr of ideDebug.watch.slice()) {
    try {
      const data = await call('evaluate', {
        expression: expr,
        frameId: ideDebug.frameId || 1,
        context: 'watch',
      })
      const body = (data && data.body) || {}
      next[expr] = { value: String(body.result ?? ''), type: String(body.type || '') }
    } catch (e) {
      next[expr] = { error: e.message || '求值失败' }
    }
  }
  ideDebug.watchValues = next
}

// ---------------- 输出 / 问题 ----------------

// 输出已经拖进标签页的文件：这些路径的运行 / 调试结果只更新那个标签页，
// 不再弹出底部面板（输出窗口已经从底部移出去了）。
const outputTabPaths = new Set()

export function setOutputTabPaths(paths) {
  outputTabPaths.clear()
  for (const path of paths || []) if (path) outputTabPaths.add(path)
}

export function isOutputTabBound(path) {
  return !!path && outputTabPaths.has(path)
}

// 面板只给「输出还在底部」的文件用：已经移到标签页的直接收起，避免同一份输出两处显示
export function openPanelForRun(tab) {
  if (isOutputTabBound(ideDebug.path)) {
    closePanel()
    return
  }
  openPanel(tab)
}

export function openPanel(tab) {
  ideDebug.panelOpen = true
  if (tab) ideDebug.panelTab = tab
}

export function closePanel() {
  ideDebug.panelOpen = false
}

export function resetPanel() {
  ideDebug.output = ''
  ideDebug.segments = []
  ideDebug.problems = []
  ideDebug.error = ''
  ideDebug.liveFrame = ''
}

function setProblems(list) {
  ideDebug.problems = list
  if (list.some((p) => p.level === 'error')) openPanelForRun('problems')
}

// 运行结束时收尾面板：有输出看输出（错误优先看问题），只有诊断看问题，什么都没有就收起，
// 避免停在空白的「输出」页上。实时帧也按有输出处理，否则只画图不返回值的库会被收起。
function settlePanel() {
  if (isOutputTabBound(ideDebug.path)) {
    closePanel()
    return
  }
  if (ideDebug.output || ideDebug.liveFrame) {
    openPanel(ideDebug.problems.some((p) => p.level === 'error') ? 'problems' : 'output')
  } else if (ideDebug.problems.length) {
    openPanel('problems')
  } else {
    closePanel()
  }
}

// 切换文件时清掉上一个文件的诊断，避免「问题」里挂着别处的报错
export function keepProblemsFor(path) {
  if (ideDebug.problemPath && ideDebug.problemPath !== path) {
    ideDebug.problems = []
    ideDebug.problemPath = ''
    if (ideDebug.panelTab === 'problems') ideDebug.panelTab = 'output'
  }
}

// ---------------- 帧推流 ----------------

// 运行期间按固定间隔轮询最新画布帧；流名随每次运行随机生成，
// 通过 dic_debug_run 传给后端，库从注入的 `面板帧流` 读到后推帧。
const FRAME_POLL_MS = 80
let liveStream = ''
let liveSeq = 0
let liveTimer = null

function startLiveFrame() {
  stopLiveFrame()
  liveStream = `run-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`
  liveSeq = 0
  ideDebug.liveFrame = ''
  liveTimer = setTimeout(pollLiveFrame, FRAME_POLL_MS)
  return liveStream
}

async function pollLiveFrame() {
  const stream = liveStream
  if (!stream) return
  try {
    const data = await apiPost(
      { type: 'frame_poll', data: { stream, seq: liveSeq } },
      { noRetry: true, timeout: 5000 },
    )
    if (stream !== liveStream) return
    const seq = Number(data && data.seq) || 0
    if (seq > liveSeq && data && data.src) {
      liveSeq = seq
      ideDebug.liveFrame = String(data.src)
    }
  } catch (e) {
    // 帧轮询失败不影响运行本身，下一轮继续。
  }
  if (stream === liveStream) liveTimer = setTimeout(pollLiveFrame, FRAME_POLL_MS)
}

function stopLiveFrame() {
  liveStream = ''
  liveSeq = 0
  if (liveTimer) {
    clearTimeout(liveTimer)
    liveTimer = null
  }
}

// 普通运行：无断点时走 dic_debug_run，保留语法告警与运行后变量快照。
// 传了 content 就执行内存里的源码（临时测试词库），不读本地文件。
export async function runPlain(path, content) {
  resetPanel()
  ideDebug.path = path
  ideDebug.problemPath = path
  openPanelForRun('output')
  const isWeb = String(path).toLowerCase().endsWith('.wn')
  const runData = { path, g: {}, timeout: 15 }
  if (!isWeb) {
    runData.trigger = 'main'
    runData.frameStream = startLiveFrame()
  }
  if (typeof content === 'string') runData.content = content
  let data
  try {
    data = await apiPost(
      { type: 'dic_debug_run', data: runData },
      { timeout: 15 * 1000 + 300000 },
    )
  } finally {
    stopLiveFrame()
  }
  ideDebug.output = (data && data.output) || ''
  ideDebug.segments = Array.isArray(data && data.segments) ? data.segments : []
  // 最终结果里已经有图片段（GIF / PNG）时不再保留最后一帧，避免同一画面显示两次。
  if (ideDebug.segments.some((seg) => seg && seg.type === 'img')) ideDebug.liveFrame = ''
  const list = []
  if (data && data.compileError) list.push({ line: 0, text: data.compileError, level: 'error' })
  else if (data && data.error) list.push({ line: 0, text: data.error, level: 'error' })
  if (data && data.timedOut) list.push({ line: 0, text: '执行超时，已强制中断', level: 'error' })
  for (const w of (data && data.warnings) || []) {
    if (w) list.push({ line: Number(w.line) || 0, text: String(w.text || ''), level: w.level === 'error' ? 'error' : 'warning' })
  }
  setProblems(list)
  settlePanel()
  return data
}

// 按临时词库 id 直接运行：内容取内存文档，断点按它的虚拟运行路径算。
// 放在这里而不是组件里，是因为「运行输出标签」激活时临时词库的编辑器是卸载的，
// 在输出窗口按 F5 不能依赖组件实例。
export async function runTempDicDoc(id) {
  const doc = tempDicOf(id)
  if (!doc) return
  const path = doc.runPath
  try {
    // 有断点时走调试会话（等同文件标签 F5），否则普通运行
    if (!/\.wn$/i.test(path) && hasBreakpoints(path)) {
      await startDebug({ path, content: doc.source, stopOnEntry: false })
    } else {
      await runPlain(path, doc.source)
    }
  } catch (e) {
    const text = e?.message || '运行失败'
    ideDebug.error = text
    ideDebug.problems = [{ line: 0, text, level: 'error' }]
    openPanelForRun('problems')
  }
}

// ---------------- 调试会话 ----------------
export async function startDebug({ path, content, stopOnEntry = false }) {
  if (ideDebug.session !== 'idle') throw new Error('已有调试会话在运行，请先停止')
  resetPanel()
  ideDebug.path = path
  ideDebug.problemPath = path
  ideDebug.session = 'running'
  openPanelForRun('output')
  try {
    await call('start', {
      path,
      content,
      trigger: 'main',
      breakpoints: breakpointsOf(path),
      stopOnEntry: !!stopOnEntry,
    })
    startPoll()
  } catch (e) {
    await cleanup()
    ideDebug.error = e.message
    setProblems([{ line: 0, text: e.message, level: 'error' }])
    throw e
  }
}

export async function resume(command = 'continue') {
  if (ideDebug.session !== 'paused') return
  try {
    await call(command)
    ideDebug.session = 'running'
    ideDebug.scopes = []
    ideDebug.frames = []
    ideDebug.frameId = 0
    ideDebug.watchValues = {}
    ideDebug.line = 0
  } catch (e) {
    ideDebug.error = e.message
  }
}

export async function stopSession() {
  if (ideDebug.session === 'idle') return
  try {
    const state = await call('poll')
    if (state && state.output) ideDebug.output = state.output
  } catch (e) {
    // 会话可能已结束，忽略。
  }
  await cleanup()
  settlePanel()
}

async function cleanup() {
  stopPoll()
  ideDebug.session = 'idle'
  ideDebug.line = 0
  ideDebug.scopes = []
  ideDebug.frames = []
  ideDebug.frameId = 0
  ideDebug.watchValues = {}
  try {
    await call('stop')
  } catch (e) {
    // 已结束，忽略。
  }
}

function startPoll() {
  stopPoll()
  pollTimer = setInterval(poll, POLL_MS)
}

function stopPoll() {
  if (pollTimer) {
    clearInterval(pollTimer)
    pollTimer = null
  }
}

async function poll() {
  if (ideDebug.session === 'idle' || polling) return
  polling = true
  try {
    const state = await call('poll')
    for (const ev of state.events || []) {
      if (ev.event === 'stopped') {
        ideDebug.session = 'paused'
        await refreshScopes()
      } else if (ev.event === 'terminated' || ev.event === 'exited') {
        if (state.output) ideDebug.output = state.output
        await cleanup()
        settlePanel()
        return
      }
    }
    if (state.finished) {
      if (state.output) ideDebug.output = state.output
      await cleanup()
      settlePanel()
    }
  } catch (e) {
    ideDebug.error = e.message
    await cleanup()
    setProblems([{ line: 0, text: e.message, level: 'error' }])
  } finally {
    polling = false
  }
}

export async function refreshScopes(frameId) {
  const data = await call('scopes', frameId ? { frameId } : {})
  ideDebug.scopes = Array.isArray(data.scopes) ? data.scopes : []
  ideDebug.frames = Array.isArray(data.frames) ? data.frames : []
  ideDebug.frameId = Number(data.frameId) || 0
  ideDebug.line = Number(data.line) || 0
  await refreshWatch()
}

export async function selectFrame(frame) {
  if (!frame || !frame.id || frame.id === ideDebug.frameId) return
  try {
    await refreshScopes(frame.id)
  } catch (e) {
    ideDebug.error = e.message
  }
}
