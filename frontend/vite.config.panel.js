import { defineConfig } from 'vite'
import baseConfig, { makePlugins } from './vite.config.js'

// 面板前端：产物落进管理面板词库库的 `public/`（`crates/nebula-launcher/assets/pkg/管理面板/public`），
// 面板库在服务器启动时把 `/nebula` 与 `/nebula/assets/*` 直接指向该目录（库内文件更新即时生效），
// 不需要复制到数据目录的网站根。
// 不要落到仓库根的 dist/ 或根 `pkg/`（都已清理 / gitignore、无人使用）。
// 静态直出用 `$输出静态`，会按 Accept-Encoding 选择 `.br` / `.gz`；
// 面板只产 `.br`（现代浏览器均支持 brotli，不支持的客户端回退未压缩传输），避免两套预压缩文件放大内嵌包。
export default defineConfig({
  ...baseConfig,
  plugins: makePlugins({ gzip: false }),
  // 挂在 `/nebula`：页面与 WS 共用 `/nebula`，静态资源统一走 `/nebula/assets/*`。
  base: '/nebula/',
  build: {
    ...baseConfig.build,
    outDir: '../crates/nebula-launcher/assets/pkg/管理面板/public',
    emptyOutDir: true,
  },
})
