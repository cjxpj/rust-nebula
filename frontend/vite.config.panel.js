import { defineConfig } from 'vite'
import baseConfig from './vite.config.js'

// 面板前端：产物直接落进面板词库库（`pkg/cjxpj/面板/资源/前端`），由 pkg/cjxpj/面板 的
// `/assets/*` 路由直出，随 `pkg/` 一起打包发布；不要落到仓库根的 dist/（gitignore、无人使用）。
// 库内直出不认 `.gz` / `.br` 预压缩副本，这里去掉压缩插件，避免产物翻倍。
const plugins = (baseConfig.plugins || []).filter((p) => p?.name !== 'vite:compression')

export default defineConfig({
  ...baseConfig,
  plugins,
  build: {
    ...baseConfig.build,
    outDir: '../pkg/cjxpj/面板/资源/前端',
    emptyOutDir: true,
  },
})
