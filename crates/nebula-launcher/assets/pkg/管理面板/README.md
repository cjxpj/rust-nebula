# 管理面板

纯词库管理面板：提供 `/nebula` 控制面板页面、前端静态资源、面板 WebSocket 与文档接口，并让其他库登记导航菜单、事件与 AI 接口。

- 版本：1.2.0
- 地址：`github.com/cjxpj/rust-nebula/管理面板`

## 引入

```n
$引入 管理面板$
```

`[f]初始化` 生成本次启动的 `快捷登录码`；面板还没有密码时生成随机登录密码、以 SHA256 写入 `db panel password`，明文放在模块变量 `初始登录密码` 里。启动横幅用 `%管理面板.快捷登录码%` / `%管理面板.初始登录密码%` 按库名读取。

## 路由

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| GET | `/nebula` | 直出 `资源/前端/index.html`（no-cache）；产物不存在时 404 |
| WS | `/nebula` | 面板 WebSocket 端点 |
| GET | `/nebula/assets/*` | 前端静态资源（含 `assets/blockly-media`、`assets/favicon.ico`） |

静态资源由 `$输出静态` 直出，带 `.br` / `.gz` 协商、ETag/304 与 Range；`nav` 类产物可长缓存。

文档列表 / 读取 / 搜索走面板 WebSocket 的 `doc_list` / `doc_get` / `doc_search`，不再单独暴露 HTTP 接口。

## 面板 WebSocket

协议与前端约定：

```json
请求  {"id":"<任意>","type":"<接口>","data":{...}}
响应  {"id":"<原样>","data":<结果>}
```

错误结果形如 `{"status":"error","error":"..."}`。

- 未设置面板密码时只允许本机访问；设置密码后按面板口令或本次启动的快捷登录码认证。
- 连接级状态用 `$会话变量$` 保存，断开即回收。
- 文件类接口的路径参数会拒绝 `..`、绝对路径与盘符。

## 导航菜单

其他库在自己的 `[广播函数]服务器启动` 里向本库 `配置` 子包登记菜单，面板通过 `list_plugins` 事件取回：

```n
面板配置:$引入 管理面板/配置$
$面板配置.加菜单项JSON {"id":"my-page","title":"我的页面","icon":"Setting","order":70}$
```

| 调用 | 说明 |
| --- | --- |
| `$加菜单组 <编号> <标题> <图标> <排序>$` | 登记分组 |
| `$加菜单项 <编号> <标题> <图标> <排序>$` | 登记顶层菜单 |
| `$加分组项 <编号> <标题> <分组> <排序> <图标>$` | 登记挂在分组下的菜单 |
| `$加菜单项JSON <JSON>$` | 跨库登记已序列化的菜单项 |
| `$菜单数据$` | 汇总后的导航 JSON |

## AI 接口

`AI面板` 子包把面板事件转给公共 `AI` 库：

| 事件 | 说明 |
| --- | --- |
| `get_ai_config` | 读取脱敏配置 |
| `save_ai_config` | 保存配置（`api_key` 以 `enc:` 密文落盘） |
| `ai_chat` | 按当前模型请求 `/chat/completions` |

## 前端构建

```bash
cd frontend
npm run build:panel
```

产物输出到 `资源/前端`，`/nebula` 与 `/nebula/assets/*` 直接使用该目录。

## 数据目录

```text
private/面板/               # 面板自身数据根
private/system/config.yaml  # 系统配置
pkg/管理面板/文档/           # 面板文档根
pkg/管理面板/资源/前端/       # 前端构建产物
```

## 子包

| 路径 | 说明 |
| --- | --- |
| `配置/main.n` | 路径变量、导航菜单登记、前端 / 文档目录 |
| `导航/main.n` | `list_plugins` 事件入口 |
| `WS/main.n` | 面板 WebSocket 全部接口（含文档 `doc_list` / `doc_get` / `doc_search`） |
| `AI面板/main.n` | AI 配置与对话事件 |
| `首页.n` / `资源.n` | 页面、静态资源 |
