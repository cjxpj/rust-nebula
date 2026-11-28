<script setup>
import { ref, computed, watch, onMounted, onBeforeUnmount, nextTick } from 'vue'
import { apiPost } from '@/api.js'

const logs = ref([])
const autoScroll = ref(true)
const logBoxEl = ref(null)
const hasMore = ref(false)
const loadingMore = ref(false)
const inputText = ref('')
const sending = ref(false)
const filterText = ref('')
const inputRef = ref(null)
const historyBoxRef = ref(null)

const history = ref([])
const usageCount = ref({})
let historyIndex = -1
let draft = ''

const historyVisible = ref(false)

const filteredHistory = computed(() => {
  const kw = inputText.value.trim()
  const lastPos = new Map()
  history.value.forEach((c, i) => {
    if (kw && !c.startsWith(kw)) return
    lastPos.set(c, i)
  })
  return [...lastPos.keys()].sort((a, b) => lastPos.get(a) - lastPos.get(b))
})

const HISTORY_KEY = 'nebula_terminal_history'
const USAGE_KEY = 'nebula_terminal_usage'

// 从本地存储恢复历史与使用次数，避免刷新浏览器后丢失
function loadHistoryState() {
  try {
    const h = JSON.parse(localStorage.getItem(HISTORY_KEY) || '[]')
    const u = JSON.parse(localStorage.getItem(USAGE_KEY) || '{}')
    if (Array.isArray(h) && h.every((x) => typeof x === 'string')) history.value = h
    if (u && typeof u === 'object' && !Array.isArray(u)) usageCount.value = u
  } catch (e) {
    console.error('加载命令历史失败', e)
  }
}

function saveHistoryState() {
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(history.value))
    localStorage.setItem(USAGE_KEY, JSON.stringify(usageCount.value))
  } catch (e) {
    console.error('保存命令历史失败', e)
  }
}

loadHistoryState()

const filterKeyword = computed(() => filterText.value.trim())

const filteredLogs = computed(() => {
  const kw = filterKeyword.value.toLowerCase()
  if (!kw) return logs.value
  return logs.value.filter((log) => log.plain.toLowerCase().includes(kw))
})

// 按关键字把文本拆分为若干段，标记命中部分用于高亮
function splitByKeyword(text, kw) {
  if (!kw) return [{ text, hit: false }]
  const lower = text.toLowerCase()
  const lowerKw = kw.toLowerCase()
  const parts = []
  let start = 0
  let idx = lower.indexOf(lowerKw, start)
  while (idx !== -1) {
    if (idx > start) parts.push({ text: text.slice(start, idx), hit: false })
    parts.push({ text: text.slice(idx, idx + kw.length), hit: true })
    start = idx + kw.length
    idx = lower.indexOf(lowerKw, start)
  }
  if (start < text.length) parts.push({ text: text.slice(start), hit: false })
  return parts.length ? parts : [{ text, hit: false }]
}

watch(filterText, () => {
  autoScroll.value = true
  nextTick(() => scrollToBottom())
})

const PAGE_SIZE = 300

const MAX_LOGS = 2000

const LEVEL_CLASS = {
  Debug: 'log-debug',
  Info: 'log-info',
  Warning: 'log-warning',
  Error: 'log-error',
}

const BASE_COLORS = ['#1f2328', '#cd3131', '#0dbc79', '#e5e510', '#2472c8', '#bc3fbc', '#11a8cd', '#e5e5e5']
const BRIGHT_COLORS = ['#666666', '#f14c4c', '#23d18b', '#f5f543', '#3b8eea', '#d670d6', '#29b8db', '#ffffff']

function rgb(r, g, b) {
  return `rgb(${Math.max(0, Math.min(255, r | 0))},${Math.max(0, Math.min(255, g | 0))},${Math.max(0, Math.min(255, b | 0))})`
}

