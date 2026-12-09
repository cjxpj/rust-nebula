import { config } from './config.js'

let ws = null
let connectingPromise = null
let msgId = 0
const pendingRequests = new Map()
let reconnectTimer = null
const pushListeners = new Set()
const persistentSends = new Map()
let unauthHandler = null
let wsAuthenticated = false
let lastMessageTime = 0
let heartbeatTimer = null
let heartbeatCheckTimer = null

const WS_ADDRESS_REQUIRE_HOST = 'nebulaopui.cjxpj.com'
const WS_ADDRESS_STORAGE_KEY = 'nebula_opui_ws_address'
let wsAddressRequiredHandler = null
let wsAddressPrompted = false

// 注册"需要填写 WS 地址"回调：特殊域名下 WS 连接失败时触发
export function onWsAddressRequired(fn) {
  wsAddressRequiredHandler = fn
}

// 已保存的自定义 WS 地址（完整 ws://wss:// 地址，或 / 开头的路径）
export function getStoredWsAddress() {
  return localStorage.getItem(WS_ADDRESS_STORAGE_KEY) || ''
}

// 保存自定义 WS 地址（留空则保存默认路径 nebula；保存后重置提示标记，允许重新校验）
export function saveWsAddress(address) {
  const p = (address || '').trim().replace(/\/+$/, '')
  localStorage.setItem(WS_ADDRESS_STORAGE_KEY, p || 'nebula')
  wsAddressPrompted = false
}

export const DEFAULT_WS_ADDRESS = 'ws://localhost:8080/nebula'

const wsStatusListeners = new Set()
export function getWsConnected() {
  return !!(ws && ws.readyState === WebSocket.OPEN)
}
export function onWsStatusChange(fn) {
  if (typeof fn !== 'function') return () => {}
  wsStatusListeners.add(fn)
  fn(getWsConnected())
  return () => wsStatusListeners.delete(fn)
}
// 通知所有状态监听器（连接建立/断开/超时/主动关闭等任何状态变化后调用）
function notifyWsStatus() {
  const v = getWsConnected()
  for (const fn of wsStatusListeners) {
    try {
      fn(v)
    } catch (e) {
    }
  }
}

// 当前是否处于需要手动填写 WS 地址的域名
function isWsAddressRequired() {
  const host = window.location.hostname
  return host === WS_ADDRESS_REQUIRE_HOST || host.endsWith('.' + WS_ADDRESS_REQUIRE_HOST)
}

// 注册未认证回调（仅 API 返回 unauthorized 时触发；连接中断/服务重启走自动重连，不触发）
export function onUnauthorized(fn) {
  unauthHandler = fn
}

function handleUnauthorized() {
  disconnect()
  sessionStorage.removeItem('nebula_opui_key')
  localStorage.removeItem('nebula_opui_key')
  if (unauthHandler) unauthHandler()
}

function getKey() {
  // 公开文档页不携带面板凭证（服务端直出时注入 window.__NEBULA_DOCS__）：
  // 文档接口由服务端按「公开文档」开关放行，避免本地过期的快捷登录码把公开页带进鉴权失败。
  if (window.__NEBULA_DOCS__ === 1) return ''
  return localStorage.getItem('nebula_opui_key') || sessionStorage.getItem('nebula_opui_key') || ''
}

// 或 / 开头的路径拼到固定 localhost）；否则用配置的 API 基础路径推导（挂在访问路径本身）
function getWsUrl() {
  const stored = getStoredWsAddress()
  if (stored) {
    if (/^wss?:\/\//.test(stored)) {
      return stored
    }
    return 'ws://localhost:8080' + (stored.startsWith('/') ? stored : '/' + stored)
  }
  const base = String(config.apiBaseUrl || '').trim()
  // 面板默认挂在 /nebula：`new URL('./', '/nebula')` 会丢掉最后一段得到 `/`，
  // WS 会连到根路径而握手失败。相对基准时直接沿用当前页面路径（去掉末尾斜杠）；
  // 开发服务器（5173）页面在根路径，WS 仍走引擎的 /nebula（由 vite 代理转发）。
  if (!base || base === '.' || base === './') {
    // 公开文档页复用面板的 WS 端点；其他页面仍按当前路径连接。
    const path = window.__NEBULA_DOCS__ === 1
      ? '/nebula'
      : window.location.pathname.replace(/\/+$/, '') || '/nebula'
    const wsProto = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
    return wsProto + '//' + window.location.host + path
  }
  const apiUrl = new URL(base, document.baseURI || window.location.href)
  const wsProto = apiUrl.protocol === 'https:' ? 'wss:' : 'ws:'
  return wsProto + '//' + apiUrl.host + apiUrl.pathname.replace(/\/+$/, '')
}

