<template>
  <div class="background" :style="{ '--bg-image': bgImage, backgroundColor: bgColor || 'var(--el-bg-color)' }"></div>
  <ElConfigProvider>
    <div class="layout" :class="{ 'vsc-dark': isDarkMode, 'is-mobile': isMobile }">
      <header v-if="isMobile && activePage !== 'file-manager'" class="vsc-topbar">
        <button class="vsc-icon-btn" title="打开菜单" @click="mobileMenuOpen = true">
          <ElIcon><Menu /></ElIcon>
        </button>
        <span class="vsc-topbar-title">{{ pageTitle }}</span>
      </header>

      <div class="vsc-body">
        <nav v-if="!isMobile" class="vsc-activity">
          <div class="vsc-activity-list">
            <button
              v-for="entry in activityEntries"
              :key="entry.key"
              class="vsc-activity-btn"
              :class="{ active: isEntryActive(entry) }"
              :title="entryTitle(entry)"
              @click="onActivityClick(entry)"
            >
              <ElIcon><component :is="iconOf(entryIcon(entry)) || Grid" /></ElIcon>
            </button>
          </div>
          <div v-if="sidebarCollapsed" class="vsc-activity-footer">
            <button
              class="vsc-activity-btn"
              :title="isDarkMode ? '切换为浅色模式' : '切换为深色模式'"
              @click="toggleTheme"
            >
              <ElIcon v-if="isDarkMode"><Moon /></ElIcon>
              <ElIcon v-else><Sunny /></ElIcon>
            </button>
            <button class="vsc-activity-btn" title="退出登录" @click="logout">
              <ElIcon><SwitchButton /></ElIcon>
            </button>
          </div>
        </nav>

        <button
          v-if="!isMobile && sidebarCollapsed"
          class="vsc-sidebar-restore"
          title="显示侧栏"
          @click="sidebarCollapsed = false"
        >
          <ElIcon><DArrowRight /></ElIcon>
        </button>

        <aside v-if="!isMobile && !sidebarCollapsed" class="vsc-sidebar">
          <div class="vsc-sidebar-head">
            <span class="vsc-sidebar-title">{{ sidebarTitle }}</span>
            <button class="vsc-icon-btn" title="隐藏侧栏" @click="sidebarCollapsed = true">
              <ElIcon><DArrowLeft /></ElIcon>
            </button>
          </div>
          <div v-if="activeSection.type === 'files'" class="vsc-files">
            <div class="vsc-files-bar">
              <button class="vsc-icon-btn" title="上一级" @click="explorerUp">
                <ElIcon><ArrowUp /></ElIcon>
              </button>
              <span class="vsc-files-path" :title="fileExplorer.path">
                {{ fileExplorer.path || '应用目录' }}
              </span>
              <button class="vsc-icon-btn" title="刷新" @click="loadFileExplorer(fileExplorer.path)">
                <ElIcon><Refresh /></ElIcon>
              </button>
            </div>
            <div v-loading="fileExplorer.loading" class="vsc-files-list">
              <button
                v-for="entry in fileExplorer.entries"
                :key="entry.path"
                class="vsc-file-item"
                :title="entry.path"
                @click="onExplorerEntry(entry)"
              >
                <ElIcon :size="15" :color="entry.dir ? '#e6a23c' : '#409eff'">
                  <Folder v-if="entry.dir" />
                  <Document v-else />
                </ElIcon>
                <span class="vsc-file-name">{{ entry.name }}</span>
              </button>
              <div v-if="!fileExplorer.entries.length && !fileExplorer.loading" class="vsc-sidebar-empty">
                目录为空
              </div>
            </div>
          </div>
          <div v-else class="vsc-sidebar-list">
            <button
              v-for="item in sidebarItems"
              :key="item.id"
              class="vsc-sidebar-item"
              :class="{ active: activePage === item.id }"
              :title="item.title"
              @click="openPage(item.id)"
            >
              <ElIcon v-if="iconOf(item.icon)"><component :is="iconOf(item.icon)" /></ElIcon>
              <span class="vsc-sidebar-item-text">{{ item.title }}</span>
            </button>
            <div v-if="!sidebarItems.length" class="vsc-sidebar-empty">没有可显示的页面</div>
          </div>
          <div class="vsc-sidebar-footer">
            <button class="vsc-footer-btn" @click="toggleTheme">
              <ElIcon v-if="isDarkMode"><Moon /></ElIcon>
              <ElIcon v-else><Sunny /></ElIcon>
              <span>{{ isDarkMode ? '浅色模式' : '深色模式' }}</span>
            </button>
            <button class="vsc-footer-btn" @click="logout">
              <ElIcon><SwitchButton /></ElIcon>
              <span>退出登录</span>
            </button>
          </div>
        </aside>

        <main class="vsc-editor">
          <div v-if="!isMobile" class="vsc-tabs">
            <div
              v-for="tab in openTabs"
              :key="tab.id"
              class="vsc-tab"
              :class="{ 'is-active': tab.id === activePage }"
              :title="tabTitle(tab.id)"
              @click="openPage(tab.id)"
              @mousedown.middle.prevent="closeTab(tab.id)"
            >
              <ElIcon v-if="pageIcon(tab.id)" class="vsc-tab-icon">
                <component :is="pageIcon(tab.id)" />
              </ElIcon>
              <span class="vsc-tab-label">{{ tabTitle(tab.id) }}</span>
              <span class="vsc-tab-close" @click.stop="closeTab(tab.id)">
                <ElIcon><Close /></ElIcon>
              </span>
            </div>
          </div>
          <div
            id="main-content"
            class="vsc-editor-body"
            :class="{ 'vsc-editor-body--flush': activePage === 'file-manager' }"
          >
            <component :is="currentView" v-bind="currentViewProps" />

            <ElBacktop target="#main-content" :right="16" :bottom="16">
              <ElIcon><ArrowUpBold /></ElIcon>
            </ElBacktop>
          </div>
        </main>
      </div>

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
            <ElMenuItem index="file-manager">
              <ElIcon><Files /></ElIcon>
              <template #title>文件</template>
            </ElMenuItem>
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
          <div class="mobile-drawer-footer">
            <ElButton text @click="toggleTheme">
              <ElIcon>
                <Moon v-if="isDarkMode" />
                <Sunny v-else />
              </ElIcon>
              <span>{{ isDarkMode ? '浅色模式' : '深色模式' }}</span>
            </ElButton>
            <ElButton text @click="logout">
              <ElIcon><SwitchButton /></ElIcon>
              <span>退出登录</span>
            </ElButton>
          </div>
        </div>
      </ElDrawer>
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
  defineAsyncComponent,
  watch,
  reactive,
} from 'vue'
import {
  Setting,
  Connection,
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
  DArrowLeft,
  DArrowRight,
  Files,
  Folder,
  ArrowUp,
  Refresh,
} from '@element-plus/icons-vue'
import { apiPost, onPush } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

