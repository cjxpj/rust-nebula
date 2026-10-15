<script setup>
import { ref, onMounted, h } from 'vue'
import { ElCheckbox } from 'element-plus'
import { Search } from '@element-plus/icons-vue'
import { apiPost } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'

/* ================= 移动端适配 ================= */
const { isMobile } = useMobile()

/* ================= 表单数据 ================= */
const form = ref({
  open: false,
  addr: 'cloudtool',
  allow_register: false,
  dic_dir: 'cloudtool',
  logout_sec: 30,
  debug: false,
  shop_open: false,
  image_host: false,
  shop_review: true,
  image_review: true,
})

const loading = ref(false)
const saving = ref(false)
const loadFailed = ref(false)

/* ================= 初始化加载 ================= */
async function loadConfig() {
  loading.value = true
  loadFailed.value = false

  try {
    const data = await apiPost({ type: 'get_cloudtool_server' })

    form.value.open = Boolean(data.open)
    form.value.addr = data.addr || 'cloudtool'
    form.value.allow_register = Boolean(data.allow_register)
    form.value.dic_dir = data.dic_dir || 'cloudtool'
    form.value.logout_sec = data.logout_sec != null ? data.logout_sec : 30
    form.value.debug = Boolean(data.debug)
    form.value.shop_open = Boolean(data.shop_open)
    form.value.image_host = Boolean(data.image_host)
    // 审核开关默认开启（后端未返回时按开启处理）
    form.value.shop_review = data.shop_review == null ? true : Boolean(data.shop_review)
    form.value.image_review = data.image_review == null ? true : Boolean(data.image_review)
  } catch (e) {
    console.error('获取云工具服务端配置失败:', e)
    loadFailed.value = true
    ElMessage.error('获取云工具服务端配置失败')
  } finally {
    loading.value = false
  }
}

/* ================= 保存配置 ================= */
async function saveConfig(silent) {
  if (loadFailed.value) return

  if (!form.value.addr.trim()) {
    ElMessage.error('访问路径不能为空')
    return
  }
  if (!form.value.dic_dir.trim()) {
    ElMessage.error('词库目录不能为空')
    return
  }

  saving.value = true
  try {
    await apiPost({
      type: 'save_cloudtool_server',
      data: {
        open: form.value.open,
        addr: form.value.addr.trim(),
        allow_register: form.value.allow_register,
        dic_dir: form.value.dic_dir.trim(),
        logout_sec: form.value.logout_sec,
        debug: form.value.debug,
        shop_open: form.value.shop_open,
        image_host: form.value.image_host,
        shop_review: form.value.shop_review,
        image_review: form.value.image_review,
      },
    })

    if (!silent) {
      ElMessage.success('云工具服务端配置已保存')
    }
    return true
  } catch (e) {
    console.error('保存云工具服务端配置失败:', e)
    ElMessage.error('保存配置失败')
    return false
  } finally {
    saving.value = false
  }
}

/* ================= 实时开关 ================= */
function onToggleOpen() {
  if (loadFailed.value) return
  saveConfig(true)
  ElMessage.success(form.value.open ? '云工具服务端已开启' : '云工具服务端已关闭')
}

/* ================= 热更新词库 ================= */
const reloading = ref(false)

async function reloadDic() {
  if (loadFailed.value) return
  reloading.value = true
  try {
    await apiPost({ type: 'reload_cloudtool_dic' }, { noRetry: true })
    ElMessage.success('词库已更新，在线连接已自动重新加载云函数')
  } catch (e) {
    console.error('更新云工具词库失败:', e)
    ElMessage.error('更新词库失败：' + (e?.message || '未知错误'))
  } finally {
    reloading.value = false
  }
}

/* ================= 配置弹窗 ================= */
const dialogVisible = ref(false)

function openDialog() {
  if (loadFailed.value) return
  dialogVisible.value = true
}

async function saveFromDialog() {
  const ok = await saveConfig(false)
  if (ok) dialogVisible.value = false
}

/* ================= 账号管理 ================= */
const accounts = ref([])
const loadingAccounts = ref(false)
const keyword = ref('')
const page = ref(1)
const pageSize = ref(10)
const total = ref(0)

async function loadAccounts() {
  loadingAccounts.value = true
  try {
    const data = await apiPost({
      type: 'get_cloudtool_accounts',
      data: { page: page.value, page_size: pageSize.value, keyword: keyword.value.trim() },
    })
    accounts.value = Array.isArray(data.items) ? data.items : []
    total.value = data.total || 0
  } catch (e) {
    console.error('获取云工具账号列表失败:', e)
    accounts.value = []
    total.value = 0
  } finally {
    loadingAccounts.value = false
  }
}

// 搜索时回到第一页
function onSearch() {
  page.value = 1
  loadAccounts()
}

function onPageChange(p) {
  page.value = p
  loadAccounts()
}

// 累计在线时长格式化
function formatDuration(sec) {
  if (!sec) return '0 秒'
  if (sec < 60) return `${sec} 秒`
  if (sec < 3600) return `${Math.floor(sec / 60)} 分 ${sec % 60} 秒`
  if (sec < 86400) return `${Math.floor(sec / 3600)} 时 ${Math.floor((sec % 3600) / 60)} 分`
  return `${Math.floor(sec / 86400)} 天 ${Math.floor((sec % 86400) / 3600)} 时`
}

