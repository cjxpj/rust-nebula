<script setup>
import { ref, onMounted, inject } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { injectSandboxInstance } from './botSandboxShared.js'

const { isMobile } = useMobile()

const form = ref({
  open: false,
  dic: 'private/bot/discord',
  token: '',
  intents: '37377',
  gateway: '',
  api: '',
  debug: false,
})

const loading = ref(false)
const saving = ref(false)
const loadFailed = ref(false)

async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const data = await apiPost({ type: 'get_discord' })

    form.value.open = Boolean(data.open)
    form.value.dic = data.dic || 'private/bot/discord'
    form.value.token = data.token || ''
    form.value.intents = data.intents || '37377'
    form.value.gateway = data.gateway || ''
    form.value.api = data.api || ''
    form.value.debug = Boolean(data.debug)
  } catch (e) {
    console.error('获取 Discord 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 Discord 配置失败')
  } finally {
    loading.value = false
  }
}

async function saveConfig() {
  if (loadFailed.value) return
  if (!form.value.token) return ElMessage.error('Bot Token 不能为空')

  saving.value = true
  try {
    await apiPost({
      type: 'save_discord',
      data: form.value,
    })
    ElMessage.success('配置已保存')
  } catch (e) {
    console.error('保存 Discord 配置失败:', e)
    ElMessage.error('保存配置失败')
  } finally {
    saving.value = false
  }
}

const navigate = inject('navigate')
function openSandbox() {
  const dic = (form.value.dic || '').trim()
  if (!dic) return ElMessage.warning('请先填写词库路径')
  injectSandboxInstance({
    section: dic.replace(/^\/+|\/+$/g, '') || 'discord',
    dic,
    bot_name: 'Discord机器人',
  }, 'discord')
  if (navigate) navigate('bot-sandbox')
}

onMounted(loadConfig)
</script>

<template>
  <div class="page">
    <ElForm :model="form" v-loading="loading" label-width="100px" :label-position="isMobile ? 'top' : 'right'">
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

      <ElFormItem label="Bot Token">
        <ElInput v-model="form.token" show-password :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="网关意向">
        <ElInput v-model="form.intents" :disabled="loadFailed">
          <template #append>intents</template>
        </ElInput>
      </ElFormItem>

      <ElFormItem label="网关地址">
        <ElInput v-model="form.gateway" placeholder="wss://gateway.discord.gg/?v=10&encoding=json" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="接口地址">
        <ElInput v-model="form.api" placeholder="https://discord.com/api/v10" :disabled="loadFailed" />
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