// 256 色：前 16 色映射标准调色板，16~231 为 6x6x6 立方体，232~255 为灰度
function ansi256(n) {
  if (n < 16) return n < 8 ? BASE_COLORS[n] : BRIGHT_COLORS[n - 8]
  if (n < 232) {
    const v = [0, 95, 135, 175, 215, 255]
    return rgb(v[Math.floor((n - 16) / 36)], v[Math.floor((n - 16) / 6) % 6], v[(n - 16) % 6])
  }
  return rgb(8 + (n - 232) * 10, 8 + (n - 232) * 10, 8 + (n - 232) * 10)
}

// 将当前 SGR 状态转为 CSS 样式
function ansiStyle(s) {
  const parts = []
  if (s.fg) parts.push('color:' + s.fg)
  if (s.bg) parts.push('background-color:' + s.bg)
  if (s.bold) parts.push('font-weight:700')
  if (s.dim) parts.push('opacity:.7')
  if (s.italic) parts.push('font-style:italic')
  if (s.underline || s.strike) parts.push('text-decoration:' + (s.underline ? 'underline' : '') + (s.underline && s.strike ? ' ' : '') + (s.strike ? 'line-through' : ''))
  return parts.join(';')
}

function applySgr(state, paramsStr) {
  const codes = paramsStr.split(';')
  let i = 0
  while (i < codes.length) {
    const raw = codes[i]
    const code = raw === '' ? 0 : parseInt(raw, 10)
    if (code === 38 || code === 48) {
      const isFg = code === 38
      if (codes[i + 1] === '5') {
        if (isFg) state.fg = ansi256(parseInt(codes[i + 2], 10))
        else state.bg = ansi256(parseInt(codes[i + 2], 10))
        i += 3
      } else if (codes[i + 1] === '2') {
        const c = rgb(parseInt(codes[i + 2], 10), parseInt(codes[i + 3], 10), parseInt(codes[i + 4], 10))
        if (isFg) state.fg = c
        else state.bg = c
        i += 5
      } else {
        if (isFg) state.fg = null
        else state.bg = null
        i++
      }
      continue
    }
    switch (code) {
      case 0:
        state.bold = state.dim = state.italic = state.underline = state.strike = false
        state.fg = state.bg = null
        break
      case 1: state.bold = true; break
      case 2: state.dim = true; break
      case 3: state.italic = true; break
      case 4: state.underline = true; break
      case 9: state.strike = true; break
      case 21:
      case 22: state.bold = state.dim = false; break
      case 23: state.italic = false; break
      case 24: state.underline = false; break
      case 29: state.strike = false; break
      case 39: state.fg = null; break
      case 49: state.bg = null; break
      default:
        if (code >= 30 && code <= 37) state.fg = BASE_COLORS[code - 30]
        else if (code >= 90 && code <= 97) state.fg = BRIGHT_COLORS[code - 90]
        else if (code >= 40 && code <= 47) state.bg = BASE_COLORS[code - 40]
        else if (code >= 100 && code <= 107) state.bg = BRIGHT_COLORS[code - 100]
        break
    }
    i++
  }
}

// 解析一行中的 ANSI 转义序列，拆分为带样式信息的分段；无法识别/控制类序列直接剥离
function parseAnsi(line) {
  const segs = []
  const state = { bold: false, dim: false, italic: false, underline: false, strike: false, fg: null, bg: null }
  let buf = ''
  let i = 0
  const push = () => {
    if (buf) {
      segs.push({ text: buf, style: ansiStyle(state) })
      buf = ''
    }
  }
  while (i < line.length) {
    const ch = line[i]
    if (ch === '\u001b' && line[i + 1] === '[') {
      push()
      let j = i + 2
      while (j < line.length && !/[@-~]/.test(line[j])) j++
      if (j >= line.length) break
      if (line[j] === 'm') applySgr(state, line.slice(i + 2, j))
      i = j + 1
    } else if (ch === '\u001b') {
      push()
      if (line[i + 1] === ']') {
        let j = i + 2
        while (j < line.length && line[j] !== '\u0007' && !(line[j] === '\u001b' && line[j + 1] === '\\')) j++
        i = line[j] === '\u001b' ? j + 2 : j + 1
      } else {
        i += 2
      }
    } else {
      buf += ch
      i++
    }
  }
  push()
  return segs
}

