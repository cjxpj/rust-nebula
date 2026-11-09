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
          <div class="vsc-activity-footer">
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

        <aside
          v-if="!isMobile && !sidebarCollapsed"
          class="vsc-sidebar"
          :style="{ width: sidebarWidth + 'px' }"
        >
          <div
            v-if="activeSection.type === 'files'"
            class="vsc-files"
            :class="{ 'is-drop-active': filesDragActive }"
            @dragenter="onFilesDragEnter"
            @dragover="onFilesRootDragOver"
            @dragleave="onFilesDragLeave"
            @drop="onFilesRootDrop"
          >
            <div class="vsc-files-bar">
              <ElSwitch
                class="vsc-mode-switch"
                :model-value="workspaceMode"
                inline-prompt
                size="small"
                :width="68"
                active-value="solo"
                inactive-value="ide"
                active-text="SOLO"
                inactive-text="IDE"
                @change="onWorkspaceModeChange"
              />
              <button class="vsc-icon-btn" title="刷新" @click="loadFileExplorer()">
                <ElIcon><Refresh /></ElIcon>
              </button>
            </div>
            <div v-if="uploadState" class="vsc-files-upload">
              <span class="vsc-files-upload-name">{{ uploadState.name }}</span>
              <ElProgress :percentage="uploadState.percent" :stroke-width="4" :show-text="false" />
            </div>
            <div v-loading="fileExplorer.loading" class="vsc-files-list" @contextmenu.prevent="onFilesContextMenu">
              <button
                v-for="entry in visibleFileEntries"
                :key="entry.node.path"
                class="vsc-file-item"
                :class="{ 'is-drop-target': filesDropPath === entry.node.path }"
                :style="{ paddingLeft: 14 + entry.depth * 14 + 'px' }"
                :title="entry.node.path"
                @click="onExplorerEntry(entry.node)"
                @contextmenu.prevent.stop="onEntryContextMenu($event, entry.node)"
                @dragover="onEntryDragOver($event, entry.node)"
                @drop="onEntryDrop($event, entry.node)"
              >
                <ElIcon
                  class="vsc-file-caret"
                  :class="{ expanded: entry.node.dir && entry.node.expanded }"
                  :size="12"
                >
                  <ArrowRight v-if="entry.node.dir" />
                </ElIcon>
                <ElIcon :size="15" :color="entry.node.dir ? '#e6a23c' : '#409eff'">
                  <FolderOpened v-if="entry.node.dir && entry.node.expanded" />
                  <Folder v-else-if="entry.node.dir" />
                  <Document v-else />
                </ElIcon>
                <span class="vsc-file-name">{{ entry.node.name }}</span>
                <ElIcon v-if="entry.node.loading" class="vsc-file-loading" :size="12"><Loading /></ElIcon>
              </button>
              <div v-if="!visibleFileEntries.length && !fileExplorer.loading" class="vsc-sidebar-empty">
                目录为空
              </div>
            </div>
            <div v-if="filesDragActive" class="vsc-drop-mask">
              <ElIcon :size="26"><UploadFilled /></ElIcon>
              <span>{{ filesDropLabel }}</span>
            </div>
          </div>
          <div v-else-if="activeSection.type === 'run'" class="vsc-run">
            <div class="vsc-run-head">运行和调试</div>
            <div class="vsc-run-file" :title="activeFilePath">{{ activeFilePath || '未打开文件' }}</div>
            <button class="vsc-run-btn" :disabled="!canRunActiveFile" @click="runActiveFile">
              <ElIcon><VideoPlay /></ElIcon>
              <span>运行当前文件</span>
            </button>
            <div class="vsc-run-hint">
              {{ canRunActiveFile ? 'Ctrl+S 保存当前文件' : '仅支持运行 .n / .wn 词库文件' }}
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
        </aside>

        <div
          v-if="!isMobile && !sidebarCollapsed"
          class="vsc-sidebar-resizer"
          title="拖动调整侧栏宽度"
          @mousedown="startSidebarResize"
        ></div>

        <input
          ref="ctxFileInput"
          type="file"
          multiple
          class="vsc-file-input-hidden"
          @change="onCtxFileInputChange"
        />

        <Teleport to="body">
          <div
            v-if="ctxMenu"
            class="vsc-ctx-menu"
            :style="{ left: ctxMenu.x + 'px', top: ctxMenu.y + 'px' }"
            @click.stop
            @contextmenu.prevent.stop
          >
            <template v-if="ctxMenu.node && ctxMenu.node.dir">
              <div class="vsc-ctx-item" @click="runCtxCommand('new-file')">新建文件</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('new-dir')">新建文件夹</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('upload')">上传文件</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('rename')">重命名</div>
              <div class="vsc-ctx-item vsc-ctx-danger" @click="runCtxCommand('delete')">删除</div>
            </template>
            <template v-else-if="ctxMenu.node">
              <div class="vsc-ctx-item" @click="runCtxCommand('open')">打开</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('rename')">重命名</div>
              <div class="vsc-ctx-item vsc-ctx-danger" @click="runCtxCommand('delete')">删除</div>
            </template>
            <template v-else>
              <div class="vsc-ctx-item" @click="runCtxCommand('new-file')">新建文件</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('new-dir')">新建文件夹</div>
              <div class="vsc-ctx-item" @click="runCtxCommand('upload')">上传文件</div>
              <div class="vsc-ctx-sep"></div>
              <div class="vsc-ctx-item" @click="runCtxCommand('refresh')">刷新</div>
            </template>
          </div>
        </Teleport>

        <main class="vsc-editor">
          <aside
            v-if="!isMobile && workspaceMode === 'solo'"
            class="vsc-ai-dock"
            :style="{ width: aiDockWidth + 'px' }"
          >
            <AIChat panel-only />
          </aside>
          <div
            v-if="!isMobile && workspaceMode === 'solo'"
            class="vsc-ai-resizer"
            @mousedown="startAiDockResize"
          ></div>
          <div class="vsc-editor-groups" :class="{ 'is-split': splitPanes.length > 0 }">
            <section
              class="vsc-editor-group"
              :class="{ 'is-drop-target': dropGroupKey === '0' }"
              :style="{ flexGrow: mainSize }"
              @dragover="onGroupDragOver($event, 0)"
              @dragleave="onGroupDragLeave($event, 0)"
              @drop="onGroupDrop($event, 0)"
            >
              <div v-if="!isMobile" class="vsc-tabs">
                <div class="vsc-tabs-scroll">
                  <div
                    v-for="tab in openTabs"
                    :key="tab.id"
                    class="vsc-tab"
                    :class="{ 'is-active': tab.id === activeTabId }"
                    :title="tabTitle(tab.id)"
                    :draggable="tab.type === 'file'"
                    @click="activateTab(tab.id)"
                    @mousedown.middle.prevent="closeTab(tab.id)"
                    @dragstart="onTabDragStart($event, tab)"
                    @dragend="onTabDragEnd"
                  >
                    <ElIcon v-if="tabIcon(tab.id)" class="vsc-tab-icon">
                      <component :is="tabIcon(tab.id)" />
                    </ElIcon>
                    <span class="vsc-tab-label">{{ tabTitle(tab.id) }}</span>
                    <span v-if="tab.type === 'file' && tab.dirty" class="vsc-tab-dot"></span>
                    <span class="vsc-tab-close" @click.stop="closeTab(tab.id)">
                      <ElIcon><Close /></ElIcon>
                    </span>
                  </div>
                </div>
                <div v-if="!splitPanes.length && activeTabIsFile" class="vsc-tabs-actions">
                  <button
                    class="vsc-icon-btn"
                    title="向右拆分编辑器"
                    @click="splitRight"
                  >
                    <svg class="vsc-split-icon-svg" viewBox="0 0 16 16" aria-hidden="true">
                      <rect x="1.6" y="2.6" width="12.8" height="10.8" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.2" />
                      <line x1="8" y1="2.6" x2="8" y2="13.4" stroke="currentColor" stroke-width="1.2" />
                    </svg>
                  </button>
                </div>
              </div>
              <div
                id="main-content"
                class="vsc-editor-body"
                :class="{ 'vsc-editor-body--flush': activeTabIsFile || activePage === 'file-manager' }"
              >
                <component :is="currentView" v-if="!activeTabIsFile" v-bind="currentViewProps" />

                <FileManager
                  v-for="tab in fileTabs"
                  v-show="tab.id === activeTabId"
                  :key="tab.id"
                  :file-path="tab.path"
                  @dirty-change="(dirty) => (tab.dirty = dirty)"
                />

                <ElBacktop target="#main-content" :right="16" :bottom="16">
                  <ElIcon><ArrowUpBold /></ElIcon>
                </ElBacktop>
              </div>
            </section>

            <template v-for="(pane, index) in splitPanes" :key="pane.id">
              <div class="vsc-group-resizer" @mousedown="startResize($event, index)"></div>
              <section
                class="vsc-editor-group vsc-editor-group--split"
                :class="{ 'is-drop-target': dropGroupKey === String(index + 1) }"
                :style="{ flexGrow: pane.size }"
                @dragover="onGroupDragOver($event, index + 1)"
                @dragleave="onGroupDragLeave($event, index + 1)"
                @drop="onGroupDrop($event, index + 1)"
              >
                <div class="vsc-tabs">
                  <div class="vsc-tabs-scroll">
                    <div
                      class="vsc-tab is-active"
                      :title="pane.path"
                      draggable="true"
                      @dragstart="onSplitTabDragStart($event, pane)"
                      @dragend="onTabDragEnd"
                    >
                      <ElIcon class="vsc-tab-icon"><Document /></ElIcon>
                      <span class="vsc-tab-label">{{ pane.path.split('/').pop() }}</span>
                      <span v-if="pane.dirty" class="vsc-tab-dot"></span>
                      <span class="vsc-tab-close" @click.stop="closeSplitPane(pane.id)">
                        <ElIcon><Close /></ElIcon>
                      </span>
                    </div>
                  </div>
                  <div v-if="index === splitPanes.length - 1" class="vsc-tabs-actions">
                    <button class="vsc-icon-btn" title="向右拆分编辑器" @click="splitPaneRight(pane)">
                      <svg class="vsc-split-icon-svg" viewBox="0 0 16 16" aria-hidden="true">
                        <rect x="1.6" y="2.6" width="12.8" height="10.8" rx="1.4" fill="none" stroke="currentColor" stroke-width="1.2" />
                        <line x1="8" y1="2.6" x2="8" y2="13.4" stroke="currentColor" stroke-width="1.2" />
                      </svg>
                    </button>
                  </div>
                </div>
                <div class="vsc-editor-body vsc-editor-body--flush">
                  <FileManager
                    :key="pane.path"
                    :file-path="pane.path"
                    @dirty-change="(dirty) => (pane.dirty = dirty)"
                  />
                </div>
              </section>
            </template>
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
              <template #title>资源管理器</template>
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
  nextTick,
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
  Files,
  Folder,
  ArrowRight,
  Refresh,
  Loading,
  UploadFilled,
  VideoPlay,
} from '@element-plus/icons-vue'
import { apiPost, onPush } from '@/api.js'
import { uploadFileTo } from '@/fileUpload.js'
import { useMobile } from '@/composables/useMobile.js'

