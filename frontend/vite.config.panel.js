import { defineConfig } from 'vite'
import baseConfig, { makePlugins } from './vite.config.js'

// 面板前端：产物落进管理面板词库库的 `public/`（`crates/nebula-launcher/assets/pkg/管理面板/public`），
// 面板库启动时把这份产物发布到数据目录的网站根 `public/nebula/`，由启动词库的通用静态路由直出，
// 不需要再注册 `/nebula` 与 `/nebula/assets/*`（关闭面板时由面板库拦截该路径）。
// 不要落到仓库根的 dist/ 或根 `pkg/`（都已清理 / gitignore、无人使用）。
// 通用静态路由与发布后的页面都用 `$输出静态` 直出，会按 Accept-Encoding 选择 `.br` / `.gz`；
// 面板只产 `.br`（现代浏览器均支持 brotli，不支持的客户端回退未压缩传输），避免两套预压缩文件放大内嵌包。
export default defineConfig({
  ...baseConfig,
  plugins: makePlugins({ gzip: false }),
  // 发布到网站根后挂在 `/nebula`：页面与 WS 共用 `/nebula`，静态资源统一走 `/nebula/assets/*`。
  base: '/nebula/',
  build: {
    ...baseConfig.build,
    outDir: '../crates/nebula-launcher/assets/pkg/管理面板/public',
    emptyOutDir: true,
  },
})
