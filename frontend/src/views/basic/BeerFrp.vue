<script setup>
import { ref, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

const { isMobile } = useMobile()

const form = ref({
  open: false,
  token: '',
})

const connected = ref(false)
const publicUrl = ref('')
const lastError = ref('')
const loading = ref(false)
const saving = ref(false)
const reconnecting = ref(false)
const loadFailed = ref(false)

// ================= 初始化加载 =================
async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const data = await apiPost({ type: 'frp_status' })
    form.value.open = Boolean(data.open)
    form.value.token = data.token || ''
    connected.value = Boolean(data.connected)
    publicUrl.value = data.address || ''
    lastError.value = data.lastError || ''
  } catch (e) {
    console.error('获取 BeerFrp 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 BeerFrp 配置失败')
  } finally {
    loading.value = false
  }
}

// ================= 保存配置 =================
async function saveConfig() {
  if (loadFailed.value) return

  saving.value = true
  try {
    await apiPost({
      type: 'frp_save',
      data: {
        open: form.value.open,
        token: form.value.token,
      },
    })
    ElMessage.success('配置已保存')
    await loadConfig()
  } catch (e) {
    console.error('保存 BeerFrp 配置失败:', e)
    ElMessage.error(e?.message || '保存配置失败')
  } finally {
    saving.value = false
  }
}

// ================= 重连 =================
async function restartTunnel() {
  reconnecting.value = true
  try {
    await apiPost({ type: 'frp_restart' })
    ElMessage.success('已触发重连')
    await loadConfig()
  } catch (e) {
    console.error('重连 BeerFrp 隧道失败:', e)
    ElMessage.error(e?.message || '重连失败')
  } finally {
    reconnecting.value = false
  }
}

onMounted(loadConfig)
</script>

<template>
  <div class="page">
    <ElForm :model="form" v-loading="loading" :label-position="isMobile ? 'top' : 'right'">
      <ElFormItem label="启用 BeerFrp">
        <ElSwitch
          v-model="form.open"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
        />
      </ElFormItem>

      <ElFormItem label="密钥">
        <ElInput
          v-model="form.token"
          placeholder="BeerWebFrp 服务端令牌的 secret"
          show-password
          :disabled="loadFailed"
        />
        <div class="form-hint">
          服务端固定 wss://frp.cjxpj.com/api/ws，本地目标固定为核心服务器；密钥留空为匿名连接（公网地址随机，每次重连变化）
        </div>
      </ElFormItem>

      <ElFormItem label="连接状态">
        <ElTag :type="connected ? 'success' : 'info'" size="small">
          {{ connected ? '已连接' : '未连接' }}
        </ElTag>
        <span v-if="publicUrl" class="url-text">{{ publicUrl }}</span>
        <span v-if="lastError" class="error-text">{{ lastError }}</span>
      </ElFormItem>

      <ElFormItem>
        <div class="form-actions">
          <ElButton :loading="reconnecting" :disabled="loadFailed" @click="restartTunnel">
            重连
          </ElButton>
          <ElButton type="primary" :loading="saving" :disabled="loadFailed" @click="saveConfig">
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

.form-actions {
  width: 100%;
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

.form-hint {
  width: 100%;
  margin-top: 4px;
  color: var(--el-text-color-secondary);
  font-size: 12px;
  line-height: 1.4;
}

.url-text {
  margin-left: 8px;
  font-size: 12px;
  color: var(--el-color-primary);
  word-break: break-all;
}

.error-text {
  margin-left: 8px;
  color: var(--el-color-danger);
  font-size: 12px;
}

@media (max-width: 768px) {
  .form-actions {
    flex-direction: column;
  }

  .form-actions :deep(.el-button) {
    width: 100%;
    margin-left: 0;
  }
}
</style>
