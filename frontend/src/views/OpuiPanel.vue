<script setup>
import { ref, computed, onMounted, inject, watch } from 'vue'
import { Refresh, Link, Upload, CircleClose, Connection, Sunny, Moon, Monitor, Iphone } from '@element-plus/icons-vue'
import { apiPost } from '@/api.js'
import { uploadFileTo } from '@/fileUpload.js'
import { useMobile } from '@/composables/useMobile.js'
import { setFormatOnSave } from '@/panelPrefs.js'

const { isMobile } = useMobile()
const logout = inject('logout', () => {})

const opuiForm = ref({
  open: false,
  path: '',
  cors: false,
  doc_public: false,
  doc_path: '/docs',
  format_on_save: false,
  autostart: false,
  background: false,
  start_hidden: false,
})

// 启动隐藏窗口依赖后台运行：关闭后台运行开关时同步关闭它。
watch(
  () => opuiForm.value.background,
  (on) => {
    if (!on) opuiForm.value.start_hidden = false
  },
)

const savedOpui = ref({ ...opuiForm.value })
const loading = ref(false)
const savingField = ref('')
const loadFailed = ref(false)
const hasQuickToken = ref(false)
const hasPassword = ref(false)
const activeTab = ref('opui')

// ================= 初始化加载 OPUI =================
async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const opuiData = await apiPost({ type: 'get_opui' })

    opuiForm.value.open = Boolean(opuiData.open)
    opuiForm.value.path = opuiData.path || ''
    opuiForm.value.cors = Boolean(opuiData.cors)
    opuiForm.value.doc_public = opuiData.doc_public === true
    opuiForm.value.doc_path = opuiData.doc_path || '/docs'
    opuiForm.value.format_on_save = opuiData.format_on_save === true
    opuiForm.value.autostart = opuiData.autostart === true
    opuiForm.value.background = opuiData.background === true
    opuiForm.value.start_hidden = opuiForm.value.background && opuiData.start_hidden === true
    hasQuickToken.value = Boolean(opuiData.has_quick_token)
    hasPassword.value = Boolean(opuiData.has_password)
    savedOpui.value = { ...opuiForm.value }
  } catch (e) {
    console.error('获取 OPUI 配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取 OPUI 配置失败')
  } finally {
    loading.value = false
  }
}

// 局部保存面板配置：只提交传入字段，未提交字段由服务端保留原值；
// 按顺序串行发送，避免快速切换开关时旧请求覆盖新状态。
let opuiSaveChain = Promise.resolve()
function patchOpui(patch) {
  if (loadFailed.value) return Promise.resolve(false)
  const run = async () => {
    try {
      await apiPost({ type: 'save_opui', data: patch })
      if (Object.prototype.hasOwnProperty.call(patch, 'format_on_save')) {
        setFormatOnSave(Boolean(patch.format_on_save))
      }
      return true
    } catch (e) {
      console.error('保存面板配置失败:', e)
      ElMessage.error(e && e.message ? e.message : '保存失败')
      return false
    }
  }
  const task = opuiSaveChain.then(run, run)
  opuiSaveChain = task.catch(() => {})
  return task
}

// 开关实时生效：成功后记录已保存值，失败时回滚开关状态。
async function onSwitchChange(field, value) {
  if (loadFailed.value) return
  if (field === 'start_hidden' && !opuiForm.value.background) {
    opuiForm.value.start_hidden = false
    return
  }
  const ok = await patchOpui({ [field]: value })
  if (!ok) {
    opuiForm.value[field] = savedOpui.value[field]
    if (field === 'background') {
      opuiForm.value.start_hidden = savedOpui.value.start_hidden
    }
    return
  }
  savedOpui.value[field] = value
  if (field === 'background' && !value) {
    opuiForm.value.start_hidden = false
    savedOpui.value.start_hidden = false
  }
}

// 访问路径单独保存，不影响其他输入。
async function savePath() {
  const value = (opuiForm.value.path || '').trim()
  if (!value) {
    ElMessage.warning('请输入访问路径')
    return
  }
  opuiForm.value.path = value
  savingField.value = 'path'
  const ok = await patchOpui({ path: value })
  savingField.value = ''
  if (ok) {
    savedOpui.value.path = value
    ElMessage.success('访问路径已保存')
  }
}

// 文档路径单独保存，服务端校验并规整路径。
async function saveDocPath() {
  let value = (opuiForm.value.doc_path || '').trim()
  if (!value) value = '/docs'
  opuiForm.value.doc_path = value
  savingField.value = 'doc_path'
  const ok = await patchOpui({ doc_path: value })
  savingField.value = ''
  if (ok) {
    savedOpui.value.doc_path = value
    ElMessage.success('文档路径已保存')
  }
}

