<template>
  <div class="background" :style="{ '--bg-image': bgImage, backgroundColor: bgColor || 'var(--el-bg-color)' }"></div>
  <ElConfigProvider>
    <div class="layout">
      <!-- 顶部 -->
      <ElPageHeader class="page-header" title="Nebula" icon="">
        <template #extra>
          <!-- 手机端菜单按钮 -->
          <ElButton
            v-if="isMobile"
            circle
            text
            @click="mobileMenuOpen = true"
          >
            <ElIcon><Menu /></ElIcon>
          </ElButton>
          <!-- 登出按钮 -->
          <ElButton
            circle
            text
            @click="logout"
            title="退出登录"
          >
            <ElIcon><SwitchButton /></ElIcon>
          </ElButton>
          <!-- 主题切换按钮（太阳 / 月亮） -->
          <ElButton
            circle
            text
            @click="toggleTheme"
            :title="isDarkMode ? '切换为浅色模式' : '切换为深色模式'"
          >
            <ElIcon v-if="isDarkMode">
              <Moon />
            </ElIcon>
            <ElIcon v-else>
              <Sunny />
            </ElIcon>
          </ElButton>
        </template>
      </ElPageHeader>

      <!-- 主体 -->
      <div class="main">
        <!-- 桌面端侧边栏 -->
        <aside v-if="!isMobile" class="sidebar">
          <ElMenu
            ref="menuRef"
            class="menu"
            :collapse="isCollapse"
            :default-active="activePage"
            @select="switchPage"
          >
            <template v-for="entry in navEntries" :key="entry.key">
              <ElSubMenu v-if="entry.type === 'group'" :index="entry.group.id">
                <template #title>
                  <ElIcon v-if="iconOf(entry.group.icon)"><component :is="iconOf(entry.group.icon)" /></ElIcon>
                  <span>{{ entry.group.title }}</span>
                </template>
                <ElMenuItem v-for="child in entry.children" :key="child.id" :index="child.id">
                  <ElIcon v-if="iconOf(child.icon)"><component :is="iconOf(child.icon)" /></ElIcon>
                  <template #title>{{ child.title }}</template>
                </ElMenuItem>
              </ElSubMenu>
              <ElMenuItem v-else :index="entry.item.id">
                <ElIcon v-if="iconOf(entry.item.icon)"><component :is="iconOf(entry.item.icon)" /></ElIcon>
                <template #title>{{ entry.item.title }}</template>
              </ElMenuItem>
            </template>
          </ElMenu>

          <div class="sidebar-tools">
            <ElButton
              type="text"
              :icon="isCollapse ? Expand : Fold"
              title="折叠 / 展开菜单"
              @click="isCollapse = !isCollapse"
            />
          </div>
        </aside>

        <!-- 手机端抽屉菜单 -->
        <ElDrawer
          v-model="mobileMenuOpen"
          direction="ltr"
          size="240px"
          :with-header="false"
          :z-index="2000"
        >
          <div class="mobile-drawer-body">
            <div class="mobile-drawer-title">
              <span class="mobile-drawer-logo">Nebula</span>
              <ElButton circle text @click="mobileMenuOpen = false">
                <ElIcon><Close /></ElIcon>
              </ElButton>
            </div>
            <ElMenu
              class="mobile-menu"
              :default-active="activePage"
              @select="onMobileMenuSelect"
            >
              <template v-for="entry in navEntries" :key="entry.key">
                <ElSubMenu v-if="entry.type === 'group'" :index="entry.group.id">
                  <template #title>
                    <ElIcon v-if="iconOf(entry.group.icon)"><component :is="iconOf(entry.group.icon)" /></ElIcon>
                    <span>{{ entry.group.title }}</span>
                  </template>
                  <ElMenuItem v-for="child in entry.children" :key="child.id" :index="child.id">
                    <ElIcon v-if="iconOf(child.icon)"><component :is="iconOf(child.icon)" /></ElIcon>
                    <template #title>{{ child.title }}</template>
                  </ElMenuItem>
                </ElSubMenu>
                <ElMenuItem v-else :index="entry.item.id">
                  <ElIcon v-if="iconOf(entry.item.icon)"><component :is="iconOf(entry.item.icon)" /></ElIcon>
                  <template #title>{{ entry.item.title }}</template>
                </ElMenuItem>
              </template>
            </ElMenu>
          </div>
        </ElDrawer>

        <!-- 内容区 -->
        <main class="content" id="main-content" :class="{ 'content-mobile': isMobile, 'content-flush': activePage === 'file-manager' }">
          <component :is="currentView" v-bind="currentViewProps" />

          <ElBacktop target="#main-content" :right="16" :bottom="16">
            <ElIcon><ArrowUpBold /></ElIcon>
          </ElBacktop>
        </main>
      </div>
    </div>
  </ElConfigProvider>
