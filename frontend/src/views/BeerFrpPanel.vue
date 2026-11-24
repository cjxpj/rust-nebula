<script setup>
import { ref, onMounted } from 'vue'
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

// 读取 BeerFrp 穿透配置与当前连接状态
async function loadFrp() {
  frpLoading.value = true
  try {
    const data = await apiPost({ type: 'frp_status' }, { noRetry: true })
    frpAvailable.value = true
    frpForm.value.open = Boolean(data.open)
    frpForm.value.token = data.token || ''
    frpConnected.value = Boolean(data.connected)
    frpUrl.value = data.address || ''
    frpError.value = data.lastError || ''
  } catch (e) {
    console.error('获取 BeerFrp 配置失败:', e)
    frpAvailable.value = false
    frpLoadError.value = e?.message || ''
  } finally {
    frpLoading.value = false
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

onMounted(loadFrp)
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
