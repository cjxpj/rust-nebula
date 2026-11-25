<template>
  <DocViewer v-if="isPublicDocs" public-mode />
  <Login v-else-if="needLogin" @login-success="onLoginSuccess" />
  <HomeView v-else />
</template>

<script setup>
import { ref, onMounted, onUnmounted, provide } from 'vue'
import HomeView from '@/views/HomeView.vue'
import Login from '@/views/Login.vue'
import DocViewer from '@/views/DocViewer.vue'
import { apiPost, onPush, disconnect, onUnauthorized, onWsAddressRequired, getStoredWsAddress, saveWsAddress, DEFAULT_WS_ADDRESS } from '@/api.js'
import { clearDocCache } from '@/docCache.js'

// 公开文档页：服务端在直出面板产物时注入 window.__NEBULA_DOCS__=1，
// 路径可在面板「面板配置」里自定义，前端不再写死 /docs。
const isPublicDocs = window.__NEBULA_DOCS__ === 1
if (isPublicDocs) {
  document.title = '星云文档'
}

const urlParams = new URLSearchParams(window.location.search)
const urlWs = urlParams.get('ws')
if (urlWs) {
  saveWsAddress(urlWs)
}
const urlKey = urlParams.get('key')
if (urlKey) {
  localStorage.setItem('nebula_opui_key', urlKey)
  stripKeyFromUrl()
}

const isDarkMode = ref(true)

const THEME_TRANSITION_MS = 320
let themeTransitionTimer = 0

function applyTheme() {
  document.documentElement.classList.toggle('dark', isDarkMode.value)
}

function toggleTheme() {
  isDarkMode.value = !isDarkMode.value
  localStorage.setItem('theme', isDarkMode.value ? 'dark' : 'light')
  const root = document.documentElement
  root.classList.add('theme-transition')
  // 强制一次重排，确保过渡属性先于颜色变化生效
  void root.offsetWidth
  applyTheme()
  clearTimeout(themeTransitionTimer)
  themeTransitionTimer = window.setTimeout(() => {
    root.classList.remove('theme-transition')
  }, THEME_TRANSITION_MS)
}

isDarkMode.value = localStorage.getItem('theme') !== 'light'
applyTheme()

provide('isDarkMode', isDarkMode)
provide('toggleTheme', toggleTheme)

const needLogin = ref(!(localStorage.getItem('nebula_opui_key') || sessionStorage.getItem('nebula_opui_key')))

onUnauthorized(() => {
  clearDocCache()
  needLogin.value = true
})