function ensureConnected() {
  if (ws && ws.readyState === WebSocket.OPEN && wsAuthenticated) {
    return Promise.resolve()
  }
  if (ws && ws.readyState === WebSocket.OPEN && !getKey()) {
    return Promise.resolve()
  }
  if (connectingPromise) {
    return connectingPromise
  }
  const p = doConnect()
  connectingPromise = p
  p.then(
    () => { if (connectingPromise === p) connectingPromise = null },
    () => { if (connectingPromise === p) connectingPromise = null }
  )
  return p
}

// 主动建立 WS 连接（登录页挂载时调用，让右上角状态点实时反映连接状态）
export function connectWs() {
  return ensureConnected()
}

function doConnect() {
  return new Promise((resolve, reject) => {
    if (ws) {
      ws.onclose = null
      ws.onerror = null
      ws.close()
      ws = null
      notifyWsStatus()
    }

    let settled = false
    let connectTimer = null
    const settle = (fn, val) => {
      if (settled) return
      settled = true
      if (connectTimer) clearTimeout(connectTimer)
      fn(val)
    }

    // 经隧道首次连接要排队加载几十个资源，5 秒经常不够，会误判成连接失败
    // 经隧道首次连接要排队加载几十个资源，5 秒经常不够，会误判成连接失败
    connectTimer = setTimeout(() => {
      settle(reject, new Error('WebSocket connection timeout'))
      if (ws) {
        ws.onclose = null
        ws.onerror = null
        ws.close()
        ws = null
      }
      notifyWsStatus()
    }, 12000)

    try {
      ws = new WebSocket(getWsUrl())
      // 经隧道转发时服务端按二进制帧回写，必须显式要 ArrayBuffer 再解码；
      // 直连本地服务器时仍是文本帧，两种都要能吃。
      ws.binaryType = 'arraybuffer'

      ws.onmessage = (event) => {
        lastMessageTime = Date.now()
        try {
          const raw =
            typeof event.data === 'string' ? event.data : new TextDecoder().decode(event.data)
          const data = JSON.parse(raw)
          if (data.id) {
            setTimeout(() => {
              const entry = pendingRequests.get(data.id)
              if (entry) {
                clearTimeout(entry.timer)
                pendingRequests.delete(data.id)
                entry.resolve(data.data)
              }
            }, 0)
          } else {
            setTimeout(() => {
              for (const cb of pushListeners) {
                try { cb(data) } catch (e) {  }
              }
            }, 0)
          }
        } catch (e) {  }
      }

      ws.onopen = () => {
        clearTimeout(connectTimer)
        notifyWsStatus()
        const storedKey = getKey()
        if (storedKey) {
          const authId = String(++msgId)
          // 同上：认证请求会和页面资源抢隧道带宽，给足时间再判超时
          // 同上：认证请求会和页面资源抢隧道带宽，给足时间再判超时
          const authTimer = setTimeout(() => {
            pendingRequests.delete(authId)
            wsAuthenticated = false
            settle(reject, new Error('认证超时'))
            if (ws) ws.close()
          }, 15000)
          pendingRequests.set(authId, {
            resolve: (data) => {
              clearTimeout(authTimer)
              if (data && data.valid) {
                wsAuthenticated = true
                startHeartbeat()
                resendPersistentSends()
                settle(resolve)
                return
              }
              if (data && data.valid === false) {
                // 服务端明确判定口令无效（校验口令返回 {"valid":false}）：只有这一种情况销毁凭证
                wsAuthenticated = false
                settle(reject, new Error('密钥验证失败'))
                handleUnauthorized()
                return
              }
              // 其余响应（登录冷却「密码错误次数过多…」、拒绝访问、未知结构）只说明这次没认证成功，
              // 口令本身未必错：把原文抛给调用方，凭证保留，避免一次抖动就要重新输密码。
              wsAuthenticated = false
              settle(reject, new Error((data && data.error) || '认证失败'))
            },
            reject: (err) => {
              clearTimeout(authTimer)
              wsAuthenticated = false
              settle(reject, err)
            },
            timer: authTimer,
          })
          ws.send(JSON.stringify({ id: authId, type: 'check_opui_key', data: { key: storedKey } }))
        } else {
          wsAuthenticated = false
          startHeartbeat()
          resendPersistentSends()
          settle(resolve)
        }
      }

      ws.onclose = () => {
        stopHeartbeat()
        wsAuthenticated = false
        ws = null
        notifyWsStatus()
        for (const [id, { reject: rej, timer }] of pendingRequests) {
          clearTimeout(timer)
          pendingRequests.delete(id)
          rej(new Error('WebSocket disconnected'))
        }
        settle(reject, new Error('WebSocket connection closed'))
        scheduleReconnect()
      }

      ws.onerror = () => {
        ws?.close()
      }
    } catch (e) {
      settle(reject, e)
    }
  })
}

