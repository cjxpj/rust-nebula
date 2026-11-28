import { fileURLToPath, URL } from 'node:url'

import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import vueDevTools from 'vite-plugin-vue-devtools'
import AutoImport from 'unplugin-auto-import/vite'
import Components from 'unplugin-vue-components/vite'
import { ElementPlusResolver } from 'unplugin-vue-components/resolvers'
import viteCompression from 'vite-plugin-compression'

// Monaco 的 ESM 版本不带语言包：`nls.localize()` 在源码模式下 `data` 是字符串，
// 函数直接把英文原文返回，没有任何可替换的索引表。所以中文只能在 localize 这一层加映射：
// 把 monaco 内部对 `nls.js` 的相对导入重定向到 `src/monaco/nls.zh.js`，
// 右键菜单、命令面板、菜单栏就都走那张「原文 → 中文」表，未收录的词条回退英文。
const ZH_NLS = fileURLToPath(new URL('./src/monaco/nls.zh.js', import.meta.url))

function monacoNlsZh() {
  return {
    name: 'nebula-monaco-nls-zh',
    enforce: 'pre',
    resolveId(source, importer) {
      if (!importer) return null
      if (!source.endsWith('nls.js') || source.endsWith('nls.messages.js')) return null
      if (!importer.replace(/\\/g, '/').includes('monaco-editor/esm/vs/')) return null
      return ZH_NLS
    },
  }
}

// dev 下 monaco 会被 Vite 用 esbuild 预构建成 `node_modules/.vite/deps` 里的一堆副本，
// 那一步不经过上面的 rollup 插件，菜单会退回英文。给预构建加同一套重定向，
// 让 `npm run dev` 与 `npm run build:panel` 的行为一致。
export function monacoNlsZhEsbuild() {
  return {
    name: 'nebula-monaco-nls-zh',
    setup(build) {
      build.onResolve({ filter: /(^|[\\/])nls\.js$/ }, (args) => {
        const importer = (args.importer || '').replace(/\\/g, '/')
        if (!importer.includes('monaco-editor/esm/vs/')) return null
        return { path: ZH_NLS }
      })
    },
  }
}

// gzip 产物由面板构建关闭（只留 brotli），避免两套预压缩文件一起进内嵌包。
export function makePlugins({ gzip = true } = {}) {
  return [
    monacoNlsZh(),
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
  // `?worker` 入口（editor/css/html/json worker）走独立的打包流程，上面的 resolveId 覆盖不到，
  // 这里单独挂一次，让 worker 内部的 localize 也用同一张词表。
  worker: {
    plugins: () => [monacoNlsZh()],
  },
  optimizeDeps: {
    esbuildOptions: {
      plugins: [monacoNlsZhEsbuild()],
    },
  },
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
      'monaco-editor/esm/vs': fileURLToPath(
        new URL('./node_modules/monaco-editor/esm/vs', import.meta.url),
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
