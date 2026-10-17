<script setup>
import { ref, onMounted, onUnmounted } from 'vue'
import { apiPost, onPush } from '@/api.js'
import { useMobile } from '@/composables/useMobile.js'
import { lastImageUrl } from '@/cloudImage.js'

// 窄屏下弹窗宽度改为百分比，避免固定像素宽度溢出
const { isMobile } = useMobile()

// 星云云工具（NebulaCloudTool）连接：账号密码登录，登录 token 存后端，本地仅用 Cookie 记住 token 用于刷新恢复
// 云工具地址从后端配置（system.ini [云工具] 连接地址）读取，前后端统一
// 前端不再直连云工具，所有操作通过后端 OPUI WebSocket 代理转发
const DEFAULT_ADDR = '127.0.0.1:8080/cloudtool'
const TOKEN_COOKIE = 'cloud_token'
const USERNAME_COOKIE = 'cloud_username'
const SAVED_ACCOUNT_KEY = 'cloud_saved_account' // 勾选「保存到本地」后保存的账号密码

const addr = ref('')
const cloudToolDebug = ref(false)
const username = ref('')
const password = ref('')
const saveLocal = ref(false) // 保存到本地：勾选后记住账号密码，下次打开自动填充
const agreedProtocol = ref(false) // 是否已阅读并同意用户协议
const protocolDialogVisible = ref(false) // 用户协议弹窗显示状态

const connected = ref(false)
const connecting = ref(false)
const interrupting = ref(false) // 中断重连请求进行中
const reconnecting = ref(false) // 是否正在断线重连（由后端 cloud_tool_status 推送 / get_cloud_tool 返回）
const loading = ref(true)
const funcs = ref([]) // 云函数列表：{ name, rule, desc, price }[]
const shopItems = ref([]) // 词库商城商品：{ id, name, price, desc, purchased }[]
const shopLoading = ref(false) // 词库商城加载中
const activeMenu = ref('funcs') // 已登录页左侧分类菜单选中项
const isReviewer = ref(false) // 当前账号是否拥有审核权限（有则显示「审核」菜单）
const reviewLoading = ref(false) // 审核列表加载中
const reviewShop = ref([]) // 待审核词库资源
const reviewImage = ref([]) // 待审核图床资源
const dataSize = ref('') // 当前账号用户数据占用大小（人类可读）
const onlineDuration = ref('') // 当前账号累计在线时长（人类可读，实时）
const money = ref('') // 当前账号余额（超高精度十进制字符串）
const coupon = ref('') // 当前账号抵扣金（超高精度十进制字符串）
const totalMoney = ref('') // 当前账号总金额（余额 + 抵扣金）
let onlineSecondsBase = 0 // 登录时拉取的累计在线秒数基准
let onlineStartAt = 0 // 基准时间戳（毫秒）
let onlineTimer = null // 实时刷新定时器

const pwdDialogVisible = ref(false)
const oldPassword = ref('')
const newPassword = ref('')
const confirmPassword = ref('')
const renameDialogVisible = ref(false)
const renamePassword = ref('')
const renameNewUsername = ref('')
const deleteDialogVisible = ref(false)
const deletePassword = ref('')

let unsubPush = null

// 本地仅用 Cookie 记住 token，供刷新后恢复登录；token 实际由后端存数据库
function setTokenCookie(token) {
  document.cookie = TOKEN_COOKIE + '=' + encodeURIComponent(token) + '; max-age=31536000; path=/'
}

function getTokenCookie() {
  const m = document.cookie.match(new RegExp('(?:^|;\\s*)' + TOKEN_COOKIE + '=([^;]*)'))
  return m ? decodeURIComponent(m[1]) : ''
}

function clearTokenCookie() {
  document.cookie = TOKEN_COOKIE + '=; max-age=0; path=/'
}

// 账号也记在 Cookie，供刷新后拼回连接路径 /:username
function setUsernameCookie(name) {
  document.cookie = USERNAME_COOKIE + '=' + encodeURIComponent(name) + '; max-age=31536000; path=/'
}

function getUsernameCookie() {
  const m = document.cookie.match(new RegExp('(?:^|;\\s*)' + USERNAME_COOKIE + '=([^;]*)'))
  return m ? decodeURIComponent(m[1]) : ''
}

function clearUsernameCookie() {
  document.cookie = USERNAME_COOKIE + '=; max-age=0; path=/'
}

// 本地保存账号密码：勾选「保存到本地」后写入 localStorage，下次打开自动填充
// 为实现自动填充，密码以明文保存在本机浏览器，请勿在公用设备勾选
function loadSavedAccount() {
  try {
    const raw = localStorage.getItem(SAVED_ACCOUNT_KEY)
    if (!raw) return
    const obj = JSON.parse(raw)
    username.value = obj.username || ''
    password.value = obj.password || ''
    saveLocal.value = true
  } catch (e) {
    // 本地数据不可用或损坏时忽略
  }
}

function persistSavedAccount(name, pwd) {
  try {
    if (saveLocal.value) {
      localStorage.setItem(SAVED_ACCOUNT_KEY, JSON.stringify({ username: name, password: pwd }))
    } else {
      localStorage.removeItem(SAVED_ACCOUNT_KEY)
    }
  } catch (e) {
    // 本地存储不可用时忽略
  }
}

// 用户协议内容（登录页点击《用户协议》弹窗展示）
const PROTOCOL_PARAS = [
  '欢迎使用星云云工具（以下简称“本服务”）。在使用本服务前，请仔细阅读本协议全部内容。勾选并登录，即视为您已阅读、理解并同意本协议全部条款。',
  '本服务提供云函数调用与云端数据存储能力。账号所有权归本服务所有，您仅获得账号的使用权，不得将账号转让、出借、出租或买卖；请妥善保管账号与密码，账号下发生的一切操作均视为您本人的操作。',
  '您应保证使用本服务的行为合法合规，不得利用本服务从事违反法律法规、侵犯他人合法权益或危害网络安全的活动。',
  '本服务按实际调用量计费，具体价格以页面展示为准。若账户余额不足，本服务有权暂停向您提供服务。',
  '您在本服务中产生的数据由您自行负责，请定期备份重要数据。因您自身操作不当或不可抗力造成的数据丢失，本服务不承担责任。',
  '本服务可能不定期进行停机维护或功能调整，并尽可能提前通知。',
  '若您违反本协议或相关法律法规，本服务有权限制、暂停或终止您的账号及服务。',
  '本协议内容可能随服务变化而更新，更新后的协议将在本页面公布，继续使用即视为接受更新后的协议。',
  '本协议未尽事宜，按照相关法律法规及本服务页面公布的规则执行。',
]

