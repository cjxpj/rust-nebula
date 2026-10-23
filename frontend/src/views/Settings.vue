<script setup>
import { ref, inject, onMounted } from 'vue'
import { Refresh } from '@element-plus/icons-vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

const logout = inject('logout')

/* ================= 面板配置（保存密码时回传，避免覆盖启用/路径/跨域） ================= */
const opuiConfig = ref({ open: false, path: '', cors: false })
const loading = ref(false)
const loadFailed = ref(false)
const savingOpui = ref(false)

async function loadConfig() {
  loading.value = true
  loadFailed.value = false
  try {
    const opuiData = await apiPost({ type: 'get_opui' })
    opuiConfig.value.open = Boolean(opuiData.open)
    opuiConfig.value.path = opuiData.path || ''
    opuiConfig.value.cors = Boolean(opuiData.cors)
  } catch (e) {
    console.error('获取 OPUI 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 OPUI 配置失败')
  } finally {
    loading.value = false
  }
}

/* ================= 二次验证弹窗 ================= */
async function promptAuthPassword() {
  try {
    const { value } = await ElMessageBox.prompt(
      '请输入当前登录密码以验证身份',
      '二次验证',
      {
        inputType: 'password',
        inputValidator: (v) => (v && v.trim() ? true : '请输入当前登录密码'),
        confirmButtonText: '验证',
        cancelButtonText: '取消',
        closeOnClickModal: false,
        closeOnPressEscape: false,
      }
    )
    return value.trim()
  } catch (e) {
    return null
  }
}

/* ================= 设置登录密码（需二次验证） ================= */
const newPassword = ref('')

async function savePassword() {
  const pwd = newPassword.value.trim()
  if (!pwd) {
    ElMessage.warning('请输入新密码')
    return
  }
  const auth = await promptAuthPassword()
  if (auth === null) return
  savingOpui.value = true
  try {
    await apiPost({
      type: 'save_opui',
      data: {
        open: opuiConfig.value.open,
        path: opuiConfig.value.path,
        password: pwd,
        auth_password: auth,
        cors: opuiConfig.value.cors,
      },
    }, { noRetry: true })
    ElMessage.success('登录密码已保存')
    newPassword.value = ''
    ElMessage.warning('登录密码已变更，请重新登录')
    logout()
  } catch (e) {
    console.error('保存登录密码失败:', e)
    if (e && e.message === 'auth_password_invalid') {
      ElMessage.error('当前登录密码错误')
    } else {
      ElMessage.error('保存登录密码失败')
    }
  } finally {
    savingOpui.value = false
  }
}

/* ================= 重置随机密码（二次确认 + 二次验证，弹窗告知） ================= */
async function resetRandomPassword() {
  // 二次确认：先弹确认框，避免误触
  try {
    await ElMessageBox.confirm(
      '将生成一个新的随机登录密码并替换当前密码，是否继续？',
      '重置登录密码',
      { confirmButtonText: '继续', cancelButtonText: '取消', type: 'warning' }
    )
  } catch (e) {
    return // 取消
  }
  const auth = await promptAuthPassword()
  if (auth === null) return
  savingOpui.value = true
  try {
    const data = await apiPost({ type: 'reset_opui_password', data: { auth_password: auth } }, { noRetry: true })
    if (data && data.password) {
      await ElMessageBox.alert(
        `新的登录密码已生成，请复制保存：<br><br><b>${data.password}</b>`,
        '重置登录密码',
        { confirmButtonText: '我知道了', dangerouslyUseHTMLString: true }
      )
      ElMessage.warning('登录密码已变更，请重新登录')
      logout()
    }
  } catch (e) {
    console.error('重置登录密码失败:', e)
    if (e && e.message === 'auth_password_invalid') {
      ElMessage.error('当前登录密码错误')
    } else {
      ElMessage.error('重置登录密码失败')
    }
  } finally {
    savingOpui.value = false
  }
}

