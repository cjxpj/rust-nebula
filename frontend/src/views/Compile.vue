<template>
  <div class="page">
    <div class="page-header page-header-flex">
      <div class="page-header-actions">
        <span class="build-title">编译词库</span>
        <ElRadioGroup
          v-model="target"
          class="target-group"
          size="small"
          :disabled="building || running"
        >
          <ElRadioButton
            value="exe"
            :disabled="!compileEnv.windows"
            title="Windows 单文件运行器（只静态链接引擎，无外部依赖）"
          >Windows exe</ElRadioButton>
          <ElRadioButton
            value="linux"
            :disabled="!compileEnv.linux"
            title="Linux 单文件运行器（只静态链接引擎，无外部依赖）"
          >Linux 运行器</ElRadioButton>
          <ElRadioButton
            value="apk"
            :disabled="!compileEnv.apk"
            title="Android APK（把启动词库预置进安装包）"
          >Android APK</ElRadioButton>
        </ElRadioGroup>

        <ElInput
          v-model="activePath"
          class="path-input"
          size="small"
          placeholder="词库 .n 文件路径（exe / linux / apk 共用）"
          @change="loadDicContent"
        />
        <ElButton
          class="load-btn"
          size="small"
          title="按上方路径重新加载文件内容"
          @click="loadDicContent"
        >加载</ElButton>
        <ElButton
          size="small"
          title="填入与引擎内置一致的启动词库模板（含设置工作目录与建服务器逻辑，可在此基础上修改）"
          @click="fillDefaultStart"
        >默认模板</ElButton>

        <ElButton
          class="save-btn"
          size="small"
          :icon="DocumentChecked"
          :loading="saving"
          title="保存当前文件"
          @click="saveContent"
        >保存</ElButton>
        <ElButton
          v-if="!isApk"
          class="run-btn"
          size="small"
          :icon="VideoPlay"
          :loading="running"
          :disabled="!runSupported"
          title="运行本机编译产物（触发词 main，执行 [f]main）"
          @click="runDic"
        >运行</ElButton>
        <ElButton
          class="build-btn"
          size="small"
          :icon="Box"
          :loading="building"
          :disabled="!targetReady"
          :title="target === 'apk' ? '把启动词库预置进 APK 并打包（需 Windows 打包机）' : '编译词库为独立可执行文件'"
          @click="buildDic"
        >{{ isApk ? '打包' : '编译' }}</ElButton>
        <ElButton
          v-if="!isApk"
          class="build-run-btn"
          type="primary"
          size="small"
          :icon="RefreshRight"
          :loading="building || running"
          :disabled="!targetReady"
          title="编译并运行（触发词 main，执行 [f]main）"
          @click="buildAndRunDic"
        >编译并运行</ElButton>
      </div>
    </div>

    <ElAlert
      v-if="!targetReady"
      type="warning"
      title="当前平台无法打包"
      :description="platformTip"
      :closable="false"
      show-icon
      class="platform-alert"
    />

    <ElAlert
      v-if="isApk && dicContent && !/设置工作目录/.test(dicContent)"
      type="info"
      title="手机端默认工作目录即 Documents/Nebula"
      description="词库不设置工作目录也正常：数据默认直接写入 Documents/Nebula。若希望与内置启动词库一致、把数据放到 NebulaData 子目录，可在头部加 $设置工作目录 NebulaData$。"
      :closable="false"
      show-icon
      class="platform-alert"
    />

    <!-- 词库编辑器 -->
    <div ref="editorEl" class="dic-editor" />

    <div class="form-hint">
      {{ hintText }}
    </div>

    <!-- 编译输出 -->
    <div class="output-zone">
      <div v-if="building || running" class="output-placeholder">
        <ElEmpty
          :description="building ? (isApk ? '正在 Gradle 打包 APK，请耐心等待…' : '正在编译打包，首次编译需构建引擎依赖，请稍候…') : '正在运行（触发词 main，执行 [f]main）…'"
          :image-size="60"
        />
      </div>
      <template v-else>
        <div v-if="buildError" class="error-box">{{ buildError }}</div>
        <div v-if="runErr" class="error-box">{{ runErr }}</div>
        <div v-if="buildResult" class="build-result">
          <div v-if="buildResult.output" class="build-output">
            <div class="build-output-label">产物已生成</div>
            <div class="build-output-path">{{ buildResult.output }}</div>
          </div>
          <pre v-if="buildResult.log" class="build-log">{{ buildResult.log }}</pre>
        </div>
        <div v-if="runOutput" class="build-result">
          <div class="build-output-label">运行输出（[f]main）</div>
          <pre class="build-log">{{ runOutput }}</pre>
        </div>
        <div v-if="!buildResult && !runOutput && !buildError && !runErr" class="output-placeholder">
          <ElEmpty
            :description="isApk ? '选择「启动词库文件」，点击「打包」生成内置该词库的 APK' : '点击「编译」打包，点击「运行」执行 [f]main'"
            :image-size="60"
          />
        </div>
      </template>
    </div>
  </div>
