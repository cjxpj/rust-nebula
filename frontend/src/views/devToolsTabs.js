// 开发工具（沙箱测试 / 词库调试 / 积木编程 / AI 协作）共用的「已打开文件标签」状态。
// 四个页面同属一个 SPA 且互斥渲染（无 keep-alive），因此用模块级单例保存：
//   - 同一会话内切页不丢；
//   - 跨会话持久化到后端配置 [词库调试] 节的「默认词库」(当前文件) 与「打开的标签」(标签列表)。
import { ref } from 'vue'
import { apiPost } from '@/api.js'

// 已打开的文件标签（路径数组，按打开顺序）
export const tabPaths = ref([])
// 当前激活的文件路径
export const activePath = ref('')

// 拖拽标签时写入 dataTransfer 的自定义类型：用于区分「标签拖动」与「外部文件拖入」
export const TAB_DRAG_TYPE = 'application/x-nebula-tab'

// 连同自定义类型把标签路径写入 dataTransfer，供排序与「拖入 AI 输入框引用」共用
export function setTabDragData(e, path) {
  const p = String(path || '')
  if (!e || !e.dataTransfer) return
  // copyMove：标签栏内排序用 move，拖入 AI 输入框引用用 copy，两者都放行
  e.dataTransfer.effectAllowed = 'copyMove'
  try {
    e.dataTransfer.setData(TAB_DRAG_TYPE, p)
  } catch (err) {
    /* 个别浏览器对自定义类型有限制，忽略 */
  }
  e.dataTransfer.setData('text/plain', p)
}

// 从 dataTransfer 读取被拖动的标签路径（仅 drop 阶段可读）
export function getTabDragPath(e) {
  const dt = e && e.dataTransfer
  if (!dt) return ''
  try {
    return dt.getData(TAB_DRAG_TYPE) || dt.getData('text/plain') || ''
  } catch (err) {
    return ''
  }
}

let loaded = false
let loadingPromise = null

// 首次进入任一开发工具页时读取一次后端配置，后续页面直接复用内存状态
export async function ensureLoaded() {
  if (loaded) return snapshot()
  if (loadingPromise) return loadingPromise
  loadingPromise = (async () => {
    try {
      const data = await apiPost({ type: 'get_dic_config' })
      if (data && Array.isArray(data.tabs)) tabPaths.value = dedupe(data.tabs)
      if (data && typeof data.path === 'string') activePath.value = data.path.trim()
    } catch (e) {
      console.warn('读取共享文件标签失败:', e)
    } finally {
      loaded = true
      loadingPromise = null
    }
    return snapshot()
  })()
  return loadingPromise
}

function snapshot() {
  return { tabs: tabPaths.value.slice(), path: activePath.value }
}

function dedupe(paths) {
  const out = []
  for (const p of paths || []) {
    const s = String(p || '').trim()
    if (s && !out.includes(s)) out.push(s)
  }
  return out
}

// 覆盖式写入标签列表（仅内存）
export function setPaths(paths) {
  tabPaths.value = dedupe(paths)
}

// 设置当前激活文件（仅内存）
export function setActive(path) {
  activePath.value = String(path || '').trim()
}

// 覆盖式写入并持久化到后端
export function setState(paths, active) {
  setPaths(paths)
  setActive(active)
  persist()
}

// 持久化到后端（复用 [词库调试] 节：默认词库 = 当前文件，打开的标签 = 标签列表）
export function persist() {
  const tabs = tabPaths.value.slice()
  const path = activePath.value
  apiPost({ type: 'save_dic_config', data: { path, tabs } })
    .then((res) => {
      if (!res || res.status !== 'ok') console.warn('保存共享文件标签失败')
    })
    .catch((e) => console.warn('保存共享文件标签失败:', e))
}