// 还原后端日志折叠的转义字符（\n、\r、\t、\\），让前端多行正常显示
function unescapeControlChars(s) {
  return s.replace(/\\(\\|n|r|t)/g, (m, c) => {
    switch (c) {
      case '\\': return '\\'
      case 'n': return '\n'
      case 'r': return '\r'
      case 't': return '\t'
      default: return m
    }
  })
}

// 构造一条日志：line 保留原始文本，segs 为 ANSI 解析后的分段，plain 为剥离 ANSI 后的纯文本
function makeLog(level, line, extra = {}) {
  const text = unescapeControlChars(line)
  const segs = parseAnsi(text)
  return { level, line: text, segs, plain: segs.map((s) => s.text).join(''), ...extra }
}

// 追加一条实时日志并限制内存条数：超出上限时从最旧端裁剪，保持缓冲区有界
function pushLog(log) {
  logs.value.push(log)
  const excess = logs.value.length - MAX_LOGS
  if (excess > 0) {
    logs.value.splice(0, excess)
  }
}

let alive = false
// 后端 `$打印` 输出只在内存环形缓冲里（最近 4000 行），没有服务端推送通道，
// 这里按 total 游标轮询增量：total 变小说明缓冲被清空或回绕，重拉最近一页。
let pollTimer = null
let logTotal = 0
// 已从后端取到的条数（本页自插的命令回显不算），`loadMore` 按它从末尾往前跳过。
let remoteCount = 0

// 打开页面时拉取最近一页日志
async function loadHistory() {
  try {
    const res = await apiPost({ type: 'get_server_logs', data: { limit: PAGE_SIZE } })
    const list = res?.logs || []
    logTotal = res?.total ?? list.length
    remoteCount = list.length
    hasMore.value = logTotal > remoteCount
    logs.value = list.map((item) => makeLog(item.level || 'Info', item.line || ''))
    nextTick(() => scrollToBottom())
  } catch (e) {
    console.error('加载历史日志失败', e)
  }
}

// 轮询增量：只取 total 之后新增的行
async function pollOnce() {
  if (!alive || document.hidden) return
  try {
    const res = await apiPost({ type: 'get_server_logs', data: { since: logTotal, limit: 200 } })
    const list = res?.logs || []
    const total = res?.total ?? logTotal
    if (total < logTotal) {
      await loadHistory()
      return
    }
    if (list.length) {
      for (const item of list) {
        pushLog(makeLog(item.level || 'Info', item.line || ''))
      }
      remoteCount += list.length
      if (autoScroll.value) nextTick(() => smoothScrollToBottom())
    }
    logTotal = total
  } catch (e) {
    // 轮询失败静默，下一轮再试
  }
}

// 加载更早的日志，向前插入并保持当前滚动位置。
// 后端按「从末尾跳过 skip 条再往前取 limit 条」处理，skip 必须用后端条数（不含本地命令回显）。
async function loadMore() {
  if (loadingMore.value || !hasMore.value) return
  loadingMore.value = true
  const el = logBoxEl.value
  const prevHeight = el ? el.scrollHeight : 0
  const prevTop = el ? el.scrollTop : 0
  try {
    const res = await apiPost({ type: 'get_server_logs', data: { limit: PAGE_SIZE, skip: remoteCount } })
    const list = res?.logs || []
    const total = res?.total ?? logTotal
    logTotal = total
    remoteCount += list.length
    // 后端 total 是环形缓冲总条数，与已取条数比较就知道有没有更早的
    hasMore.value = remoteCount < total
    if (list.length) {
      const mapped = list.map((item) => makeLog(item.level || 'Info', item.line || ''))
      logs.value = mapped.concat(logs.value)
    }
    await nextTick()
    if (el) {
      el.scrollTop = el.scrollHeight - prevHeight + prevTop
    }
  } catch (e) {
    console.error('加载更多日志失败', e)
  } finally {
    loadingMore.value = false
  }
}

