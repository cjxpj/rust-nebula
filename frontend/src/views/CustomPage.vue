<template>
  <div class="custom-page">
    <div v-if="loading" class="cp-state">正在加载页面…</div>
    <div v-else-if="error" class="cp-state is-error">{{ error }}</div>
    <template v-else-if="ready">
      <!-- 外链页面：直接用 src，不做任何注入（跨域拿不到 contentDocument） -->
      <iframe
        v-if="src"
        ref="frameRef"
        class="frame"
        :src="src"
        :sandbox="sandbox"
        referrerpolicy="no-referrer"
        @load="onFrameLoad"
      />
      <!-- 注入页面：srcdoc 承载，同源可拿到 contentDocument，能继承主题、挂 API 桥 -->
      <iframe
        v-else
        ref="frameRef"
        class="frame"
        :srcdoc="srcdoc"
        :sandbox="sandbox"
        referrerpolicy="no-referrer"
        @load="onFrameLoad"
      />
    </template>
    <div v-else class="cp-state">该菜单未配置页面内容（url / html / htmlFile 都没有）</div>
  </div>
</template>

<script setup>
import { computed, ref, watch, inject, onBeforeUnmount } from 'vue'
import { apiPost } from '@/api.js'
import { injectSandboxInstance } from '@/views/adapter/botSandboxShared.js'
import pageBaseCss from '@/styles/pageBase.css?raw'

const props = defineProps({
  // 外链地址：渲染成 <iframe src>，跨域，不注入主题
  url: { type: String, default: '' },
  // 内联 HTML 源码：渲染成 <iframe srcdoc>
  html: { type: String, default: '' },
  // HTML 文件路径（相对数据目录 / 程序目录，走面板文件接口读取）
  htmlFile: { type: String, default: '' },
})

const isDarkMode = inject('isDarkMode', ref(true))
const navigate = inject('navigate', null)
const openFile = inject('openFile', null)

const frameRef = ref(null)
const loading = ref(false)
const error = ref('')
const fileHtml = ref('')

// 注入页面的沙箱权限：
// allow-same-origin 让 srcdoc 继承面板 origin，这样才能拿到 contentDocument 做主题同步、
// 挂 window.nebula 桥、并让页面里的 fetch 走同源接口。
// 代价是注入的脚本等同「面板内代码执行权限」——HTML 只应由可信词库注入，文档里写明了这点。
const sandbox = 'allow-scripts allow-same-origin allow-forms allow-popups allow-modals allow-downloads'

// 内容来源优先级：内联 html > htmlFile > url。
// 内联最具体，文件次之（可热改），url 只做外链回退。
const src = computed(() => {
  if (props.html || props.htmlFile) return ''
  return props.url || ''
})

const ready = computed(() => !!(src.value || props.html || fileHtml.value))

const bodyHtml = computed(() => props.html || fileHtml.value || '')

const srcdoc = computed(() => (bodyHtml.value ? buildSrcdoc(bodyHtml.value) : ''))

// 主题变量：从面板根元素读当前 --el-* 值，转成注入页能用的一组 --nb-*。
// 面板切主题改的是这些 CSS 变量，所以每次同步都重新读，不能只在加载时算一次。
function themeVars() {
  const cs = getComputedStyle(document.documentElement)
  const v = (name, fallback) => cs.getPropertyValue(name).trim() || fallback
  return {
    '--nb-bg': v('--el-bg-color', '#ffffff'),
    '--nb-bg-page': v('--el-bg-color-page', '#f5f6f7'),
    '--nb-bg-overlay': v('--el-bg-color-overlay', '#ffffff'),
    '--nb-fill': v('--el-fill-color', '#f0f2f5'),
    '--nb-border': v('--el-border-color', '#dcdfe6'),
    '--nb-fg': v('--el-text-color-primary', '#303133'),
    '--nb-fg-regular': v('--el-text-color-regular', '#606266'),
    '--nb-muted': v('--el-text-color-secondary', '#909399'),
    '--nb-accent': v('--el-color-primary', '#409eff'),
    '--nb-danger': v('--el-color-danger', '#f56c6c'),
    '--nb-success': v('--el-color-success', '#67c23a'),
    '--nb-warning': v('--el-color-warning', '#e6a23c'),
  }
}

