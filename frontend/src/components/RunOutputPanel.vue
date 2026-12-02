<script setup>
import { computed, ref, onBeforeUnmount } from 'vue'
import { Rank } from '@element-plus/icons-vue'
import { OUTPUT_TAB_DRAG_TYPE } from '@/ideDebug.js'

// 运行输出面板：底部调试面板与「输出」标签页共用同一套渲染。
// 内容由外部传入（底部面板取 ideDebug，标签页取标签快照），组件本身不读全局状态。
const props = defineProps({
  path: { type: String, default: '' },
  output: { type: String, default: '' },
  // 后端 output_segments 的分段结果：[{type:'text',text},{type:'img',src}]。
  // 词库把图片字节写进输出时（`±img=…±` 信封）靠它直接渲染成图片。
  segments: { type: Array, default: () => [] },
  // 运行期间的帧推流画面（data URI），在输出文字上方实时刷新。
  liveFrame: { type: String, default: '' },
  problems: { type: Array, default: () => [] },
  session: { type: String, default: 'idle' },
  line: { type: Number, default: 0 },
  // 当前页：output / problems / preview
  tab: { type: String, default: 'output' },
  // 底部面板：整条标题栏可拖到顶部标签栏
  draggable: { type: Boolean, default: false },
  closable: { type: Boolean, default: false },
})

// 有分段就按分段渲染（文本 + 图片），否则整段当纯文本——纯文本走同一套 <pre> 样式，
// 空白与缩进和以前等价。
const richSegments = computed(() => {
  if (Array.isArray(props.segments) && props.segments.length) return props.segments
  return props.output ? [{ type: 'text', text: props.output }] : []
})

const emit = defineEmits(['update:tab', 'close', 'run'])

// ===== 图片缩放：底部面板与输出标签共用 =====
// 1 = 适应面板宽度（原来的显示），放大后可横向滚动查看像素细节。
const MIN_ZOOM = 0.25
const MAX_ZOOM = 4
const ZOOM_STEP = 1.25

const zoom = ref(1)

const zoomPercent = computed(() => Math.round(zoom.value * 100))

// 只有输出里真的有图片段（或实时帧）时才显示放大 / 缩小
const hasImage = computed(() => !!props.liveFrame || richSegments.value.some((seg) => seg.type === 'img'))

// 1 时保持原来的 max-width / max-height 自适应；其余档按百分比设定宽度并放开上限
const zoomStyle = computed(() =>
  zoom.value === 1
    ? null
    : { width: `${zoomPercent.value}%`, maxWidth: 'none', maxHeight: 'none' },
)

function roundZoom(value) {
  return Math.round(value * 100) / 100
}

function zoomIn() {
  zoom.value = Math.min(MAX_ZOOM, roundZoom(zoom.value * ZOOM_STEP))
}

function zoomOut() {
  zoom.value = Math.max(MIN_ZOOM, roundZoom(zoom.value / ZOOM_STEP))
}

function resetZoom() {
  zoom.value = 1
}

// 预览页在 iframe 里有自己的 document：焦点落进去以后 window 收不到 F5，
// 浏览器就会把整个面板刷新掉。这里在 iframe 内补一道桥，把 F5 转成「运行」。
// 交给外层处理（运行哪个文件由它决定），面板本身不猜。
const frameEl = ref(null)
let frameDoc = null