</template>

<script setup>
import { ref, computed, onMounted, onBeforeUnmount, watch, inject } from 'vue'
import { Box, VideoPlay, RefreshRight, DocumentChecked } from '@element-plus/icons-vue'
import { monaco, loadDicFuncs, addScopedKeybinding } from '@/monacoNebula.js'
import { apiPost } from '@/api.js'

/* ================= 主题 ================= */
const isDarkMode = inject('isDarkMode')

/* ================= 平台/目标 ================= */
const compileEnv = ref({ windows: false, runner: false, linux: false, apk: false, host: '' })
// 目标平台：exe（Windows 单文件）/ linux（ELF 运行器）/ apk（Android 安装包）
const target = ref('exe')
const isApk = computed(() => target.value === 'apk')

function envReady(t) {
  // 可用性 = 是否找得到该目标平台对应的预编译运行器（与宿主平台无关）。
  if (t === 'exe') return compileEnv.value.windows
  if (t === 'linux') return compileEnv.value.linux
  if (t === 'apk') return compileEnv.value.apk
  return false
}
const targetReady = computed(() => envReady(target.value))
// 本机运行仅对「主机平台编译的产物」有效：exe 在 Windows 主机、linux 在 Linux 主机
const runSupported = computed(() => {
  if (target.value === 'apk') return false
  const want = target.value === 'exe' ? 'windows' : 'linux'
  return compileEnv.value.host === want
})

const platformTip = computed(() => {
  switch (target.value) {
    case 'exe':
      return compileEnv.value.windows
        ? '使用引擎内置编译器 + 随包预编译的 Windows 运行器（nebula-dic.exe），无需外部工具链；产物为只静态链接引擎的单文件运行器。'
        : '未找到 Windows 运行器 nebula-dic.exe：请先 cargo build -p nebula-dic --release，或随包提供该文件。'
    case 'linux':
      return compileEnv.value.linux
        ? '使用引擎内置编译器 + 随包预编译的 Linux 运行器（nebula-dic），无需外部工具链；产物为只静态链接引擎的单文件 ELF。'
        : '未找到 Linux 运行器 nebula-dic：请先在 Linux 上 cargo build -p nebula-dic --release 并随包提供该文件。'
    case 'apk':
      return 'APK 打包需在 Windows 打包机执行：仓库根含 android 工程（NEBULA_SRC/android）+ JDK 17 + Android SDK（ANDROID_SDK_ROOT）+ gradle wrapper。'
    default:
      return ''
  }
})

/* ================= 词库路径 ================= */
// 三平台共用同一份词库文件：exe/linux 编译进运行器执行 [f]main，
// apk 则预置为 APK 内 start.n（App 首启作为启动词库执行）。
const activePath = ref('private/build/dic/main.n')
const dicContent = ref('')

/* ================= 编辑器 ================= */
const editorEl = ref(null)
let editor = null
let suppressChange = false

function createEditor() {
  if (editor || !editorEl.value) return
  editor = monaco.editor.create(editorEl.value, {
    value: dicContent.value,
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
    inlineSuggest: { enabled: true },
    fixedOverflowWidgets: true,
    contextmenu: false,
  })
  editor.onDidChangeModelContent(() => {
    if (suppressChange) return
    dicContent.value = editor.getValue()
  })
  addScopedKeybinding(editor, monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => saveContent())
}

function setEditorValue(text) {
  dicContent.value = text
  if (editor) {
    suppressChange = true
    editor.setValue(text)
    suppressChange = false
  }
}

watch(isDarkMode, (dark) => {
  editor?.updateOptions({ theme: dark ? 'nebula-dark' : 'nebula-light' })
})

/* ================= 环境检测 ================= */
async function checkCompileEnv() {
  try {
    const data = await apiPost({ type: 'get_compile_env' })
    if (data) {
      compileEnv.value = {
        windows: !!data.windows,
        runner: !!data.runner,
        linux: !!data.linux,
        apk: !!data.apk,
        host: data.host || '',
      }
      // 当前目标不可用时自动切到首个可用平台（词库文件路径不变，三端共用）
      if (!envReady(target.value)) {
        const first = ['exe', 'linux', 'apk'].find((t) => envReady(t))
        if (first) target.value = first
      }
    }
  } catch (e) {
    console.warn('获取编译环境状态失败:', e)
  }
}