// 弹窗内点击「同意并关闭」：勾选协议标记并关闭弹窗
function agreeProtocol() {
  agreedProtocol.value = true
  protocolDialogVisible.value = false
}

// 随机账号密码：生成一组随机的账号与密码填入登录表单
const RANDOM_USER_CHARS = 'abcdefghijklmnopqrstuvwxyz0123456789'
const RANDOM_PWD_CHARS = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789'

function randomStr(len, chars) {
  let s = ''
  if (typeof crypto !== 'undefined' && crypto.getRandomValues) {
    const arr = new Uint32Array(len)
    crypto.getRandomValues(arr)
    for (let i = 0; i < len; i++) s += chars[arr[i] % chars.length]
  } else {
    for (let i = 0; i < len; i++) s += chars[Math.floor(Math.random() * chars.length)]
  }
  return s
}

function randomAccount() {
  username.value = 'u' + randomStr(8, RANDOM_USER_CHARS)
  password.value = randomStr(12, RANDOM_PWD_CHARS)
}

// 密码 SHA-256 单向加密（与服务端配置中的密码哈希一致）
// 优先使用 Web Crypto；普通 HTTP（如局域网 IP）下 crypto.subtle 不可用，回退到纯 JS 实现
async function sha256Hex(text) {
  const bytes = new TextEncoder().encode(text)
  let buf
  if (typeof crypto !== 'undefined' && crypto.subtle && crypto.subtle.digest) {
    buf = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))
  } else {
    buf = sha256Bytes(bytes)
  }
  return Array.from(buf)
    .map((b) => b.toString(16).padStart(2, '0'))
    .join('')
}

// 纯 JS SHA-256 实现（输入为 UTF-8 字节），返回 32 字节摘要
function sha256Bytes(data) {
  const K = new Uint32Array([
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
  ])

  const H = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ])

  const rotr = (x, n) => (x >>> n) | (x << (32 - n))

  const len = data.length
  const padded = new Uint8Array((((len + 8) >> 6) + 1) << 6)
  padded.set(data)
  padded[len] = 0x80

  const view = new DataView(padded.buffer)
  // 消息长度按 64 位大端写入，低 32 位为实际位长，高 32 位为 0（密码长度远小于 2^32）
  view.setUint32(padded.length - 4, (len * 8) >>> 0, false)

  for (let i = 0; i < padded.length; i += 64) {
    const w = new Uint32Array(64)
    for (let t = 0; t < 16; t++) {
      w[t] = view.getUint32(i + t * 4, false)
    }
    for (let t = 16; t < 64; t++) {
      const s0 = rotr(w[t - 15], 7) ^ rotr(w[t - 15], 18) ^ (w[t - 15] >>> 3)
      const s1 = rotr(w[t - 2], 17) ^ rotr(w[t - 2], 19) ^ (w[t - 2] >>> 10)
      w[t] = (w[t - 16] + s0 + w[t - 7] + s1) >>> 0
    }

    let a = H[0],
      b = H[1],
      c = H[2],
      d = H[3],
      e = H[4],
      f = H[5],
      g = H[6],
      h = H[7]

    for (let t = 0; t < 64; t++) {
      const S1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25)
      const ch = (e & f) ^ (~e & g)
      const temp1 = (h + S1 + ch + K[t] + w[t]) >>> 0
      const S0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22)
      const maj = (a & b) ^ (a & c) ^ (b & c)
      const temp2 = (S0 + maj) >>> 0

      h = g
      g = f
      f = e
      e = (d + temp1) >>> 0
      d = c
      c = b
      b = a
      a = (temp1 + temp2) >>> 0
    }

    H[0] = (H[0] + a) >>> 0
    H[1] = (H[1] + b) >>> 0
    H[2] = (H[2] + c) >>> 0
    H[3] = (H[3] + d) >>> 0
    H[4] = (H[4] + e) >>> 0
    H[5] = (H[5] + f) >>> 0
    H[6] = (H[6] + g) >>> 0
    H[7] = (H[7] + h) >>> 0
  }

  const out = new Uint8Array(32)
  const outView = new DataView(out.buffer)
  for (let i = 0; i < 8; i++) {
    outView.setUint32(i * 4, H[i], false)
  }
  return out
}

// 调试开关：读写 system.ini [云工具] 调试 配置
async function saveDebug(val) {
  try {
    await apiPost(
      { type: 'save_cloud_tool', data: { addr: addr.value, debug: val } },
      { noRetry: true },
    )
    cloudToolDebug.value = val
  } catch (e) {
    ElMessage.error(e?.message || e)
  }
}

