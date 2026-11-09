import { apiPost } from '@/api.js'

const CHUNK_SIZE = 2 * 1024 * 1024

// 读取本地文件（或分片）为 base64 字符串（不含 data: 前缀）
export function readFileAsBase64(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      const res = reader.result
      if (typeof res === 'string') {
        resolve(res.split(',')[1] || '')
      } else {
        reject(new Error('读取文件失败'))
      }
    }
    reader.onerror = () => reject(new Error('读取文件失败'))
    reader.readAsDataURL(file)
  })
}

// 把文件上传到应用目录（dir 为空表示应用目录根），大文件按分片续传
export async function uploadFileTo(file, dir, onProgress) {
  const targetPath = dir ? dir + '/' + file.name : file.name
  if (file.size <= CHUNK_SIZE) {
    const base64 = await readFileAsBase64(file)
    await apiPost({ type: 'file_upload', data: { path: targetPath, data: base64 } })
    onProgress && onProgress(100)
    return
  }
  const total = Math.ceil(file.size / CHUNK_SIZE)
  const status = await apiPost({ type: 'file_upload_status', data: { path: targetPath } })
  const doneSet = new Set(status?.chunks || [])
  for (let i = 0; i < total; i++) {
    if (doneSet.has(i)) {
      onProgress && onProgress(Math.round(((i + 1) / total) * 100))
      continue
    }
    const blob = file.slice(i * CHUNK_SIZE, Math.min((i + 1) * CHUNK_SIZE, file.size))
    const base64 = await readFileAsBase64(blob)
    await apiPost({ type: 'file_upload_chunk', data: { path: targetPath, index: i, total, data: base64 } })
    onProgress && onProgress(Math.round(((i + 1) / total) * 100))
  }
  await apiPost({ type: 'file_upload_merge', data: { path: targetPath, total } })
  onProgress && onProgress(100)
}