const DEFAULT_BG = ''

const bgImage = ref('')
const bgColor = ref('')
const bgBlobUrl = ref(null)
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
  revokeBgBlob()
  const item = isDarkMode.value ? bgConfig.value.dark : bgConfig.value.light
  let loaded = false
  if (item && item.type && item.data) {
    if (item.type === 'local') {
      try {
        const res = await fetch(item.data)
        const blob = await res.blob()
        const blobUrl = URL.createObjectURL(blob)
        bgBlobUrl.value = blobUrl
        bgImage.value = `url(${blobUrl})`
        loaded = true
      } catch (e) {
        console.error('背景图加载失败，降级使用原值:', e)
        bgImage.value = `url(${item.data})`
        loaded = true
      }
    } else {
      bgImage.value = `url(${item.data})`
      loaded = true
    }
  }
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

const isDarkMode = inject('isDarkMode')
const toggleTheme = inject('toggleTheme')

watch(isDarkMode, applyBgForTheme)

const logout = inject('logout')

const { isMobile } = useMobile()
const mobileMenuOpen = ref(false)

// 桌面：活动栏选中的分组 / 页面，以及侧栏折叠状态
const activeSection = ref({ type: 'item', id: '' })
const sidebarCollapsed = ref(false)

const pageTitleMap = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) {
    m[it.id] = it.title
  }
  return m
})