const DEFAULT_BG = ''

// ===== 工作区状态持久化：打开的文件标签、拆分窗格、IDE/SOLO、资源管理器展开目录 =====
const WORKSPACE_STORAGE_KEY = 'nebula_workspace_state'

function readWorkspaceState() {
  try {
    const raw = localStorage.getItem(WORKSPACE_STORAGE_KEY)
    const data = raw ? JSON.parse(raw) : null
    return data && typeof data === 'object' ? data : {}
  } catch (e) {
    return {}
  }
}

const savedWorkspace = readWorkspaceState()
const savedExpandedDirList = Array.isArray(savedWorkspace.expandedDirs)
  ? savedWorkspace.expandedDirs.filter((p) => typeof p === 'string' && p)
  : []
// 首次加载资源管理器时用于恢复展开目录，之后以当前树为准
const pendingExpandedDirs = new Set(savedExpandedDirList)
let lastExpandedDirs = savedExpandedDirList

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

// 侧栏宽度（拖动侧栏右边缘调整，记住上次宽度）
const SIDEBAR_MIN_WIDTH = 160
const SIDEBAR_MAX_WIDTH = 520

function clampSidebarWidth(width) {
  const w = Number(width)
  const base = Number.isFinite(w) && w > 0 ? w : 220
  return Math.min(SIDEBAR_MAX_WIDTH, Math.max(SIDEBAR_MIN_WIDTH, base))
}

const sidebarWidth = ref(clampSidebarWidth(savedWorkspace.sidebarWidth))
let sidebarResize = null

function startSidebarResize(e) {
  if (e.button !== 0) return
  sidebarResize = { startX: e.clientX, startWidth: sidebarWidth.value }
  document.body.style.userSelect = 'none'
  document.addEventListener('mousemove', onSidebarResizeMove)
  document.addEventListener('mouseup', stopSidebarResize)
  e.preventDefault()
}

