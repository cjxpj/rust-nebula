<template>
  <div class="login-page">
    <div class="login-bg" aria-hidden="true">
      <span class="bg-grid"></span>
      <span class="blob blob-1"></span>
      <span class="blob blob-2"></span>
      <span class="blob blob-3"></span>
      <span class="star-field">
        <i v-for="s in stars" :key="s.id" class="star" :style="s.style"></i>
      </span>
      <span class="shooting shooting-1"></span>
      <span class="shooting shooting-2"></span>
    </div>
    <button
      class="ws-status-dot"
      :class="wsConnected ? 'ws-on' : 'ws-off'"
      :title="wsConnected ? 'WS 已连接（点击编辑连接地址）' : 'WS 未连接（点击编辑连接地址）'"
      @click="editWsAddress"
    ></button>

    <div class="login-card">
      <h1 class="login-title">Nebula</h1>
      <p class="login-subtitle">管理面板</p>
      <div v-if="booting" class="login-status">
        <span>验证登录状态...</span>
      </div>
      <div v-else>
        <div class="login-field">
          <input
            ref="keyInput"
            v-model="key"
            :type="showKey ? 'text' : 'password'"
            class="login-input"
            placeholder="请输入登录密码"
            @input="connectionError = false"
            @keyup.enter="doLogin()"
          />
          <button
            class="login-eye"
            type="button"
            :title="showKey ? '隐藏密码' : '显示密码'"
            :aria-label="showKey ? '隐藏密码' : '显示密码'"
            @mousedown.prevent
            @click="toggleShowKey"
          >
            <svg
              v-if="showKey"
              viewBox="0 0 24 24"
              width="18"
              height="18"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <path d="M4 4l16 16" />
              <path d="M9.9 5.9A10.6 10.6 0 0 1 12 5.5c6 0 9.5 6.5 9.5 6.5a17 17 0 0 1-2.6 3.4" />
              <path d="M6.2 7.1A16.7 16.7 0 0 0 2.5 12S6 18.5 12 18.5c1.2 0 2.3-.2 3.3-.6" />
              <path d="M10.2 10.3a3.2 3.2 0 0 0 4.5 4.5" />
            </svg>
            <svg
              v-else
              viewBox="0 0 24 24"
              width="18"
              height="18"
              fill="none"
              stroke="currentColor"
              stroke-width="1.8"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12Z" />
              <circle cx="12" cy="12" r="3.2" />
            </svg>
          </button>
        </div>
        <div style="margin-bottom: 12px">
          <label class="remember-row">
            <input v-model="rememberMe" type="checkbox" />
            <span>记住登录状态</span>
          </label>
        </div>
        <button
          class="login-btn"
          :disabled="!key || logging || connectionError || lockActive"
          @click="doLogin()"
        >
          {{ lockActive ? `${lockRemain} 秒后可重试` : logging ? '验证中...' : '登录' }}
        </button>
        <button class="forgot-link" type="button" :disabled="forgotChecking" @click="openForgot">
          {{ forgotChecking ? '检查中...' : '忘记密码？' }}
        </button>
      </div>
    </div>

    <ElDialog v-model="forgotVisible" title="重置登录密码" width="min(380px, 92%)">
      <ElForm label-position="top" @submit.prevent>
        <ElFormItem label="验证码">
          <div class="forgot-code-row">
            <ElInput v-model="forgotCode" placeholder="请输入邮箱收到的验证码" />
            <ElButton :disabled="sendLockActive" @click="openCaptcha">
              {{ sendLockActive ? `${sendLockRemain} 秒后可重试` : forgotCodeSent ? '重新发送' : '发送验证码' }}
            </ElButton>
          </div>
          <div v-if="forgotMasked" class="forgot-hint">验证码已发送至 {{ forgotMasked }}</div>
        </ElFormItem>
        <ElFormItem label="新密码">
          <ElInput v-model="forgotNewPwd" type="password" show-password placeholder="至少 6 位" />
        </ElFormItem>
        <ElFormItem label="确认新密码">
          <ElInput
            v-model="forgotConfirmPwd"
            type="password"
            show-password
            placeholder="再次输入新密码"
            @keyup.enter="submitForgotReset"
          />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="forgotVisible = false">取消</ElButton>
        <ElButton
          type="primary"
          :loading="forgotSubmitting"
          :disabled="resetLockActive"
          @click="submitForgotReset"
        >
          {{ resetLockActive ? `${resetLockRemain} 秒后可重试` : '确认重置' }}
        </ElButton>
      </template>
    </ElDialog>

    <ElDialog v-model="captchaVisible" title="图形验证码" width="min(340px, 92%)">
      <ElForm label-position="top" @submit.prevent>
        <ElFormItem label="请输入图中字符">
          <div class="captcha-row">
            <ElInput
              v-model="captchaCode"
              maxlength="4"
              placeholder="不区分大小写"
              @keyup.enter="confirmSendResetCode"
            />
            <img
              v-if="captchaImage"
              :src="captchaImage"
              class="captcha-img"
              alt="图形验证码"
              title="点击刷新"
              @click="loadCaptcha"
            />
            <button v-else type="button" class="captcha-img captcha-placeholder" @click="loadCaptcha">
              加载验证码
            </button>
          </div>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="captchaVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="captchaSending" @click="confirmSendResetCode">
          确认发送
        </ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<script setup>
