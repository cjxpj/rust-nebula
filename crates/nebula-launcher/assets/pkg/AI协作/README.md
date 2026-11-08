# AI协作

AI 协作库：维护 OpenAI 兼容模型配置，并提供对话、流式对话、补全与通用文档问答，同时统一提供管理面板的 AI 配置 / 对话事件。所有模型请求都通过 [`openai`](../openai/README.md) 库发起。`api_key` 只以 `enc:` 密文落盘，对外返回的模型信息一律脱敏。

- 版本：0.4.0
- 地址：`github.com/cjxpj/rust-nebula/AI协作`
- 依赖：`openai`

## 引入

```n
$引入 AI协作$
```

本库不注册路由；`AI面板` 子包负责把 `get_ai_config` / `save_ai_config` / `ai_chat` 事件转给本库，事件在 `[广播函数]服务器启动` 里登记。库内只负责选中模型、解密密钥与拼连接对象，协议与网络请求统一交给 `openai`。

| 事件 | 说明 |
| --- | --- |
| `get_ai_config` | 读取脱敏配置 |
| `save_ai_config` | 保存配置（`api_key` 以 `enc:` 密文落盘） |
| `ai_chat` | 按当前模型请求 `/chat/completions` |

## 配置

保存后的配置在 `private/AI/config.json`：

| 字段 | 说明 |
| --- | --- |
| `open` | 是否启用 AI |
| `current_id` | 当前模型编号 |
| `timeout` | 请求超时（秒，1–3600） |
| `inline_complete` | 代码补全开关 |
| `approval_mode` | 审批模式 |
| `auto_continue` / `auto_continue_max` | 自动继续开关 / 次数（0–100） |
| `default_agent_id` | 默认智能体 |
| `models` | 模型列表 |

模型项字段：`id` / `name` / `base_url` / `model` / `vision` / `reasoning` / `reasoning_effort` / `reasoning_model` / `context_length` / `max_tokens` / `rate_limit` / `concurrency` / `organization` / `project` / `retries` / `retry_delay` / `include_usage` / `headers` / `api_key`。

未保存过时回退 `private/system/config.yaml` 的 `AI` 节：`启用` / `当前模型` / `超时` / `代码补全` / `审批模式` / `自动继续` / `自动继续次数` / `默认智能体` / `模型列表`。

保存时会整理 `base_url`（去空白、去末尾 `/`）、补全空 `id` / `name` / `model`，并在 `current_id` 不存在时自动回退到列表首项。`organization` / `project` / `retries` / `retry_delay` / `include_usage` / `headers` 会原样传给 `openai`；其中 `headers` 只保存与请求使用，不在脱敏输出中返回。

## 公开接口

### 配置

| 调用 | 说明 |
| --- | --- |
| `$启用$` | 读 `open` / `AI.启用`，返回布尔 |
| `$可用$` | 已启用、选中模型且 `base_url` / `model` 都不为空 |
| `$取模型列表$` | 脱敏模型数组，`api_key` 换成 `api_key_set` |
| `$取模型 <编号>$` | 取原始模型项（`api_key` 可能仍是 `enc:` 密文）；编号为空取当前模型 |
| `$取配置$` | 面板用配置对象（脱敏） |
| `$保存配置 <JSON>$` | 保存面板提交的配置；未提交的 `api_key` 沿用旧密文，新 key 加密为 `enc:...` |

保存时给对应模型传 `clear_api_key: true` 可清空密钥。成功返回 `{"status":"ok"}`，失败返回 `{"status":"error","error":"..."}`。

### 对话

```n
// 直接传 messages 数组
果:$对话 [{"role":"user","content":"你好"}]$
// 或传完整请求
求:{}
求.messages:[{"role":"user","content":"你好"}]
求.temperature:0.3
求.max_tokens:700
果:$对话 %求%$
```

`对话` 的请求字段：

| 字段 | 说明 |
| --- | --- |
| `messages` | 必填，OpenAI 兼容消息数组；顶层直接传数组也等价 |
| `model_id` | 可选，指定配置里的模型编号；留空用当前模型 |
| `temperature` / `max_tokens` / `tools` / `tool_choice` | 可选，原样透传；`max_tokens` 缺失时用模型项的 `max_tokens` |

返回：

```json
{
  "status": "ok",
  "content": "...",
  "reasoning": "...",
  "model": "glm-4-flash",
  "finish_reason": "stop",
  "usage": {},
  "message": {},
  "tool_calls": []
}
```

失败返回 `{"status":"error","error":"..."}`。`base_url` 可直接写接口根（如 `https://api.example.com/v1`），也可写完整 `/chat/completions` 地址。

### 流式对话

```n
[函数]收片 片
如果:%片.content%!=
    输出:%片.content%
如果尾

[函数]开始
求:{}
求.messages:[{"role":"user","content":"写一段介绍"}]
果:$流式对话 %求% %函数@收片%$
%果.content%
```

回调参数为 `{type, content, reasoning}`，每片调用一次；结束后返回聚合结果，字段与 `对话` 一致，另带 `done`。

### 补全

| 调用 | 说明 |
| --- | --- |
| `$补全 <提示>$` | 用一条 system + user 消息调用当前模型，返回结构与 `对话` 相同 |

## 文档问答

`文档问答` 会在指定文档根下检索 `.md` / `.n` / `.txt`，把相关片段交给模型，并允许模型通过 `读取文件` 工具继续查阅，最后返回答案、来源与追问建议。

```n
选:{}
选.root:%程序目录%/pkg/管理面板/文档
选.top_k:10
选.rounds:4
选.suggestions:true
果:$文档问答 怎么注册一个 HTTP 路由？ %选%$
%果.answer%
```

| 选项 | 默认 | 说明 |
| --- | --- | --- |
| `root` | `%程序目录%/pkg` | 文档根目录，工具只能读取其下相对路径 |
| `top_k` | `10` | 最多候选文档数 |
| `rounds` | `4` | 工具调用最大轮数 |
| `suggestions` | `true` | 是否生成 3 条追问建议 |
| `model_id` | 当前模型 | 指定模型编号 |

返回：

```json
{
  "status": "ok",
  "answer": "...",
  "sources": ["管理面板/文档/..."],
  "rounds": 1,
  "suggestions": ["...", "...", "..."]
}
```

失败返回 `{"status":"error","error":"..."}`。工具路径会拒绝绝对路径、`..` 与冒号，单文件读取上限 30000 字节。

## 数据目录

```text
private/AI/config.json   # 模型列表与面板配置
private/system/config.yaml  # 未保存过时的回退配置（AI 节）
```
