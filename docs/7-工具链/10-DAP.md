# DAP 调试适配器（nebula-cli dap --stdio）

`nebula-cli dap --stdio` 是一个最小可用的调试适配器（Debug Adapter Protocol）：它从标准输入读 DAP 帧、向标准输出写 DAP 帧，把编辑器的断点、继续、单步请求翻译成词库解释器内置的调试原语。词库在独立线程里执行，暂停期间协议线程仍然可以正常收发帧。

## 用法

~~~bash
# 由编辑器/调试客户端拉起，一般不需要手敲
nebula-cli dap --stdio

# 其他参数一律报错：MVP 只支持标准输入输出
nebula-cli dap
# nebula: 用法：nebula-cli dap --stdio
~~~

适配器不监听端口、不做鉴权，也不读取环境变量里的配置：所有信息都来自客户端的 `launch` 请求。

## 已支持的请求

| 请求 | 行为 |
| --- | --- |
| `initialize` | 返回能力集（`supportsConfigurationDoneRequest` 等），随后发 `initialized` 事件 |
| `launch` | 解析 `program`、`trigger`、`stopOnEntry`、`noDebug`、`cwd`，登记断点并准备执行 |
| `setBreakpoints` | 用 `source.path` + `breakpoints[].line` 设断点，读取每条的 `condition`、`hitCondition`、`logMessage`；兼容只给 `lines[]` 的旧请求；逐条返回 `verified` 与 `message` |
| `setFunctionBreakpoints` | 按函数名设断点：在主词库与导入模块里解析到该函数的首个可执行行；同样支持 `condition`、`hitCondition`、`logMessage`；找不到函数或函数名空时返回 `verified: false` 与中文原因 |
| `configurationDone` | 真正启动执行线程（响应先发，事件后到） |
| `threads` | 固定返回一个线程（id 1，名为「主线程」） |
| `stackTrace` | 用暂停瞬间的栈现场返回 `name`/`source`/`line`/`column` |
| `scopes` | 在暂停现场列出「局部」「参数」（有参数时）「全局」作用域，返回 `variablesReference` |
| `variables` | 按 `variablesReference` 返回值快照，支持 `start`/`count` 分页；列表、映射、类实例可继续展开 |
| `evaluate` | 在暂停线程上执行只读表达式：变量名、`%变量%`、`[...]` 算术、条件判断；禁止 `$函数…$` 与赋值 |
| `continue` | 恢复执行，返回 `allThreadsContinued: true` |
| `next` / `stepIn` / `stepOut` | 单步（未暂停时返回 -32603 中文错误） |
| `pause` | 请求在下一条可执行行停下 |
| `disconnect` | 结束会话，适配器退出 |
| `terminate` | 结束调试会话并退出（清理行为与 `disconnect` 相同，供发送 terminate 请求的客户端使用） |
| `setExceptionBreakpoints` | 保存异常过滤器：`all`（全部）、`uncaught`（未捕获）、`type:<类型>`（按异常类型）；命中后在抛出点暂停并上报异常文本 |

未列出的请求（例如 `setVariable`）返回 `-32601` 与中文消息「不支持的请求：xxx」。

## 事件

- `initialized`：`initialize` 的响应之后立即发送。
- `stopped`：`reason` 为 `breakpoint`、`condition`、`step`、`pause`、`entry`（`stopOnEntry` 的第一次暂停）或 `exception`，`threadId` 固定为 1。异常暂停的 `body` 带 `text` 与 `exception`（含异常类型、文本、是否被捕获）。
- `output`：日志断点的内容以 `category: "console"` 逐条发出，并带 `source`/`line`；普通程序输出仍以 `category: "stdout"` 在程序结束后一次性发出。
- `exited` / `terminated`：执行线程结束时依次发送，`exitCode` 为 0。

## launch 参数

| 参数 | 说明 |
| --- | --- |
| `program` | 必填，词库文件路径；相对路径按 `cwd`（缺省为适配器进程的工作目录）解析 |
| `trigger` | 触发词，默认 `main` |
| `stopOnEntry` | 为 true 时在第一条可执行行之前停下，不需要断点 |
| `noDebug` | 为 true 时只运行不调试（不启用断点与暂停） |
| `cwd` | 解析相对 `program` 的基准目录 |

## 编辑器配置示例

Neovim（nvim-dap）可以直接把适配器当作外部命令启动：

~~~lua
local dap = require("dap")
dap.adapters.nebula = function(callback)
  callback({ type = "executable", command = "nebula-cli", args = { "dap", "--stdio" } })
end
dap.configurations.nebula = {
  {
    type = "nebula",
    request = "launch",
    name = "调试当前词库",
    program = "${file}",
    trigger = "main",
    stopOnEntry = true,
  },
}
~~~

VS Code 系客户端需要调试扩展声明 `type` 后，配置与上面同形：

~~~json
{
  "version": "0.2.0",
  "configurations": [
    {
      "type": "nebula",
      "request": "launch",
      "name": "调试词库",
      "program": "${workspaceFolder}/词库.n",
      "trigger": "main",
      "stopOnEntry": true
    }
  ]
}
~~~

也可以直接按 Content-Length 帧手写请求做冒烟验证：

~~~text
Content-Length: 64

{"seq":1,"id":1,"type":"request","command":"initialize","arguments":{}}
~~~

## 断点校验