/* ================= 文件锁（开关 / 锁密码） ================= */
const fileLock = ref({ enabled: true, hasPassword: false })
const lockPassword = ref('')
const savingLock = ref(false)

async function loadFileLock() {
  try {
    const d = await apiPost({ type: 'get_file_lock' }, { noRetry: true })
    fileLock.value.enabled = Boolean(d && d.enabled)
    fileLock.value.hasPassword = Boolean(d && d.has_password)
  } catch (e) {
    console.error('获取文件锁配置失败:', e)
  }
}

// 开关：关闭需要锁密码（未设置锁密码时用面板登录密码）
async function toggleFileLock(on) {
  if (!on) {
    let pwd
    try {
      ;({ value: pwd } = await ElMessageBox.prompt(
        fileLock.value.hasPassword ? '请输入文件锁密码以关闭文件锁' : '未设置锁密码，请输入面板登录密码以关闭文件锁',
        '关闭文件锁',
        { inputType: 'password', confirmButtonText: '关闭', cancelButtonText: '取消', closeOnClickModal: false },
      ))
    } catch (e) {
      return
    }
    savingLock.value = true
    try {
      const d = await apiPost(
        { type: 'save_file_lock', data: { enabled: false, lock_password: (pwd || '').trim() } },
        { noRetry: true },
      )
      fileLock.value.enabled = Boolean(d && d.enabled)
      fileLock.value.hasPassword = Boolean(d && d.has_password)
      ElMessage.success('文件锁已关闭')
    } catch (e) {
      ElMessage.error(e && e.message === 'lock_password_invalid' ? '锁密码错误' : '关闭文件锁失败')
    } finally {
      savingLock.value = false
    }
    return
  }
  try {
    const d = await apiPost({ type: 'save_file_lock', data: { enabled: true } }, { noRetry: true })
    fileLock.value.enabled = Boolean(d && d.enabled)
    ElMessage.success('文件锁已启用')
  } catch (e) {
    ElMessage.error('启用文件锁失败')
  }
}

// 保存锁密码（留空 → 使用面板登录密码），需二次验证当前登录密码
async function saveLockPassword() {
  const auth = await promptAuthPassword()
  if (auth === null) return
  savingLock.value = true
  try {
    const d = await apiPost(
      { type: 'save_file_lock', data: { password: lockPassword.value.trim(), auth_password: auth } },
      { noRetry: true },
    )
    fileLock.value.enabled = Boolean(d && d.enabled)
    fileLock.value.hasPassword = Boolean(d && d.has_password)
    lockPassword.value = ''
    ElMessage.success(fileLock.value.hasPassword ? '文件锁密码已保存' : '已改为使用面板登录密码')
  } catch (e) {
    ElMessage.error(e && e.message === 'auth_password_invalid' ? '当前登录密码错误' : '保存文件锁密码失败')
  } finally {
    savingLock.value = false
  }
}

/* ================= 绑定邮箱 / 更换邮箱 ================= */
const emailBound = ref(false)
const emailAccount = ref('')
const emailDialogVisible = ref(false)
const emailSending = ref(false)
const emailConfirming = ref(false)
const emailCodeSent = ref(false)
const emailCode = ref('')
const emailForm = ref({ server: '', port: '465', account: '', password: '', nickname: '' })

// 拉取当前绑定邮箱（不返回 SMTP 密码）
async function loadEmail() {
  try {
    const d = await apiPost({ type: 'get_opui_email' }, { noRetry: true })
    emailBound.value = Boolean(d && d.bound)
    emailAccount.value = (d && d.account) || ''
    if (d) {
      emailForm.value.server = d.server || ''
      emailForm.value.port = d.port || '465'
      emailForm.value.nickname = d.nickname || ''
    }
  } catch (e) {
    console.error('获取邮箱绑定失败:', e)
  }
}

function openEmailDialog() {
  emailCode.value = ''
  emailCodeSent.value = false
  // 更换邮箱时预填当前账号，其余参数沿用；密码出于安全需重新输入
  emailForm.value.account = emailBound.value ? emailAccount.value : ''
  emailForm.value.password = ''
  emailDialogVisible.value = true
}

