// 模块级共享状态：最近一次上传到云工具图床的图片外链。
// 文件管理右键上传成功后写入，云工具页「图床」区块读取展示，跨视图共享。
import { ref } from 'vue'

export const lastImageUrl = ref('')

export function setLastImageUrl(url) {
  lastImageUrl.value = url || ''
}