function stopHeartbeat() {
  if (heartbeatTimer) {
    clearInterval(heartbeatTimer)
    heartbeatTimer = null
  }
  if (heartbeatCheckTimer) {
    clearInterval(heartbeatCheckTimer)
    heartbeatCheckTimer = null
  }
}

function startHeartbeat() {
  stopHeartbeat()
  lastMessageTime = Date.now()

  heartbeatTimer = setInterval(() => {
    if (ws && ws.readyState === WebSocket.OPEN) {
      try {
        ws.send(JSON.stringify({ id: String(++msgId), type: 'ping' }))
      } catch (e) {  }
    }
  }, 30000)

  heartbeatCheckTimer = setInterval(() => {
    if (Date.now() - lastMessageTime > 60000) {
      stopHeartbeat()
      if (ws) {
        ws.onclose = null
        ws.close()
        ws = null
        notifyWsStatus()
      }
      wsAuthenticated = false
      scheduleReconnect()
    }
  }, 15000)
}

function scheduleReconnect() {
  if (reconnectTimer) return
  if (!wsAddressPrompted && isWsAddressRequired() && wsAddressRequiredHandler) {
    wsAddressPrompted = true
    wsAddressRequiredHandler()
  }
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null
    ensureConnected().catch(() => {
      scheduleReconnect()
    })
  }, 3000)
}

// 注册服务端推送回调（如 login_event、online_update 通知） 返回取消监听的函数
export function onPush(callback) {
  pushListeners.add(callback)
  return () => pushListeners.delete(callback)
}

// 发送单向 WebSocket 消息（不等待响应），如订阅/取消订阅事件推送。
export function wsSend(data, { persistent = false } = {}) {
  if (persistent) {
    persistentSends.set(data.type, data)
  } else {
    persistentSends.delete(data.type)
  }
  return sendRaw(data)
}

async function sendRaw(data) {
  await ensureConnected()
  if (ws && ws.readyState === WebSocket.OPEN) {
    ws.send(JSON.stringify({ id: String(++msgId), type: data.type, data: data.data || {} }))
  }
}

// 连接认证完成后重发所有持久订阅，恢复页面级订阅状态（如实时终端）
function resendPersistentSends() {
  if (!ws || ws.readyState !== WebSocket.OPEN) return
  for (const data of persistentSends.values()) {
    try {
      ws.send(JSON.stringify({ id: String(++msgId), type: data.type, data: data.data || {} }))
    } catch (e) {  }
  }
}

// 通过 WebSocket 发送 API 请求 兼容原 HTTP POST 接口：apiPost({ type, data }, { noRetry, timeout }?
export async function apiPost(data, { noRetry = false, timeout = 15000 } = {}) {
  const maxRetries = noRetry ? 0 : 3
  let lastError = null

  for (let attempt = 0; attempt <= maxRetries; attempt++) {
    try {
      await ensureConnected()
      if (!ws || ws.readyState !== WebSocket.OPEN) {
        throw new Error('WebSocket disconnected')
      }

      const id = String(++msgId)
      const respData = await new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          pendingRequests.delete(id)
          reject(new Error('Request timeout'))
        }, timeout)
        pendingRequests.set(id, { resolve, reject, timer })
        ws.send(JSON.stringify({ id, type: data.type, data: data.data }))
      })

      if (respData && respData.status === 'error') {
        // 服务端未认证时返回的是「未授权：请先输入面板密码」，不是英文标识；
        // 只有它说明凭证没被这条连接认可，其余错误（业务报错、登录冷却、拒绝访问）
        // 都只应抛给调用方，不能顺手把本地凭证清掉。
        if (typeof respData.error === 'string' && respData.error.startsWith('未授权')) {
          handleUnauthorized()
        }
        const err = new Error(respData.error || 'API error')
        if (!noRetry && attempt < maxRetries) {
          lastError = err
          await new Promise(r => setTimeout(r, 1000 * Math.pow(2, attempt)))
          continue
        }
        throw err
      }

      return respData
    } catch (err) {
      lastError = err
      if (attempt < maxRetries) {
        await new Promise(r => setTimeout(r, 1000 * Math.pow(2, attempt)))
      }
    }
  }

  throw lastError || new Error('API 请求失败')
}

// 断开 WebSocket 连接（登出时调用）
export function disconnect() {
  stopHeartbeat()
  wsAuthenticated = false
  if (reconnectTimer) {
    clearTimeout(reconnectTimer)
    reconnectTimer = null
  }
  if (connectingPromise) {
    connectingPromise = null
  }
  if (ws) {
    ws.onclose = null
    ws.close()
    ws = null
  }
  notifyWsStatus()
}
