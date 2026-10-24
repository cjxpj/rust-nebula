// 积木编程 / 说明文档 → 词库调试 的一次性代码交接桥
//
// 来源页把生成的代码写入这里后跳转到词库调试页；
// - 积木编程：作为「未保存的新词库」打开（写入本地缓存），点「运行」时才保存到该路径；
// - 说明文档「试一试」：走测试执行，代码只随运行请求发送，不写入任何本地文件。
import { ref } from 'vue'

// { path: string, code: string, sandbox?: boolean, autoRun?: boolean, test?: boolean } | null
const pendingDicCode = ref(null)

export function setPendingDicCode(payload) {
  const path = String((payload && payload.path) || '').trim()
  const test = !!(payload && payload.test)
  // 测试执行不需要本地词库路径
  if (!path && !test) return
  pendingDicCode.value = {
    path,
    code: String((payload && payload.code) || ''),
    // 说明文档的「试一试」：以沙箱模式运行，并在打开后自动执行一次
    sandbox: !!payload.sandbox,
    autoRun: !!payload.autoRun,
    // 测试执行：代码直接交给后端运行，不落盘
    test,
  }
}

// 取走待接收的代码（只生效一次）
export function takePendingDicCode() {
  const pending = pendingDicCode.value
  pendingDicCode.value = null
  return pending
}
