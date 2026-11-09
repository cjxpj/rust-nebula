# AI协作

AI 协作库：维护 OpenAI 兼容模型配置，并提供对话、流式对话、补全、文档问答，以及管理面板的 AI 工作台后端（会话、智能体、技能、记忆、审批、文件变更、任务布局）。所有模型请求都通过 [openai](openai.md) 库发起。`api_key` 只以 `enc:` 密文落盘，对外返回的模型信息一律脱敏。

- 版本：0.5.0
- 地址：`github.com/cjxpj/rust-nebula/AI协作`
- 依赖：`openai`
- 引入：`$引入 AI协作$`

`[广播函数]服务器启动` 会把面板事件注册到事件总线；`管理面板/WS` 对未知接口类型统一转发事件总线，因此面板前端原有的 `get_ai_config` / `ai_chat` / `list_ai_sessions` 等接口全部由本库处理。

## 公开函数

| 调用 | 说明 |
| --- | --- |
| `$启用$` / `$可用$` | 是否启用、是否已配置可用模型 |
| `$取模型列表$` | 脱敏后的模型列表 |
| `$取当前模型$` / `$取模型 编号$` | 当前模型 / 指定编号的模型 |
| `$取配置$` | 面板配置（密钥脱敏） |
| `$对话 请求$` | 单轮对话，返回 `{status, content, …}` |
| `$补全 提示$` | 一条 system + user 消息的补全 |
| `$流式对话 请求 回调$` | 流式对话，逐片回调 |
| `$流式对话带参 请求 回调 上下文 句柄$` | 同上，回调额外收到上下文与句柄 |
| `$保存配置 数据$` | 保存模型与面板配置 |

## 面板事件

| 分组 | 事件 |
| --- | --- |
| 配置 | `get_ai_config`、`save_ai_config` |
| 聊天 | `ai_chat`、`cancel_ai_chat` |
| 会话 | `list_ai_sessions`、`create_ai_session`、`get_ai_session`、`save_ai_session`、`clear_ai_session`、`truncate_ai_messages`、`delete_ai_session`、`compress_ai_session`、`export_ai_sessions`、`import_ai_sessions` |
| 智能体 | `list_ai_agents`、`save_ai_agent`、`delete_ai_agent`、`set_session_agent` |
| 技能 | `list_ai_skills`、`save_ai_skill`、`delete_ai_skill` |
| 记忆 | `get_ai_memory`、`save_ai_memory` |
| 审批 | `list_ai_approvals`、`ai_tool_approval_result` |
| 文件变更 | `list_ai_file_changes`、`revert_ai_file_changes`、`confirm_ai_file_changes` |
| 图片 | `ai_upload_image` |
| 任务布局 | `get_ai_task_layout`、`save_ai_task_layout` |

## 聊天

`ai_chat` 是同步单轮对话：追加用户消息与草稿后调用当前模型，把回复（或错误文本）写回最后一条 assistant 消息，然后返回 `{status:'ok', session, usage}`。

- 请求字段：`session_id`、`message`、`images`、`context`、`stream_id`；没有 `session_id` 且带 `system` / `messages` 时走一次性对话。
- 未启用或未配置模型时，回复写为 `（未配置模型）`，不会发起网络请求。
- 当前不发起工具调用，也不推送 `ai_stream_*` / `ai_tool_approval` / `ai_stream_compacted` 流式事件；前端以响应返回的 `session` 为准。
- `cancel_ai_chat`、审批与文件变更接口保留（事件与存储已就绪），但同步生成期间无法中断或等待人工审批。
- `compress_ai_session` 仍可手动把较早消息压缩进会话记忆。

## 子包

| 路径 | 说明 |
| --- | --- |
| `AI面板/main.n` | 事件注册与分派、配置读写、图片上传、面板接口 |
| `聊天/main.n` | 同步单轮生成与会话回写 |
| `工具/main.n` | 工具定义与执行（文件、词库、文档、图片、转交） |
| `会话/main.n` | 会话增删改查、截断、导出 / 导入、用量估算 |
| `智能体/main.n` | 内置词库助手与自定义智能体 |
| `技能/main.n` | 内置技能（`管理面板/文档/skills`）与自定义技能 |
| `记忆/main.n` | 项目记忆读写 |
| `审批/main.n` | 工具审批队列 |
| `文件变更/main.n` | 改动记录、快照、驳回 / 确认 |
| `存储/main.n` | 路径、JSON 读写、编号、推送、取消与草稿键 |
| `布局/main.n` | 任务布局读写 |
| `文档问答/main.n` | 通用文档检索问答 |

## 数据目录

```text
private/AI/config.json          # 模型列表与面板配置
private/AI/sessions/            # 会话 JSON
private/AI/agents.json          # 自定义智能体
private/AI/skills.json          # 自定义技能
private/AI/memory.md            # 项目记忆
private/AI/layout.json          # 任务布局
private/AI/approvals.json       # 审批记录
private/AI/changes/<会话>.json   # 文件改动记录
private/AI/snapshots/<会话>/     # 改动前快照
private/AI/images/              # 上传的图片
private/system/config.yaml      # 未保存过 AI 配置时的回退（AI 节）
```
