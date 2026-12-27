<script setup>
import { ref, onMounted, onBeforeUnmount, watch, inject } from 'vue'
import * as monaco from 'monaco-editor/esm/vs/editor/editor.api'
import 'monaco-editor/esm/vs/editor/browser/widget/codeEditor/codeEditorWidget.js'
import 'monaco-editor/esm/vs/editor/browser/coreCommands.js'
import 'monaco-editor/esm/vs/editor/contrib/bracketMatching/browser/bracketMatching.js'
import 'monaco-editor/esm/vs/editor/contrib/clipboard/browser/clipboard.js'
import 'monaco-editor/esm/vs/editor/contrib/comment/browser/comment.js'
import 'monaco-editor/esm/vs/editor/contrib/contextmenu/browser/contextmenu.js'
import 'monaco-editor/esm/vs/editor/contrib/cursorUndo/browser/cursorUndo.js'
import 'monaco-editor/esm/vs/editor/contrib/dnd/browser/dnd.js'
import 'monaco-editor/esm/vs/editor/contrib/find/browser/findController.js'
import 'monaco-editor/esm/vs/editor/contrib/folding/browser/folding.js'
import 'monaco-editor/esm/vs/editor/contrib/hover/browser/hoverContribution.js'
import 'monaco-editor/esm/vs/editor/contrib/indentation/browser/indentation.js'
import 'monaco-editor/esm/vs/editor/contrib/lineSelection/browser/lineSelection.js'
import 'monaco-editor/esm/vs/editor/contrib/linesOperations/browser/linesOperations.js'
import 'monaco-editor/esm/vs/editor/contrib/links/browser/links.js'
import 'monaco-editor/esm/vs/editor/contrib/multicursor/browser/multicursor.js'
import 'monaco-editor/esm/vs/editor/contrib/smartSelect/browser/smartSelect.js'
import 'monaco-editor/esm/vs/editor/contrib/suggest/browser/suggestController.js'
import 'monaco-editor/esm/vs/editor/contrib/toggleTabFocusMode/browser/toggleTabFocusMode.js'
import 'monaco-editor/esm/vs/editor/contrib/unicodeHighlighter/browser/unicodeHighlighter.js'
import 'monaco-editor/esm/vs/editor/contrib/wordHighlighter/browser/wordHighlighter.js'
import 'monaco-editor/esm/vs/editor/contrib/wordOperations/browser/wordOperations.js'
import 'monaco-editor/esm/vs/editor/contrib/wordPartOperations/browser/wordPartOperations.js'
import 'monaco-editor/esm/vs/basic-languages/monaco.contribution'
import 'monaco-editor/esm/vs/language/css/monaco.contribution'
import 'monaco-editor/esm/vs/language/html/monaco.contribution'
import 'monaco-editor/esm/vs/language/json/monaco.contribution'
import 'monaco-editor/esm/vs/base/browser/ui/codicons/codicon/codicon.css'
import 'monaco-editor/esm/vs/base/browser/ui/codicons/codicon/codicon-modifiers.css'
import EditorWorker from '../../node_modules/monaco-editor/esm/vs/editor/editor.worker.js?worker'
import JsonWorker from '../../node_modules/monaco-editor/esm/vs/language/json/json.worker.js?worker'
import CssWorker from '../../node_modules/monaco-editor/esm/vs/language/css/css.worker.js?worker'
import HtmlWorker from '../../node_modules/monaco-editor/esm/vs/language/html/html.worker.js?worker'
// 注册 nebula 语言、分词器与 nebula-dark / nebula-light 高亮主题（与词库调试共用配置）
import '@/monacoNebula.js'
import { acquireModel, releaseModel } from '@/editorModels.js'

self.MonacoEnvironment = {
  getWorker(_, label) {
    if (label === 'json') return new JsonWorker()
    if (label === 'css' || label === 'scss' || label === 'less') return new CssWorker()
    if (label === 'html' || label === 'handlebars' || label === 'razor') return new HtmlWorker()
    return new EditorWorker()
  },
}

const props = defineProps({
  modelValue: { type: String, default: '' },
  language: { type: String, default: 'plaintext' },
  save: { type: Function, default: null },
  // 返回格式化后的文本（null / 空表示无需改动），同时挂到右键菜单与 Shift+Alt+F
  format: { type: Function, default: null },
  // 传了文件路径就使用共享 model：同一文件在主编辑组和拆分窗格里打开时，
  // 两边指向同一个 ITextModel，输入 / 撤销 / 保存后状态天然同步
  modelPath: { type: String, default: '' },
  // 大文件懒加载未加载完时只读预览，加载全部后恢复编辑
  readOnly: { type: Boolean, default: false },
})
const emit = defineEmits(['update:modelValue', 'ready'])

const isDarkMode = inject('isDarkMode', ref(true))
const container = ref(null)
let editor = null
let saveAction = null
let formatAction = null
let formatting = false
let suppress = false
let tempModel = null
// 每个文件的光标 / 滚动位置：切换 model 后恢复，不然切标签就跳回顶部
const viewStates = new Map()

// 词库文件（.n / .wn）用自定义高亮主题，其余文件用 Monaco 默认主题
function themeName() {
  if (props.language === 'nebula' || props.language === 'nebula-web') {
    return isDarkMode.value ? 'nebula-dark' : 'nebula-light'
  }
  return isDarkMode.value ? 'vs-dark' : 'vs'
}

// 把共享 model 的当前文本同步回父组件（可能是另一个编辑器组先改的）
function syncFromModel() {
  const model = editor?.getModel()
  if (!model) return
  const text = model.getValue()
  if (text !== props.modelValue) emit('update:modelValue', text)
}