// 注册时间格式化
function formatTime(ts) {
  if (!ts) return '-'
  const d = new Date(ts * 1000)
  const pad = (n) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`
}

async function disconnectAccount(row) {
  try {
    await apiPost({ type: 'disconnect_cloudtool_account', data: { username: row.username } })
    ElMessage.success(`已断开「${row.username}」`)
    loadAccounts()
  } catch (e) {
    console.error('断开云工具账号失败:', e)
    ElMessage.error('断开失败')
  }
}

// 点击白名单开关切换：在白名单 → 移出，不在 → 加入
async function toggleWhitelist(row) {
  try {
    const data = await apiPost({
      type: row.whitelisted ? 'remove_cloudtool_whitelist' : 'add_cloudtool_whitelist',
      data: { username: row.username },
    })
    ElMessage.success(data.whitelisted ? `已将「${row.username}」加入白名单` : `已将「${row.username}」移出白名单`)
    loadAccounts()
    loadWhitelist() // 同步白名单配置页签
  } catch (e) {
    console.error('更新白名单失败:', e)
    ElMessage.error('更新白名单失败')
  }
}

// 点击审核员开关切换：授予 / 取消该账号的审核权限
async function toggleReviewer(row) {
  try {
    await apiPost({
      type: 'set_cloudtool_reviewer',
      data: { username: row.username, reviewer: !row.reviewer },
    })
    ElMessage.success(row.reviewer ? `已取消「${row.username}」的审核权限` : `已授予「${row.username}」审核权限`)
    loadAccounts()
  } catch (e) {
    console.error('更新审核权限失败:', e)
    ElMessage.error('更新审核权限失败')
  }
}

async function deleteAccount(row) {
  let delBalance = true
  const msg = h('div', null, [
    h('p', { style: 'margin: 0 0 12px;' }, `确定删除账号「${row.username}」？删除后该账号将无法登录，且不可恢复。`),
    h(ElCheckbox, {
      modelValue: delBalance,
      'onUpdate:modelValue': (v) => { delBalance = v },
    }, { default: () => '同时删除云工具余额' }),
  ])
  try {
    await ElMessageBox.confirm(msg, '删除账号', {
      type: 'warning',
      confirmButtonText: '删除',
      cancelButtonText: '取消',
    })
  } catch (e) {
    return
  }
  try {
    await apiPost({ type: 'delete_cloudtool_account', data: { username: row.username, delete_balance: delBalance } })
    ElMessage.success(delBalance ? `已删除「${row.username}」及云工具余额` : `已删除「${row.username}」`)
    loadAccounts()
  } catch (e) {
    console.error('删除云工具账号失败:', e)
    ElMessage.error('删除失败')
  }
}

/* ================= 重置密码 ================= */
const resetVisible = ref(false)
const resetForm = ref({ username: '', password: '', confirm: '' })
const loadingReset = ref(false)

function openResetPwd(row) {
  resetForm.value = { username: row.username, password: '', confirm: '' }
  resetVisible.value = true
}

async function submitResetPwd() {
  const pwd = resetForm.value.password
  if (!pwd) {
    ElMessage.warning('请输入新密码')
    return
  }
  if (pwd.length < 3 || pwd.length > 64) {
    ElMessage.warning('密码长度需为 3~64 位')
    return
  }
  if (pwd !== resetForm.value.confirm) {
    ElMessage.error('两次输入的密码不一致')
    return
  }
  loadingReset.value = true
  try {
    await apiPost({ type: 'reset_cloudtool_password', data: { username: resetForm.value.username, new_password: pwd } })
    ElMessage.success(`已重置「${resetForm.value.username}」的密码`)
    resetVisible.value = false
    loadAccounts()
  } catch (e) {
    console.error('重置密码失败:', e)
    ElMessage.error(e.message || '重置失败')
  } finally {
    loadingReset.value = false
  }
}

/* ================= 编辑余额 ================= */
const balanceVisible = ref(false)
const balanceForm = ref({ username: '', value: 0 })
const loadingBalance = ref(false)

function openEditBalance(row) {
  const n = Number(row.balance)
  balanceForm.value = { username: row.username, value: Number.isFinite(n) ? n : 0 }
  balanceVisible.value = true
}

async function submitBalance() {
  const v = balanceForm.value.value
  if (v === null || v === undefined || !Number.isFinite(v) || v < 0) {
    ElMessage.warning('余额需为不小于 0 的整数')
    return
  }
  const value = Math.floor(v)
  loadingBalance.value = true
  try {
    await apiPost({ type: 'set_cloudtool_balance', data: { username: balanceForm.value.username, balance: value } })
    ElMessage.success(`已将「${balanceForm.value.username}」余额设为 ${value}`)
    balanceVisible.value = false
    loadAccounts()
  } catch (e) {
    console.error('修改余额失败:', e)
    ElMessage.error(e.message || '修改失败')
  } finally {
    loadingBalance.value = false
  }
}

/* ================= 清空全部账号 ================= */
async function clearAccounts() {
  try {
    await ElMessageBox.confirm(
      '确定清空全部账号？白名单内的账号将被保留，其余账号（含登录 token、在线连接与云工具余额）将全部删除，此操作不可恢复。',
      '清空全部账号',
      { type: 'warning', confirmButtonText: '清空', cancelButtonText: '取消' },
    )
  } catch (e) {
    return
  }
  try {
    const data = await apiPost({ type: 'clear_cloudtool_accounts' })
    ElMessage.success(data.kept ? `已清空 ${data.deleted} 个账号，白名单保留 ${data.kept} 个` : `已清空全部 ${data.deleted} 个账号`)
    page.value = 1
    loadAccounts()
  } catch (e) {
    console.error('清空云工具账号失败:', e)
    ElMessage.error('清空失败')
  }
}

/* ================= 白名单配置 ================= */
const activeTab = ref('accounts')
const whitelist = ref([])
const loadingWl = ref(false)
const wlKeyword = ref('')
const wlAddVisible = ref(false)
const wlAddName = ref('')
const loadingWlAdd = ref(false)
const wlPage = ref(1)
const wlPageSize = ref(10)
const wlTotal = ref(0)

async function loadWhitelist() {
  loadingWl.value = true
  try {
    const data = await apiPost({
      type: 'get_cloudtool_whitelist',
      data: { page: wlPage.value, page_size: wlPageSize.value, keyword: wlKeyword.value.trim() },
    })
    whitelist.value = (Array.isArray(data.items) ? data.items : []).map((name) => ({ username: name }))
    wlTotal.value = data.total || 0
  } catch (e) {
    console.error('获取白名单失败:', e)
    whitelist.value = []
    wlTotal.value = 0
  } finally {
    loadingWl.value = false
  }
}

function onWlSearch() {
  wlPage.value = 1
  loadWhitelist()
}

function onWlPageChange(p) {
  wlPage.value = p
  loadWhitelist()
}

// 账号格式：1~32 位，允许任意语言文字/数字及 _ - . @（与后端校验一致）
const CLOUD_USERNAME_RE = /^[\p{L}\p{N}_\-.@]{1,32}$/u
const CLOUD_USERNAME_RULE = '账号格式不合法：仅支持字母、数字及 _ - . @，长度 1~32 位'

function validCloudUsername(name) {
  return CLOUD_USERNAME_RE.test(name)
}

// 打开添加白名单弹窗
function openWlAdd() {
  wlAddName.value = ''
  wlAddVisible.value = true
}

async function submitWlAdd() {
  const name = wlAddName.value.trim()
  if (!name) {
    ElMessage.warning('请输入要加入白名单的账号')
    return
  }
  if (!validCloudUsername(name)) {
    ElMessage.error(CLOUD_USERNAME_RULE)
    return
  }
  loadingWlAdd.value = true
  try {
    const data = await apiPost({ type: 'add_cloudtool_whitelist', data: { username: name } })
    ElMessage.success(data.whitelisted ? `已将「${name}」加入白名单` : `「${name}」已在白名单中`)
    wlAddVisible.value = false
    onWlSearch()
    loadAccounts()
  } catch (e) {
    console.error('添加白名单失败:', e)
    ElMessage.error('添加失败')
  } finally {
    loadingWlAdd.value = false
  }
}

async function removeWl(row) {
  try {
    const data = await apiPost({ type: 'remove_cloudtool_whitelist', data: { username: row.username } })
    if (!data.whitelisted) {
      ElMessage.success(`已将「${row.username}」移出白名单`)
    }
    onWlSearch()
    loadAccounts()
  } catch (e) {
    console.error('移出白名单失败:', e)
    ElMessage.error('移出失败')
  }
}

/* ================= 编辑账号（重命名） ================= */
const editVisible = ref(false)
const editForm = ref({ username: '', newName: '' })

function openEditAccount(row) {
  editForm.value = { username: row.username, newName: '' }
  editVisible.value = true
}

async function saveEditAccount() {
  const newName = editForm.value.newName.trim()
  if (!newName) {
    ElMessage.warning('请输入新账号名')
    return
  }
  if (!validCloudUsername(newName)) {
    ElMessage.error(CLOUD_USERNAME_RULE)
    return
  }
  if (newName === editForm.value.username) {
    editVisible.value = false
    return
  }
  try {
    await apiPost({ type: 'rename_cloudtool_account', data: { username: editForm.value.username, new_name: newName } })
    ElMessage.success(`已将「${editForm.value.username}」重命名为「${newName}」`)
    editVisible.value = false
    onSearch()
    loadWhitelist() // 白名单配置页签实时同步（后端已迁移白名单）
  } catch (e) {
    console.error('重命名账号失败:', e)
    ElMessage.error(e.message || '重命名失败')
  }
}

/* ================= 资源管理与审核（词库商城 / 图床） ================= */
const REVIEW_STATUS_OPTIONS = [
  { label: '全部', value: -1 },
  { label: '待审核', value: 0 },
  { label: '已通过', value: 1 },
  { label: '已拒绝', value: 2 },
]

function reviewStatusText(s) {
  if (s === 0) return '待审核'
  if (s === 1) return '已通过'
  if (s === 2) return '已拒绝'
  return '未知'
}

function reviewStatusType(s) {
  if (s === 0) return 'warning'
  if (s === 1) return 'success'
  if (s === 2) return 'danger'
  return 'info'
}

function formatSize(bytes) {
  if (!bytes) return '0 B'
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / 1024 / 1024).toFixed(2)} MB`
}

