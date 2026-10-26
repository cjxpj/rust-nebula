import { ref } from 'vue'
import { apiPost } from '@/api.js'

export const tabPaths = ref([])
export const activePath = ref('')

export const TAB_DRAG_TYPE = 'application/x-nebula-tab'

// 连同自定义类型把标签路径写入 dataTransfer，供排序与「拖入 AI 输入框引用」共用
export function setTabDragData(e, path) {
  const p = String(path || '')
  if (!e || !e.dataTransfer) return
  e.dataTransfer.effectAllowed = 'copyMove'
  try {
    e.dataTransfer.setData(TAB_DRAG_TYPE, p)
  } catch (err) {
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
