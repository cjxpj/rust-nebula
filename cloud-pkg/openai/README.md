# openai

OpenAI 兼容 API 客户端。只负责协议与网络请求，不读写配置、不依赖具体业务；`AI` 库和需要直接调用模型的其他库都通过本库发起请求。

- 版本：0.3.3
- 地址：`github.com/cjxpj/rust-nebula/cloud-pkg/AI协作/openai`

## 引入

```n
$引入 openai$
```

## 客户端对象

`客:new $OpenAI <连接>$` 创建客户端，所有接口都通过客户端对象调用：

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `base_url` | 是 | 接口根地址，可写 `https://api.example.com/v1`，也可写完整 `/chat/completions` 或 `/embeddings` |
| `model` | 是 | 模型名 |
| `api_key` | 否 | 为空时不发 `Authorization`，适合本地模型 |
| `timeout` | 否 | 请求超时（秒），默认 120，收敛到 1–3600 |
| `max_tokens` | 否 | 请求未指定 `max_tokens` 时使用 |
| `reasoning_effort` | 否 | 推理强度，非空时透传 |
| `retries` | 否 | 失败重试次数，默认 2，收敛到 0–5 |
| `retry_delay` | 否 | 重试间隔（毫秒），默认 500，收敛到 0–10000 |
| `organization` | 否 | 写入 `OpenAI-Organization` |
| `project` | 否 | 写入 `OpenAI-Project` |
| `headers` | 否 | 额外请求头对象，最后合并，可覆盖默认头 |
| `include_usage` | 否 | 流式对话为 `true` 时发送 `stream_options.include_usage` |

```n
连:{}
连.base_url:https://api.example.com/v1
连.model:example-model
连.api_key:sk-xxx
连.timeout:120
连.retries:2
连.headers:{"X-Trace-Id":"demo"}
客:new $OpenAI %连%$
```

## 方法

| 调用 | 说明 |
| --- | --- |
| `$客.对话 <请求>$` | 请求 `/chat/completions`，返回内容、推理、工具调用与用量 |
| `$客.流式对话 <请求> <回调>$` | 解析 SSE，逐片回调，并聚合内容、推理、工具调用、用量与 `finish_reason` |
| `$客.流式对话带参 <请求> <回调> <上下文> <句柄>$` | 同上；回调额外收到上下文与句柄（句柄原样传递，可传 WS 连接对象） |
| `$客.补全 <提示>$` | 用一条 system + user 消息调用模型 |
| `$客.向量 <请求>$` | 请求 `/embeddings`，返回 `data`（含向量）、模型与用量 |
| `$客.模型列表$` | `GET /models`，返回模型编号数组 |
| `$客.测试$` | 发一条 `max_tokens=1` 的 ping，验证地址、密钥与模型 |

### 对话请求字段

| 字段 | 说明 |
| --- | --- |
| `messages` | 必填，OpenAI 兼容消息数组；顶层直接传数组也等价 |
| `temperature` / `max_tokens` / `tools` / `tool_choice` | 可选，原样透传 |

成功返回：

```json
{
  "status": "ok",
  "content": "...",
  "reasoning": "...",
  "model": "example-model",
  "finish_reason": "stop",
  "usage": {},
  "message": {},
  "tool_calls": []
}
```

流式返回字段相同，另带 `done`；`message` 与 `tool_calls` 由增量片段拼接而成。

### 向量

```n
求:{}
求.input:["第一段","第二段"]
求.dimensions:1024
果:$客.向量 %求%$
$果.data.0.embedding$
```

`求.input` 可以是字符串或数组；`encoding_format` / `dimensions` 可选透传。

### 示例

```n
$引入 openai$

连:{}
连.base_url:https://api.example.com/v1
连.model:example-model
连.api_key:sk-xxx
客:new $OpenAI %连%$

求:{}
求.messages:[{"role":"user","content":"你好"}]
果:$客.对话 %求%$
$果.content$

流:$客.流式对话 %求% %函数@收片%$
$流.content$
```

## 重试与错误

- 网络错误、HTTP `408` / `429` / `5xx` 会按 `retries` 与 `retry_delay` 自动重试。
- 非重试的 `4xx` 直接返回失败。
- 失败结构统一为 `{"status":"error","error":"..."}`，错误里带 `HTTP 状态码` 与响应体摘要。
- 流式请求只在建立连接阶段重试；流开始后不再重试。

`base_url` 末尾的 `/` 会自动去掉；已包含 `/chat/completions` 或 `/embeddings` 时不会重复拼接。
