<script setup>
import { ref, onMounted } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

const { isMobile } = useMobile()

const ngrokForm = ref({ open: false, token: '', domain: '' })
const ngrokConnected = ref(false)
const ngrokUrl = ref('')
const ngrokError = ref('')
const ngrokLoading = ref(false)
const ngrokSaving = ref(false)
const ngrokAvailable = ref(true)
// 加载失败的具体原因（未授权 / 接口未知 / 网络异常），供提示条显示，避免一律报成「库未加载」。
const ngrokLoadError = ref('')

// 面板事件在「打开配置」时登记；面板重载 / 恢复标签后监听可能丢失，出错时重新执行一次配置入口。
let ngrokReopenedAt = 0
async function reopenNgrokConfig() {
  if (Date.now() - ngrokReopenedAt < 30000) return
  ngrokReopenedAt = Date.now()
  try {
    await apiPost(
      { type: 'pkg_open_config', data: { name: 'Ngrok' } },
      { timeout: 30000, noRetry: true }
    )
  } catch (e) {
    console.error('重新执行 Ngrok 配置入口失败:', e)
  }
}

// 读取 Ngrok 穿透配置与当前连接状态
async function loadNgrok(attempt = 0) {
  if (attempt === 0) ngrokLoading.value = true
  try {
    const data = await apiPost({ type: 'get_ngrok' }, { noRetry: true })
    ngrokAvailable.value = true
    ngrokForm.value.open = Boolean(data.open)
    ngrokForm.value.token = data.token || ''
    ngrokForm.value.domain = data.domain || ''
    ngrokConnected.value = Boolean(data.connected)
    ngrokUrl.value = data.url || ''
    ngrokError.value = data.lastError || ''
    ngrokLoadError.value = ''
  } catch (e) {
    console.error('获取 Ngrok 配置失败:', e)
    if (attempt === 0 && String(e?.message || '').includes('未知的接口类型')) {
      await reopenNgrokConfig()
    }
    if (attempt < 4) {
      await new Promise((resolve) => setTimeout(resolve, 600))
      return loadNgrok(attempt + 1)
    }
    ngrokAvailable.value = false
    ngrokLoadError.value = e?.message || ''
  } finally {
    if (attempt === 0) ngrokLoading.value = false
  }
}

// 保存 Ngrok 穿透配置并刷新连接状态
async function saveNgrok() {
  ngrokSaving.value = true
  try {
    await apiPost({
      type: 'save_ngrok',
      data: {
        open: ngrokForm.value.open,
        token: ngrokForm.value.token,
        domain: ngrokForm.value.domain,
      },
    })
    ElMessage.success('Ngrok 配置已保存')
    await loadNgrok()
  } catch (e) {
    console.error('保存 Ngrok 配置失败:', e)
    ElMessage.error(e?.message || '保存 Ngrok 配置失败')
  } finally {
    ngrokSaving.value = false
  }
}

onMounted(loadNgrok)
</script>

<template>
  <div class="page">
    <div class="sec-head">
      <span class="sec-line sec-line-l"></span>
      <h3 class="card-title">Ngrok</h3>
      <span class="sec-line sec-line-r"></span>
    </div>

    <ElAlert
      v-if="!ngrokAvailable"
      type="warning"
      :closable="false"
      show-icon
      :title="ngrokLoadError ? `加载 Ngrok 配置失败：${ngrokLoadError}` : '未加载 Ngrok 库，无法读取或保存配置'"
    />
    <ElForm
      v-else
      v-loading="ngrokLoading"
      :model="ngrokForm"
      :label-position="isMobile ? 'top' : 'right'"
    >
      <ElFormItem label="启用 Ngrok">
        <ElSwitch v-model="ngrokForm.open" inline-prompt active-text="开启" inactive-text="关闭" />
      </ElFormItem>

      <ElFormItem label="Ngrok 密钥">
        <ElInput v-model="ngrokForm.token" placeholder="ngrok authtoken" show-password />
      </ElFormItem>

      <ElFormItem label="绑定域名">
        <ElInput v-model="ngrokForm.domain" placeholder="example.ngrok.app（留空使用随机域名）" />
        <div class="form-hint">
          纯词库实现，无需安装 ngrok 软件；本地目标固定为核心服务器
        </div>
      </ElFormItem>

      <ElFormItem label="连接状态">
        <ElTag :type="ngrokConnected ? 'success' : 'info'" size="small">
          {{ ngrokConnected ? '运行中' : '未运行' }}
        </ElTag>
        <span v-if="ngrokUrl" class="url-text">{{ ngrokUrl }}</span>
        <span v-if="ngrokError" class="error-text">{{ ngrokError }}</span>
      </ElFormItem>

      <ElFormItem>
        <div class="form-actions">
          <ElButton type="primary" :loading="ngrokSaving" @click="saveNgrok">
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