// 点击右上角状态点：编辑服务器地址（保存到后端，前后端统一）
async function editAddr() {
  let value
  try {
    ;({ value } = await ElMessageBox.prompt(
      '编辑云工具服务器地址：可填 host:port/路径（如 127.0.0.1:8080/cloudtool）或完整 ws:// 地址。',
      '云工具服务器地址',
      {
        confirmButtonText: '保存',
        cancelButtonText: '取消',
        closeOnClickModal: false,
        inputValue: addr.value,
        inputPlaceholder: '127.0.0.1:8080/cloudtool',
      },
    ))
  } catch {
    return
  }

  let v = (value || '').trim()
  if (!v) {
    // 留空 = 清除自定义地址，恢复默认连接本机内置云工具服务端
    try {
      await apiPost(
        { type: 'save_cloud_tool', data: { addr: '', debug: cloudToolDebug.value } },
        { noRetry: true },
      )
      await loadCloudConfig() // 重新拉取，显示后端返回的默认地址
      ElMessage.success('已清除自定义地址，默认连接本机')
    } catch (e) {
      ElMessage.error('保存地址失败：' + (e?.message || e))
      return
    }
    if (connected.value) disconnect()
    return
  }
  if (!/^wss?:\/\//i.test(v)) v = 'ws://' + v

  try {
    await apiPost(
      {
        type: 'save_cloud_tool',
        data: { addr: v, debug: cloudToolDebug.value },
      },
      { noRetry: true },
    )
    addr.value = v
  } catch (e) {
    ElMessage.error('保存地址失败：' + (e?.message || e))
    return
  }

  if (connected.value) {
    disconnect()
  }
}

// 密码登录（密码 SHA-256 单向加密后交给后端转发认证）
async function connect() {
  const u = username.value.trim()
  const p = password.value

  if (!u || !p) {
    ElMessage.error('账号、密码均不能为空')
    return
  }
  if (!agreedProtocol.value) {
    ElMessage.error('请先阅读并同意《用户协议》')
    return
  }

  connecting.value = true
  try {
    const hash = await sha256Hex(p)
    const res = await apiPost(
      { type: 'cloud_connect', data: { username: u, password: hash } },
      { noRetry: true },
    )
    connected.value = true
    loadCloudFuncs()
    loadAccountStats()
    loadShop()
    if (res && res.token) setTokenCookie(res.token)
    setUsernameCookie(u)
    persistSavedAccount(u, p)
  } catch (e) {
    connected.value = false
    clearTokenCookie()
    clearUsernameCookie()
    ElMessage.error(e?.message || e)
  } finally {
    connecting.value = false
  }
}

// 用 Cookie 记住的 token 与账号恢复登录
async function resume() {
  const token = getTokenCookie()
  const name = getUsernameCookie()
  if (!token || !name) return
  connecting.value = true
  try {
    const res = await apiPost(
      { type: 'cloud_resume', data: { username: name, token } },
      { noRetry: true },
    )
    connected.value = true
    loadCloudFuncs()
    loadAccountStats()
    loadShop()
    if (res && res.token) setTokenCookie(res.token)
  } catch (e) {
    connected.value = false
    clearTokenCookie()
    clearUsernameCookie()
  } finally {
    connecting.value = false
  }
}

async function disconnect() {
  connected.value = false
  funcs.value = []
  shopItems.value = []
  lastImageUrl.value = ''
  dataSize.value = ''
  money.value = ''
  coupon.value = ''
  totalMoney.value = ''
  isReviewer.value = false
  reviewShop.value = []
  reviewImage.value = []
  stopOnlineTicker()
  onlineDuration.value = ''
  try {
    await apiPost({ type: 'cloud_disconnect' }, { noRetry: true })
  } catch (e) {
    // 忽略断开失败
  }
}

// 中断断线重连：停止后端自动重连并清除本地凭据，回到未连接状态，可重新手动登录
async function interruptReconnect() {
  interrupting.value = true
  try {
    await apiPost({ type: 'cloud_cancel_reconnect' }, { noRetry: true })
    reconnecting.value = false
    clearTokenCookie()
    clearUsernameCookie()
  } catch (e) {
    ElMessage.error(e?.message || e)
  } finally {
    interrupting.value = false
  }
}

async function logout() {
  try {
    await apiPost({ type: 'cloud_logout' }, { noRetry: true })
  } catch (e) {
    // 忽略发送失败
  }
  connected.value = false
  funcs.value = []
  shopItems.value = []
  lastImageUrl.value = ''
  dataSize.value = ''
  money.value = ''
  coupon.value = ''
  totalMoney.value = ''
  isReviewer.value = false
  reviewShop.value = []
  reviewImage.value = []
  stopOnlineTicker()
  onlineDuration.value = ''
  clearTokenCookie()
  clearUsernameCookie()
  ElMessage.success('已退出登录')
}

function openChangePwd() {
  oldPassword.value = ''
  newPassword.value = ''
  confirmPassword.value = ''
  pwdDialogVisible.value = true
}

async function changePassword() {
  if (!connected.value) {
    ElMessage.error('请先登录')
    return
  }
  if (!oldPassword.value || !newPassword.value) {
    ElMessage.error('旧密码、新密码均不能为空')
    return
  }
  if (newPassword.value.length < 6) {
    ElMessage.error('新密码长度不能少于 6 位')
    return
  }
  if (newPassword.value !== confirmPassword.value) {
    ElMessage.error('两次输入的新密码不一致')
    return
  }

  const oldHash = await sha256Hex(oldPassword.value)
  const newHash = await sha256Hex(newPassword.value)

  try {
    const res = await apiPost(
      { type: 'cloud_change_password', data: { old_password: oldHash, new_password: newHash } },
      { noRetry: true },
    )
    ElMessage.success(res?.result || '密码修改成功')
    pwdDialogVisible.value = false
  } catch (e) {
    ElMessage.error(e?.message || e)
  }
}

function openChangeUsername() {
  renamePassword.value = ''
  renameNewUsername.value = ''
  renameDialogVisible.value = true
}

async function changeUsername() {
  if (!connected.value) {
    ElMessage.error('请先登录')
    return
  }
  const name = renameNewUsername.value.trim()
  if (!renamePassword.value || !name) {
    ElMessage.error('新用户名、当前密码均不能为空')
    return
  }
  // 更改用户名一天仅一次，执行前弹出警告确认
  try {
    await ElMessageBox.confirm(
      '更改用户名一天只能操作一次，修改后其它设备需重新登录，是否继续？',
      '警告',
      {
        confirmButtonText: '继续修改',
        cancelButtonText: '取消',
        type: 'warning',
        closeOnClickModal: false,
      },
    )
  } catch {
    return
  }
  const pwdHash = await sha256Hex(renamePassword.value)
  try {
    const res = await apiPost(
      { type: 'cloud_change_username', data: { old_password: pwdHash, new_username: name } },
      { noRetry: true },
    )
    ElMessage.success(res?.result || '用户名修改成功')
    renameDialogVisible.value = false
    setUsernameCookie(name)
  } catch (e) {
    ElMessage.error(e?.message || e)
  }
}

function openDeleteAccount() {
  deletePassword.value = ''
  deleteDialogVisible.value = true
}

async function deleteAccount() {
  if (!connected.value) {
    ElMessage.error('请先登录')
    return
  }
  if (!deletePassword.value) {
    ElMessage.error('请输入当前密码')
    return
  }
  const hash = await sha256Hex(deletePassword.value)
  try {
    const res = await apiPost(
      { type: 'cloud_delete_account', data: { password: hash } },
      { noRetry: true },
    )
    ElMessage.success(res?.result || '账号已注销')
    deleteDialogVisible.value = false
    connected.value = false
    funcs.value = []
    dataSize.value = ''
    money.value = ''
    coupon.value = ''
    totalMoney.value = ''
    stopOnlineTicker()
    onlineDuration.value = ''
    clearTokenCookie()
    clearUsernameCookie()
  } catch (e) {
    ElMessage.error(e?.message || e)
  }
}

async function loadCloudConfig() {
  try {
    const cfg = await apiPost({ type: 'get_cloud_tool' }, { noRetry: true })
    if (cfg) {
      addr.value = cfg.addr || DEFAULT_ADDR
      connected.value = !!cfg.connected
      reconnecting.value = !!cfg.reconnecting
      cloudToolDebug.value = !!cfg.debug
    } else {
      addr.value = DEFAULT_ADDR
    }
  } catch {
    addr.value = DEFAULT_ADDR
  }
}

// 拉取云工具已注册的云函数及参数，登录后展示
async function loadCloudFuncs() {
  if (!connected.value) {
    funcs.value = []
    return
  }
  try {
    const res = await apiPost({ type: 'get_cloud_funcs' }, { noRetry: true })
    const infos = res && res.funcs
    funcs.value = infos
      ? Object.keys(infos)
          .filter((name) => name)
          .sort((a, b) => a.localeCompare(b, 'zh'))
          .map((name) => ({
            name,
            rule: infos[name].rule || '',
            desc: infos[name].desc || '',
            price: infos[name].price || '',
          }))
      : []
  } catch {
    funcs.value = []
  }
}

// 拉取当前账号的用户数据占用大小、余额与累计在线秒数，登录后展示并实时计时
async function loadAccountStats() {
  if (!connected.value) {
    dataSize.value = ''
    money.value = ''
    coupon.value = ''
    totalMoney.value = ''
    isReviewer.value = false
    stopOnlineTicker()
    onlineDuration.value = ''
    return
  }
  try {
    const res = await apiPost({ type: 'cloud_account_info', data: {} }, { noRetry: true })
    dataSize.value = typeof res.disk_size === 'number' ? formatBytes(res.disk_size) : ''
    money.value = (typeof res.money === 'string' && res.money) || '0'
    coupon.value = (typeof res.coupon === 'string' && res.coupon) || '0'
    totalMoney.value = (typeof res.total_money === 'string' && res.total_money) || '0'
    isReviewer.value = Boolean(res.reviewer)
    const secs = typeof res.online_seconds === 'number' ? res.online_seconds : 0
    startOnlineTicker(secs)
  } catch {
    dataSize.value = ''
    money.value = ''
    coupon.value = ''
    totalMoney.value = ''
    isReviewer.value = false
    stopOnlineTicker()
    onlineDuration.value = ''
  }
}

// 拉取词库商城商品列表，登录后展示
async function loadShop() {
  if (!connected.value) {
    shopItems.value = []
    return
  }
  shopLoading.value = true
  try {
    const res = await apiPost({ type: 'cloud_shop_list' }, { noRetry: true })
    const list = res && typeof res.result === 'string' ? JSON.parse(res.result) : []
    shopItems.value = Array.isArray(list) ? list : []
  } catch {
    shopItems.value = []
  } finally {
    shopLoading.value = false
  }
}

// 购买词库（余额购买），成功后刷新商城与余额
async function buyShopItem(item) {
  if (!connected.value) return
  try {
    const res = await apiPost(
      { type: 'cloud_shop_buy', data: { item: item.id } },
      { noRetry: true },
    )
    ElMessage.success(res?.result || '购买成功')
    loadShop()
    loadAccountStats()
  } catch (e) {
    ElMessage.error(e?.message || e)
  }
}

// 下载已购（或免费）词库为 .n 文件
async function downloadShopItem(item) {
  if (!connected.value) return
  try {
    const res = await apiPost(
      { type: 'cloud_shop_download', data: { item: item.id } },
      { noRetry: true },
    )
    const content = res?.result || ''
    if (!content) {
      ElMessage.error('下载内容为空')
      return
    }
    const blob = new Blob([content], { type: 'text/plain;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = (item.id || 'wordlib') + '.n'
    document.body.appendChild(a)
    a.click()
    document.body.removeChild(a)
    URL.revokeObjectURL(url)
  } catch (e) {
    ElMessage.error(e?.message || e)
  }
}

// 拉取待审核的词库与图床资源（仅审核员可见）
async function loadReviewList() {
  if (!connected.value || !isReviewer.value) {
    reviewShop.value = []
    reviewImage.value = []
    return
  }
  reviewLoading.value = true
  try {
    const res = await apiPost({ type: 'cloud_review_list' }, { noRetry: true })
    const data = res && typeof res.result === 'string' ? JSON.parse(res.result) : {}
    reviewShop.value = Array.isArray(data?.shop) ? data.shop : []
    reviewImage.value = Array.isArray(data?.image) ? data.image : []
  } catch (e) {
    reviewShop.value = []
    reviewImage.value = []
    ElMessage.error(e?.message || e)
  } finally {
    reviewLoading.value = false
  }
}

// 审核通过 / 拒绝某条资源（kind: shop|image；action: approve|reject）
async function reviewResource(kind, row, action) {
  if (!connected.value) return
  const id = kind === 'shop' ? row.id : row.name
  try {
    await apiPost(
      { type: 'cloud_review_action', data: { kind, id, action } },
      { noRetry: true },
    )
    ElMessage.success(action === 'approve' ? '已通过' : '已拒绝')
    loadReviewList()
  } catch (e) {
    ElMessage.error(e?.message || e)
  }
}

// 复制最近一次上传成功的外链
async function copyImageUrl() {
  if (!lastImageUrl.value) return
  try {
    await navigator.clipboard.writeText(lastImageUrl.value)
    ElMessage.success('已复制链接')
  } catch {
    ElMessage.error('复制失败，请手动复制')
  }
}

// 左侧分类菜单切换
function onMenuSelect(index) {
  activeMenu.value = index
  if (index === 'review') loadReviewList()
}

// 启动在线时长实时计时：以登录时拉取的累计秒数为基准，每秒本地累加并格式化显示。
function startOnlineTicker(baseSeconds) {
  stopOnlineTicker()
  onlineSecondsBase = baseSeconds
  onlineStartAt = Date.now()
  const tick = () => {
    const total = onlineSecondsBase + Math.floor((Date.now() - onlineStartAt) / 1000)
    onlineDuration.value = formatSeconds(total)
  }
  tick()
  onlineTimer = setInterval(tick, 1000)
}

function stopOnlineTicker() {
  if (onlineTimer) {
    clearInterval(onlineTimer)
    onlineTimer = null
  }
}

// 把字节数格式化为人类可读字符串（与服务端云占用一致）。
function formatBytes(n) {
  const unit = 1024
  if (n < unit) return `${n} B`
  let div = unit
  let exp = 0
  for (let m = n / unit; m >= unit; m /= unit) {
    div *= unit
    exp++
  }
  return `${(n / div).toFixed(1)} ${'KMGTPE'[exp]}B`
}

// 把秒数格式化为人类可读时长。
function formatSeconds(total) {
  if (total < 0) total = 0
  if (total < 60) return `${total} 秒`
  if (total < 3600) return `${Math.floor(total / 60)} 分 ${total % 60} 秒`
  if (total < 86400) return `${Math.floor(total / 3600)} 小时 ${Math.floor((total % 3600) / 60)} 分`
  return `${Math.floor(total / 86400)} 天 ${Math.floor((total % 86400) / 3600)} 小时`
}

function handlePush(data) {
  if (!data) return
  if (data.type === 'cloud_tool_status') {
    const c = data.data && data.data.connected
    if (typeof c === 'boolean') {
      connected.value = c
    }
    const r = data.data && data.data.reconnecting
    if (typeof r === 'boolean') {
      reconnecting.value = r
    }
  } else if (data.type === 'cloud_tool_offline') {
    ElMessage.warning((data.data && data.data.msg) || '云工具连接已断开')
  }
}

onMounted(async () => {
  unsubPush = onPush(handlePush)
  loadSavedAccount()
  try {
    await loadCloudConfig()
    // 后端已连接则不再 resume，避免每次打开/刷新页面都断开重连一次
    if (connected.value) {
      loadCloudFuncs()
      loadAccountStats()
      loadShop()
    } else {
      await resume()
    }
  } finally {
    loading.value = false
  }
})

onUnmounted(() => {
  if (unsubPush) unsubPush()
  stopOnlineTicker()
})
</script>

<template>
  <div class="page" v-loading="loading">
    <!-- 顶部：连接状态 + 调试开关 -->
    <div class="page-header">
      <div
        class="status"
        :class="reconnecting ? 'is-reconnect' : connected ? 'is-on' : 'is-off'"
        role="button"
        tabindex="0"
        title="点击编辑服务器地址"
        @click="editAddr"
        @keyup.enter="editAddr"
      >
        <span class="status-dot"></span>
        <span class="status-text">{{
          reconnecting ? '重连中' : connected ? '已连接' : '未连接'
        }}</span>
      </div>
      <div class="header-tools">
        <span class="setting-label">调试开关</span>
        <ElSwitch :model-value="cloudToolDebug" size="small" @change="saveDebug" />
      </div>
    </div>

    <!-- 未登录：登录页 -->
    <div v-if="!connected" class="login-page">
      <div class="login-card">
        <ElForm label-position="top" @submit.prevent>
          <ElFormItem label="账号">
            <div class="account-row">
              <ElInput
                v-model="username"
                size="large"
                placeholder="请输入账号"
                :disabled="reconnecting"
                @keyup.enter="connect"
              >
                <template #prefix>
                  <svg
                    viewBox="0 0 24 24"
                    width="16"
                    height="16"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                  >
                    <path d="M20 21v-2a4 4 0 0 0-4-4H8a4 4 0 0 0-4 4v2" />
                    <circle cx="12" cy="7" r="4" />
                  </svg>
                </template>
                <template #suffix>
                  <svg
                    class="input-clear"
                    viewBox="0 0 24 24"
                    width="16"
                    height="16"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    @mousedown.prevent="username = ''"
                  >
                    <circle cx="12" cy="12" r="10" />
                    <path d="m15 9-6 6" />
                    <path d="m9 9 6 6" />
                  </svg>
                </template>
              </ElInput>
              <ElButton class="random-btn" size="large" text type="primary" @click="randomAccount"
                >随机账号密码</ElButton
              >
            </div>
          </ElFormItem>

          <ElFormItem label="密码">
            <ElInput
              v-model="password"
              type="password"
              size="large"
              placeholder="请输入密码"
              :disabled="reconnecting"
              show-password
              @keyup.enter="connect"
            >
              <template #prefix>
                <svg
                  viewBox="0 0 24 24"
                  width="16"
                  height="16"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                >
                  <rect x="3" y="11" width="18" height="11" rx="2" />
                  <path d="M7 11V7a5 5 0 0 1 10 0v4" />
                </svg>
              </template>
            </ElInput>
          </ElFormItem>

          <div class="remember-row">
            <ElCheckbox v-model="saveLocal" :disabled="reconnecting">记住登陆</ElCheckbox>
          </div>

          <ElButton
            v-if="reconnecting"
            class="connect-btn"
            type="warning"
            size="large"
            :loading="interrupting"
            @click="interruptReconnect"
          >
            中断重连
          </ElButton>
          <ElButton
            v-else
            class="connect-btn"
            type="primary"
            size="large"
            :loading="connecting"
            :disabled="!agreedProtocol"
            @click="connect"
          >
            登录
          </ElButton>

          <div class="protocol-row">
            <ElCheckbox v-model="agreedProtocol" :disabled="reconnecting">
              我已阅读并同意<span
                class="protocol-link"
                @click.stop.prevent="protocolDialogVisible = true"
                >《用户协议》</span
              >
            </ElCheckbox>
          </div>
        </ElForm>
      </div>
    </div>

    <!-- 已登录：账号面板 -->
    <div v-else class="connected-page">
      <div class="overview-head">
        <div class="account-actions">
          <ElButton size="small" @click="openChangePwd">修改密码</ElButton>
          <ElButton size="small" @click="openChangeUsername">更改用户名</ElButton>
          <ElButton type="danger" size="small" plain @click="openDeleteAccount"
            >注销账号</ElButton
          >
          <ElButton type="danger" size="small" @click="logout">退出登录</ElButton>
        </div>
      </div>

      <div class="stat-grid">
        <div class="stat-cell">
          <span class="stat-label">总金额</span>
          <span class="stat-value money">{{ totalMoney || '0' }}</span>
          <span class="stat-hint">余额 {{ money || '0' }} + 抵扣金 {{ coupon || '0' }}</span>
        </div>
        <div class="stat-cell">
          <span class="stat-label">数据占用</span>
          <span class="stat-value">{{ dataSize || '—' }}</span>
        </div>
        <div class="stat-cell">
          <span class="stat-label">在线时长</span>
          <span class="stat-value">{{ onlineDuration || '—' }}</span>
        </div>
      </div>

      <div class="connected-layout">
        <ElMenu class="side-menu" :default-active="activeMenu" @select="onMenuSelect">
          <ElMenuItem index="funcs">云函数</ElMenuItem>
          <ElMenuItem index="shop">词库商城</ElMenuItem>
          <ElMenuItem index="image">图床</ElMenuItem>
          <ElMenuItem v-if="isReviewer" index="review">审核</ElMenuItem>
        </ElMenu>

        <div class="content-panel">
          <div v-if="activeMenu === 'funcs'" class="section">
            <div class="section-title">云函数列表</div>

            <template v-if="isMobile">
              <div v-if="funcs.length" class="card-list">
                <div v-for="(row, i) in funcs" :key="i" class="info-card">
                  <div class="info-card-head">
                    <span class="info-card-title">{{ row.name }}</span>
                    <ElTag v-if="row.price" type="danger" size="small" effect="plain"
                      >扣费 {{ row.price }}</ElTag
                    >
                  </div>
                  <div v-if="row.rule" class="info-row">
                    <span class="info-row-label">参数</span>
                    <span class="info-row-value">{{ row.rule }}</span>
                  </div>
                  <div v-if="row.desc" class="info-row">
                    <span class="info-row-label">说明</span>
                    <div class="func-desc">{{ row.desc }}</div>
                  </div>
                </div>
              </div>
              <div v-else class="card-empty">暂无云函数</div>
            </template>

            <ElTable v-else :data="funcs" size="small" empty-text="暂无云函数">
              <ElTableColumn label="云函数" width="180">
                <template #default="{ row }">
                  <div class="func-name-cell">
                    <ElTag v-if="row.price" type="danger" size="small" effect="plain"
                      >扣费 {{ row.price }}</ElTag
                    >
                    <span>{{ row.name }}</span>
                  </div>
                </template>
              </ElTableColumn>
              <ElTableColumn prop="rule" label="参数" />
              <ElTableColumn label="说明" min-width="240">
                <template #default="{ row }">
                  <div class="func-desc">{{ row.desc }}</div>
                </template>
              </ElTableColumn>
            </ElTable>
          </div>

          <div v-else-if="activeMenu === 'shop'" class="section">
            <div class="section-title">词库商城</div>

            <template v-if="isMobile">
              <div v-if="shopItems.length" class="card-list">
                <div v-for="(row, i) in shopItems" :key="i" class="info-card shop-card">
                  <div
                    class="shop-card-cover"
                    :class="{ 'is-empty': !row.cover }"
                    :style="row.cover ? { backgroundImage: `url(${row.cover})` } : null"
                  >
                    <div class="shop-card-avatar">
                      <img v-if="row.avatar" :src="row.avatar" alt="" />
                      <span v-else>{{ (row.name || '词').slice(0, 1) }}</span>
                    </div>
                  </div>
                  <div class="info-card-head shop-card-head">
                    <span class="info-card-title">{{ row.name }}</span>
                    <span v-if="row.price > 0" class="info-card-price">{{ row.price }}</span>
                    <ElTag v-else type="success" size="small" effect="plain">免费</ElTag>
                  </div>
                  <div v-if="row.author" class="shop-card-author">作者：{{ row.author }}</div>
                  <div v-if="row.intro || row.desc" class="info-row">
                    <div class="func-desc">{{ row.intro || row.desc }}</div>
                  </div>
                  <div class="info-card-actions">
                    <ElButton
                      v-if="row.price > 0 && !row.purchased"
                      size="small"
                      type="primary"
                      @click="buyShopItem(row)"
                      >购买</ElButton
                    >
                    <ElTag
                      v-else-if="row.price > 0"
                      type="success"
                      size="small"
                      effect="plain"
                      >已购</ElTag
                    >
                    <ElButton size="small" @click="downloadShopItem(row)">下载</ElButton>
                  </div>
                </div>
              </div>
              <div v-else class="card-empty">{{ shopLoading ? '加载中…' : '暂无在售词库' }}</div>
            </template>

            <ElTable
              v-else
              :data="shopItems"
              size="small"
              v-loading="shopLoading"
              empty-text="暂无在售词库"
            >
              <ElTableColumn label="词库" min-width="180">
                <template #default="{ row }">
                  <div class="func-name-cell">
                    <span>{{ row.name }}</span>
                  </div>
                </template>
              </ElTableColumn>
              <ElTableColumn label="价格" width="100">
                <template #default="{ row }">
                  <span v-if="row.price > 0">{{ row.price }}</span>
                  <ElTag v-else type="success" size="small" effect="plain">免费</ElTag>
                </template>
              </ElTableColumn>
              <ElTableColumn label="作者" width="120">
                <template #default="{ row }">
                  <span class="shop-author">{{ row.author || '-' }}</span>
                </template>
              </ElTableColumn>
              <ElTableColumn label="说明" min-width="200">
                <template #default="{ row }">
                  <div class="func-desc">{{ row.intro || row.desc }}</div>
                </template>
              </ElTableColumn>
              <ElTableColumn label="操作" width="170" fixed="right">
                <template #default="{ row }">
                  <ElButton
                    v-if="row.price > 0 && !row.purchased"
                    size="small"
                    type="primary"
                    @click="buyShopItem(row)"
                    >购买</ElButton
                  >
                  <ElTag v-else-if="row.price > 0" type="success" size="small" effect="plain"
                    >已购</ElTag
                  >
                  <ElButton size="small" @click="downloadShopItem(row)">下载</ElButton>
                </template>
              </ElTableColumn>
            </ElTable>
          </div>

          <div v-else-if="activeMenu === 'image'" class="section">
            <div class="section-title">图床</div>
            <div class="image-host">
              <div v-if="lastImageUrl" class="image-result">
                <img :src="lastImageUrl" alt="最近上传" class="image-preview" />
                <div class="image-url-row">
                  <ElInput :model-value="lastImageUrl" readonly size="small" />
                  <ElButton size="small" @click="copyImageUrl">复制链接</ElButton>
                </div>
              </div>
              <div v-else class="image-empty">
                暂无上传记录，可在「文件管理」中右键图片选择「上传图片」
              </div>
            </div>
          </div>

          <div v-else class="section">
            <div class="section-title">待审核资源</div>
            <ElButton size="small" :loading="reviewLoading" @click="loadReviewList">刷新</ElButton>

            <div class="section-title review-sub-title">词库（{{ reviewShop.length }}）</div>
            <template v-if="isMobile">
              <div v-if="reviewShop.length" class="card-list">
                <div v-for="(row, i) in reviewShop" :key="i" class="info-card">
                  <div class="info-card-head">
                    <span class="info-card-title">{{ row.name }}</span>
                    <span v-if="row.price > 0" class="info-card-price">{{ row.price }}</span>
                    <ElTag v-else type="success" size="small" effect="plain">免费</ElTag>
                  </div>
                  <div v-if="row.uploader" class="info-row">
                    <span class="info-row-label">上传者</span>
                    <span class="info-row-value">{{ row.uploader }}</span>
                  </div>
                  <div v-if="row.desc" class="info-row">
                    <span class="info-row-label">说明</span>
                    <div class="func-desc">{{ row.desc }}</div>
                  </div>
                  <div class="info-card-actions">
                    <ElButton
                      size="small"
                      type="primary"
                      @click="reviewResource('shop', row, 'approve')"
                      >通过</ElButton
                    >
                    <ElButton size="small" type="danger" @click="reviewResource('shop', row, 'reject')"
                      >拒绝</ElButton
                    >
                  </div>
                </div>
              </div>
              <div v-else class="card-empty">暂无待审词库</div>
            </template>

            <ElTable v-else :data="reviewShop" size="small" empty-text="暂无待审词库">
              <ElTableColumn prop="name" label="词库" min-width="160" />
              <ElTableColumn prop="uploader" label="上传者" width="120" />
              <ElTableColumn label="价格" width="90">
                <template #default="{ row }">
                  <span v-if="row.price > 0">{{ row.price }}</span>
                  <ElTag v-else type="success" size="small" effect="plain">免费</ElTag>
                </template>
              </ElTableColumn>
              <ElTableColumn label="说明" min-width="180">
                <template #default="{ row }">
                  <div class="func-desc">{{ row.desc }}</div>
                </template>
              </ElTableColumn>
              <ElTableColumn label="操作" width="150" fixed="right">
                <template #default="{ row }">
                  <ElButton size="small" type="primary" @click="reviewResource('shop', row, 'approve')"
                    >通过</ElButton
                  >
                  <ElButton size="small" type="danger" @click="reviewResource('shop', row, 'reject')"
                    >拒绝</ElButton
                  >
                </template>
              </ElTableColumn>
            </ElTable>

            <div class="section-title review-sub-title">图床（{{ reviewImage.length }}）</div>
            <template v-if="isMobile">
              <div v-if="reviewImage.length" class="card-list">
                <div v-for="(row, i) in reviewImage" :key="i" class="info-card">
                  <div class="info-card-head">
                    <span class="info-card-title">{{ row.name }}</span>
                  </div>
                  <div v-if="row.uploader" class="info-row">
                    <span class="info-row-label">上传者</span>
                    <span class="info-row-value">{{ row.uploader }}</span>
                  </div>
                  <div class="info-card-actions">
                    <ElButton
                      size="small"
                      type="primary"
                      @click="reviewResource('image', row, 'approve')"
                      >通过</ElButton
                    >
                    <ElButton
                      size="small"
                      type="danger"
                      @click="reviewResource('image', row, 'reject')"
                      >拒绝</ElButton
                    >
                  </div>
                </div>
              </div>
              <div v-else class="card-empty">暂无待审图片</div>
            </template>

            <ElTable v-else :data="reviewImage" size="small" empty-text="暂无待审图片">
              <ElTableColumn prop="name" label="文件名" min-width="200" />
              <ElTableColumn prop="uploader" label="上传者" width="120" />
              <ElTableColumn label="操作" width="150" fixed="right">
                <template #default="{ row }">
                  <ElButton size="small" type="primary" @click="reviewResource('image', row, 'approve')"
                    >通过</ElButton
                  >
                  <ElButton size="small" type="danger" @click="reviewResource('image', row, 'reject')"
                    >拒绝</ElButton
                  >
                </template>
              </ElTableColumn>
            </ElTable>
          </div>
        </div>
      </div>
    </div>

    <ElDialog v-model="pwdDialogVisible" title="修改密码" :width="isMobile ? '92%' : '360px'">
      <ElForm label-position="top" @submit.prevent>
        <ElFormItem label="旧密码">
          <ElInput v-model="oldPassword" type="password" show-password placeholder="请输入旧密码" />
        </ElFormItem>
        <ElFormItem label="新密码">
          <ElInput v-model="newPassword" type="password" show-password placeholder="至少 6 位" />
        </ElFormItem>
        <ElFormItem label="确认新密码">
          <ElInput
            v-model="confirmPassword"
            type="password"
            show-password
            placeholder="再次输入新密码"
            @keyup.enter="changePassword"
          />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="pwdDialogVisible = false">取消</ElButton>
        <ElButton type="primary" @click="changePassword">确认修改</ElButton>
      </template>
    </ElDialog>

    <ElDialog v-model="renameDialogVisible" title="更改用户名" :width="isMobile ? '92%' : '360px'">
      <ElForm label-position="top" @submit.prevent>
        <ElFormItem label="新用户名">
          <ElInput v-model="renameNewUsername" placeholder="请输入新用户名" />
        </ElFormItem>
        <ElFormItem label="当前密码">
          <ElInput
            v-model="renamePassword"
            type="password"
            show-password
            placeholder="请输入当前密码"
            @keyup.enter="changeUsername"
          />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="renameDialogVisible = false">取消</ElButton>
        <ElButton type="primary" @click="changeUsername">确认修改</ElButton>
      </template>
    </ElDialog>

    <ElDialog v-model="deleteDialogVisible" title="注销账号" :width="isMobile ? '92%' : '360px'">
      <ElForm label-position="top" @submit.prevent>
        <ElAlert
          type="error"
          :closable="false"
          show-icon
          title="注销后账号与全部数据将被永久清空，且无法恢复"
        />
        <ElFormItem label="当前密码" style="margin-top: 12px">
          <ElInput
            v-model="deletePassword"
            type="password"
            show-password
            placeholder="请输入当前密码以确认注销"
            @keyup.enter="deleteAccount"
          />
        </ElFormItem>
      </ElForm>
      <template #footer>
        <ElButton @click="deleteDialogVisible = false">取消</ElButton>
        <ElButton type="danger" @click="deleteAccount">确认注销</ElButton>
      </template>
    </ElDialog>

    <!-- 用户协议 -->
    <ElDialog v-model="protocolDialogVisible" title="用户协议" :width="isMobile ? '92%' : '560px'">
      <div class="protocol-content">
        <p v-for="(para, i) in PROTOCOL_PARAS" :key="i">{{ para }}</p>
      </div>
      <template #footer>
        <ElButton @click="protocolDialogVisible = false">关闭</ElButton>
        <ElButton type="primary" @click="agreeProtocol">同意并关闭</ElButton>
      </template>
    </ElDialog>
  </div>
</template>

<style scoped>
.page {
  width: 100%;
  min-height: 100%;
  display: flex;
  flex-direction: column;
  gap: 16px;
}

/* ================= 顶部状态栏 ================= */
.page-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  flex-shrink: 0;
}

.status {
  display: flex;
  align-items: center;
  gap: 12px;
  padding: 6px 10px;
  margin-left: -10px;
  border: 1px solid transparent;
  border-radius: 10px;
  cursor: pointer;
  transition:
    background-color 0.2s,
    border-color 0.2s;
}

.status:hover,
.status:focus-visible {
  background: var(--el-fill-color-light);
  border-color: var(--el-border-color-lighter);
  outline: none;
}

.status-dot {
  flex-shrink: 0;
  width: 10px;
  height: 10px;
  border-radius: 50%;
  background: var(--el-text-color-placeholder);
}

.is-on .status-dot {
  background: var(--el-color-success);
  box-shadow: 0 0 0 4px var(--el-color-success-light-8);
}

.is-reconnect .status-dot {
  background: var(--el-color-warning);
  box-shadow: 0 0 0 4px var(--el-color-warning-light-8);
}

.is-off .status-dot {
  background: var(--el-color-danger);
  box-shadow: 0 0 0 4px var(--el-color-danger-light-8);
}

.status-text {
  font-size: 14px;
  font-weight: 600;
  line-height: 1.4;
  color: var(--el-text-color-primary);
}

.header-tools {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.setting-label {
  font-size: 13px;
  color: var(--el-text-color-secondary);
}

/* ================= 登录页 ================= */
.login-page {
  flex: 1;
  display: flex;
  flex-direction: column;
}

.login-card {
  width: 100%;
  max-width: 440px;
  margin: auto;
  padding: 32px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 12px;
}

.connect-btn {
  width: 100%;
  margin-top: 4px;
}

.account-row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
}

.random-btn {
  flex-shrink: 0;
  white-space: nowrap;
}

.input-clear {
  cursor: pointer;
  color: var(--el-text-color-placeholder);
}

.input-clear:hover {
  color: var(--el-text-color-secondary);
}

/* 记住登陆（右对齐） */
.remember-row {
  display: flex;
  justify-content: flex-end;
  margin: -4px 0 12px;
}

/* 用户协议（登录按钮下方居中） */
.protocol-row {
  display: flex;
  justify-content: center;
  margin-top: 12px;
}

.protocol-link {
  color: var(--el-color-primary);
  cursor: pointer;
}

.protocol-content {
  max-height: 60vh;
  overflow-y: auto;
  font-size: 13px;
  line-height: 1.8;
  color: var(--el-text-color-regular);
}

.protocol-content p {
  margin: 0 0 10px;
}

/* ================= 已登录面板 ================= */
.connected-page {
  display: flex;
  flex-direction: column;
  gap: 16px;
}

/* 账号操作与数据概览 */
.overview-head {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 16px;
}

.account-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
  flex-shrink: 0;
}

/* 账号数据 */
.stat-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}

