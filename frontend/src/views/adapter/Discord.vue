<script setup>
import { ref, computed, onMounted, inject } from 'vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { injectSandboxInstance } from './botSandboxShared.js'

const { isMobile } = useMobile()

// 邀请链接的默认权限位：查看频道 1024 + 发送消息 2048 + 附加文件 32768 + 读取历史 65536。
const INVITE_PERMISSIONS = '99328'
// 公钥是 32 字节 Ed25519 公钥，十六进制表示固定 64 位。
const PUBLIC_KEY_RE = /^[0-9a-f]{64}$/i

const form = ref({
  open: false,
  dic: 'private/bot/discord',
  mode: 'ws',
  token: '',
  appid: '',
  publickey: '',
  path: '/discord/interactions',
  intents: '37377',
  gateway: '',
  api: '',
  debug: false,
})

const isHttp = computed(() => form.value.mode === 'http')

// 回调地址：Discord 后台 Interactions Endpoint URL 要填这个完整地址。
const callbackUrl = computed(() => {
  const path = (form.value.path || '').trim()
  if (!path) return ''
  const origin = typeof window === 'undefined' ? '' : window.location.origin
  return `${origin}${path.startsWith('/') ? path : `/${path}`}`
})

// 应用 ID 只用于拼官方邀请链接，不参与鉴权。
const inviteUrl = computed(() => {
  const id = (form.value.appid || '').trim()
  if (!id) return ''
  return `https://discord.com/oauth2/authorize?client_id=${id}&scope=bot%20applications.commands&permissions=${INVITE_PERMISSIONS}`
})

async function copyText(text, okMsg) {
  if (!text) return
  try {
    await navigator.clipboard.writeText(text)
    ElMessage.success(okMsg)
  } catch (e) {
    console.error('复制失败:', e)
    ElMessage.error('复制失败，请手动选择复制')
  }
}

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
    form.value.mode = data.mode === 'http' ? 'http' : 'ws'
    form.value.token = data.token || ''
    form.value.appid = data.appid || ''
    form.value.publickey = data.publickey || ''
    form.value.path = data.path || '/discord/interactions'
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

  const token = (form.value.token || '').trim()
  const appid = (form.value.appid || '').trim()
  const publickey = (form.value.publickey || '').trim()
  const path = (form.value.path || '').trim()

  if (!token) return ElMessage.error('Bot Token 不能为空')

  if (isHttp.value) {
    if (!appid) return ElMessage.error('HTTP 回调模式下应用 ID 不能为空')
    if (!publickey) return ElMessage.error('HTTP 回调模式下公钥不能为空')
    if (!PUBLIC_KEY_RE.test(publickey)) return ElMessage.error('公钥应为 64 位十六进制（32 字节）')
    if (!path) return ElMessage.error('HTTP 回调模式下回调路径不能为空')
  }

  form.value.token = token
  form.value.appid = appid
  form.value.publickey = publickey
  form.value.path = path

  saving.value = true
  try {
    await apiPost({
      type: 'save_discord',
      data: form.value,
    })
    ElMessage.success('配置已保存，重载后生效')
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

      <ElFormItem label="接入方式">
        <ElRadioGroup v-model="form.mode" :disabled="loadFailed">
          <ElRadioButton value="ws">网关长连接（WS）</ElRadioButton>
          <ElRadioButton value="http">HTTP 回调（Interactions）</ElRadioButton>
        </ElRadioGroup>
        <div class="field-hint">二选一。WS 收普通消息；HTTP 收斜杠命令与按钮，需要公网 HTTPS 地址。</div>
      </ElFormItem>

      <ElFormItem label="Bot Token">
        <ElInput v-model="form.token" show-password :disabled="loadFailed" />
        <div class="field-hint">两种方式都必填：网关 IDENTIFY 与 REST 发送都用它。</div>
      </ElFormItem>

      <ElFormItem label="应用 ID">
        <ElInput
          v-model="form.appid"
          :placeholder="isHttp ? 'Application ID，HTTP 回调必填' : 'Application ID，仅用于拼邀请链接'"
          :disabled="loadFailed"
        />
      </ElFormItem>

      <ElFormItem label="公钥">
        <ElInput
          v-model="form.publickey"
          :placeholder="isHttp ? 'Public Key，64 位十六进制' : 'Public Key，仅 HTTP 回调需要'"
          :disabled="loadFailed"
        />
        <div class="field-hint">
          {{ isHttp ? '用于校验 Discord 回调签名（Ed25519），只验入站请求。' : '网关模式下不参与鉴权，可留空。' }}
        </div>
      </ElFormItem>

      <ElFormItem v-if="isHttp" label="回调路径">
        <ElInput v-model="form.path" placeholder="/discord/interactions" :disabled="loadFailed" />
        <div class="separator"></div>
        <ElInput :model-value="callbackUrl" readonly placeholder="填写回调路径后自动生成" />
        <div class="invite-actions">
          <ElButton size="small" :disabled="!callbackUrl" @click="copyText(callbackUrl, '回调地址已复制')">
            复制回调地址
          </ElButton>
        </div>
        <div class="field-hint">填到开发者后台 Interactions Endpoint URL；必须是可公网访问的 HTTPS 地址。</div>
      </ElFormItem>

      <ElFormItem label="邀请链接">
        <ElInput :model-value="inviteUrl" readonly placeholder="填写应用 ID 后自动生成" />
        <div class="invite-actions">
          <ElButton size="small" :disabled="!inviteUrl" @click="copyText(inviteUrl, '邀请链接已复制')">复制</ElButton>
        </div>
      </ElFormItem>

      <template v-if="!isHttp">
        <ElFormItem label="网关意向">
          <ElInput v-model="form.intents" :disabled="loadFailed">
            <template #append>intents</template>
          </ElInput>
        </ElFormItem>

        <ElFormItem label="网关地址">
          <ElInput v-model="form.gateway" placeholder="wss://gateway.discord.gg/?v=10&encoding=json" :disabled="loadFailed" />
        </ElFormItem>
      </template>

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

.field-hint {
  font-size: 12px;
  line-height: 1.5;
  color: var(--el-text-color-secondary);
}

.separator {
  height: 8px;
}

.invite-actions {
  width: 100%;
  display: flex;
  justify-content: flex-end;
  margin-top: 4px;
}

@media (max-width: 768px) {
  .form-actions :deep(.el-button) {
    width: 100%;
  }
}
</style>