let scrollAnim = null

// 直接定位到底部（用于初次加载历史，无需动画）
function scrollToBottom() {
  const el = logBoxEl.value
  if (el) el.scrollTop = el.scrollHeight
}

// 避免原生 behavior:'smooth' 在内容高频变化时被浏览器取消导致不动。
function smoothScrollToBottom() {
  const el = logBoxEl.value
  if (!el) return
  if (scrollAnim) cancelAnimationFrame(scrollAnim)

  const start = el.scrollTop
  const target = el.scrollHeight - el.clientHeight
  const dist = target - start
  if (dist <= 0) return
  if (dist > el.clientHeight) {
    el.scrollTop = target
    return
  }

  const t0 = performance.now()
  const duration = 200
  const step = (now) => {
    const cur = logBoxEl.value
    if (!cur) return
    const p = Math.min(1, (now - t0) / duration)
    const eased = 1 - (1 - p) * (1 - p) * (1 - p)
    const curTarget = cur.scrollHeight - cur.clientHeight
    cur.scrollTop = start + (curTarget - start) * eased
    if (p < 1) scrollAnim = requestAnimationFrame(step)
    else scrollAnim = null
  }
  scrollAnim = requestAnimationFrame(step)
}

// 用户上滑查看历史时暂停自动滚动，滚回底部后恢复；接近顶部时自动懒加载更早日志
function onScroll() {
  const el = logBoxEl.value
  if (!el) return
  autoScroll.value = el.scrollHeight - el.scrollTop - el.clientHeight < 10
  if (el.scrollTop < 30) loadMore()
}

function scrollBottom() {
  autoScroll.value = true
  smoothScrollToBottom()
}

async function clearLogs() {
  try {
    await apiPost({ type: 'clear_server_logs' })
  } catch (e) {
    console.error('清空日志失败', e)
  }
  logs.value = []
  hasMore.value = false
  logTotal = 0
  remoteCount = 0
}

// 或 API 不可用/被拒时，回退到临时 textarea + execCommand('copy')，保证复制可用
async function copyTextToClipboard(text) {
  if (navigator.clipboard) {
    try {
      await navigator.clipboard.writeText(text)
      return true
    } catch (e) {
    }
  }
  const ta = document.createElement('textarea')
  ta.value = text
  ta.setAttribute('readonly', '')
  ta.style.position = 'fixed'
  ta.style.top = '0'
  ta.style.left = '-9999px'
  document.body.appendChild(ta)
  const selection = document.getSelection()
  const prevRange = selection && selection.rangeCount > 0 ? selection.getRangeAt(0) : null
  ta.select()
  ta.setSelectionRange(0, text.length)
  let ok = false
  try {
    ok = document.execCommand('copy')
  } catch (e) {
    ok = false
  }
  document.body.removeChild(ta)
  if (prevRange && selection) {
    selection.removeAllRanges()
    selection.addRange(prevRange)
  }
  return ok
}

// 复制单条日志：取解析后的可见文本（已剥离 ANSI 转义与颜色）
async function copyLog(log) {
  try {
    const ok = await copyTextToClipboard(log.plain)
    if (!ok) throw new Error('copy failed')
    ElMessage.success('已复制')
  } catch (e) {
    console.error('复制失败:', e)
    ElMessage.error('复制失败')
  }
}

// 上键：切换到更早的一条命令；首次进入历史时暂存当前未发送内容
function historyUp() {
  if (!history.value.length) return
  if (historyIndex === -1) {
    draft = inputText.value
    historyIndex = history.value.length - 1
  } else if (historyIndex > 0) {
    historyIndex--
  }
  inputText.value = history.value[historyIndex]
}