// 词库商城资源
const shopResources = ref([])
const loadingShopRes = ref(false)
const shopKeyword = ref('')
const shopStatus = ref(-1)
const shopPage = ref(1)
const shopPageSize = ref(10)
const shopTotal = ref(0)

// 图床资源
const imageResources = ref([])
const loadingImageRes = ref(false)
const imageKeyword = ref('')
const imageStatus = ref(-1)
const imagePage = ref(1)
const imagePageSize = ref(10)
const imageTotal = ref(0)

async function loadShopResources() {
  loadingShopRes.value = true
  try {
    const data = await apiPost({
      type: 'cloud_list_resources',
      data: {
        kind: 'shop',
        keyword: shopKeyword.value.trim(),
        status: shopStatus.value,
        page: shopPage.value,
        page_size: shopPageSize.value,
      },
    })
    shopResources.value = Array.isArray(data.items) ? data.items : []
    shopTotal.value = data.total || 0
  } catch (e) {
    console.error('获取词库资源失败:', e)
    shopResources.value = []
    shopTotal.value = 0
  } finally {
    loadingShopRes.value = false
  }
}

async function loadImageResources() {
  loadingImageRes.value = true
  try {
    const data = await apiPost({
      type: 'cloud_list_resources',
      data: {
        kind: 'image',
        keyword: imageKeyword.value.trim(),
        status: imageStatus.value,
        page: imagePage.value,
        page_size: imagePageSize.value,
      },
    })
    imageResources.value = Array.isArray(data.items) ? data.items : []
    imageTotal.value = data.total || 0
  } catch (e) {
    console.error('获取图床资源失败:', e)
    imageResources.value = []
    imageTotal.value = 0
  } finally {
    loadingImageRes.value = false
  }
}

function onShopResSearch() {
  shopPage.value = 1
  loadShopResources()
}

function onShopResPageChange(p) {
  shopPage.value = p
  loadShopResources()
}

function onImageResSearch() {
  imagePage.value = 1
  loadImageResources()
}

function onImageResPageChange(p) {
  imagePage.value = p
  loadImageResources()
}

// 审核动作：approve 通过 / reject 拒绝 / delete 删除
async function reviewResource(kind, row, action) {
  const id = kind === 'shop' ? row.id : row.name
  const label = kind === 'shop' ? '词库' : '图片'
  const actionText = action === 'approve' ? '通过' : action === 'reject' ? '拒绝' : '删除'
  if (action === 'delete') {
    try {
      await ElMessageBox.confirm(`确定删除${label}「${id}」？此操作不可恢复。`, `删除${label}`, {
        type: 'warning',
        confirmButtonText: '删除',
        cancelButtonText: '取消',
      })
    } catch (e) {
      return
    }
  }
  try {
    await apiPost({ type: 'cloud_review_resource', data: { kind, id, action } })
    ElMessage.success(`已${actionText}${label}「${id}」`)
    kind === 'shop' ? loadShopResources() : loadImageResources()
  } catch (e) {
    console.error('审核资源失败:', e)
    ElMessage.error(e?.message || `${actionText}失败`)
  }
}

// 资源内容预览
const previewVisible = ref(false)
const previewLoading = ref(false)
const previewForm = ref({ kind: '', id: '', isImage: false, content: '' })

async function previewResource(kind, row) {
  const id = kind === 'shop' ? row.id : row.name
  previewForm.value = { kind, id, isImage: kind === 'image', content: '' }
  previewVisible.value = true
  previewLoading.value = true
  try {
    const data = await apiPost({ type: 'cloud_resource_content', data: { kind, id } })
    previewForm.value.content = data.content || ''
  } catch (e) {
    console.error('预览资源失败:', e)
    ElMessage.error(e?.message || '预览失败')
    previewVisible.value = false
  } finally {
    previewLoading.value = false
  }
}