const pageTitle = computed(() => pageTitleMap.value[activePage.value] || 'Nebula')

const sidebarTitle = computed(() => {
  const s = activeSection.value
  if (s.type === 'files') {
    const parts = fileExplorer.path.split('/').filter(Boolean)
    return parts.length ? parts[parts.length - 1] : fileExplorer.root || '文件列表'
  }
  if (s.type === 'group') {
    const g = (pluginMenus.value.groups || []).find((it) => it.id === s.id)
    return g ? g.title : '页面'
  }
  return '页面'
})

const sidebarItems = computed(() => {
  const s = activeSection.value
  if (s.type === 'group') {
    const entry = navEntries.value.find((e) => e.type === 'group' && e.group.id === s.id)
    return entry ? entry.children : []
  }
  return (pluginMenus.value.items || [])
    .filter((it) => !it.group)
    .sort((a, b) => (a.order ?? 0) - (b.order ?? 0))
})

// 侧栏「文件列表」：轻量目录浏览，点击文件交给文件管理页打开
const fileExplorer = reactive({ path: '', root: '', entries: [], loading: false })
const fileOpenRequest = ref(null)
provide('fileOpenRequest', fileOpenRequest)
provide('fileExplorer', fileExplorer)
provide('refreshFileExplorer', () => loadFileExplorer(fileExplorer.path))

async function loadFileExplorer(path = fileExplorer.path) {
  fileExplorer.loading = true
  try {
    const data = await apiPost({ type: 'file_list', data: { path } })
    fileExplorer.path = path
    fileExplorer.entries = data?.entries || []
    if (data?.root) fileExplorer.root = data.root
  } catch (e) {
    console.error('加载文件列表失败:', e)
    fileExplorer.entries = []
  } finally {
    fileExplorer.loading = false
  }
}

function explorerUp() {
  const idx = fileExplorer.path.lastIndexOf('/')
  loadFileExplorer(idx < 0 ? '' : fileExplorer.path.slice(0, idx))
}

function onExplorerEntry(entry) {
  if (entry.dir) {
    loadFileExplorer(entry.path)
    return
  }
  fileOpenRequest.value = entry.path
  openPage('file-manager')
}

// 活动栏固定第一项为文件列表，后面是插件登记的页面 / 分组
const FILES_ENTRY = { type: 'files', key: 'files', id: 'files', title: '文件列表', icon: 'Files' }

const activityEntries = computed(() => [FILES_ENTRY, ...navEntries.value])

// 已打开的功能页标签（顺序即打开顺序）
const openTabs = ref([])

const pageMeta = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) m[it.id] = it
  return m
})

const FALLBACK_TITLES = { 'dic-debug': '词库调试', 'file-manager': '文件编辑' }

function tabTitle(id) {
  return pageMeta.value[id]?.title || pageTitleMap.value[id] || FALLBACK_TITLES[id] || id
}

function pageIcon(id) {
  return iconOf(pageMeta.value[id]?.icon)
}