// 发送绑定/更换邮箱验证码（发往填写的邮箱账号）
async function sendBindCode() {
  const f = emailForm.value
  if (!f.server.trim() || !f.port.trim() || !f.account.trim() || !f.password) {
    ElMessage.warning('请填写邮件服务器、端口、邮箱账号与密码')
    return
  }
  emailSending.value = true
  try {
    await apiPost(
      {
        type: 'send_bind_email_code',
        data: {
          server: f.server.trim(),
          port: f.port.trim(),
          account: f.account.trim(),
          password: f.password,
          nickname: f.nickname.trim(),
        },
      },
      { noRetry: true },
    )
    emailCodeSent.value = true
    ElMessage.success('验证码已发送到该邮箱，请查收')
  } catch (e) {
    ElMessage.error(e?.message || '验证码发送失败')
  } finally {
    emailSending.value = false
  }
}

// 校验验证码并保存绑定
async function confirmBindEmail() {
  if (!emailCode.value.trim()) {
    ElMessage.warning('请输入邮箱收到的验证码')
    return
  }
  emailConfirming.value = true
  try {
    await apiPost(
      { type: 'confirm_bind_email', data: { code: emailCode.value.trim() } },
      { noRetry: true },
    )
    ElMessage.success('邮箱绑定成功')
    emailDialogVisible.value = false
    await loadEmail()
  } catch (e) {
    ElMessage.error(e?.message || '绑定失败')
  } finally {
    emailConfirming.value = false
  }
}

onMounted(() => {
  loadConfig()
  loadFileLock()
  loadEmail()
})
</script>

