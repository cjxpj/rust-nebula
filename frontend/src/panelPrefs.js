import { reactive } from 'vue'
import { apiPost } from '@/api.js'

// 面板级编辑器偏好：跟随后端 panel/opui，跨浏览器与设备保持一致。
export const panelPrefs = reactive({ formatOnSave: false })

let loading = null

// 读取面板偏好（只请求一次；失败后允许下次重试）
export function loadPanelPrefs() {
  if (loading) return loading
  loading = apiPost({ type: 'get_opui' })
    .then((data) => {
      panelPrefs.formatOnSave = data?.format_on_save === true
    })
    .catch(() => {
      loading = null
    })
  return loading
}

export function setFormatOnSave(on) {
  panelPrefs.formatOnSave = !!on
}