function onFrameKeydown(e) {
  if (e.key !== 'F5' || e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return
  e.preventDefault()
  e.stopPropagation()
  emit('run')
}

function onFrameLoad() {
  const doc = frameEl.value && frameEl.value.contentDocument
  if (!doc) return
  if (frameDoc && frameDoc !== doc) frameDoc.removeEventListener('keydown', onFrameKeydown, true)
  frameDoc = doc
  // 同一个 document 重复 addEventListener 是幂等的，重新加载后直接挂回去
  doc.addEventListener('keydown', onFrameKeydown, true)
}

onBeforeUnmount(() => {
  if (frameDoc) frameDoc.removeEventListener('keydown', onFrameKeydown, true)
  frameDoc = null
})

// 网页词库（.wn）输出的是 HTML，可以预览；普通词库输出 HTML 片段时也给预览
const previewable = computed(() => {
  if (!props.output) return false
  if (/\.wn$/i.test(props.path || '')) return true
  return /^\s*(?:<!doctype\s+html|<html[\s>])/i.test(props.output)
})

// 从网页词库切到普通词库后停在「预览」会看到空白，自动退回输出页
const activeTab = computed(() => (props.tab === 'preview' && !previewable.value ? 'output' : props.tab))

const stateText = computed(() => {
  if (props.session === 'paused') return `已暂停 · 第 ${props.line} 行`
  if (props.session === 'running') return '调试运行中'
  return ''
})

const dragTitle = computed(() =>
  props.draggable ? '拖到顶部标签栏，在新标签页中查看运行输出' : '',
)

function selectTab(name) {
  if (props.tab !== name) emit('update:tab', name)
}

function onDragStart(e) {
  if (!props.draggable || !e.dataTransfer) return
  e.dataTransfer.effectAllowed = 'copyMove'
  const payload = {
    path: props.path,
    output: props.output,
    segments: props.segments,
    liveFrame: props.liveFrame,
    problems: props.problems,
    session: props.session,
    line: props.line,
    tab: activeTab.value,
  }
  try {
    e.dataTransfer.setData(OUTPUT_TAB_DRAG_TYPE, JSON.stringify(payload))
  } catch (err) {
    // 个别浏览器禁自定义类型时只损失拖拽，面板本身照常可用
  }
}

async function copyOutput() {
  try {
    await navigator.clipboard.writeText(props.output || '')
    ElMessage.success('输出已复制')
  } catch (e) {
    ElMessage.error('复制失败：' + (e?.message || '未知错误'))
  }
}
</script>

<template>
  <div class="run-output">
    <div
      class="run-output-bar"
      :class="{ 'is-draggable': draggable }"
      :draggable="draggable"
      :title="dragTitle"
      @dragstart="onDragStart"
    >
      <ElIcon v-if="draggable" class="run-output-grip"><Rank /></ElIcon>
      <button
        class="run-output-tab"
        :class="{ active: activeTab === 'output' }"
        @click="selectTab('output')"
      >输出</button>
      <button
        class="run-output-tab"
        :class="{ active: activeTab === 'problems' }"
        @click="selectTab('problems')"
      >
        问题
        <span v-if="problems.length" class="run-output-badge">{{ problems.length }}</span>
      </button>
      <button
        v-if="previewable"
        class="run-output-tab"
        :class="{ active: activeTab === 'preview' }"
        @click="selectTab('preview')"
      >预览</button>
      <span class="run-output-spacer" />
      <span v-if="stateText" class="run-output-state">{{ stateText }}</span>
      <template v-if="hasImage && activeTab === 'output'">
        <button class="run-output-action" title="缩小图片" @click="zoomOut">−</button>
        <button class="run-output-zoom" title="恢复默认大小" @click="resetZoom">
          {{ zoomPercent }}%
        </button>
        <button class="run-output-action" title="放大图片" @click="zoomIn">+</button>
      </template>
      <button v-if="output" class="run-output-action" title="复制输出" @click="copyOutput">复制</button>
      <button v-if="closable" class="run-output-close" title="关闭面板" @click="emit('close')">✕</button>
    </div>

    <div v-if="activeTab === 'output' && liveFrame" class="run-output-live">
      <img class="run-output-img" :src="liveFrame" :style="zoomStyle" alt="实时画面" />
    </div>
    <pre v-if="activeTab === 'output' && output" class="run-output-text"><template v-for="(seg, i) in richSegments" :key="i"><span v-if="seg.type === 'text'">{{ seg.text }}</span><img v-else class="run-output-img" :src="seg.src" :style="zoomStyle" alt="词库图片" /></template></pre>
    <div v-else-if="activeTab === 'output' && !liveFrame" class="run-output-empty">暂无运行输出</div>
    <div v-else-if="activeTab === 'problems'" class="run-output-problems">
      <div v-if="!problems.length" class="run-output-empty">没有诊断信息</div>
      <div v-for="(p, i) in problems" :key="i" class="run-output-problem">
        <span class="run-output-level" :class="p.level">{{ p.level === 'error' ? '错误' : '警告' }}</span>
        <span v-if="p.line" class="run-output-line">第 {{ p.line }} 行</span>
        <span class="run-output-problem-text">{{ p.text }}</span>
      </div>
    </div>
    <div v-else class="run-output-preview">
      <iframe
        ref="frameEl"
        class="run-output-frame"
        :srcdoc="output"
        sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-modals"
        @load="onFrameLoad"
      />
    </div>
  </div>
</template>

<style scoped>
.run-output {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  background: var(--el-bg-color);
}

.run-output-bar {
  flex: none;
  display: flex;
  align-items: center;
  gap: 2px;
  padding: 0 6px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  background: var(--el-fill-color-light);
  user-select: none;
}

/* 底部面板：整条标题栏可拖到顶部标签栏，用抓手图标提示可拖 */
.run-output-bar.is-draggable {
  cursor: grab;
}

.run-output-bar.is-draggable:active {
  cursor: grabbing;
}

.run-output-grip {
  flex: none;
  margin-right: 2px;
  font-size: 13px;
  opacity: 0.5;
}

.run-output-tab {
  display: inline-flex;
  align-items: center;
  padding: 6px 8px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  background: none;
  border: none;
  border-bottom: 2px solid transparent;
  cursor: pointer;
}

.run-output-tab:hover {
  color: var(--el-text-color-primary);
}

.run-output-tab.active {
  color: var(--el-text-color-primary);
  border-bottom-color: var(--el-color-primary);
}

.run-output-badge {
  margin-left: 4px;
  padding: 0 5px;
  font-size: 11px;
  line-height: 15px;
  border-radius: 8px;
  background: var(--el-color-primary-light-9);
  color: var(--el-color-primary);
}

.run-output-spacer {
  flex: 1;
}

.run-output-state {
  margin-right: 6px;
  font-size: 11px;
  color: var(--el-color-warning);
}

.run-output-action {
  padding: 2px 6px;
  font-size: 11px;
  color: var(--el-text-color-secondary);
  background: none;
  border: none;
  border-radius: 4px;
  cursor: pointer;
}

.run-output-action:hover {
  color: var(--el-color-primary);
  background: var(--el-fill-color);
}

/* 缩放比例：点一下回到默认大小 */
.run-output-zoom {
  min-width: 40px;
  padding: 2px 4px;
  font-size: 11px;
  font-variant-numeric: tabular-nums;
  color: var(--el-text-color-secondary);
  background: none;
  border: none;
  border-radius: 4px;
  cursor: pointer;
}

.run-output-zoom:hover {
  color: var(--el-color-primary);
  background: var(--el-fill-color);
}

.run-output-close {
  padding: 2px 6px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  background: none;
  border: none;
  border-radius: 4px;
  cursor: pointer;
}

.run-output-close:hover {
  color: var(--el-text-color-primary);
  background: var(--el-fill-color);
}

.run-output-text {
  flex: 1;
  min-height: 0;
  margin: 0;
  padding: 8px 10px;
  overflow: auto;
  font-size: 12px;
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-word;
  color: var(--el-text-color-regular);
}

/* 输出里的图片段：白底衬一下透明 PNG，别被 pre 的行高挤扁；水平居中显示 */
.run-output-img {
  display: block;
  max-width: 100%;
  max-height: 420px;
  margin: 6px auto;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 4px;
  background: #fff;
}

/* 实时帧：运行期间显示在输出文字上方，自身可滚动，避免撑开整个面板 */
.run-output-live {
  flex: 0 1 auto;
  min-height: 0;
  max-height: 460px;
  overflow: auto;
  padding: 4px 10px;
}

.run-output-problems {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 4px 0;
}

.run-output-problem {
  display: flex;
  align-items: baseline;
  gap: 6px;
  padding: 3px 10px;
  font-size: 12px;
  line-height: 1.5;
}

.run-output-level {
  flex: none;
  padding: 0 4px;
  font-size: 11px;
  border-radius: 3px;
}

.run-output-level.error {
  color: var(--el-color-danger);
  background: var(--el-color-danger-light-9);
}

.run-output-level.warning {
  color: var(--el-color-warning);
  background: var(--el-color-warning-light-9);
}

.run-output-line {
  flex: none;
  font-size: 11px;
  color: var(--el-text-color-secondary);
}

.run-output-problem-text {
  flex: 1;
  min-width: 0;
  word-break: break-word;
}

.run-output-empty {
  padding: 14px;
  font-size: 12px;
  text-align: center;
  color: var(--el-text-color-secondary);
}

.run-output-preview {
  flex: 1;
  min-height: 0;
  display: flex;
}

.run-output-frame {
  flex: 1;
  min-height: 0;
  width: 100%;
  border: 0;
  background: #fff;
}
</style>