// ================= 二次验证弹窗 =================
async function promptAuthPassword() {
  try {
    const { value } = await ElMessageBox.prompt(
      '请输入当前登录密码以验证身份',
      '二次验证',
      {
        inputType: 'password',
        inputValidator: (v) => (v && v.trim() ? true : '请输入当前登录密码'),
        confirmButtonText: '验证',
        cancelButtonText: '取消',
        closeOnClickModal: false,
        closeOnPressEscape: false,
      }
    )
    return value.trim()
  } catch (e) {
    return null
  }
}

// ================= 随机路径 =================
function genRandomPath() {
  const chars = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz'
  let result = ''
  for (let i = 0; i < 12; i++) {
    result += chars.charAt(Math.floor(Math.random() * chars.length))
  }
  const cur = opuiForm.value.path.trim().replace(/^\/+/, '')
  const prefix = cur ? cur.split('/')[0] : 'nebula'
  opuiForm.value.path = prefix + '/' + result
}

// ================= 快捷登录码（需二次验证） =================
async function genQuickToken() {
  const auth = await promptAuthPassword()
  if (auth === null) return
  try {
    const data = await apiPost({ type: 'generate_quick_token', data: { auth_password: auth } }, { noRetry: true })
    if (data && data.token) {
      hasQuickToken.value = true
      const base = window.location.origin + window.location.pathname.replace(/\/+$/, '')
      const url = `${base}?key=${data.token}`
      try {
        await navigator.clipboard.writeText(url)
        ElMessage.success('快捷登录链接已复制到剪贴板')
      } catch (e) {
      }
      await ElMessageBox.alert(
        `新的快捷登录码已生成：<br><br><b>${data.token}</b><br><br>快捷登录链接（get 参数）：<br><span style="word-break:break-all;color:var(--el-color-primary)">${url}</span>`,
        '快捷登录码',
        { confirmButtonText: '我知道了', dangerouslyUseHTMLString: true }
      )
    }
  } catch (e) {
    console.error('生成快捷登录码失败:', e)
    if (e && e.message === 'auth_password_invalid') {
      ElMessage.error('当前登录密码错误')
    } else {
      ElMessage.error('生成快捷登录码失败')
    }
  }
}

const DEFAULT_BG = ''

const newPassword = ref('')
const savingPwd = ref(false)

// 保存登录密码：首次设置无需验证，之后修改需二次验证当前登录密码
async function savePassword() {
  const pwd = newPassword.value.trim()
  if (!pwd) {
    ElMessage.warning('请输入新密码')
    return
  }
  const auth = hasPassword.value ? await promptAuthPassword() : ''
  if (auth === null) return
  savingPwd.value = true
  try {
    await apiPost(
      {
        type: 'save_opui',
        data: {
          password: pwd,
          auth_password: auth,
        },
      },
      { noRetry: true },
    )
    newPassword.value = ''
    hasPassword.value = true
    ElMessage.success('登录密码已保存，请重新登录')
    logout()
  } catch (e) {
    console.error('保存登录密码失败:', e)
    ElMessage.error(e && e.message === 'auth_password_invalid' ? '当前登录密码错误' : '保存登录密码失败')
  } finally {
    savingPwd.value = false
  }
}

// 重置随机密码：二次确认 + 二次验证后展示新密码
async function resetRandomPassword() {
  try {
    await ElMessageBox.confirm(
      '将生成一个新的随机登录密码并替换当前密码，是否继续？',
      '重置登录密码',
      { confirmButtonText: '继续', cancelButtonText: '取消', type: 'warning' },
    )
  } catch (e) {
    return
  }
  const auth = hasPassword.value ? await promptAuthPassword() : ''
  if (auth === null) return
  savingPwd.value = true
  try {
    const data = await apiPost(
      { type: 'reset_opui_password', data: { auth_password: auth } },
      { noRetry: true },
    )
    if (data && data.password) {
      await ElMessageBox.alert(
        `新的登录密码已生成，请复制保存：<br><br><b>${data.password}</b>`,
        '重置登录密码',
        { confirmButtonText: '我知道了', dangerouslyUseHTMLString: true },
      )
      ElMessage.warning('登录密码已变更，请重新登录')
      logout()
    }
  } catch (e) {
    console.error('重置登录密码失败:', e)
    ElMessage.error(e && e.message === 'auth_password_invalid' ? '当前登录密码错误' : '重置登录密码失败')
  } finally {
    savingPwd.value = false
  }
}

const bgConfig = inject(
  'bgConfig',
  ref({
    desktop: { light: { type: '', data: '' }, dark: { type: '', data: '' } },
    mobile: { light: { type: '', data: '' }, dark: { type: '', data: '' } },
  }),
)
const refreshBg = inject('refreshBg', () => {})