import { ref, watch, onMounted, onUnmounted, nextTick } from 'vue'
import { config } from '@/config.js'
import {
  apiPost,
  disconnect,
  getWsConnected,
  onWsStatusChange,
  connectWs,
  getStoredWsAddress,
  saveWsAddress,
  DEFAULT_WS_ADDRESS,
} from '@/api.js'
import { useCooldown } from '@/composables/useCooldown.js'

const emit = defineEmits(['login-success'])

// 首屏自动校验本地凭证：为 true 时只显示「验证中…」，不渲染表单。
// 由 App.vue 控制，避免有 key 时先挂主界面、校验完再跳回来的闪屏。
defineProps({
  booting: { type: Boolean, default: false },
})

const key = ref('')
const showKey = ref(false)

// 切换明文/密文：input 换 type 会把光标重置到开头，这里手动还原选区。
async function toggleShowKey() {
  const el = keyInput.value
  const start = el?.selectionStart
  const end = el?.selectionEnd
  showKey.value = !showKey.value
  await nextTick()
  if (!el) return
  el.focus()
  if (start != null && end != null) el.setSelectionRange(start, end)
}
const rememberMe = ref(false)
const logging = ref(false)
const keyInput = ref(null)
const connectionError = ref(false)

// 服务端冷却提示里的秒数：转成本地实时倒计时，归零后自动放开登录按钮。
const { active: lockActive, remain: lockRemain, start: startLockCountdown } = useCooldown()

watch(lockActive, (on) => {
  if (on) return
  nextTick(() => keyInput.value?.focus())
})

const wsConnected = ref(getWsConnected())
const offWsStatus = onWsStatusChange((v) => {
  wsConnected.value = v
})

// 背景星点：位置 / 大小 / 闪烁节奏随机，一次性生成，避免运行时反复计算。
const stars = Array.from({ length: 72 }, (_, i) => {
  const size = Math.random() * 2 + 1
  return {
    id: i,
    style: {
      left: `${(Math.random() * 100).toFixed(2)}%`,
      top: `${(Math.random() * 100).toFixed(2)}%`,
      width: `${size.toFixed(2)}px`,
      height: `${size.toFixed(2)}px`,
      '--o': (0.3 + Math.random() * 0.7).toFixed(2),
      animationDelay: `${(Math.random() * 4).toFixed(2)}s`,
      animationDuration: `${(2 + Math.random() * 3.5).toFixed(2)}s`,
    },
  }
})