// 下键：切换到更晚的一条命令；越界后回到未发送草稿
function historyDown() {
  if (historyIndex === -1) return
  if (historyIndex < history.value.length - 1) {
    historyIndex++
    inputText.value = history.value[historyIndex]
  } else {
    historyIndex = -1
    inputText.value = draft
    draft = ''
  }
}

function openHistory() {
  historyVisible.value = true
  nextTick(() => {
    const el = historyBoxRef.value
    if (el) el.scrollTop = el.scrollHeight
  })
}

function closeHistory() {
  historyVisible.value = false
}

// 点击历史列表项：填入输入框并收起列表
function pickHistory(cmd) {
  inputText.value = cmd
  historyIndex = -1
  draft = ''
  historyVisible.value = false
}

// 发送终端输入：本地回显命令，交给后端执行。
// 命令输出不经过 stdout（`$执行词库文件` 是把词库文本收集成返回值），所以必须显式渲染
// 响应里的 output；轮询只负责别的来源（启动横幅、`$打印`、扩展库输出），两者不会重复。
async function sendInput() {
  const text = inputText.value.trim()
  if (!text || sending.value) return
  if (history.value[history.value.length - 1] !== text) history.value.push(text)
  usageCount.value[text] = (usageCount.value[text] || 0) + 1
  saveHistoryState()
  historyIndex = -1
  draft = ''
  pushLog(makeLog('Info', '> ' + text, { command: true }))
  if (autoScroll.value) nextTick(() => smoothScrollToBottom())
  inputText.value = ''
  sending.value = true
  try {
    const res = await apiPost({ type: 'terminal_input', data: { input: text } }, { noRetry: true })
    const out = typeof res?.output === 'string' ? res.output : ''
    if (out) {
      // 词库一行一个文本块，末尾的空行不显示（避免命令之间空出一大截）
      const lines = out.replace(/\r\n/g, '\n').replace(/\r/g, '\n').split('\n')
      while (lines.length && !lines[lines.length - 1].trim()) lines.pop()
      for (const line of lines) pushLog(makeLog('Info', line))
      if (autoScroll.value) nextTick(() => smoothScrollToBottom())
    }
  } catch (e) {
    pushLog(makeLog('Error', '[终端] 命令发送失败: ' + String(e?.message || e)))
    if (autoScroll.value) nextTick(() => smoothScrollToBottom())
  } finally {
    sending.value = false
    // 终端语义：执行完继续保持焦点，方便连着敲下一条
    nextTick(() => inputRef.value?.focus())
  }
}

onMounted(async () => {
  alive = true
  await loadHistory()
  if (!alive) {
    logs.value = []
    return
  }
  pollTimer = setInterval(pollOnce, 1500)
})

onBeforeUnmount(() => {
  alive = false
  if (pollTimer) {
    clearInterval(pollTimer)
    pollTimer = null
  }
  if (scrollAnim) {
    cancelAnimationFrame(scrollAnim)
    scrollAnim = null
  }
})
</script>

<template>
  <div class="page">
    <div class="log-panel">
      <div class="log-toolbar">
        <span class="log-count">共 {{ filteredLogs.length }}{{ filterText ? ' / ' + logs.length : '' }} 条</span>
        <div class="log-toolbar-right">
          <ElInput
            v-model="filterText"
            class="log-filter"
            size="small"
            placeholder="过滤日志"
            clearable
          />
          <div class="log-actions">
            <ElButton v-if="hasMore" size="small" :loading="loadingMore" @click="loadMore">加载更多历史</ElButton>
            <ElButton v-if="!autoScroll" size="small" @click="scrollBottom">回到底部</ElButton>
            <ElButton size="small" @click="clearLogs">清空</ElButton>
          </div>
        </div>
      </div>

      <div ref="logBoxEl" class="log-box" @scroll="onScroll">
        <div v-if="!logs.length" class="log-empty">暂无日志，等待服务端输出…</div>
        <div v-else-if="!filteredLogs.length" class="log-empty">无匹配日志</div>
        <div v-for="(log, i) in filteredLogs" :key="i" class="log-item">
          <div
            :class="['log-line', log.command ? 'log-command' : (LEVEL_CLASS[log.level] || 'log-info')]"
          ><template v-for="(seg, si) in log.segs" :key="si"><span
              v-for="(part, pi) in splitByKeyword(seg.text, filterKeyword)"
              :key="pi"
              :class="{ 'log-hit': part.hit }"
              :style="seg.style"
            >{{ part.text }}</span></template></div>
          <ElButton class="log-copy" size="small" text @click="copyLog(log)">复制</ElButton>
        </div>
        <div class="term-input">
          <span class="term-prompt">$</span>
          <input
            ref="inputRef"
            v-model="inputText"
            class="term-field"
            placeholder="输入命令，回车执行"
            :disabled="sending"
            @keyup.enter="sendInput"
            @keydown.up.prevent="historyUp"
            @keydown.down.prevent="historyDown"
          />
        </div>
      </div>
    </div>
  </div>