const emptyBgItem = () => ({ type: 'none', url: '', localBase64: '', color: '', opacity: 100, pendingFile: null })
const emptyBgThemes = () => ({ light: emptyBgItem(), dark: emptyBgItem() })
const cloneBgThemes = (themes) => ({
  light: { ...themes.light },
  dark: { ...themes.dark },
})

const bgDeviceMode = ref('unified')
const bgMode = ref('unified')
const bgThemes = ref({
  desktop: emptyBgThemes(),
  mobile: emptyBgThemes(),
})
const bgDevicePicked = ref(false)
const bgThemePicked = ref(false)
const bgFileInput = ref(null)
const bgLoading = ref(false)

const unifiedDevice = computed(() => bgDeviceMode.value === 'unified')
const unifiedBg = computed(() => bgMode.value === 'unified')
const activeBgDevice = computed(() => (bgDeviceMode.value === 'mobile' ? 'mobile' : 'desktop'))
const activeBgTheme = computed(() => (bgMode.value === 'dark' ? 'dark' : 'light'))

const curBg = computed(() => bgThemes.value[activeBgDevice.value][activeBgTheme.value])
const bgUnifyHint = computed(() => {
  if (unifiedDevice.value && unifiedBg.value) return '已开启统一背景，配置将同时应用到电脑与手机的亮色与暗色'
  if (unifiedDevice.value) return '设备已设为统一，保存时将同时应用到电脑与手机'
  return '主题已设为统一，保存时将同时应用到亮色与暗色'
})

function setBgDevice(mode) {
  if (mode === 'unified') {
    const cloned = cloneBgThemes(bgThemes.value[activeBgDevice.value])
    bgThemes.value.desktop = cloned
    bgThemes.value.mobile = cloneBgThemes(cloned)
  } else if (bgDeviceMode.value === 'unified') {
    bgThemes.value[mode] = cloneBgThemes(bgThemes.value.desktop)
  }
  bgDeviceMode.value = mode
  bgDevicePicked.value = true
  syncThemeModeFromConfig()
}

function setBgMode(mode) {
  if (mode === 'unified') {
    const themes = bgThemes.value[activeBgDevice.value]
    themes.light = { ...themes[activeBgTheme.value] }
    if (unifiedDevice.value) {
      bgThemes.value.mobile.light = { ...themes.light }
    }
  }
  bgMode.value = mode
  bgThemePicked.value = true
}

// 单个主题配置项 -> 后台存储项 { type, data, color, opacity }
function toBgItem(t) {
  const opacity = Number(t && t.opacity)
  const normalized = Number.isFinite(opacity) ? Math.min(100, Math.max(0, opacity)) : 100
  if (!t || t.type === 'none') {
    return { type: '', data: '', color: (t && t.color) || '', opacity: normalized }
  }
  return { type: t.type, data: t.type === 'url' ? t.url : t.localBase64, color: '', opacity: normalized }
}

// 后台存储项 { type, data, color, opacity } -> 本地编辑状态
function fromBgItem(item) {
  const opacity = Number(item && item.opacity)
  const target = {
    type: 'none',
    url: '',
    localBase64: '',
    pendingFile: null,
    color: (item && item.color) || '',
    opacity:
      item && item.opacity !== undefined && item.opacity !== null && item.opacity !== '' && Number.isFinite(opacity)
        ? Math.min(100, Math.max(0, opacity))
        : 100,
  }
  if (item && item.type) {
    target.type = item.type
    if (item.type === 'url') {
      target.url = item.data || ''
    } else if (item.type === 'local') {
      target.localBase64 = item.data || ''
    }
  }
  return target
}

function isSameBgItem(a, b) {
  return JSON.stringify(toBgItem(a)) === JSON.stringify(toBgItem(b))
}

// 未手动选择主题时，按当前设备明暗配置是否一致决定主题模式
function syncThemeModeFromConfig() {
  if (bgThemePicked.value) return
  const themes = bgThemes.value[activeBgDevice.value]
  bgMode.value = isSameBgItem(themes.light, themes.dark) ? 'unified' : 'light'
}

// 监听 HomeView 传入的 bgConfig，同步到本地状态
function syncBgFromConfig() {
  const data = bgConfig.value || {}
  for (const device of ['desktop', 'mobile']) {
    const source = data[device] || {}
    bgThemes.value[device] = {
      light: fromBgItem(source.light || {}),
      dark: fromBgItem(source.dark || {}),
    }
  }
  const sameDevice =
    isSameBgItem(bgThemes.value.desktop.light, bgThemes.value.mobile.light) &&
    isSameBgItem(bgThemes.value.desktop.dark, bgThemes.value.mobile.dark)
  if (!bgDevicePicked.value) {
    const mobileViewport = window.innerWidth < 768
    bgDeviceMode.value = sameDevice ? 'unified' : mobileViewport ? 'mobile' : 'desktop'
  }
  syncThemeModeFromConfig()
}
watch(bgConfig, syncBgFromConfig, { immediate: true })

