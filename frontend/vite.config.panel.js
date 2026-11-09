import { defineConfig } from 'vite'
import baseConfig, { makePlugins } from './vite.config.js'

// 面板前端：产物直接落进管理面板词库库（`crates/nebula-launcher/assets/pkg/管理面板/资源/前端`），
// 由 pkg/管理面板 的 `/nebula` 页面与 `/nebula/assets/*` 路由直出，随 `pkg/` 一起打包发布；
// 不要落到仓库根的 dist/ 或根 `pkg/`（都已清理 / gitignore、无人使用）。
// 库内用 `$输出静态` 直出，会按 Accept-Encoding 选择 `.br` / `.gz`；面板只产 `.br`
// （现代浏览器均支持 brotli，不支持的客户端回退未压缩传输），避免两套预压缩文件放大内嵌包。
export default defineConfig({
  ...baseConfig,
  plugins: makePlugins({ gzip: false }),
  // 面板由词库挂在 `/nebula`：页面与 WS 共用 `/nebula`，静态资源统一走 `/nebula/assets/*`。
  base: '/nebula/',
  build: {
    ...baseConfig.build,
    outDir: '../crates/nebula-launcher/assets/pkg/管理面板/资源/前端',
    emptyOutDir: true,
  },
})
