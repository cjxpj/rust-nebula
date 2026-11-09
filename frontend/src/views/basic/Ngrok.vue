<script setup>
import { ref, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

const { isMobile } = useMobile()

const form = ref({
  open: false,
  token: '',
  domain: '',
})

const connected = ref(false)
const publicUrl = ref('')
const lastError = ref('')
const loading = ref(false)
const saving = ref(false)
const loadFailed = ref(false)

// ================= 初始化加载 =================
async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const data = await apiPost({ type: 'get_ngrok' })
    form.value.open = Boolean(data.open)
    form.value.token = data.token || ''
    form.value.domain = data.domain || ''
    connected.value = Boolean(data.connected)
    publicUrl.value = data.url || ''
    lastError.value = data.lastError || ''
  } catch (e) {
    console.error('获取 Ngrok 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 Ngrok 配置失败')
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
      type: 'save_ngrok',
      data: {
        open: form.value.open,
        token: form.value.token,
        domain: form.value.domain,
      },
    })
    ElMessage.success('配置已保存')
    await loadConfig()
  } catch (e) {
    console.error('保存 Ngrok 配置失败:', e)
    ElMessage.error(e?.message || '保存配置失败')
  } finally {
    saving.value = false
  }
}

onMounted(loadConfig)
</script>

<template>
  <div class="page">
    <ElForm :model="form" v-loading="loading" :label-position="isMobile ? 'top' : 'right'">
      <ElFormItem label="启用 Ngrok">
        <ElSwitch
          v-model="form.open"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
        />
      </ElFormItem>

      <ElFormItem label="Ngrok 密钥">
        <ElInput
          v-model="form.token"
          placeholder="ngrok authtoken"
          show-password
          :disabled="loadFailed"
        />
      </ElFormItem>

      <ElFormItem label="绑定域名">
        <ElInput
          v-model="form.domain"
          placeholder="example.ngrok.app（留空使用随机域名）"
          :disabled="loadFailed"
        />
        <div class="form-hint">
          纯词库实现，无需安装 ngrok 软件；本地目标固定为核心服务器
        </div>
      </ElFormItem>

      <ElFormItem label="连接状态">
        <ElTag :type="connected ? 'success' : 'info'" size="small">
          {{ connected ? '运行中' : '未运行' }}
        </ElTag>
        <span v-if="publicUrl" class="url-text">{{ publicUrl }}</span>
        <span v-if="lastError" class="error-text">{{ lastError }}</span>
      </ElFormItem>

      <ElFormItem>
        <div class="form-actions">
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
  color: var(--el-color-primary);
  font-size: 12px;
}

.error-text {
  margin-left: 8px;
  color: var(--el-color-danger);
  font-size: 12px;
}

@media (max-width: 768px) {
  .form-actions :deep(.el-button) {
    width: 100%;
  }
}
</style>
