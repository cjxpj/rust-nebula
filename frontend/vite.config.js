import { fileURLToPath, URL } from 'node:url'

import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import vueDevTools from 'vite-plugin-vue-devtools'
import AutoImport from 'unplugin-auto-import/vite'
import Components from 'unplugin-vue-components/vite'
import { ElementPlusResolver } from 'unplugin-vue-components/resolvers'
import viteCompression from 'vite-plugin-compression'

// gzip 产物由面板构建关闭（只留 brotli），避免两套预压缩文件一起进内嵌包。
export function makePlugins({ gzip = true } = {}) {
  return [
    vue(),
    vueDevTools(),
    AutoImport({
      resolvers: [ElementPlusResolver()],
    }),
    Components({
      resolvers: [ElementPlusResolver()],
    }),
    ...(gzip ? [viteCompression({ algorithm: 'gzip', threshold: 10240 })] : []),
    viteCompression({ algorithm: 'brotliCompress', threshold: 10240 }),
  ]
}

export default defineConfig({
  base: './',

  plugins: makePlugins(),
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
      'monaco-editor/esm/vs': fileURLToPath(
        new URL('./node_modules/monaco-editor/esm/vs', import.meta.url)
      ),
    },
  },
  server: {
    // 开发时把面板页面与 WS 转发到本机引擎，`npm run dev` 直接对着真实数据调试。
    // 面板数据接口全部走 `/nebula` 这条 WebSocket，不再有 HTTP API。
    proxy: {
      // 引擎的 WS 握手要求 Origin 的 host 与 Host 头一致，changeOrigin 会改写 Host，
      // 导致浏览器 Origin（localhost:5173）不匹配而被 404 拒绝；开发代理必须保留原 Host。
      '/nebula': { target: 'http://127.0.0.1:8080', ws: true, changeOrigin: false },
    },
  },
  build: {
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (!id.includes('node_modules')) return
          if (id.includes('element-plus') || id.includes('@element-plus')) return 'element-plus'
          if (id.includes('/node_modules/vue/') || id.includes('/node_modules/@vue/')) return 'vue'
        },
      },
    },
    chunkSizeWarningLimit: 2500,
  },
})