/* ================= 读取词库内容 ================= */
async function loadDicContent() {
  if (!activePath.value) return
  try {
    const data = await apiPost({ type: 'dic_get_content', data: { path: activePath.value } })
    if (data && data.status === 'not_found') {
      // 文件尚不存在：显示空白编辑器，保存/编译时自动创建
      setEditorValue('')
      return
    }
    setEditorValue(data.content || '')
  } catch (e) {
    console.warn('读取词库内容失败:', e)
  }
}

/* ================= 保存 ================= */
const saving = ref(false)

async function saveContent() {
  if (!activePath.value) return
  saving.value = true
  try {
    await apiPost({
      type: 'dic_save_content',
      data: { path: activePath.value, content: dicContent.value },
    })
    ElMessage.success('已保存：' + activePath.value)
  } catch (e) {
    ElMessage.error('保存失败: ' + (e.message || '未知错误'))
  } finally {
    saving.value = false
  }
}

/* 与引擎内置一致的默认启动词库模板：三端共用词库建议自带头部
   $设置工作目录$（桌面切到运行器所在目录的 NebulaData 子目录，Android 切到
   Documents/Nebula/NebulaData）并在 [f]main 中创建服务器。
   头部前面的 `$引入 <库名>$` 是「引入即生效」的库（机器人等）：入口 `[f]初始化` 随本词库
   首次执行时各跑一次，声明的 路由 / 接口 / 菜单 由库加载器登记；库目录 = <应用数据目录>/pkg/<库名>/。 */
const DEFAULT_START_DIC = `$引入 bot-qq$
$引入 bot-napcat$
$引入 bot-feishu$
$引入 bot-secluded$
$引入 bot-yunhu$
$设置工作目录 NebulaData$
$设置系统变量 日志目录 database/log$

[f]main
// 启动服务器
服务器:$创建服务器 :8080$
$服务器.设置路由词库 private/system/router.n$
// 检查服务器是否启动成功
如果:$服务器.启动$==true
    _:$服务器.设置核心服务器$
    webui:$插件变量 opui.核心服务器$
否则
    启动失败
// 启动成功进行计数
启动次数:[$db_读 system 启动次数 0$+1]
$db_写 system 启动次数 %启动次数%$
v %版本%\r
─╔═══╗───╔╗─╔═╗╔═╗─╔═══╗───╔╗\r
─║╔═╗║───║║─╚╗╚╝╔╝─║╔═╗║───║║\r
─║║─╚╝───║║──╚╗╔╝──║╚═╝║───║║\r
─║║─╔╗─╔╗║║──╔╝╚╗──║╔══╝─╔╗║║\r
─║╚═╝║─║╚╝║─╔╝╔╗╚╗─║║────║╚╝║\r
─╚═══╝─╚══╝─╚═╝╚═╝─╚╝────╚══╝\r
start %启动次数%\r
WebUI：%webui%`

function fillDefaultStart() {
  setEditorValue(DEFAULT_START_DIC + '\n')
  ElMessage.success('已填入默认启动词库模板，请按需修改后保存并打包')
}

/* ================= 提示文案 ================= */
const hintText = computed(() => {
  if (target.value === 'apk') {
    return '把当前词库文件预置进 APK（assets/nebula/start.n），App 首次启动自动同步为 Documents/Nebula/start.n 执行。产物：private/build/dist/nebula.apk（需 Windows 打包机执行 Gradle）。'
  }
  if (target.value === 'linux') {
    return 'exe / linux / apk 共用当前词库文件 ' + activePath.value + '。linux 点击「编译」用引擎内置编译器编译并追加到随包运行器，生成单文件运行器（无需外部工具链）。产物：private/build/dist/nebula-dic。'
  }
  return 'exe / linux / apk 共用当前词库文件 ' + activePath.value + '。exe 点击「编译」用引擎内置编译器编译该词库并追加到随包运行器，生成单文件运行器（无需外部工具链）。产物：private/build/dist/nebula-dic.exe。'
})

/* ================= 编译打包 ================= */
const building = ref(false)
const buildResult = ref(null)
const buildError = ref('')

