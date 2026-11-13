# nebulaOpUI

> 面板前端产物直接落进词库库：`npm run build:panel` → `crates/nebula-launcher/assets/pkg/管理面板/public/`，面板库启动时发布到数据目录网站根 `public/nebula/`，由启动词库的通用静态路由直出（不再注册 `/nebula` 路由），随 `pkg/` 一起打包发布（不要再落到仓库根 `dist/` 或根 `pkg/`，那里被 gitignore / 已清理且无人读取）。
> `npm run build` 仍输出 `frontend/dist`（Cloudflare Pages 部署用），与面板库无关。

This template should help get you started developing with Vue 3 in Vite.

## Recommended IDE Setup

[VS Code](https://code.visualstudio.com/) + [Vue (Official)](https://marketplace.visualstudio.com/items?itemName=Vue.volar) (and disable Vetur).

## Recommended Browser Setup

- Chromium-based browsers (Chrome, Edge, Brave, etc.):
  - [Vue.js devtools](https://chromewebstore.google.com/detail/vuejs-devtools/nhdogjmejiglipccpnnnanhbledajbpd)
  - [Turn on Custom Object Formatter in Chrome DevTools](http://bit.ly/object-formatters)
- Firefox:
  - [Vue.js devtools](https://addons.mozilla.org/en-US/firefox/addon/vue-js-devtools/)
  - [Turn on Custom Object Formatter in Firefox DevTools](https://fxdx.dev/firefox-devtools-custom-object-formatters/)

## Customize configuration

See [Vite Configuration Reference](https://vite.dev/config/).

## Project Setup

```sh
npm install
```

### Compile and Hot-Reload for Development

```sh
npm run dev
```

### Compile and Minify for Production

```sh
npm run build        # → frontend/dist（Cloudflare Pages 部署）
npm run build:panel  # → ../crates/nebula-launcher/assets/pkg/管理面板/public（随 pkg/ 发布，面板库发布到网站根 public/nebula）
```
