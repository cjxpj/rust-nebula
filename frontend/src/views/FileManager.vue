<script setup>
import { ref, reactive, computed, onMounted, onBeforeUnmount, watch, nextTick, defineAsyncComponent, inject } from 'vue'
import { Search, Folder, Document, Plus, MoreFilled, Lock, Refresh, Close, Menu, VideoPlay, Loading, Files } from '@element-plus/icons-vue'
import { apiPost, onPush } from '@/api.js'
import { uploadFileTo } from '@/fileUpload.js'
import { useMobile } from '@/composables/useMobile.js'
import { isDbFile, isDbSidecar, isDbOpenable, dbMainPath } from '@/utils/dbFile.js'
import { copyTextToClipboard } from '@/utils/clipboard.js'
import { monaco } from '@/monacoNebula.js'
import { peekModelText, peekModel } from '@/editorModels.js'
import { readFileDraft, saveFileDraft, clearFileDraft } from '@/fileDrafts.js'
import { panelPrefs, loadPanelPrefs } from '@/panelPrefs.js'
import RunOutputPanel from '@/components/RunOutputPanel.vue'
import {
  ideDebug,
  breakpointsOf,
  hasBreakpoints,
  toggleBreakpoint,
  openPanelForRun,
  closePanel,
  runPlain,
  startDebug,
  resume,
} from '@/ideDebug.js'

const { isMobile } = useMobile()
const openMobileNav = inject('openMobileNav', null)
const fileExplorer = inject('fileExplorer', null)
const refreshFileExplorer = inject('refreshFileExplorer', null)
const runRequest = inject('runRequest', null)

// 传入 filePath 时作为单文件编辑器使用（HomeView 顶部标签栏管理每个文件标签）
// active 表示这个文件标签当前是否可见：HomeView 用 v-show 常驻隐藏标签，
// 隐藏时挂起推送重载，切到别的页面后不会再去读磁盘文件。
const props = defineProps({
  filePath: { type: String, default: '' },
  active: { type: Boolean, default: true },
  focusLine: { type: Number, default: 0 },
  focusToken: { type: Number, default: 0 },
})
const emit = defineEmits(['dirty-change'])
const singleMode = computed(() => !!props.filePath)

// 当前操作目录：电脑端跟随面板左侧文件列表，手机端用页内列表
function targetDir() {
  if (!isMobile.value && fileExplorer) return fileExplorer.path || ''
  return cur().dir
}

// 打开全局导航（由 HomeView 提供）
function openAppNav() {
  if (openMobileNav) openMobileNav()
}

const MonacoEditor = defineAsyncComponent(() => import('@/components/MonacoEditor.vue'))
const DbBrowser = defineAsyncComponent(() => import('@/components/DbBrowser.vue'))

const DIR_STORAGE_KEYS = ['nebula_fm_pane0_dir', 'nebula_fm_pane1_dir']
const PAGE_SIZE = 50
// 编辑区懒加载：大文件按块读取，默认只加载第一块并只读预览，避免整文件读入造成卡顿或内存暴涨
const EDIT_CHUNK_BYTES = 512 * 1024
const LOAD_ALL_CONFIRM_BYTES = 8 * 1024 * 1024
const AUTO_LOAD_REMAIN_PX = 160

function makePane(index) {
  return {
    dir: localStorage.getItem(DIR_STORAGE_KEYS[index]) || '',
    entries: [],
    loading: false,
    visibleCount: PAGE_SIZE,
    selected: [],
    selectMode: false,
    pullDistance: 0,
    pullState: '',
    pullStartX: null,
    pullStartY: null,
    pulling: false,
    pullScrollContainer: null,
    navDir: '',
    navAnim: '',
    navKey: 0,
  }
}

const panes = reactive([makePane(0), makePane(1)])
const activePane = ref(0)

const rootName = ref('')

function setActivePane(index) {
  if (activePane.value !== index) activePane.value = index
}

// 活动栏对象
function cur() {
  return panes[activePane.value]
}

const breadcrumbs = computed(() => {
  const crumbs = [{ name: rootName.value || '文件管理', path: '' }]
  const parts = cur().dir.split('/').filter(Boolean)
  let acc = ''
  for (const p of parts) {
    acc = acc ? acc + '/' + p : p
    crumbs.push({ name: p, path: acc })
  }
  return crumbs
})

async function loadEntries(silent = false, index = activePane.value) {
  const p = panes[index]
  if (!silent) p.loading = true
  p.visibleCount = PAGE_SIZE
  p.selected = []
  p.selectMode = false
  try {
    const data = await apiPost({ type: 'file_list', data: { path: p.dir } })
    p.entries = data?.entries || []
    if (data?.root) rootName.value = data.root
    applyDicInfos(p.entries)
    if (p.navDir) {
      p.navAnim = p.navDir
      p.navDir = ''
      p.navKey++
    }
  } catch (e) {
    p.navDir = ''
    console.error('加载文件列表失败:', e)
    ElMessage.error('加载文件列表失败: ' + (e.message || '未知错误'))
  } finally {
    if (!silent) p.loading = false
  }
}

const dicInfoCache = new Map()

async function fetchDicInfos(list) {
  const need = list.filter(
    (e) => !e.dir && isPlainDicFile(e.path) && !dicInfoCache.has(`${e.path}@${e.mtime}`),
  )
  if (!need.length) return
  try {
    const data = await apiPost({ type: 'dic_info_list', data: { paths: need.map((e) => e.path) } })
    const infos = data?.infos || {}
    for (const e of need) dicInfoCache.set(`${e.path}@${e.mtime}`, infos[e.path] || null)
  } catch (e) {
    console.error('读取词库信息失败:', e)
  }
}

// 给列表项补词库信息：读取失败的不改，保持原有显示；.n 词库用封面 / 头像替换行首图标
async function applyDicInfos(entries) {
  const list = entries.filter((e) => !e.dir && isPlainDicFile(e.path))
  if (!list.length) return
  await fetchDicInfos(list)
  for (const e of list) {
    if (e.info) continue
    const info = dicInfoCache.get(`${e.path}@${e.mtime}`)
    if (!info) continue
    e.info = info
    loadEntryImages(e)
  }
}

// 读取图标用的封面图 / 头像（http(s)/data 直接用，其余按应用目录内路径读取）
async function loadEntryImages(e) {
  const [coverSrc, avatarSrc] = await Promise.all([
    resolveImageSrc(e.info.cover),
    resolveImageSrc(e.info.avatar),
  ])
  e.coverSrc = coverSrc
  e.avatarSrc = avatarSrc
}

// 单个词库信息（发布弹窗用）：读不到返回 null
async function getDicInfo(path, mtime) {
  const key = `${path}@${mtime}`
  if (!dicInfoCache.has(key)) await fetchDicInfos([{ path, mtime, dir: false }])
  return dicInfoCache.get(key) || null
}

const imageSrcCache = new Map()

async function resolveImageSrc(value) {
  const v = (value || '').trim()
  if (!v) return ''
  if (/^(https?:|data:|blob:)/i.test(v)) return v
  if (imageSrcCache.has(v)) return imageSrcCache.get(v)
  try {
    const data = await apiPost({ type: 'file_image', data: { path: v } })
    const src = `data:${data?.mime || 'application/octet-stream'};base64,${data?.data || ''}`
    imageSrcCache.set(v, src)
    return src
  } catch (e) {
    imageSrcCache.set(v, '')
    return ''
  }
}

// 文件操作后静默刷新列表（单文件编辑模式由顶部标签栏管理，无需刷新）
function refreshBoth() {
  if (singleMode.value) return
  loadEntries(true, 0)
  if (isMobile.value) loadEntries(true, 1)
  if (refreshFileExplorer) refreshFileExplorer()
}

function goTo(index, path) {
  const p = panes[index]
  if (path === p.dir) return
  p.navDir = path === '' || p.dir.startsWith(path + '/') ? 'back' : 'forward'
  p.dir = path
  localStorage.setItem(DIR_STORAGE_KEYS[index], path)
  loadEntries(false, index)
}

function enterDir(index, entry) {
  goTo(index, entry.path)
}

const loadMoreEls = [null, null]
const loadMoreObservers = [null, null]

const hasMore = computed(() => panes.map((p) => p.visibleCount < p.entries.length))

function loadMore(index) {
  panes[index].visibleCount += PAGE_SIZE
}

// 监听某栏“加载更多”元素进入视口时自动加载下一批
function setupLoadMoreObserver(index) {
  if (loadMoreObservers[index]) {
    loadMoreObservers[index].disconnect()
    loadMoreObservers[index] = null
  }
  const el = loadMoreEls[index]
  if (!el) return
  const root = el.closest('.file-panel')
  loadMoreObservers[index] = new IntersectionObserver((entries) => {
    if (entries[0].isIntersecting) loadMore(index)
  }, { root, rootMargin: '200px' })
  loadMoreObservers[index].observe(el)
}

const PULL_THRESHOLD = 60
const PULL_MAX = 100
const PULL_ACTIVATE = 8

// 找到离元素最近的纵向滚动容器（含元素自身）
function getScrollContainer(el) {
  let node = el
  while (node) {
    const style = window.getComputedStyle(node)
    if (/(auto|scroll)/.test(style.overflowY)) return node
    node = node.parentElement
  }
  return document.scrollingElement || document.documentElement
}

// 通用：开始下拉（返回是否真正进入可下拉状态）
function beginPull(index, startX, startY, scrollEl) {
  const p = panes[index]
  if (p.loading) return false
  p.pullScrollContainer = scrollEl
  if (scrollEl && scrollEl.scrollTop <= 0) {
    p.pullStartX = startX
    p.pullStartY = startY
    return true
  }
  p.pullStartX = null
  p.pullStartY = null
  return false
}

// 通用：拖动过程中更新下拉状态
function movePull(index, clientX, clientY, prevent) {
  const p = panes[index]
  if (p.pullStartY === null || p.pullStartX === null || p.loading || swiped) return
  const sc = p.pullScrollContainer
  const dy = clientY - p.pullStartY
  const dx = clientX - p.pullStartX
  if (dy > 0 && dy > Math.abs(dx) && sc && sc.scrollTop <= 0) {
    if (!p.pulling && dy < PULL_ACTIVATE) return
    p.pulling = true
    p.pullDistance = Math.min(dy * 0.5, PULL_MAX)
    p.pullState = p.pullDistance >= PULL_THRESHOLD ? 'ready' : ''
    if (prevent) prevent()
  } else {
    if (p.pulling) {
      p.pulling = false
      p.pullDistance = 0
      p.pullState = ''
    }
  }
}

// 通用：结束下拉，触发刷新或复位
function endPull(index) {
  const p = panes[index]
  if (p.pulling && p.pullDistance >= PULL_THRESHOLD) {
    p.pullState = 'loading'
    p.pullDistance = 50
    loadEntries(true, index).finally(() => {
      p.pullState = ''
      p.pullDistance = 0
    })
  } else {
    p.pullDistance = 0
    p.pullState = ''
  }
  p.pullStartX = null
  p.pullStartY = null
  p.pulling = false
  p.pullScrollContainer = null
}

// —— 触摸入口（移动端）——
function onPanelTouchStart(e, index) {
  setActivePane(index)
  beginPull(index, e.touches[0].clientX, e.touches[0].clientY, getScrollContainer(e.currentTarget))
}

function onPanelTouchMove(e, index) {
  movePull(index, e.touches[0].clientX, e.touches[0].clientY, () => e.preventDefault())
}

function onPanelTouchEnd(index) {
  endPull(index)
}

let mousePullPane = -1

function onPanelMouseDown(e, index) {
  if (e.button !== 0) return
  setActivePane(index)
  if (beginPull(index, e.clientX, e.clientY, getScrollContainer(e.currentTarget))) {
    mousePullPane = index
    document.addEventListener('mousemove', onPanelMouseMove)
    document.addEventListener('mouseup', onPanelMouseUp)
  }
}

function onPanelMouseMove(e) {
  if (mousePullPane < 0) return
  movePull(mousePullPane, e.clientX, e.clientY, () => e.preventDefault())
}

function onPanelMouseUp() {
  const index = mousePullPane
  document.removeEventListener('mousemove', onPanelMouseMove)
  document.removeEventListener('mouseup', onPanelMouseUp)
  mousePullPane = -1
  if (index >= 0) endPull(index)
}

const searchVisible = ref(false)
const searchKeyword = ref('')
const searchDeep = ref(false)
const searchRegex = ref(false)
const searchResults = ref([])
const searchLoading = ref(false)
const searchExecuted = ref(false)

function openSearch() {
  searchKeyword.value = ''
  searchDeep.value = false
  searchRegex.value = false
  searchResults.value = []
  searchExecuted.value = false
  searchVisible.value = true
}

async function runSearch() {
  searchLoading.value = true
  searchExecuted.value = true
  try {
    const data = await apiPost({
      type: 'file_search',
      data: { path: targetDir(), keyword: searchKeyword.value, deep: searchDeep.value, regex: searchRegex.value },
    })
    searchResults.value = data?.entries || []
  } catch (e) {
    console.error('搜索失败:', e)
    ElMessage.error('搜索失败: ' + (e.message || '未知错误'))
  } finally {
    searchLoading.value = false
  }
}

// 点击搜索结果：文件夹跳转到活动栏，词库文件进入编辑区，图片文件预览，db 文件打开数据库浏览器，其他文件打开编辑
async function onSearchResultClick(entry) {
  if (!(await ensureEntryUnlocked(entry))) return
  searchVisible.value = false
  if (entry.dir) {
    goTo(activePane.value, entry.path)
    return
  }
  if (isDicFile(entry.path)) {
    openEditorFile(entry.path)
    return
  }
  if (isImageFile(entry.path)) {
    viewImage(entry.path)
    return
  }
  if (isDbFile(entry.path)) {
    openDbBrowser(entry.path)
    return
  }
  if (isDbSidecar(entry.path)) {
    openDbBrowser(dbMainPath(entry.path))
    ElMessage.info('-wal / -shm 是 SQLite 的运行时日志，已打开主库，数据都在里面')
    return
  }
  if (isMobile.value) openEditDialog(entry.path)
  else openDesktopTab(entry.path)
}

// 词库文件：.n（普通词库）与 .wn（网页词库）都在编辑区打开
function isDicFile(path) {
  return /\.(n|wn)$/i.test(path)
}

// 词库文件优先恢复本地未保存草稿，草稿与磁盘一致时顺手清掉
function applyFileDraft(path, diskContent) {
  if (!isDicFile(path)) return diskContent
  const draft = readFileDraft(path)
  if (draft == null) return diskContent
  if (draft === diskContent) {
    clearFileDraft(path)
    return diskContent
  }
  return draft
}

// 在编辑区打开文件（桌面标签页 / 手机全屏编辑）
function openEditorFile(path) {
  if (isMobile.value) openEditDialog(path)
  else openDesktopTab(path)
}

// 仅普通词库（.n）：加密词库与发布到商城只针对 .n，网页词库（.wn）不参与
function isPlainDicFile(path) {
  return path.toLowerCase().endsWith('.n')
}

function isImageFile(path) {
  return /\.(png|jpe?g|gif|webp|bmp|svg|ico|avif)$/i.test(path)
}

// isDbFile / isDbSidecar / dbMainPath 来自 @/utils/dbFile.js：资源管理器和
// 文件管理必须共用同一套判定，否则总有一个入口把库文件当文本打开。

// 文件图标配色：目录橙、词库蓝、数据库绿、数据库附属文件淡灰、其他灰
function fileIconColor(entry) {
  if (entry.dir) return '#e6a23c'
  if (isDicFile(entry.path)) return '#409eff'
  if (isDbFile(entry.path)) return '#67c23a'
  if (isDbSidecar(entry.path)) return '#c0c4cc'
  return '#909399'
}

const unlockedPaths = new Set()

// 弹出锁密码输入框；取消返回 null
async function promptLockPassword(title, message, confirmText = '解锁') {
  try {
    const { value } = await ElMessageBox.prompt(message, title, {
      inputType: 'password',
      confirmButtonText: confirmText,
      cancelButtonText: '取消',
      inputValidator: (v) => ((v || '').trim() ? true : '请输入密码'),
      closeOnClickModal: false,
    })
    return value.trim()
  } catch (e) {
    return null
  }
}

// 校验并解锁当前文件（成功返回 true）
async function unlockFile(path) {
  const pwd = await promptLockPassword('文件已锁定', '请输入锁密码（未单独设置锁密码时请输入面板登录密码）')
  if (pwd === null) return false
  try {
    await apiPost({ type: 'file_unlock', data: { path, password: pwd } }, { noRetry: true })
    unlockedPaths.add(path)
    return true
  } catch (e) {
    ElMessage.error(
      e && e.message === 'lock_password_invalid' ? '锁密码错误' : '解锁失败: ' + (e.message || '未知错误'),
    )
    return false
  }
}

// 打开前确保已解锁；未配置锁的条目直接放行
async function ensureEntryUnlocked(entry) {
  if (!entry || !entry.locked || unlockedPaths.has(entry.path)) return true
  return unlockFile(entry.path)
}

