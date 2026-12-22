const DRAFT_PREFIX = 'nebula_file_draft_'
const DRAFT_MAX_LENGTH = 1024 * 1024

// 拼接草稿存储键
function draftKey(path) {
  return DRAFT_PREFIX + encodeURIComponent(path)
}

// 读取文件未保存草稿，没有返回 null
export function readFileDraft(path) {
  if (!path) return null
  try {
    return localStorage.getItem(draftKey(path))
  } catch (e) {
    return null
  }
}

// 保存文件未保存草稿（超出上限或存储不可用时忽略）
export function saveFileDraft(path, content) {
  if (!path || typeof content !== 'string' || content.length > DRAFT_MAX_LENGTH) return
  try {
    localStorage.setItem(draftKey(path), content)
  } catch (e) {
    // 隐私模式 / 配额不足时忽略
  }
}

// 清除文件草稿
export function clearFileDraft(path) {
  if (!path) return
  try {
    localStorage.removeItem(draftKey(path))
  } catch (e) {
    // 存储不可用时忽略
  }
}

// 文件重命名 / 移动后把草稿迁移到新路径
export function migrateFileDraft(oldPath, newPath) {
  if (!oldPath || !newPath || oldPath === newPath) return
  const draft = readFileDraft(oldPath)
  if (draft == null) return
  saveFileDraft(newPath, draft)
  clearFileDraft(oldPath)
}
