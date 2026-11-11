# Ngrok

Ngrok 隧道：使用引擎内置的官方 ngrok agent SDK（注入类 `Ngrok`）在进程内建立 HTTP 隧道，不依赖外部 `ngrok` 可执行文件。行为对齐 Go 版 `golang.ngrok.com/ngrok`（authtoken + 可选 domain，留空域名使用随机域名）。

- 版本：0.1.1
- 地址：`github.com/cjxpj/rust-nebula/Ngrok`
- 引入：`$引入 Ngrok$`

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

## 引擎注入类

引擎注册注入类 `Ngrok`（进程内单实例），词库侧可直接使用：

```n
N:new $Ngrok$
$N.设置密钥 %密钥%$
$N.设置域名 %域名%      // 可留空
$N.设置目标 127.0.0.1:8080$
址:$N.启动$             // 返回公网地址；最长等待 12 秒
$N.地址$
$N.连接中$
$N.最近错误$
$N.停止$
```

隧道把 ngrok 入站连接按字节双向转发到本地目标，HTTP/1.1 keep-alive 与 WebSocket 升级均可透传。需要其它隧道时按同样方式在 `pkg/` 下新增词库库。