</template>

<script setup>
import {
  ref,
  computed,
  onMounted,
  onUnmounted,
  shallowRef,
  inject,
  provide,
  nextTick,
  defineAsyncComponent,
  watch,
} from 'vue'
import {
  Setting,
  Connection,
  Fold,
  Expand,
  ArrowUpBold,
  Sunny,
  Moon,
  Document,
  Menu,
  Close,
  SwitchButton,
  Odometer,
  Monitor,
  FolderOpened,
  ChatDotRound,
  Box,
  Cloudy,
  Delete,
  Grid,
} from '@element-plus/icons-vue'
import { apiPost, onPush } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

/* ================= 背景图 ================= */
const DEFAULT_BG = '' // 默认无背景图

const bgImage = ref('')
const bgColor = ref('')
const bgBlobUrl = ref(null) // 用于 revoke blob URL
// 亮/暗背景配置，共享给 OpuiPanel，避免重复请求
const bgConfig = ref({
  light: { type: '', data: '' },
  dark: { type: '', data: '' },
})

function revokeBgBlob() {
  if (bgBlobUrl.value) {
    URL.revokeObjectURL(bgBlobUrl.value)
    bgBlobUrl.value = null
  }
}

// 按当前主题渲染背景图
async function applyBgForTheme() {
  // 切换前释放旧 blob，避免内存泄漏
  revokeBgBlob()
  const item = isDarkMode.value ? bgConfig.value.dark : bgConfig.value.light
  let loaded = false
  if (item && item.type && item.data) {
    if (item.type === 'local') {
      // base64 data URI 转为 blob URL，避免 inline style 长度限制
      try {
        const res = await fetch(item.data)
        const blob = await res.blob()
        const blobUrl = URL.createObjectURL(blob)
        bgBlobUrl.value = blobUrl
        bgImage.value = `url(${blobUrl})`
        loaded = true
      } catch (e) {
        console.error('背景图加载失败，降级使用原值:', e)
        // 降级：直接使用原值（小图片可能不受限）
        bgImage.value = `url(${item.data})`
        loaded = true
      }
    } else {
      bgImage.value = `url(${item.data})`
      loaded = true
    }
  }
  // 无背景图时：应用自定义背景色；有背景图时清空背景色
  if (!loaded) {
    bgImage.value = DEFAULT_BG ? `url(${DEFAULT_BG})` : ''
    bgColor.value = item?.color || ''
  } else {
    bgColor.value = ''
  }
}

async function loadBg() {
  try {
    const data = await apiPost({ type: 'get_bg' })
    // 共享原始数据给 OpuiPanel
    if (data) {
      bgConfig.value = {
        light: data.light || { type: '', data: '' },
        dark: data.dark || { type: '', data: '' },
      }
    }
  } catch (e) {
    console.error('加载自定义背景图失败:', e)
  }
  await applyBgForTheme()
}

provide('bgConfig', bgConfig)
provide('refreshBg', loadBg)

/* ================= 主题 ================= */
const isDarkMode = inject('isDarkMode')
const toggleTheme = inject('toggleTheme')

// 主题切换时同步对应背景图
watch(isDarkMode, applyBgForTheme)

/* ================= 登出 ================= */
const logout = inject('logout')

/* ================= 布局 ================= */
const isCollapse = ref(false)
// 桌面端菜单实例，用于展开「实时数据」子菜单
const menuRef = ref(null)

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()
const mobileMenuOpen = ref(false)

function onMobileMenuSelect(page) {
  mobileMenuOpen.value = false
  switchPage(page)
}

/* ================= 编译环境检测 ================= */
const compileEnv = ref({ windows: false, runner: false, linux: false, apk: false })
// 任一平台具备打包能力即可进入「编译词库」：exe 需 Windows + 运行器就绪，linux 需 Linux，apk 需 Windows+Android 工程
const compileReady = computed(
  () => compileEnv.value.runner || compileEnv.value.linux || compileEnv.value.apk
)

