# discord机器人

两种接入方式二选一：网关长连接收普通消息，或 HTTP 回调（interactions）收斜杠命令；两者都执行用户词库。

- 版本：1.3.4
- 适配版本：4（引擎词库 API 代次；不一致会提示更新库或引擎）
- 地址：`github.com/cjxpj/rust-nebula/cloud-pkg/discord机器人`

## 引入

```n
$引入 discord机器人$
```

`[f]初始化` 声明连接状态；`[广播函数]服务器启动` 在 `启用` 为 `true` 时按 `接入方式` 建立网关连接或挂载 HTTP 回调，并登记面板事件。

## 配置

`private/system/config/discord.yaml`：

```yaml
启用: true
词库: private/bot/discord
接入方式: ws
令牌: <Bot Token>
APPID: <Application ID>
公钥: <Public Key>
回调路径: /discord/interactions
调试打印: false
```

| 键 | 含义 |
| --- | --- |
| `启用` | `true` 时按 `接入方式` 启动 |
| `词库` | 用户词库目录，缺省 `private/bot/discord` |
| `接入方式` | `ws` 网关长连接（缺省）/ `http` HTTP 回调；二选一 |
| `令牌` | Bot Token（开发者后台 Bot 页签的 Token，不是 OAuth 客户端密钥），两种方式都必填 |
| `APPID` | Application ID，HTTP 回调必填；ws 模式下只用来拼邀请链接 |
| `公钥` | Public Key（64 位十六进制），HTTP 回调必填，只用于验签 |
| `回调路径` | HTTP 回调路径，缺省 `/discord/interactions` |
| `网关意向` | intents 位，缺省 `37377`（GUILDS + GUILD_MESSAGES + DIRECT_MESSAGES + MESSAGE_CONTENT），仅 ws |
| `网关地址` | 自定义网关，缺省 `wss://gateway.discord.gg/?v=10&encoding=json`，仅 ws |
| `接口地址` | REST 根，缺省 `https://discord.com/api/v10`；走代理或自建网关时改这里 |
| `心跳间隔` | 初始心跳毫秒数，缺省 `41250`（HELLO 下发的间隔会覆盖它），仅 ws |
| `调试打印` | 明细日志开关 |

### 两种接入方式

| | `ws` 网关长连接 | `http` HTTP 回调 |
| --- | --- | --- |
| 收什么 | 频道 / 私聊普通消息（`MESSAGE_CREATE`） | 斜杠命令、按钮等 interactions |
| 需要令牌 | 是（IDENTIFY + REST） | 是（REST） |
| 需要 APPID | 否（只拼邀请链接） | 是（命令注册路径 / 回调归属） |
| 需要公钥 | 否 | 是（Ed25519 验签） |
| 网络要求 | 出站 WebSocket | 入站公网 HTTPS，Discord 要求 3 秒内响应 |
| 引擎路由 | 不注册 | 注册 `POST <回调路径>` → `入口/交互.n` |

HTTP 回调目前实现：`PING` 回 `{"type":1}`；`APPLICATION_COMMAND` **先回 `type 5`（deferred）**，再用 `异步` 后台任务跑 `dic/*.n`、以交互 token `PATCH /webhooks/{APPID}/{token}/messages/@original` 补结果（只取第一条非空输出）。这样命令跑多久都不会撞 3 秒超时，用户看到的是「思考中」再变成正式回复。切换方式后路由不会自动注销（引擎没有注销接口），但 `交互.n` 会先判断 `接入方式`，非 `http` 一律 404。

### HTTP 回调支持哪些交互

| `type` | 含义 | 处理方式 |
| --- | --- | --- |
| `1` | PING | 立刻回 `{"type":1}`；后台保存回调地址时靠它校验验签 |
| `2` | 斜杠命令 | 回 `type 5` deferred，后台跑词库后 PATCH「原消息」 |
| `3` | 按钮 / 下拉菜单 | 回 `type 6` deferred 更新原消息，同一套后台流程 |
| `4` | 自动补全 | 必须 3 秒内回：同步跑词库，词库返回值直接当 `choices` 数组 |
| `5` | 模态提交 | 回 `type 5` deferred，同一套后台流程 |

自动补全的词库要返回选项数组：

```n
返回 [{"name":"显示文本","value":"回填值"}]
```

按钮 / 下拉 / 模态的回复落在**原消息**上（`PATCH .../messages/@original`）；想在原消息之外再补一条，用 `$追加 <交互令牌> <文本>$`。

### 斜杠命令注册

在 `<库目录>/资源/命令.json` 放命令清单即可，`启用` + `http` 时随启动/重载自动注册（文件不存在就跳过）。格式示例见 `资源/命令示例.json`，拷一份改名就行：

```json
[
  { "name": "ping", "description": "探活", "type": 1 },
  { "name": "ask", "description": "问一句", "type": 1,
    "options": [{ "type": 3, "name": "内容", "description": "要问的话", "required": true }] }
]
```

- 数组 → 注册到全局（约 1 小时生效）。想即时生效就改成服务器命令：配置 `命令服务器: <服务器ID>`，或用对象形式 `{"guild":"<服务器ID>","commands":[...]}`（配置里的 `命令服务器` 优先）。
- 注册走 `PUT /applications/{APPID}/commands`，会**整体覆盖**该作用域已有的命令清单。

### HTTP 模式下的变量

与网关模式完全一致（`%来源%` `%群号%` `%QQ%` `%昵称%` `%主人%` `%MsgId%` `%Op%` `%robot%` `%data%`），额外多出：