</template>

<style>
/* 终端字形兜底：浏览器会把 U+2500–257F（Box Drawing）判给中文 fallback 字体，
   而微软雅黑这类字体用 ASCII 近似（- | _）合成这些字形，启动横幅就碎成乱码。
   用 unicode-range 把这段码位强制绑到西文等宽字体上。

   注意字体顺序必须和 .log-box 的 font-family 完全一致：
   src 里第一项能装上的 local 就决定字形，若它和正文所用字体不是同一个，
   同一行的 ASCII 与制表符宽度会差一截（实测 Cascadia 7.62px vs Consolas 7.15px），
   横幅照样横向错位。
   绝不能放 MS Gothic：它的 U+2500(─) 是全角 1em、U+2554(╔) 却是半角 0.5em，
   同一行里一半字符宽一倍，双线框会断成互相错开的碎块。 */
@font-face {
  font-family: 'NebulaBox';
  src: local('Cascadia Mono'), local('Cascadia Code'), local('Consolas'),
    local('DejaVu Sans Mono'), local('Menlo'), local('Courier New');
  unicode-range: U+2500-257F, U+2580-259F, U+25A0-25FF, U+2190-21FF;
}
</style>

<style scoped>
.page {
  width: 100%;
  height: 100%;
  display: flex;
  flex-direction: column;
  /* 终端固定深色：跟左侧 IDE 侧栏一致，不跟随面板明暗（终端本来就该是深色） */
  --log-bg: #0d1117;
  --log-border: #21262d;
  --log-text: #c9d1d9;
  --log-dim: #8b949e;
  --log-warn: #d29922;
  --log-error: #f85149;
  --log-hit: rgba(88, 166, 255, 0.4);
  --log-hover: rgba(255, 255, 255, 0.05);
}

.log-panel {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  animation: log-panel-in 0.45s cubic-bezier(0.34, 1.56, 0.64, 1) both;
}

/* 去掉终端区域的一切“卡片”痕迹：边框、圆角、底板、投影 */
.page,
.log-panel {
  border: 0 !important;
  border-radius: 0 !important;
  box-shadow: none !important;
  background: transparent !important;
}

@keyframes log-panel-in {
  from {
    opacity: 0;
    transform: translateY(12px) scale(0.97);
  }
  60% {
    opacity: 1;
    transform: translateY(-3px) scale(1.005);
  }
  to {
    opacity: 1;
    transform: translateY(0) scale(1);
  }
}

.log-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  margin-bottom: 12px;
}