const bgPreview = computed(() => {
  const t = curBg.value
  if (t.type === 'none') return ''
  if (t.type === 'url' && t.url) return t.url
  if (t.type === 'local' && t.localBase64) return t.localBase64
  return DEFAULT_BG
})
const bgPreviewOpacity = computed(() => {
  const v = Number(curBg.value.opacity)
  return Number.isFinite(v) ? Math.min(1, Math.max(0, v / 100)) : 1
})
const isUsingDefault = computed(() => {
  const t = curBg.value
  return !t.url && !t.localBase64 && !t.color
})

function bgThemePayload(device, applyThemeUnified) {
  const themes = bgThemes.value[device]
  const light = toBgItem(themes.light)
  const dark = applyThemeUnified ? { ...light } : toBgItem(themes.dark)
  return { light, dark }
}

// 本地背景图先上传到数据目录 private/面板/背景，配置里只保存 /nebula/bg/<文件名> 地址，
// 避免把 base64 原图塞进 WS 消息与数据库（大图会超过消息上限）。
async function uploadBgItem(item, uploaded) {
  if (!item || item.type !== 'local' || !item.pendingFile) return
  const file = item.pendingFile
  let url = uploaded.get(file)
  if (!url) {
    const rawExt = (file.name.split('.').pop() || '').toLowerCase()
    const ext = /^(png|jpe?g|gif|webp|bmp|avif)$/.test(rawExt) ? rawExt : 'png'
    const name = `bg-${Date.now()}-${Math.random().toString(36).slice(2, 8)}.${ext}`
    const renamed = new File([file], name, { type: file.type || 'application/octet-stream' })
    await uploadFileTo(renamed, 'private/面板/背景')
    url = `/nebula/bg/${name}`
    uploaded.set(file, url)
  }
  item.localBase64 = url
  item.pendingFile = null
}

// 按当前保存范围上传待保存的本地背景图，统一下沉的配置只传一份。
async function uploadPendingBgImages() {
  const uploaded = new Map()
  if (unifiedDevice.value) {
    await uploadBgItem(bgThemes.value.desktop.light, uploaded)
    if (!unifiedBg.value) await uploadBgItem(bgThemes.value.desktop.dark, uploaded)
    return
  }
  for (const device of ['desktop', 'mobile']) {
    const applyThemeUnified = activeBgDevice.value === device && unifiedBg.value
    await uploadBgItem(bgThemes.value[device].light, uploaded)
    if (!applyThemeUnified) await uploadBgItem(bgThemes.value[device].dark, uploaded)
  }
}

async function saveBg() {
  bgLoading.value = true
  try {
    const t = curBg.value
    if (t.type === 'url' && !t.url.trim()) {
      ElMessage.warning('请输入背景图链接')
      return
    }
    if (t.type === 'local' && !t.localBase64) {
      ElMessage.warning('请选择本地图片')
      return
    }
    await uploadPendingBgImages()
    let desktop
    let mobile
    if (unifiedDevice.value) {
      desktop = bgThemePayload('desktop', unifiedBg.value)
      mobile = { light: { ...desktop.light }, dark: { ...desktop.dark } }
    } else {
      desktop = bgThemePayload('desktop', activeBgDevice.value === 'desktop' && unifiedBg.value)
      mobile = bgThemePayload('mobile', activeBgDevice.value === 'mobile' && unifiedBg.value)
    }
    await apiPost({
      type: 'save_bg',
      data: { desktop, mobile },
    })
    refreshBg()
    ElMessage.success('背景图已保存，立即生效')
  } catch (e) {
    console.error('保存背景图失败:', e)
    ElMessage.error('保存背景图失败')
  } finally {
    bgLoading.value = false
  }
}

async function resetBg() {
  bgLoading.value = true
  try {
    const emptyThemes = { light: { type: '', data: '' }, dark: { type: '', data: '' } }
    await apiPost({
      type: 'save_bg',
      data: { desktop: emptyThemes, mobile: emptyThemes },
    })
    bgThemes.value = {
      desktop: emptyBgThemes(),
      mobile: emptyBgThemes(),
    }
    bgDeviceMode.value = 'unified'
    bgMode.value = 'unified'
    bgDevicePicked.value = false
    bgThemePicked.value = false
    refreshBg()
    ElMessage.success('已恢复默认背景图，立即生效')
  } catch (e) {
    console.error('恢复默认背景图失败:', e)
    ElMessage.error('恢复默认背景图失败')
  } finally {
    bgLoading.value = false
  }
}