async function buildDic() {
  building.value = true
  buildError.value = ''
  buildResult.value = null
  try {
    // 编译的是磁盘上的文件，先保存当前编辑内容（自动创建目录与文件）
    await apiPost({
      type: 'dic_save_content',
      data: { path: activePath.value, content: dicContent.value },
    })
    // 组装打包请求：三端统一用 path（同一份词库文件），apk 后端会预置为 APK 内 start.n
    const payload = { target: target.value, path: activePath.value }
    // 启动打包任务（异步），拿到 taskId 后轮询进度
    const start = await apiPost({ type: 'dic_build', data: payload })
    const taskId = start && start.taskId
    if (!taskId) {
      buildError.value = '后端未返回打包任务 ID'
      return
    }
    // 轮询直到完成
    let st
    for (let i = 0; i < 600; i++) {
      await new Promise((r) => setTimeout(r, 1500))
      st = await apiPost({ type: 'dic_build_status', data: { task_id: taskId } })
      if (st && st.done) break
    }
    if (!st || !st.done) {
      buildError.value = '编译超时，请稍后在 private/build/dist 目录查看产物'
      return
    }
    if (st.error) {
      buildError.value = st.error
      if (st.log) buildResult.value = { output: '', log: st.log }
    } else {
      buildResult.value = { output: st.output, log: st.log }
      ElMessage.success(isApk.value ? 'APK 打包完成' : '编译完成')
    }
  } catch (e) {
    buildError.value = e.message || '编译失败'
  } finally {
    building.value = false
  }
}

/* ================= 运行 ================= */
const running = ref(false)
const runOutput = ref('')
const runErr = ref('')

async function runDic() {
  running.value = true
  runOutput.value = ''
  runErr.value = ''
  try {
    const data = await apiPost({ type: 'dic_run' })
    if (data && data.status === 'error') {
      runErr.value = data.error || '运行失败'
      return
    }
    runOutput.value = data.runOutput || ''
    runErr.value = data.runErr || ''
    if (!runErr.value && runOutput.value === '') {
      runOutput.value = '(无输出)'
    }
  } catch (e) {
    runErr.value = e.message || '运行失败'
  } finally {
    running.value = false
  }
}

/* 编译并运行：先编译，成功后自动运行（触发词 main，执行 [f]main） */
async function buildAndRunDic() {
  await buildDic()
  if (buildError.value || !buildResult.value || !buildResult.value.output) {
    return
  }
  await runDic()
}

/* ================= 生命周期 ================= */
onMounted(async () => {
  loadDicFuncs()
  createEditor()
  await checkCompileEnv()
  await loadDicContent()
})

onBeforeUnmount(() => {
  editor?.dispose()
})
</script>

<style scoped>
.page {
  width: 100%;
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow-y: auto;
}

.page-header {
  margin-bottom: 24px;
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
  gap: 12px;
  flex-wrap: wrap;
}

.target-group {
  flex-shrink: 0;
}

.path-input {
  flex: 1;
  min-width: 220px;
  max-width: 420px;
}

.page-header-actions .save-btn {
  margin-left: auto;
}

.platform-alert {
  margin-bottom: 12px;
}

.build-title {
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

/* ===== 编辑器 ===== */
.dic-editor {
  box-sizing: border-box;
  width: 100%;
  height: 480px;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  overflow: hidden;
  background: var(--el-bg-color);
}

.form-hint {
  margin-top: 4px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* ===== 编译输出 ===== */
.output-zone {
  position: relative;
  flex: 1;
  min-height: 200px;
  margin-top: 16px;
  overflow: auto;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  background: var(--el-fill-color-light);
}

.error-box {
  padding: 12px 16px;
  border: 1px solid var(--el-color-danger-light-5);
  background: var(--el-color-danger-light-9);
  border-radius: 8px;
  color: var(--el-color-danger);
  font-size: 13px;
  white-space: pre-wrap;
  word-break: break-all;
  margin: 12px;
}

.output-placeholder {
  display: flex;
  align-items: center;
  justify-content: center;
  min-height: 100%;
  box-sizing: border-box;
}

.build-result {
  padding: 16px;
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.build-output-label {
  font-size: 13px;
  font-weight: 600;
  color: var(--el-text-color-regular);
  margin-bottom: 6px;
}

.build-output-path {
  font-size: 13px;
  font-family: 'JetBrains Mono', Consolas, 'Courier New', monospace;
  color: var(--el-color-primary);
  word-break: break-all;
}

.build-log {
  margin: 0;
  padding: 12px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 6px;
  font-size: 12px;
  font-family: 'JetBrains Mono', Consolas, 'Courier New', monospace;
  color: var(--el-text-color-regular);
  white-space: pre-wrap;
  word-break: break-all;
  max-height: 240px;
  overflow: auto;
}

/* ===== 响应式 ===== */
@media (max-width: 768px) {
  .dic-editor {
    height: 360px;
  }

  .path-input {
    min-width: 100%;
    max-width: 100%;
  }
}
</style>
