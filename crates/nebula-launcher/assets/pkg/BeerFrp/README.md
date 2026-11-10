# BeerFrp

BeerWebFrp 隧道客户端：连上服务端后，把公网 `/api/ws` 下发的 HTTP 请求反向代理到本地服务器。

- 版本：0.1.2
- 地址：github.com/cjxpj/rust-nebula/BeerFrp

## 引入

```n
$引入 BeerFrp$
```

## 配置

配置写在 `private/system/config.yaml` 的 `BeerFrp` 段。面板「设置 → 面板配置 → BeerFrp」只需填密钥（可留空）；服务端固定 `wss://frp.cjxpj.com/api/ws`，本地目标固定为核心服务器。

| 键 | 说明 |
| --- | --- |
| `启用` | 启动时是否连接隧道 |
| `密钥` | 服务端令牌的 secret（握手帧 `{"token":…}`）；**留空为匿名连接**，公网地址由服务端随机分配且每次重连都会变化 |

```yaml
BeerFrp:
  启用: false
  密钥: ""
```

连接成功后服务端会回 `{"message":"connected","link":…,"token":…,"secret":…}`，公网地址记录在 `BeerFrp/公网地址`，面板 `frp_status` 的 `address` 字段会返回它。

## 面板事件

| 接口 | 说明 |
| --- | --- |
| `frp_status` | 读取配置、连接状态与 `address`（公网地址） |
| `frp_save` | 保存配置并按启用状态重连 / 停止；密钥可空 |
| `frp_restart` | 按当前配置重连 |

## 协议

- HTTP 请求帧：`{"id","method","path","headers","body"}`（body 为 base64）。
- HTTP 响应帧：`{"id","status_code","headers","body"}`（body 为 base64），头值为单字符串。
- 本轮只代理普通 HTTP：`type:"ws"` / `ws_frame` 升级帧直接回 `status_code:-1` 关闭外部连接。
- 请求体上限 10MB（引擎 `创建访问` 默认上限）；查询串由服务端丢弃，不会转发。
- 自动重连、Ping/Pong 由引擎 WS 客户端负责，握手在每次重连后自动重发。
