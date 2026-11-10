# Ngrok

Ngrok 隧道：**完全由词库实现**——`协议/` 用引擎的通用套接字原语（`创建TLS连接` / `创建TCP连接` + 字节操作）实现 muxado 帧、Auth/Bind JSON RPC 与 HTTP 字节转发，不依赖外部 `ngrok` 可执行，也不需要引擎内置 ngrok 代码。行为对齐 Go 版 `golang.ngrok.com/ngrok`。

- 版本：0.1.1
- 地址：github.com/cjxpj/rust-nebula/Ngrok

## 引入

```n
$引入 Ngrok$
```

## 配置

配置写在 `private/system/config.yaml` 的 `Ngrok` 段。面板「设置 → 面板配置 → Ngrok」填密钥与绑定域名；本地目标固定为核心服务器。

| 键 | 说明 |
| --- | --- |
| `启用` | 启动时是否建立隧道 |
| `密钥` | ngrok authtoken，**必填** |
| `访问链接` | 绑定域名（填你 ngrok 账号下保留的域名；留空使用随机域名） |

```yaml
Ngrok:
  启用: false
  密钥: ""
  访问链接: ""
```

## 面板事件

| 接口 | 说明 |
| --- | --- |
| `get_ngrok` | 读取配置、运行状态与公网地址 |
| `save_ngrok` | 保存配置并按启用状态重连 / 停止 |

## 实现文件

| 文件 | 说明 |
| --- | --- |
| `main.n` | 模块状态、规范地址、事件登记、常驻守护入口 |
| `协议/main.n` | TLS 连接、muxado 帧、Auth/Bind RPC、心跳、窗口回补、HTTP 字节双向转发 |
| `面板.n` | `get_ngrok` / `save_ngrok` |
| `资源/ngrok.ca.crt` | ngrok 私有根 CA（TLS 校验用） |

隧道把 ngrok 入站连接按字节双向转发到核心服务器，HTTP/1.1 keep-alive 与 WebSocket 升级均可透传。
