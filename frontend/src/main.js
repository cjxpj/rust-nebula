import { createApp } from 'vue'
import App from './App.vue'

import 'element-plus/theme-chalk/dark/css-vars.css'

const app = createApp(App)

// 渲染异常在公网链路上曾经只表现为「整页空白 + 一条 console.error」，没有组件信息也无从定位。
// 这里把组件名和错误堆栈同时打到控制台和页面上，避免再出现「打不开又看不出原因」的状态。
app.config.errorHandler = (err, instance, info) => {
  const name =
    instance?.type?.__name ||
    instance?.type?.name ||
    instance?.$options?.name ||
    (instance ? '(匿名组件)' : '(应用级)')
  console.error('[vue-error]', info, '组件:', name, err)
  try {
    const box = document.createElement('pre')
    box.style.cssText =
      'position:fixed;z-index:2147483647;left:0;top:0;max-width:100vw;max-height:70vh;overflow:auto;' +
      'margin:0;padding:10px;background:#7f1d1d;color:#fff;font:12px/1.55 ui-monospace,monospace;' +
      'white-space:pre-wrap;box-shadow:0 2px 12px rgba(0,0,0,.5)'
    const msg = err && err.stack ? err.stack : String(err)
    box.textContent = `页面渲染失败（${info}）\n组件：${name}\n\n${msg}`
    document.body.appendChild(box)
  } catch (_) {
    /* 展示失败不影响主流程 */
  }
}

// 反向代理把 `/nebula/assets/*` 以 302 补成 `/<token>/nebula/assets/*` 时，同一个入口
// 会被浏览器按两个 URL 各执行一次；第二次 mount 会在已有 vnode 的容器上先卸载旧树，
// 锚点早已不在兄弟链上，直接抛 nextSibling of null 并把整页拆成空白。
// 这里兜住重复挂载：只要容器已经挂过应用就直接跳过，保留第一个实例继续渲染。
const mountEl = document.querySelector('#app')
if (mountEl && mountEl.__vue_app__) {
  console.warn('[nebula] 面板已挂载过，跳过重复挂载（入口被加载了两次）')
} else {
  app.mount(mountEl || '#app')
}
