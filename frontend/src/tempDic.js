import { reactive } from 'vue'

// 临时词库：只存在内存，不读写本地文件。
// 每个词库是一个独立的页面标签，可以多开；普通词库 .n 与网页词库 .wn 都支持。
const DEFAULT_TEMP_DIC = [
  '// 临时词库：只存在于内存，不会写入本地文件',
  '[函数]main',
  '临时词库已运行',
  '',
].join('\n')

const DEFAULT_TEMP_WEB_DIC = [
  '<!DOCTYPE html>',
  '<html lang="zh-CN">',
  '<head>',
  '    <meta charset="UTF-8">',
  '    <title>临时网页词库</title>',
  '</head>',
  '<body>',
  '    <h1>{{.问候}}</h1>',
  '<script type="nebula">',
  '问候:临时网页词库已运行',
  '</script>',
  '</body>',
  '</html>',
  '',
].join('\n')

// 页面 id → { id, kind, title, source, runPath }
export const tempDicDocs = reactive({})

let seq = 0

export function isTempDicPage(id) {
  return typeof id === 'string' && /^temp-dic-\d+(-wn)?$/.test(id)
}

function makeDoc(id, n, kind, code) {
  const web = kind === 'wn'
  const ext = web ? 'wn' : 'n'
  tempDicDocs[id] = {
    id,
    kind: web ? 'wn' : 'n',
    title: '临时词库-' + n + '.' + ext,
    source: typeof code === 'string' ? code : web ? DEFAULT_TEMP_WEB_DIC : DEFAULT_TEMP_DIC,
    // 内存执行用的虚拟路径：各临时词库不同，底部输出拖成标签页时互不覆盖
    runPath: 'private/temp_dic_' + n + '.' + ext,
  }
  return id
}

export function createTempDic(code, kind = 'n') {
  const n = ++seq
  const id = 'temp-dic-' + n + (kind === 'wn' ? '-wn' : '')
  return makeDoc(id, n, kind, code)
}

export function tempDicOf(id) {
  return tempDicDocs[id] || null
}

// 刷新后只留下页面 id：按原编号和扩展名补回一份空文档，保持标签 id 不变
export function ensureTempDic(id) {
  if (!isTempDicPage(id) || tempDicDocs[id]) return id
  const m = /^temp-dic-(\d+)(-wn)?$/.exec(id)
  const n = Number(m[1]) || 0
  if (n > seq) seq = n
  return makeDoc(id, n, m[2] ? 'wn' : 'n', undefined)
}

export function tempDicTitle(id) {
  return tempDicDocs[id]?.title || ''
}

// 临时词库的内存执行路径：断点、调试会话都按它区分
export function tempDicRunPath(id) {
  return tempDicDocs[id]?.runPath || ''
}

// 反向查：运行输出标签记的是内存虚拟路径，F5 要按它找回对应的临时词库页面
export function tempDicIdByRunPath(path) {
  if (!path) return ''
  for (const doc of Object.values(tempDicDocs)) {
    if (doc.runPath === path) return doc.id
  }
  return ''
}

export function tempDicTitleByRunPath(path) {
  const id = tempDicIdByRunPath(path)
  return id ? tempDicDocs[id].title : ''
}

// 文档「试一试」：在新建的临时词库中打开示例，保留之前已打开的
export function setTempDicSource(code) {
  return createTempDic(code)
}