// 点击状态点：编辑 WS 连接地址
function editWsAddress() {
  ElMessageBox.prompt(
    '编辑 WS 连接地址：可填完整地址（如 ws://127.0.0.1:8080/nebula）或路径（如 /nebula）。',
    'WS 连接地址',
    {
      confirmButtonText: '保存并重连',
      cancelButtonText: '取消',
      closeOnClickModal: false,
      inputValue: getStoredWsAddress() || DEFAULT_WS_ADDRESS,
      inputPlaceholder: '例如 ws://127.0.0.1:8080/nebula',
      inputValidator: (v) => {
        const p = (v || '').trim()
        if (p.startsWith('/')) return true
        if (/^wss?:\/\//.test(p)) return true
        return '请输入 / 开头的路径，或 ws://、wss:// 开头的完整地址'
      },
    }
  )
    .then(({ value }) => {
      saveWsAddress(value)
      location.reload()
    })
    .catch(() => {})
}

async function doLogin(k) {
  const keyToTry = k || key.value
  if (!keyToTry) return
  // 冷却期内输入框的 Enter 也要拦住：按钮已置灰，但键盘事件不受 disabled 约束。
  if (lockActive.value) return

  logging.value = true
  try {
    // 手动登录以输入的密码为准：先丢掉浏览器里残留的旧凭证，避免 WS 自动认证拿旧 key 抢先失败。
    const storedKey = localStorage.getItem('nebula_opui_key') || sessionStorage.getItem('nebula_opui_key')
    if (storedKey && storedKey !== keyToTry) {
      sessionStorage.removeItem('nebula_opui_key')
      localStorage.removeItem('nebula_opui_key')
      disconnect()
    }
    const data = await apiPost({ type: 'check_opui_key', data: { key: keyToTry } }, { noRetry: true })
    if (data.valid) {
      const storage = rememberMe.value ? localStorage : sessionStorage
      storage.setItem('nebula_opui_key', keyToTry)
      emit('login-success')
    } else {
      ElNotification({
        title: '密码错误',
        message: '登录密码不正确，请重新输入',
        type: 'error',
        duration: 3000,
      })
      key.value = ''
      await nextTick()
      keyInput.value?.focus()
    }
  } catch (e) {
    console.error('[OPUI Login]', e)
    const msg = String(e?.message || '')
    // 服务端冷却提示（密码错误次数过多，请 N 秒后重试）转成本地倒计时，不当作连接失败禁用按钮。
    if (msg.includes('秒后重试')) {
      startLockCountdown(msg)
      ElNotification({
        title: '登录受限',
        message: msg,
        type: 'error',
        duration: 3000,
      })
    } else {
      // 区分「服务器连不上」和「口令不对」：WS 没连上时重试再多也没用，
      // 只说"验证失败"会让人以为密码错了。
      const offline = !wsConnected.value
      ElNotification({
        title: offline ? '无法连接服务器' : '验证失败',
        message: offline ? '请检查网络或 WS 连接地址' : '请稍后重试',
        type: 'error',
        duration: 3000,
      })
      connectionError.value = true
    }
  } finally {
    logging.value = false
  }
}

const forgotChecking = ref(false)
const forgotVisible = ref(false)
const forgotSubmitting = ref(false)
const forgotCodeSent = ref(false)
const forgotMasked = ref('')
const forgotCode = ref('')
const forgotNewPwd = ref('')
const forgotConfirmPwd = ref('')

// 邮箱发送验证码有独立冷却：点击忘记密码时从服务端同步剩余秒数，本地独自倒计时解锁发送按钮。
const {
  active: sendLockActive,
  remain: sendLockRemain,
  start: startSendLock,
  stop: stopSendLock,
} = useCooldown()
// 确认重置与登录共用服务端冷却计数，前端同样用倒计时禁用确认按钮。
const { active: resetLockActive, remain: resetLockRemain, start: startResetLock } = useCooldown()

const captchaVisible = ref(false)
const captchaImage = ref('')
const captchaCode = ref('')
const captchaLoading = ref(false)
const captchaSending = ref(false)

// 忘记密码入口：先检查面板是否绑定邮箱；未配置提示不可用，已配置则同步邮箱冷却。
async function openForgot() {
  if (forgotChecking.value) return
  forgotChecking.value = true
  try {
    const d = await apiPost({ type: 'opui_email_ready', data: {} }, { noRetry: true })
    if (!d || d.bound !== true) {
      ElMessage.warning('此功能未配置')
      return
    }
    forgotCode.value = ''
    forgotNewPwd.value = ''
    forgotConfirmPwd.value = ''
    forgotCodeSent.value = false
    forgotMasked.value = ''
    stopSendLock()
    const remain = Number(d.cooldown) || 0
    if (remain > 0) startSendLock(`请 ${remain} 秒后重试`)
    forgotVisible.value = true
  } catch (e) {
    ElMessage.error(e?.message || '检查邮箱配置失败')
  } finally {
    forgotChecking.value = false
  }
}

// 打开图形验证码弹窗并加载图片。
function openCaptcha() {
  if (sendLockActive.value) return
  captchaCode.value = ''
  captchaImage.value = ''
  captchaVisible.value = true
  loadCaptcha()
}

// 加载图形验证码。
async function loadCaptcha() {
  if (captchaLoading.value) return
  captchaLoading.value = true
  try {
    const d = await apiPost({ type: 'get_email_captcha', data: {} }, { noRetry: true })
    captchaImage.value = (d && d.image) || ''
    captchaCode.value = ''
  } catch (e) {
    ElMessage.error(e?.message || '获取图形验证码失败')
  } finally {
    captchaLoading.value = false
  }
}

// 校验图形验证码通过后发送邮箱验证码，成功后进入发送冷却倒计时。
async function confirmSendResetCode() {
  const code = captchaCode.value.trim()
  if (!code) {
    ElMessage.warning('请输入图形验证码')
    return
  }
  if (captchaSending.value || sendLockActive.value) return
  captchaSending.value = true
  try {
    const d = await apiPost(
      { type: 'send_reset_email_code', data: { captcha_code: code } },
      { noRetry: true },
    )
    forgotCodeSent.value = true
    forgotMasked.value = (d && d.account) || ''
    captchaVisible.value = false
    const remain = Number(d && d.cooldown) || 0
    if (remain > 0) startSendLock(`请 ${remain} 秒后重试`)
    ElMessage.success('验证码已发送到绑定邮箱，请查收')
  } catch (e) {
    const msg = String(e?.message || '')
    // 邮箱发送独立冷却：只警告并倒计时，不影响登录冷却计数。
    if (msg.includes('秒后重试')) {
      startSendLock(msg)
      captchaVisible.value = false
      ElNotification({
        title: '邮箱冷却中',
        message: msg,
        type: 'warning',
        duration: 3000,
      })
    } else {
      ElMessage.error(msg || '验证码发送失败')
      loadCaptcha()
    }
  } finally {
    captchaSending.value = false
  }
}

// 校验邮箱验证码并重置密码，冷却表现与登录保持一致。
async function submitForgotReset() {
  if (resetLockActive.value || forgotSubmitting.value) return
  if (!forgotCode.value.trim()) {
    ElMessage.warning('请输入验证码')
    return
  }
  if (forgotNewPwd.value.length < 6) {
    ElMessage.warning('新密码长度不能少于 6 位')
    return
  }
  if (forgotNewPwd.value !== forgotConfirmPwd.value) {
    ElMessage.warning('两次输入的新密码不一致')
    return
  }
  forgotSubmitting.value = true
  try {
    await apiPost(
      {
        type: 'reset_opui_password_by_email',
        data: { code: forgotCode.value.trim(), new_password: forgotNewPwd.value },
      },
      { noRetry: true },
    )
    ElMessage.success('密码已重置，请使用新密码登录')
    forgotVisible.value = false
    key.value = ''
    // 旧密码 / 旧快捷登录码已失效，清掉本地残留凭证避免下次刷新自动校验失败。
    sessionStorage.removeItem('nebula_opui_key')
    localStorage.removeItem('nebula_opui_key')
    disconnect()
  } catch (e) {
    const msg = String(e?.message || '')
    if (msg.includes('秒后重试')) {
      startResetLock(msg)
      ElNotification({
        title: '登录受限',
        message: msg,
        type: 'error',
        duration: 3000,
      })
    } else {
      ElMessage.error(msg || '重置失败')
    }
  } finally {
    forgotSubmitting.value = false
  }
}

onMounted(async () => {
  await nextTick()
  keyInput.value?.focus()
  connectWs().catch(() => {})
})

onUnmounted(() => {
  offWsStatus?.()
})
</script>

<style scoped>
.login-page {
  /* 标题与输入框共用同一流光周期，保证闪烁节奏一致 */
  --login-shimmer: 10s;
  min-height: 100vh;
  min-height: 100dvh;
  display: flex;
  align-items: center;
  justify-content: center;
  position: relative;
}

.ws-status-dot {
  position: fixed;
  /* 避开刘海 / 状态栏：全屏（PWA、App 内置浏览器）时固定的 16px 会正好压在时间和信号图标上 */
  top: calc(16px + var(--sat, 0px));
  right: calc(16px + var(--sar, 0px));
  width: 14px;
  height: 14px;
  border-radius: 50%;
  border: none;
  padding: 0;
  cursor: pointer;
  z-index: 10;
}

.ws-status-dot.ws-on {
  background: var(--el-color-success);
  box-shadow: 0 0 6px rgba(103, 194, 58, 0.6);
}

.ws-status-dot.ws-off {
  background: var(--el-color-danger);
  box-shadow: 0 0 6px rgba(245, 108, 108, 0.6);
}

.login-card {
  position: relative;
  z-index: 1;
  width: min(360px, 92%);
  padding: 40px 36px;
  background: color-mix(in srgb, var(--el-bg-color) 66%, transparent);
  border: 1px solid color-mix(in srgb, var(--el-border-color-lighter) 65%, transparent);
  border-radius: 16px;
  text-align: center;
  -webkit-backdrop-filter: blur(20px) saturate(150%);
  backdrop-filter: blur(20px) saturate(150%);
  box-shadow: 0 16px 44px color-mix(in srgb, #000 18%, transparent);
  animation:
    card-in 0.55s cubic-bezier(0.22, 0.9, 0.3, 1) both,
    card-glow 4.5s ease-in-out 1s infinite;
}

/* 玻璃高光：左上角一道柔和的反光，随主题自动减淡 */
.login-card::before {
  content: '';
  position: absolute;
  inset: 0;
  border-radius: inherit;
  background: linear-gradient(
    155deg,
    color-mix(in srgb, #fff 14%, transparent),
    transparent 42%
  );
  pointer-events: none;
}

/* 不支持 backdrop-filter 时退回不透明主题底色，避免卡片透成一片 */
@supports not ((backdrop-filter: blur(1px)) or (-webkit-backdrop-filter: blur(1px))) {
  .login-card {
    background: var(--el-bg-color);
  }
}

.login-title {
  margin: 0 0 4px;
  font-size: 28px;
  font-weight: 700;
  background: linear-gradient(
    100deg,
    var(--el-color-primary) 12%,
    var(--el-color-primary-light-5) 42%,
    var(--el-color-primary-light-3) 52%,
    var(--el-color-primary-light-5) 62%,
    var(--el-color-primary) 88%
  );
  background-size: 240% 100%;
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
  animation: title-sheen var(--login-shimmer) linear infinite;
}

.login-subtitle {
  margin: 0 0 28px;
  font-size: 14px;
  color: var(--el-text-color-secondary);
  animation: rise-in 0.5s ease 0.05s both;
}

.login-status {
  color: var(--el-text-color-secondary);
  font-size: 14px;
  animation: rise-in 0.5s ease 0.1s both;
}

/* 输入框外壳：入场光环 + 常驻流动渐变描边，聚焦时加速并外发光 */
.login-field {
  position: relative;
  margin-bottom: 16px;
  border-radius: 8px;
}

.login-field::before,
.login-field::after {
  content: '';
  position: absolute;
  z-index: 1;
  border-radius: inherit;
  pointer-events: none;
}

.login-field::before {
  inset: 0;
  padding: 1px;
  background: linear-gradient(
    115deg,
    transparent 8%,
    var(--el-color-primary) 28%,
    color-mix(in srgb, var(--el-color-primary) 55%, #b07bff) 38%,
    transparent 50%,
    var(--el-color-primary-light-3) 68%,
    transparent 84%
  );
  background-size: 240% 100%;
  -webkit-mask:
    linear-gradient(#000 0 0) content-box,
    linear-gradient(#000 0 0);
  -webkit-mask-composite: xor;
  mask:
    linear-gradient(#000 0 0) content-box,
    linear-gradient(#000 0 0);
  mask-composite: exclude;
  opacity: 0.55;
  animation: field-border-flow var(--login-shimmer) linear infinite;
  transition: opacity 0.3s ease;
}

.login-field::after {
  inset: 0;
  border: 1px solid color-mix(in srgb, var(--el-color-primary) 65%, transparent);
  opacity: 0;
  animation: field-ring 1.2s ease-out 0.2s both;
}

.login-field:focus-within {
  filter: drop-shadow(0 0 10px color-mix(in srgb, var(--el-color-primary) 35%, transparent));
}

.login-field:focus-within::before {
  opacity: 1;
}

.login-input {
  width: 100%;
  padding: 10px 40px 10px 14px;
  font-size: 14px;
  border: 1px solid var(--el-border-color);
  border-radius: 8px;
  background:
    linear-gradient(
        105deg,
        transparent 38%,
        color-mix(in srgb, var(--el-color-primary) 34%, transparent) 50%,
        transparent 62%
      )
      no-repeat,
    color-mix(in srgb, var(--el-bg-color) 72%, transparent);
  background-size: 240% 100%, 100% 100%;
  color: var(--el-text-color-primary);
  caret-color: var(--el-color-primary);
  outline: none;
  transition: border-color 0.2s;
  box-sizing: border-box;
  animation:
    field-in 0.6s cubic-bezier(0.22, 0.9, 0.3, 1) 0.1s both,
    field-sheen var(--login-shimmer) linear infinite;
}

.login-input:focus {
  border-color: var(--el-color-primary);
}

.login-eye {
  position: absolute;
  top: 0;
  bottom: 0;
  right: 6px;
  z-index: 2;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  padding: 0;
  border: none;
  border-radius: 6px;
  background: transparent;
  color: var(--el-text-color-placeholder);
  cursor: pointer;
  transition:
    color 0.2s,
    background-color 0.2s;
  animation: rise-in 0.4s ease 0.35s both;
}

.login-eye:hover {
  color: var(--el-color-primary);
  background: color-mix(in srgb, var(--el-color-primary) 12%, transparent);
}

.login-btn {
  width: 100%;
  padding: 10px 0;
  font-size: 15px;
  font-weight: 600;
  color: #fff;
  background: var(--el-color-primary);
  border: none;
  border-radius: 8px;
  cursor: pointer;
  transition: background 0.2s;
  animation: rise-in 0.5s ease 0.24s both;
}

.login-btn:hover:not(:disabled) {
  background: var(--el-color-primary-light-3);
}

.login-btn:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}

.forgot-link {
  display: block;
  margin: 12px auto 0;
  padding: 0;
  border: none;
  background: transparent;
  font-size: 13px;
  color: var(--el-color-primary);
  cursor: pointer;
  animation: rise-in 0.5s ease 0.3s both;
}

.forgot-code-row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
}

.forgot-code-row :deep(.el-button) {
  flex-shrink: 0;
}

.forgot-hint {
  margin-top: 4px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.forgot-link:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}

.captcha-row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
}

.captcha-img {
  flex-shrink: 0;
  width: 132px;
  height: 44px;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 6px;
  background: var(--el-fill-color-light);
  cursor: pointer;
}

.captcha-placeholder {
  padding: 0;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.remember-row {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
  animation: rise-in 0.5s ease 0.18s both;
}

.remember-row input[type="checkbox"] {
  accent-color: var(--el-color-primary);
  cursor: pointer;
}

@media (max-width: 768px) {
  .login-card {
    padding: 28px 20px;
  }
}

/* ---------- 载入动效：深空背景 + 轨道核心 ---------- */

.login-bg {
  position: fixed;
  inset: 0;
  z-index: 0;
  overflow: hidden;
  pointer-events: none;
  background:
    radial-gradient(circle at 50% 42%, rgba(64, 158, 255, 0.12), transparent 62%),
    radial-gradient(circle at 12% 88%, rgba(122, 92, 255, 0.1), transparent 55%);
}

.bg-grid {
  position: absolute;
  inset: 0;
  background-image:
    linear-gradient(rgba(64, 158, 255, 0.075) 1px, transparent 1px),
    linear-gradient(90deg, rgba(64, 158, 255, 0.075) 1px, transparent 1px);
  background-size: 46px 46px;
  -webkit-mask-image: radial-gradient(circle at 50% 44%, #000 0%, transparent 72%);
  mask-image: radial-gradient(circle at 50% 44%, #000 0%, transparent 72%);
  opacity: 0.55;
}

.blob {
  position: absolute;
  border-radius: 50%;
  filter: blur(72px);
  opacity: 0.5;
  animation: blob-drift 22s ease-in-out infinite alternate;
}

.blob-1 {
  width: 46vmax;
  height: 46vmax;
  top: -18vmax;
  left: -14vmax;
  background: radial-gradient(circle, rgba(64, 158, 255, 0.5), transparent 68%);
}

.blob-2 {
  width: 38vmax;
  height: 38vmax;
  right: -12vmax;
  bottom: -16vmax;
  background: radial-gradient(circle, rgba(160, 90, 255, 0.42), transparent 68%);
  animation-duration: 28s;
  animation-delay: -9s;
}

.blob-3 {
  width: 30vmax;
  height: 30vmax;
  top: 32%;
  left: 58%;
  background: radial-gradient(circle, rgba(0, 220, 200, 0.24), transparent 70%);
  animation-duration: 34s;
  animation-delay: -16s;
}

.star-field {
  position: absolute;
  inset: 0;
}

.star {
  position: absolute;
  display: block;
  border-radius: 50%;
  background: #fff;
  box-shadow: 0 0 6px rgba(190, 225, 255, 0.9);
  animation-name: star-twinkle;
  animation-timing-function: ease-in-out;
  animation-iteration-count: infinite;
}

.shooting {
  position: absolute;
  width: 130px;
  height: 1px;
  border-radius: 999px;
  background: linear-gradient(90deg, transparent, rgba(160, 215, 255, 0.9));
  opacity: 0;
}

.shooting-1 {
  top: 14%;
  left: -15%;
  animation: shooting 8s ease-in 2.4s infinite;
}

.shooting-2 {
  top: 58%;
  left: -15%;
  animation: shooting 11s ease-in 6.5s infinite;
}

/* ---------- 浅色（白天）主题：换成明亮的日间天空背景 ---------- */

:root:not(.dark) .login-bg {
  background:
    radial-gradient(circle at 50% 32%, rgba(64, 158, 255, 0.18), transparent 58%),
    radial-gradient(circle at 88% 8%, rgba(150, 160, 255, 0.24), transparent 52%),
    radial-gradient(circle at 6% 94%, rgba(80, 205, 225, 0.2), transparent 52%),
    linear-gradient(180deg, #f8fbff 0%, #eef4fc 55%, #e7effa 100%);
}

:root:not(.dark) .bg-grid {
  background-image:
    linear-gradient(rgba(64, 158, 255, 0.1) 1px, transparent 1px),
    linear-gradient(90deg, rgba(64, 158, 255, 0.1) 1px, transparent 1px);
  opacity: 0.45;
}

/* 白天不显示星星和流星：白底上的亮点和拖尾会显得脏 */
:root:not(.dark) .star-field,
:root:not(.dark) .shooting {
  display: none;
}

:root:not(.dark) .blob {
  opacity: 0.4;
  filter: blur(84px);
}

:root:not(.dark) .blob-1 {
  background: radial-gradient(circle, rgba(90, 166, 255, 0.52), transparent 70%);
}

:root:not(.dark) .blob-2 {
  background: radial-gradient(circle, rgba(165, 140, 255, 0.4), transparent 70%);
}

:root:not(.dark) .blob-3 {
  background: radial-gradient(circle, rgba(80, 210, 225, 0.3), transparent 72%);
}

/* 白天卡面用更实的白玻璃和淡蓝描边，避免在浅色背景上发灰 */
:root:not(.dark) .login-card {
  background: color-mix(in srgb, #fff 78%, transparent);
  border-color: color-mix(in srgb, var(--el-color-primary) 14%, #fff);
  box-shadow: 0 18px 48px rgba(64, 110, 180, 0.16);
}

/* 登录卡与输入区入场：卡面淡入抬升，输入框带一圈高亮描边浮现 */
@keyframes card-in {
  from {
    opacity: 0;
    transform: translateY(18px) scale(0.97);
    filter: blur(6px);
  }
  to {
    opacity: 1;
    transform: none;
    filter: none;
  }
}

@keyframes rise-in {
  from {
    opacity: 0;
    transform: translateY(10px);
  }
  to {
    opacity: 1;
    transform: none;
  }
}

@keyframes field-in {
  0% {
    opacity: 0;
    transform: translateY(14px) scale(0.94);
    filter: blur(5px);
  }
  60% {
    opacity: 1;
    transform: translateY(0) scale(1.025);
    filter: blur(0);
  }
  80% {
    transform: scale(0.995);
  }
  100% {
    opacity: 1;
    transform: none;
    filter: none;
  }
}

/* 与标题同周期、同速度的流光扫过输入框 */
@keyframes field-sheen {
  from {
    background-position: 120% 0, 0 0;
  }
  to {
    background-position: -120% 0, 0 0;
  }
}

/* 描边高光沿边框循环流动（与标题同周期同步） */
@keyframes field-border-flow {
  from {
    background-position: 120% 0;
  }
  to {
    background-position: -120% 0;
  }
}

/* 入场时从输入框向外扩散的一圈光环 */
@keyframes field-ring {
  0% {
    opacity: 0.9;
    transform: scale(0.97);
    box-shadow: 0 0 0 0 color-mix(in srgb, var(--el-color-primary) 45%, transparent);
  }
  70% {
    opacity: 0.3;
  }
  100% {
    opacity: 0;
    transform: scale(1.06);
    box-shadow: 0 0 0 12px color-mix(in srgb, var(--el-color-primary) 0%, transparent);
  }
}

@keyframes blob-drift {
  from {
    transform: translate3d(0, 0, 0) scale(1);
  }
  to {
    transform: translate3d(4vmax, -3vmax, 0) scale(1.1);
  }
}

@keyframes star-twinkle {
  0%,
  100% {
    opacity: calc(var(--o, 1) * 0.12);
    transform: scale(0.7);
  }
  50% {
    opacity: var(--o, 1);
    transform: scale(1.15);
  }
}

@keyframes shooting {
  0% {
    opacity: 0;
    transform: translate3d(0, 0, 0) rotate(34deg);
  }
  6% {
    opacity: 1;
  }
  18% {
    opacity: 1;
    transform: translate3d(125vw, 72vh, 0) rotate(34deg);
  }
  19%,
  100% {
    opacity: 0;
    transform: translate3d(125vw, 72vh, 0) rotate(34deg);
  }
}

@keyframes card-glow {
  0%,
  100% {
    box-shadow: 0 16px 44px color-mix(in srgb, #000 16%, transparent);
  }
  50% {
    box-shadow:
      0 20px 54px color-mix(in srgb, var(--el-color-primary) 20%, transparent),
      0 0 34px color-mix(in srgb, var(--el-color-primary) 26%, transparent);
  }
}

@keyframes title-sheen {
  from {
    background-position: 120% 0;
  }
  to {
    background-position: -120% 0;
  }
}

@media (prefers-reduced-motion: reduce) {
  .blob,
  .star,
  .shooting,
  .login-title,
  .login-card,
  .login-subtitle,
  .login-status,
  .login-input,
  .login-eye,
  .login-btn,
  .forgot-link,
  .remember-row,
  .login-field::before,
  .login-field::after {
    animation: none !important;
  }
}
</style>