断点可以下在主词库、与主词库同目录的源文件，以及 `launch` 时解析出的导入模块源文件上。`setBreakpoints` 会用 `source_executable_lines` 编译对应源码，只有真正的可执行行才返回 `verified: true`；空行、注释、纯头部行返回 `verified: false` 并给出「第 N 行不是可执行行」之类的中文 `message`。导入模块的行也按它自己的源码校验。`launch` 之前设置的断点会先记下来，`launch` 后按运行时登记的模块路径重新落点。

每条断点还支持三个可选字段：

- `condition`：行命中时求值，只有结果为「真」才暂停。支持变量名、`%变量%`、`[算术]` 与条件表达式；不支持 `$函数…$` 调用和赋值。求值出错不会暂停，会在控制台给出「断点条件求值失败」提示。
- `hitCondition`：命中次数条件，支持 `N`（第 N 次）、`>=N`（第 N 次及以后）、`%N`（每 N 次一次，N 为正整数）；也接受 `==N`。格式错误时该条返回 `verified: false`。
- `logMessage`：日志点。行命中时把 `{表达式}` 替换成求值结果，通过 `output` 事件（`category: "console"`）发出后继续执行，不暂停。日志点同样累计命中次数，并受 `condition`/`hitCondition` 约束。

同一个 `setBreakpoints` 请求会逐条返回 `verified`；旧客户端只传 `lines[]` 时，等价于给每行设一个普通断点。

### 函数断点

`setFunctionBreakpoints` 的每条请求是 `{ "name": "函数名", "condition": …, "hitCondition": …, "logMessage": … }`：

- 只在主词库与 `launch` 时解析出的导入模块源文件里查找；同名函数主词库优先。
- 命中位置是该函数头之后、下一个词条头之前的第一个可执行行（空函数体或纯头部函数返回 `verified: false`）。
- 每请求替换上一次的函数断点；函数断点与行断点会合并落到同一个文件，同一行只保留一条（显式行断点优先），因此两者可以共存。
- `launch` 之前设置会因为拿不到程序路径而返回 `verified: false`；`launch` 后会自动重新解析并生效。

## 异常断点

`setExceptionBreakpoints` 保存客户端发来的过滤器，后续每次解释器异常都按它判断：

- `all`：全部异常，包括被 `try` 捕获的。
- `uncaught`：只停未被捕获的异常。
- `type:<类型>`：只停指定异常类型（精确匹配，例如 `type:运行时`、`type:递归`）。

没有过滤器时不因异常暂停。命中后发 `stopped`（`reason: "exception"`），`body.text` 是异常文本，`body.exception` 里另有类型、文本和是否被捕获。

## 变量视图

暂停后先发 `scopes`，会得到三个作用域（没有参数时省略「参数」）：

- **局部**：当前调用帧直接持有的变量。
- **参数**：`参数1`、`参数2`… 形式的形参。
- **全局**：词库顶层变量；会沿模块作用域链合并，顶层 `a:值` 也能看到。

`variables` 里的 `value` 已是展示文本：列表显示「列表（N 项）」，映射显示「映射（N 项）」，类实例显示「类 名字」；可展开的节点带新的 `variablesReference`。敏感字段名（密码、令牌、secret、token 等）只显示 `<已脱敏>（敏感字段不显示具体值）`，类外部也看不到私有成员。每层最多 `DAP_VARS_MAX_PER_LEVEL` 条、最多 `DAP_VARS_MAX_DEPTH` 层，超出会带中文提示，可用 `start`/`count` 分页。

`evaluate` 只在暂停线程执行，支持裸变量名、`%变量%`、`[算术]` 和条件判断，例如 `x`、`[ %x% + 1 ]`、`%账号.名字%`；表达式里的 `$…$` 调用与赋值会被拒绝并返回 `1003`。求值受长度上限、燃料和 200ms 墙钟限制，超限会中止，不会影响被调试进程。

## 限制

- **变量视图是快照**：只在暂停时抓取，继续运行后旧的 `variablesReference` 失效，需要重新请求 `scopes`。
- **条件表达式是受限的**：只读，不支持 `$函数…$`、赋值、文件/网络/进程能力；条件与日志表达式都受长度、燃料与 200ms 限制。
- **断点能力仍有限**：支持行断点、函数断点、条件断点、命中次数断点、日志断点与异常断点；不支持数据断点和按模块过滤断点。
- **只支持 stdio**：`nebula-cli dap --stdio`，不监听 TCP 端口，也没有鉴权。
- **调试期间关闭 JIT**：`launch` 时全局关闭 JIT 保证断点逐行生效，会话结束后恢复原状态。
- **单线程**：只暴露一个线程，`stackTrace` 的帧都指向同一个暂停行（解释器只记录停在哪一行）。
- 普通程序输出仍在结束后才一次性发出；只有日志断点会实时通过 `output` 事件送出。

## 测试

~~~bash
cargo test -p nebula --test dap_breakpoints -- --test-threads=1
cargo test -p nebula --test dap_stdio
~~~

测试会 spawn 真正的 `nebula-cli`。`dap_breakpoints` 覆盖条件真/假、命中次数、日志点、异常断点（全部与未捕获）、导入模块断点、函数断点（解析到首个可执行行、未知函数名/空名、与行断点共存），以及旧 `lines[]` 请求的回归；`dap_stdio` 覆盖断点命中与行号、`stopOnEntry`、`scopes`/`variables`/分页、敏感字段脱敏、`evaluate` 的只读限制，以及未支持请求的错误码。