function attachSharedModel(path) {
  if (!editor || !path) return
  const model = acquireModel(path, props.modelValue, props.language)
  if (!model) return
  editor.setModel(model)
  // 换 model 会丢掉滚动位置，按文件恢复回去
  const viewState = viewStates.get(path)
  if (viewState) editor.restoreViewState(viewState)
  if (tempModel && tempModel !== model) {
    tempModel.dispose()
    tempModel = null
  }
  syncFromModel()
}

onMounted(() => {
  editor = monaco.editor.create(container.value, {
    value: props.modelValue,
    language: props.language,
    lineNumbers: 'on',
    // 行号列按实际位数收窄（默认 5 个字符会把行号推得很远，断点红点和行号之间留一大段空白）
    lineNumbersMinChars: 1,
    // 断点要靠 glyph 边距：IDE 的「运行和调试」在行号左侧点红点
    glyphMargin: true,
    automaticLayout: true,
    minimap: { enabled: false },
    scrollBeyondLastLine: false,
    fontSize: 13,
    wordWrap: 'off',
    readOnly: props.readOnly,
    theme: themeName(),
  })
  tempModel = editor.getModel()
  if (props.modelPath) attachSharedModel(props.modelPath)
  emit('ready', editor)
  editor.onDidChangeModelContent(() => {
    if (suppress) return
    emit('update:modelValue', editor.getValue())
  })
  if (props.save) {
    saveAction = editor.addAction({
      id: 'monacoEditor.save',
      label: '保存',
      keybindings: [monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS],
      run: () => props.save(),
    })
  }
  if (props.format) {
    formatAction = editor.addAction({
      id: 'monacoEditor.format',
      label: '格式化词库',
      keybindings: [monaco.KeyMod.Shift | monaco.KeyMod.Alt | monaco.KeyCode.KeyF],
      contextMenuGroupId: '1_modification',
      contextMenuOrder: 10,
      run: () => formatNow(),
    })
  }
})

// 调用父组件格式化，并用一次编辑操作替换全文（保留撤销栈与光标逻辑）
async function formatNow() {
  if (!props.format || formatting) return
  const model = editor?.getModel()
  if (!model) return
  const current = model.getValue()
  if (!current.trim()) return
  formatting = true
  try {
    const next = await props.format(current)
    // 等待期间用户继续输入时放弃回填，避免覆盖新改动
    if (typeof next !== 'string' || next === current || model.getValue() !== current) return
    editor.pushUndoStop()
    editor.executeEdits('monacoEditor.format', [
      { range: model.getFullModelRange(), text: next },
    ])
    editor.pushUndoStop()
  } finally {
    formatting = false
  }
}

// 切换文件：换到那个文件的共享 model（同文件在其他组里可能已经有内容）
watch(
  () => props.modelPath,
  (path, oldPath) => {
    if (!editor) return
    if (oldPath) {
      const state = editor.saveViewState()
      if (state) viewStates.set(oldPath, state)
      releaseModel(oldPath)
    } else if (path) {
      // 从只读预览的临时 model 切到共享 model 时保留当前滚动位置
      const state = editor.saveViewState()
      if (state && !viewStates.has(path)) viewStates.set(path, state)
    }
    if (!path) {
      if (oldPath) {
        tempModel = monaco.editor.createModel(props.modelValue || '', props.language)
        editor.setModel(tempModel)
        editor.updateOptions({ readOnly: props.readOnly })
      }
      return
    }
    attachSharedModel(path)
    editor.updateOptions({ readOnly: props.readOnly })
  },
)

watch(
  () => props.modelValue,
  (val) => {
    if (!editor) return
    const model = editor.getModel()
    if (!model) return
    const current = model.getValue()
    if (val === current) return
    suppress = true
    // 大文件懒加载分块追加：只往尾部增量写入，避免每次把整篇文本重新 setValue 导致卡顿
    if (current && val.length > current.length && val.startsWith(current)) {
      const end = model.getPositionAt(current.length)
      model.pushEditOperations(
        [],
        [
          {
            range: new monaco.Range(end.lineNumber, end.column, end.lineNumber, end.column),
            text: val.slice(current.length),
          },
        ],
        () => null,
      )
    } else {
      editor.setValue(val)
    }
    suppress = false
  },
)

watch(
  () => props.readOnly,
  (readOnly) => {
    editor?.updateOptions({ readOnly })
  },
)

// 切换标签时同步 Monaco 的语言高亮与主题
watch(
  () => props.language,
  (lang) => {
    const model = editor?.getModel()
    if (model) monaco.editor.setModelLanguage(model, lang)
    editor?.updateOptions({ theme: themeName() })
  },
)

watch(isDarkMode, () => {
  editor?.updateOptions({ theme: themeName() })
})

onBeforeUnmount(() => {
  saveAction?.dispose()
  saveAction = null
  formatAction?.dispose()
  formatAction = null
  if (props.modelPath) releaseModel(props.modelPath)
  tempModel?.dispose()
  tempModel = null
  editor?.dispose()
  editor = null
})

// 外部（断点渲染 / 调试高亮 / 工具栏格式化）需要拿到编辑器实例或触发格式化
defineExpose({ getEditor: () => editor, getModel: () => editor?.getModel() || null, formatNow })
</script>

<template>
  <div ref="container" class="monaco-editor-host"></div>
</template>

<style scoped>
.monaco-editor-host {
  width: 100%;
  height: 100%;
  min-height: 300px;
}

/* Monaco 自带 1px 蓝色焦点外框，会在标签下方多出一条线，和标签页断开 */
.monaco-editor-host :deep(.monaco-editor) {
  outline: none;
}
</style>
