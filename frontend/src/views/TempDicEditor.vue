<template>
  <div class="temp-dic">
    <div class="temp-dic-editor">
      <MonacoEditor v-model="source" :language="language" @ready="onEditorReady" />
    </div>
    <div v-if="ideDebug.panelOpen" class="temp-dic-output">
      <RunOutputPanel
        v-model:tab="ideDebug.panelTab"
        :path="ideDebug.path"
        :output="ideDebug.output"
        :problems="ideDebug.problems"
        :session="ideDebug.session"
        :line="ideDebug.line"
        draggable
        closable
        @close="closePanel"
      />
    </div>
  </div>
</template>

<script setup>
import { computed, ref, watch, inject, nextTick, onBeforeUnmount } from 'vue'
import MonacoEditor from '@/components/MonacoEditor.vue'
import RunOutputPanel from '@/components/RunOutputPanel.vue'
import { monaco } from '@/monacoNebula.js'
import {
  ideDebug,
  runPlain,
  openPanel,
  closePanel,
  breakpointsOf,
  hasBreakpoints,
  toggleBreakpoint,
  startDebug,
  resume,
} from '@/ideDebug.js'
import { tempDicOf } from '@/tempDic.js'

// 临时词库：只存在内存，不落盘。
// 外观和运行方式与普通文件标签一致：Monaco 铺满编辑区，结果进底部输出面板。
// 每个标签对应 tempDic.js 里的一份独立内容，可多开（.n 普通词库 / .wn 网页词库）。
const props = defineProps({
  tempId: { type: String, default: '' },
})

const runRequest = inject('runRequest', null)
const running = ref(false)

const doc = computed(() => tempDicOf(props.tempId))
const language = computed(() => (doc.value?.kind === 'wn' ? 'nebula-web' : 'nebula'))
const isWeb = computed(() => doc.value?.kind === 'wn')
const source = computed({
  get: () => doc.value?.source ?? '',
  set: (val) => {
    if (doc.value) doc.value.source = val
  },
})

// ================= 断点（行号左侧红点，仅普通 .n 词库） =================
let debugEditor = null
let bpDecorations = []
let bpHoverDecorations = []
let bpHoverLine = 0
let bpListeners = []

function currentPath() {
  return doc.value?.runPath || ''
}

function renderBreakpoints() {
  if (!debugEditor || !doc.value) return
  const lines = isWeb.value ? [] : breakpointsOf(currentPath())
  bpDecorations = debugEditor.deltaDecorations(
    bpDecorations,
    lines.map((line) => ({
      range: new monaco.Range(line, 1, line, 1),
      options: {
        glyphMarginClassName: 'temp-bp-glyph',
        glyphMarginHoverMessage: { value: `断点：第 ${line} 行，单击移除` },
      },
    })),
  )
  const hover = bpHoverLine
  bpHoverLine = -1
  renderBreakpointHover(hover)
}

function renderBreakpointHover(line) {
  if (!debugEditor) return
  const target =
    !isWeb.value && line > 0 && !breakpointsOf(currentPath()).includes(line) ? line : 0
  if (target === bpHoverLine) return
  bpHoverLine = target
  bpHoverDecorations = debugEditor.deltaDecorations(
    bpHoverDecorations,
    target
      ? [
          {
            range: new monaco.Range(target, 1, target, 1),
            options: {
              glyphMarginClassName: 'temp-bp-glyph-hover',
              glyphMarginHoverMessage: { value: '单击以添加断点' },
            },
          },
        ]
      : [],
  )
}

// ================= 运行 =================
async function run() {
  if (running.value || !doc.value) return
  running.value = true
  try {
    // 有断点时走调试会话（等同文件标签 F5），否则普通运行
    if (!isWeb.value && hasBreakpoints(currentPath())) {
      await startDebug({ path: currentPath(), content: doc.value.source, stopOnEntry: false })
    } else {
      await runPlain(currentPath(), doc.value.source)
    }
  } catch (e) {
    const text = e?.message || '运行失败'
    ideDebug.error = text
    ideDebug.problems = [{ line: 0, text, level: 'error' }]
    openPanel('problems')
  } finally {
    running.value = false
  }
}

// F5 / 侧栏运行：暂停时继续，空闲时运行（与文件标签一致）
function runShortcut() {
  if (ideDebug.session === 'paused') {
    resume('continue')
    return
  }
  if (ideDebug.session !== 'idle') return
  run()
}

function onEditorReady(editor) {
  debugEditor = editor
  for (const d of bpListeners) {
    try {
      d.dispose()
    } catch (e) {
      // 编辑器已销毁，忽略。
    }
  }
  bpListeners = [
    editor.onMouseDown((e) => {
      if (isWeb.value) return
      if (e.target.type !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN) return
      const line = e.target.position && e.target.position.lineNumber
      if (!line || !currentPath()) return
      toggleBreakpoint(currentPath(), line)
      renderBreakpoints()
    }),
    editor.onMouseMove((e) => {
      if (isWeb.value) {
        renderBreakpointHover(0)
        return
      }
      const onGlyph = e.target.type === monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN
      renderBreakpointHover(onGlyph && e.target.position ? e.target.position.lineNumber : 0)
    }),
    editor.onMouseLeave(() => renderBreakpointHover(0)),
    editor.onDidChangeModel(() => renderBreakpoints()),
  ]
  editor.addAction({
    id: 'tempDic.run',
    label: '运行临时词库',
    keybindings: [monaco.KeyCode.F5, monaco.KeyMod.CtrlCmd | monaco.KeyCode.Enter],
    run: () => runShortcut(),
  })
  renderBreakpoints()
}

// 切换临时词库时按新路径重画断点
watch(
  () => doc.value?.runPath,
  () => {
    bpHoverLine = 0
    nextTick(renderBreakpoints)
  },
)

// 左侧「运行和调试」的运行按钮只触发当前这个临时词库
watch(runRequest, (req) => {
  if (!req || req.done || req.path !== props.tempId) return
  req.done = true
  runShortcut()
})

onBeforeUnmount(() => {
  for (const d of bpListeners) {
    try {
      d.dispose()
    } catch (e) {
      // 忽略
    }
  }
  bpListeners = []
  debugEditor = null
})
</script>

<style scoped>
.temp-dic {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
}

.temp-dic-editor {
  flex: 1;
  min-height: 0;
  overflow: hidden;
}

/* 底部输出面板：与文件编辑标签的运行输出面板同一套样式 */
.temp-dic-output {
  flex: 0 0 auto;
  height: 200px;
  min-height: 120px;
  display: flex;
  flex-direction: column;
  border-top: 1px solid var(--el-border-color-lighter);
  background: var(--el-bg-color);
}
</style>

<style>
/* 断点红点：Monaco 动态生成的节点带不上 scoped 属性，样式必须放全局 */
.temp-bp-glyph,
.temp-bp-glyph-hover {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  cursor: pointer;
}

.temp-bp-glyph::after,
.temp-bp-glyph-hover::after {
  content: '';
  width: 11px;
  height: 11px;
  border-radius: 50%;
  box-sizing: border-box;
}

.temp-bp-glyph::after {
  background: #e24b4a;
}

/* 悬停时的空心红点（VSCode 同款） */
.temp-bp-glyph-hover::after {
  border: 1px solid rgba(226, 75, 74, 0.7);
  background: rgba(226, 75, 74, 0.18);
}
</style>