// 切换页签时按需加载资源列表
function onTabChange(name) {
  if (name === 'shop') loadShopResources()
  else if (name === 'image') loadImageResources()
}

onMounted(() => {
  loadConfig()
  loadAccounts()
  loadWhitelist()
})
</script>

<template>
  <div class="page">
    <!-- 服务状态概览 -->
    <div class="status-card" :class="form.open ? 'is-on' : 'is-off'">
      <div class="status-main">
        <span class="status-dot"></span>
        <div class="status-info">
          <div class="status-title">{{ form.open ? '服务运行中' : '服务已停止' }}</div>
        </div>
      </div>
      <div class="status-switch">
        <ElButton type="primary" plain :disabled="loadFailed" @click="openDialog">设置</ElButton>
        <ElButton
          type="success"
          plain
          :loading="reloading"
          :disabled="loadFailed || !form.open"
          @click="reloadDic"
        >更新词库</ElButton>
        <ElSwitch
          v-model="form.open"
          :disabled="loadFailed"
          inline-prompt
          active-text="开"
          inactive-text="关"
          @change="onToggleOpen"
        />
      </div>
    </div>

    <!-- 页签：账号管理 / 白名单配置 / 词库资源管理 / 图床资源管理 -->
    <ElTabs v-model="activeTab" class="page-tabs" @tab-change="onTabChange">
      <!-- 账号管理 -->
      <ElTabPane label="账号管理" name="accounts">
        <div class="account-section">
          <div class="section-head">
            <h3 class="section-title">账号管理</h3>
            <div class="section-tools">
              <ElInput
                v-model="keyword"
                class="account-search"
                placeholder="搜索账号"
                clearable
                size="small"
                :prefix-icon="Search"
                @keyup.enter="onSearch"
                @clear="onSearch"
              />
              <ElButton size="small" :disabled="loadFailed" :loading="loadingAccounts" @click="loadAccounts">刷新</ElButton>
              <ElButton size="small" type="danger" plain :disabled="loadFailed" @click="clearAccounts">清空全部账号</ElButton>
            </div>
          </div>
          <template v-if="isMobile">
            <div v-if="accounts.length" v-loading="loadingAccounts" class="card-list">
              <div v-for="row in accounts" :key="row.username" class="info-card">
                <div class="info-card-head">
                  <span
                    class="account-name"
                    :title="'点击编辑账号「' + row.username + '」'"
                    @click="openEditAccount(row)"
                  >{{ row.username }}</span>
                  <span class="info-card-price balance-editable" title="点击编辑余额" @click="openEditBalance(row)">{{ row.balance }}</span>
                </div>
                <div class="info-switches">
                  <div class="info-switch-item">
                    <span class="info-switch-label">白名单</span>
                    <ElSwitch
                      :model-value="row.whitelisted"
                      size="small"
                      inline-prompt
                      active-text="白名单"
                      inactive-text="白名单"
                      :active-color="'var(--el-color-warning)'"
                      :disabled="loadFailed"
                      @change="toggleWhitelist(row)"
                    />
                  </div>
                  <div class="info-switch-item">
                    <span class="info-switch-label">审核员</span>
                    <ElSwitch
                      :model-value="row.reviewer"
                      size="small"
                      inline-prompt
                      active-text="审核"
                      inactive-text="审核"
                      :active-color="'var(--el-color-primary)'"
                      :disabled="loadFailed"
                      @change="toggleReviewer(row)"
                    />
                  </div>
                  <div class="info-switch-item">
                    <span class="info-switch-label">状态</span>
                    <ElSwitch
                      :model-value="row.online"
                      size="small"
                      inline-prompt
                      active-text="在线"
                      inactive-text="离线"
                      :disabled="!row.online || loadFailed"
                      @change="disconnectAccount(row)"
                    />
                  </div>
                </div>
                <div class="info-row">
                  <span class="info-row-label">在线时长</span>
                  <span class="info-row-value">{{ formatDuration(row.online_seconds) }}</span>
                </div>
                <div class="info-row">
                  <span class="info-row-label">注册时间</span>
                  <span class="info-row-value">{{ formatTime(row.created_at) }}</span>
                </div>
                <div class="info-card-actions">
                  <ElButton size="small" :disabled="loadFailed" @click="openResetPwd(row)">重置密码</ElButton>
                  <ElButton size="small" type="danger" plain :disabled="loadFailed" @click="deleteAccount(row)">删除</ElButton>
                </div>
              </div>
            </div>
            <div v-else v-loading="loadingAccounts" class="card-empty">暂无账号</div>
          </template>

          <ElTable
            v-else
            :data="accounts"
            v-loading="loadingAccounts"
            empty-text="暂无账号"
          >
            <ElTableColumn label="账号" min-width="210">
              <template #default="{ row }">
                <div class="account-cell">
                  <ElSwitch
                    :model-value="row.whitelisted"
                    size="small"
                    inline-prompt
                    active-text="白名单"
                    inactive-text="白名单"
                    :active-color="'var(--el-color-warning)'"
                    :disabled="loadFailed"
                    :title="row.whitelisted ? '点击移出白名单' : '点击加入白名单'"
                    @change="toggleWhitelist(row)"
                  />
                  <span class="account-name" :title="'点击编辑账号「' + row.username + '」'" @click="openEditAccount(row)">
                    {{ row.username }}
                  </span>
                </div>
              </template>
            </ElTableColumn>
            <ElTableColumn label="审核员" width="120">
              <template #default="{ row }">
                <ElSwitch
                  :model-value="row.reviewer"
                  size="small"
                  inline-prompt
                  active-text="审核"
                  inactive-text="审核"
                  :active-color="'var(--el-color-primary)'"
                  :disabled="loadFailed"
                  :title="row.reviewer ? '点击取消审核权限' : '点击授予审核权限'"
                  @change="toggleReviewer(row)"
                />
              </template>
            </ElTableColumn>
            <ElTableColumn label="状态" width="130">
              <template #default="{ row }">
                <ElSwitch
                  :model-value="row.online"
                  size="small"
                  inline-prompt
                  active-text="在线"
                  inactive-text="离线"
                  :disabled="!row.online || loadFailed"
                  :title="row.online ? (row.conn_count > 1 ? '在线连接 ×' + row.conn_count + '，点击断开' : '点击断开连接') : ''"
                  @change="disconnectAccount(row)"
                />
              </template>
            </ElTableColumn>
            <ElTableColumn label="余额" width="130">
              <template #default="{ row }">
                <span class="balance-editable" title="点击编辑余额" @click="openEditBalance(row)">{{ row.balance }}</span>
              </template>
            </ElTableColumn>
            <ElTableColumn label="累计在线时长" width="150">
              <template #default="{ row }">{{ formatDuration(row.online_seconds) }}</template>
            </ElTableColumn>
            <ElTableColumn label="注册时间" width="160">
              <template #default="{ row }">{{ formatTime(row.created_at) }}</template>
            </ElTableColumn>
            <ElTableColumn label="操作" width="150" fixed="right">
              <template #default="{ row }">
                <ElButton link type="primary" :disabled="loadFailed" @click="openResetPwd(row)">重置密码</ElButton>
                <ElButton link type="danger" :disabled="loadFailed" @click="deleteAccount(row)">删除</ElButton>
              </template>
            </ElTableColumn>
          </ElTable>
          <div v-if="total > pageSize" class="account-pager">
            <ElPagination
              layout="total, prev, pager, next"
              :total="total"
              :page-size="pageSize"
              :current-page="page"
              @current-change="onPageChange"
            />
          </div>
        </div>
      </ElTabPane>

      <!-- 白名单配置 -->
      <ElTabPane label="白名单配置" name="whitelist">
        <div class="whitelist-section">
          <div class="section-head">
            <h3 class="section-title">白名单配置</h3>
            <div class="section-tools">
              <ElInput
                v-model="wlKeyword"
                class="account-search"
                placeholder="搜索账号"
                clearable
                size="small"
                :prefix-icon="Search"
                @keyup.enter="onWlSearch"
                @clear="onWlSearch"
              />
              <ElButton size="small" type="primary" :disabled="loadFailed" @click="openWlAdd">添加</ElButton>
              <ElButton size="small" :disabled="loadFailed" :loading="loadingWl" @click="loadWhitelist">刷新</ElButton>
            </div>
          </div>
          <template v-if="isMobile">
            <div v-if="whitelist.length" v-loading="loadingWl" class="card-list">
              <div v-for="row in whitelist" :key="row.username" class="info-card">
                <div class="info-card-head">
                  <span class="info-card-title">{{ row.username }}</span>
                  <ElButton size="small" type="danger" plain :disabled="loadFailed" @click="removeWl(row)">移出</ElButton>
                </div>
              </div>
            </div>
            <div v-else v-loading="loadingWl" class="card-empty">暂无白名单账号</div>
          </template>

          <ElTable v-else :data="whitelist" v-loading="loadingWl" empty-text="暂无白名单账号">
            <ElTableColumn prop="username" label="账号" min-width="140" />
            <ElTableColumn label="操作" width="100" fixed="right">
              <template #default="{ row }">
                <ElButton link type="danger" :disabled="loadFailed" @click="removeWl(row)">移出</ElButton>
              </template>
            </ElTableColumn>
          </ElTable>
          <div v-if="wlTotal > wlPageSize" class="account-pager">
            <ElPagination
              layout="total, prev, pager, next"
              :total="wlTotal"
              :page-size="wlPageSize"
              :current-page="wlPage"
              @current-change="onWlPageChange"
            />
          </div>
        </div>
      </ElTabPane>

      <!-- 词库商城资源管理 -->
      <ElTabPane label="词库资源管理" name="shop">
        <div class="account-section">
          <div class="section-head">
            <h3 class="section-title">词库资源管理</h3>
            <div class="section-tools">
              <ElSelect v-model="shopStatus" size="small" style="width: 110px" @change="onShopResSearch">
                <ElOption v-for="o in REVIEW_STATUS_OPTIONS" :key="o.value" :label="o.label" :value="o.value" />
              </ElSelect>
              <ElInput
                v-model="shopKeyword"
                class="account-search"
                placeholder="搜索词库"
                clearable
                size="small"
                :prefix-icon="Search"
                @keyup.enter="onShopResSearch"
                @clear="onShopResSearch"
              />
              <ElButton size="small" :loading="loadingShopRes" @click="loadShopResources">刷新</ElButton>
            </div>
          </div>
          <template v-if="isMobile">
            <div v-if="shopResources.length" v-loading="loadingShopRes" class="card-list">
              <div v-for="row in shopResources" :key="row.id" class="info-card">
                <div class="info-card-head">
                  <span class="info-card-title">{{ row.name }}</span>
                  <ElTag :type="reviewStatusType(row.status)" size="small">{{ reviewStatusText(row.status) }}</ElTag>
                </div>
                <div class="info-row">
                  <span class="info-row-label">价格</span>
                  <span class="info-row-value">{{ row.price }}</span>
                </div>
                <div class="info-row">
                  <span class="info-row-label">上传者</span>
                  <span class="info-row-value">{{ row.uploader || '-' }}</span>
                </div>
                <div class="info-row">
                  <span class="info-row-label">上传时间</span>
                  <span class="info-row-value">{{ formatTime(row.created_at) }}</span>
                </div>
                <div class="info-row">
                  <span class="info-row-label">词库 ID</span>
                  <span class="info-row-value">{{ row.id }}</span>
                </div>
                <div class="info-card-actions">
                  <ElButton size="small" @click="previewResource('shop', row)">预览</ElButton>
                  <ElButton v-if="row.status !== 1" size="small" type="success" plain @click="reviewResource('shop', row, 'approve')">通过</ElButton>
                  <ElButton v-if="row.status !== 2" size="small" type="warning" plain @click="reviewResource('shop', row, 'reject')">拒绝</ElButton>
                  <ElButton size="small" type="danger" plain @click="reviewResource('shop', row, 'delete')">删除</ElButton>
                </div>
              </div>
            </div>
            <div v-else v-loading="loadingShopRes" class="card-empty">暂无词库资源</div>
          </template>

          <ElTable v-else :data="shopResources" v-loading="loadingShopRes" empty-text="暂无词库资源">
            <ElTableColumn prop="id" label="词库 ID" min-width="160" show-overflow-tooltip />
            <ElTableColumn prop="name" label="名称" min-width="140" show-overflow-tooltip />
            <ElTableColumn label="价格" width="90">
              <template #default="{ row }">{{ row.price }}</template>
            </ElTableColumn>
            <ElTableColumn label="上传者" width="130" show-overflow-tooltip>
              <template #default="{ row }">{{ row.uploader || '-' }}</template>
            </ElTableColumn>
            <ElTableColumn label="上传时间" width="160">
              <template #default="{ row }">{{ formatTime(row.created_at) }}</template>
            </ElTableColumn>
            <ElTableColumn label="状态" width="100">
              <template #default="{ row }">
                <ElTag :type="reviewStatusType(row.status)" size="small">{{ reviewStatusText(row.status) }}</ElTag>
              </template>
            </ElTableColumn>
            <ElTableColumn label="操作" width="220" fixed="right">
              <template #default="{ row }">
                <ElButton link type="primary" @click="previewResource('shop', row)">预览</ElButton>
                <ElButton v-if="row.status !== 1" link type="success" @click="reviewResource('shop', row, 'approve')">通过</ElButton>
                <ElButton v-if="row.status !== 2" link type="warning" @click="reviewResource('shop', row, 'reject')">拒绝</ElButton>
                <ElButton link type="danger" @click="reviewResource('shop', row, 'delete')">删除</ElButton>
              </template>
            </ElTableColumn>
          </ElTable>
          <div v-if="shopTotal > shopPageSize" class="account-pager">
            <ElPagination
              layout="total, prev, pager, next"
              :total="shopTotal"
              :page-size="shopPageSize"
              :current-page="shopPage"
              @current-change="onShopResPageChange"
            />
          </div>
        </div>
      </ElTabPane>

      <!-- 图床资源管理 -->
      <ElTabPane label="图床资源管理" name="image">
        <div class="account-section">
          <div class="section-head">
            <h3 class="section-title">图床资源管理</h3>
            <div class="section-tools">
              <ElSelect v-model="imageStatus" size="small" style="width: 110px" @change="onImageResSearch">
                <ElOption v-for="o in REVIEW_STATUS_OPTIONS" :key="o.value" :label="o.label" :value="o.value" />
              </ElSelect>
              <ElInput
                v-model="imageKeyword"
                class="account-search"
                placeholder="搜索图片"
                clearable
                size="small"
                :prefix-icon="Search"
                @keyup.enter="onImageResSearch"
                @clear="onImageResSearch"
              />
              <ElButton size="small" :loading="loadingImageRes" @click="loadImageResources">刷新</ElButton>
            </div>
          </div>
          <template v-if="isMobile">
            <div v-if="imageResources.length" v-loading="loadingImageRes" class="card-list">
              <div v-for="row in imageResources" :key="row.name" class="info-card">
                <div class="info-card-head">
                  <span class="info-card-title">{{ row.name }}</span>
                  <ElTag :type="reviewStatusType(row.status)" size="small">{{ reviewStatusText(row.status) }}</ElTag>
                </div>
                <div class="info-row">
                  <span class="info-row-label">大小</span>
                  <span class="info-row-value">{{ formatSize(row.size) }}</span>
                </div>
                <div class="info-row">
                  <span class="info-row-label">上传者</span>
                  <span class="info-row-value">{{ row.uploader || '-' }}</span>
                </div>
                <div class="info-row">
                  <span class="info-row-label">上传时间</span>
                  <span class="info-row-value">{{ formatTime(row.created_at) }}</span>
                </div>
                <div class="info-card-actions">
                  <ElButton size="small" @click="previewResource('image', row)">预览</ElButton>
                  <ElButton v-if="row.status !== 1" size="small" type="success" plain @click="reviewResource('image', row, 'approve')">通过</ElButton>
                  <ElButton v-if="row.status !== 2" size="small" type="warning" plain @click="reviewResource('image', row, 'reject')">拒绝</ElButton>
                  <ElButton size="small" type="danger" plain @click="reviewResource('image', row, 'delete')">删除</ElButton>
                </div>
              </div>
            </div>
            <div v-else v-loading="loadingImageRes" class="card-empty">暂无图床资源</div>
          </template>

          <ElTable v-else :data="imageResources" v-loading="loadingImageRes" empty-text="暂无图床资源">
            <ElTableColumn prop="name" label="文件名" min-width="180" show-overflow-tooltip />
            <ElTableColumn label="大小" width="100">
              <template #default="{ row }">{{ formatSize(row.size) }}</template>
            </ElTableColumn>
            <ElTableColumn label="上传者" width="130" show-overflow-tooltip>
              <template #default="{ row }">{{ row.uploader || '-' }}</template>
            </ElTableColumn>
            <ElTableColumn label="上传时间" width="160">
              <template #default="{ row }">{{ formatTime(row.created_at) }}</template>
            </ElTableColumn>
            <ElTableColumn label="状态" width="100">
              <template #default="{ row }">
                <ElTag :type="reviewStatusType(row.status)" size="small">{{ reviewStatusText(row.status) }}</ElTag>
              </template>
            </ElTableColumn>
            <ElTableColumn label="操作" width="220" fixed="right">
              <template #default="{ row }">
                <ElButton link type="primary" @click="previewResource('image', row)">预览</ElButton>
                <ElButton v-if="row.status !== 1" link type="success" @click="reviewResource('image', row, 'approve')">通过</ElButton>
                <ElButton v-if="row.status !== 2" link type="warning" @click="reviewResource('image', row, 'reject')">拒绝</ElButton>
                <ElButton link type="danger" @click="reviewResource('image', row, 'delete')">删除</ElButton>
              </template>
            </ElTableColumn>
          </ElTable>
          <div v-if="imageTotal > imagePageSize" class="account-pager">
            <ElPagination
              layout="total, prev, pager, next"
              :total="imageTotal"
              :page-size="imagePageSize"
              :current-page="imagePage"
              @current-change="onImageResPageChange"
            />
          </div>
        </div>
      </ElTabPane>
    </ElTabs>

    <!-- 添加白名单账号弹窗 -->
    <ElDialog
      v-model="wlAddVisible"
      title="添加白名单账号"
      :width="isMobile ? '92%' : '420px'"
      append-to-body
    >
      <ElForm :label-position="isMobile ? 'top' : 'right'" :label-width="isMobile ? undefined : '70px'" @submit.prevent>
        <ElFormItem label="账号">
          <ElInput
            v-model="wlAddName"
            placeholder="输入要加入白名单的账号"
            maxlength="32"
            clearable
            @keyup.enter="submitWlAdd"
          />
        </ElFormItem>
        <div class="form-hint" style="padding-left: 0;">仅支持字母、数字及 _ - . @，长度 1~32 位</div>
      </ElForm>
      <template #footer>
        <ElButton @click="wlAddVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="loadingWlAdd" @click="submitWlAdd">添加</ElButton>
      </template>
    </ElDialog>

    <!-- 重置密码弹窗 -->
    <ElDialog
      v-model="resetVisible"
      title="重置密码"
      :width="isMobile ? '92%' : '420px'"
      append-to-body
    >
      <ElForm :label-position="isMobile ? 'top' : 'right'" :label-width="isMobile ? undefined : '70px'">
        <ElFormItem label="账号">
          <ElInput :model-value="resetForm.username" disabled />
        </ElFormItem>
        <ElFormItem label="新密码">
          <ElInput
            v-model="resetForm.password"
            type="password"
            show-password
            placeholder="3~64 位"
            @keyup.enter="submitResetPwd"
          />
        </ElFormItem>
        <ElFormItem label="确认密码">
          <ElInput
            v-model="resetForm.confirm"
            type="password"
            show-password
            placeholder="再次输入新密码"
            @keyup.enter="submitResetPwd"
          />
        </ElFormItem>
        <div class="form-hint" style="padding-left: 0;">重置后该账号在线连接将断开，需用新密码重新登录</div>
      </ElForm>
      <template #footer>
        <ElButton @click="resetVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="loadingReset" @click="submitResetPwd">确定</ElButton>
      </template>
    </ElDialog>

    <!-- 编辑余额弹窗 -->
    <ElDialog
      v-model="balanceVisible"
      title="修改余额"
      :width="isMobile ? '92%' : '420px'"
      append-to-body
    >
      <ElForm :label-position="isMobile ? 'top' : 'right'" :label-width="isMobile ? undefined : '70px'">
        <ElFormItem label="账号">
          <ElInput :model-value="balanceForm.username" disabled />
        </ElFormItem>
        <ElFormItem label="余额">
          <ElInputNumber
            v-model="balanceForm.value"
            :min="0"
            :step="1"
            :precision="0"
            controls-position="right"
            style="width: 160px"
          />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="balanceVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="loadingBalance" @click="submitBalance">确定</ElButton>
      </template>
    </ElDialog>

    <!-- 服务端配置弹窗 -->
    <ElDialog
      v-model="dialogVisible"
      title="服务端配置"
      :width="isMobile ? '92%' : '600px'"
      append-to-body
    >
      <ElForm
        :model="form"
        v-loading="loading"
        :label-position="isMobile ? 'top' : 'right'"
        :label-width="isMobile ? undefined : '130px'"
      >
        <h4 class="dialog-section-title">连接设置</h4>
        <ElFormItem label="访问路径">
          <ElInput
            v-model="form.addr"
            placeholder="cloudtool"
            :disabled="loadFailed"
          >
            <template #prepend>/</template>
          </ElInput>
          <div class="form-hint">客户端连接 ws://host:port/{访问路径}/{账号}</div>
        </ElFormItem>

        <ElFormItem label="词库目录">
          <ElInput
            v-model="form.dic_dir"
            placeholder="cloudtool"
            :disabled="loadFailed"
          >
            <template #prepend>private/</template>
          </ElInput>
          <div class="form-hint">该目录下所有 .n 文件都会作为云函数加载</div>
        </ElFormItem>

        <ElFormItem label="断开注销时长">
          <div class="inline-row">
            <ElInputNumber
              v-model="form.logout_sec"
              :min="0"
              :max="86400"
              :disabled="loadFailed"
              controls-position="right"
              style="width: 160px"
            />
            <span class="unit">秒</span>
          </div>
          <div class="form-hint">断开时本次在线时长低于该值自动注销，0 表示关闭</div>
        </ElFormItem>

        <h4 class="dialog-section-title">账号与访问控制</h4>
        <ElFormItem label="任意账号注册">
          <ElSwitch
            v-model="form.allow_register"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
          />
          <div class="form-hint">新账号首次登录自动注册；关闭时仅白名单账号可登录</div>
        </ElFormItem>

        <h4 class="dialog-section-title">扩展功能</h4>
        <ElFormItem label="词库商城">
          <ElSwitch
            v-model="form.shop_open"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
          />
          <div class="form-hint">开启后客户端可浏览、购买并下载词库（用云工具余额购买），词库存放在数据库</div>
        </ElFormItem>
        <ElFormItem label="图床">
          <ElSwitch
            v-model="form.image_host"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
          />
          <div class="form-hint">开启后客户端可上传图片并获取外链 URL，图片存放在数据库</div>
        </ElFormItem>
        <ElFormItem label="词库上传审核">
          <ElSwitch
            v-model="form.shop_review"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
          />
          <div class="form-hint">开启后客户端发布的词库需审核通过才会上架，默认开启</div>
        </ElFormItem>
        <ElFormItem label="图床上传审核">
          <ElSwitch
            v-model="form.image_review"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
          />
          <div class="form-hint">开启后客户端上传的图片需审核通过才可访问外链，默认开启</div>
        </ElFormItem>

        <h4 class="dialog-section-title">调试</h4>
        <ElFormItem label="调试日志">
          <ElSwitch
            v-model="form.debug"
            :disabled="loadFailed"
            inline-prompt
            active-text="开启"
            inactive-text="关闭"
          />
          <div class="form-hint">开启后打印云工具连接与消息日志</div>
        </ElFormItem>
      </ElForm>

      <template #footer>
        <ElButton :disabled="loadFailed" @click="dialogVisible = false">取消</ElButton>
        <ElButton type="primary" :loading="saving" :disabled="loadFailed" @click="saveFromDialog">保存配置</ElButton>
      </template>
    </ElDialog>

    <!-- 编辑账号弹窗（重命名） -->
    <ElDialog
      v-model="editVisible"
      title="编辑账号"
      :width="isMobile ? '92%' : '420px'"
      append-to-body
    >
      <ElForm
        :model="editForm"
        :label-position="isMobile ? 'top' : 'right'"
        :label-width="isMobile ? undefined : '90px'"
      >
        <ElFormItem label="原账号">
          <ElInput :model-value="editForm.username" disabled />
        </ElFormItem>
        <ElFormItem label="新账号名">
          <ElInput
            v-model="editForm.newName"
            placeholder="输入新账号名"
            maxlength="64"
            @keyup.enter="saveEditAccount"
          />
        </ElFormItem>
      </ElForm>
      <div class="form-hint">重命名后在线连接将被断开，需用新账号重新登录；若该账号在白名单内会自动迁移</div>
      <template #footer>
        <ElButton @click="editVisible = false">取消</ElButton>
        <ElButton type="primary" @click="saveEditAccount">保存</ElButton>
      </template>
    </ElDialog>

    <!-- 资源内容预览弹窗 -->
    <ElDialog
      v-model="previewVisible"
      :title="(previewForm.isImage ? '图片预览：' : '词库预览：') + previewForm.id"
      :width="isMobile ? '92%' : '720px'"
      append-to-body
    >
      <div v-loading="previewLoading" class="preview-body">
        <img v-if="previewForm.isImage && previewForm.content" :src="previewForm.content" class="preview-image" alt="预览图片" />
        <pre v-else-if="!previewForm.isImage" class="preview-text">{{ previewForm.content }}</pre>
      </div>
      <template #footer>
        <ElButton @click="previewVisible = false">关闭</ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
}

