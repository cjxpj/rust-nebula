import { computed, onUnmounted, ref } from 'vue'

// 服务端冷却提示 → 本地实时倒计时。
//
// 服务端只回一句静态文案（例如「密码错误次数过多，请 292 秒后重试」），数字不会自己走；
// 这里把那串数字换成按「绝对结束时刻」重算的剩余秒数，每 TICK_MS 同步一次。
// 不用「每秒减一」的自减写法：后台标签页的定时器会被浏览器节流，自减会越走越慢，
// 切回前台先看到过期数字；锚定 endAt 后节流一结束就立刻对齐真实剩余时间。
const DEFAULT_PATTERN = /请\s*(\d+)\s*秒后重试/
const TICK_MS = 250

export function useCooldown(pattern = DEFAULT_PATTERN) {
  const remain = ref(0)
  // 原文切片：数字两侧的模板由服务端文案决定，前端只替换数字，保证两边文案一致。
  const parts = ref(null)
  let endAt = 0
  let timer = 0

  const active = computed(() => remain.value > 0)
  const text = computed(() =>
    parts.value && remain.value > 0 ? `${parts.value.head}${remain.value}${parts.value.tail}` : '',
  )

  function stop() {
    if (timer) {
      clearInterval(timer)
      timer = 0
    }
    remain.value = 0
    parts.value = null
    endAt = 0
  }

  function sync() {
    const left = Math.max(0, Math.ceil((endAt - Date.now()) / 1000))
    remain.value = left
    if (left <= 0) stop()
  }

  // 从一条含「请 N 秒后重试」的消息里取秒数并开始倒计时；文案不匹配时返回 false（调用方按原文展示）。
  function start(message) {
    const src = String(message ?? '')
    const m = pattern.exec(src)
    if (!m) return false
    const seconds = Number(m[1])
    if (!Number.isFinite(seconds) || seconds <= 0) return false
    stop()
    const at = m.index + m[0].indexOf(m[1])
    parts.value = { head: src.slice(0, at), tail: src.slice(at + m[1].length) }
    endAt = Date.now() + seconds * 1000
    remain.value = seconds
    timer = setInterval(sync, TICK_MS)
    return true
  }

  onUnmounted(stop)

  return { remain, active, text, start, stop }
}
