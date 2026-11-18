<template>
  <div class="login-page">
    <button
      class="ws-status-dot"
      :class="wsConnected ? 'ws-on' : 'ws-off'"
      :title="wsConnected ? 'WS 已连接（点击编辑连接地址）' : 'WS 未连接（点击编辑连接地址）'"
      @click="editWsAddress"
    ></button>
    <div class="login-card">
      <h1 class="login-title">Nebula</h1>
      <p class="login-subtitle">管理面板</p>
      <div v-if="autoLogin" class="login-status">
        <span>验证中...</span>
      </div>
      <div v-else>
        <div style="margin-bottom: 16px">
          <input
            ref="keyInput"
            v-model="key"
            type="password"
            class="login-input"
            placeholder="请输入登录密码"
            @input="connectionError = false"
            @keyup.enter="doLogin()"
          />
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
          {{ logging ? '验证中...' : '登录' }}
        </button>
        <p v-if="errorText" class="login-error">{{ errorText }}</p>
        <button class="forgot-link" type="button" @click="openForgot">忘记密码？</button>
      </div>
    </div>

    <ElDialog v-model="forgotVisible" title="重置登录密码" width="min(380px, 92%)">
      <ElForm label-position="top" @submit.prevent>
        <ElFormItem label="验证码">
          <div class="forgot-code-row">
            <ElInput v-model="forgotCode" placeholder="请输入邮箱收到的验证码" />
            <ElButton :loading="forgotSending" @click="sendResetCode">
              {{ forgotCodeSent ? '重新发送' : '发送验证码' }}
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
        <ElButton type="primary" :loading="forgotSubmitting" @click="submitForgotReset">
          确认重置
        </ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<script setup>
import { ref, computed, watch, onMounted, onUnmounted, nextTick } from 'vue'
import { config } from '@/config.js'
import {
  apiPost,
  getWsConnected,
  onWsStatusChange,
  connectWs,
  getStoredWsAddress,
  saveWsAddress,
  DEFAULT_WS_ADDRESS,
} from '@/api.js'
import { useCooldown } from '@/composables/useCooldown.js'

const emit = defineEmits(['login-success'])

const key = ref('')
const rememberMe = ref(false)
const logging = ref(false)
const error = ref('')
const autoLogin = ref(false)
const keyInput = ref(null)
const connectionError = ref(false)

// 服务端冷却提示里的秒数：转成本地实时倒计时，归零后自动放开登录按钮。
const { active: lockActive, text: lockText, start: startLockCountdown } = useCooldown()
const errorText = computed(() => lockText.value || error.value)

watch(lockActive, (on) => {
  if (on) return
  error.value = ''
  nextTick(() => keyInput.value?.focus())
})

const wsConnected = ref(getWsConnected())
const offWsStatus = onWsStatusChange((v) => {
  wsConnected.value = v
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
  error.value = ''
  try {
    const data = await apiPost({ type: 'check_opui_key', data: { key: keyToTry } }, { noRetry: true })
    if (data.valid) {
      const storage = rememberMe.value ? localStorage : sessionStorage
      storage.setItem('nebula_opui_key', keyToTry)
      emit('login-success')
    } else {
      error.value = '密码错误'
      key.value = ''
      await nextTick()
      keyInput.value?.focus()
    }
  } catch (e) {
    console.error('[OPUI Login]', e)
    const msg = String(e?.message || '')
    // 服务端冷却提示（密码错误次数过多，请 N 秒后重试）转成本地倒计时，不当作连接失败禁用按钮。
    if (msg.includes('秒后重试')) {
      error.value = msg
      startLockCountdown(msg)
    } else {
      // 区分「服务器连不上」和「口令不对」：WS 没连上时重试再多也没用，
      // 只说"验证失败"会让人以为密码错了。
      error.value = wsConnected.value ? '验证失败，请稍后重试' : '无法连接服务器，请检查网络或 WS 地址'
      connectionError.value = true
    }
  } finally {
    logging.value = false
    autoLogin.value = false
  }
}

const forgotVisible = ref(false)
const forgotSending = ref(false)
const forgotSubmitting = ref(false)
const forgotCodeSent = ref(false)
const forgotMasked = ref('')
const forgotCode = ref('')
const forgotNewPwd = ref('')
const forgotConfirmPwd = ref('')

function openForgot() {
  forgotCode.value = ''
  forgotNewPwd.value = ''
  forgotConfirmPwd.value = ''
  forgotCodeSent.value = false
  forgotMasked.value = ''
  forgotVisible.value = true
}

async function sendResetCode() {
  forgotSending.value = true
  try {
    const d = await apiPost({ type: 'send_reset_email_code', data: {} }, { noRetry: true })
    forgotCodeSent.value = true
    forgotMasked.value = (d && d.account) || ''
    ElMessage.success('验证码已发送到绑定邮箱，请查收')
  } catch (e) {
    ElMessage.error(e?.message || '验证码发送失败')
  } finally {
    forgotSending.value = false
  }
}

async function submitForgotReset() {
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
  } catch (e) {
    ElMessage.error(e?.message || '重置失败')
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
  min-height: 100vh;
  min-height: 100dvh;
  display: flex;
  align-items: center;
  justify-content: center;
  position: relative;
}

.ws-status-dot {
  position: fixed;
  top: 16px;
  right: 16px;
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
  width: min(360px, 92%);
  padding: 40px 36px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 16px;
  text-align: center;
  box-shadow: 0 4px 24px rgba(0, 0, 0, 0.08);
}

.login-title {
  margin: 0 0 4px;
  font-size: 28px;
  font-weight: 700;
  color: var(--el-color-primary);
}

.login-subtitle {
  margin: 0 0 28px;
  font-size: 14px;
  color: var(--el-text-color-secondary);
}

.login-status {
  color: var(--el-text-color-secondary);
  font-size: 14px;
}

.login-input {
  width: 100%;
  padding: 10px 14px;
  font-size: 14px;
  border: 1px solid var(--el-border-color);
  border-radius: 8px;
  background: var(--el-bg-color);
  color: var(--el-text-color-primary);
  outline: none;
  transition: border-color 0.2s;
  box-sizing: border-box;
}

.login-input:focus {
  border-color: var(--el-color-primary);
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
}

.login-btn:hover:not(:disabled) {
  background: var(--el-color-primary-light-3);
}

.login-btn:disabled {
  opacity: 0.6;
  cursor: not-allowed;
}

.login-error {
  margin: 12px 0 0;
  font-size: 13px;
  color: var(--el-color-danger);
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

.remember-row {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  cursor: pointer;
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
</style>