async function checkCompileEnv() {
  try {
    const data = await apiPost({ type: 'get_compile_env' })
    if (data) {
      compileEnv.value = {
        windows: !!data.windows,
        runner: !!data.runner,
        linux: !!data.linux,
        apk: !!data.apk,
      }
    }
  } catch (e) {
    console.warn('获取编译环境状态失败:', e)
  }
}

/* ================= 插件菜单（按已加载插件动态渲染） ================= */
// 左侧菜单由各插件通过引擎插件注册表贡献（`list_plugins`），未加载的插件不会出现。
const ICONS = {
  Odometer,
  Monitor,
  Cloudy,
  Setting,
  Connection,
  ChatDotRound,
  FolderOpened,
  Document,
  Box,
  Delete,
  Grid,
}
function iconOf(name) {
  return (name && ICONS[name]) || null
}

const pluginMenus = ref({ groups: [], items: [] })

async function loadPluginMenus() {
  try {
    const data = await apiPost({ type: 'list_plugins' })
    const groups = Array.isArray(data?.groups) ? data.groups : []
    const items = Array.isArray(data?.items) ? data.items : []
    // 库（`package/`，由加载器按「已引入的库」登记）声明的菜单也并入左侧导航，与 Rust 插件同形。
    try {
      const dics = await apiPost({ type: 'dic_plugins_list' })
      for (const p of dics?.plugins || []) {
        if (!p.loaded || !p.menuId) continue
        if (items.some((it) => it.id === p.menuId)) continue
        items.push({
          id: p.menuId,
          title: p.menuTitle || p.title || p.name,
          icon: p.menuIcon || '',
          group: p.menuGroup || '',
          order: p.menuOrder ?? 99,
          when: '',
        })
      }
    } catch (e2) {
      console.warn('库菜单加载失败:', e2)
    }
    pluginMenus.value = { groups, items }
  } catch (e) {
    console.error('加载插件菜单失败:', e)
    pluginMenus.value = { groups: [], items: [] }
  }
}

// 菜单项显示条件（`when` 键由插件声明，前端在此求值）。
function itemVisible(item) {
  if (!item.when) return true
  if (item.when === 'compile_ready') return compileReady.value
  return true
}

// 组装左侧导航：顶级 = 分组 + 顶级菜单项（按 order 排序）；分组内菜单项按 order 排序；空分组不显示。
const navEntries = computed(() => {
  const groups = pluginMenus.value.groups || []
  const items = (pluginMenus.value.items || []).filter(itemVisible)
  const entries = []
  for (const g of groups) {
    entries.push({
      type: 'group',
      key: `g:${g.id}`,
      order: g.order ?? 0,
      group: g,
      children: items
        .filter((it) => it.group === g.id)
        .sort((a, b) => (a.order ?? 0) - (b.order ?? 0)),
    })
  }
  for (const it of items) {
    if (!it.group) entries.push({ type: 'item', key: `i:${it.id}`, order: it.order ?? 0, item: it })
  }
  return entries
    .sort((a, b) => a.order - b.order)
    .filter((e) => e.type !== 'group' || e.children.length > 0)
})

// 页面 → 所属分组（打开页面时自动展开对应下拉，支持 URL 直达/跨页跳转）。
const pageGroupMap = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) {
    if (it.group) m[it.id] = it.group
  }
  return m
})

onMounted(() => {
  loadBg()
})

onUnmounted(() => {
  revokeBgBlob()
})

/* ================= 页面组件 ================= */
// 首页默认加载页保持静态引入，其余页面按需懒加载，减小首屏体积
import LoadPage from '@/views/Load.vue'
// 基础配置
const BasicServer = defineAsyncComponent(() => import('@/views/basic/Server.vue'))
const BasicServerList = defineAsyncComponent(() => import('@/views/basic/ServerList.vue'))
const BasicNgrok = defineAsyncComponent(() => import('@/views/basic/Ngrok.vue'))
const BasicFtp = defineAsyncComponent(() => import('@/views/basic/Ftp.vue'))
const BasicSftp = defineAsyncComponent(() => import('@/views/basic/Sftp.vue'))
const BasicCloudToolServer = defineAsyncComponent(() => import('@/views/basic/CloudToolServer.vue'))
const BasicAi = defineAsyncComponent(() => import('@/views/basic/Ai.vue'))
// 对接配置
const AdapterQQ = defineAsyncComponent(() => import('@/views/adapter/QQ.vue'))
const AdapterNapCat = defineAsyncComponent(() => import('@/views/adapter/NapCat.vue'))
const AdapterYunHu = defineAsyncComponent(() => import('@/views/adapter/YunHu.vue'))
const AdapterFeiShu = defineAsyncComponent(() => import('@/views/adapter/FeiShu.vue'))
const AdapterSecluded = defineAsyncComponent(() => import('@/views/adapter/Secluded.vue'))
// 沙箱测试（独立导航页）
const QQSandbox = defineAsyncComponent(() => import('@/views/adapter/QQSandbox.vue'))
// 词库调试（独立导航页）
const DicDebug = defineAsyncComponent(() => import('@/views/DicDebug.vue'))
// 积木编程（独立导航页）
const BlockCoding = defineAsyncComponent(() => import('@/views/BlockCoding.vue'))
// AI 协作（独立导航页）
const AIChat = defineAsyncComponent(() => import('@/views/AIChat.vue'))