// 设置新锁密码：留空表示跟随全局锁密码（未设置时使用面板登录密码）
async function promptNewLockPassword(title) {
  try {
    const { value } = await ElMessageBox.prompt(
      '留空则使用全局锁密码（未设置时使用面板登录密码）',
      title,
      {
        inputType: 'password',
        inputPlaceholder: '锁密码（可留空）',
        confirmButtonText: '确定',
        cancelButtonText: '取消',
        closeOnClickModal: false,
      },
    )
    return (value || '').trim()
  } catch (e) {
    return null
  }
}

// 右键「上锁」
async function lockEntry(entry) {
  const pwd = await promptNewLockPassword('上锁')
  if (pwd === null) return
  try {
    await apiPost({ type: 'file_lock_set', data: { path: entry.path, password: pwd } }, { noRetry: true })
    entry.locked = true
    ElMessage.success('已上锁')
    refreshBoth()
  } catch (e) {
    ElMessage.error('上锁失败: ' + (e.message || '未知错误'))
  }
}

// 右键「修改锁密码」：先解锁再改密
async function changeLockPassword(entry) {
  if (!(await ensureEntryUnlocked(entry))) return
  const pwd = await promptNewLockPassword('修改锁密码')
  if (pwd === null) return
  try {
    await apiPost({ type: 'file_lock_set', data: { path: entry.path, password: pwd } }, { noRetry: true })
    entry.locked = true
    ElMessage.success('锁密码已更新')
  } catch (e) {
    ElMessage.error('修改锁密码失败: ' + (e.message || '未知错误'))
  }
}