onWsAddressRequired(() => {
  ElMessageBox.prompt(
    '当前域名无法建立 WebSocket 连接，请填写可用的 WS 地址：完整地址（如 ws://127.0.0.1:8080/nebula，用于直连局域网服务器）或路径（如 /nebula）。',
    'WS 连接配置',
    {
      confirmButtonText: '保存并重试',
      cancelButtonText: '取消',
      closeOnClickModal: false,
      closeOnPressEscape: false,
      inputValue: getStoredWsAddress() || DEFAULT_WS_ADDRESS,
      inputPlaceholder: '例如 ws://127.0.0.1:8080/nebula 或 /nebula',
      inputValidator: (v) => {
        const p = (v || '').trim()
        if (p.startsWith('/')) return true
        if (/^wss?:\/\//.test(p)) return true
        return '请输入 / 开头的路径，或 ws://、wss:// 开头的完整地址'
      },
    }
  )
    .then(({ value }) => {
      saveWsAddress(value)
      location.reload()
    })
    .catch(() => {})
})

// 保留会造成 key 在刷新/重新打开时被重新注入，覆盖本地已保存的凭证（快捷登录码重启后会失效），并存在地址泄露风险
function stripKeyFromUrl() {
  const url = new URL(window.location.href)
  if (!url.searchParams.has('key')) return
  url.searchParams.delete('key')
  window.history.replaceState(null, '', url)
}

function onLoginSuccess() {
  disconnect()
  needLogin.value = false
}

function logout() {
  disconnect()
  clearDocCache()
  sessionStorage.removeItem('nebula_opui_key')
  localStorage.removeItem('nebula_opui_key')
  needLogin.value = true
}

provide('logout', logout)

onPush((msg) => {
  if (msg.type === 'login_event') {
    const data = msg.data || {}
    const isFail = data.type === 'admin_login_fail'
    ElNotification({
      title: isFail ? '登录失败' : '管理员登录',
      message: `${data.detail}\nIP: ${data.ip}\n时间: ${data.time}`,
      type: isFail ? 'warning' : 'info',
      duration: 5000,
    })
  } else if (msg.type === 'opui_notify') {
    const data = msg.data || {}
    if (!data.detail) return
    const titles = { ip_blacklist: 'IP 黑名单', opui_config: '面板配置' }
    ElNotification({
      title: titles[data.kind] || '系统通知',
      message: data.time ? `${data.detail}\n时间: ${data.time}` : data.detail,
      type: 'info',
      duration: 5000,
    })
  }
})

onMounted(async () => {
  // 公开文档页不需要登录校验，文档接口由服务端按「公开文档」开关放行。
  if (isPublicDocs) return
  const savedKey = localStorage.getItem('nebula_opui_key') || sessionStorage.getItem('nebula_opui_key')
  if (savedKey) {
    try {
      const data = await apiPost({ type: 'check_opui_key', data: { key: savedKey } }, { noRetry: true })
      if (data.valid) {
        needLogin.value = false
        return
      }
      sessionStorage.removeItem('nebula_opui_key')
      localStorage.removeItem('nebula_opui_key')
      needLogin.value = true
      return
    } catch (e) {
      // 校验请求本身失败（WS 未连接 / 服务端冷却 / 超时）：此时 key 还留在本地，
      // 若继续停在主界面，后面每个接口都会被拒，用户只会看到一个空白面板，
      // 且看不到任何可操作的入口——必须退回登录页并说清原因。
      console.error('[OPUI Auth] session check failed:', e)
      sessionStorage.removeItem('nebula_opui_key')
      localStorage.removeItem('nebula_opui_key')
      needLogin.value = true
      ElMessage.error({
        message: `登录状态校验失败：${e?.message || '无法连接服务器'}，请重新登录`,
        duration: 6000,
      })
      return
    }
  }

  try {
    const data = await apiPost({ type: 'get_opui' }, { noRetry: true })
    if (!data.has_password) {
      needLogin.value = false
      return
    }
  } catch (e) {
    console.error('[OPUI Auth] get_opui failed:', e)
  }
})

onUnmounted(() => {
  disconnect()
})
</script>

<style>
/* 暗色主题：参考编辑器深色界面的中性冷灰层次（页面 < 侧栏 < 标题栏/浮层 < 悬停），
   覆盖 Element Plus 默认偏黑的 #141414 系列，让面板与编辑器观感统一。 */
:root.dark {
  color-scheme: dark;
  --el-bg-color: #1a1b1d;
  --el-bg-color-page: #17191a;
  --el-bg-color-overlay: #222427;
  --el-fill-color-blank: #1a1b1d;
  --el-fill-color: #23262b;
  --el-fill-color-light: #202327;
  --el-fill-color-lighter: #1e2125;
  --el-fill-color-extra-light: #1c1e21;
  --el-fill-color-dark: #282b31;
  --el-fill-color-darker: #2c3037;
  --el-border-color: #2e3238;
  --el-border-color-light: #2a2d33;
  --el-border-color-lighter: #26292f;
  --el-border-color-extra-light: #23262b;
  --el-border-color-dark: #383d45;
  --el-border-color-darker: #434a53;
  --el-text-color-primary: #d8dbe1;
  --el-text-color-regular: #c2c7cf;
  --el-text-color-secondary: #9aa1ab;
  --el-text-color-placeholder: #717882;
  --el-text-color-disabled: #5c626b;
  --el-disabled-bg-color: #1e2125;
  --el-disabled-border-color: #2a2d33;
  --el-mask-color: rgba(10, 11, 12, 0.8);
  --el-box-shadow: 0 12px 32px 4px rgba(0, 0, 0, 0.36), 0 8px 20px rgba(0, 0, 0, 0.42);
  --el-box-shadow-light: 0 0 12px rgba(0, 0, 0, 0.42);
  --el-box-shadow-lighter: 0 0 6px rgba(0, 0, 0, 0.36);
  --el-box-shadow-dark: 0 16px 48px 16px rgba(0, 0, 0, 0.5), 0 12px 32px rgba(0, 0, 0, 0.48);
}

:root.dark body {
  background: var(--el-bg-color-page);
  color: var(--el-text-color-primary);
}

/* 主题切换过渡：仅在切换瞬间给根元素挂 theme-transition，避免影响日常交互动画 */
html.theme-transition,
html.theme-transition *,
html.theme-transition *::before,
html.theme-transition *::after {
  transition:
    background-color 0.3s ease,
    color 0.3s ease,
    border-color 0.3s ease,
    outline-color 0.3s ease,
    box-shadow 0.3s ease,
    fill 0.3s ease,
    stroke 0.3s ease !important;
  transition-delay: 0s !important;
}

@media (prefers-reduced-motion: reduce) {
  html.theme-transition,
  html.theme-transition *,
  html.theme-transition *::before,
  html.theme-transition *::after {
    transition: none !important;
  }
}
</style>
