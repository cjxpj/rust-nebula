# DAP 调试适配器（nebula-cli dap --stdio）

`nebula-cli dap --stdio` 从 stdin 读 DAP 帧、向 stdout 写帧，把断点/继续/单步翻译成解释器调试原语；词库在独立线程执行，暂停时协议线程仍可收发帧。

## 用法

```bash
nebula-cli dap --stdio
nebula-cli dap        # 其他参数报错：MVP 只支持标准输入输出
# 面板桥用同一个可执行文件（启动器 / 宿主都内置）：
nebula-launcher --dap-stdio
nebula-cli dap --stdio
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

### VS Code（vscode-nebula 0.3.0+）

插件已内置调试类型 `nebula`，无需另装通用 DAP 客户端：

- F5 → 选「Nebula 词库」；没有 `launch.json` 时用当前打开的 `.n` 文件自动生成配置，或用命令「Nebula: 调试当前词库（断点）」。
- 适配器由插件的 `DebugAdapterDescriptorFactory` 启动 `nebula-cli dap --stdio`，二进制查找顺序与 `nebula.cliPath` 一致（工作区 `target/{release,debug}`、`dist/*`、PATH）。
- 只有 `.n` 可下断点（适配器的 `run_program` 用 `NebulaDic::from_file`，`.wn` 网页词库请用面板「调试运行」）；支持条件、命中次数、日志点、函数断点与异常断点。
- `nebula.debug.trigger` / `nebula.debug.stopOnEntry` 是默认触发词与首行暂停开关，可在 `launch.json` 里用同名参数覆盖。

```json
{
  "type": "nebula",
  "request": "launch",
  "name": "调试当前词库",
  "program": "${file}",
  "trigger": "main",
  "stopOnEntry": true,
  "cwd": "${workspaceFolder}"
}
```

### nvim-dap / 其它编辑器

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

`evaluate` 只在暂停线程执行，支持 `x`、`[%x%+1]`、`%账号.名字%`；`$…$` 与赋值返回 `1003`，并受长度、燃料与 200ms 墙钟限制。

## 面板断点调试（WS→DAP 桥）

面板前端只能走 `/nebula-dic` 的 WS 通道，而 `debug::enable()` 是**进程级全局开关**：在本进程直接开调试会把面板里其它并发请求也拦停。所以每个会话 spawn 一个**当前可执行文件**的隐藏入口：

```text
<当前程序> --dap-stdio     # nebula-launcher / nebula-cli 都支持，内部调用 nebula::dap::run_stdio()
```

`crates/nebula/src/builtins/debug_session.rs` 负责翻译：`$调试会话 <hex>$` 把 WS 命令转成 DAP 请求，读线程把响应 / 事件攒进队列，前端轮询取走。

| WS 命令（type `dic_debug_session`） | 对应 DAP |
| --- | --- |
| `start` | initialize → launch → setBreakpoints → configurationDone |
| `setBreakpoints` | setBreakpoints |
| `continue` / `next` / `stepIn` / `stepOut` / `pause` | 同名请求 |
| `evaluate` | evaluate（监视表达式与悬停求值） |
| `scopes` | stackTrace + scopes + 递归 variables，直接产出变量树、栈帧列表与暂停行；带 `frameId` 时取该帧 |
| `poll` | 取走 stopped / output / terminated 事件与聚合输出 |
| `stop` | disconnect + 结束子进程 + 删除临时词库 |

- 命令 JSON 必须转成十六进制放进 `data.h`：词库层 `$...$` 会按空格拆实参，直接传 JSON 会被拆坏。WS 词库用 `$JSON键读 %请求数据% h$` 取出后交给 `$调试会话`。
- 每个会话在主词库**同目录**写一份临时 `.n`（不覆盖用户文件），断点路径与 `$引入` 解析都按真实目录走，会话结束删除。
- 进程内同时只允许一个会话（`OnceLock<Mutex<Option<Session>>>`），避免在全局调试状态上互相干扰。
- 前端在行号左侧 glyph 边距点断点，暂停时轮询拿到 `stopped` 就请求 `scopes`，**左侧调试侧栏直接换成暂停现场的实时作用域**（局部 / 参数 / 全局，含映射与类成员展开、敏感字段脱敏），并高亮当前行。

### 面板调试侧栏

侧栏按 VSCode 调试视图拆成四个分区，数据都来自同一条 WS→DAP 桥：

| 分区 | 数据来源 | 说明 |
| --- | --- | --- |
| 变量 | `scopes` | 暂停现场的作用域树；未进会话时回退到 `dic_debug_run` 的运行后快照 |
| 监视 | `evaluate` | 表达式保存在 localStorage，每次暂停/切帧重新求值，失败显示原因 |
| 调用堆栈 | `scopes.frames` | 点帧重新取作用域；适配器所有帧指向同一暂停行，行号会保持一致 |
| 断点 | 前端 + `setBreakpoints` | 按文件记在 localStorage，切换标签重新载入，点条目跳行、✕ 删除 |

- 工具栏：继续 / 跳过（next）/ 进入（stepIn）/ 跳出（stepOut）/ 停止，对应 VSCode 的 F5 / F10 / F11 / Shift+F11 / Shift+F5。
- 悬停求值：暂停时悬停标识符（含 `a.b` 链路与中文变量名）走 `evaluate` 返回 `context:"hover"`，未暂停不请求。
- 「运行」在**当前文件有断点**时改走调试会话（等同 VSCode F5：照样命中断点），结束后把会话输出回填到结果面板；没有断点时仍用 `dic_debug_run`，保留语法告警与运行后变量快照。
- 「断点调试」以 `stopOnEntry: true` 启动，停在首个可执行行前，等同 VSCode 默认 launch 配置。

### IDE 页（资源管理器 + 编辑区）

HomeView 的 IDE 外壳里，活动栏「运行和调试」侧栏与编辑区底部面板共用 `frontend/src/ideDebug.js`：

- 侧栏：工具栏（继续 / 跳过 / 进入 / 跳出 / 停止）+「断点 / 变量 / 调用堆栈 / 监视」四个分区，数据来自同一条桥。
- 断点：编辑器行号左侧 glyph 边距点击或 `F9` 切换（`MonacoEditor` 暴露 `ready` 事件与 `getEditor()`），按文件存在 localStorage（`nebula_ide_breakpoints`）；红点样式 `.fm-bp-glyph` 必须放全局 `style` 块。
- 运行：有断点走 `startDebug`（DAP），没有断点走 `runPlain`（`dic_debug_run`）；结果写进编辑区底部「输出 / 问题」面板，**不再弹「运行结果」对话框**（对话框只留给非单文件模式的「文件管理」页）。
- 问题面板展示 `compileError` 与 `warnings`，有错误时自动切到「问题」；切换文件会清掉上一个文件的诊断（`keepProblemsFor`）。
- 监视表达式存 `nebula_ide_watch`，暂停/切帧后逐个走 `evaluate`。

`dic_debug_run` 的 `vars` 仍保留，作为**不进调试会话时**的运行后快照：复用 `debug_vars::scopes_from_maps` 构造同名作用域树，同样是局部 / 参数 / 全局。两种模式共用一套前端变量列表，只是数据源不同。

## 限制（面板桥）

- DAP 子进程只跑 stdio，不监听端口；会话隔离靠子进程，不能跨 WS 连接共享。
- `scopes` 递归展开最多 3 层、每层 100 项，与服务端 `DAP_VARS_MAX_*` 一致。
- 前端按 250ms 轮询事件，不是推送；网络断开时 `onBeforeUnmount` 会发 `stop` 清理会话。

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
