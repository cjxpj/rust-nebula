# Nebula（星云）

Nebula 是一门用中文书写、以缩进划分作用域的嵌入式脚本语言。`.n` 词库以**触发词**为执行入口，
`.wn` 网页词库在 HTML 里内嵌执行块。引擎用 Rust 编写，可编译为动态库嵌入任意程序，
也能把整套应用压成一个可执行文件。

```n
问候
你好，星云
```

这就是一个完整的词条：`问候` 是触发词，下一行是它被唤起时的回复。

## 特性

- **中文即语法** —— `如果` / `否则` / `循环` / `遍历` / `结束`，不用记英文关键字。
- **缩进即作用域** —— 没有花括号，靠缩进与收尾词确定层级。
- **词库即应用** —— 一个文件夹就是一个库，`pkg/<库名>/main.n` 直接承载业务。
- **触发词驱动** —— 词条以触发词为入口，消息、HTTP 路由与终端共用同一套调用方式。
- **JSON 原生** —— `%用户.地址.城市%` 直接读写嵌套值，不必先解析。
- **三种嵌入方式** —— C ABI（`nebula.dll` / `libnebula.so` / `libnebula.dylib`）、WebAssembly、Android JNI。
- **单文件分发** —— `pkg/`、`start/` 与原生库压缩内嵌进一个可执行文件。
- **运行时开箱即用** —— HTTP 服务器、WebSocket、SQLite、文件、加密、图片、表格与机器人总线均为内置能力。
- **完整工具链** —— 格式化、静态诊断、文档生成、测试框架、LSP、DAP 调试与 REPL。

## 快速开始

### 运行完整应用

```bash
git clone https://github.com/cjxpj/rust-nebula.git
cd rust-nebula
cargo run -p nebula-launcher
```

首次启动会在当前目录释放内置的 `pkg/` 与 `start/`，随后打印 WebUI 地址
（默认 `http://127.0.0.1:8080/nebula`）与初始登录密码。

### 试用语言

```bash
cargo run -p nebula-launcher --bin nebula-launcher -- repl
```

### 第一个词库

在运行目录下新建 `pkg/我的库/main.n`：

```n
[函数]问候 名字=世界
你好，%名字%

签到
今日已签到
```

`[函数]` 定义的函数可被其它词库调用（先 `$引入 我的库$`，再 `$问候 小明$`）；
无参词条命中触发词「签到」时执行，触发词由与词库连接的消息源或路由唤起。

## 语言速览

**变量：赋值不写 `%`，读取才写**

```n
名字:内测
数量:3
数量+:1
%名字% 第 %数量% 次
```

**判断与循环：缩进定层级**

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

**类：成员用 `.名字:` 写，用 `%自己.名字%` 读**

