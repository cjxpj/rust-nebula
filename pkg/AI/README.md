# AI

公共 AI API 库：维护 OpenAI 兼容模型配置，供管理面板等库发起对话。`api_key` 只以 `enc:` 密文落盘，对外返回的模型信息一律脱敏。

- 版本：0.1.0
- 地址：`github.com/cjxpj/rust-nebula/AI`

## 引入

```n
$引入 AI$
```

本库不注册路由、不监听事件；`管理面板` 的 `AI面板` 子包把 `get_ai_config` / `save_ai_config` / `ai_chat` 事件转给本库。

## 配置

保存后的配置在 `private/AI/config.json`：

| 字段 | 说明 |
| --- | --- |
| `open` | 是否启用 AI |
| `current_id` | 当前模型编号 |
| `timeout` | 请求超时（秒） |
| `inline_complete` | 代码补全开关 |
| `approval_mode` | 审批模式 |
| `auto_continue` / `auto_continue_max` | 自动继续开关 / 次数 |
| `default_agent_id` | 默认智能体 |
| `models` | 模型列表 |

模型项字段：`id` / `name` / `base_url` / `model` / `vision` / `reasoning` / `reasoning_effort` / `reasoning_model` / `context_length` / `max_tokens` / `rate_limit` / `concurrency` / `api_key`。

未保存过时回退 `private/system/config.yaml` 的 `AI` 节：`启用` / `当前模型` / `超时` / `代码补全` / `审批模式` / `自动继续` / `自动继续次数` / `默认智能体` / `模型列表`。

## 公开接口

| 调用 | 说明 |
| --- | --- |
| `$启用$` | 读 `AI.启用`，返回布尔 |
| `$可用$` | 已启用、选中模型且 `base_url` / `model` 都不为空 |
| `$取模型列表$` | 脱敏模型数组，`api_key` 换成 `api_key_set` |
| `$取模型 <编号>$` | 取完整模型（含解密后的 `api_key`，仅供库内请求）；编号为空取当前模型 |
| `$取配置$` | 面板用配置对象（脱敏） |
| `$保存配置 <JSON>$` | 保存面板提交的配置；未提交的 `api_key` 沿用旧密文，新 key 加密为 `enc:...` |

保存时给对应模型传 `clear_api_key: true` 可清空密钥。成功返回 `{"status":"ok"}`，失败返回 `{"status":"error","error":"..."}`。

## 数据目录

```text
private/AI/config.json   # 模型列表与面板配置
private/system/config.yaml  # 未保存过时的回退配置（AI 节）
```