.log-count {
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

.log-toolbar-right {
  display: flex;
  align-items: center;
  gap: 12px;
}

.log-filter {
  width: 200px;
}

.log-actions {
  display: flex;
  gap: 8px;
}

.log-box {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 10px 16px 14px;
  border-radius: 0;
  border: 0;
  background: var(--log-bg);
  /* 铺满：横向抵消外层 tab 容器的内边距 */
  margin: 0 -16px;
  font-family: 'NebulaBox', 'Cascadia Mono', 'Cascadia Code', 'Consolas',
    'DejaVu Sans Mono', 'Menlo', 'Microsoft YaHei', monospace;
  font-size: 13px;
  line-height: 1.25;
}

.log-item {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  padding: 0 6px;
  margin: 0;
  border: 0;
  border-radius: 0;
  background: transparent;
  transition: background 0.12s;
  /* 撑到内容宽度：长行横向滚动，不再折成两行（折行会让一条日志看起来被锯断） */
  width: max-content;
  min-width: 100%;
  box-sizing: border-box;
}

.log-item:hover {
  background: var(--log-hover);
}

.term-input {
  display: flex;
  align-items: center;
  gap: 6px;
  min-height: 24px;
  padding: 4px 0 0;
}

.term-prompt {
  color: #58a6ff;
  font-weight: 600;
}

.term-field {
  flex: 1;
  min-width: 0;
  padding: 0;
  border: 0;
  outline: none;
  background: transparent;
  color: var(--log-text);
  font-family: inherit;
  font-size: 13px;
  line-height: 1.55;
  height: 20px;
  caret-color: #58a6ff;
}

.term-field::placeholder {
  color: var(--log-dim);
}

.log-line {
  flex: 1;
  min-width: 0;
  /* 终端语义：不折行，超宽由 .log-box 横向滚动 */
  white-space: pre;
  word-break: normal;
  animation: log-line-in 0.25s ease-out;
}

.log-hit {
  background: var(--log-hit);
  border-radius: 2px;
}

.log-copy {
  flex-shrink: 0;
  height: auto;
  padding: 0;
  line-height: 1.6;
  font-size: 12px;
  color: #8b949e;
  opacity: 0;
  transition: opacity 0.15s;
}

.log-item:hover .log-copy {
  opacity: 1;
}

@media (hover: none) {
  .log-copy {
    opacity: 1;
  }
}

@media (max-width: 768px) {
  .log-toolbar {
    flex-direction: column;
    align-items: stretch;
    gap: 8px;
  }

  .log-toolbar-right {
    flex-wrap: wrap;
  }

  .log-filter {
    flex: 1 1 160px;
    width: auto;
    min-width: 0;
  }

  .log-actions {
    flex-wrap: wrap;
  }
}

@keyframes log-line-in {
  from {
    opacity: 0;
    transform: translateY(4px);
  }
  to {
    opacity: 1;
    transform: translateY(0);
  }
}

.log-debug {
  color: var(--log-dim);
}

.log-info {
  color: var(--log-text);
}

.log-warning {
  color: var(--log-warn);
}

.log-error {
  color: var(--log-error);
}

.log-empty {
  padding-top: 40px;
  text-align: center;
  color: var(--log-dim);
}

.log-input {
  display: flex;
  gap: 8px;
  margin-top: 12px;
}

.log-input-wrap {
  flex: 1;
  position: relative;
}

.log-input-field {
  width: 100%;
}

.log-history {
  position: absolute;
  left: 0;
  right: 0;
  bottom: calc(100% + 6px);
  max-height: 112px;
  overflow-y: auto;
  padding: 4px;
  border: 1px solid #30363d;
  border-radius: 8px;
  background: #161b22;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.45);
  z-index: 20;
}

.log-history-item {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 7px 10px;
  border-radius: 6px;
  color: #c9d1d9;
  font-family: 'Consolas', 'Monaco', 'Courier New', monospace;
  font-size: 13px;
  line-height: 1.5;
  cursor: pointer;
  transition: background 0.12s, color 0.12s;
}

.log-history-cmd {
  flex: 1;
  min-width: 0;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.log-history-count {
  flex-shrink: 0;
  padding: 0 6px;
  border-radius: 8px;
  background: #21262d;
  color: #8b949e;
  font-size: 11px;
  line-height: 1.6;
}

.log-history-item:hover {
  background: #1f6feb;
  color: #fff;
}

.log-history-item:hover .log-history-count {
  background: rgba(255, 255, 255, 0.2);
  color: #fff;
}

.log-command {
  color: #58a6ff;
}
</style>