function onSidebarResizeMove(e) {
  if (!sidebarResize) return
  sidebarWidth.value = clampSidebarWidth(sidebarResize.startWidth + (e.clientX - sidebarResize.startX))
}

function stopSidebarResize() {
  sidebarResize = null
  document.body.style.userSelect = ''
  document.removeEventListener('mousemove', onSidebarResizeMove)
  document.removeEventListener('mouseup', stopSidebarResize)
}

// 工作区模式：ide = 文件编辑；solo = 文件编辑 + 左侧常驻 AI 面板（手机端没有左侧停靠区，直接进 SOLO）
const workspaceMode = ref(
  !isMobile.value && (savedWorkspace.workspaceMode === 'ide' || savedWorkspace.workspaceMode === 'solo')
    ? savedWorkspace.workspaceMode
    : isMobile.value
      ? 'solo'
      : 'ide',
)
provide('workspaceMode', workspaceMode)

// 左侧 AI 面板宽度（拖动右侧分隔条调整）
const aiDockWidth = ref(520)
let aiDockResize = null

function startAiDockResize(e) {
  if (e.button !== 0) return
  aiDockResize = { startX: e.clientX, startWidth: aiDockWidth.value }
  document.body.style.userSelect = 'none'
  document.addEventListener('mousemove', onAiDockResizeMove)
  document.addEventListener('mouseup', stopAiDockResize)
  e.preventDefault()
}

function onAiDockResizeMove(e) {
  if (!aiDockResize) return
  aiDockWidth.value = Math.min(900, Math.max(320, aiDockResize.startWidth + (e.clientX - aiDockResize.startX)))
}

function stopAiDockResize() {
  aiDockResize = null
  document.body.style.userSelect = ''
  document.removeEventListener('mousemove', onAiDockResizeMove)
  document.removeEventListener('mouseup', stopAiDockResize)
}

function onWorkspaceModeChange(mode) {
  workspaceMode.value = mode
  // AI 协作改为编辑区左侧常驻面板，不再占用顶部标签页
  const idx = openTabs.value.findIndex((t) => t.id === 'ai-chat')
  if (idx < 0) return
  const wasActive = activeTabId.value === 'ai-chat'
  openTabs.value.splice(idx, 1)
  if (!wasActive) return
  const next = openTabs.value[idx] || openTabs.value[idx - 1]
  if (next) activateTab(next.id)
  else openPage(DEFAULT_PAGE)
}

const pageTitleMap = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) {
    m[it.id] = it.title
  }
  return m
})

const pageTitle = computed(() => pageTitleMap.value[activePage.value] || 'Nebula')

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

// 侧栏「资源管理器」：树形浏览，点击文件夹展开 / 收起，点击文件在顶部标签页打开
const fileExplorer = reactive({ path: '', root: '', tree: [], loading: false })
provide('fileExplorer', fileExplorer)
provide('refreshFileExplorer', () => loadFileExplorer())

function normalizeEntries(entries) {
  return (entries || []).map((e) => ({
    name: e.name,
    path: e.path,
    dir: e.dir,
    children: null,
    expanded: false,
    loading: false,
  }))
}

async function fetchEntries(path) {
  const data = await apiPost({ type: 'file_list', data: { path } })
  if (data?.root) fileExplorer.root = data.root
  return normalizeEntries(data?.entries)
}

// 记录已展开的目录，刷新时按原状态重建
function collectExpanded(nodes, set = new Set()) {
  for (const n of nodes || []) {
    if (n.dir && n.expanded) {
      set.add(n.path)
      collectExpanded(n.children, set)
    }
  }
  return set
}

async function restoreExpanded(nodes, expanded) {
  for (const n of nodes) {
    if (!n.dir || !expanded.has(n.path)) continue
    try {
      n.children = await fetchEntries(n.path)
      n.expanded = true
      await restoreExpanded(n.children, expanded)
    } catch (e) {
      console.error('加载文件列表失败:', e)
    }
  }
}

async function loadFileExplorer() {
  // 首次加载时恢复上次展开的目录，之后沿用当前树的展开状态
  const expanded = fileExplorer.tree.length ? collectExpanded(fileExplorer.tree) : new Set(pendingExpandedDirs)
  fileExplorer.loading = true
  try {
    fileExplorer.tree = await fetchEntries('')
    await restoreExpanded(fileExplorer.tree, expanded)
  } catch (e) {
    console.error('加载文件列表失败:', e)
    fileExplorer.tree = []
  } finally {
    fileExplorer.loading = false
    if (fileExplorer.tree.length) pendingExpandedDirs.clear()
    saveWorkspaceState()
  }
}

// 按展开状态拍平成可见行，depth 用于缩进
const visibleFileEntries = computed(() => {
  const out = []
  const walk = (nodes, depth) => {
    for (const n of nodes || []) {
      out.push({ node: n, depth })
      if (n.dir && n.expanded) walk(n.children, depth + 1)
    }
  }
  walk(fileExplorer.tree, 0)
  return out
})

async function toggleDir(node) {
  if (node.expanded) {
    node.expanded = false
    saveWorkspaceState()
    return
  }
  fileExplorer.path = node.path
  node.expanded = true
  if (node.children) {
    saveWorkspaceState()
    return
  }
  node.loading = true
  try {
    node.children = await fetchEntries(node.path)
  } catch (e) {
    console.error('加载文件列表失败:', e)
    node.children = []
  } finally {
    node.loading = false
    saveWorkspaceState()
  }
}

function onExplorerEntry(entry) {
  if (entry.dir) {
    toggleDir(entry)
    return
  }
  openFile(entry.path)
}

// 侧栏「资源管理器」拖拽上传：拖到文件夹上传到该目录，拖到空白处上传到应用目录根
const filesDragActive = ref(false)
const filesDropPath = ref('')
const uploadState = ref(null)
let filesDragDepth = 0

function hasDraggedFiles(e) {
  const types = e.dataTransfer && e.dataTransfer.types
  return !!types && Array.from(types).includes('Files')
}

function resetFilesDrag() {
  filesDragDepth = 0
  filesDragActive.value = false
  filesDropPath.value = ''
}

function onFilesDragEnter(e) {
  if (!hasDraggedFiles(e)) return
  filesDragDepth++
  filesDragActive.value = true
}

function onFilesDragLeave(e) {
  if (!hasDraggedFiles(e)) return
  filesDragDepth--
  if (filesDragDepth <= 0) resetFilesDrag()
}