// 扩展部署
const ExtensionDeploy = defineAsyncComponent(() => import('@/views/ExtensionDeploy.vue'))
// 自定义页面（词库经注入类 `面板` 添加、带 url 的菜单项）
const CustomPage = defineAsyncComponent(() => import('@/views/CustomPage.vue'))
// 插件管理
const PluginManager = defineAsyncComponent(() => import('@/views/PluginManager.vue'))
// 库管理（`package/`：从 GitHub 拉入 / 删除）
const PackageManager = defineAsyncComponent(() => import('@/views/PackageManager.vue'))
// 查看文档
const DocViewer = defineAsyncComponent(() => import('@/views/DocViewer.vue'))
// OPUI面板
const OpuiPanel = defineAsyncComponent(() => import('@/views/OpuiPanel.vue'))
// 文件管理
const FileManager = defineAsyncComponent(() => import('@/views/FileManager.vue'))
// 系统状态
const SysStatus = defineAsyncComponent(() => import('@/views/SysStatus.vue'))
// 实时数据
const RtLog = defineAsyncComponent(() => import('@/views/LogView.vue'))
const RtWebSocket = defineAsyncComponent(() => import('@/views/basic/WebSocket.vue'))
const RtTasks = defineAsyncComponent(() => import('@/views/ScheduledTasks.vue'))
const RtVars = defineAsyncComponent(() => import('@/views/ThreadVars.vue'))
const RtSecurity = defineAsyncComponent(() => import('@/views/SecurityCheck.vue'))
// 云工具
const CloudTool = defineAsyncComponent(() => import('@/views/CloudTool.vue'))
// 编译词库
const Compile = defineAsyncComponent(() => import('@/views/Compile.vue'))
// 设置
const Settings = defineAsyncComponent(() => import('@/views/Settings.vue'))

const viewMap = {
  'load-page': LoadPage,
  'sys-status': SysStatus,
  'rt-terminal': RtLog,
  'rt-ws': RtWebSocket,
  'rt-tasks': RtTasks,
  'rt-vars': RtVars,
  'rt-security': RtSecurity,
  'basic-server': BasicServer,
	'basic-server-list': BasicServerList,
	'basic-ngrok': BasicNgrok,
	'basic-ftp': BasicFtp,
	'basic-sftp': BasicSftp,
	'basic-cloudtool-server': BasicCloudToolServer,
	'basic-ai': BasicAi,

	'adapter-qq': AdapterQQ,
  'adapter-napcat': AdapterNapCat,
  'adapter-yunhu': AdapterYunHu,
  'adapter-feishu': AdapterFeiShu,
  'adapter-secluded': AdapterSecluded,
  'qq-sandbox': QQSandbox,
  'dic-debug': DicDebug,
  'block-coding': BlockCoding,
  'ai-chat': AIChat,

  'opui-panel': OpuiPanel,
  'file-manager': FileManager,
  'extension-deploy': ExtensionDeploy,
  'plugin-manager': PluginManager,
  'package-manager': PackageManager,
  'doc-view': DocViewer,
  'cloud-tool': CloudTool,
  'compile': Compile,
  'settings': Settings,
}

const DEFAULT_PAGE = 'sys-status'
const DEFAULT_LOAD_PAGE = 'load-page'

const activePage = ref(DEFAULT_LOAD_PAGE)
const currentView = shallowRef(viewMap[DEFAULT_LOAD_PAGE])
const currentViewProps = shallowRef({})

/* ================= URL 工具 ================= */
function getPageFromUrl() {
  return new URLSearchParams(location.search).get('page')
}

function updateUrl(page) {
  const url = new URL(location.href)
  url.searchParams.set('page', page)
  history.replaceState(null, '', url)
}

