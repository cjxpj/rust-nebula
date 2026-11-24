import { ref } from 'vue'

// 临时测试词库：只存在内存，不读写本地文件。
// 文档「试一试」把示例代码写进来，编辑器标签直接展示同一份内容。
const DEFAULT_TEMP_DIC = [
  '// 临时测试词库：只存在于内存，不会写入本地文件',
  '[函数]main',
  '临时测试词库已运行',
  '',
].join('\n')

export const tempDicSource = ref(DEFAULT_TEMP_DIC)

export function setTempDicSource(code) {
  tempDicSource.value = String(code || '')
}