function handleFileUpload(event) {
  const file = event.target.files[0]
  event.target.value = ''
  if (!file) return

  if (!file.type.startsWith('image/')) {
    ElMessage.error('请选择图片文件')
    return
  }

  if (file.size > 5 * 1024 * 1024) {
    ElMessage.error('图片大小不能超过 5MB')
    return
  }

  const reader = new FileReader()
  reader.onload = (e) => {
    curBg.value.localBase64 = e.target.result
    curBg.value.pendingFile = file
  }
  reader.onerror = () => {
    ElMessage.error('图片读取失败')
  }
  reader.readAsDataURL(file)
}

function triggerFileInput() {
  bgFileInput.value?.click()
}

function onPreviewClick() {
  if (curBg.value.type === 'local') {
    triggerFileInput()
  }
}

onMounted(() => {
  loadConfig()
})
</script>

<template>
  <div class="page">
    <div class="page-tabs" role="tablist" aria-label="面板配置">
      <button
        type="button"
        class="page-tab"
        :class="{ 'is-active': activeTab === 'opui' }"
        role="tab"
        :aria-selected="activeTab === 'opui'"
        @click="activeTab = 'opui'"
      >
        管理面板
      </button>
      <button
        type="button"
        class="page-tab"
        :class="{ 'is-active': activeTab === 'bg' }"
        role="tab"
        :aria-selected="activeTab === 'bg'"
        @click="activeTab = 'bg'"
      >
        自定义背景图
      </button>
    </div>
    <div v-show="activeTab === 'opui'" class="tab-pane">
      <ElForm :model="opuiForm" v-loading="loading" :label-position="isMobile ? 'top' : 'right'">
        <ElFormItem label="启用管理面板">
          <ElSwitch
            v-model="opuiForm.open"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
            @change="onSwitchChange('open', $event)"
          />
          <div class="form-hint">
            开关实时生效，关闭后管理面板将无法访问
          </div>
        </ElFormItem>

        <ElFormItem label="访问路径">
          <div class="field-row">
            <ElInput
              v-model="opuiForm.path"
              placeholder="nebula"
              :disabled="loadFailed"
              @keyup.enter="savePath"
            >
              <template #suffix>
                <ElButton
                  text
                  :icon="Refresh"
                  :disabled="loadFailed"
                  @click="genRandomPath"
                  title="随机生成访问路径"
                />
              </template>
            </ElInput>
            <ElButton type="primary" :loading="savingField === 'path'" :disabled="loadFailed" @click="savePath">
              保存
            </ElButton>
          </div>
          <div class="form-hint">
            管理面板的 URL 访问路径，可用右侧按钮随机生成，修改后点「保存」生效
          </div>
        </ElFormItem>

        <ElFormItem label="快捷登录码">
          <ElButton :disabled="loadFailed" @click="genQuickToken">
            {{ hasQuickToken ? '重置快捷登录码' : '生成快捷登录码' }}
          </ElButton>
          <div class="form-hint">
            快捷登录码为独立随机登录凭证，采用单向加密存储；更改需二次验证当前登录密码
          </div>
        </ElFormItem>

        <ElFormItem label="登录密码">
          <div class="pwd-row">
            <ElInput
              v-model="newPassword"
              type="password"
              show-password
              placeholder="输入新登录密码"
              :disabled="loadFailed"
              @keyup.enter="savePassword"
            />
            <ElButton type="primary" :loading="savingPwd" :disabled="loadFailed" @click="savePassword">
              保存密码
            </ElButton>
          </div>
          <div class="form-hint">
            未设置密码时面板只允许本机访问；设置后远程访问需先登录。首次设置无需验证，之后更改需验证当前登录密码
          </div>
          <ElButton text type="warning" :disabled="loadFailed" @click="resetRandomPassword">
            重置为随机密码
          </ElButton>
        </ElFormItem>

        <ElFormItem label="跨域开关">
          <ElSwitch
            v-model="opuiForm.cors"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
            @change="onSwitchChange('cors', $event)"
          />
          <div class="form-hint">
            允许跨域访问管理面板接口，默认关闭，开关实时生效
          </div>
        </ElFormItem>

        <ElFormItem label="公开文档">
          <ElSwitch
            v-model="opuiForm.doc_public"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
            @change="onSwitchChange('doc_public', $event)"
          />
          <div class="form-hint">
            开启后无需登录即可通过 {{ opuiForm.doc_path || '/docs' }} 查看面板文档，默认关闭；开关实时生效，关闭后该地址返回 404
          </div>
        </ElFormItem>

        <ElFormItem label="文档路径">
          <div class="field-row">
            <ElInput
              v-model="opuiForm.doc_path"
              placeholder="/docs"
              :disabled="loadFailed"
              @keyup.enter="saveDocPath"
            />
            <ElButton type="primary" :loading="savingField === 'doc_path'" :disabled="loadFailed" @click="saveDocPath">
              保存
            </ElButton>
          </div>
          <div class="form-hint">
            公开文档页的访问路径，默认 /docs；点「保存」立即生效，不能以 /nebula 开头
          </div>
        </ElFormItem>

        <ElFormItem label="保存自动格式化">
          <ElSwitch
            v-model="opuiForm.format_on_save"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
            @change="onSwitchChange('format_on_save', $event)"
          />
          <div class="form-hint">
            开启后在文件管理器保存 .n / .wn 词库会自动重排缩进，开关实时生效；关闭时可在编辑器右键菜单或 Shift+Alt+F 手动格式化
          </div>
        </ElFormItem>

        <ElFormItem label="开机自启动">
          <ElSwitch
            v-model="opuiForm.autostart"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
            @change="onSwitchChange('autostart', $event)"
          />
          <div class="form-hint">
            开启后星云程序随系统登录自动启动，关闭后移除自启动项；开关实时生效
          </div>
        </ElFormItem>

        <ElFormItem label="后台运行">
          <ElSwitch
            v-model="opuiForm.background"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
            @change="onSwitchChange('background', $event)"
          />
          <div class="form-hint">
            开启后关闭星云窗口会在任务栏「显示隐藏的图标」中保留托盘图标并继续运行，右键托盘图标可退出；默认关闭，开关实时生效
          </div>
        </ElFormItem>

        <ElFormItem label="启动隐藏窗口">
          <ElSwitch
            v-model="opuiForm.start_hidden"
            :disabled="loadFailed || !opuiForm.background"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
            @change="onSwitchChange('start_hidden', $event)"
          />
          <div class="form-hint">
            需先开启「后台运行」；开启后下次启动星云程序不显示控制台窗口，直接在任务栏「显示隐藏的图标」中以托盘图标运行，右键托盘图标可退出；默认关闭，开关实时生效
          </div>
        </ElFormItem>
      </ElForm>
    </div>

    <div v-show="activeTab === 'bg'" class="tab-pane">
      <div class="bg-toolbar">
        <ElButton text @click="resetBg" :loading="bgLoading">恢复默认</ElButton>
      </div>

      <div class="bg-dim-row">
        <span class="bg-dim-label">设备</span>
        <div class="bg-mode-tabs">
          <button
            type="button"
            :class="['bg-mode-btn', { active: bgDeviceMode === 'unified' }]"
            @click="setBgDevice('unified')"
          >
            <ElIcon><Connection /></ElIcon>
            <span>统一</span>
          </button>
          <button
            type="button"
            :class="['bg-mode-btn', { active: bgDeviceMode === 'desktop' }]"
            @click="setBgDevice('desktop')"
          >
            <ElIcon><Monitor /></ElIcon>
            <span>电脑</span>
          </button>
          <button
            type="button"
            :class="['bg-mode-btn', { active: bgDeviceMode === 'mobile' }]"
            @click="setBgDevice('mobile')"
          >
            <ElIcon><Iphone /></ElIcon>
            <span>手机</span>
          </button>
        </div>
      </div>
      <div class="bg-dim-row">
        <span class="bg-dim-label">主题</span>
        <div class="bg-mode-tabs">
          <button
            type="button"
            :class="['bg-mode-btn', { active: bgMode === 'unified' }]"
            @click="setBgMode('unified')"
          >
            <ElIcon><Connection /></ElIcon>
            <span>统一</span>
          </button>
          <button
            type="button"
            :class="['bg-mode-btn', { active: bgMode === 'light' }]"
            @click="setBgMode('light')"
          >
            <ElIcon><Sunny /></ElIcon>
            <span>亮色</span>
          </button>
          <button
            type="button"
            :class="['bg-mode-btn', { active: bgMode === 'dark' }]"
            @click="setBgMode('dark')"
          >
            <ElIcon><Moon /></ElIcon>
            <span>暗色</span>
          </button>
        </div>
      </div>
      <div v-if="unifiedDevice || unifiedBg" class="bg-unify-hint">
        <ElIcon><Connection /></ElIcon>
        <span>{{ bgUnifyHint }}</span>
      </div>

      <div class="bg-body">
        <div
          class="bg-preview"
          :class="{ 'is-pickable': curBg.type === 'local' }"
          @click="onPreviewClick"
        >
          <div v-if="!bgPreview" class="bg-preview-empty">
            <template v-if="curBg.color">
              <span class="bg-color-chip" :style="{ backgroundColor: curBg.color }"></span>
              <span>{{ curBg.color }}</span>
            </template>
            <template v-else>无背景</template>
          </div>
          <ElImage
            v-else
            :src="bgPreview"
            fit="cover"
            class="bg-preview-img"
            :style="{ opacity: bgPreviewOpacity }"
          />
          <span v-if="isUsingDefault" class="bg-preview-tag">默认</span>
          <span v-else class="bg-preview-tag bg-preview-tag-custom">自定义</span>
          <div
            v-if="curBg.type === 'local'"
            class="bg-preview-pick"
            :class="{ 'is-always': !curBg.localBase64 }"
          >
            <ElIcon><Upload /></ElIcon>
            <div class="bg-preview-pick-text">
              <span class="bg-preview-pick-title">{{ curBg.localBase64 ? '更换图片' : '选择图片' }}</span>
              <span class="bg-preview-pick-sub">JPG / PNG / GIF / WebP，≤ 5MB</span>
            </div>
          </div>
          <input
            ref="bgFileInput"
            type="file"
            accept="image/*"
            class="bg-file-input"
            @change="handleFileUpload"
          />
        </div>

        <ElForm class="bg-form" :label-position="isMobile ? 'top' : 'right'">
          <ElFormItem label="图片来源">
            <div class="bg-source-tabs">
              <button
                type="button"
                :class="['bg-source-btn', { active: curBg.type === 'none' }]"
                @click="curBg.type = 'none'"
              >
                <ElIcon><CircleClose /></ElIcon>
                <span>无背景</span>
              </button>
              <button
                type="button"
                :class="['bg-source-btn', { active: curBg.type === 'url' }]"
                @click="curBg.type = 'url'"
              >
                <ElIcon><Link /></ElIcon>
                <span>链接</span>
              </button>
              <button
                type="button"
                :class="['bg-source-btn', { active: curBg.type === 'local' }]"
                @click="curBg.type = 'local'"
              >
                <ElIcon><Upload /></ElIcon>
                <span>本地图片</span>
              </button>
            </div>
          </ElFormItem>

          <ElFormItem v-if="curBg.type === 'none'" label="背景颜色">
            <div class="bg-color-wrap">
              <ElColorPicker v-model="curBg.color" />
              <ElButton v-if="curBg.color" text @click="curBg.color = ''">清空</ElButton>
            </div>
            <div class="form-hint">
              无背景图时可设置纯色背景，留空则使用默认背景色
            </div>
          </ElFormItem>

          <ElFormItem v-if="curBg.type === 'url'" label="图片链接">
            <ElInput
              v-model="curBg.url"
              placeholder="https://example.com/bg.jpg"
            />
          </ElFormItem>

          <ElFormItem v-if="curBg.type !== 'none'" label="不透明度">
            <div class="bg-opacity-wrap">
              <ElSlider v-model="curBg.opacity" :min="0" :max="100" :step="1" />
              <span class="bg-opacity-value">{{ curBg.opacity }}%</span>
            </div>
            <div class="form-hint">
              控制背景图的不透明度，数值越小背景越淡，0% 为完全透明
            </div>
          </ElFormItem>

          <ElFormItem>
            <div class="form-actions">
              <ElButton type="primary" @click="saveBg">
                保存背景图
              </ElButton>
            </div>
          </ElFormItem>
        </ElForm>
      </div>
    </div>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
}

