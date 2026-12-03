const cachedDocLists = new Map() // key: '' = 面板文档页，'lib:<库名>' = 单库文档标签页
const cachedDocs = new Map() // key: 文档资源路径（默认首页用空串），value: { html, path, title, group }

export function getCachedDocList(key = '') {
  return cachedDocLists.has(key) ? cachedDocLists.get(key) : null
}

export function setCachedDocList(list, key = '') {
  cachedDocLists.set(key, list)
}

export function getCachedDoc(doc) {
  const key = doc || ''
  return cachedDocs.has(key) ? cachedDocs.get(key) : null
}

export function setCachedDoc(doc, entry) {
  cachedDocs.set(doc || '', entry)
}

export function clearDocCache() {
  cachedDocLists.clear()
  cachedDocs.clear()
}