// 关闭标签：活动标签关闭后优先激活右侧，其次左侧，最后回到默认页
function closeTab(id) {
  const idx = openTabs.value.findIndex((t) => t.id === id)
  if (idx < 0) return
  openTabs.value.splice(idx, 1)
  if (activePage.value !== id) return
  const next = openTabs.value[idx] || openTabs.value[idx - 1]
  openPage(next ? next.id : isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

function entryIcon(entry) {
  if (entry.type === 'files') return entry.icon
  return entry.type === 'group' ? entry.group.icon : entry.item.icon
}

function entryTitle(entry) {
  if (entry.type === 'files') return entry.title
  return entry.type === 'group' ? entry.group.title : entry.item.title
}

// 活动栏高亮：文件列表 / 分组对应侧栏内容，单页对应当前标签
function isEntryActive(entry) {
  if (entry.type === 'files') return activeSection.value.type === 'files'
  if (entry.type === 'group') {
    return activeSection.value.type === 'group' && activeSection.value.id === entry.group.id
  }
  return activePage.value === entry.item.id
}

// 活动栏：文件列表 / 分组再次点击收起侧栏；单页直接打开标签
function onActivityClick(entry) {
  if (entry.type === 'item') {
    openPage(entry.item.id)
    return
  }
  const isFiles = entry.type === 'files'
  const kind = isFiles ? 'files' : 'group'
  const id = isFiles ? 'files' : entry.group.id
  const same = activeSection.value.type === kind && activeSection.value.id === id
  if (same) {
    sidebarCollapsed.value = !sidebarCollapsed.value
    return
  }
  activeSection.value = isFiles ? { type: 'files' } : { type: 'group', id }
  sidebarCollapsed.value = false
  if (isFiles && !fileExplorer.entries.length && !fileExplorer.loading) {
    loadFileExplorer('')
  }
}

function openMobileNav() {
  mobileMenuOpen.value = true
}
provide('openMobileNav', openMobileNav)

function onMobileMenuSelect(page) {
  mobileMenuOpen.value = false
  switchPage(page)
}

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
  Files,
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
    try {
      const dics = await apiPost({ type: 'pkg_imported' })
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

const navEntries = computed(() => {
  const groups = pluginMenus.value.groups || []
  const items = pluginMenus.value.items || []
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

import LoadPage from '@/views/Load.vue'
const BasicServer = defineAsyncComponent(() => import('@/views/basic/Server.vue'))
const BasicServerList = defineAsyncComponent(() => import('@/views/basic/ServerList.vue'))
const BasicNgrok = defineAsyncComponent(() => import('@/views/basic/Ngrok.vue'))
const BasicFtp = defineAsyncComponent(() => import('@/views/basic/Ftp.vue'))
const BasicSftp = defineAsyncComponent(() => import('@/views/basic/Sftp.vue'))
const BasicAi = defineAsyncComponent(() => import('@/views/basic/Ai.vue'))
const AdapterQQ = defineAsyncComponent(() => import('@/views/adapter/QQ.vue'))
const AdapterNapCat = defineAsyncComponent(() => import('@/views/adapter/NapCat.vue'))
const AdapterYunHu = defineAsyncComponent(() => import('@/views/adapter/YunHu.vue'))
const AdapterFeiShu = defineAsyncComponent(() => import('@/views/adapter/FeiShu.vue'))
const AdapterSecluded = defineAsyncComponent(() => import('@/views/adapter/Secluded.vue'))
const QQSandbox = defineAsyncComponent(() => import('@/views/adapter/QQSandbox.vue'))
const DicDebug = defineAsyncComponent(() => import('@/views/DicDebug.vue'))
const BlockCoding = defineAsyncComponent(() => import('@/views/BlockCoding.vue'))
const AIChat = defineAsyncComponent(() => import('@/views/AIChat.vue'))

const ExtensionDeploy = defineAsyncComponent(() => import('@/views/ExtensionDeploy.vue'))
const CustomPage = defineAsyncComponent(() => import('@/views/CustomPage.vue'))
const PackageManager = defineAsyncComponent(() => import('@/views/PackageManager.vue'))
const DocViewer = defineAsyncComponent(() => import('@/views/DocViewer.vue'))
const OpuiPanel = defineAsyncComponent(() => import('@/views/OpuiPanel.vue'))
const FileManager = defineAsyncComponent(() => import('@/views/FileManager.vue'))
const SysStatus = defineAsyncComponent(() => import('@/views/SysStatus.vue'))
const RtLog = defineAsyncComponent(() => import('@/views/LogView.vue'))
const RtWebSocket = defineAsyncComponent(() => import('@/views/basic/WebSocket.vue'))
const RtTasks = defineAsyncComponent(() => import('@/views/ScheduledTasks.vue'))
const RtSecurity = defineAsyncComponent(() => import('@/views/SecurityCheck.vue'))
const Settings = defineAsyncComponent(() => import('@/views/Settings.vue'))

const viewMap = {
  'load-page': LoadPage,
  'sys-status': SysStatus,
  'rt-terminal': RtLog,
  'rt-ws': RtWebSocket,
  'rt-tasks': RtTasks,
  'rt-security': RtSecurity,
  'basic-server': BasicServer,
	'basic-server-list': BasicServerList,
	'basic-ngrok': BasicNgrok,
	'basic-ftp': BasicFtp,
	'basic-sftp': BasicSftp,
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
  'package-manager': PackageManager,
  'doc-view': DocViewer,
  'settings': Settings,
}

const DEFAULT_PAGE = 'sys-status'
const DEFAULT_LOAD_PAGE = 'load-page'

const activePage = ref(DEFAULT_LOAD_PAGE)
const currentView = shallowRef(viewMap[DEFAULT_LOAD_PAGE])
const currentViewProps = shallowRef({})

// ================= URL 工具 =================
function getPageFromUrl() {
  return new URLSearchParams(location.search).get('page')
}

function updateUrl(page) {
  const url = new URL(location.href)
  url.searchParams.set('page', page)
  history.replaceState(null, '', url)
}

// 动态页面：词库经注入类 面板 添加的菜单项（带 url）。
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
    page = isMobile.value ? 'file-manager' : DEFAULT_PAGE
    activePage.value = page
    currentView.value = viewMap[page]
    currentViewProps.value = {}
  }
  updateUrl(page)
}

// 打开 / 切换功能页标签（不改变左侧栏内容）
function openPage(page) {
  if (!viewMap[page] && !findCustomPage(page)) {
    return
  }
  if (!openTabs.value.some((t) => t.id === page)) {
    openTabs.value.push({ id: page })
  }
  applyPage(page)
}

// 导航（移动端菜单等）：打开标签并同步侧栏分组
function switchPage(page) {
  if (!viewMap[page] && !findCustomPage(page)) {
    return
  }
  openPage(page)
  const g = pageGroupMap.value[page]
  activeSection.value = g ? { type: 'group', id: g } : { type: 'item', id: page }
}

provide('navigate', openPage)

let offMenuPush = null
onMounted(async () => {
  offMenuPush = onPush((msg) => {
    if (msg.type === 'menu_update') loadPluginMenus()
  })
  await loadPluginMenus()
  const page = getPageFromUrl() || (isMobile.value ? 'file-manager' : DEFAULT_PAGE)
  openPage(page)
  // 桌面默认展开「文件列表」
  if (!isMobile.value) {
    activeSection.value = { type: 'files' }
    sidebarCollapsed.value = false
    loadFileExplorer('')
  }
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

/* ===== VS Code 外观变量 ===== */
.layout {
  position: relative;
  z-index: 1;
  height: 100vh;
  height: 100dvh;
  display: flex;
  flex-direction: column;
  background: var(--vsc-editor-bg);
  color: var(--vsc-editor-fg);
  --vsc-titlebar-bg: #dddddd;
  --vsc-titlebar-fg: #333333;
  --vsc-activity-bg: #2c2c2c;
  --vsc-activity-fg: #ffffff;
  --vsc-activity-active: #ffffff;
  --vsc-sidebar-bg: #f3f3f3;
  --vsc-sidebar-fg: #333333;
  --vsc-sidebar-hover: #e4e4e4;
  --vsc-editor-bg: #ffffff;
  --vsc-editor-fg: #333333;
  --vsc-border: #d4d4d4;
  --vsc-tab-bg: #ececec;
  --vsc-hover: rgba(0, 0, 0, 0.07);
}

.layout.vsc-dark {
  --vsc-titlebar-bg: #3c3c3c;
  --vsc-titlebar-fg: #cccccc;
  --vsc-activity-bg: #333333;
  --vsc-activity-fg: #858585;
  --vsc-activity-active: #ffffff;
  --vsc-sidebar-bg: #252526;
  --vsc-sidebar-fg: #cccccc;
  --vsc-sidebar-hover: #2a2d2e;
  --vsc-editor-bg: #1e1e1e;
  --vsc-editor-fg: #cccccc;
  --vsc-border: #3c3c3c;
  --vsc-tab-bg: #2d2d2d;
  --vsc-hover: rgba(255, 255, 255, 0.08);
}

/* ===== 图标按钮 ===== */
.vsc-icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  padding: 0;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: inherit;
  cursor: pointer;
  font-size: 15px;
}

.vsc-icon-btn:hover {
  background: var(--vsc-hover);
}

/* ===== 主体三栏 ===== */
.vsc-body {
  flex: 1;
  min-height: 0;
  display: flex;
  overflow: hidden;
}

.vsc-activity {
  flex-shrink: 0;
  width: 48px;
  display: flex;
  flex-direction: column;
  align-items: stretch;
  background: var(--vsc-activity-bg);
  color: var(--vsc-activity-fg);
  overflow: hidden;
}

.vsc-activity-list {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow-y: auto;
  overflow-x: hidden;
}

.vsc-activity-footer {
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  border-top: 1px solid var(--vsc-hover);
}

.vsc-activity-btn {
  position: relative;
  width: 48px;
  height: 48px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  border: none;
  background: transparent;
  color: inherit;
  font-size: 22px;
  cursor: pointer;
  opacity: 0.8;
}

.vsc-activity-btn:hover {
  opacity: 1;
}

.vsc-activity-btn.active {
  color: var(--vsc-activity-active);
  opacity: 1;
}

.vsc-activity-btn.active::before {
  content: '';
  position: absolute;
  left: 0;
  top: 0;
  bottom: 0;
  width: 2px;
  background: var(--vsc-activity-active);
}

.vsc-sidebar {
  flex-shrink: 0;
  width: 220px;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--vsc-sidebar-bg);
  color: var(--vsc-sidebar-fg);
  border-right: 1px solid var(--vsc-border);
}

.vsc-sidebar-head {
  flex-shrink: 0;
  height: 35px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 0 4px 0 14px;
}

.vsc-sidebar-title {
  font-size: 11px;
  font-weight: 700;
  letter-spacing: 0.6px;
  text-transform: uppercase;
  opacity: 0.75;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-sidebar-list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  overflow-x: hidden;
  padding-bottom: 8px;
}

.vsc-sidebar-item {
  width: 100%;
  height: 28px;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 0 10px 0 16px;
  border: none;
  background: transparent;
  color: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  white-space: nowrap;
  overflow: hidden;
}

.vsc-sidebar-item:hover {
  background: var(--vsc-sidebar-hover);
}

.vsc-sidebar-item.active {
  background: var(--vsc-sidebar-hover);
  box-shadow: inset 0 0 0 1px rgba(0, 122, 204, 0.5);
}

.vsc-sidebar-item .el-icon {
  flex-shrink: 0;
  font-size: 15px;
  opacity: 0.85;
}

.vsc-sidebar-item-text {
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-sidebar-empty {
  padding: 12px 16px;
  font-size: 12px;
  opacity: 0.55;
}

.vsc-sidebar-footer {
  flex-shrink: 0;
  display: flex;
  flex-direction: column;
  padding: 6px 6px 8px;
  border-top: 1px solid var(--vsc-border);
}

.vsc-footer-btn {
  width: 100%;
  height: 30px;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 0 8px;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}

.vsc-footer-btn:hover {
  background: var(--vsc-sidebar-hover);
}

/* ===== 侧栏文件列表 ===== */
.vsc-files {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}

.vsc-files-bar {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 4px;
  padding: 0 6px 6px 10px;
}

.vsc-files-path {
  flex: 1;
  min-width: 0;
  font-size: 12px;
  opacity: 0.7;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-files-list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  overflow-x: hidden;
  padding-bottom: 8px;
}

.vsc-file-item {
  width: 100%;
  height: 26px;
  display: flex;
  align-items: center;
  gap: 7px;
  padding: 0 10px 0 14px;
  border: none;
  background: transparent;
  color: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  white-space: nowrap;
  overflow: hidden;
}

.vsc-file-item:hover {
  background: var(--vsc-sidebar-hover);
}

.vsc-file-name {
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-sidebar-restore {
  flex-shrink: 0;
  width: 22px;
  display: flex;
  align-items: center;
  justify-content: center;
  border: none;
  border-right: 1px solid var(--vsc-border);
  background: var(--vsc-sidebar-bg);
  color: var(--vsc-sidebar-fg);
  cursor: pointer;
  font-size: 13px;
}

.vsc-sidebar-restore:hover {
  background: var(--vsc-sidebar-hover);
}

/* ===== 编辑区 ===== */
.vsc-editor {
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--vsc-editor-bg);
  overflow: hidden;
}

.vsc-tabs {
  flex-shrink: 0;
  height: 35px;
  display: flex;
  align-items: stretch;
  background: var(--vsc-tab-bg);
  border-bottom: 1px solid var(--vsc-border);
  overflow-x: auto;
  overflow-y: hidden;
  user-select: none;
}

.vsc-tab {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 6px;
  max-width: 200px;
  padding: 0 6px 0 12px;
  border-right: 1px solid var(--vsc-border);
  border-top: 1px solid transparent;
  background: transparent;
  color: var(--vsc-editor-fg);
  font-size: 13px;
  cursor: pointer;
  white-space: nowrap;
  opacity: 0.8;
}

.vsc-tab:hover {
  background: var(--vsc-hover);
  opacity: 1;
}

.vsc-tab.is-active {
  background: var(--vsc-editor-bg);
  border-top-color: #007acc;
  opacity: 1;
}

.vsc-tab-icon {
  flex-shrink: 0;
  font-size: 14px;
  opacity: 0.85;
}

.vsc-tab-label {
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-tab-close {
  flex-shrink: 0;
  width: 18px;
  height: 18px;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 3px;
  font-size: 12px;
  opacity: 0;
}

.vsc-tab:hover .vsc-tab-close,
.vsc-tab.is-active .vsc-tab-close {
  opacity: 0.7;
}

.vsc-tab-close:hover {
  background: var(--vsc-hover);
  opacity: 1;
}

.vsc-editor-body {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 16px;
  position: relative;
}

.vsc-editor-body--flush {
  padding: 0;
  overflow: hidden;
}

/* ===== 移动端顶部菜单栏 ===== */
.vsc-topbar {
  flex-shrink: 0;
  height: 46px;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0 8px;
  background: var(--vsc-titlebar-bg);
  color: var(--vsc-titlebar-fg);
  border-bottom: 1px solid var(--vsc-border);
}

.vsc-topbar-title {
  flex: 1;
  min-width: 0;
  font-size: 15px;
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.layout.is-mobile .vsc-editor-body {
  padding: 12px;
}

.layout.is-mobile .vsc-editor-body--flush {
  padding: 0;
}

/* ===== 移动端菜单抽屉 ===== */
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

.mobile-drawer-footer {
  margin-top: auto;
  padding-top: 8px;
  border-top: 1px solid var(--el-border-color-lighter);
  display: flex;
  flex-direction: column;
  align-items: stretch;
}

.mobile-drawer-footer :deep(.el-button) {
  justify-content: flex-start;
  margin: 0;
  padding: 8px 12px;
}

@media (min-width: 769px) {
  .background {
    display: none;
  }
}
</style>
