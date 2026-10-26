import { ref } from 'vue'

const pendingDicCode = ref(null)

export function setPendingDicCode(payload) {
  const path = String((payload && payload.path) || '').trim()
  const test = !!(payload && payload.test)
  if (!path && !test) return
  pendingDicCode.value = {
    path,
    code: String((payload && payload.code) || ''),
    sandbox: !!payload.sandbox,
    autoRun: !!payload.autoRun,
    test,
  }
}

// 取走待接收的代码（只生效一次）
export function takePendingDicCode() {
  const pending = pendingDicCode.value
  pendingDicCode.value = null
  return pending
}
