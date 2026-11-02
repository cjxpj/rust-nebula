import { defineConfig } from 'vite'
import baseConfig from './vite.config.js'

// 面板前端：产物直接落进管理面板词库库（`pkg/cjxpj/管理面板/资源/前端`），由 pkg/cjxpj/管理面板 的
// `/assets/*` 路由直出，随 `pkg/` 一起打包发布；不要落到仓库根的 dist/（gitignore、无人使用）。
// 库内用 `$输出静态` 直出，会按 Accept-Encoding 选择 `.br` / `.gz`，因此保留压缩插件。
export default defineConfig({
  ...baseConfig,
  build: {
    ...baseConfig.build,
    outDir: '../pkg/cjxpj/管理面板/资源/前端',
    emptyOutDir: true,
  },
})
