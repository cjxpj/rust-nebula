// 积木编程 / 说明文档 → 词库调试 的一次性代码交接桥
//
// 来源页把生成的代码与目标词库路径写入这里后跳转到词库调试页；
// 词库调试页在初始化时取走该内容，作为「未保存的新词库」打开（写入本地缓存），
// 用户点击「运行」时会自动保存到该路径并执行，不会静默落盘。
import { ref } from 'vue'

// { path: string, code: string, sandbox?: boolean, autoRun?: boolean } | null
const pendingDicCode = ref(null)

export function setPendingDicCode(payload) {
  const path = String((payload && payload.path) || '').trim()
  if (!path) return
  pendingDicCode.value = {
    path,
    code: String((payload && payload.code) || ''),
    // 说明文档的「试一试」：以沙箱模式运行，并在打开后自动执行一次
    sandbox: !!payload.sandbox,
    autoRun: !!payload.autoRun,
  }
}

// 取走待接收的代码（只生效一次）
export function takePendingDicCode() {
  const pending = pendingDicCode.value
  pendingDicCode.value = null
  return pending
}