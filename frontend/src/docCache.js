// 模块级缓存：登录后首次加载文档，后续访问直接使用缓存，重新登录后清空。
// 说明文档已拆成多篇（每篇一个资源路径），这里按资源路径分别缓存，切篇互不影响、来回切换无需重复请求。
let cachedDocList = null
const cachedDocs = new Map() // key: 文档资源路径（默认首页用空串），value: { html, path, title, group }

export function getCachedDocList() {
  return cachedDocList
}

export function setCachedDocList(list) {
  cachedDocList = list
}

export function getCachedDoc(doc) {
  const key = doc || ''
  return cachedDocs.has(key) ? cachedDocs.get(key) : null
}

export function setCachedDoc(doc, entry) {
  cachedDocs.set(doc || '', entry)
}

export function clearDocCache() {
  cachedDocList = null
  cachedDocs.clear()
}