.page-header {
  margin-bottom: 24px;
}

.page-title {
  margin: 0 0 4px;
  font-size: 22px;
  font-weight: 700;
  color: var(--el-text-color-primary);
  letter-spacing: -0.3px;
}

.page-subtitle {
  margin: 0;
  font-size: 14px;
  color: var(--el-text-color-secondary);
}

.panel-card {
  padding: 28px 32px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 12px;
  transition: border-color 0.25s cubic-bezier(0.4, 0, 0.2, 1), box-shadow 0.25s cubic-bezier(0.4, 0, 0.2, 1);
}

.panel-card:hover {
  border-color: var(--el-color-primary-light-5);
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.06);
}

/* ================= 服务状态概览 ================= */
.status-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 20px;
}

.status-main {
  display: flex;
  align-items: center;
  gap: 14px;
  min-width: 0;
}

.status-dot {
  flex-shrink: 0;
  width: 10px;
  height: 10px;
  border-radius: 50%;
  background: var(--el-text-color-placeholder);
}

.status-card.is-on .status-dot {
  background: var(--el-color-success);
  box-shadow: 0 0 0 4px var(--el-color-success-light-8);
}

.status-info {
  min-width: 0;
}

.status-title {
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
}

.status-desc {
  margin-top: 2px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 4px;
}