// 直接看根元素的 dark class，不读响应式的 isDarkMode。
// 这样 srcdoc 的 computed 就不会依赖主题：切深浅色只走 applyThemeToFrame 原地改变量，
// iframe 不会重载，注入页里的滚动位置和输入内容都还在。
function isDarkNow() {
  return document.documentElement.classList.contains('dark')
}

// 库自定义页面目录对应的静态 URL 前缀：pkg/<库名>/管理面板/页面/... → /nebula/page/<库名>/。
// 页面仍走 srcdoc 注入（保留主题与 window.nebula 桥），靠 <base> 让相对 js/css 资源落到页面目录。
function pageBaseUrl(file) {
  const path = String(file || '').replace(/\\/g, '/')
  const m = /^pkg\/([^/]+)\/管理面板\/页面\//.exec(path)
  if (!m) return ''
  return `/nebula/page/${encodeURIComponent(m[1])}/`
}

function escapeAttr(v) {
  return String(v).replace(/&/g, '&amp;').replace(/"/g, '&quot;')
}

// srcdoc 只在页面内容变化时重建。
function buildSrcdoc(inner) {
  const dark = isDarkNow()
  const decl = Object.entries(themeVars())
    .map(([k, val]) => `${k}:${val}`)
    .join(';')
  const css = `:root{color-scheme:${dark ? 'dark' : 'light'};${decl}}
html,body{margin:0;padding:0;background:transparent!important;color:var(--nb-fg);font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","Microsoft YaHei",sans-serif;font-size:14px;line-height:1.6}
a{color:var(--nb-accent)}`
  const themeStyle = `<style id="__nebula_theme">${css}</style>`
  const baseStyle = `<style id="__nebula_base">${pageBaseCss}</style>`
  const baseHref = pageBaseUrl(props.htmlFile)
  const base = baseHref ? `<base href="${escapeAttr(baseHref)}">` : ''
  // 早于面板挂载就执行的脚本拿不到 window.nebula：先给一个 Promise 占位，
  // onFrameLoad 时 resolve，脚本可以 await 它再调面板接口。
  const bridge = `<script>window.nebula=window.nebula||{};window.__nebulaReady=new Promise(function(r){window.__nebulaResolve=r});<\/script>`
  const head = `<!DOCTYPE html><html data-theme="${dark ? 'dark' : 'light'}"><head><meta charset="utf-8">${base}<meta name="viewport" content="width=device-width,initial-scale=1">${themeStyle}${baseStyle}${bridge}</head><body>`
  return head + inner + '</body></html>'
}

function applyThemeToFrame() {
  const frame = frameRef.value
  if (!frame) return
  let doc
  try {
    // 跨域外链在这里抛异常，属于预期：外链不做主题注入
    doc = frame.contentDocument
  } catch (e) {
    return
  }
  if (!doc || !doc.documentElement) return
  const dark = isDarkNow()
  doc.documentElement.dataset.theme = dark ? 'dark' : 'light'
  doc.documentElement.style.colorScheme = dark ? 'dark' : 'light'
  for (const [k, val] of Object.entries(themeVars())) {
    doc.documentElement.style.setProperty(k, val)
  }
}

// 注入页订阅主题变化的回调集合。
// 不能在 onTheme 里直接 watch：那是 iframe load 回调（没有活跃组件实例），
// watcher 不归任何 scope 管，每订阅一次就漏一个，且无法被组件卸载回收。
const themeListeners = new Set()

function emitTheme(dark) {
  for (const fn of [...themeListeners]) {
    try {
      fn(!!dark)
    } catch (e) {
      console.error('自定义页面主题回调出错:', e)
    }
  }
}

function onFrameLoad() {
  const frame = frameRef.value
  if (!frame) return
  let win = null
  try {
    win = frame.contentWindow
  } catch (e) {
    return
  }
  if (!win) return
  // 只处理同源（srcdoc / 同域）页面：跨域外链的 contentWindow 上挂属性会被浏览器忽略，
  // 但 win.nebula 的赋值在跨域下会抛错，所以整体包一层。
  try {
    win.nebula = {
      apiPost,
      // 打开面板内置页面（如 bot-sandbox）并带上沙箱实例与平台。
      navigate(pageId) {
        try {
          if (navigate) navigate(pageId)
        } catch (e) {
          console.error('自定义页面跳转失败:', e)
        }
      },
      openSandbox(inst, platform) {
        try {
          injectSandboxInstance(inst || {}, platform || 'qq')
          if (navigate) navigate('bot-sandbox')
        } catch (e) {
          console.error('打开沙箱失败:', e)
        }
      },
      // 在面板顶部打开（或激活）文件标签，路径相对数据目录；line 可选，跳转到指定行
      openFile(path, line) {
        const p = String(path || '').trim()
        if (!p || !openFile) return false
        try {
          const target = Number(line) || 0
          openFile(p, target > 0 ? target : undefined)
          return true
        } catch (e) {
          console.error('打开文件标签失败:', e)
          return false
        }
      },
      // 页面想画自己的深浅色分支时读这个
      get dark() {
        return isDarkNow()
      },
      // 订阅主题变化；返回取消函数
      onTheme(fn) {
        if (typeof fn !== 'function') return () => {}
        themeListeners.add(fn)
        return () => themeListeners.delete(fn)
      },
    }
    if (typeof win.__nebulaResolve === 'function') win.__nebulaResolve(win.nebula)
  } catch (e) {
    // 跨域外链：忽略
  }
  applyThemeToFrame()
}

// htmlFile 走面板文件接口读取。每次切换来源都重读，保证「改完文件刷新页面即可生效」，
// 不做缓存——HTML 通常只有几 KB，而缓存会让用户改完看不到变化。
let readSeq = 0

async function loadFile(path) {
  const seq = ++readSeq
  fileHtml.value = ''
  error.value = ''
  if (!path) {
    loading.value = false
    return
  }
  loading.value = true
  try {
    const data = await apiPost({ type: 'file_read', data: { path } })
    if (seq !== readSeq) return
    if (data && data.error) throw new Error(data.error)
    if (data && data.binary) throw new Error('该文件是二进制内容，不能作为 HTML 页面')
    fileHtml.value = String((data && data.content) || '')
  } catch (e) {
    if (seq !== readSeq) return
    error.value = `读取 HTML 文件失败：${e?.message || e}`
  } finally {
    if (seq === readSeq) loading.value = false
  }
}

watch(
  () => [props.html, props.htmlFile, props.url],
  () => {
    error.value = ''
    if (props.html || props.url) {
      // 内联 / 外链不需要读文件，清掉上一次的文件内容避免串页
      readSeq++
      fileHtml.value = ''
      loading.value = false
      return
    }
    loadFile(props.htmlFile)
  },
  { immediate: true },
)

watch(isDarkMode, (dark) => {
  applyThemeToFrame()
  emitTheme(dark)
})

onBeforeUnmount(() => {
  readSeq++
  themeListeners.clear()
})
</script>

<style scoped>
.custom-page {
  width: 100%;
  height: 100%;
  /* 主编辑区是确定高度的 flex 容器（flush 后 height:100% 生效）；
     窗格里带 padding 时靠这个兜底，避免 iframe 被压成 0 高 */
  min-height: 360px;
  display: flex;
  flex-direction: column;
}
.frame {
  flex: 1;
  width: 100%;
  border: 0;
  background: transparent;
  display: block;
}
.cp-state {
  padding: 32px;
  opacity: 0.7;
}
.cp-state.is-error {
  color: var(--el-color-danger);
  opacity: 1;
}
</style>