.stat-cell {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
  padding: 12px 14px;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 10px;
  background: var(--el-fill-color-light);
}

.stat-label {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.stat-value {
  font-family: 'Consolas', 'SFMono-Regular', 'Menlo', monospace;
  font-size: 16px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.stat-value.money {
  color: var(--el-color-primary);
}

.stat-hint {
  font-size: 12px;
  color: var(--el-text-color-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 分类菜单 + 内容区 */
.connected-layout {
  display: flex;
  gap: 16px;
  align-items: flex-start;
}

.side-menu {
  flex-shrink: 0;
  width: 168px;
  padding: 6px;
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 12px;
  background: var(--el-bg-color);
  --el-menu-bg-color: transparent;
  --el-menu-hover-bg-color: var(--el-fill-color-light);
  --el-menu-active-color: var(--el-color-primary);
  --el-menu-border-color: var(--el-border-color-lighter);
}

.side-menu :deep(.el-menu-item) {
  height: 40px;
  line-height: 40px;
  margin-bottom: 2px;
  border-radius: 8px;
  font-size: 14px;
  color: var(--el-text-color-regular);
}

.side-menu :deep(.el-menu-item:last-child) {
  margin-bottom: 0;
}

.side-menu :deep(.el-menu-item.is-active) {
  background: var(--el-color-primary-light-9);
  font-weight: 600;
}

.content-panel {
  flex: 1;
  min-width: 0;
}

/* ================= 内容区 ================= */
.section {
  display: flex;
  flex-direction: column;
  gap: 16px;
  padding: 20px 24px;
  background: var(--el-bg-color);
  border: 1px solid var(--el-border-color-lighter);
  border-radius: 12px;
}

.section-title {
  margin: 0;
  padding-bottom: 12px;
  font-size: 15px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  border-bottom: 1px solid var(--el-border-color-lighter);
}

/* 审核页内小节标题：字号更小，避免与页面主标题同级 */
.review-sub-title {
  font-size: 13px;
  padding-bottom: 8px;
}

.func-name-cell {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

/* 云函数说明：文档形式，保留换行 */
.func-desc {
  white-space: pre-line;
  line-height: 1.6;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

/* ================= 图床 ================= */
.image-host {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 12px;
}

/* 图床空状态提示 */
.image-empty {
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.image-result {
  display: flex;
  flex-direction: column;
  gap: 10px;
  width: 100%;
  max-width: 560px;
}

.image-preview {
  max-width: 320px;
  max-height: 240px;
  border-radius: 8px;
  border: 1px solid var(--el-border-color-lighter);
  object-fit: contain;
  background: var(--el-fill-color-light);
}

.image-url-row {
  display: flex;
  align-items: center;
  gap: 8px;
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

/* 词库商城卡片：背景图 + 头像 */
.shop-card {
  padding: 0;
}

.shop-card-cover {
  position: relative;
  height: 96px;
  background-size: cover;
  background-position: center;
}

.shop-card-cover.is-empty {
  background: linear-gradient(135deg, var(--el-color-primary), var(--el-color-primary-light-5));
}

.shop-card-avatar {
  position: absolute;
  left: 12px;
  bottom: -20px;
  width: 48px;
  height: 48px;
  display: flex;
  align-items: center;
  justify-content: center;
  overflow: hidden;
  border-radius: 50%;
  font-size: 20px;
  font-weight: 600;
  color: #fff;
  background: var(--el-color-primary);
  border: 3px solid var(--el-fill-color-lighter);
  box-shadow: var(--el-box-shadow-light);
}

.shop-card-avatar img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.shop-card-head {
  padding: 26px 12px 0;
}

.shop-card-author {
  padding: 0 12px;
  font-size: 12px;
  color: var(--el-text-color-secondary);
}

.shop-card .info-row {
  padding: 0 12px;
}

.shop-card .info-card-actions {
  padding: 4px 12px 12px;
}

.shop-author {
  color: var(--el-text-color-secondary);
}

.info-card-title {
  flex: 1;
  min-width: 0;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-text-color-primary);
  word-break: break-all;
}

.info-card-price {
  flex-shrink: 0;
  font-family: 'Consolas', 'SFMono-Regular', 'Menlo', monospace;
  font-size: 14px;
  font-weight: 600;
  color: var(--el-color-primary);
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

.info-row .func-desc {
  flex: 1;
  min-width: 0;
}

.info-card-actions {
  display: flex;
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

/* ================= 响应式 ================= */
@media (max-width: 768px) {
  .page-header {
    flex-wrap: wrap;
    gap: 8px;
  }

  .status {
    padding: 4px 0;
    margin-left: 0;
  }

  .login-card {
    padding: 24px;
  }

  .overview-head {
    flex-direction: column;
    gap: 12px;
  }

  .account-actions {
    width: 100%;
  }

  .account-actions :deep(.el-button + .el-button) {
    margin-left: 0;
  }

  .stat-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .connected-layout {
    flex-direction: column;
  }

  .side-menu {
    display: flex;
    width: 100%;
    padding: 4px;
  }

  .side-menu :deep(.el-menu-item) {
    flex: 1;
    height: 36px;
    line-height: 36px;
    margin: 0 2px 0 0;
    padding: 0;
    justify-content: center;
  }

  .side-menu :deep(.el-menu-item:last-child) {
    margin-right: 0;
  }

  .section {
    padding: 16px;
  }
}

@media (max-width: 480px) {
  .stat-grid {
    grid-template-columns: minmax(0, 1fr);
  }
}
</style>