```n
[成员:玩家]生命
100

[函数:玩家]受伤 数值
.生命:[%自己.生命%-%数值%]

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

## 从源码构建

```bash
cargo build -p nebula --lib --release            # SDK：nebula.dll / libnebula.so
cargo build -p nebula-launcher --release         # 启动器（同时承载全部工具链子命令）
cargo run   -p nebula-launcher --bin nebula-launcher -- repl            # 交互式执行
cargo run   -p nebula-launcher --bin np -- list -g                      # 库管理
cargo test  -p nebula                            # 引擎测试
cargo test  -p nebula-launcher                   # 启动器 / 库管理器测试
```

要求 Rust 1.75+。启用 `--features jit`（Cranelift）需 1.96+，纯解释执行与 wasm 构建不受此限。
VSCode 任务「打包win / 打包linux」产出 `dist/nebula.exe`、`dist/linux/nebula`。

> `nebula-cli` 这个独立二进制已并入启动器：`nebula.exe lsp` / `lint` / `fmt` / `dap` / `repl` …
> 与原来的 `nebula-cli <子命令>` 完全等价。发布物因此只需 `nebula.exe` 一个文件。

## 项目结构

| 路径 | 内容 |
| --- | --- |
| `crates/nebula` | 语言引擎与 C ABI：词法、AST、字节码、VM、内置函数、库运行环境、`sdk` / `ffi` |
| `crates/nebula-launcher` | 宿主装配、便携启动器、库管理器 `np`、单文件打包器、工具链子命令（`src/cli/`） |
| `crates/nebula-launcher/assets/pkg` | 内置词库：管理面板、AI 协作、各平台机器人、Ngrok / BeerFrp 隧道等 |
| `crates/nebula-launcher/assets/start` | 启动词库模板（`start/main.n` 与路由、终端词库） |
| `crates/nebula/assets/lib` | 随引擎释放的标准库 `.n`（ZIP、图表、绘图、字符串、词库执行）与内置字体 |
| `frontend` | 管理面板前端（Vue + Vite + Monaco） |
| `vscode-nebula` | VSCode 扩展：语法高亮、诊断、补全、格式化、断点调试（面板「VSCode插件」页可检测并下载） |
| `wasm` | WebAssembly 封装，只导出「执行词库」接口 |
| `android` | Android 宿主工程（JNI 调用引擎，面板与保活已实现，未真机联调） |
| `fuzz` | cargo-fuzz 目标（独立 workspace） |

## 工具链

以下子命令由 `nebula.exe` 透传（开发态同名二进制叫 `nebula-launcher`，Linux 上无 `.exe` 后缀）。

| 命令 | 作用 |
| --- | --- |
| `nebula.exe fmt` | 格式化词库（`--check` 只检查） |
| `nebula.exe lint` | 静态诊断，输出诊断码与位置 |
| `nebula.exe doc` | 生成 / 校验库文档（`--index` 输出索引） |
| `nebula.exe test` | 运行 `[测试]` 词条，支持过滤、超时、重试、覆盖率 |
| `nebula.exe lsp` | 语言服务器（补全、悬停、跳转、重命名、诊断） |
| `nebula.exe dap` | 调试适配器（断点、单步、变量查看） |
| `nebula.exe repl` | 交互式执行 |
| `nebula.exe run` | 执行单个词库文件的触发词（供原生扩展按 `plugin.json` 拉起） |
| `nebula.exe ext-sign` / `ext-verify` | 原生扩展签名与校验 |
| `nebula.exe types` | 解析并检查类型表达式 |
| `np` | 库管理：列出、安装、删除、同步、锁文件 |

## 文档

| 分类 | 覆盖内容 | 入口 |
| --- | --- | --- |
| 入门 | 触发词、变量、判断、循环、函数、类、JSON 与引入库示例 | [语言示例](crates/nebula-launcher/assets/pkg/管理面板/文档/入门/语言示例.md) |
| 语言语法 | 文件结构、词条、变量、指针、调用、流程控制、类、网页词库、异步与任务、测试词条 | [文件结构](crates/nebula-launcher/assets/pkg/管理面板/文档/词库语法/文件结构.md) |
| 内置函数 | 字符串、计算、文件、时间、网络、数据库、图表等近 30 类 | [字符串操作](crates/nebula-launcher/assets/pkg/管理面板/文档/内置函数/字符串操作.md) |
| 内置扩展库 | 管理面板、AI 协作、openai、P2P、Ngrok / BeerFrp 隧道、机器人等 `pkg/` 库 | [管理面板](crates/nebula-launcher/assets/pkg/管理面板/文档.md) · [QQ官方机器人](crates/nebula-launcher/assets/pkg/QQ官方机器人/文档.md) |
| 扩展开发 | 动态库、独立进程扩展与 SDK 动态库 | [动态库](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发/动态库.md) · [独立进程](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发/独立进程.md) · [SDK动态库](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发/SDK动态库.md) |
| 词库开发 | 语法总览、开发流程、机器人 / API / 网页词库、库引入 | [开发流程](crates/nebula-launcher/assets/pkg/管理面板/文档/词库语法/开发流程.md) |
| AI 技能 | 词库工具能力与语法结构 | [词库工具能力](crates/nebula-launcher/assets/pkg/AI协作/技能/内置/词库工具能力.md) |

形式定义与底层约定：

- 形式语法：[nebula.ebnf](crates/nebula/docs/nebula.ebnf)
- 语义说明：[semantics.md](crates/nebula/docs/semantics.md)
- C ABI：[ffi.md](crates/nebula/docs/ffi.md)
- 基岩版（MC）插件：[mc-nebula](../mc-nebula/bedrock/bridge/README.md)（已拆分到独立项目）

## 设计约定

Nebula 把「语言」和「用语言写的应用」彻底分开，几条硬性约定决定了代码怎么组织：

- **引擎与宿主分离**：`crates/nebula` 只做语言引擎与 C ABI，不含任何业务；宿主装配、默认文件、
  面板与打包器都在 `crates/nebula-launcher`，业务功能一律用 `pkg/*.n` 实现。
- **启动词库只编排**：`start/main.n` 的 `[f]初始化` 确定数据目录并启动服务器，`[f]main` 广播
  `广播 $服务器启动 %服务器%$` 把服务器对象交给各库；随应用启动的库由头部 `$引入` 决定。
- **库身份即文件夹名**：库必须含 `main.n`，平铺在 `pkg/<库名>/`；单文件 `.n` 与目录通配不能引入。
- **默认文件一次性生成**：首次运行由启动器生成 `private/`、`public/`，之后只校验不补写，
  缺文件直接报错退出。
- **单文件分发**：`pkg/`、`start/` 与可选的 `native/nebula.dll` 压缩内嵌到可执行文件尾部，
  首次运行释放，之后只要存在就直接使用。

完整规则（启动顺序、库约定、引擎能力边界、测试要求）见
[project_rules.md](.trae/rules/project_rules.md)。

## 贡献

- 提交前跑 `cargo check --workspace --all-targets` 与相关测试；改动 `pkg/` 词库后至少跑一次
  `nebula-cli lint`，并确认 `[f]初始化` 真正执行。
- 新增内置库要写 `nebula.ini` 的 `地址`，随后 `np lock -g --force` 重算锁哈希。
- 涉及 `program_dir` / `app_dir` 的测试需串行执行，避免并行用例互相覆盖临时目录。
- 提交信息说明「改了什么、为什么」，不接受纯格式化提交混在功能改动里。

## 许可证

本项目采用项目专属的 **The Nebula License 1.0**（`SPDX-License-Identifier: LicenseRef-Nebula-1.0`），
全文见 [LICENSE](LICENSE)（英文），署名与第三方依赖说明见 [NOTICE](NOTICE)。

条款骨架取自 [PSF License 2.0](https://docs.python.org/3/license.html)（Python 官方许可）
的结构，另加 [Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0) 的专利授权与
商标条款 —— 都是现成条款，没有自创限制。

可以直接做：

- 使用、运行、修改本软件，**包括商业用途**、生产环境与对外提供的服务；
- 分发源码或二进制，**包括修改版**，并可收取费用；
- 再授权（sublicense）给你的下游，只要对方同样遵守本协议；
- 用 Nebula 语言编写词库与程序 —— 那是你的作品，不受本协议约束，可自由商用与闭源。

必须遵守：

- 保留版权、专利、商标声明，以及 `LICENSE`、`NOTICE` 文件；
- 分发修改版时附一段简短的改动说明；
- 分发时附带协议副本，或指向协议正文的有效链接；
- **修改版不得以 "Nebula" 命名或以此宣传**（第 5(b) 条，参考
  [PHP License 3.01](https://www.php.net/license/3_01.txt) 的做法），也不得暗示作者背书。

本软件按「现状」提供，不含任何担保；作者不承担间接或后果性损失（第 6、7 条）。
实质性违约且 30 天内未纠正的，授权自动终止（第 8 条）。

> 关于「开源」：本协议允许修改、商用与再分发，但带名称限制条款，因此**不是 OSI 认证许可**，
> 属于「源码可见」（source-available）。这么设计是为了守住品牌 —— 代码可以改，名字不能抢。
> 名称限制在自由软件社区有争议（PHP License 3.01 正因此被认为与 GPL 不兼容）。
> 第三方依赖（`Cargo.lock` / `package-lock.json` 中的库）仍适用各自的 MIT / Apache-2.0 等许可。

如需以 "Nebula" 名义发布分支，或需要其他授权安排，请书面联系作者：`2960965389@qq.com`。
