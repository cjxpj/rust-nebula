<script setup>
import { ref, onMounted, inject } from 'vue'
import { config } from '@/config.js'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { injectSandboxInstance } from './qqSandboxShared.js'

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

/* ================= 表单数据 ================= */
const form = ref({
  open: false, // 启用
  dic: 'private/bot/yunhu/dic.n', // 词库
  path: 'yunhu-bot', // 访问路径
  secret: '', // 密钥
  debug: false, // 调试打印
})

const loading = ref(false)
const saving = ref(false)
const loadFailed = ref(false)

/* ================= 初始化加载 ================= */
async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const data = await apiPost({ type: 'get_yunhu' })

    form.value.open = Boolean(data.open)
    form.value.dic = data.dic || 'private/bot/yunhu/dic.n'
    form.value.path = data.path || 'yunhu-bot'
    form.value.secret = data.secret || ''
    form.value.debug = Boolean(data.debug)
  } catch (e) {
    console.error('获取 YunHu 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 YunHu 配置失败')
  } finally {
    loading.value = false
  }
}

/* ================= 保存配置 ================= */
async function saveConfig() {
  if (loadFailed.value) return

  if (!form.value.path) {
    ElMessage.error('访问路径不能为空')
    return
  }

  if (!form.value.dic) {
    ElMessage.error('词库路径不能为空')
    return
  }

  saving.value = true
  try {
    await apiPost({
        type: 'save_yunhu',
        data: {
          open: form.value.open,
          dic: form.value.dic,
          path: form.value.path,
          secret: form.value.secret,
          debug: form.value.debug,
        },
      })

    ElMessage.success('配置已保存')
  } catch (e) {
    console.error('保存 YunHu 配置失败:', e)
    ElMessage.error('保存配置失败')
  } finally {
    saving.value = false
  }
}

/* ================= 沙箱测试跳转 ================= */
// 注入词库路径并跳转到独立沙箱测试页（复用 QQ 沙箱页，平台=云湖）
const navigate = inject('navigate')
function openSandbox() {
  const dic = (form.value.dic || '').trim()
  if (!dic) return ElMessage.warning('请先填写词库路径')
  injectSandboxInstance({
    section: dic.replace(/^\/+|\/+$/g, '') || 'yunhu',
    dic,
    bot_name: '云湖机器人',
  }, 'yunhu')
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
        <ElInput v-model="form.dic" placeholder="private/bot/yunhu/dic.n" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="访问路径">
        <ElInput v-model="form.path" placeholder="yunhu-bot" :disabled="loadFailed" />
      </ElFormItem>

      <ElFormItem label="密钥">
        <ElInput v-model="form.secret" placeholder="xxx" show-password :disabled="loadFailed" />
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

      <!-- 操作区 -->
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
