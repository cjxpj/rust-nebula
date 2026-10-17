<script setup>
import { ref, onMounted, inject } from 'vue'
import { config } from '@/config.js'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { injectSandboxInstance } from './qqSandboxShared.js'

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

const form = ref({
  open: false,
  dic: 'private/bot/secluded',
  address: '',
  token: '',
  debug: false,
})

const loading = ref(false)
const saving = ref(false)
const loadFailed = ref(false)

async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const data = await apiPost({ type: 'get_secluded' })

    form.value.open = Boolean(data.open)
    form.value.dic = data.dic || 'private/bot/secluded'
    form.value.address = data.address || ''
    form.value.token = data.token || ''
    form.value.debug = Boolean(data.debug)
  } catch (e) {
    console.error('获取 Secluded 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 Secluded 配置失败')
  } finally {
    loading.value = false
  }
}

async function saveConfig() {
  if (loadFailed.value) return

  saving.value = true
  try {
    await apiPost({
        type: 'save_secluded',
        data: form.value,
      })
    ElMessage.success('配置已保存')
  } catch (e) {
    console.error('保存 Secluded 配置失败:', e)
    ElMessage.error('保存配置失败')
  } finally {
    saving.value = false
  }
}

/* ================= 沙箱测试跳转 ================= */
// 注入词库路径并跳转到独立沙箱测试页（复用 QQ 沙箱页，平台=Secluded）
const navigate = inject('navigate')
function openSandbox() {
  const dic = (form.value.dic || '').trim()
  if (!dic) return ElMessage.warning('请先填写词库路径')
  injectSandboxInstance({
    section: dic.replace(/^\/+|\/+$/g, '') || 'secluded',
    dic,
    bot_name: 'Secluded 机器人',
  }, 'secluded')
  if (navigate) navigate('qq-sandbox')
}

onMounted(loadConfig)
</script>

<template>
  <div class="page">
    <ElForm :model="form" v-loading="loading" label-width="90px" :label-position="isMobile ? 'top' : 'right'">
      <ElFormItem label="启用">
        <ElSwitch
          v-model="form.open"
          :disabled="loadFailed"
          inline-prompt
          active-text="开启"
          inactive-text="关闭"
        />
      </ElFormItem>

      <ElFormItem label="词库">
        <ElInput v-model="form.dic" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="对接地址">
        <ElInput v-model="form.address" placeholder="127.0.0.1:8080" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="令牌">
        <ElInput v-model="form.token" show-password :disabled="loadFailed" />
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
          <ElButton :disabled="loadFailed" @click="openSandbox">
            沙箱测试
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
}

@media (max-width: 768px) {
  .form-actions :deep(.el-button) {
    width: 100%;
  }
}
</style>