```n
%交互类型%        // 1/2/3/4/5
%交互ID%          // interaction id
%交互令牌%        // 交互 token（换 followup / 改原消息用）
%交互自定义ID%    // 按钮、下拉、模态的 custom_id（命令没有）
%命令名%          // 斜杠命令名（其它交互为空）
%data%            // 交互体里的 data 原文
```

`%Op%` 取值：`APPLICATION_COMMAND` / `MESSAGE_COMPONENT` / `AUTOCOMPLETE` / `MODAL_SUBMIT`。

### 必须打开的两个开关

1. 开发者后台 **Bot → Message Content Intent** 必须开启（仅 `ws` 方式需要），否则 `content` 一律为空，收到消息也跑不了词库。
2. 邀请链接的 scope 要有 `bot`，权限里至少勾 **Send Messages**、**Read Message History**；要撤回 / 加表情还需要 **Manage Messages**、**Add Reactions**。

`http` 方式还要在开发者后台 **General Information → Interactions Endpoint URL** 填面板生成的完整回调地址（必须公网 HTTPS）。

## 用户词库变量

```n
%来源%              // 群聊（服务器频道）/ 私聊（DM）
%群号%              // 群聊为频道 ID，私聊为 0
%QQ% %qq%           // 用户 ID（Discord 的 snowflake）
%昵称%              // 全局昵称，缺省回退用户名
%主人%              // 命中 <词库根>/admin.txt 时为该 ID，否则 null
%MsgId%             // 消息 ID
%Op%                // 固定 MESSAGE_CREATE
%robot% %Robot%     // Bot 自身 ID
%data%              // MESSAGE_CREATE 的 d 原文
%discord当前频道%   // 频道 ID（回复目标）
%discord当前服务器% // 服务器 ID，私聊为空
%discord当前消息%   // 消息 ID
%discord当前用户%   // 用户 ID
```

## 主动发送

分发链路用 `$创建执行 独立$` 跑账号词库，用装饰器把 `接口` 子包里带 `@$机器人函数$` 的函数指针收进 `f`，再 `$执.注入函数 %f%$` 整表注入，因此直接按裸名调用、不用建实例（裸名函数与分发链路、面板共用 `状态.n` 实例表里的同一个实例，`$机器人键$` 惰性补建）；文本可含空格：

```n
$发送 %discord当前频道% 你好$
$回复 %discord当前频道% %MsgId% 引用回复$
$发送图片 %discord当前频道% https://example.com/a.png 说明文字$
$撤回 %discord当前频道% %MsgId%$
$表情回应 %discord当前频道% %MsgId% 名称:id$
$输入中 %discord当前频道%$
$频道信息 %discord当前频道%$
$成员 %discord当前服务器% %QQ%$
$IMG 1$
```

需要显式实例（固定配置 / 脱离分发）时再用类 `Discord`：`D:new $Discord$` 后 `$D.发送 …$`，方法签名与上面一致。

单条超过 1900 字符会自动分段发送（最多 20 段）。

## 面板事件

| 事件 | 说明 |
| --- | --- |
| `discord_status` | 启用、词库、令牌是否配置、在线状态、Bot 身份 |
| `discord_bot_send` | 主动发一条文本：`{"channel":"频道ID","text":"..."}` |
| `discord_sandbox_run` | 合成消息执行词库，返回沙箱记录 |

## 数据目录

```text
private/bot/discord/                 # 用户词库目录
private/system/config/discord.yaml   # 本库配置
资源/默认词库.n                       # 默认词库模板：启用后、词库文件夹不存在时自动释放
资源/命令.json                        # 可选：斜杠命令清单，http 方式启动/重载时自动注册
资源/命令示例.json                    # 上面这份的格式示例（不会被读取）
```

## 子包 / 模块

| 路径 | 说明 |
| --- | --- |
| `配置/main.n` | 数据根、配置读取、默认词库目录 |
| `状态.n` | 日志、沙箱记录、连接管理（启动 / 断开 / 重连）、实例表（`实例表` / `机器人键`）、公共 `取主人` / `跑用户词库`（含两条自测） |
| `入口/长连接.n` | 网关会话：HELLO / IDENTIFY / 心跳 / dispatch |
| `入口/交互.n` | HTTP 回调：验签 / 按 `type` 分发 / defer + followup |
| `入口/面板.n` | 面板事件 |
| `接口/main.n` | 类 `Discord` 的 REST 接口（消息、频道、成员、命令、交互回执） |
| `接口/机器人函数.n` | 注入账号词库的私有裸名函数（装饰器收集进 `f`，同目录随 `接口` 自动并入） |
| `main.n` | 启动分流（按 `接入方式` 连网关或挂回调）、命令同步、面板重载/停止回调 |

自测：`nebula test cloud-pkg/discord机器人/状态.n`（跑 `取主人` / `跑用户词库` 两条）。

## 与其它 IM 库的差异

- 默认走主动的 `wss://gateway.discord.gg` 长连接；切到 `接入方式: http` 才注册 `POST <回调路径>`，两者不并存（路由会留着但入口自检）。
- 心跳是 JSON 的 `op=1`（不是 WebSocket Ping 帧），序号与间隔跨线程放在系统变量里。
- 断线重连一律走新的 IDENTIFY（不做 RESUME），重连期间的离线消息不会补发。
- 交互回执有 3 秒上限：命令 / 组件 / 模态一律先 defer，再由后台任务改「原消息」；自动补全不能 defer，只能同步跑。
- `doc --check` 会报「文档多余」：本库的裸名函数是装饰器在运行期注入的，静态注册表里查不到，属已知。
