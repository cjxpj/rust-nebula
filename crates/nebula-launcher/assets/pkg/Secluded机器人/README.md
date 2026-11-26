# Secluded机器人

Secluded 机器人接入（纯词库实现，函数名与 Go 版 secludedbot 一致）：WS 长连接收消息 → 执行用户词库 → 回复。

- 版本：0.5.0
- 地址：`github.com/cjxpj/rust-nebula/Secluded机器人`

## 引入

```n
$引入 Secluded机器人$
```

`[f]初始化` 声明连接状态；`[广播函数]服务器启动` 在 `Secluded.启用` 为 `true` 时建立 WS 连接，并登记面板事件。

## 配置

`private/system/config.yaml`：

```yaml
Secluded:
  启用: true
  词库: private/bot/secluded
  对接地址: ws://127.0.0.1:24804
  令牌: 协议令牌
```

| 键 | 含义 |
| --- | --- |
| `启用` | `true` 时启动 WS 长连接 |
| `词库` | 用户词库目录，缺省 `private/bot/secluded` |
| `对接地址` | WebSocket 服务地址 |
| `令牌` | 协议令牌（不是前端登录令牌） |
| `调试打印` | 明细日志开关 |

## 用户词库变量

```n
%来源%      // 群聊 / 私聊 / 临时 / 系统推送 / 机器人上线
%群号%
%QQ% %qq% %uid% %昵称%
%MsgId% %Op% %robot% %Robot% %GolineMode%
%主人%      // admin.txt 命中，否则 null
%data%      // 原始数据 JSON；[系统]推送 时为推送 Json
%AT0% … %AtName0% …
```

触发词支持消息正文与 `[群事件]` 等事件，示例见 `资源/Secluded默认词库.n`。

## 主动发送（与 Go 版同名）

```n
$群单发 群号 消息$
$私聊 QQ 消息$
$SEC打印 s 日志文本$
$撤回 群号 消息ID$
$全体禁言 群号$
$获取群列表$
$IMG 1$
```

触发词执行返回的文本会自动回复到来源会话；完整函数表见 `文档.md`。

## 面板事件

| 事件 | 说明 |
| --- | --- |
| `secluded_status` | 启用、词库、连接状态 |
| `secluded_sandbox_run` | 合成消息执行词库，返回沙箱记录 |

面板「重载」调用本库 `重载` 重连，「停止」调用 `停止` 断开并回报离线。

## 子包

| 路径 | 说明 |
| --- | --- |
| `配置/main.n` | 数据根、配置读取、默认词库目录 |
| `协议/main.n` | WS 连接、报文收发、Sync / 响应 / 派发 / 回复 |
| `用户端/main.n` | 面向用户词库的全局发送与管理函数 |
| `长连接.n` | 连接成功 / 断开 / 心跳 / 消息入口 / IMG |
| `面板.n` | 面板状态与沙箱 |