function onFilesRootDragOver(e) {
  if (!hasDraggedFiles(e)) return
  e.preventDefault()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'
  filesDropPath.value = ''
}

function onEntryDragOver(e, node) {
  if (!node.dir || !hasDraggedFiles(e)) return
  e.preventDefault()
  e.stopPropagation()
  if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy'
  filesDropPath.value = node.path
}

function onFilesRootDrop(e) {
  if (!hasDraggedFiles(e)) return
  e.preventDefault()
  resetFilesDrag()
  const files = e.dataTransfer && e.dataTransfer.files
  if (files && files.length) uploadDroppedFiles(files, '')
}

function onEntryDrop(e, node) {
  if (!node.dir || !hasDraggedFiles(e)) return
  e.preventDefault()
  e.stopPropagation()
  resetFilesDrag()
  const files = e.dataTransfer && e.dataTransfer.files
  if (files && files.length) uploadDroppedFiles(files, node.path)
}

const filesDropLabel = computed(() => {
  if (!filesDropPath.value) return '上传到应用目录'
  const parts = filesDropPath.value.split('/').filter(Boolean)
  return `上传到 ${parts[parts.length - 1] || '应用目录'}`
})

function findTreeNode(nodes, path) {
  for (const n of nodes || []) {
    if (n.path === path) return n
    const found = findTreeNode(n.children, path)
    if (found) return found
  }
  return null
}

// 拖拽上传：逐文件上传到指定目录，已存在的文件先确认覆盖
async function uploadDroppedFiles(files, dir) {
  const list = Array.from(files || [])
  if (!list.length) return
  let existing = new Set()
  try {
    const data = await apiPost({ type: 'file_list', data: { path: dir } })
    existing = new Set((data?.entries || []).filter((e) => !e.dir).map((e) => e.name))
  } catch (e) {
    console.error('读取目录失败:', e)
  }
  const picked = []
  for (const file of list) {
    if (!existing.has(file.name)) {
      picked.push(file)
      continue
    }
    try {
      await ElMessageBox.confirm(`文件「${file.name}」已存在，是否覆盖？`, '上传文件', {
        confirmButtonText: '覆盖',
        cancelButtonText: '取消',
        type: 'warning',
      })
      picked.push(file)
    } catch (e) {
      // 用户取消覆盖，跳过该文件
    }
  }
  if (!picked.length) return
  let success = 0
  try {
    for (const file of picked) {
      uploadState.value = { name: file.name, percent: 0 }
      try {
        await uploadFileTo(file, dir, (percent) => {
          uploadState.value = { name: file.name, percent }
        })
        success++
      } catch (e) {
        console.error(`上传 ${file.name} 失败:`, e)
        ElMessage.error(`上传 ${file.name} 失败: ` + (e.message || '未知错误'))
      }
    }
  } finally {
    uploadState.value = null
  }
  if (!success) return
  ElMessage.success(`上传成功 ${success} 个文件`)
  await loadFileExplorer()
  if (!dir) return
  const node = findTreeNode(fileExplorer.tree, dir)
  if (node && node.dir && !node.expanded) toggleDir(node)
}

// 侧栏「资源管理器」右键菜单
const ctxMenu = ref(null)
const ctxFileInput = ref(null)
let ctxUploadDir = ''
const CTX_MENU_WIDTH = 160
const CTX_MENU_HEIGHT = 260

function openCtxMenu(e, node) {
  const x = Math.max(8, Math.min(e.clientX, window.innerWidth - CTX_MENU_WIDTH - 8))
  const y = Math.max(8, Math.min(e.clientY, window.innerHeight - CTX_MENU_HEIGHT - 8))
  ctxMenu.value = { node, x, y }
  document.addEventListener('click', closeCtxMenu)
  document.addEventListener('keydown', onCtxKeydown)
  window.addEventListener('scroll', closeCtxMenu, true)
}

function closeCtxMenu() {
  ctxMenu.value = null
  document.removeEventListener('click', closeCtxMenu)
  document.removeEventListener('keydown', onCtxKeydown)
  window.removeEventListener('scroll', closeCtxMenu, true)
}

function onCtxKeydown(e) {
  if (e.key === 'Escape') closeCtxMenu()
}

function onEntryContextMenu(e, node) {
  openCtxMenu(e, node)
}

function onFilesContextMenu(e) {
  openCtxMenu(e, null)
}

// 目录变更后同步已打开的文件标签
function updateTabsAfterPathChange(oldPath, newPath) {
  for (const tab of openTabs.value) {
    if (tab.type !== 'file') continue
    let next = null
    if (tab.path === oldPath) next = newPath
    else if (tab.path.startsWith(oldPath + '/')) next = newPath + tab.path.slice(oldPath.length)
    if (!next) continue
    const wasActive = activeTabId.value === tab.id
    tab.path = next
    tab.name = next.split('/').pop() || next
    tab.id = fileTabId(next)
    if (wasActive) activeTabId.value = tab.id
  }
}