.page-tabs {
  display: inline-flex;
  gap: 4px;
  max-width: 100%;
  padding: 4px;
  margin-bottom: 20px;
  background: var(--el-fill-color-light);
  border-radius: 12px;
}

.page-tab {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 7px 18px;
  border: 0;
  border-radius: 9px;
  background: transparent;
  color: var(--el-text-color-regular);
  font-size: 14px;
  font-weight: 500;
  white-space: nowrap;
  cursor: pointer;
  transition:
    background 0.15s,
    color 0.15s,
    box-shadow 0.15s;
}

.page-tab:hover {
  color: var(--el-text-color-primary);
}

.page-tab.is-active {
  background: var(--el-bg-color-overlay);
  color: var(--el-color-primary);
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.14);
}

.bg-toolbar {
  display: flex;
  justify-content: flex-end;
  margin-bottom: 12px;
}

.form-actions {
  width: 100%;
  display: flex;
  justify-content: flex-end;
}

.field-row,
.pwd-row {
  width: 100%;
  display: flex;
  gap: 8px;
}

.field-row :deep(.el-input),
.pwd-row :deep(.el-input) {
  flex: 1;
}

.form-hint {
  margin-top: 4px;
  flex-basis: 100%;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

@media (max-width: 768px) {
  .page-tabs {
    display: flex;
  }

  .page-tab {
    flex: 1;
  }

  .form-actions :deep(.el-button) {
    width: 100%;
  }
}

.bg-dim-row {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 16px;
}

.bg-dim-label {
  flex: none;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  white-space: nowrap;
}

.bg-mode-tabs {
  flex: 1;
  display: flex;
  gap: 0;
  border: 1px solid var(--el-border-color);
  border-radius: 6px;
  overflow: hidden;
}

.bg-mode-btn {
  flex: 1;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 9px 16px;
  border: none;
  background: transparent;
  color: var(--el-text-color-regular);
  font-size: 13px;
  cursor: pointer;
  transition: background 0.2s, color 0.2s;
}

.bg-mode-btn .el-icon {
  font-size: 15px;
}

.bg-mode-btn:not(:last-child) {
  border-right: 1px solid var(--el-border-color);
}

.bg-mode-btn.active {
  background: var(--el-color-primary);
  color: #fff;
}

.bg-body {
  display: grid;
  grid-template-columns: 1fr;
  gap: 24px;
  align-items: start;
}

.bg-preview {
  position: relative;
  width: 100%;
  border-radius: 8px;
  overflow: hidden;
  border: 1px solid var(--el-border-color-lighter);
}

.bg-preview-img {
  width: 100%;
  height: 160px;
  display: block;
}

.bg-preview-empty {
  width: 100%;
  height: 160px;
  display: flex;
  align-items: center;
  justify-content: center;
  color: var(--el-text-color-secondary);
  font-size: 14px;
  background: var(--el-fill-color-lighter);
}

.bg-color-chip {
  display: inline-block;
  width: 16px;
  height: 16px;
  border-radius: 4px;
  margin-right: 6px;
  vertical-align: middle;
  border: 1px solid var(--el-border-color);
}

.bg-color-wrap {
  display: flex;
  align-items: center;
  gap: 8px;
}

.bg-opacity-wrap {
  width: 100%;
  display: flex;
  align-items: center;
  gap: 12px;
}

.bg-opacity-wrap :deep(.el-slider) {
  flex: 1;
}

.bg-opacity-value {
  width: 44px;
  text-align: right;
  font-size: 13px;
  color: var(--el-text-color-secondary);
  font-variant-numeric: tabular-nums;
}

.bg-preview-tag {
  position: absolute;
  top: 8px;
  right: 8px;
  padding: 2px 10px;
  border-radius: 4px;
  font-size: 12px;
  color: #fff;
  background: rgba(0, 0, 0, 0.45);
}

.bg-preview-tag-custom {
  background: var(--el-color-primary);
}

.bg-preview.is-pickable {
  cursor: pointer;
}

.bg-preview-pick {
  position: absolute;
  right: 8px;
  bottom: 8px;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 6px 10px;
  border-radius: 6px;
  color: #fff;
  background: rgba(0, 0, 0, 0.55);
  opacity: 0;
  transition: opacity 0.2s;
}

.bg-preview-pick .el-icon {
  font-size: 16px;
}

.bg-preview-pick-text {
  display: flex;
  flex-direction: column;
  line-height: 1.25;
  text-align: left;
}

.bg-preview-pick-title {
  font-size: 13px;
}

.bg-preview-pick-sub {
  font-size: 11px;
  opacity: 0.85;
}

.bg-preview.is-pickable:hover .bg-preview-pick {
  opacity: 1;
}

.bg-preview-pick.is-always {
  opacity: 1;
}

.bg-unify-hint {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-bottom: 16px;
  padding: 10px 12px;
  border-radius: 6px;
  font-size: 13px;
  color: var(--el-color-primary);
  background: var(--el-color-primary-light-9);
}

.bg-source-tabs {
  display: inline-flex;
  gap: 0;
  border: 1px solid var(--el-border-color);
  border-radius: 6px;
  overflow: hidden;
}

.bg-source-btn {
  flex: none;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  padding: 7px 18px;
  border: none;
  background: transparent;
  color: var(--el-text-color-regular);
  font-size: 14px;
  cursor: pointer;
  transition: background 0.2s, color 0.2s;
}

.bg-source-btn .el-icon {
  font-size: 16px;
}

.bg-source-btn:not(:last-child) {
  border-right: 1px solid var(--el-border-color);
}

.bg-source-btn.active {
  background: var(--el-color-primary);
  color: #fff;
}

.bg-file-input {
  display: none;
}
</style>