// 右键「取消锁定」：先解锁再移除锁定项
async function removeLock(entry) {
  if (!(await ensureEntryUnlocked(entry))) return
  try {
    await ElMessageBox.confirm(`确定取消「${entry.name}」的锁定吗？`, '取消锁定', {
      confirmButtonText: '取消锁定',
      cancelButtonText: '保留',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  try {
    await apiPost({ type: 'file_lock_remove', data: { path: entry.path } }, { noRetry: true })
    entry.locked = false
    unlockedPaths.delete(entry.path)
    ElMessage.success('已取消锁定')
    refreshBoth()
  } catch (e) {
    ElMessage.error('取消锁定失败: ' + (e.message || '未知错误'))
  }
}

// 打开条目：文件夹进入浏览；词库文件进入编辑区；图片文件预览；db 文件打开数据库浏览器；其他文件打开编辑
async function openEntry(entry, index) {
  if (entry.dir) {
    enterDir(index, entry)
    return
  }
  if (!(await ensureEntryUnlocked(entry))) return
  if (isDicFile(entry.path)) {
    openEditorFile(entry.path)
    return
  }
  if (isImageFile(entry.path)) {
    viewImage(entry.path)
    return
  }
  if (isDbFile(entry.path)) {
    openDbBrowser(entry.path)
    return
  }
  if (isDbSidecar(entry.path)) {
    openDbBrowser(dbMainPath(entry.path))
    ElMessage.info('-wal / -shm 是 SQLite 的运行时日志，已打开主库，数据都在里面')
    return
  }
  if (isMobile.value) openEditDialog(entry.path)
  else openDesktopTab(entry.path)
}

const ctxMenu = ref(null)
const SWIPE_THRESHOLD = 30
const SWIPE_REVEAL = 40
const swipeOffset = ref(0)
const swipingPath = ref('')
let swipeStartX = null
let swipeStartY = null
let swipeEntry = null
let swipeIndex = -1
let swiped = false

let longPressTimer = null
let longPressTriggered = false
let longPressPos = null
const LONG_PRESS_MS = 500
const LONG_PRESS_MOVE_TOLERANCE = 10

function openCtxMenu(entry, index, x, y) {
  ctxMenu.value = { entry, index, x, y }
}

function closeCtxMenu() {
  ctxMenu.value = null
}

// 行点击：右滑后的合成 click 直接拦截，避免误触发打开
function onRowClick(e, entry, index) {
  if (swiped) {
    swiped = false
    e.stopPropagation()
    e.preventDefault()
    return
  }
  if (longPressTriggered) {
    longPressTriggered = false
    e.stopPropagation()
    e.preventDefault()
    return
  }
  if (panes[index].selectMode) {
    toggleSelect(index, entry)
    return
  }
  openEntry(entry, index)
}

// 桌面端右键菜单
function onRowContextMenu(e, entry, index) {
  setActivePane(index)
  openCtxMenu(entry, index, e.clientX, e.clientY)
}

// 通用：开始滑动检测
function beginSwipe(index, entry, startX, startY) {
  setActivePane(index)
  swiped = false
  if (panes[index].selectMode) {
    swipeStartX = null
    swipeStartY = null
    swipeEntry = null
    swipeIndex = -1
    return
  }
  swipeStartX = startX
  swipeStartY = startY
  swipeEntry = entry
  swipeIndex = index
  swipingPath.value = entry.path
  swipeOffset.value = 0
}

// 通用：滑动过程中检测右滑触发多选，并同步拖动视觉位移
function moveSwipe(clientX, clientY) {
  if (swipeStartX === null) return
  const p = panes[swipeIndex]
  if (p.pulling) return
  const dx = clientX - swipeStartX
  const dy = clientY - swipeStartY
  if (dx > 0 && Math.abs(dx) > Math.abs(dy)) {
    swipeOffset.value = Math.min(dx, SWIPE_REVEAL)
    if (!swiped && dx >= SWIPE_THRESHOLD) {
      swiped = true
      p.selectMode = true
      p.selected = [swipeEntry.path]
    }
  } else {
    swipeOffset.value = 0
  }
}

// 计算文件行位移：拖动中跟随手指，松手后回弹复位
function rowStyle(i, path) {
  if (swipingPath.value === path) {
    return { transform: `translateX(${swipeOffset.value}px)`, transition: 'none' }
  }
  return null
}

// 通用：滑动结束复位（swiped 保留，供 onRowClick 拦截合成 click）
function endSwipe() {
  swipeStartX = null
  swipeStartY = null
  swipeEntry = null
  swipeIndex = -1
  swipeOffset.value = 0
  swipingPath.value = ''
}

// —— 长按（移动端打开菜单）——
function startLongPress(entry, index, x, y) {
  cancelLongPress()
  longPressTriggered = false
  longPressPos = { x, y }
  longPressTimer = setTimeout(() => {
    longPressTriggered = true
    openCtxMenu(entry, index, longPressPos.x, longPressPos.y)
  }, LONG_PRESS_MS)
}

function cancelLongPress() {
  if (longPressTimer) {
    clearTimeout(longPressTimer)
    longPressTimer = null
  }
}

// —— 触摸入口（移动端）——
function onRowTouchStart(e, entry, index) {
  const t = e.touches[0]
  beginSwipe(index, entry, t.clientX, t.clientY)
  startLongPress(entry, index, t.clientX, t.clientY)
}

function onRowTouchMove(e) {
  const t = e.touches[0]
  moveSwipe(t.clientX, t.clientY)
  if (longPressTimer && longPressPos) {
    const dx = t.clientX - longPressPos.x
    const dy = t.clientY - longPressPos.y
    if (Math.abs(dx) > LONG_PRESS_MOVE_TOLERANCE || Math.abs(dy) > LONG_PRESS_MOVE_TOLERANCE) {
      cancelLongPress()
    }
  }
}

function onRowTouchEnd() {
  cancelLongPress()
  endSwipe()
}

// —— 鼠标入口（桌面端）——
function onRowMouseDown(e, entry, index) {
  if (e.button !== 0) return
  beginSwipe(index, entry, e.clientX, e.clientY)
  document.addEventListener('mousemove', onRowMouseMove)
  document.addEventListener('mouseup', onRowMouseUp)
}

function onRowMouseMove(e) {
  moveSwipe(e.clientX, e.clientY)
}

function onRowMouseUp() {
  document.removeEventListener('mousemove', onRowMouseMove)
  document.removeEventListener('mouseup', onRowMouseUp)
  endSwipe()
}

// 菜单命令
async function onCtxMenuCommand(cmd) {
  const c = ctxMenu.value
  closeCtxMenu()
  if (!c) return
  const entry = c.entry
  const index = c.index
  if (cmd === 'lock-set') {
    await lockEntry(entry)
    return
  }
  if (cmd === 'lock-change') {
    await changeLockPassword(entry)
    return
  }
  if (cmd === 'lock-remove') {
    await removeLock(entry)
    return
  }
  if (cmd === 'copy-entry') {
    copyEntry(entry)
    return
  }
  if (cmd === 'copy-path' || cmd === 'copy-rel-path') {
    await copyEntryPath(entry, cmd === 'copy-rel-path')
    return
  }
  if (cmd === 'cut-entry') {
    cutEntry(entry)
    return
  }
  if (['open', 'dic', 'view', 'db', 'edit', 'encrypt-dic', 'publish-dic', 'rename', 'delete'].includes(cmd)) {
    if (!entry.dir && !(await ensureEntryUnlocked(entry))) return
  }
  if (cmd === 'open') enterDir(index, entry)
  else if (cmd === 'dic') openEditorFile(entry.path)
  else if (cmd === 'view') viewImage(entry.path)
  else if (cmd === 'db') openDbBrowser(dbMainPath(entry.path))
  else if (cmd === 'edit') openEditorFile(entry.path)
  else if (cmd === 'encrypt-dic') encryptDicFile(index, entry)
  else if (cmd === 'publish-dic') openPublishDialog(entry)
  else if (cmd === 'rename') renameEntry(index, entry)
  else if (cmd === 'delete') deleteFile(index, entry)
}

// 点击菜单外关闭（右滑/长按后的合成 click 忽略一次，避免误关闭）
function onDocumentClick() {
  if (swiped) {
    swiped = false
    return
  }
  if (longPressTriggered) {
    longPressTriggered = false
    return
  }
  closeCtxMenu()
}

watch(ctxMenu, (v) => {
  if (v) {
    document.addEventListener('click', onDocumentClick)
  } else {
    document.removeEventListener('click', onDocumentClick)
  }
})

// 右侧「三个点」更多菜单
function onMoreCommand(cmd) {
  if (cmd === 'search') openSearch()
}

const imageVisible = ref(false)
const imagePath = ref('')
const imageUrl = ref('')
const imageLoading = ref(false)
const imageError = ref('')

const imageScale = ref(1)
const imageTx = ref(0)
const imageTy = ref(0)
const isDragging = ref(false)

const imageStyle = computed(() => ({
  transform: `translate(${imageTx.value}px, ${imageTy.value}px) scale(${imageScale.value})`,
}))

let imageDragStart = null

function closeImageViewer() {
  imageVisible.value = false
  imageUrl.value = ''
  imageError.value = ''
  imageScale.value = 1
  imageTx.value = 0
  imageTy.value = 0
}

function zoomImage(factor) {
  const next = imageScale.value * factor
  imageScale.value = Math.min(20, Math.max(0.05, next))
}

function resetImageView() {
  imageScale.value = 1
  imageTx.value = 0
  imageTy.value = 0
}

function onImageWheel(e) {
  const factor = e.deltaY < 0 ? 1.1 : 1 / 1.1
  zoomImage(factor)
}

function onImageMouseDown(e) {
  if (e.button !== 0) return
  imageDragStart = { x: e.clientX, y: e.clientY, tx: imageTx.value, ty: imageTy.value }
  isDragging.value = true
  document.addEventListener('mousemove', onImageDragMove)
  document.addEventListener('mouseup', onImageDragEnd)
}

function onImageDragMove(e) {
  if (!imageDragStart) return
  imageTx.value = imageDragStart.tx + (e.clientX - imageDragStart.x)
  imageTy.value = imageDragStart.ty + (e.clientY - imageDragStart.y)
}

function onImageDragEnd() {
  imageDragStart = null
  isDragging.value = false
  document.removeEventListener('mousemove', onImageDragMove)
  document.removeEventListener('mouseup', onImageDragEnd)
}

function onImageKeydown(e) {
  if (e.key === 'Escape') closeImageViewer()
}

watch(imageVisible, (v) => {
  if (v) document.addEventListener('keydown', onImageKeydown)
  else document.removeEventListener('keydown', onImageKeydown)
})

async function openImageViewer(path) {
  imagePath.value = path
  imageUrl.value = ''
  imageError.value = ''
  imageScale.value = 1
  imageTx.value = 0
  imageTy.value = 0
  imageVisible.value = true
  imageLoading.value = true
  try {
    const data = await apiPost({ type: 'file_image', data: { path } })
    imageUrl.value = `data:${data?.mime || 'application/octet-stream'};base64,${data?.data || ''}`
  } catch (e) {
    console.error('加载图片失败:', e)
    imageError.value = e.message || '加载图片失败'
  } finally {
    imageLoading.value = false
  }
}

// 查看图片：电脑端在编辑区标签预览（同 VSCode），手机端全屏查看
function viewImage(path) {
  if (isMobile.value) openImageViewer(path)
  else openDesktopTab(path)
}

// 编辑区图片预览：滚轮缩放，放大后可拖拽平移
let previewDrag = null

function onPreviewWheel(e) {
  const tab = activeTab.value
  if (!tab || !tab.image) return
  const factor = e.deltaY < 0 ? 1.1 : 1 / 1.1
  tab.zoom = Math.min(20, Math.max(0.05, (tab.zoom || 1) * factor))
}

function onPreviewMouseDown(e) {
  const tab = activeTab.value
  if (!tab || !tab.image || (tab.zoom || 1) <= 1 || e.button !== 0) return
  previewDrag = { x: e.clientX, y: e.clientY, panX: tab.panX || 0, panY: tab.panY || 0 }
  document.addEventListener('mousemove', onPreviewDragMove)
  document.addEventListener('mouseup', onPreviewDragEnd)
}

function onPreviewDragMove(e) {
  const tab = activeTab.value
  if (!previewDrag || !tab) return
  tab.panX = previewDrag.panX + (e.clientX - previewDrag.x)
  tab.panY = previewDrag.panY + (e.clientY - previewDrag.y)
}

function onPreviewDragEnd() {
  previewDrag = null
  document.removeEventListener('mousemove', onPreviewDragMove)
  document.removeEventListener('mouseup', onPreviewDragEnd)
}

// 移动端没有标签栏，数据库只能用全屏浮层（带「返回」）；桌面端进编辑器标签
const dbVisible = ref(false)
const dbPath = ref('')

function openDbBrowser(path) {
  const main = dbMainPath(path)
  if (!isMobile.value) {
    openDesktopTab(main)
    return
  }
  dbPath.value = main
  dbVisible.value = true
}

const editVisible = ref(false)
const editPath = ref('')
const editContent = ref('')
const editLoading = ref(false)
const editSaving = ref(false)
const editBinary = ref(false)
const editLoadedContent = ref('')
const editExternalChanged = ref(false)
const editSize = ref(0)
const editNext = ref(0)
const editMore = ref(false)
const editLoadingMore = ref(false)

// 手机端已打开的文件标签：切换标签时把内容缓存回各自条目，避免丢改动
const editTabs = ref([])
const editTabsVisible = ref(false)
// 手机端编辑器实例：格式化与诊断标注都作用在它自己的 model 上
const mobileMonaco = ref(null)

// 根据扩展名推断 Monaco 高亮语言
function detectLanguage(path) {
  const ext = (path.split('.').pop() || '').toLowerCase()
  const map = {
    js: 'javascript', mjs: 'javascript', cjs: 'javascript', jsx: 'javascript',
    ts: 'typescript', tsx: 'typescript',
    n: 'nebula',
    // .wn 网页词库：HTML 外壳 + 内嵌词库执行块（<?n ?> / <script type="nebula">），
    // 走 monacoNebula.js 注册的 nebula-web 语法，别退回纯 html（那样执行块里不会高亮）
    html: 'html', htm: 'html', wn: 'nebula-web',
    css: 'css', scss: 'scss', less: 'less',
    json: 'json',
    md: 'markdown', markdown: 'markdown',
    xml: 'xml', svg: 'xml',
    yaml: 'yaml', yml: 'yaml',
    py: 'python',
    go: 'go',
    java: 'java',
    c: 'c', h: 'c', cpp: 'cpp', cc: 'cpp', hpp: 'cpp',
    cs: 'csharp',
    sql: 'sql',
    sh: 'shell', bash: 'shell', zsh: 'shell', bat: 'bat', ps1: 'powershell',
    ini: 'ini', conf: 'ini', properties: 'ini', toml: 'ini',
    txt: 'plaintext', log: 'plaintext',
  }
  return map[ext] || 'plaintext'
}

const editLanguage = computed(() => detectLanguage(editPath.value))

// 规整分块读取结果：offset / next 是字节偏移，more 为真表示文件还有未加载内容
function normalizeChunkResult(data, fallbackSize = 0) {
  const content = typeof data?.content === 'string' ? data.content : ''
  const size = Number(data?.size)
  const offset = Number(data?.offset)
  const next = Number(data?.next)
  return {
    content,
    binary: !!data?.binary,
    size: Number.isFinite(size) ? size : fallbackSize,
    offset: Number.isFinite(offset) ? offset : 0,
    next: Number.isFinite(next) ? next : 0,
    more: !!data?.more,
  }
}

// raw=true 时跳过词库编译诊断，仅做原始读取，供外部变更比对使用（避免反复编译词库）
// 传 range 时按字节分块读取（大文件懒加载），返回分块内容与偏移信息
async function readEditFile(path, raw = false, range = null) {
  if (range) {
    const data = await apiPost({
      type: 'file_read_chunk',
      data: { path, offset: range.offset || 0, limit: range.limit || EDIT_CHUNK_BYTES },
    })
    return normalizeChunkResult(data)
  }
  if (!raw && isDicFile(path)) {
    const data = await apiPost({ type: 'dic_get_content', data: { path } })
    const content = data?.content || ''
    return { content, binary: false, size: content.length, offset: 0, next: content.length, more: false }
  }
  const data = await apiPost({ type: 'file_read', data: { path } })
  const content = typeof data?.content === 'string' ? data.content : ''
  return { content, binary: !!data?.binary, size: Number(data?.size) || 0, offset: 0, next: 0, more: false }
}

// 当前编辑内容是否与磁盘内容不一致（有未保存改动）
function isEditDirty() {
  return (
    !editLoading.value &&
    !editBinary.value &&
    !editMore.value &&
    editContent.value !== editLoadedContent.value
  )
}

function findEditTab(path) {
  return editTabs.value.find((t) => t.path === path) || null
}

// 编辑区内容变化时写回当前标签缓存
watch(
  [editContent, editLoadedContent, editBinary, editExternalChanged, editLoading, editSize, editNext, editMore],
  () => {
    const tab = findEditTab(editPath.value)
    if (!tab) return
    tab.content = editContent.value
    tab.loadedContent = editLoadedContent.value
    tab.binary = editBinary.value
    tab.externalChanged = editExternalChanged.value
    tab.loading = editLoading.value
    tab.size = editSize.value
    tab.next = editNext.value
    tab.more = editMore.value
  },
)

// 手机端输入时立即记录未保存草稿（不等组件更新周期）
function onMobileEditorInput(content) {
  if (editMore.value) return
  editContent.value = content
  const path = editPath.value
  if (!path || singleMode.value || editLoading.value || editBinary.value || !isDicFile(path)) return
  if (content === editLoadedContent.value) clearFileDraft(path)
  else saveFileDraft(path, content)
}

// 把标签缓存应用到编辑区；show=false 时只切换当前标签，不重新打开编辑区
function applyEditTab(tab, show = true) {
  editPath.value = tab.path
  editContent.value = tab.content
  editLoadedContent.value = tab.loadedContent
  editBinary.value = tab.binary
  editExternalChanged.value = tab.externalChanged
  editLoading.value = tab.loading
  editSize.value = tab.size || 0
  editNext.value = tab.next || 0
  editMore.value = !!tab.more
  editLoadingMore.value = !!tab.loadingMore
  if (show) editVisible.value = true
}

// 切换到已打开的文件标签
function selectEditTab(path) {
  const tab = findEditTab(path)
  if (!tab) return
  editTabsVisible.value = false
  if (editVisible.value && editPath.value === path) return
  applyEditTab(tab)
  pushEditHistory()
}

async function openEditDialog(path) {
  const opened = findEditTab(path)
  if (opened) {
    selectEditTab(path)
    return
  }
  const tab = {
    path,
    content: '',
    loadedContent: '',
    binary: false,
    externalChanged: false,
    loading: true,
    size: 0,
    next: 0,
    more: false,
    loadingMore: false,
  }
  editTabs.value.push(tab)
  applyEditTab(tab)
  pushEditHistory()
  try {
    const res = await readEditFile(path, false, { offset: 0, limit: EDIT_CHUNK_BYTES })
    const current = findEditTab(path)
    if (!current) return
    current.binary = res.binary
    current.size = res.size
    current.next = res.next
    current.more = res.more
    if (!res.binary) {
      // 大文件分块只读预览先不套本地草稿，全部加载完再决定是否恢复草稿
      current.content = res.more ? res.content : applyFileDraft(path, res.content)
      current.loadedContent = res.content
    }
    current.loading = false
    // 仍停留在该文件时同步编辑区；已切到别的标签就只更新缓存
    if (editPath.value === path) {
      editBinary.value = res.binary
      editSize.value = res.size
      editNext.value = res.next
      editMore.value = res.more
      if (!res.binary) {
        editContent.value = current.content
        editLoadedContent.value = res.content
      }
      editLoading.value = false
    }
  } catch (e) {
    console.error('读取文件失败:', e)
    ElMessage.error('读取文件失败: ' + (e.message || '未知错误'))
    editTabs.value = editTabs.value.filter((t) => t.path !== path)
    if (editPath.value === path) {
      const next = editTabs.value[editTabs.value.length - 1]
      if (next) applyEditTab(next)
      else hideEditor()
    }
  }
}

// 分块懒加载：读取下一个分块并追加到标签末尾；标签被关闭或已重置时丢弃结果
async function fetchNextChunk(tab) {
  const path = tab.path
  const offset = tab.next
  const res = await readEditFile(path, false, { offset, limit: EDIT_CHUNK_BYTES })
  if (tab.path !== path || tab.next !== offset) return false
  if (!desktopTabs.value.includes(tab) && !editTabs.value.includes(tab)) return false
  if (res.binary) {
    tab.binary = true
    tab.more = false
    tab.size = res.size || tab.size
    return false
  }
  tab.content += res.content
  tab.loadedContent += res.content
  tab.size = res.size
  tab.next = res.next
  tab.more = res.more
  if (!tab.more) {
    // 全部加载完后才恢复本地草稿，避免草稿和未加载的后半段拼错
    tab.content = applyFileDraft(path, tab.loadedContent)
  }
  return true
}

// 手机端当前编辑文件同步回界面状态
function syncMobileEditRefsFromTab(tab) {
  if (!tab || editPath.value !== tab.path) return
  editBinary.value = tab.binary
  editSize.value = tab.size || 0
  editNext.value = tab.next || 0
  editMore.value = !!tab.more
  editContent.value = tab.content
  editLoadedContent.value = tab.loadedContent
}

// 手机端：加载下一段
async function loadMoreCurrentEdit() {
  const tab = findEditTab(editPath.value)
  if (!tab || !tab.more || tab.loading || tab.loadingMore || tab.binary) return false
  tab.loadingMore = true
  editLoadingMore.value = true
  try {
    const ok = await fetchNextChunk(tab)
    syncMobileEditRefsFromTab(tab)
    return ok
  } catch (e) {
    console.error('加载文件分块失败:', e)
    ElMessage.error('加载文件失败: ' + (e.message || '未知错误'))
    return false
  } finally {
    tab.loadingMore = false
    if (editPath.value === tab.path) editLoadingMore.value = false
  }
}

// 手机端：加载全部（超过阈值先提示内存占用）
async function loadAllCurrentEdit() {
  const tab = findEditTab(editPath.value)
  if (!tab) return false
  if (!tab.more || tab.loading || tab.loadingMore || tab.binary) return !tab.more && !tab.binary
  if (tab.size >= LOAD_ALL_CONFIRM_BYTES) {
    try {
      await ElMessageBox.confirm(
        `文件大小 ${formatSize(tab.size)}，全部加载到编辑器会占用较多内存，确定继续吗？`,
        '加载全部',
        { confirmButtonText: '加载全部', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return false
    }
  }
  tab.loadingMore = true
  editLoadingMore.value = true
  try {
    while (tab.more && editTabs.value.includes(tab)) {
      const ok = await fetchNextChunk(tab)
      if (!ok) break
    }
  } catch (e) {
    console.error('加载文件分块失败:', e)
    ElMessage.error('加载文件失败: ' + (e.message || '未知错误'))
  } finally {
    tab.loadingMore = false
    if (editPath.value === tab.path) {
      editLoadingMore.value = false
      syncMobileEditRefsFromTab(tab)
    }
  }
  return !tab.more && !tab.binary
}

// ===== 手机端编辑页：返回关闭前检查未保存修改 =====
let editHistoryActive = false
let suppressEditPop = false

// 打开编辑页时压入一条历史记录，让手机返回手势回到这里而不是直接离开面板
function pushEditHistory() {
  if (!isMobile.value || singleMode.value || editHistoryActive) return
  history.pushState({ nebulaEdit: true }, '')
  editHistoryActive = true
}

// 编辑页正常关闭（保存等）时把压入的历史记录退掉
function leaveEditHistory() {
  if (!editHistoryActive) return
  editHistoryActive = false
  suppressEditPop = true
  history.back()
}

// 关闭某个标签：有未保存修改时弹窗询问是否保存；返回是否继续关闭
async function confirmCloseEditTab(tab) {
  if (!isTabDirty(tab)) return true
  const name = tab.path.split('/').pop() || tab.path
  try {
    await ElMessageBox.confirm(
      `「${name}」有未保存的修改，是否保存？`,
      '关闭文件',
      {
        confirmButtonText: '保存',
        cancelButtonText: '不保存',
        distinguishCancelAndClose: true,
        type: 'warning',
      },
    )
  } catch (action) {
    // 点「不保存」直接关闭；点右上角关闭 / ESC 视为取消关闭
    return action === 'cancel'
  }
  if (editPath.value !== tab.path) selectEditTab(tab.path)
  return await saveEdit()
}

// 关闭编辑区（保留已打开的文件标签，返回资源管理器后可再次打开）
function hideEditor() {
  editVisible.value = false
  leaveEditHistory()
}

// 关闭指定文件标签；关闭当前标签后切到相邻标签，没有标签则退出编辑区
async function closeEditTab(tab) {
  if (!tab) return
  const ok = await confirmCloseEditTab(tab)
  if (!ok) return
  clearFileDraft(tab.path)
  const wasActive = editPath.value === tab.path
  editTabs.value = editTabs.value.filter((t) => t.path !== tab.path)
  if (!wasActive) return
  const next = editTabs.value[editTabs.value.length - 1]
  if (next) {
    if (editVisible.value) {
      applyEditTab(next)
      pushEditHistory()
    } else {
      // 编辑区已收起：只更新当前标签，不重新打开编辑器
      applyEditTab(next, false)
    }
  } else {
    hideEditor()
  }
}

// 回到资源管理器列表（保留已打开的文件标签）
function showFileList() {
  editTabsVisible.value = false
  hideEditor()
}

// 手机返回：拦截历史回退，关闭当前文件标签前询问是否保存
async function onEditPopState() {
  if (suppressEditPop) {
    suppressEditPop = false
    return
  }
  if (!editVisible.value) {
    editHistoryActive = false
    return
  }
  editHistoryActive = false
  const tab = findEditTab(editPath.value)
  if (!tab) {
    hideEditor()
    return
  }
  const ok = await confirmCloseEditTab(tab)
  if (!ok) {
    // 用户取消关闭：把历史记录补回去，保持编辑页
    history.pushState({ nebulaEdit: true }, '')
    editHistoryActive = true
    return
  }
  clearFileDraft(tab.path)
  editTabs.value = editTabs.value.filter((t) => t.path !== tab.path)
  const next = editTabs.value[editTabs.value.length - 1]
  if (next) {
    applyEditTab(next)
    history.pushState({ nebulaEdit: true }, '')
    editHistoryActive = true
  } else {
    hideEditor()
  }
}

// 服务端推送内容变化后，按路径重读当前编辑文件；有未保存改动时只标记，不覆盖输入。
async function reloadEditFromPush() {
  if (!props.active || !editVisible.value || editLoading.value || editSaving.value || editBinary.value) return
  if (editMore.value) return
  const path = editPath.value
  try {
    const { content, binary } = await readEditFile(path, true)
    if (!editVisible.value || editPath.value !== path || binary) return
    if (content === editLoadedContent.value) {
      if (!isEditDirty()) editExternalChanged.value = false
      return
    }
    if (content === editContent.value) {
      editLoadedContent.value = content
      editExternalChanged.value = false
      clearFileDraft(path)
      return
    }
    const dirty = isEditDirty()
    editLoadedContent.value = content
    if (dirty) {
      editExternalChanged.value = true
    } else {
      editContent.value = content
      editExternalChanged.value = false
      ElMessage({ message: '文件已在外部更新，已自动重新加载', type: 'info', grouping: true })
    }
  } catch {
  }
}

// 手动把外部的最新内容加载进编辑器（丢弃本地未保存改动）
async function reloadEditFromDisk() {
  try {
    const res = await readEditFile(editPath.value, false, { offset: 0, limit: EDIT_CHUNK_BYTES })
    if (res.binary) {
      editBinary.value = true
      editMore.value = false
      editExternalChanged.value = false
      return
    }
    editSize.value = res.size
    editNext.value = res.next
    editMore.value = res.more
    editContent.value = res.content
    editLoadedContent.value = res.content
    editExternalChanged.value = false
    clearFileDraft(editPath.value)
    ElMessage.success('已重新加载文件')
  } catch (e) {
    ElMessage.error('重新加载失败: ' + (e.message || '未知错误'))
  }
}

// 手机端编辑页右上角「更多」菜单
async function onEditCommand(cmd) {
  if (cmd === 'save') await saveEdit()
  else if (cmd === 'format') mobileMonaco.value?.formatNow()
}

async function saveEdit() {
  if (editLoading.value || editBinary.value) return false
  if (editMore.value) {
    ElMessage.warning('大文件尚未加载完成，请先点击「加载全部」后再保存')
    return false
  }
  editSaving.value = true
  const saved = editContent.value
  try {
    const written = await writePathContent(editPath.value, saved)
    if (written !== saved && !applyModelText(editPath.value, written)) editContent.value = written
    editLoadedContent.value = written
    editExternalChanged.value = false
    clearFileDraft(editPath.value)
    ElMessage.success('文件已保存')
    refreshBoth()
    return true
  } catch (e) {
    console.error('保存文件失败:', e)
    ElMessage.error('保存文件失败: ' + (e.message || '未知错误'))
    return false
  } finally {
    editSaving.value = false
  }
}

// 写盘：词库按面板设置决定是否保存时格式化，返回真正落盘的内容
async function writePathContent(path, content) {
  if (!isDicFile(path)) {
    await apiPost({ type: 'file_write', data: { path, content } })
    return content
  }
  const data = await apiPost({
    type: 'dic_save_content',
    data: { path, content, format: panelPrefs.formatOnSave },
  })
  return data && typeof data.content === 'string' ? data.content : content
}

// 用一次编辑操作替换共享 model 的全文（保留撤销栈），返回是否已同步
function applyModelText(path, text) {
  const model = peekModel(path)
  if (!model || model.getValue() === text) return false
  model.pushEditOperations([], [{ range: model.getFullModelRange(), text }], () => null)
  return true
}

// 格式化当前词库：返回新文本；无需改动或失败返回 null
async function formatDic(path, content) {
  if (!isDicFile(path) || !content.trim()) return null
  try {
    const data = await apiPost({ type: 'dic_format', data: { path, content } })
    if (!data || !data.changed) {
      ElMessage.info('当前词库已是最佳缩进')
      return null
    }
    return data.content
  } catch (e) {
    ElMessage.error('格式化失败: ' + (e.message || '未知错误'))
    return null
  }
}

// ================= 断点（行号左侧红点） =================
const monacoRef = ref(null)
let debugEditor = null
let bpDecorations = []
let bpHoverDecorations = []
let bpHoverLine = 0
let bpListeners = []

function currentDebugPath() {
  return props.filePath || activeTabPath.value || ''
}

function renderBreakpoints() {
  if (!debugEditor) return
  const lines = breakpointsOf(currentDebugPath())
  bpDecorations = debugEditor.deltaDecorations(
    bpDecorations,
    lines.map((line) => ({
      range: new monaco.Range(line, 1, line, 1),
      options: {
        glyphMarginClassName: 'fm-bp-glyph',
        glyphMarginHoverMessage: { value: `断点：第 ${line} 行，单击移除` },
      },
    })),
  )
  // 断点集合变了：悬停的空心点要按新集合重算
  const hover = bpHoverLine
  bpHoverLine = -1
  renderBreakpointHover(hover)
}

// 行号左侧悬停提示（与 VSCode 一致）：没有断点的行显示空心红点 +「单击以添加断点」
function renderBreakpointHover(line) {
  if (!debugEditor) return
  const target =
    line > 0 && !breakpointsOf(currentDebugPath()).includes(line) ? line : 0
  if (target === bpHoverLine) return
  bpHoverLine = target
  bpHoverDecorations = debugEditor.deltaDecorations(
    bpHoverDecorations,
    target
      ? [
          {
            range: new monaco.Range(target, 1, target, 1),
            options: {
              glyphMarginClassName: 'fm-bp-glyph-hover',
              glyphMarginHoverMessage: { value: '单击以添加断点' },
            },
          },
        ]
      : [],
  )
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
      if (e.target.type !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN) return
      const line = e.target.position && e.target.position.lineNumber
      if (!line) return
      toggleBreakpoint(currentDebugPath(), line)
      renderBreakpoints()
    }),
    editor.onMouseMove((e) => {
      const onGlyph = e.target.type === monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN
      renderBreakpointHover(onGlyph && e.target.position ? e.target.position.lineNumber : 0)
    }),
    editor.onMouseLeave(() => renderBreakpointHover(0)),
    editor.onDidChangeModel(() => {
      renderBreakpoints()
      if (pendingRevealLine) nextTick(() => applyPendingReveal())
    }),
    editor.onDidScrollChange((e) => {
      if (!e.scrollTopChanged && !e.scrollHeightChanged) return
      maybeLoadMoreOnScroll(editor)
    }),
  ]
  editor.addAction({
    id: 'fm.runFile',
    label: '运行当前文件',
    keybindings: [monaco.KeyCode.F5],
    run: () => runShortcut(),
  })
  renderBreakpoints()
  if (pendingRevealLine) nextTick(() => applyPendingReveal())
}

// 打开文件标签并跳转到指定行（面板页面通过 nebula.openFile(path, line) 触发）。
let pendingRevealLine = 0
let lastRevealToken = -1

function editorForReveal() {
  if (isMobile.value) return mobileMonaco.value?.getEditor?.() || null
  return debugEditor || monacoRef.value?.getEditor?.() || null
}

function applyPendingReveal() {
  if (!singleMode.value) return
  if (!props.active || !pendingRevealLine) return
  if (activeTab.value?.loading) return
  const editor = editorForReveal()
  if (!editor) return
  const model = editor.getModel()
  if (!model) return
  const maxLine = model.getLineCount()
  const target = Math.max(1, Math.min(pendingRevealLine, maxLine))
  editor.revealLineInCenter(target)
  editor.setPosition({ lineNumber: target, column: 1 })
  editor.focus()
  pendingRevealLine = 0
}





// ================= 运行词库（编辑区「保存」左侧按钮） =================
const runLoading = ref(false)

// 保存并运行指定词库，结果统一进编辑区底部输出面板（与 IDE 文件标签一致）
async function runDicContent(path, content) {
  if (!path || !isDicFile(path) || runLoading.value) return false
  runLoading.value = true
  try {
    const written = await writePathContent(path, content)
    if (written !== content) applyModelText(path, written)
    // 有断点时走 DAP 会话（等同 VSCode F5），否则普通运行
    if (!path.toLowerCase().endsWith('.wn') && hasBreakpoints(path)) {
      await startDebug({ path, content: written, stopOnEntry: false })
    } else {
      await runPlain(path, written)
    }
    renderBreakpoints()
    refreshBoth()
    return written
  } catch (e) {
    console.error('运行词库失败:', e)
    const text = e.message || '运行失败'
    ideDebug.error = text
    ideDebug.problems = [{ line: 0, text, level: 'error' }]
    openPanelForRun('problems')
    return false
  } finally {
    runLoading.value = false
  }
}

// 只读预览大文件滚动到接近底部时自动加载下一块
function maybeLoadMoreOnScroll(editor) {
  const tab = activeTab.value
  if (!tab || !tab.more || tab.loadingMore || tab.loading) return
  const layout = editor.getLayoutInfo()
  if (editor.getScrollTop() + layout.height >= editor.getScrollHeight() - AUTO_LOAD_REMAIN_PX) {
    loadMoreDesktopTab(tab)
  }
}

// 手机端：运行当前编辑文件
async function runCurrentFile() {
  if (!isDicFile(editPath.value)) return
  if (editMore.value) {
    const ok = await loadAllCurrentEdit()
    if (!ok || editMore.value || editBinary.value) return
  }
  const content = editContent.value
  const written = await runDicContent(editPath.value, content)
  if (written !== false) {
    if (written !== content && !applyModelText(editPath.value, written)) editContent.value = written
    editLoadedContent.value = written
    editExternalChanged.value = false
    clearFileDraft(editPath.value)
  }
}

// 桌面端：运行当前标签文件
async function runDesktopTab(tab) {
  if (!tab || !isDicFile(tab.path) || tab.binary || tab.saving) return
  if (tab.loading) {
    // 内容还没读完（在输出窗口按 F5 时源标签可能是刚被重新挂回来的）：读完后补跑
    tab.pendingRun = true
    return
  }
  if (tab.more) {
    const ok = await loadAllDesktopTab(tab)
    if (!ok || tab.more || tab.binary) return
  }
  const content = tab.content
  const written = await runDicContent(tab.path, content)
  if (written !== false) {
    tab.loadedContent = written
    tab.content = written
    tab.externalChanged = false
    clearFileDraft(tab.path)
  }
}

// ===== 底部输出面板：拖动上边缘上下拉伸，高度记在本地 =====
const PANEL_HEIGHT_KEY = 'nebula_fm_debug_panel_height'
const PANEL_MIN_HEIGHT = 120
const panelEl = ref(null)
const panelHeight = ref(loadPanelHeight())

// 读回上次拉出的高度，没有记录或记录异常时用默认 200px
function loadPanelHeight() {
  const saved = Number(localStorage.getItem(PANEL_HEIGHT_KEY))
  return Number.isFinite(saved) && saved >= PANEL_MIN_HEIGHT ? saved : 200
}

// 拖动起点：面板底边固定在容器底部，用「底边 - 鼠标 Y」算新高度
let panelDrag = null

function startPanelResize(e) {
  if (e.button !== 0 || !panelEl.value) return
  e.preventDefault()
  const rect = panelEl.value.getBoundingClientRect()
  const host = panelEl.value.parentElement
  const hostHeight = host ? host.getBoundingClientRect().height : rect.height
  // 最多把上面的编辑器压到 80px，防止一次拉到顶看不见代码
  const max = Math.max(PANEL_MIN_HEIGHT, hostHeight - 80)
  panelDrag = { bottom: rect.bottom, max }
  document.body.classList.add('fm-panel-resizing')
  document.addEventListener('mousemove', onPanelResizeMove)
  document.addEventListener('mouseup', endPanelResize)
}

function onPanelResizeMove(e) {
  if (!panelDrag) return
  e.preventDefault()
  const next = panelDrag.bottom - e.clientY
  panelHeight.value = Math.round(Math.min(panelDrag.max, Math.max(PANEL_MIN_HEIGHT, next)))
}

function endPanelResize() {
  if (!panelDrag) return
  panelDrag = null
  document.body.classList.remove('fm-panel-resizing')
  document.removeEventListener('mousemove', onPanelResizeMove)
  document.removeEventListener('mouseup', endPanelResize)
  localStorage.setItem(PANEL_HEIGHT_KEY, String(panelHeight.value))
}

// F5：与 VSCode 一致——暂停时继续，空闲时运行当前文件
function runShortcut() {
  if (ideDebug.session === 'paused') {
    resume('continue')
    return
  }
  if (ideDebug.session !== 'idle') return
  if (activeTab.value) runDesktopTab(activeTab.value)
  else if (isMobile.value) runCurrentFile()
}

// 左侧「运行和调试」发起运行：只响应对应文件的那个标签实例
let handledRunSeq = 0
watch(runRequest, (req) => {
  if (!req || req.done || !singleMode.value || req.seq === handledRunSeq) return
  if (req.path !== props.filePath) return
  handledRunSeq = req.seq
  req.done = true
  if (!singleFileLoaded) openSingleFileIfNeeded()
  const tab = desktopTabs.value.find((t) => t.path === props.filePath)
  if (!tab) return
  if (tab.loading) tab.pendingRun = true
  else runDesktopTab(tab)
})

// ================= 电脑端：VSCode 风格标签页 + 编辑区 =================
const desktopTabs = ref([])
const activeTabPath = ref('')

const activeTab = computed(
  () => desktopTabs.value.find((t) => t.path === activeTabPath.value) || null,
)

// 多标签模式下切换标签要重画当前文件的断点
watch(activeTabPath, (path) => {
  if (!singleMode.value) nextTick(renderBreakpoints)
  // 共享 model 可能已被另一个编辑器组改过（本标签之前没挂编辑器，内容没同步到），
  // 切回来先以 model 为准，否则会用旧内容把对面的编辑覆盖掉
  const tab = desktopTabs.value.find((t) => t.path === path)
  if (tab && !tab.db && !tab.binary && !tab.image && !tab.more) {
    const live = peekModelText(path)
    if (live != null && live !== tab.content) tab.content = live
  }
})

function baseName(path) {
  return path.split('/').pop() || path
}

// 当前标签是否有未保存改动
function isTabDirty(tab) {
  if (!tab) return false
  // 数据库标签的改动在数据库浏览器内部（待保存的单元格），由 dirty-change 上报
  if (tab.db) return !!tab.dirty
  // 分块懒加载还没拉完时只读预览，不算未保存改动
  if (tab.loading || tab.binary || tab.more) return false
  // 共享 model 时以 model 为准：同一文件开在另一个组里，本组缓存可能还没跟上
  const live = peekModelText(tab.path)
  if (live != null) return live !== tab.loadedContent
  return tab.content !== tab.loadedContent
}

function isTabOpen(path) {
  return desktopTabs.value.some((t) => t.path === path)
}

// 切换标签
function activateTab(path) {
  activeTabPath.value = path
}

// 面板页面点击运行记录标题时，打开文件并定位到执行行。
watch(
  () => [props.focusToken, props.focusLine, props.active, activeTab.value?.loading],
  () => {
    if (!singleMode.value) return
    const line = Number(props.focusLine) || 0
    if (!line || !props.active) return
    const token = Number(props.focusToken) || 0
    if (token !== lastRevealToken) {
      lastRevealToken = token
      pendingRevealLine = line
    }
    if (pendingRevealLine && !activeTab.value?.loading) {
      nextTick(() => applyPendingReveal())
    }
  },
  { immediate: true },
)

// ================= 实时预编译检查 =================
const DIC_CHECK_DEBOUNCE = 700
const DIC_CHECK_MAX_BYTES = 512 * 1024
let dicCheckTimer = 0
let dicCheckSeq = 0

// 当前可见编辑器的文件路径（单文件模式 / 手机端 / 桌面端标签）
function currentEditPath() {
  if (singleMode.value) return props.filePath || ''
  if (isMobile.value) return editPath.value
  return activeTabPath.value
}

// 只对 .n 词库做编译检查；.wn 是网页词库，不走词库编译
function isCheckableDic(path) {
  return !!path && isDicFile(path) && !path.toLowerCase().endsWith('.wn')
}

function contentOfPath(path) {
  const live = peekModelText(path)
  if (live != null) return live
  if (path === editPath.value && editVisible.value) return editContent.value
  const tab = desktopTabs.value.find((t) => t.path === path)
  return tab ? tab.content : null
}

// 诊断标注挂到文件对应的 model：桌面端是共享 model，手机端是编辑器自己的 model
function dicModel(path) {
  if (!path) return null
  const shared = peekModel(path)
  if (shared) return shared
  return path === editPath.value ? mobileMonaco.value?.getModel() || null : null
}

function applyDicMarkers(warnings) {
  const model = dicModel(currentEditPath())
  if (!model) return
  const maxLine = model.getLineCount()
  const markers = []
  for (const w of Array.isArray(warnings) ? warnings : []) {
    const line = Number(w?.line) || 0
    if (line < 1 || line > maxLine) continue
    markers.push({
      severity:
        w.level === 'error' ? monaco.MarkerSeverity.Error : monaco.MarkerSeverity.Warning,
      message: w.code ? `[${w.code}] ${w.text || ''}` : w.text || '',
      source: 'nebula',
      startLineNumber: line,
      startColumn: Math.max(1, Number(w.column) || 1),
      endLineNumber: line,
      endColumn: model.getLineMaxColumn(line),
    })
  }
  monaco.editor.setModelMarkers(model, 'nebula', markers)
}

// 编辑停顿后再检查，避免每次按键都编译整个词库包
function scheduleDicCheck(delay = DIC_CHECK_DEBOUNCE) {
  clearTimeout(dicCheckTimer)
  dicCheckTimer = setTimeout(runDicCheck, delay)
}

async function runDicCheck() {
  const path = currentEditPath()
  if (!isCheckableDic(path)) {
    applyDicMarkers([])
    return
  }
  // 分块懒加载期间内容不完整，不能拿半段源码做编译诊断
  if (path === editPath.value && editVisible.value && editMore.value) {
    applyDicMarkers([])
    return
  }
  const tab = desktopTabs.value.find((t) => t.path === path)
  if (tab?.more) {
    applyDicMarkers([])
    return
  }
  const content = contentOfPath(path)
  if (content == null || content.length > DIC_CHECK_MAX_BYTES) return
  const seq = ++dicCheckSeq
  try {
    const data = await apiPost({ type: 'dic_check', data: { path, content } })
    if (seq !== dicCheckSeq || path !== currentEditPath()) return
    applyDicMarkers(data?.warnings || [])
  } catch (e) {
    // 实时检查失败不打扰用户，下次输入会重试
  }
}

// 编辑器右键菜单 / 手机端「更多」里的格式化入口
function formatMobileEdit(content) {
  if (editMore.value) {
    ElMessage.info('大文件尚未加载完成，请先加载全部后再格式化')
    return null
  }
  return formatDic(editPath.value, content)
}

function formatActiveTab(content) {
  const tab = activeTab.value
  if (tab?.more) {
    ElMessage.info('大文件尚未加载完成，请先加载全部后再格式化')
    return null
  }
  return tab ? formatDic(tab.path, content) : null
}

watch(activeTabPath, () => scheduleDicCheck(150))
watch(editPath, () => {
  if (editVisible.value) scheduleDicCheck(150)
})
watch(editContent, () => {
  if (editVisible.value) scheduleDicCheck()
})
watch(
  () => activeTab.value?.content,
  () => {
    if (activeTab.value && !activeTab.value.db) scheduleDicCheck()
  },
)
watch(isMobile, () => scheduleDicCheck(150))

// 移除标签，活动标签关闭后优先切到右侧标签
function removeTabByPath(path) {
  const idx = desktopTabs.value.findIndex((t) => t.path === path)
  if (idx < 0) return
  if (activeTabPath.value === path) {
    const next = desktopTabs.value[idx + 1] || desktopTabs.value[idx - 1]
    activeTabPath.value = next ? next.path : ''
  }
  desktopTabs.value.splice(idx, 1)
}

// 编辑区共用一个标签页：打开新文件时替换当前标签内容
let tabLoadSeq = 0

async function openDesktopTab(rawPath) {
  // 数据库用主库路径当标签身份：点了 data.db-wal 也只会有一个 data.db 标签
  const isDb = isDbOpenable(rawPath)
  const path = isDb ? dbMainPath(rawPath) : rawPath
  if (isTabOpen(path)) {
    activateTab(path)
    return
  }
  const isImage = !isDb && isImageFile(path)
  let tab = desktopTabs.value[0]
  if (!tab) {
    desktopTabs.value.push({
      path: '',
      name: '',
      content: '',
      loadedContent: '',
      binary: false,
      db: false,
      dirty: false,
      image: false,
      imageSrc: '',
      imageError: '',
      zoom: 1,
      panX: 0,
      panY: 0,
      loading: true,
      saving: false,
      externalChanged: false,
      size: 0,
      next: 0,
      more: false,
      loadingMore: false,
    })
    tab = desktopTabs.value[0]
  }
  const seq = ++tabLoadSeq
  if (isTabDirty(tab)) {
    try {
      await ElMessageBox.confirm(
        `「${tab.name}」有未保存的修改，打开新文件将丢失改动。`,
        '未保存修改',
        { confirmButtonText: '继续打开', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return
    }
  }
  if (seq !== tabLoadSeq) return
  tab.path = path
  tab.name = baseName(path)
  // 同一个文件可能已经在另一个编辑器组打开（共享 model）：
  // 这里要是清空，会把那边没保存的改动一起冲掉，所以先沿用共享 model 的内容
  const liveText = peekModelText(path)
  tab.content = liveText != null ? liveText : ''
  tab.loadedContent = ''
  tab.binary = false
  tab.db = isDb
  tab.dirty = false
  tab.size = 0
  tab.next = 0
  tab.more = false
  tab.loadingMore = false
  if (isDb) {
    // 数据库不读文件内容：交给内嵌的数据库浏览器，切标签只 v-show 隐藏
    tab.image = false
    tab.imageSrc = ''
    tab.imageError = ''
    tab.loading = false
    tab.saving = false
    tab.externalChanged = false
    activeTabPath.value = path
    return
  }
  tab.image = isImage
  tab.imageSrc = ''
  tab.imageError = ''
  tab.zoom = 1
  tab.panX = 0
  tab.panY = 0
  tab.loading = true
  tab.saving = false
  tab.externalChanged = false
  activeTabPath.value = path
  try {
    if (isImage) {
      const data = await apiPost({ type: 'file_image', data: { path } })
      if (seq !== tabLoadSeq) return
      tab.imageSrc = `data:${data?.mime || 'application/octet-stream'};base64,${data?.data || ''}`
    } else {
      const res = await readEditFile(path, false, { offset: 0, limit: EDIT_CHUNK_BYTES })
      if (seq !== tabLoadSeq) return
      tab.binary = res.binary
      tab.size = res.size
      tab.next = res.next
      tab.more = res.more
      if (!res.binary) {
        if (res.more) {
          // 大文件只读懒加载预览，先不套本地草稿，等全部加载完再恢复
          tab.content = res.content
          tab.loadedContent = res.content
        } else {
          // 共享 model 里已有内容（另一个编辑器组打开着，可能还有未保存改动）就以它为准，
          // 磁盘读到的内容只当「已保存」基线，否则会把对面的编辑覆盖掉
          const live = peekModelText(path)
          tab.content = live != null && live !== '' ? live : applyFileDraft(path, res.content)
          tab.loadedContent = res.content
        }
      }
    }
  } catch (e) {
    if (seq !== tabLoadSeq) return
    console.error('读取文件失败:', e)
    if (isImage) {
      tab.imageError = e.message || '加载图片失败'
    } else {
      ElMessage.error('读取文件失败: ' + (e.message || '未知错误'))
      removeTabByPath(path)
    }
  } finally {
    if (seq === tabLoadSeq) {
      tab.loading = false
      // 读取期间按下的 F5 / 输出标签发来的运行请求，等内容到位后补跑一次
      if (tab.pendingRun) {
        tab.pendingRun = false
        runDesktopTab(tab)
      }
    }
  }
}

// 桌面端：加载下一段分块
async function loadMoreDesktopTab(tab) {
  if (!tab || !tab.more || tab.loadingMore || tab.loading || tab.binary) return false
  tab.loadingMore = true
  try {
    return await fetchNextChunk(tab)
  } catch (e) {
    console.error('加载文件分块失败:', e)
    ElMessage.error('加载文件失败: ' + (e.message || '未知错误'))
    return false
  } finally {
    tab.loadingMore = false
  }
}

// 桌面端：加载全部（超过阈值先提示内存占用）
async function loadAllDesktopTab(tab) {
  if (!tab) return false
  if (!tab.more || tab.loadingMore || tab.loading || tab.binary) return !tab.more && !tab.binary
  if (tab.size >= LOAD_ALL_CONFIRM_BYTES) {
    try {
      await ElMessageBox.confirm(
        `文件大小 ${formatSize(tab.size)}，全部加载到编辑器会占用较多内存，确定继续吗？`,
        '加载全部',
        { confirmButtonText: '加载全部', cancelButtonText: '取消', type: 'warning' },
      )
    } catch (e) {
      return false
    }
  }
  tab.loadingMore = true
  try {
    while (tab.more && desktopTabs.value.includes(tab)) {
      const ok = await fetchNextChunk(tab)
      if (!ok) break
    }
  } catch (e) {
    console.error('加载文件分块失败:', e)
    ElMessage.error('加载文件失败: ' + (e.message || '未知错误'))
  } finally {
    tab.loadingMore = false
  }
  return !tab.more && !tab.binary
}

// 单文件编辑模式：把未保存状态同步给顶部标签栏
watch(
  () => (singleMode.value ? isTabDirty(activeTab.value) : false),
  (dirty) => {
    if (singleMode.value) emit('dirty-change', dirty)
  },
)

// 桌面端输入时立即记录未保存草稿（不等组件更新周期）
function onDesktopEditorInput(content) {
  const tab = activeTab.value
  if (!tab || tab.more) return
  tab.content = content
  if (!isDicFile(tab.path) || tab.loading || tab.binary || tab.db || tab.image || tab.more) return
  if (content === tab.loadedContent) clearFileDraft(tab.path)
  else saveFileDraft(tab.path, content)
}

async function saveDesktopTab(tab) {
  if (!tab || tab.loading || tab.binary || tab.saving) return
  if (tab.more) {
    ElMessage.warning('大文件尚未加载完成，请先点击「加载全部」后再保存')
    return
  }
  tab.saving = true
  // 抓一份「这次写到磁盘的内容」：await 期间用户可能在另一个组继续输入，
  // 直接回头读 tab.content 会把没落盘的改动当成已保存基线
  const savedContent = tab.content
  try {
    const written = await writePathContent(tab.path, savedContent)
    if (written !== savedContent) applyModelText(tab.path, written)
    tab.loadedContent = written
    tab.content = written
    tab.externalChanged = false
    clearFileDraft(tab.path)
    // 同一文件可能同时开在另一个编辑器组里，广播一次让那边的「已保存」基线跟上，
    // 否则内容虽然同步了，另一边的未保存圆点还会一直亮着
    window.dispatchEvent(
      new CustomEvent(FILE_SAVED_EVENT, { detail: { path: tab.path, content: written } }),
    )
    ElMessage.success('文件已保存')
    refreshBoth()
  } catch (e) {
    console.error('保存文件失败:', e)
    ElMessage.error('保存文件失败: ' + (e.message || '未知错误'))
  } finally {
    tab.saving = false
  }
}

// 丢弃本地改动，用磁盘上的最新内容覆盖当前标签（大文件重新回到只读懒加载首块）
async function reloadDesktopTab(tab) {
  if (!tab) return
  try {
    const res = await readEditFile(tab.path, false, { offset: 0, limit: EDIT_CHUNK_BYTES })
    tab.binary = res.binary
    tab.size = res.size
    tab.next = res.next
    tab.more = res.more
    tab.loadingMore = false
    if (res.binary) {
      tab.externalChanged = false
      return
    }
    tab.content = res.content
    tab.loadedContent = res.content
    tab.externalChanged = false
    clearFileDraft(tab.path)
    // 共享 model 下这份内容会同步到另一个编辑器组，那边的基线也要跟着更新
    if (!res.more) {
      window.dispatchEvent(
        new CustomEvent(FILE_SAVED_EVENT, { detail: { path: tab.path, content: res.content } }),
      )
    }
    ElMessage.success('已重新加载文件')
  } catch (e) {
    ElMessage.error('重新加载失败: ' + (e.message || '未知错误'))
  }
}

// 关闭标签；有未保存改动时先确认
async function closeDesktopTab(tab) {
  if (!tab) return
  if (isTabDirty(tab)) {
    try {
      await ElMessageBox.confirm(`「${tab.name}」有未保存的修改，仍然关闭吗？`, '关闭标签页', {
        confirmButtonText: '关闭',
        cancelButtonText: '取消',
        type: 'warning',
      })
    } catch (e) {
      return
    }
  }
  clearFileDraft(tab.path)
  removeTabByPath(tab.path)
}

// 服务端推送内容变化后，按路径重读已打开的文件标签；有未保存改动时只标记，不覆盖输入。
async function reloadDesktopTabFromPush(tab) {
  // 隐藏的文件标签（HomeView 用 v-show 常驻）不再访问磁盘
  if (!props.active) return
  // 数据库 / 图片等标签有自己的实时刷新，不走文本重读；分块懒加载未完成时也不整文件重读
  if (!tab || tab.db || tab.image || tab.loading || tab.saving || tab.binary || tab.more) return
  const path = tab.path
  try {
    const { content, binary } = await readEditFile(path, true)
    if (!desktopTabs.value.includes(tab) || binary) return
    if (content === tab.loadedContent) {
      if (!isTabDirty(tab)) tab.externalChanged = false
      return
    }
    if (content === tab.content) {
      tab.loadedContent = content
      tab.externalChanged = false
      clearFileDraft(tab.path)
      return
    }
    // 共享 model 下「有没有未保存改动」要看 model 内容，不能看本组的 content：
    // 另一组正在编辑时本组的 content 也是新的，否则会把对面的编辑误判成外部修改
    const live = peekModelText(path)
    const dirty = live != null ? live !== tab.loadedContent : isTabDirty(tab)
    tab.loadedContent = content
    if (dirty) {
      tab.externalChanged = true
    } else {
      tab.content = content
      tab.externalChanged = false
      // 自动重载的内容会通过共享 model 出现在另一个编辑器组，基线要一起更新
      window.dispatchEvent(
        new CustomEvent(FILE_SAVED_EVENT, { detail: { path: tab.path, content } }),
      )
      ElMessage({ message: '文件已在外部更新，已自动重新加载', type: 'info', grouping: true })
    }
  } catch {
  }
}

// 删除 / 重命名后同步已打开的标签
function closeTabsUnder(path) {
  for (const tab of [...desktopTabs.value]) {
    if (tab.path === path || tab.path.startsWith(path + '/')) removeTabByPath(tab.path)
  }
}

function retargetTabs(oldPath, newPath) {
  for (const tab of desktopTabs.value) {
    if (tab.path === oldPath) {
      tab.path = newPath
      tab.name = baseName(newPath)
      if (activeTabPath.value === oldPath) activeTabPath.value = newPath
    } else if (tab.path.startsWith(oldPath + '/')) {
      const nextPath = newPath + tab.path.slice(oldPath.length)
      if (activeTabPath.value === tab.path) activeTabPath.value = nextPath
      tab.path = nextPath
    }
  }
}

const createVisible = ref(false)
const createName = ref('')
const creating = ref(false)

function openCreate() {
  createName.value = ''
  createVisible.value = true
}

async function saveCreate() {
  const name = createName.value.trim()
  if (!name) {
    ElMessage.error('请输入文件名')
    return
  }
  if (name.includes('/') || name.includes('\\')) {
    ElMessage.error('文件名不能包含路径分隔符')
    return
  }
  const dir = targetDir()
  const path = dir ? dir + '/' + name : name
  creating.value = true
  try {
    await apiPost({ type: 'file_create', data: { path, content: '' } })
    ElMessage.success('文件已创建')
    createVisible.value = false
    refreshBoth()
  } catch (e) {
    console.error('创建文件失败:', e)
    ElMessage.error('创建文件失败: ' + (e.message || '未知错误'))
  } finally {
    creating.value = false
  }
}

const mkdirVisible = ref(false)
const mkdirName = ref('')
const mkdirCreating = ref(false)

function openMkdir() {
  mkdirName.value = ''
  mkdirVisible.value = true
}

async function saveMkdir() {
  const name = mkdirName.value.trim()
  if (!name) {
    ElMessage.error('请输入文件夹名')
    return
  }
  if (name.includes('/') || name.includes('\\')) {
    ElMessage.error('文件夹名不能包含路径分隔符')
    return
  }
  const dir = targetDir()
  const path = dir ? dir + '/' + name : name
  mkdirCreating.value = true
  try {
    await apiPost({ type: 'file_mkdir', data: { path } })
    ElMessage.success('文件夹已创建')
    mkdirVisible.value = false
    refreshBoth()
  } catch (e) {
    console.error('创建文件夹失败:', e)
    ElMessage.error('创建文件夹失败: ' + (e.message || '未知错误'))
  } finally {
    mkdirCreating.value = false
  }
}

// “新建”下拉菜单选择处理
function onNewCommand(cmd) {
  if (cmd === 'file') openCreate()
  else if (cmd === 'dir') openMkdir()
  else if (cmd === 'upload') openUpload()
}

// ================= 删除文件/文件夹 =================
async function deleteFile(index, entry) {
  const label = entry.dir ? '文件夹' : '文件'
  const tip = entry.dir ? '其内部所有内容都会被删除，' : ''
  try {
    await ElMessageBox.confirm(`确定删除${label}「${entry.name}」吗？${tip}此操作不可恢复`, `删除${label}`, {
      confirmButtonText: '删除',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  try {
    await apiPost({ type: 'file_delete', data: { path: entry.path } })
    ElMessage.success('已删除')
    panes[index].selected = panes[index].selected.filter((p) => p !== entry.path)
    closeTabsUnder(entry.path)
    refreshBoth()
  } catch (e) {
    console.error(`删除${label}失败:`, e)
    ElMessage.error(`删除${label}失败: ` + (e.message || '未知错误'))
  }
}

// ================= 生成加密词库 =================
async function encryptDicFile(index, entry) {
  try {
    await apiPost({ type: 'dic_encrypt_file', data: { path: entry.path } })
    ElMessage.success('加密词库已生成')
    refreshBoth()
  } catch (e) {
    console.error('生成加密词库失败:', e)
    ElMessage.error('生成加密词库失败: ' + (e.message || '未知错误'))
  }
}

const publishVisible = ref(false)
const publishPath = ref('')
const publishName = ref('')
const publishPrice = ref(0)
const publishDesc = ref('')
const publishAuthor = ref('')
const publishIntro = ref('')
const publishCover = ref('')
const publishAvatar = ref('')
const publishCoverSrc = ref('')
const publishAvatarSrc = ref('')
const publishing = ref(false)

watch([publishCover, publishAvatar], async ([cover, avatar]) => {
  const [coverSrc, avatarSrc] = await Promise.all([
    resolveImageSrc(cover),
    resolveImageSrc(avatar),
  ])
  if (publishCover.value !== cover || publishAvatar.value !== avatar) return
  publishCoverSrc.value = coverSrc
  publishAvatarSrc.value = avatarSrc
})

// 打开「发布词库」弹窗（以文件名预填名称，再按词库信息覆盖；读不到就保持默认）
function openPublishDialog(entry) {
  publishPath.value = entry.path
  publishName.value = entry.name.replace(/\.n$/i, '')
  publishPrice.value = 0
  publishDesc.value = ''
  publishAuthor.value = ''
  publishIntro.value = ''
  publishCover.value = ''
  publishAvatar.value = ''
  publishCoverSrc.value = ''
  publishAvatarSrc.value = ''
  publishVisible.value = true
  getDicInfo(entry.path, entry.mtime).then((info) => {
    if (!info || publishPath.value !== entry.path) return
    if (info.name) publishName.value = info.name
    if (info.desc) publishDesc.value = info.desc
    if (info.author) publishAuthor.value = info.author
    if (info.intro) publishIntro.value = info.intro
    if (info.cover) publishCover.value = info.cover
    if (info.avatar) publishAvatar.value = info.avatar
    if (info.price !== '') {
      const price = Number(info.price)
      if (Number.isInteger(price) && price >= 0) publishPrice.value = price
    }
  })
}

// 发布词库到商城：文件已在服务端，交由后端读取内容后落盘
async function publishDic() {
  const price = Number(publishPrice.value) || 0
  if (!Number.isInteger(price) || price < 0) {
    ElMessage.error('价格必须是不小于 0 的整数')
    return
  }
  publishing.value = true
  try {
    const res = await apiPost(
      {
        type: 'cloud_shop_publish',
        data: {
          path: publishPath.value,
          args: [
            publishName.value.trim(),
            String(price),
            publishDesc.value.trim(),
            publishAuthor.value.trim(),
            publishIntro.value.trim(),
            publishCover.value.trim(),
            publishAvatar.value.trim(),
          ],
        },
      },
      { noRetry: true },
    )
    ElMessage.success(res?.result || '发布成功')
    publishVisible.value = false
  } catch (e) {
    console.error('发布词库失败:', e)
    ElMessage.error('发布词库失败: ' + (e.message || '未知错误'))
  } finally {
    publishing.value = false
  }
}

const fileInput = ref(null)

function openUpload() {
  fileInput.value?.click()
}

const uploadProgress = ref(null)

// 上传单个文件，返回是否成功（用户取消覆盖返回 false，不中断批量上传）
async function uploadFile(file, onProgress) {
  try {
    const dir = targetDir()
    const targetPath = dir ? dir + '/' + file.name : file.name
    const exists = dir === cur().dir && cur().entries.some((e) => !e.dir && e.name === file.name)
    if (exists) {
      try {
        await ElMessageBox.confirm(`文件「${file.name}」已存在，是否覆盖？`, '上传文件', {
          confirmButtonText: '覆盖',
          cancelButtonText: '取消',
          type: 'warning',
        })
      } catch (e) {
        return false
      }
    }
    await uploadFileTo(file, dir, onProgress)
    return true
  } catch (e) {
    console.error(`上传 ${file.name} 失败:`, e)
    ElMessage.error(`上传 ${file.name} 失败: ` + (e.message || '未知错误'))
    return false
  }
}

// 批量上传文件
async function uploadFiles(files) {
  const list = Array.from(files || [])
  if (!list.length) return
  let success = 0
  try {
    for (const file of list) {
      uploadProgress.value = { fileName: file.name, percent: 0 }
      const ok = await uploadFile(file, (p) => {
        uploadProgress.value = { fileName: file.name, percent: p }
      })
      if (ok) success++
    }
    if (success > 0) {
      ElMessage.success(`上传成功 ${success} 个文件`)
      refreshBoth()
    }
  } finally {
    uploadProgress.value = null
  }
}

// 点击上传按钮触发的文件选择
async function onFileChange(event) {
  const files = event.target.files
  await uploadFiles(files)
  event.target.value = ''
}

// ================= 重命名 =================
async function renameEntry(index, entry) {
  let value
  try {
    ;({ value } = await ElMessageBox.prompt('请输入新的名称', '重命名', {
      confirmButtonText: '确定',
      cancelButtonText: '取消',
      inputValue: entry.name,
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
  if (!newName || newName === entry.name) return
  try {
    await apiPost({ type: 'file_rename', data: { path: entry.path, newName } })
    ElMessage.success('重命名成功')
    const newPath = entry.path.includes('/')
      ? entry.path.slice(0, entry.path.lastIndexOf('/')) + '/' + newName
      : newName
    retargetTabs(entry.path, newPath)
    panes[index].selected = panes[index].selected.filter((p) => p !== entry.path)
    if (clipboard.value) {
      clipboard.value = { ...clipboard.value, paths: clipboard.value.paths.filter((p) => p !== entry.path) }
      if (!clipboard.value.paths.length) clipboard.value = null
    }
    refreshBoth()
  } catch (e) {
    console.error('重命名失败:', e)
    ElMessage.error('重命名失败: ' + (e.message || '未知错误'))
  }
}

const clipboard = ref(null)
const pasting = ref(false)

function exitSelectMode(index = activePane.value) {
  const p = panes[index]
  p.selectMode = false
  p.selected = []
}

function isSelected(index, path) {
  return panes[index].selected.includes(path)
}

function toggleSelect(index, entry) {
  const p = panes[index]
  const idx = p.selected.indexOf(entry.path)
  if (idx >= 0) {
    p.selected.splice(idx, 1)
  } else {
    p.selected.push(entry.path)
  }
}

watch(
  () => panes.map((p) => p.selected.length),
  (lengths) => {
    lengths.forEach((len, i) => {
      if (len === 0 && panes[i].selectMode) {
        panes[i].selectMode = false
      }
    })
  }
)

const allSelected = computed(() =>
  panes.map((p) => {
    const v = p.entries.slice(0, p.visibleCount)
    return v.length > 0 && p.selected.length === v.length
  })
)

function toggleSelectAll(index = activePane.value) {
  const p = panes[index]
  if (allSelected.value[index]) {
    p.selected = []
  } else {
    p.selected = p.entries.slice(0, p.visibleCount).map((e) => e.path)
  }
}

function copySelection() {
  const p = cur()
  if (!p.selected.length) {
    ElMessage.warning('请先选择文件')
    return
  }
  clipboard.value = { mode: 'copy', paths: [...p.selected] }
  ElMessage.success(`已复制 ${p.selected.length} 项`)
}

function cutSelection() {
  const p = cur()
  if (!p.selected.length) {
    ElMessage.warning('请先选择文件')
    return
  }
  clipboard.value = { mode: 'cut', paths: [...p.selected] }
  ElMessage.success(`已剪切 ${p.selected.length} 项`)
}

// 电脑端右键：复制 / 剪切单个条目
function copyEntry(entry) {
  clipboard.value = { mode: 'copy', paths: [entry.path] }
  ElMessage.success(`已复制「${entry.name}」`)
}

function cutEntry(entry) {
  clipboard.value = { mode: 'cut', paths: [entry.path] }
  ElMessage.success(`已剪切「${entry.name}」`)
}

// 复制条目路径：relative 为真复制工作区相对路径，否则复制磁盘绝对路径。
async function copyEntryPath(entry, relative) {
  const text = relative ? entry.path || '' : entry.abs || ''
  if (!text) {
    ElMessage.error(relative ? '相对路径为空' : '无法获取绝对路径')
    return
  }
  const ok = await copyTextToClipboard(text)
  if (!ok) {
    ElMessage.error('复制失败')
    return
  }
  ElMessage.success(relative ? '已复制相对路径' : '已复制路径')
}

async function pasteSelection() {
  if (!clipboard.value || !clipboard.value.paths.length) {
    ElMessage.warning('剪贴板为空')
    return
  }
  const type = clipboard.value.mode === 'cut' ? 'file_move' : 'file_copy'
  pasting.value = true
  try {
    await apiPost({ type, data: { paths: clipboard.value.paths, target: targetDir() } })
    ElMessage.success('粘贴成功')
    if (clipboard.value.mode === 'cut') {
      clipboard.value = null
    }
    refreshBoth()
  } catch (e) {
    console.error('粘贴失败:', e)
    ElMessage.error('粘贴失败: ' + (e.message || '未知错误'))
  } finally {
    pasting.value = false
  }
}

// 批量删除选中的文件/文件夹
async function deleteSelected() {
  const p = cur()
  const paths = [...p.selected]
  if (!paths.length) return
  try {
    await ElMessageBox.confirm(`确定删除选中的 ${paths.length} 项吗？此操作不可恢复`, '批量删除', {
      confirmButtonText: '删除',
      cancelButtonText: '取消',
      type: 'warning',
    })
  } catch (e) {
    return
  }
  let ok = 0
  for (const path of paths) {
    try {
      await apiPost({ type: 'file_delete', data: { path } })
      closeTabsUnder(path)
      ok++
    } catch (e) {
      console.error(`删除 ${path} 失败:`, e)
      ElMessage.error(`删除 ${path} 失败: ` + (e.message || '未知错误'))
    }
  }
  if (ok > 0) {
    ElMessage.success(`已删除 ${ok} 项`)
    p.selected = []
    refreshBoth()
  }
}

// ================= 格式化 =================
function formatSize(bytes) {
  if (bytes == null) return '-'
  if (bytes < 1024) return bytes + ' B'
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + ' KB'
  return (bytes / 1024 / 1024).toFixed(2) + ' MB'
}

function formatTime(sec) {
  if (!sec) return '-'
  const d = new Date(sec * 1000)
  const pad = (n) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

// 同一文件开在多个编辑器组里时，任一处的保存要同步「已保存」基线，
// 否则内容同步了但另一边的未保存圆点还亮着
const FILE_SAVED_EVENT = 'nebula:file-saved'

function onFileSavedElsewhere(e) {
  const { path, content } = e.detail || {}
  if (!path) return
  // 只更新「磁盘基线」，不动 content：model 里可能已经有更新的一笔输入
  for (const t of desktopTabs.value) {
    if (t.path === path && !t.more) t.loadedContent = content
  }
  if (editPath.value === path && !editMore.value) editLoadedContent.value = content
}

// ===== 外部文件变化推送：内容变化按路径重载已打开的文件 =====
let offFilePush = null
let pushReloadTimer = null
let pushReloading = false
let pushReloadPaths = new Set()

function normalizePushPath(path) {
  return String(path || '').replace(/\\/g, '/').replace(/^\.\//, '').replace(/^\/+/, '')
}

function queuePushReload(paths) {
  for (const p of paths) {
    const rel = normalizePushPath(p)
    if (rel) pushReloadPaths.add(rel)
  }
  if (!pushReloadPaths.size || pushReloadTimer) return
  pushReloadTimer = setTimeout(flushPushReload, 80)
}

async function flushPushReload() {
  pushReloadTimer = null
  if (pushReloading) {
    pushReloadTimer = setTimeout(flushPushReload, 80)
    return
  }
  // 隐藏的标签页先攒着，切回来再读盘
  if (!props.active) return
  const paths = pushReloadPaths
  pushReloadPaths = new Set()
  if (!paths.size) return
  pushReloading = true
  try {
    const currentEdit = editPath.value
    if (editVisible.value && currentEdit && paths.has(normalizePushPath(currentEdit))) {
      await reloadEditFromPush()
    }
    for (const tab of [...desktopTabs.value]) {
      if (paths.has(normalizePushPath(tab.path))) await reloadDesktopTabFromPush(tab)
    }
  } finally {
    pushReloading = false
  }
  if (pushReloadPaths.size) queuePushReload([])
}

function onFilePush(msg) {
  if (!msg || msg.type !== 'file_changed') return
  const modified = Array.isArray(msg.data?.modified) ? msg.data.modified : []
  if (modified.length) queuePushReload(modified)
}

// 单文件模式：标签第一次激活时才读文件，恢复多个标签时不会把所有文件一次性读进内存
let singleFileLoaded = false
function openSingleFileIfNeeded() {
  if (!singleMode.value || singleFileLoaded) return
  singleFileLoaded = true
  // 单文件编辑器模式兜底：数据库文件不能按文本读，落到数据库浏览器。
  // （HomeView 的 openFile 已经分流，这里防的是旧工作区状态等旁路）
  if (isDbOpenable(props.filePath)) openDbBrowser(dbMainPath(props.filePath))
  else openDesktopTab(props.filePath)
}

// 切回可见标签时补加载内容，并补上隐藏期间攒下的变化
watch(() => props.active, (active) => {
  if (!active) return
  if (singleMode.value) openSingleFileIfNeeded()
  if (pushReloadPaths.size) queuePushReload([])
})

onMounted(() => {
  loadPanelPrefs()
  offFilePush = onPush(onFilePush)
  window.addEventListener(FILE_SAVED_EVENT, onFileSavedElsewhere)
  if (singleMode.value) {
    if (props.active) openSingleFileIfNeeded()
  } else {
    loadEntries(false, 0)
    if (isMobile.value) loadEntries(false, 1)
    window.addEventListener('popstate', onEditPopState)
  }
})

// 电脑端 ↔ 手机端切换：电脑端固定用左侧单栏，手机端补齐第二栏
watch(isMobile, (mobile) => {
  if (mobile) {
    if (!panes[1].entries.length && !panes[1].loading) loadEntries(false, 1)
  } else {
    activePane.value = 0
    exitSelectMode(0)
  }
})

onBeforeUnmount(() => {
  window.removeEventListener(FILE_SAVED_EVENT, onFileSavedElsewhere)
  if (offFilePush) {
    offFilePush()
    offFilePush = null
  }
  if (pushReloadTimer) {
    clearTimeout(pushReloadTimer)
    pushReloadTimer = null
  }
  pushReloadPaths.clear()
  for (const d of bpListeners) {
    try {
      d.dispose()
    } catch (e) {
      // 编辑器已销毁，忽略。
    }
  }
  bpListeners = []
  debugEditor = null
  window.removeEventListener('popstate', onEditPopState)
  cancelLongPress()
  loadMoreObservers.forEach((o) => o && o.disconnect())
  document.removeEventListener('click', onDocumentClick)
  document.removeEventListener('mousemove', onPanelMouseMove)
  document.removeEventListener('mouseup', onPanelMouseUp)
  document.removeEventListener('mousemove', onRowMouseMove)
  document.removeEventListener('mouseup', onRowMouseUp)
  document.removeEventListener('mousemove', onPreviewDragMove)
  document.removeEventListener('mouseup', onPreviewDragEnd)
  document.removeEventListener('keydown', onImageKeydown)
  document.removeEventListener('mousemove', onImageDragMove)
  document.removeEventListener('mouseup', onImageDragEnd)
  document.removeEventListener('mousemove', onPanelResizeMove)
  document.removeEventListener('mouseup', endPanelResize)
  document.body.classList.remove('fm-panel-resizing')
})

watch(hasMore, async (vals) => {
  for (let i = 0; i < 2; i++) {
    if (vals[i]) {
      await nextTick()
      setupLoadMoreObserver(i)
    } else if (loadMoreObservers[i]) {
      loadMoreObservers[i].disconnect()
      loadMoreObservers[i] = null
    }
  }
})
</script>

<template>
  <div class="page">
    <Transition name="fm-switch" mode="out-in">
      <div key="fm-views" class="fm-views">
      <div v-if="isMobile" key="fm-body" class="fm-body">
      <div class="fm-topbar">
        <button
          v-if="editVisible"
          class="fm-topbar-btn"
          title="打开的文件"
          @click="editTabsVisible = true"
        >
          <ElIcon><Menu /></ElIcon>
        </button>
        <button
          v-if="editVisible && isDicFile(editPath)"
          class="fm-topbar-btn"
          title="运行"
          :disabled="editBinary || editLoading || runLoading"
          @click="runCurrentFile"
        >
          <ElIcon :class="{ 'is-loading': runLoading }">
            <Loading v-if="runLoading" />
            <VideoPlay v-else />
          </ElIcon>
        </button>
        <button
          v-if="!editVisible"
          class="fm-topbar-btn"
          title="打开其他页面"
          @click="openAppNav"
        >
          <ElIcon><Menu /></ElIcon>
        </button>
        <button
          v-if="!editVisible && editTabs.length"
          class="fm-topbar-btn"
          title="打开的文件"
          @click="editTabsVisible = true"
        >
          <ElIcon><Files /></ElIcon>
        </button>
        <div class="fm-topbar-title">
          <template v-if="editVisible">{{ editPath }}</template>
          <div v-else class="fm-topbar-crumbs">
            <template v-for="(seg, i) in breadcrumbs" :key="seg.path">
              <span v-if="i > 0" class="crumb-sep">/</span>
              <a
                v-if="i < breadcrumbs.length - 1"
                class="crumb-link"
                @click="goTo(activePane, seg.path)"
              >{{ seg.name }}</a>
              <span v-else class="crumb-current">{{ seg.name }}</span>
            </template>
          </div>
        </div>
        <div class="fm-topbar-actions">
          <template v-if="editVisible">
            <ElDropdown trigger="click" @command="onEditCommand">
              <ElButton :icon="MoreFilled" text title="更多" />
              <template #dropdown>
                <ElDropdownMenu>
                  <ElDropdownItem command="save" :disabled="editBinary || editLoading || editMore">
                    保存文件
                  </ElDropdownItem>
                  <ElDropdownItem
                    command="format"
                    :disabled="editBinary || editLoading || editMore || !isDicFile(editPath)"
                  >
                    格式化词库
                  </ElDropdownItem>
                </ElDropdownMenu>
              </template>
            </ElDropdown>
          </template>
          <template v-else>
            <ElDropdown trigger="click" @command="onNewCommand">
              <ElButton :icon="Plus" text title="新建" />
              <template #dropdown>
                <ElDropdownMenu>
                  <ElDropdownItem command="file">新建文件</ElDropdownItem>
                  <ElDropdownItem command="dir">新建文件夹</ElDropdownItem>
                  <ElDropdownItem command="upload" divided>上传文件</ElDropdownItem>
                </ElDropdownMenu>
              </template>
            </ElDropdown>
            <ElDropdown trigger="click" @command="onMoreCommand">
              <ElButton :icon="MoreFilled" text title="更多" />
              <template #dropdown>
                <ElDropdownMenu>
                  <ElDropdownItem command="search" :icon="Search">搜索</ElDropdownItem>
                </ElDropdownMenu>
              </template>
            </ElDropdown>
          </template>
        </div>
      </div>

    <template v-if="!editVisible">
    <div v-if="uploadProgress" class="upload-progress">
      <span class="upload-progress-name">{{ uploadProgress.fileName }}</span>
      <ElProgress
        :percentage="uploadProgress.percent"
        :stroke-width="8"
        class="upload-progress-bar"
      />
    </div>

    <div v-if="clipboard || panes[activePane].selectMode" class="action-bar">
      <template v-if="!panes[activePane].selectMode">
        <ElButton v-if="clipboard" size="small" :loading="pasting" @click="pasteSelection">粘贴</ElButton>
        <span v-if="clipboard" class="clip-tip">
          剪贴板：{{ clipboard.mode === 'cut' ? '剪切' : '复制' }} {{ clipboard.paths.length }} 项
        </span>
      </template>
      <template v-else>
        <ElButton size="small" @click="toggleSelectAll()">{{ allSelected[activePane] ? '取消全选' : '全选' }}</ElButton>
        <span v-if="panes[activePane].selected.length" class="sel-count">已选 {{ panes[activePane].selected.length }} 项</span>
        <ElButton v-if="panes[activePane].selected.length" size="small" @click="copySelection">复制</ElButton>
        <ElButton v-if="panes[activePane].selected.length" size="small" @click="cutSelection">剪切</ElButton>
        <ElButton v-if="panes[activePane].selected.length" size="small" type="danger" @click="deleteSelected">删除</ElButton>
        <ElButton size="small" type="primary" @click="exitSelectMode()">完成</ElButton>
      </template>
    </div>

    <div class="panes">
      <div
        v-for="(p, i) in panes"
        :key="i"
        v-loading="p.loading"
        class="file-panel"
        :class="{ 'is-active': activePane === i }"
        @mousedown="onPanelMouseDown($event, i)"
        @touchstart.passive="onPanelTouchStart($event, i)"
        @touchmove="onPanelTouchMove($event, i)"
        @touchend="onPanelTouchEnd(i)"
      >
        <div class="pull-indicator" :style="{ height: p.pullDistance + 'px' }">
          <span v-if="p.pullState === 'loading'">刷新中...</span>
          <span v-else-if="p.pullState === 'ready'">释放刷新</span>
          <span v-else>下拉刷新</span>
        </div>
        <div
          :key="p.navKey"
          class="file-panel-body"
          :class="p.navAnim ? `nav-${p.navAnim}` : ''"
        >
          <template v-if="p.entries.length">
            <div
              v-for="e in p.entries.slice(0, p.visibleCount)"
              :key="e.path"
              class="file-row"
              :class="{ 'is-selected': isSelected(i, e.path) }"
              :style="rowStyle(i, e.path)"
              @click="onRowClick($event, e, i)"
              @contextmenu.prevent="onRowContextMenu($event, e, i)"
              @mousedown="onRowMouseDown($event, e, i)"
              @touchstart.passive="onRowTouchStart($event, e, i)"
              @touchend="onRowTouchEnd"
              @touchcancel="onRowTouchEnd"
              @touchmove.passive="onRowTouchMove($event)"
            >
              <div class="file-icon">
                <img v-if="!e.dir && (e.avatarSrc || e.coverSrc)" :src="e.avatarSrc || e.coverSrc" alt="" />
                <ElIcon
                  v-else
                  :size="18"
                  :color="fileIconColor(e)"
                >
                  <Folder v-if="e.dir" />
                  <Document v-else />
                </ElIcon>
              </div>
              <div class="file-info">
                <div class="file-name">
                  <ElIcon v-if="e.locked" class="file-lock-icon" title="已锁定"><Lock /></ElIcon>
                  {{ e.name }}
                </div>
                <div class="file-meta">
                  {{ formatTime(e.mtime) }}<span v-if="!e.dir">&nbsp;{{ formatSize(e.size) }}</span>
                </div>
              </div>
            </div>
          </template>
          <ElEmpty v-else-if="!p.loading" description="该目录为空" />
          <div v-if="hasMore[i]" :ref="(el) => (loadMoreEls[i] = el)" class="load-more">
            <ElButton size="small" text :loading="p.loading" @click="loadMore(i)">加载更多</ElButton>
          </div>
        </div>
      </div>
    </div>
    </template>

    <div v-else class="fm-edit-view">
      <div v-if="editLoading" v-loading="true" class="edit-loading"></div>
      <template v-else>
        <ElAlert
          v-if="editBinary"
          type="warning"
          :closable="false"
          show-icon
          title="该文件为二进制文件，不支持在线编辑"
          class="edit-alert"
        />
        <ElAlert
          v-else-if="editExternalChanged"
          type="warning"
          :closable="false"
          show-icon
          class="edit-alert"
        >
          <span>该文件已在外部被修改，当前编辑内容存在未保存改动。</span>
          <ElButton link type="primary" size="small" @click="reloadEditFromDisk">重新加载</ElButton>
        </ElAlert>
        <ElAlert
          v-else-if="editMore"
          type="info"
          :closable="false"
          show-icon
          class="edit-alert"
        >
          <div class="fm-lazy-bar">
            <span class="fm-lazy-text">
              文件较大（{{ formatSize(editSize) }}），已懒加载前 {{ formatSize(editNext) }}，加载全部后可编辑
            </span>
            <div class="fm-lazy-actions">
              <ElButton size="small" :loading="editLoadingMore" @click="loadMoreCurrentEdit">加载下一段</ElButton>
              <ElButton size="small" type="primary" :loading="editLoadingMore" @click="loadAllCurrentEdit">加载全部</ElButton>
            </div>
          </div>
        </ElAlert>
        <div v-if="!editBinary" class="fm-edit-monaco">
          <MonacoEditor
            ref="mobileMonaco"
            :model-value="editContent"
            :language="editLanguage"
            :save="saveEdit"
            :format="formatMobileEdit"
            :read-only="editMore"
            @update:model-value="onMobileEditorInput"
          />
        </div>
      </template>
    </div>

      <!-- 手机端运行输出：与文件编辑标签同一套底部面板 -->
      <div v-if="editVisible && ideDebug.panelOpen" class="fm-debug-panel">
        <RunOutputPanel
          v-model:tab="ideDebug.panelTab"
          :path="ideDebug.path"
          :output="ideDebug.output"
          :segments="ideDebug.segments"
          :problems="ideDebug.problems"
          :session="ideDebug.session"
          :line="ideDebug.line"
          closable
          @run="runShortcut"
          @close="closePanel"
        />
      </div>

      <ElDrawer
        v-model="editTabsVisible"
        direction="ltr"
        size="240px"
        :with-header="false"
        :z-index="2100"
      >
        <div class="fm-tabs-drawer">
          <div class="fm-tabs-drawer-head">打开的文件</div>
          <div
            v-for="tab in editTabs"
            :key="tab.path"
            class="fm-tabs-drawer-item"
            :class="{ 'is-active': editVisible && tab.path === editPath }"
            :title="tab.path"
            @click="selectEditTab(tab.path)"
          >
            <ElIcon class="fm-tabs-drawer-icon"><Document /></ElIcon>
            <span class="fm-tabs-drawer-name">{{ baseName(tab.path) }}</span>
            <span v-if="isTabDirty(tab)" class="fm-tabs-drawer-dot"></span>
            <button class="fm-tabs-drawer-close" title="关闭" @click.stop="closeEditTab(tab)">
              <ElIcon><Close /></ElIcon>
            </button>
          </div>
          <div v-if="!editTabs.length" class="fm-tabs-drawer-empty">没有打开的文件</div>
          <button class="fm-tabs-drawer-back" @click="showFileList">
            <ElIcon><Files /></ElIcon>
            <span>资源管理器</span>
          </button>
        </div>
      </ElDrawer>
      </div>

      <div v-else key="fm-desktop" class="fm-desktop">
        <section class="fm-main">
          <div class="fm-editor-area">
            <template v-if="activeTab">
              <!-- 数据库标签：内嵌在编辑区里，和文件标签共用同一套标签栏。
                   key 用路径：单标签区复用同一个位置，换库时必须重建组件 -->
              <DbBrowser
                v-if="activeTab.db"
                :key="activeTab.path"
                :path="activeTab.path"
                embedded
                @dirty-change="(dirty) => (activeTab.dirty = dirty)"
              />
              <div v-else-if="activeTab.loading" v-loading="true" class="fm-editor-loading"></div>
              <template v-else-if="activeTab.image">
                <ElEmpty v-if="activeTab.imageError" :description="activeTab.imageError" />
                <div v-else class="fm-image-view" @wheel.prevent="onPreviewWheel" @mousedown="onPreviewMouseDown">
                  <img
                    :src="activeTab.imageSrc"
                    :alt="activeTab.name"
                    class="fm-image-preview"
                    :style="{ transform: `translate(${activeTab.panX || 0}px, ${activeTab.panY || 0}px) scale(${activeTab.zoom || 1})` }"
                  />
                </div>
              </template>
              <template v-else>
                <ElAlert
                  v-if="activeTab.binary"
                  type="warning"
                  :closable="false"
                  show-icon
                  title="该文件为二进制文件，不支持在线编辑"
                  class="edit-alert fm-editor-alert"
                />
                <ElAlert
                  v-else-if="activeTab.externalChanged"
                  type="warning"
                  :closable="false"
                  show-icon
                  class="edit-alert fm-editor-alert"
                >
                  <span>该文件已在外部被修改，当前编辑内容存在未保存改动。</span>
                  <ElButton link type="primary" size="small" @click="reloadDesktopTab(activeTab)">重新加载</ElButton>
                </ElAlert>
                <ElAlert
                  v-else-if="activeTab.more"
                  type="info"
                  :closable="false"
                  show-icon
                  class="edit-alert fm-editor-alert"
                >
                  <div class="fm-lazy-bar">
                    <span class="fm-lazy-text">
                      文件较大（{{ formatSize(activeTab.size) }}），已懒加载前 {{ formatSize(activeTab.next) }}，加载全部后可编辑
                    </span>
                    <div class="fm-lazy-actions">
                      <ElButton size="small" :loading="activeTab.loadingMore" @click="loadMoreDesktopTab(activeTab)">加载下一段</ElButton>
                      <ElButton size="small" type="primary" :loading="activeTab.loadingMore" @click="loadAllDesktopTab(activeTab)">加载全部</ElButton>
                    </div>
                  </div>
                </ElAlert>
                <div v-if="!activeTab.binary" class="fm-editor-monaco">
                  <MonacoEditor
                    ref="monacoRef"
                    :model-value="activeTab.content"
                    :language="detectLanguage(activeTab.path)"
                    :model-path="activeTab.more ? '' : activeTab.path"
                    :read-only="activeTab.more"
                    :save="() => saveDesktopTab(activeTab)"
                    :format="formatActiveTab"
                    @update:model-value="onDesktopEditorInput"
                    @ready="onEditorReady"
                  />
                </div>
              </template>
            </template>
            <ElEmpty v-else description="从左侧选择文件开始编辑" />
          </div>
          <div
            v-if="ideDebug.panelOpen"
            ref="panelEl"
            class="fm-debug-panel"
            :style="{ height: panelHeight + 'px' }"
          >
            <div
              class="fm-debug-resizer"
              title="拖动调整输出面板高度"
              @mousedown="startPanelResize"
            ></div>
            <RunOutputPanel
              v-model:tab="ideDebug.panelTab"
              :path="ideDebug.path"
              :output="ideDebug.output"
              :segments="ideDebug.segments"
              :problems="ideDebug.problems"
              :session="ideDebug.session"
              :line="ideDebug.line"
              draggable
              closable
              @run="runShortcut"
              @close="closePanel"
            />
          </div>
        </section>
      </div>

    <Teleport to="body">
      <div v-if="imageVisible" class="image-viewer-mask">
        <div class="image-viewer-toolbar">
          <span class="image-viewer-title">{{ imagePath }}</span>
          <div class="image-viewer-actions">
            <ElButton size="small" @click="zoomImage(1.25)">放大</ElButton>
            <ElButton size="small" @click="zoomImage(0.8)">缩小</ElButton>
            <ElButton size="small" @click="resetImageView">重置</ElButton>
            <ElButton size="small" type="primary" @click="closeImageViewer">关闭</ElButton>
          </div>
        </div>
        <div
          v-loading="imageLoading"
          class="image-viewer-body"
          :class="{ 'is-dragging': isDragging }"
          @wheel.prevent="onImageWheel"
          @mousedown="onImageMouseDown"
        >
          <img
            v-if="imageUrl"
            :src="imageUrl"
            class="image-preview"
            :style="imageStyle"
            alt="图片预览"
            draggable="false"
          />
          <div v-else-if="imageError" class="image-error">{{ imageError }}</div>
        </div>
      </div>
    </Teleport>

    <DbBrowser v-if="dbVisible" :path="dbPath" @close="dbVisible = false" />

    <ElDialog
      v-model="createVisible"
      title="新建文件"
      :width="isMobile ? '94%' : 420"
      destroy-on-close
    >
      <ElInput
        v-model="createName"
        placeholder="输入文件名，如 example.txt"
        size="small"
        @keyup.enter="saveCreate"
      />
      <template #footer>
        <ElButton @click="createVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="creating" @click="saveCreate">创建</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="mkdirVisible"
      title="新建文件夹"
      :width="isMobile ? '94%' : 420"
      destroy-on-close
    >
      <ElInput
        v-model="mkdirName"
        placeholder="输入文件夹名，如 backup"
        size="small"
        @keyup.enter="saveMkdir"
      />
      <template #footer>
        <ElButton @click="mkdirVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="mkdirCreating" @click="saveMkdir">创建</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="searchVisible"
      title="搜索"
      :width="isMobile ? '94%' : 560"
      destroy-on-close
    >
      <div class="search-box">
        <ElInput
          v-model="searchKeyword"
          placeholder="搜索当前目录下的文件或文件夹"
          clearable
          :prefix-icon="Search"
          @keyup.enter="runSearch"
        />
        <div class="search-options">
          <ElCheckbox v-model="searchDeep">深度搜索（递归子目录）</ElCheckbox>
          <ElCheckbox v-model="searchRegex">正则匹配</ElCheckbox>
        </div>
      </div>
      <div v-loading="searchLoading" class="search-result">
        <template v-if="searchExecuted">
          <ElEmpty v-if="!searchResults.length" description="未找到匹配的项" />
          <div v-else class="search-list">
            <div
              v-for="e in searchResults"
              :key="e.path"
              class="search-row"
              @click="onSearchResultClick(e)"
            >
              <div class="search-row-icon">
                <ElIcon :size="16" :color="fileIconColor(e)">
                  <Folder v-if="e.dir" />
                  <Document v-else />
                </ElIcon>
              </div>
              <div class="search-row-info">
                <div class="search-row-name">{{ e.name }}</div>
                <div class="search-row-path">{{ e.path }}</div>
              </div>
              <div v-if="!e.dir" class="search-row-size">{{ formatSize(e.size) }}</div>
            </div>
          </div>
        </template>
      </div>
      <template #footer>
        <ElButton @click="searchVisible = false">关闭</ElButton>
        <ElButton type="primary" :loading="searchLoading" @click="runSearch">搜索</ElButton>
      </template>
    </ElDialog>

    <ElDialog
      v-model="publishVisible"
      title="发布词库"
      :width="isMobile ? '94%' : 420"
      destroy-on-close
    >
      <div class="publish-preview">
        <div class="dic-card">
          <div
            class="dic-card-cover"
            :class="{ 'is-empty': !publishCoverSrc }"
            :style="publishCoverSrc ? { backgroundImage: `url(${publishCoverSrc})` } : null"
          >
            <div class="dic-card-avatar">
              <img v-if="publishAvatarSrc" :src="publishAvatarSrc" alt="" />
              <span v-else>{{ (publishName || '词').slice(0, 1) }}</span>
            </div>
          </div>
          <div class="dic-card-body">
            <div class="dic-card-title">
              <span class="dic-card-name">{{ publishName || '未命名词库' }}</span>
              <span class="dic-card-version">
                {{ publishPrice > 0 ? publishPrice + ' 余额' : '免费' }}
              </span>
            </div>
            <div v-if="publishAuthor" class="dic-card-author">作者：{{ publishAuthor }}</div>
            <div v-if="publishIntro || publishDesc" class="dic-card-intro">
              {{ publishIntro || publishDesc }}
            </div>
          </div>
        </div>
      </div>
      <ElForm label-position="top" @submit.prevent>
        <ElFormItem label="词库文件">
          <div class="publish-file-name" :title="publishPath">{{ publishPath }}</div>
        </ElFormItem>
        <ElFormItem label="名称">
          <ElInput
            v-model="publishName"
            maxlength="60"
            show-word-limit
            placeholder="默认使用文件名"
          />
        </ElFormItem>
        <ElFormItem label="价格">
          <ElInputNumber
            v-model="publishPrice"
            :min="0"
            :step="1"
            :precision="0"
            controls-position="right"
            style="width: 100%"
          />
        </ElFormItem>
        <ElFormItem label="作者">
          <ElInput v-model="publishAuthor" maxlength="60" placeholder="选填，卡片上显示的作者名" />
        </ElFormItem>
        <ElFormItem label="描述">
          <ElInput
            v-model="publishDesc"
            type="textarea"
            :rows="2"
            maxlength="200"
            show-word-limit
            placeholder="选填，简要介绍词库用途"
          />
        </ElFormItem>
        <ElFormItem label="介绍">
          <ElInput
            v-model="publishIntro"
            type="textarea"
            :rows="3"
            maxlength="500"
            show-word-limit
            placeholder="选填，词库卡片正文；留空则使用描述"
          />
        </ElFormItem>
        <ElFormItem label="背景图">
          <ElInput v-model="publishCover" placeholder="选填，http(s) 图片地址或应用目录内路径" />
        </ElFormItem>
        <ElFormItem label="头像">
          <ElInput v-model="publishAvatar" placeholder="选填，http(s) 图片地址或应用目录内路径" />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="publishVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="publishing" @click="publishDic">发布</ElButton>
      </template>
    </ElDialog>

    <input
      ref="fileInput"
      type="file"
      class="file-input-hidden"
      @change="onFileChange"
    />
      </div>
    </Transition>

    <Teleport to="body">
      <Transition name="ctx-fade">
        <div
          v-if="ctxMenu"
          class="ctx-menu"
          :style="{ left: ctxMenu.x + 'px', top: ctxMenu.y + 'px' }"
          @click.stop
          @contextmenu.prevent
        >
          <div v-if="ctxMenu.entry.dir" class="ctx-item" @click="onCtxMenuCommand('open')">打开</div>
          <div v-else-if="isDicFile(ctxMenu.entry.path)" class="ctx-item" @click="onCtxMenuCommand('dic')">打开</div>
          <div v-else-if="isImageFile(ctxMenu.entry.path)" class="ctx-item" @click="onCtxMenuCommand('view')">查看</div>
          <div v-else-if="isDbFile(ctxMenu.entry.path) || isDbSidecar(ctxMenu.entry.path)" class="ctx-item" @click="onCtxMenuCommand('db')">打开</div>
          <div v-else class="ctx-item" @click="onCtxMenuCommand('edit')">编辑</div>
          <div v-if="isDicFile(ctxMenu.entry.path) && !ctxMenu.entry.dir" class="ctx-item" @click="onCtxMenuCommand('edit')">编辑</div>
          <div v-if="isPlainDicFile(ctxMenu.entry.path) && !ctxMenu.entry.dir" class="ctx-item" @click="onCtxMenuCommand('encrypt-dic')">生成加密词库</div>
          <div v-if="isPlainDicFile(ctxMenu.entry.path) && !ctxMenu.entry.dir" class="ctx-item" @click="onCtxMenuCommand('publish-dic')">发布词库</div>
          <div v-if="!ctxMenu.entry.dir && !ctxMenu.entry.locked" class="ctx-item" @click="onCtxMenuCommand('lock-set')">上锁</div>
          <div v-if="!ctxMenu.entry.dir && ctxMenu.entry.locked" class="ctx-item" @click="onCtxMenuCommand('lock-change')">修改锁密码</div>
          <div v-if="!ctxMenu.entry.dir && ctxMenu.entry.locked" class="ctx-item" @click="onCtxMenuCommand('lock-remove')">取消锁定</div>
          <div class="ctx-item" @click="onCtxMenuCommand('copy-path')">复制路径</div>
          <div class="ctx-item" @click="onCtxMenuCommand('copy-rel-path')">复制相对路径</div>
          <div v-if="!isMobile" class="ctx-item" @click="onCtxMenuCommand('copy-entry')">复制</div>
          <div v-if="!isMobile" class="ctx-item" @click="onCtxMenuCommand('cut-entry')">剪切</div>
          <div class="ctx-item" @click="onCtxMenuCommand('rename')">重命名</div>
          <div class="ctx-item ctx-item-danger" @click="onCtxMenuCommand('delete')">删除</div>
        </div>
      </Transition>
    </Teleport>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
  height: 100%;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.fm-body {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}

/* ===== 手机端：顶部菜单栏 ===== */
.fm-topbar {
  flex-shrink: 0;
  height: 46px;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0 8px;
  background: var(--el-bg-color);
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.fm-topbar-btn {
  width: 34px;
  height: 34px;
  flex-shrink: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: var(--el-text-color-primary);
  font-size: 20px;
  cursor: pointer;
}

.fm-topbar-btn:hover {
  background: var(--el-fill-color-light);
}

.fm-topbar-btn:disabled {
  opacity: 0.4;
  cursor: not-allowed;
}

.fm-topbar-btn:disabled:hover {
  background: transparent;
}

.fm-topbar-title {
  flex: 1;
  min-width: 0;
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

/* 顶部路径面包屑：超长时可横向滑动，不换行 */
.fm-topbar-crumbs {
  display: flex;
  align-items: center;
  gap: 2px;
  width: 100%;
  min-width: 0;
  overflow-x: auto;
  white-space: nowrap;
  font-size: 14px;
  font-weight: 400;
  scrollbar-width: none;
}

.fm-topbar-crumbs::-webkit-scrollbar {
  display: none;
}

/* ===== 手机端：打开的文件标签抽屉 ===== */
.fm-tabs-drawer {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-height: 100%;
}

.fm-tabs-drawer-head {
  padding: 4px 8px 10px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

.fm-tabs-drawer-item {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  padding: 9px 8px;
  border-radius: 6px;
  color: var(--el-text-color-regular);
  cursor: pointer;
  user-select: none;
}

.fm-tabs-drawer-item:hover {
  background: var(--el-fill-color-light);
}

.fm-tabs-drawer-item.is-active {
  background: var(--el-color-primary-light-9);
  color: var(--el-color-primary);
}

.fm-tabs-drawer-icon {
  flex-shrink: 0;
  font-size: 15px;
}

.fm-tabs-drawer-name {
  flex: 1;
  min-width: 0;
  font-size: 14px;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}

.fm-tabs-drawer-dot {
  flex-shrink: 0;
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--el-color-primary);
}

.fm-tabs-drawer-close {
  flex-shrink: 0;
  width: 22px;
  height: 22px;
  display: flex;
  align-items: center;
  justify-content: center;
  border: none;
  border-radius: 4px;
  background: transparent;
  color: inherit;
  font-size: 12px;
  opacity: 0.5;
  cursor: pointer;
}

.fm-tabs-drawer-close:hover {
  background: var(--el-fill-color);
  opacity: 1;
}

.fm-tabs-drawer-empty {
  padding: 12px 8px;
  font-size: 13px;
  color: var(--el-text-color-placeholder);
}

.fm-tabs-drawer-back {
  margin-top: auto;
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 10px 8px;
  border: none;
  border-top: 1px solid var(--el-border-color-lighter);
  background: transparent;
  color: var(--el-text-color-regular);
  font-size: 14px;
  cursor: pointer;
}

.fm-tabs-drawer-back:hover {
  color: var(--el-color-primary);
}

.fm-topbar-actions {
  display: flex;
  align-items: center;
  gap: 2px;
  flex-shrink: 0;
}

.fm-topbar-actions :deep(.el-button) {
  margin-left: 0;
}

.fm-body > .upload-progress,
.fm-body > .action-bar {
  padding: 0 12px;
}

.fm-edit-view {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.fm-edit-view .edit-alert {
  margin: 12px 12px 0;
}

.fm-edit-monaco {
  position: relative;
  flex: 1;
  min-height: 0;
  height: auto;
  margin: 12px;
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  overflow: hidden;
}

.fm-edit-monaco :deep(.monaco-editor-host) {
  position: absolute;
  inset: 0;
  width: auto;
  height: auto;
  min-height: 0;
}

.fm-views {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
}

/* ===== 电脑端：仿 VSCode 布局 ===== */
.fm-desktop {
  flex: 1;
  min-height: 0;
  display: flex;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 6px;
  overflow: hidden;
  background: var(--el-bg-color);
}

.fm-main {
  flex: 1;
  min-width: 0;
  min-height: 0;
  display: flex;
  flex-direction: column;
}

.fm-editor-area {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.fm-editor-area > .el-empty {
  margin: auto;
}

.fm-editor-loading {
  flex: 1;
  min-height: 200px;
}

.fm-editor-alert {
  margin: 8px 8px 0;
}

.fm-lazy-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex-wrap: wrap;
}

.fm-lazy-text {
  min-width: 0;
  line-height: 1.5;
}

.fm-lazy-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.fm-editor-monaco {
  flex: 1;
  min-height: 0;
  overflow: hidden;
}

/* 电脑端图片预览：棋盘格背景 + 居中自适应，类似 VSCode 图片标签页 */
.fm-image-view {
  flex: 1;
  min-height: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: auto;
  padding: 16px;
  background: repeating-conic-gradient(var(--el-fill-color-lighter) 0% 25%, transparent 0% 50%) 50% / 16px 16px;
}

.fm-image-preview {
  max-width: 100%;
  max-height: 100%;
  object-fit: contain;
  box-shadow: 0 0 8px rgba(0, 0, 0, 0.15);
  transform-origin: center center;
  will-change: transform;
  user-select: none;
}

.fm-switch-enter-active,
.fm-switch-leave-active {
  transition: transform 0.3s cubic-bezier(0.4, 0, 0.2, 1), opacity 0.3s;
}

.fm-switch-enter-from {
  transform: translateX(100%);
  opacity: 0;
}

.fm-switch-leave-to {
  transform: translateX(-100%);
  opacity: 0;
}

.file-input-hidden {
  display: none;
}

.publish-file-name {
  width: 100%;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  word-break: break-all;
}

.dic-card {
  border-radius: 12px;
  overflow: hidden;
  border: 1px solid var(--el-border-color-lighter);
  background: var(--el-bg-color);
}

.dic-card-cover {
  position: relative;
  height: 120px;
  background-size: cover;
  background-position: center;
}

.dic-card-cover.is-empty {
  background: linear-gradient(135deg, var(--el-color-primary), var(--el-color-primary-light-5));
}

.dic-card-avatar {
  position: absolute;
  left: 16px;
  bottom: -24px;
  width: 56px;
  height: 56px;
  display: flex;
  align-items: center;
  justify-content: center;
  border-radius: 50%;
  overflow: hidden;
  font-size: 22px;
  font-weight: 600;
  color: #fff;
  background: var(--el-color-primary);
  border: 3px solid var(--el-bg-color);
  box-shadow: var(--el-box-shadow-light);
}

.dic-card-avatar img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.dic-card-body {
  padding: 32px 16px 14px;
}

.dic-card-title {
  display: flex;
  align-items: baseline;
  gap: 8px;
}

.dic-card-name {
  font-size: 16px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.dic-card-version {
  flex-shrink: 0;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.dic-card-author {
  margin-top: 4px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.dic-card-intro {
  margin-top: 8px;
  font-size: 13px;
  line-height: 1.6;
  color: var(--el-text-color-regular);
  white-space: pre-wrap;
  word-break: break-word;
  max-height: 160px;
  overflow-y: auto;
}

.publish-preview {
  margin-bottom: 14px;
}

.publish-preview .dic-card-cover {
  height: 96px;
}

.publish-preview .dic-card-body {
  padding-top: 30px;
}

.crumb-sep {
  color: var(--el-text-color-placeholder);
  margin: 0 2px;
}

.crumb-link {
  color: var(--el-color-primary);
  cursor: pointer;
  text-decoration: none;
}

.crumb-link:hover {
  text-decoration: underline;
}

.crumb-current {
  color: var(--el-text-color-regular);
  font-weight: 600;
}

.upload-progress {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 12px;
}

.upload-progress-name {
  flex-shrink: 0;
  max-width: 220px;
  font-size: 13px;
  color: var(--el-text-color-regular);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.upload-progress-bar {
  flex: 1;
  min-width: 120px;
}

.action-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  margin-bottom: 12px;
}

.sel-count {
  font-size: 13px;
  color: var(--el-color-primary);
}

.clip-tip {
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

.panes {
  display: flex;
  gap: 0;
  align-items: flex-start;
  flex: 1;
  min-height: 0;
}

.file-panel {
  flex: 1;
  min-width: 0;
  height: 100%;
  overflow-y: auto;
  overflow-x: hidden;
  user-select: none;
}

.file-panel + .file-panel {
  border-left: 1px solid var(--el-border-color-lighter);
}

.file-panel.is-active {
  box-shadow: 0 0 12px rgba(64, 158, 255, 0.28);
}

.pull-indicator {
  display: flex;
  align-items: center;
  justify-content: center;
  height: 0;
  overflow: hidden;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  transition: height 0.2s ease;
}

/* 手机端进入 / 返回目录时列表横向滑入 */
.file-panel-body {
  min-height: 100%;
}

.file-panel-body.nav-forward {
  animation: fm-dir-forward 0.28s cubic-bezier(0.22, 0.61, 0.36, 1);
}

.file-panel-body.nav-back {
  animation: fm-dir-back 0.28s cubic-bezier(0.22, 0.61, 0.36, 1);
}

@keyframes fm-dir-forward {
  from {
    opacity: 0.2;
    transform: translateX(28px);
  }
  to {
    opacity: 1;
    transform: translateX(0);
  }
}

@keyframes fm-dir-back {
  from {
    opacity: 0.2;
    transform: translateX(-28px);
  }
  to {
    opacity: 1;
    transform: translateX(0);
  }
}

@media (prefers-reduced-motion: reduce) {
  .file-panel-body.nav-forward,
  .file-panel-body.nav-back {
    animation: none;
  }
}

.load-more {
  display: flex;
  justify-content: center;
  padding: 8px 0;
  border-top: 1px solid var(--el-border-color-lighter);
}

.file-row {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 8px 16px;
  cursor: pointer;
  border-top: 1px solid var(--el-border-color-lighter);
  transition: background-color 0.2s, transform 0.2s ease;
  -webkit-touch-callout: none;
  user-select: none;
}

.file-row:first-child {
  border-top: none;
}

.file-row:hover {
  background: var(--el-fill-color-light);
}

.file-row.is-selected {
  background: var(--el-color-primary-light-9);
}

.file-info {
  flex: 1;
  min-width: 0;
}

.file-name {
  display: inline-block;
  max-width: 100%;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  cursor: pointer;
}

.file-name:hover {
  color: var(--el-color-primary);
}

.file-lock-icon {
  margin-right: 4px;
  color: var(--el-color-warning);
  vertical-align: -2px;
}

.file-meta {
  margin-top: 2px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.file-icon {
  flex-shrink: 0;
  display: flex;
  align-items: center;
}

.file-icon img {
  width: 20px;
  height: 20px;
  border-radius: 4px;
  object-fit: cover;
}

.ctx-menu {
  position: fixed;
  z-index: 4000;
  min-width: 140px;
  padding: 4px;
  background: var(--el-bg-color-overlay);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 8px;
  box-shadow: var(--el-box-shadow-light);
}

.ctx-item {
  padding: 8px 12px;
  font-size: 14px;
  color: var(--el-text-color-primary);
  border-radius: 6px;
  cursor: pointer;
  white-space: nowrap;
}

.ctx-item:hover {
  background: var(--el-fill-color-light);
}

.ctx-item-danger {
  color: var(--el-color-danger);
}

.ctx-fade-enter-active,
.ctx-fade-leave-active {
  transition: opacity 0.15s ease;
}

.ctx-fade-enter-from,
.ctx-fade-leave-to {
  opacity: 0;
}

.edit-drawer-header {
  display: flex;
  align-items: center;
  gap: 8px;
  overflow: hidden;
}

.edit-drawer-title {
  font-size: 14px;
  color: var(--el-text-color-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.edit-drawer :deep(.el-drawer__body) {
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.edit-loading {
  flex: 1;
  min-height: 200px;
}

.edit-alert {
  margin-bottom: 12px;
}

.edit-monaco {
  height: calc(100vh - 190px);
  height: calc(100dvh - 190px);
  min-height: 300px;
  border: 1px solid var(--el-border-color);
  border-radius: 4px;
  overflow: hidden;
}

.edit-monaco--with-alert {
  height: calc(100vh - 240px);
  height: calc(100dvh - 240px);
}

.image-viewer-mask {
  position: fixed;
  inset: 0;
  z-index: 3000;
  background: rgba(0, 0, 0, 0.9);
  display: flex;
  flex-direction: column;
}

.image-viewer-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 16px;
  color: #fff;
  background: rgba(0, 0, 0, 0.55);
  flex-shrink: 0;
}

.image-viewer-title {
  font-size: 13px;
  color: #fff;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  min-width: 0;
}

.image-viewer-actions {
  display: flex;
  gap: 8px;
  flex-shrink: 0;
}

.image-viewer-body {
  flex: 1;
  min-height: 0;
  position: relative;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  cursor: grab;
  user-select: none;
}

.image-viewer-body.is-dragging {
  cursor: grabbing;
}

.image-preview {
  max-width: 92vw;
  max-height: 88vh;
  object-fit: contain;
  display: block;
  transform-origin: center center;
  will-change: transform;
}

.image-error {
  color: #fff;
  font-size: 14px;
  padding: 40px 20px;
}

.search-box {
  display: flex;
  flex-direction: column;
  gap: 10px;
  margin-bottom: 12px;
}

.search-options {
  display: flex;
  align-items: center;
  gap: 16px;
  flex-wrap: wrap;
}

.search-result {
  min-height: 120px;
  max-height: 50vh;
  overflow-y: auto;
}

.search-list {
  display: flex;
  flex-direction: column;
}

.search-row {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 8px 4px;
  cursor: pointer;
  border-top: 1px solid var(--el-border-color-lighter);
}

.search-row:first-child {
  border-top: none;
}

.search-row:hover {
  background: var(--el-fill-color-light);
}

.search-row-icon {
  flex-shrink: 0;
  display: flex;
}

.search-row-info {
  flex: 1;
  min-width: 0;
}

.search-row-name {
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.search-row-path {
  margin-top: 2px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.search-row-size {
  flex-shrink: 0;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

@media (max-width: 768px) {
  .file-row {
    gap: 8px;
    padding: 10px 12px;
  }

  /* 手机端保持左右双栏：两个面板各占一半宽度，不再上下堆叠 */
}

/* IDE 底部调试面板：内容由 RunOutputPanel 渲染（输出 / 问题 / 预览） */
.fm-debug-panel {
  flex: 0 0 auto;
  height: 200px;
  min-height: 120px;
  /* 窗口变矮时不让面板把上面编辑器挤没，始终留 80px 给代码区 */
  max-height: calc(100% - 80px);
  display: flex;
  flex-direction: column;
  border-top: 1px solid var(--el-border-color-lighter);
  background: var(--el-bg-color);
}

/* 面板上边缘的拖动条：不占额外高度，热区骑在分割线上下各几像素 */
.fm-debug-resizer {
  flex: none;
  position: relative;
  z-index: 2;
  height: 0;
  cursor: row-resize;
}

.fm-debug-resizer::before {
  content: '';
  position: absolute;
  top: -4px;
  left: 0;
  right: 0;
  height: 8px;
}

.fm-debug-resizer:hover::before {
  background: var(--el-color-primary-light-5);
}
</style>

<style>
/* 拖动底部输出面板期间：整页锁成上下箭头，鼠标划进编辑器 / iframe 也不丢拖动状态 */
body.fm-panel-resizing {
  cursor: row-resize;
  user-select: none;
}

body.fm-panel-resizing * {
  cursor: row-resize !important;
}

/* 断点红点：Monaco 动态生成的节点带不上 scoped 属性，样式必须放全局。
   占满整条 glyph 边距并靠右贴住行号，避免红点和行号之间出现大段空白。 */
.fm-bp-glyph,
.fm-bp-glyph-hover {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  cursor: pointer;
}

.fm-bp-glyph::after,
.fm-bp-glyph-hover::after {
  content: '';
  width: 11px;
  height: 11px;
  border-radius: 50%;
  box-sizing: border-box;
}

.fm-bp-glyph::after {
  background: #e24b4a;
}

/* 悬停时的空心红点（VSCode 同款） */
.fm-bp-glyph-hover::after {
  border: 1px solid rgba(226, 75, 74, 0.7);
  background: rgba(226, 75, 74, 0.18);
}
</style>