// 关闭被删除路径下的文件标签
function closeTabsUnder(path) {
  closeSplitPanesOf(path)
  const closing = openTabs.value.filter(
    (t) => t.type === 'file' && (t.path === path || t.path.startsWith(path + '/')),
  )
  if (!closing.length) return
  const activeClosed = closing.some((t) => t.id === activeTabId.value)
  openTabs.value = openTabs.value.filter((t) => !closing.includes(t))
  if (!activeClosed) return
  const next = openTabs.value[openTabs.value.length - 1]
  if (next) activateTab(next.id)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

async function expandDirPath(dir) {
  if (!dir) return
  const node = findTreeNode(fileExplorer.tree, dir)
  if (node && node.dir && !node.expanded) await toggleDir(node)
}

async function createCtxEntry(dir, isDir) {
  const label = isDir ? '文件夹' : '文件'
  let value
  try {
    ;({ value } = await ElMessageBox.prompt(`请输入${label}名`, `新建${label}`, {
      confirmButtonText: '创建',
      cancelButtonText: '取消',
      inputValidator: (v) => {
        const t = (v || '').trim()
        if (!t) return `请输入${label}名`
        if (t.includes('/') || t.includes('\\')) return '名称不能包含路径分隔符'
        return true
      },
    }))
  } catch (e) {
    return
  }
  const name = value.trim()
  const path = dir ? dir + '/' + name : name
  try {
    if (isDir) await apiPost({ type: 'file_mkdir', data: { path } })
    else await apiPost({ type: 'file_create', data: { path, content: '' } })
    ElMessage.success(`${label}已创建`)
    await loadFileExplorer()
    await expandDirPath(isDir ? path : dir)
  } catch (e) {
    console.error(`创建${label}失败:`, e)
    ElMessage.error(`创建${label}失败: ` + (e.message || '未知错误'))
  }
}

async function renameCtxEntry(node) {
  let value
  try {
    ;({ value } = await ElMessageBox.prompt('请输入新的名称', '重命名', {
      confirmButtonText: '确定',
      cancelButtonText: '取消',
      inputValue: node.name,
      inputValidator: (v) => {
        const t = (v || '').trim()
        if (!t) return '名称不能为空'
        if (t === '.' || t === '..' || t.includes('/') || t.includes('\\')) return '名称不能包含路径分隔符'
        return true
      },
    }))
  } catch (e) {
    return
  }
  const newName = value.trim()
  if (!newName || newName === node.name) return
  const parent = node.path.includes('/') ? node.path.slice(0, node.path.lastIndexOf('/')) : ''
  const newPath = parent ? parent + '/' + newName : newName
  try {
    await apiPost({ type: 'file_rename', data: { path: node.path, newName } })
    ElMessage.success('重命名成功')
    updateTabsAfterPathChange(node.path, newPath)
    await loadFileExplorer()
    await expandDirPath(parent)
  } catch (e) {
    console.error('重命名失败:', e)
    ElMessage.error('重命名失败: ' + (e.message || '未知错误'))
  }
}

async function deleteCtxEntry(node) {
  const label = node.dir ? '文件夹' : '文件'
  const tip = node.dir ? '其内部所有内容都会被删除，' : ''
  try {
    await ElMessageBox.confirm(`确定删除${label}「${node.name}」吗？${tip}此操作不可恢复`, `删除${label}`, {
      confirmButtonText: '删除',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  try {
    await apiPost({ type: 'file_delete', data: { path: node.path } })
    ElMessage.success('已删除')
    closeTabsUnder(node.path)
    await loadFileExplorer()
  } catch (e) {
    console.error(`删除${label}失败:`, e)
    ElMessage.error(`删除${label}失败: ` + (e.message || '未知错误'))
  }
}

async function runCtxCommand(cmd) {
  const menu = ctxMenu.value
  closeCtxMenu()
  if (!menu) return
  const node = menu.node
  const dir = node && node.dir ? node.path : ''
  if (cmd === 'open') {
    if (node && !node.dir) openFile(node.path)
  } else if (cmd === 'refresh') {
    loadFileExplorer()
  } else if (cmd === 'new-file') {
    await createCtxEntry(dir, false)
  } else if (cmd === 'new-dir') {
    await createCtxEntry(dir, true)
  } else if (cmd === 'upload') {
    ctxUploadDir = dir
    ctxFileInput.value?.click()
  } else if (cmd === 'rename') {
    if (node) await renameCtxEntry(node)
  } else if (cmd === 'delete') {
    if (node) await deleteCtxEntry(node)
  }
}

async function onCtxFileInputChange(e) {
  const files = e.target.files
  const dir = ctxUploadDir
  ctxUploadDir = ''
  e.target.value = ''
  if (files && files.length) await uploadDroppedFiles(files, dir)
}

// 活动栏固定前两项为资源管理器、运行和调试，后面是插件登记的页面 / 分组
const FILES_ENTRY = { type: 'files', key: 'files', id: 'files', title: '资源管理器', icon: 'Files' }
const RUN_ENTRY = { type: 'run', key: 'run', id: 'run', title: '运行和调试', icon: 'VideoPlay' }

// 左侧「运行和调试」：对当前文件标签发起运行
const runRequest = ref(null)
let runSeq = 0
provide('runRequest', runRequest)

function runActiveFile() {
  if (!canRunActiveFile.value) return
  runRequest.value = { path: activeFilePath.value, seq: ++runSeq, done: false }
}

// 桌面活动栏不再单列 AI协作（SOLO 模式下在编辑区左侧常驻）
const activityEntries = computed(() => [FILES_ENTRY, RUN_ENTRY, ...navEntries.value])

// 已打开的标签：功能页与文件共用一条顶部标签栏（顺序即打开顺序）
// { id, type: 'page' | 'file', path?, name?, dirty? }
const openTabs = ref([])
const activeTabId = ref('')

function tabById(id) {
  return openTabs.value.find((t) => t.id === id) || null
}

const fileTabs = computed(() => openTabs.value.filter((t) => t.type === 'file'))

const activeTabIsFile = computed(() => tabById(activeTabId.value)?.type === 'file')

function fileTabId(path) {
  return 'file:' + path
}

// 打开文件标签：已打开则激活，否则新建
function openFile(path) {
  const id = fileTabId(path)
  if (!tabById(id)) {
    openTabs.value.push({
      id,
      type: 'file',
      path,
      name: path.split('/').pop() || path,
      dirty: false,
    })
  }
  activateTab(id)
}

// 激活标签：页面标签切换视图，文件标签由文件编辑器渲染
function activateTab(id) {
  const tab = tabById(id)
  if (!tab) return
  activeTabId.value = id
  if (tab.type === 'page') applyPage(tab.id)
  else {
    activePage.value = id
    clearPageFromUrl()
  }
}

const pageMeta = computed(() => {
  const m = {}
  for (const it of pluginMenus.value.items || []) m[it.id] = it
  return m
})

const FALLBACK_TITLES = { 'dic-debug': '词库调试' }

function tabTitle(id) {
  const tab = tabById(id)
  if (tab && tab.type === 'file') return tab.name
  return pageMeta.value[id]?.title || pageTitleMap.value[id] || FALLBACK_TITLES[id] || id
}

function pageIcon(id) {
  return iconOf(pageMeta.value[id]?.icon)
}

function tabIcon(id) {
  const tab = tabById(id)
  if (tab && tab.type === 'file') return Document
  return pageIcon(id)
}

// 向右拆分：右侧可无限添加的编辑窗格（每个窗格独立打开一个文件）
let splitSeq = 0
const savedSplitPanes = Array.isArray(savedWorkspace.splitPanes)
  ? savedWorkspace.splitPanes.filter((p) => p && typeof p.path === 'string' && p.path)
  : []
const splitPanes = ref(
  savedSplitPanes.map((p) => ({
    id: 'split:' + ++splitSeq,
    path: p.path,
    dirty: false,
    size: Number(p.size) > 0 ? Number(p.size) : 1,
  })),
)
// 主编辑组的宽度权重（拆分时可拖动调整，所有组按权重分配宽度）
const mainSize = ref(Number(savedWorkspace.mainSize) > 0 ? Number(savedWorkspace.mainSize) : 1)

const activeFilePath = computed(() => tabById(activeTabId.value)?.path || '')
const canRunActiveFile = computed(() => /\.(n|wn)$/i.test(activeFilePath.value))

// 向右拆分当前文件：每点一次在最右侧新增一个窗格
function splitRight() {
  if (!activeFilePath.value) return
  splitPanes.value.push({
    id: 'split:' + ++splitSeq,
    path: activeFilePath.value,
    dirty: false,
    size: 1,
  })
}

// 从某个拆分窗格再向右拆分：沿用该窗格的文件
function splitPaneRight(pane) {
  if (!pane || !pane.path) return
  splitPanes.value.push({
    id: 'split:' + ++splitSeq,
    path: pane.path,
    dirty: false,
    size: 1,
  })
}

// ===== 标签拖拽：把文件标签在编辑组之间移动 =====
// 只写自定义类型：写入 text/plain 会被 Monaco 的默认拖放当成文本插入正在编辑的文件
const EDITOR_TAB_DRAG_TYPE = 'application/x-nebula-editor-tab'
// 拖拽来源：{ kind: 'tab' | 'pane', path, dirty, tabId?, paneId? }
const tabDrag = ref(null)
// 当前悬停的编辑组索引（0 = 主编辑组，1.. = 拆分窗格），用于高亮
const dropGroupKey = ref('')

function onTabDragStart(e, tab) {
  if (tab.type !== 'file') return
  tabDrag.value = { kind: 'tab', tabId: tab.id, path: tab.path, dirty: !!tab.dirty }
  e.dataTransfer.effectAllowed = 'move'
  try { e.dataTransfer.setData(EDITOR_TAB_DRAG_TYPE, tab.path) } catch (err) {}
}

function onSplitTabDragStart(e, pane) {
  tabDrag.value = { kind: 'pane', paneId: pane.id, path: pane.path, dirty: !!pane.dirty }
  e.dataTransfer.effectAllowed = 'move'
  try { e.dataTransfer.setData(EDITOR_TAB_DRAG_TYPE, pane.path) } catch (err) {}
}

function onTabDragEnd() {
  tabDrag.value = null
  dropGroupKey.value = ''
}

function onGroupDragOver(e, index) {
  const drag = tabDrag.value
  if (!drag) return
  // 来源组自身不需要响应
  const isSource = index === 0
    ? drag.kind === 'tab'
    : drag.kind === 'pane' && drag.paneId === splitPanes.value[index - 1]?.id
  if (isSource) return
  e.preventDefault()
  e.dataTransfer.dropEffect = 'move'
  dropGroupKey.value = String(index)
}

function onGroupDragLeave(e, index) {
  if (e.currentTarget.contains(e.relatedTarget)) return
  if (dropGroupKey.value === String(index)) dropGroupKey.value = ''
}

async function onGroupDrop(e, index) {
  e.preventDefault()
  const drag = tabDrag.value
  tabDrag.value = null
  dropGroupKey.value = ''
  if (!drag) return
  const target = index === 0 ? null : splitPanes.value[index - 1]
  if (index > 0 && !target) return
  const isSource = index === 0
    ? drag.kind === 'tab'
    : drag.kind === 'pane' && drag.paneId === target.id
  if (isSource) return
  if (drag.dirty) {
    ElMessage.warning('该文件有未保存的修改，请先保存后再拖拽移动')
    return
  }
  if (target?.dirty) {
    ElMessage.warning('目标编辑器有未保存的修改，请先保存后再拖拽移动')
    return
  }

  if (index === 0) {
    // 拆分窗格 → 主编辑组：移除窗格，文件回到顶部标签栏
    splitPanes.value = splitPanes.value.filter((p) => p.id !== drag.paneId)
    openFile(drag.path)
    return
  }

  if (drag.kind === 'tab') {
    // 主标签 → 拆分窗格：从标签栏移出，窗格改为该文件
    if (target.path === drag.path) return
    detachFileTab(drag.tabId)
    target.path = drag.path
    return
  }

  // 拆分窗格 → 拆分窗格：两个单文件窗格互换文件
  const source = splitPanes.value.find((p) => p.id === drag.paneId)
  if (!source) return
  source.path = target.path
  target.path = drag.path
}

// 把文件标签从顶部标签栏移出（拖入拆分窗格），不做关闭确认
function detachFileTab(tabId) {
  const idx = openTabs.value.findIndex((t) => t.id === tabId)
  if (idx < 0) return
  const [tab] = openTabs.value.splice(idx, 1)
  if (activeTabId.value !== tab.id) return
  const next = openTabs.value[idx] || openTabs.value[idx - 1]
  if (next) activateTab(next.id)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

// 拖动分隔条调整相邻两组宽度：只改这两组的权重，其他组不受影响
let resizeState = null

function groupSize(index) {
  return index === 0 ? mainSize.value : splitPanes.value[index - 1].size
}

function setGroupSize(index, size) {
  if (index === 0) mainSize.value = size
  else splitPanes.value[index - 1].size = size
}

function startResize(e, index) {
  if (e.button !== 0) return
  const container = e.currentTarget.parentElement
  const groups = container ? [...container.querySelectorAll(':scope > .vsc-editor-group')] : []
  const left = groups[index]
  const right = groups[index + 1]
  if (!left || !right) return
  resizeState = {
    index,
    startX: e.clientX,
    leftWidth: left.getBoundingClientRect().width,
    rightWidth: right.getBoundingClientRect().width,
    leftSize: groupSize(index),
    rightSize: groupSize(index + 1),
  }
  document.body.style.userSelect = 'none'
  document.addEventListener('mousemove', onResizeMove)
  document.addEventListener('mouseup', stopResize)
  e.preventDefault()
}

function onResizeMove(e) {
  const s = resizeState
  if (!s) return
  const total = s.leftWidth + s.rightWidth
  const min = 220
  const left = Math.min(total - min, Math.max(min, s.leftWidth + (e.clientX - s.startX)))
  const ratio = (s.leftSize + s.rightSize) / total
  setGroupSize(s.index, left * ratio)
  setGroupSize(s.index + 1, (total - left) * ratio)
}

function stopResize() {
  resizeState = null
  document.body.style.userSelect = ''
  document.removeEventListener('mousemove', onResizeMove)
  document.removeEventListener('mouseup', stopResize)
}

async function closeSplitPane(id) {
  const idx = splitPanes.value.findIndex((p) => p.id === id)
  if (idx < 0) return
  const pane = splitPanes.value[idx]
  if (pane.dirty) {
    try {
      await ElMessageBox.confirm(
        `「${pane.path.split('/').pop()}」有未保存的修改，仍然关闭吗？`,
        '关闭拆分',
        { confirmButtonText: '关闭', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return
    }
  }
  splitPanes.value.splice(idx, 1)
}

// 关闭引用被删除路径的拆分窗格（与关闭标签无关，拆分编辑器各自独立）
function closeSplitPanesOf(path) {
  splitPanes.value = splitPanes.value.filter(
    (p) => !(p.path === path || p.path.startsWith(path + '/')),
  )
}

// 关闭标签：活动标签关闭后优先激活右侧，其次左侧，最后回到默认页
async function closeTab(id) {
  const idx = openTabs.value.findIndex((t) => t.id === id)
  if (idx < 0) return
  const tab = openTabs.value[idx]
  if (tab.type === 'file' && tab.dirty) {
    try {
      await ElMessageBox.confirm(
        `「${tab.name}」有未保存的修改，仍然关闭吗？`,
        '关闭标签页',
        { confirmButtonText: '关闭', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return
    }
  }
  openTabs.value.splice(idx, 1)
  if (activeTabId.value !== id) return
  const next = openTabs.value[idx] || openTabs.value[idx - 1]
  if (next) activateTab(next.id)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
}

function entryIcon(entry) {
  if (entry.type === 'files' || entry.type === 'run') return entry.icon
  return entry.type === 'group' ? entry.group.icon : entry.item.icon
}

function entryTitle(entry) {
  if (entry.type === 'files' || entry.type === 'run') return entry.title
  return entry.type === 'group' ? entry.group.title : entry.item.title
}

// 活动栏高亮：资源管理器 / 运行和调试 / 分组对应侧栏内容，单页对应当前标签
function isEntryActive(entry) {
  if (entry.type === 'files') return activeSection.value.type === 'files'
  if (entry.type === 'run') return activeSection.value.type === 'run'
  if (entry.type === 'group') {
    return activeSection.value.type === 'group' && activeSection.value.id === entry.group.id
  }
  return activeTabId.value === entry.item.id
}

// 活动栏：资源管理器 / 运行和调试 / 分组再次点击收起侧栏；单页直接打开标签
function onActivityClick(entry) {
  if (entry.type === 'item') {
    openPage(entry.item.id)
    return
  }
  const kind = entry.type
  const id = entry.type === 'group' ? entry.group.id : kind
  // 资源管理器 / 运行和调试的 activeSection 不记录 id，只按类型判断是否重复点击
  const same = activeSection.value.type === kind && (kind !== 'group' || activeSection.value.id === id)
  if (same) {
    sidebarCollapsed.value = !sidebarCollapsed.value
    return
  }
  activeSection.value = kind === 'group' ? { type: 'group', id } : { type: kind }
  sidebarCollapsed.value = false
  if (kind === 'files' && !fileExplorer.tree.length && !fileExplorer.loading) {
    loadFileExplorer()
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
  VideoPlay,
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
  // AI 协作改为 SOLO 模式的左侧常驻面板，不再作为菜单/标签页入口
  const items = (pluginMenus.value.items || []).filter((it) => it.id !== 'ai-chat')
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
const BasicBeerFrp = defineAsyncComponent(() => import('@/views/basic/BeerFrp.vue'))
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
	'beer-frp': BasicBeerFrp,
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

// 切到文件标签时清掉 URL 里的 page 参数，刷新后能回到该文件
function clearPageFromUrl() {
  const url = new URL(location.href)
  if (!url.searchParams.has('page')) return
  url.searchParams.delete('page')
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
  // 手机端不提供 AI 协作入口
  if (page === 'ai-chat' && isMobile.value) {
    return
  }
  if (!viewMap[page] && !findCustomPage(page)) {
    return
  }
  // 文件编辑页只给手机端浏览文件用；桌面端文件都走顶部文件标签
  if (page === 'file-manager' && !isMobile.value) {
    return
  }
  if (!tabById(page)) {
    openTabs.value.push({ id: page, type: 'page' })
  }
  activateTab(page)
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

// ===== 工作区状态：跟随标签 / 拆分 / 模式变化写入 localStorage =====
function saveWorkspaceState() {
  try {
    const activeTab = tabById(activeTabId.value)
    if (fileExplorer.tree.length) lastExpandedDirs = [...collectExpanded(fileExplorer.tree)]
    localStorage.setItem(
      WORKSPACE_STORAGE_KEY,
      JSON.stringify({
        workspaceMode: workspaceMode.value,
        fileTabs: openTabs.value.filter((t) => t.type === 'file').map((t) => t.path),
        activeFile: activeTab && activeTab.type === 'file' ? activeTab.path : '',
        splitPanes: splitPanes.value.map((p) => ({ path: p.path, size: p.size })),
        mainSize: mainSize.value,
        sidebarWidth: sidebarWidth.value,
        expandedDirs: lastExpandedDirs,
      }),
    )
  } catch (e) {
    // 忽略隐私模式 / 配额不足导致的写入失败
  }
}

watch(workspaceMode, saveWorkspaceState)
watch([openTabs, activeTabId, splitPanes, mainSize, sidebarWidth], saveWorkspaceState, { deep: true })

let offMenuPush = null
onMounted(async () => {
  offMenuPush = onPush((msg) => {
    if (msg.type === 'menu_update') loadPluginMenus()
  })
  await loadPluginMenus()
  // 恢复上次打开的文件标签
  const restoredFileIds = []
  const savedFileTabs = Array.isArray(savedWorkspace.fileTabs) ? savedWorkspace.fileTabs : []
  for (const path of savedFileTabs) {
    if (typeof path !== 'string' || !path) continue
    const id = fileTabId(path)
    if (!tabById(id)) {
      openTabs.value.push({
        id,
        type: 'file',
        path,
        name: path.split('/').pop() || path,
        dirty: false,
      })
    }
    restoredFileIds.push(id)
  }
  const savedActiveId = savedWorkspace.activeFile ? fileTabId(savedWorkspace.activeFile) : ''
  let page = getPageFromUrl()
  // 桌面端不再有「文件编辑」页，URL 残留时回到默认页
  if (!isMobile.value && page === 'file-manager') page = ''
  // 手机端不提供 AI 协作：URL 残留 ai-chat 时回到文件管理
  if (isMobile.value && page === 'ai-chat') page = ''
  // AI 协作改为左侧常驻面板：URL 残留 ai-chat 时进入 SOLO 并回到默认页
  if (!isMobile.value && page === 'ai-chat') {
    workspaceMode.value = 'solo'
    page = ''
  }
  if (page) openPage(page)
  else if (restoredFileIds.includes(savedActiveId)) activateTab(savedActiveId)
  else openPage(isMobile.value ? 'file-manager' : DEFAULT_PAGE)
  // 桌面默认展开「资源管理器」
  if (!isMobile.value) {
    activeSection.value = { type: 'files' }
    sidebarCollapsed.value = false
    loadFileExplorer()
  }
})

onUnmounted(() => {
  if (offMenuPush) offMenuPush()
  closeCtxMenu()
  stopResize()
  stopAiDockResize()
  stopSidebarResize()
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
  --vsc-activity-bg: #f3f3f3;
  --vsc-activity-fg: #616161;
  --vsc-activity-active: #333333;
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
}

/* 侧栏右边缘拖动条：1px 分割线 + 两侧扩展的拖动热区 */
.vsc-sidebar-resizer {
  flex: 0 0 1px;
  min-width: 1px;
  cursor: col-resize;
  background: var(--vsc-border);
  position: relative;
  z-index: 1;
}

.vsc-sidebar-resizer::before {
  content: '';
  position: absolute;
  top: 0;
  bottom: 0;
  left: -3px;
  right: -3px;
}

.vsc-sidebar-resizer:hover {
  background: var(--el-color-primary, #007acc);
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

/* ===== 侧栏资源管理器 ===== */
.vsc-files {
  position: relative;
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

.vsc-mode-switch {
  flex-shrink: 0;
  margin-right: auto;
  --el-switch-on-color: #409eff;
  --el-switch-off-color: #6b7280;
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
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* ===== 拖拽上传 ===== */
.vsc-files-upload {
  flex-shrink: 0;
  padding: 0 10px 6px;
}

.vsc-files-upload-name {
  display: block;
  margin-bottom: 4px;
  font-size: 12px;
  opacity: 0.75;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.vsc-file-item.is-drop-target {
  background: rgba(64, 158, 255, 0.18);
  outline: 1px dashed #409eff;
  outline-offset: -1px;
}

.vsc-drop-mask {
  position: absolute;
  inset: 0;
  z-index: 5;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  border: 2px dashed #409eff;
  border-radius: 4px;
  background: rgba(0, 0, 0, 0.18);
  color: #409eff;
  font-size: 13px;
  pointer-events: none;
}

/* ===== 运行和调试 ===== */
.vsc-run {
  flex: 1;
  min-height: 0;
  padding: 10px;
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.vsc-run-head {
  font-size: 12px;
  opacity: 0.7;
}

.vsc-run-file {
  font-size: 13px;
  word-break: break-all;
}

.vsc-run-btn {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 30px;
  border: none;
  border-radius: 6px;
  background: var(--el-color-primary);
  color: #fff;
  font-size: 13px;
  cursor: pointer;
}

.vsc-run-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.vsc-run-hint {
  font-size: 12px;
  opacity: 0.6;
}

/* ===== 资源管理器右键菜单 ===== */
.vsc-file-input-hidden {
  display: none;
}

.vsc-ctx-menu {
  position: fixed;
  z-index: 4000;
  min-width: 150px;
  padding: 4px;
  background: var(--el-bg-color-overlay);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  box-shadow: var(--el-box-shadow-light);
}

.vsc-ctx-item {
  padding: 7px 12px;
  font-size: 13px;
  color: var(--el-text-color-primary);
  border-radius: 6px;
  cursor: pointer;
  white-space: nowrap;
}

.vsc-ctx-item:hover {
  background: var(--el-fill-color-light);
}

.vsc-ctx-danger {
  color: var(--el-color-danger);
}

.vsc-ctx-sep {
  height: 1px;
  margin: 4px 6px;
  background: var(--el-border-color-lighter);
}

.vsc-file-caret {
  flex-shrink: 0;
  opacity: 0.6;
  transition: transform 0.15s ease;
}

.vsc-file-caret.expanded {
  transform: rotate(90deg);
}

.vsc-file-loading {
  flex-shrink: 0;
  opacity: 0.7;
  animation: vsc-file-spin 0.9s linear infinite;
}

@keyframes vsc-file-spin {
  to {
    transform: rotate(360deg);
  }
}

/* ===== 编辑区 ===== */
.vsc-editor {
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: row;
  background: var(--vsc-editor-bg);
  overflow: hidden;
}

/* SOLO 模式：编辑区左侧常驻 AI 面板 */
.vsc-ai-dock {
  flex: 0 0 auto;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border-right: 1px solid var(--vsc-border);
}

.vsc-ai-dock > * {
  flex: 1;
  min-height: 0;
}

.vsc-ai-resizer {
  flex: 0 0 5px;
  cursor: col-resize;
  background: transparent;
}

.vsc-ai-resizer:hover {
  background: var(--vsc-hover);
}

.vsc-tabs {
  flex-shrink: 0;
  height: 35px;
  display: flex;
  align-items: stretch;
  background: var(--vsc-tab-bg);
  border-bottom: 1px solid var(--vsc-border);
  user-select: none;
}

.vsc-tabs-scroll {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: stretch;
  overflow-x: auto;
  overflow-y: hidden;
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

.vsc-tab-dot {
  flex-shrink: 0;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: #007acc;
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

.vsc-tabs-actions {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  padding: 0 6px;
  border-left: 1px solid var(--vsc-border);
}

.vsc-split-icon-svg {
  width: 15px;
  height: 15px;
  display: block;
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

/* 编辑组：每个组有自己的顶部标签栏和编辑区，拆分时左右并排 */
.vsc-editor-groups {
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
}

.vsc-editor-groups.is-split {
  overflow-x: auto;
  overflow-y: hidden;
}

.vsc-editor-group {
  flex: 1 1 0;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--vsc-editor-bg);
}

.vsc-editor-groups.is-split .vsc-editor-group {
  min-width: 220px;
}

/* 拖拽标签悬停到可放置的编辑组时高亮 */
.vsc-editor-group.is-drop-target {
  box-shadow: inset 0 0 0 2px var(--el-color-primary, #007acc);
}

/* 编辑组之间的分隔条：只占 1px 边框，拖动热区用伪元素向外扩，避免出现 5px 空隙 */
.vsc-group-resizer {
  flex: 0 0 1px;
  min-width: 1px;
  cursor: col-resize;
  background: var(--vsc-border);
  position: relative;
  z-index: 1;
}

.vsc-group-resizer::before {
  content: '';
  position: absolute;
  top: 0;
  bottom: 0;
  left: -3px;
  right: -3px;
}

.vsc-group-resizer:hover {
  background: var(--el-color-primary, #007acc);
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