.status-desc code {
  padding: 1px 6px;
  border-radius: 4px;
  background: var(--el-fill-color);
  font-size: 12px;
  word-break: break-all;
}

.status-switch {
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: 12px;
}

/* ================= 分组卡片 ================= */
.section-title {
  margin: 0 0 18px;
  padding-bottom: 12px;
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  border-bottom: 1px solid var(--el-border-color-lighter);
}

/* 带操作按钮的分组标题行（如账号管理） */
.section-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 16px;
  padding-bottom: 12px;
  border-bottom: 1px solid var(--el-border-color-lighter);
}

.section-head .section-title {
  margin: 0;
  padding: 0;
  border-bottom: none;
}

/* 账号管理（无卡片包裹） */
.account-section {
  margin-bottom: 20px;
}

.section-tools {
  display: flex;
  align-items: center;
  gap: 8px;
}

.account-search {
  width: 200px;
}

.page-tabs {
  margin-bottom: 20px;
}

.account-pager {
  margin-top: 16px;
  display: flex;
  justify-content: flex-end;
}

/* 账号单元格：白名单开关 + 可点击账号名 */
.account-cell {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.account-name {
  color: var(--el-color-primary);
  cursor: pointer;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.account-name:hover {
  text-decoration: underline;
}

/* 余额单元格：可点击编辑 */
.balance-editable {
  color: var(--el-color-primary);
  cursor: pointer;
}

.balance-editable:hover {
  text-decoration: underline;
}

.panel-card + .panel-card {
  margin-top: 20px;
}

/* ================= 配置弹窗 ================= */
.dialog-section-title {
  margin: 4px 0 12px;
  padding-bottom: 8px;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-color-primary);
  border-bottom: 1px dashed var(--el-border-color-lighter);
}

.form-hint {
  margin-top: 4px;
  flex-basis: 100%;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.inline-row {
  display: flex;
  align-items: center;
}

.unit {
  margin-left: 8px;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

/* ================= 资源预览 ================= */
.preview-body {
  max-height: 60vh;
  overflow: auto;
}

.preview-image {
  display: block;
  max-width: 100%;
  margin: 0 auto;
}

.preview-text {
  margin: 0;
  padding: 12px;
  background: var(--el-fill-color-light);
  border-radius: 6px;
  font-size: 12px;
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-all;
}

/* ================= 手机端卡片列表 ================= */
.card-list {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.info-card {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 12px;
  background: var(--el-fill-color-lighter);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
}

.info-card-head {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.info-card-title {
  flex: 1;
  min-width: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  word-break: break-all;
}

.info-card-head .account-name {
  flex: 1;
  min-width: 0;
}

.info-card-price {
  flex-shrink: 0;
  font-family: 'Consolas', 'SFMono-Regular', 'Menlo', monospace;
  font-size: 14px;
  font-weight: 600;
}

.info-switches {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 16px;
}

.info-switch-item {
  display: flex;
  align-items: center;
  gap: 6px;
}

.info-switch-label {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.info-row {
  display: flex;
  align-items: flex-start;
  gap: 8px;
  font-size: 12px;
  line-height: 1.6;
}

.info-row-label {
  flex-shrink: 0;
  color: var(--el-text-color-secondary);
}

.info-row-value {
  flex: 1;
  min-width: 0;
  color: var(--el-text-color-regular);
  word-break: break-all;
}

.info-card-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px;
  padding-top: 4px;
}

.info-card-actions :deep(.el-button + .el-button) {
  margin-left: 0;
}

.card-empty {
  padding: 24px 0;
  text-align: center;
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

@media (max-width: 768px) {
  .panel-card {
    padding: 20px 16px;
  }

  .page-title {
    font-size: 18px;
  }

  .section-head {
    flex-direction: column;
    align-items: stretch;
  }

  .section-tools {
    flex-wrap: wrap;
  }

  .account-search {
    width: 100%;
  }

  .account-pager {
    justify-content: center;
  }
}

@media (max-width: 480px) {
  .panel-card {
    padding: 16px 12px;
    border-radius: 8px;
  }

  .page-header {
    margin-bottom: 16px;
  }

  .page-title {
    font-size: 16px;
  }

  .page-subtitle {
    font-size: 12px;
  }

  .status-card {
    flex-direction: column;
    align-items: flex-start;
  }

  .status-switch {
    flex-wrap: wrap;
  }

  .section-head {
    flex-wrap: wrap;
  }

  .account-search {
    width: 100%;
  }

  .account-pager {
    justify-content: center;
  }
}
</style>
