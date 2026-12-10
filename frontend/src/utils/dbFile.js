// SQLite 数据库文件的识别规则，面板里所有「打开文件」的入口都要用同一套：
// 资源管理器、文件管理列表、搜索结果、右键菜单、拖拽回标签，任一处漏判都会把
// 库文件当普通文本打开，只能看到「该文件为二进制文件，不支持在线编辑」。

const DB_MAIN_RE = /\.(db|sqlite|sqlite3|db3)$/i
const DB_SIDECAR_RE = /\.(db|sqlite|sqlite3|db3)-(wal|shm|journal)$/i

/** 主库文件：data.db / data.sqlite / data.sqlite3 / data.db3 */
export function isDbFile(path) {
  return DB_MAIN_RE.test(path || '')
}

/**
 * 运行时附属文件：data.db-wal / data.db-shm / data.db-journal。
 *
 * WAL 模式下最新数据常常只在 -wal 里，主库文件又小又旧，用户最容易点中的就是它。
 * 它不是普通二进制文件，必须映射回主库去读。
 */
export function isDbSidecar(path) {
  return DB_SIDECAR_RE.test(path || '')
}

/** 附属文件 → 主库路径；其他文件原样返回 */
export function dbMainPath(path) {
  return String(path || '').replace(/-(wal|shm|journal)$/i, '')
}

/** 是否是「应该用数据库浏览器打开」的文件（主库或附属文件） */
export function isDbOpenable(path) {
  return isDbFile(path) || isDbSidecar(path)
}
