# Nebula（星云）

Nebula 是一门以中文为主的通用编程语言，既可嵌入宿主，也可独立运行。`.n` 词库以**触发词**为执行入口，
`.wn` 网页词库在 HTML 里内嵌执行块。

```n
[函数]问候 名字=世界
你好，%名字%

签到
今日已签到
```

## 特性

- **中文即语法** —— `如果` / `否则` / `循环` / `遍历` / `结束`，不用记英文关键字。
- **收尾词定结构** —— 不用花括号包代码块，判断块写 `如果尾`、其余块写 `结束`；缩进只影响排版。
- **词库即应用** —— 一个文件夹就是一个库，`pkg/<库名>/main.n` 直接承载业务。
- **触发词驱动** —— 词条以触发词为入口，消息、HTTP 路由与终端共用同一套调用方式。
- **JSON 原生** —— `%用户.地址.城市%` 直接读写嵌套值，不必先解析。
- **三种嵌入方式** —— C ABI（`nebula.dll` / `libnebula.so` / `libnebula.dylib`）、WebAssembly、Android JNI。
- **单文件分发** —— `pkg/`、`start/` 与原生库压缩内嵌进一个可执行文件。
- **运行时开箱即用** —— HTTP 服务器、WebSocket、SQLite、文件、加密、图片、表格与机器人总线均为内置能力。
- **完整工具链** —— 格式化、静态诊断、文档生成、测试框架、LSP、DAP 调试与 REPL。

## 语言速览

```n
// 用 : 符号进行赋予值
名字:内测
数量:3
// +: 增加值
数量+:1
// %变量名% 来读取变量值
%名字% 第 %数量% 次
```

**判断与循环：收尾词闭合块，缩进只影响排版**

```n
如果:%数量%>3
    多了
否则如果:%数量%==3
    刚好
否则
    少了
如果尾

循环:i=3
    第 %i% 次
结束
```

**类：字段在构造里用 `玩家.名字:值` 写，用 `%玩家.名字%` 读**

```n
[函数:玩家]new
玩家.生命:100

[函数:玩家]受伤 数值
玩家.生命:[%玩家.生命%-%数值%]

[函数]main
p:new $玩家$
$p.受伤 30$
%p.生命%
```

**JSON：点路径直接读写嵌套值**

```n
用户:{"名":"小明","年龄":18}
%用户.名% 今年 %用户.年龄%
用户.年龄:[%用户.年龄%+1]
```

**引入库：只认含 `main.n` 的目录**

```n
$引入 我的库$
结果:$问候 世界$
%结果%
```

## 工具链

| 命令 | 作用 |
| --- | --- |
| `nebula.exe fmt` | 格式化词库（`--check` 只检查） |
| `nebula.exe fix` | 自动修正可确定等价的预编译警告（`--check` 只检查，`--json` 输出明细） |
| `nebula.exe lint` | 静态诊断，输出诊断码与位置；不给路径时从启动词库沿 `$引入` 索引整棵依赖树，`--n` / `--wn` 只查一种词库 |
| `nebula.exe doc` | 生成 / 校验库文档（`--index` 输出索引） |
| `nebula.exe test` | 运行 `[测试]` 词条，支持过滤、超时、重试、覆盖率 |
| `nebula.exe lsp` | 语言服务器（补全、悬停、跳转、重命名、诊断） |
| `nebula.exe dap` | 调试适配器（断点、单步、变量查看） |
| `nebula.exe repl` | 交互式执行 |
| `nebula.exe run` | 执行单个词库文件的触发词（供原生扩展按 `plugin.json` 拉起） |
| `nebula.exe compile <应用目录> --out <exe>` | 编译独立可执行文件：`--mode bytecode` 预编译字节码内嵌（体积小、启动快，不支持外部词库创建执行）；`--mode interpreter` 内嵌完整解释器与资源，保留全部生态 |
| `nebula.exe ext-sign` / `ext-verify` | 原生扩展签名与校验 |
| `nebula.exe types` | 解析并检查类型表达式 |
| `nebula.exe install` / `list` / `remove` / `sync` / `pack` | 库管理：列出、安装、删除、同步、打包 |

## 文档

| 分类 | 覆盖内容 | 入口 |
| --- | --- | --- |
| 插件开发 | 词库库（插件）的目录约定、入口、自带文档与发布 | [词库库开发](crates/nebula-launcher/assets/pkg/管理面板/文档/插件开发/词库库开发.md) |
| 扩展开发 | 动态库、独立进程扩展与 SDK 动态库 | [动态库](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发/动态库.md) · [独立进程](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发/独立进程.md) · [SDK动态库](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发/SDK动态库.md) |

- 形式语法：[nebula.ebnf](crates/nebula/docs/nebula.ebnf)
- 语义说明：[semantics.md](crates/nebula/docs/semantics.md)
- C ABI：[ffi.md](crates/nebula/docs/ffi.md)

## 贡献
