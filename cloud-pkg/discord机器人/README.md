# discord机器人

网关长连接收消息 → 执行用户词库 → REST 回复。

- 版本：0.1.19
- 适配版本：3（引擎词库 API 代次；不一致会提示更新库或引擎）
- 地址：`github.com/cjxpj/rust-nebula/cloud-pkg/discord机器人`

## 引入

```n
$引入 discord机器人$
```

`[f]初始化` 声明连接状态；`[广播函数]服务器启动` 在 `启用` 为 `true` 时建立网关连接，并登记面板事件。

## 配置

`private/system/config/discord.yaml`：

```yaml
启用: true
词库: private/bot/discord
令牌: <Bot Token>
调试打印: false
```

| 键 | 含义 |
| --- | --- |
| `启用` | `true` 时启动网关长连接 |
| `词库` | 用户词库目录，缺省 `private/bot/discord` |
| `令牌` | Bot Token（开发者后台 Bot 页签的 Token，不是 OAuth 客户端密钥） |
| `网关意向` | intents 位，缺省 `37377`（GUILDS + GUILD_MESSAGES + DIRECT_MESSAGES + MESSAGE_CONTENT） |
| `网关地址` | 自定义网关，缺省 `wss://gateway.discord.gg/?v=10&encoding=json` |
| `接口地址` | REST 根，缺省 `https://discord.com/api/v10`；走代理或自建网关时改这里 |
| `心跳间隔` | 初始心跳毫秒数，缺省 `41250`（HELLO 下发的间隔会覆盖它） |
| `调试打印` | 明细日志开关 |

### 必须打开的两个开关

1. 开发者后台 **Bot → Message Content Intent** 必须开启，否则 `content` 一律为空，收到消息也跑不了词库。
2. 邀请链接的 scope 要有 `bot`，权限里至少勾 **Send Messages**、**Read Message History**；要撤回 / 加表情还需要 **Manage Messages**、**Add Reactions**。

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
```

## 子包 / 模块

| 路径 | 说明 |
| --- | --- |
| `配置/main.n` | 数据根、配置读取、默认词库目录 |
| `状态.n` | 日志、沙箱记录、连接管理（启动 / 断开 / 重连）、实例表（`实例表` / `机器人键`） |
| `入口/长连接.n` | 网关会话：HELLO / IDENTIFY / 心跳 / dispatch |
| `入口/面板.n` | 面板事件 |
| `接口/main.n` | 类 `Discord` 的 REST 接口 |
| `接口/机器人函数.n` | 注入账号词库的私有裸名函数（装饰器收集进 `f`，同目录随 `接口` 自动并入） |

## 与其它 IM 库的差异

- 没有 HTTP 回调路由，全靠主动连 `wss://gateway.discord.gg`；因此**不能**把本库当 webhook 服务用。
- 心跳是 JSON 的 `op=1`（不是 WebSocket Ping 帧），序号与间隔跨线程放在系统变量里。
- 断线重连一律走新的 IDENTIFY（不做 RESUME），重连期间的离线消息不会补发。
