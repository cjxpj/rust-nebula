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
})
const emit = defineEmits(['update:modelValue', 'ready'])

const isDarkMode = inject('isDarkMode', ref(true))
const container = ref(null)
let editor = null
let saveAction = null
let suppress = false

// 词库文件（.n / .wn）用自定义高亮主题，其余文件用 Monaco 默认主题
function themeName() {
  if (props.language === 'nebula' || props.language === 'nebula-web') {
    return isDarkMode.value ? 'nebula-dark' : 'nebula-light'
  }
  return isDarkMode.value ? 'vs-dark' : 'vs'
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
    theme: themeName(),
  })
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
})

watch(
  () => props.modelValue,
  (val) => {
    if (editor && val !== editor.getValue()) {
      suppress = true
      editor.setValue(val)
      suppress = false
    }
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
  editor?.dispose()
  editor = null
})

// 外部（断点渲染 / 调试高亮）需要拿到编辑器实例
defineExpose({ getEditor: () => editor })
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
</style>
