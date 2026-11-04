# DAP 调试适配器（nebula-cli dap --stdio）

`nebula-cli dap --stdio` 从 stdin 读 DAP 帧、向 stdout 写帧，把断点/继续/单步翻译成解释器调试原语；词库在独立线程执行，暂停时协议线程仍可收发帧。

## 用法

```bash
nebula-cli dap --stdio
nebula-cli dap        # 其他参数报错：MVP 只支持标准输入输出
```

不监听端口、不做鉴权、不读环境变量；信息全部来自 `launch`。

## 请求

| 请求 | 行为 |
| --- | --- |
| `initialize` | 返回能力集，随后发 `initialized` |
| `launch` | 解析 `program`/`trigger`/`stopOnEntry`/`noDebug`/`cwd`，登记断点 |
| `setBreakpoints` | `source.path` + `line` 设断点，读 `condition`/`hitCondition`/`logMessage`；兼容 `lines[]`，逐条返回 `verified`/`message` |
| `setFunctionBreakpoints` | 按函数名落到首个可执行行，支持三类条件；失败返回 `verified: false` 与中文原因 |
| `configurationDone` | 启动执行线程（响应先发，事件后到） |
| `threads` | 固定线程 id 1「主线程」 |
| `stackTrace` | 返回 `name`/`source`/`line`/`column` |
| `scopes` | 局部/参数/全局及 `variablesReference` |
| `variables` | 值快照，`start`/`count` 分页，列表/映射/类实例可展开 |
| `evaluate` | 只读表达式；禁止 `$函数…$` 与赋值 |
| `continue` | 恢复，`allThreadsContinued: true` |
| `next`/`stepIn`/`stepOut` | 单步，未暂停返回 -32603 |
| `pause` | 下一条可执行行停下 |
| `disconnect` | 结束会话退出 |
| `terminate` | 结束并退出（清理同 `disconnect`） |
| `setExceptionBreakpoints` | 保存 `all`/`uncaught`/`type:<类型>` |

未列出的请求（如 `setVariable`）返回 `-32601` 与「不支持的请求：xxx」。

## 事件

- `initialized`：`initialize` 响应后发送。
- `stopped`：`reason` 为 `breakpoint`/`condition`/`step`/`pause`/`entry`/`exception`，`threadId` 1；异常带 `text` 与 `exception`（类型、文本、是否捕获）。
- `output`：日志点 `category:"console"` 逐条带 `source`/`line`；普通输出 `category:"stdout"` 结束后一次性发；结束时依次发 `exited`/`terminated`，`exitCode` 0。

## launch 参数

`program`（必填，相对 `cwd`）、`trigger`（默认 `main`）、`stopOnEntry`（首行前停）、`noDebug`（只运行不调试）、`cwd`（相对路径基准）。

## 编辑器配置

```lua
local dap = require("dap")
dap.adapters.nebula = function(cb)
  cb({ type = "executable", command = "nebula-cli", args = { "dap", "--stdio" } })
end
dap.configurations.nebula = { { type = "nebula", request = "launch", name = "调试当前词库", program = "${file}", trigger = "main", stopOnEntry = true } }
```

```json
{"version":"0.2.0","configurations":[{"type":"nebula","request":"launch","name":"调试词库","program":"${workspaceFolder}/词库.n","trigger":"main","stopOnEntry":true}]}
```

```text
Content-Length: 64

{"seq":1,"id":1,"type":"request","command":"initialize","arguments":{}}
```

## 断点校验

断点可下在主词库、同目录源文件与 `launch` 解析出的导入模块。`setBreakpoints` 用 `source_executable_lines` 编译校验，只有真正可执行行返回 `verified: true`；空行/注释/纯头部返回 false 并给出中文 `message`。`launch` 前的断点先记录，之后按登记模块路径重新落点。

- `condition`：命中时求值，真才暂停；支持变量名、`%变量%`、`[算术]` 与条件表达式，不支持 `$函数…$` 与赋值；出错不暂停并提示。
- `hitCondition`：`N`、`>=N`、`%N`（每 N 次）、`==N`；格式错误返回 false。
- `logMessage`：日志点，`{表达式}` 替换为结果后经 `output` 发出并继续，同样累计命中并受前两者约束。

### 函数断点

- 只在主词库与导入模块查找，同名主词库优先；命中位置为函数头后、下一词条头前的首个可执行行。
- 每请求替换上次函数断点；与行断点合并，同一行只留一条（行断点优先）。
- `launch` 前返回 false，`launch` 后自动重新解析。

## 异常断点

- `all` 全部异常（含 `try` 捕获）；`uncaught` 只停未捕获；`type:<类型>` 精确匹配（如 `type:运行时`）。
- 无过滤器不暂停；命中发 `stopped`（`reason:"exception"`），`body.text` 为异常文本，`body.exception` 含类型、文本与是否捕获。

## 变量视图

`scopes` 给「局部」「参数」（无参数省略）「全局」；全局沿模块作用域链合并，顶层 `a:值` 可见。`variables` 的 `value` 是展示文本：列表「列表（N 项）」、映射「映射（N 项）」、类实例「类 名字」；敏感字段显示 `<已脱敏>（敏感字段不显示具体值）`。每层最多 `DAP_VARS_MAX_PER_LEVEL` 条、`DAP_VARS_MAX_DEPTH` 层，可 `start`/`count` 分页。

`evaluate` 只在暂停线程执行，支持 `x`、`[ %x% + 1 ]`、`%账号.名字%`；`$…$` 与赋值返回 `1003`，并受长度、燃料与 200ms 墙钟限制。

## 限制

- 变量视图是快照，继续后旧 `variablesReference` 失效，需重新 `scopes`。
- 条件表达式只读，不支持 `$函数…$`、赋值、文件/网络/进程能力；受长度、燃料与 200ms 限制。
- 支持行/函数/条件/命中次数/日志/异常断点；不支持数据断点与按模块过滤。
- 只支持 stdio，不监听 TCP、无鉴权；`launch` 时全局关闭 JIT，结束后恢复。
- 只暴露一个线程，`stackTrace` 帧都指向同一暂停行；普通输出在结束后一次性发出。

## 测试

```bash
cargo test -p nebula --test dap_breakpoints -- --test-threads=1
cargo test -p nebula --test dap_stdio
```

测试 spawn 真正的 `nebula-cli`，覆盖条件、命中次数、日志点、异常断点、导入模块与函数断点、旧 `lines[]`、`stopOnEntry`、作用域/变量分页、脱敏、`evaluate` 限制与错误码。
