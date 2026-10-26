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