/* ================= 页面切换 ================= */
// 动态页面：词库经注入类 `面板` 添加的菜单项（带 `url`）。
function findCustomPage(page) {
  const item = (pluginMenus.value.items || []).find((it) => it.id === page)
  return item && item.url ? item : null
}

function applyPage(page) {
  const custom = findCustomPage(page)
  if (viewMap[page]) {
    activePage.value = page
    currentView.value = viewMap[page]
    currentViewProps.value = {}
  } else if (custom) {
    activePage.value = page
    currentView.value = CustomPage
    currentViewProps.value = { url: custom.url }
  } else {
    page = DEFAULT_PAGE
    activePage.value = page
    currentView.value = viewMap[page]
    currentViewProps.value = {}
  }
  updateUrl(page)
}

// 侧边栏菜单切换
function switchPage(page) {
  if (!viewMap[page] && !findCustomPage(page)) {
    return // 忽略无效菜单项（如子菜单父级的 index），避免误跳回默认页
  }
  applyPage(page)
}

// 打开页面时自动展开其所属分组下拉（支持 URL 直达/跨页跳转）。
watch(activePage, (page) => {
  const g = pageGroupMap.value[page]
  if (g) nextTick(() => menuRef.value?.open?.(g))
})

// 供子页面（如 QQ 列表点击「沙箱测试」）跳转到独立导航页
provide('navigate', switchPage)

/* ================= 初始化 ================= */
let offMenuPush = null
onMounted(async () => {
  // 词库经注入类 `面板` 增删菜单后，服务端广播 menu_update → 重新拉取左侧导航。
  offMenuPush = onPush((msg) => {
    if (msg.type === 'menu_update') loadPluginMenus()
  })
  // 先加载插件菜单（左侧导航按已加载插件渲染），再检测编译环境，再决定进入的页面。
  await loadPluginMenus()
  await checkCompileEnv()
  const page = getPageFromUrl() || DEFAULT_PAGE
  applyPage(page)
})

onUnmounted(() => {
  if (offMenuPush) offMenuPush()
})
</script>

<style scoped>
.background {
  position: fixed;
  top: 0;
  left: 0;
  right: 0;
  bottom: 0;
  z-index: 0;
  pointer-events: none;
}
.background::before {
  content: '';
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  bottom: 0;
  background-image: var(--bg-image, none);
  background-size: cover;
  background-position: center;
  background-repeat: no-repeat;
  opacity: 0.5;
}

.layout {
  position: relative;
  z-index: 1;
  height: 100vh;
  /* 移动端浏览器地址栏伸缩时 100vh 会留白，dvh 跟随可视高度（不支持的浏览器回退上面的 vh） */
  height: 100dvh;
  display: flex;
  flex-direction: column;
}

.page-header {
  flex-shrink: 0;
}

.main {
  flex: 1;
  display: flex;
  overflow: hidden;
}

.sidebar {
  display: flex;
  flex-direction: column;
}

.menu {
  flex: 1;
  overflow-y: auto;
  --el-menu-bg-color: transparent;
  --el-menu-hover-bg-color: transparent;
  --el-menu-active-bg-color: transparent;
}

.sidebar-tools {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 2px;
}

/* 折叠态侧栏仅 64px 宽，收紧按钮内边距，保证图标居中 */
.sidebar-tools :deep(.el-button) {
  padding: 6px;
  margin: 0;
}

.content {
  flex: 1;
  padding: 16px;
  overflow: auto;
  position: relative;
}

/* ==================== 手机端适配 ==================== */
.content-mobile {
  padding: 12px;
}

/* 文件管理页需要贴边，去掉内容区内边距 */
.content-flush {
  padding: 0;
}

/* 手机端抽屉菜单 */
.mobile-drawer-body {
  display: flex;
  flex-direction: column;
  min-height: 100%;
}

.mobile-drawer-title {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 12px 16px;
  border-bottom: 1px solid var(--el-border-color-lighter);
  margin-bottom: 8px;
}

.mobile-drawer-logo {
  font-size: 18px;
  font-weight: 700;
  color: var(--el-color-primary);
}

.mobile-menu {
  border-right: none;
  --el-menu-bg-color: transparent;
  --el-menu-hover-bg-color: transparent;
}

/* 小屏手机优化 */
@media (max-width: 480px) {
  .content-mobile {
    padding: 8px;
  }

  .page-header {
    padding: 8px 12px;
  }
}
</style>
