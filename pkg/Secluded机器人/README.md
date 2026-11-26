# Secluded机器人

Secluded 机器人接入：WS 长连接收消息 → 执行用户词库 → 回复。

- 版本：0.4.2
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
```

| 键 | 含义 |
| --- | --- |
| `启用` | `true` 时启动 WS 长连接 |
| `词库` | 用户词库目录，缺省 `private/bot/secluded` |

## 用户词库变量

```n
%来源%      // 消息来源
%群号%
%QQ%
%uid%
%昵称%
%MsgId%
%Op%        // 操作者（群事件）
%data%      // 系统推送内容
```

触发词支持消息正文与 `[群事件]` 等事件，示例见 `资源/Secluded默认词库.n`。

## 主动发送

分发链路已并入 `用户端`，词库里可直接使用类 `Secluded`：

```n
se:new $Secluded$
$se.群单发 群号 消息$
$se.私聊 QQ 消息$
$se.回复 消息$
$se.SEC打印 s 日志文本$
```

`$se.设置账号 <账号>$` 可固定发送账号，留空回到当前消息账号。

## 面板事件

| 事件 | 说明 |
| --- | --- |
| `secluded_status` | 启用、词库、连接状态 |
| `secluded_sandbox_run` | 合成消息执行词库，返回沙箱记录 |

面板「重载」调用本库 `重载` 重连，「停止」调用 `停止` 断开并回报离线。

## 数据目录

```text
private/bot/secluded/       # 用户词库目录
private/system/config.yaml  # Secluded 节配置
资源/Secluded默认词库.n      # 示例词库，可复制到词库目录使用
```

## 子包

| 路径 | 说明 |
| --- | --- |
| `配置/main.n` | 数据根、配置读取、默认词库目录 |
| `协议/main.n` | WS 连接、报文收发、消息解析 |
| `用户端/main.n` | 类 `Secluded` 的发送接口 |
| `长连接.n` | 连接成功 / 断开 / 心跳 / 收包回调 |