<template>
  <div class="page">
    <!-- 登录密码区块 -->
    <div class="sec-head">
      <span class="sec-line sec-line-l"></span>
      <h3 class="card-title">登录密码</h3>
      <span class="sec-line sec-line-r"></span>
    </div>
    <ElForm v-loading="loading" :label-position="isMobile ? 'top' : 'right'">
      <ElFormItem label="设置密码">
        <ElInput
          v-model="newPassword"
          placeholder="输入新密码"
          show-password
          :disabled="loadFailed"
        >
          <template #suffix>
            <ElButton text :icon="Refresh" :disabled="loadFailed" @click="resetRandomPassword" title="重置随机密码" />
            <ElButton text type="primary" :disabled="loadFailed" @click="savePassword" title="保存密码">
              保存密码
            </ElButton>
          </template>
        </ElInput>
        <div class="form-hint">
          密码采用单向加密存储，仅保存哈希，无法查看原密码
        </div>
      </ElFormItem>
    </ElForm>

    <!-- 文件锁区块 -->
    <div class="sec-head sec-head-gap">
      <span class="sec-line sec-line-l"></span>
      <h3 class="card-title">文件锁</h3>
      <span class="sec-line sec-line-r"></span>
    </div>
    <ElForm :label-position="isMobile ? 'top' : 'right'">
      <ElFormItem label="启用文件锁">
        <div class="lock-switch-row">
          <ElSwitch :model-value="fileLock.enabled" :loading="savingLock" @change="toggleFileLock" />
          <span class="lock-switch-state">{{ fileLock.enabled ? '已启用' : '已关闭' }}</span>
        </div>
        <div class="form-hint">
          关闭后所有文件锁失效；关闭操作需要输入锁密码（未设置时使用面板登录密码）
        </div>
      </ElFormItem>
      <ElFormItem label="锁密码">
        <ElInput
          v-model="lockPassword"
          show-password
          :placeholder="fileLock.hasPassword ? '输入新锁密码（留空改为使用面板密码）' : '留空则使用面板登录密码'"
        >
          <template #suffix>
            <ElButton text type="primary" :loading="savingLock" @click="saveLockPassword" title="保存锁密码">
              保存
            </ElButton>
          </template>
        </ElInput>
        <div class="form-hint">
          文件管理中被锁定的文件打开、编辑、删除需输入此密码；未单独设置时使用面板登录密码
        </div>
      </ElFormItem>
    </ElForm>

    <!-- 绑定邮箱区块 -->
    <div class="sec-head sec-head-gap">
      <span class="sec-line sec-line-l"></span>
      <h3 class="card-title">绑定邮箱</h3>
      <span class="sec-line sec-line-r"></span>
    </div>
    <ElForm :label-position="isMobile ? 'top' : 'right'">
      <ElFormItem label="绑定邮箱">
        <div class="email-row">
          <span class="email-state">{{ emailBound ? emailAccount : '未绑定' }}</span>
          <ElButton @click="openEmailDialog">
            {{ emailBound ? '更换邮箱' : '绑定邮箱' }}
          </ElButton>
        </div>
        <div class="form-hint">
          绑定后可用于忘记登录密码时通过邮箱验证码重置；更换邮箱需重新验证
        </div>
      </ElFormItem>
    </ElForm>

    <!-- 绑定 / 更换邮箱 -->
    <ElDialog
      v-model="emailDialogVisible"
      :title="emailBound ? '更换邮箱' : '绑定邮箱'"
      :width="isMobile ? '92%' : '440px'"
    >
      <ElForm label-position="top" @submit.prevent>
        <ElFormItem label="邮件服务器">
          <ElInput v-model="emailForm.server" placeholder="如 smtp.qq.com" />
        </ElFormItem>
        <ElFormItem label="端口">
          <ElInput v-model="emailForm.port" placeholder="465（SSL）或 587（STARTTLS）" />
        </ElFormItem>
        <ElFormItem label="邮箱账号">
          <ElInput v-model="emailForm.account" placeholder="要绑定并验证的邮箱地址" />
        </ElFormItem>
        <ElFormItem label="邮箱密码 / 授权码">
          <ElInput
            v-model="emailForm.password"
            type="password"
            show-password
            placeholder="SMTP 密码或邮箱授权码"
          />
        </ElFormItem>
        <ElFormItem label="发件昵称">
          <ElInput v-model="emailForm.nickname" placeholder="选填，邮件发件人显示名" />
        </ElFormItem>
        <ElFormItem label="验证码">
          <div class="email-code-row">
            <ElInput v-model="emailCode" placeholder="请输入邮箱收到的 6 位验证码" />
            <ElButton :loading="emailSending" @click="sendBindCode">
              {{ emailCodeSent ? '重新发送' : '发送验证码' }}
            </ElButton>
          </div>
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="emailDialogVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="emailConfirming" @click="confirmBindEmail">
          确认绑定
        </ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
}

/* ==================== 区块标题（居中 + 两侧分隔线） ==================== */
.sec-head {
  display: flex;
  align-items: center;
  gap: 12px;
  margin: 0 0 16px;
}

.sec-head-gap {
  margin-top: 40px;
}

.sec-line {
  flex: 1;
  height: 1px;
  min-width: 24px;
}

.sec-line-l {
  background: linear-gradient(90deg, transparent, var(--el-border-color));
}

.sec-line-r {
  background: linear-gradient(90deg, var(--el-border-color), transparent);
}

.card-title {
  margin: 0;
  font-size: 16px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  white-space: nowrap;
}

.form-hint {
  margin-top: 4px;
  flex-basis: 100%;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* ==================== 文件锁 ==================== */
.lock-switch-row {
  display: flex;
  align-items: center;
  gap: 10px;
}

.lock-switch-state {
  font-size: 13px;
  color: var(--el-text-color-regular);
}

/* ==================== 绑定邮箱 ==================== */
.email-row {
  display: flex;
  align-items: center;
  gap: 12px;
}

.email-state {
  font-size: 13px;
  color: var(--el-text-color-regular);
  word-break: break-all;
}

.email-code-row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
}

.email-code-row :deep(.el-button) {
  flex-shrink: 0;
}
</style>
