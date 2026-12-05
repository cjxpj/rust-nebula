<script setup>
import { ref, onMounted, onUnmounted } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

const { isMobile } = useMobile()

const frpForm = ref({ open: false, token: '' })
const frpConnected = ref(false)
const frpUrl = ref('')
const frpError = ref('')
const frpLoading = ref(false)
const frpSaving = ref(false)
const frpRestarting = ref(false)
const frpAvailable = ref(true)
const frpLoadError = ref('')

let pollTimer = null
let loading = false

// 应用状态；syncForm=false 时只刷新连接状态，避免轮询覆盖用户正在编辑的配置。
function applyStatus(data, syncForm) {
  frpAvailable.value = true
  if (syncForm) {
    frpForm.value.open = Boolean(data.open)
    frpForm.value.token = data.token || ''
  }
  frpConnected.value = Boolean(data.connected)
  frpUrl.value = data.address || ''
  frpError.value = data.lastError || ''
}

// 面板事件在「打开配置」时登记；面板重载 / 恢复标签后监听可能丢失，出错时重新执行一次配置入口。
let frpReopenedAt = 0
async function reopenFrpConfig() {
  if (Date.now() - frpReopenedAt < 30000) return
  frpReopenedAt = Date.now()
  try {
    await apiPost(
      { type: 'pkg_open_config', data: { name: 'BeerFrp' } },
      { timeout: 30000, noRetry: true }
    )
  } catch (e) {
    console.error('重新执行 BeerFrp 配置入口失败:', e)
  }
}

// 读取 BeerFrp 穿透配置与当前连接状态。
// 接口可能短暂返回「未知的接口类型」（配置入口还没执行 / 监听已丢失），
// 先尝试重新登记监听，再做几次短重试，避免把「未加载 BeerFrp 库」糊在页面上。
async function loadFrp(syncForm = true, attempt = 0) {
  if (loading) return
  loading = true
  if (attempt === 0) frpLoading.value = true
  try {
    const data = await apiPost({ type: 'frp_status' }, { noRetry: true })
    applyStatus(data, syncForm)
    frpLoadError.value = ''
  } catch (e) {
    console.error('获取 BeerFrp 配置失败:', e)
    if (attempt === 0 && String(e?.message || '').includes('未知的接口类型')) {
      await reopenFrpConfig()
    }
    if (attempt < 4) {
      loading = false
      await new Promise((resolve) => setTimeout(resolve, 600))
      return loadFrp(syncForm, attempt + 1)
    }
    frpAvailable.value = false
    frpLoadError.value = e?.message || ''
  } finally {
    loading = false
    if (attempt === 0) frpLoading.value = false
  }
}

// 保存 BeerFrp 穿透配置并刷新连接状态
async function saveFrp() {
  frpSaving.value = true
  try {
    await apiPost({
      type: 'frp_save',
      data: {
        open: frpForm.value.open,
        token: frpForm.value.token,
      },
    })
    ElMessage.success('BeerFrp 配置已保存')
    await loadFrp()
  } catch (e) {
    console.error('保存 BeerFrp 配置失败:', e)
    ElMessage.error(e?.message || '保存 BeerFrp 配置失败')
  } finally {
    frpSaving.value = false
  }
}

// 触发 BeerFrp 隧道重连
async function restartFrp() {
  frpRestarting.value = true
  try {
    await apiPost({ type: 'frp_restart' })
    ElMessage.success('已触发重连')
    await loadFrp()
  } catch (e) {
    console.error('重连 BeerFrp 隧道失败:', e)
    ElMessage.error(e?.message || '重连失败')
  } finally {
    frpRestarting.value = false
  }
}

onMounted(() => {
  loadFrp()
  // 隧道连接是后台异步完成的：定时刷新状态，避免首次启动一直停在「未连接」。
  pollTimer = setInterval(() => {
    if (frpSaving.value || frpRestarting.value) return
    loadFrp(false, 99)
  }, 3000)
})

onUnmounted(() => {
  if (pollTimer) clearInterval(pollTimer)
  pollTimer = null
})
</script>

<template>
  <div class="page">
    <div class="sec-head">
      <span class="sec-line sec-line-l"></span>
      <h3 class="card-title">BeerFrp</h3>
      <span class="sec-line sec-line-r"></span>
    </div>

    <ElAlert
      v-if="!frpAvailable"
      type="warning"
      :closable="false"
      show-icon
      :title="frpLoadError ? `加载 BeerFrp 配置失败：${frpLoadError}` : '未加载 BeerFrp 库，无法读取或保存配置'"
    />
    <ElForm
      v-else
      v-loading="frpLoading"
      :model="frpForm"
      :label-position="isMobile ? 'top' : 'right'"
    >
      <ElFormItem label="启用 BeerFrp">
        <ElSwitch v-model="frpForm.open" inline-prompt active-text="开启" inactive-text="关闭" />
      </ElFormItem>

      <ElFormItem label="密钥">
        <ElInput v-model="frpForm.token" placeholder="BeerWebFrp 服务端令牌的 secret" show-password />
        <div class="form-hint">
          服务端固定 wss://frp.cjxpj.com/api/ws，本地目标固定为核心服务器；密钥留空为匿名连接（公网地址随机，每次重连变化）
        </div>
      </ElFormItem>

      <ElFormItem label="连接状态">
        <ElTag :type="frpConnected ? 'success' : 'info'" size="small">
          {{ frpConnected ? '已连接' : '未连接' }}
        </ElTag>
        <span v-if="frpUrl" class="url-text">{{ frpUrl }}</span>
        <span v-if="frpError" class="error-text">{{ frpError }}</span>
      </ElFormItem>

      <ElFormItem>
        <div class="form-actions">
          <ElButton :loading="frpRestarting" @click="restartFrp">重连</ElButton>
          <ElButton type="primary" :loading="frpSaving" @click="saveFrp">
            保存配置
          </ElButton>
        </div>
      </ElFormItem>
    </ElForm>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
}

.sec-head {
  display: flex;
  align-items: center;
  gap: 12px;
  margin: 0 0 16px;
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

.url-text {
  margin-left: 8px;
  font-size: 12px;
  color: var(--el-color-primary);
  word-break: break-all;
}

.error-text {
  margin-left: 8px;
  font-size: 12px;
  color: var(--el-color-danger);
}

.form-actions {
  width: 100%;
  display: flex;
  justify-content: flex-end;
}

.form-hint {
  margin-top: 4px;
  flex-basis: 100%;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

@media (max-width: 768px) {
  .form-actions :deep(.el-button) {
    width: 100%;
  }
}
</style>
