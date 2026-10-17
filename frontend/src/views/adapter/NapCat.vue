<script setup>
import { ref, onMounted, onBeforeUnmount, inject } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { injectSandboxInstance } from './qqSandboxShared.js'

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

const form = ref({
  open: false,
  dic: 'private/bot/napcat',
  path: 'napcat',
  api: 'http://127.0.0.1:3000',
  secret: '',
  debug: false,
})

const loading = ref(false)
const saving = ref(false)
const loadFailed = ref(false)

/* ================= 连接状态（每 5 秒轮询 get_napcat） ================= */
const connected = ref(false)
let pollTimer = null

function connText() {
  if (!form.value.open) return '未连接'
  return connected.value ? '已连接' : '未连接'
}
function connClass() {
  if (!form.value.open) return 'off'
  return connected.value ? 'on' : 'warn'
}

async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const data = await apiPost({ type: 'get_napcat' })

    form.value.open = Boolean(data.open)
    form.value.dic = data.dic || 'private/bot/napcat'
    form.value.path = data.path || 'napcat'
    form.value.api = data.api || 'http://127.0.0.1:3000'
    form.value.secret = data.secret || ''
    form.value.debug = Boolean(data.debug)
    connected.value = Boolean(data.connected)
  } catch (e) {
    console.error('获取 NapCat 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 NapCat 配置失败')
  } finally {
    loading.value = false
  }
}

/** 仅刷新连接状态，不回写表单（避免覆盖正在编辑的内容）。 */
async function refreshStatus() {
  try {
    const data = await apiPost({ type: 'get_napcat' })
    connected.value = Boolean(data.connected)
  } catch (e) {
    /* 轮询失败静默忽略 */
  }
}

async function saveConfig() {
  if (loadFailed.value) return
  if (!form.value.api) return ElMessage.error('发送消息接口不能为空')

  saving.value = true
  try {
    await apiPost({
        type: 'save_napcat',
        data: form.value,
      })
    ElMessage.success('配置已保存')
    await refreshStatus()
  } catch (e) {
    console.error('保存 NapCat 配置失败:', e)
    ElMessage.error('保存配置失败')
  } finally {
    saving.value = false
  }
}

/* ================= 沙箱测试跳转 ================= */
// 注入词库路径并跳转到独立沙箱测试页（复用 QQ 沙箱页，平台=NapCat）
const navigate = inject('navigate')
function openSandbox() {
  const dic = (form.value.dic || '').trim()
  if (!dic) return ElMessage.warning('请先填写词库路径')
  injectSandboxInstance({
    section: dic.replace(/^\/+|\/+$/g, '') || 'napcat',
    dic,
    bot_name: 'NapCat',
  }, 'napcat')
  if (navigate) navigate('qq-sandbox')
}

onMounted(async () => {
  await loadConfig()
  pollTimer = setInterval(refreshStatus, 5000)
})

onBeforeUnmount(() => {
  if (pollTimer) { clearInterval(pollTimer); pollTimer = null }
})
</script>

<template>
  <div class="page">
    <!-- ========== 页面头部（标题 + 连接状态） ========== -->
    <div class="page-header">
      <div class="header-row">
        <div class="header-text">
          <h2 class="page-title">NapCat</h2>
          <p class="page-subtitle">对接 NapCat（OneBot11）机器人，支持 HTTP 回调 / 反向 WS / 正向 WS</p>
        </div>
        <div class="header-actions">
          <ElButton size="small" :disabled="loadFailed" @click="openSandbox">沙箱测试</ElButton>
          <span class="conn-status" :class="connClass()">
            <span class="conn-dot"></span>{{ connText() }}
          </span>
        </div>
      </div>
    </div>

    <ElForm :model="form" v-loading="loading" label-width="110px" :label-position="isMobile ? 'top' : 'right'">
      <ElFormItem label="启用">
        <ElSwitch
          v-model="form.open"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
          @change="refreshStatus"
        />
      </ElFormItem>

      <ElFormItem label="词库">
        <ElInput v-model="form.dic" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="访问路径">
        <ElInput v-model="form.path" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="发送消息接口">
        <ElInput v-model="form.api" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="密钥">
        <ElInput v-model="form.secret" show-password :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="调试打印">
        <ElSwitch
          v-model="form.debug"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
        />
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

.page-header {
  margin-bottom: 16px;
}

.header-row {
  display: flex;
  align-items: center;
  gap: 12px;
}

.header-text {
  flex: 1;
  min-width: 0;
}

.page-title {
  margin: 0;
  font-size: 20px;
  font-weight: 600;
}

.page-subtitle {
  margin: 4px 0 0;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

.header-actions {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 12px;
}

.conn-status {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12px;
  font-weight: 600;
  flex-shrink: 0;
}

.conn-dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: currentColor;
}

.conn-status.on {
  color: var(--el-color-success);
}

.conn-status.on .conn-dot {
  animation: conn-pulse 1.6s ease-in-out infinite;
}

.conn-status.warn {
  color: var(--el-color-warning);
}

.conn-status.off {
  color: var(--el-text-color-placeholder);
}

@keyframes conn-pulse {
  0% { box-shadow: 0 0 0 0 rgba(103, 194, 58, 0.45); }
  70% { box-shadow: 0 0 0 6px rgba(103, 194, 58, 0); }
  100% { box-shadow: 0 0 0 0 rgba(103, 194, 58, 0); }
}

.form-actions {
  width: 100%;
  display: flex;
  justify-content: flex-end;
}

@media (max-width: 768px) {
  .form-actions :deep(.el-button) {
    width: 100%;
  }
}
</style>
