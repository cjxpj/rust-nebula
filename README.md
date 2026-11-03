# Nebula

Nebula 是一门中文、布局敏感、动态类型的嵌入式 DSL：`.n` 词库以**触发词**为执行入口，`.wn` 网页词库以内嵌执行块渲染 HTML。语言引擎是 `crates/nebula`，可单独打包为 `nebula.dll` / `libnebula.so` / `libnebula.dylib`，公开语言 API 见 `sdk` / `ffi` 模块；`crates/nebula-pkg` 是独立的库管理器（`np` CLI，列表 / 安装 / 删除 / 同步 / `nebula.lock` / 签名 / 可复现打包）；`crates/nebula-launcher` 是把引擎内置进来的**面板自动化应用**（宿主装配、自解压运行时、`pkg/` 与 `start.n`、单文件运行器与打包器，以及语言工具链 CLI `nebula-cli`）。

```bash
cargo build -p nebula --lib --release             # SDK：nebula.dll / libnebula.so
cargo run -p nebula-launcher --bin nebula-host     # 面板自动化应用（开发 / 服务器形态）
cargo build -p nebula-launcher --no-default-features --bin nebula-cli   # 语言工具链 CLI：fmt / lint / doc / test / lsp / dap / repl
cargo run -p nebula-pkg --bin np -- list -g        # 库管理：列出 / 安装 / 删除 / lock
cargo test -p nebula                              # 引擎测试（解释器）
cargo test -p nebula --features jit --test jit     # JIT 语义测试（浮点 / 幂 / 溢出回退）
cargo test -p nebula-pkg                          # 库管理器测试
powershell -ExecutionPolicy Bypass -File .vscode/pack-launcher.ps1 [-NoDic] [-Upx]   # 单文件便携版
```

架构约定：

- **启动词库只编排应用**：`start.n` 的 `[f]初始化` 用 `$系统变量 数据目录 NebulaData$` 等系统变量确定数据目录与各路径（必须早于库初始化，不切换 cwd），随后创建并启动服务器，把服务器对象写入 `$系统变量 服务器 %服务器%$`；`[f]main` 广播 `服务器启动` 并打印信息。头部 `$引入` 决定随应用启动的库。
- **默认文件由启动器加载**：`start.n` 执行完毕、数据目录系统变量生效后，启动器按**文件**从 `pkg/初始化/资源/默认` 补齐 `private/`、`public/`、字体与 `start.n`；已存在的文件保留用户改动，已有文件夹缺文件也会补齐。宿主 / 引擎不提前释放默认文件。
- **库管理独立**：`crates/nebula-pkg` 只操作库根（清单、安装、删除、同步、`nebula.lock`），不执行词库；`np` 可单独使用。启动器不扫描 `启动` 标记，随应用启动的库完全由 `start.n` 头部 `$引入` 决定。
- **模块身份与锁**：库直接平铺在 `pkg/<库名>/`，文件夹名就是库名；库必须是含 `main.n` 的目录，单文件 `.n`、`pkg/<库名>.n` 与目录通配 `/*` 都不能 `$引入`（散落 `.n` 只允许放在应用数据目录的 `lib/` 下自动并入）。同名冲突时改文件夹名，引入时用 `变量:$引入 库名$` 重新绑定。也可用 `nebula.ini` 的 `地址` 按 `$引入 github.com/<owner>/<repo>/<库>$` 引入；模块路径与短名别名只读 `nebula.lock`（v1），版本只写在 `np install`，`$引入` 不联网。本地改动 `pkg/` 库内容后执行 `np lock -g --force` 重算锁哈希（只补缺失用 `np lock -g`）。
- **广播函数**：库用 `[广播函数]服务器启动` 声明（不需要服务器参数）；`$@服务器启动 数据$` 会异步并发调用全部同名广播函数，不返回结果；无参广播函数也可直接 `$@名称$` 触发。数据通过 `%数据%` / `%广播数据%` / `%参数1%` / 命名参数读取；需要服务器时读系统变量 `服务器`。
- **`_` 丢弃赋值**：没有公开映射函数的库直接写 `_:$引入 库名$`；`_` 赋值会执行右侧（导入 / 调用照常发生），但不保存变量。需要调用公开函数的库才写 `库变量:$引入 库名$`。
- **路由注入服务器**：启动词库把服务器对象存入系统变量 `服务器`（`$系统变量 服务器 %服务器%$`）；库在 `[广播函数]服务器启动` 读取 `服务器:$系统变量 服务器$`，再用 `$服务器.注册路由 <方法> <路径> <词库> [触发词]$` 注入路由。
- **启动分离**：引擎只做运行环境准备；`start.n` 负责工作目录、服务器与服务器对象注入，随应用启动的库由 `start.n` 头部 `$引入`，默认文件由启动器在 `start.n` 执行完毕后补齐。`start.n` 由启动器在宿主 `create` / `run` 之后调用 `run_start` 显式执行，宿主不查找、不复制启动词库。
- **引擎与应用分离**：`crates/nebula` 只做语言引擎 / C ABI（解析、编译、VM、内置函数、注入类、库运行环境、公开 SDK 方法）；宿主装配、默认文件、启动库载入、面板自动化、单文件运行器与打包器都在 `crates/nebula-launcher`，业务功能用 `pkg/*.n` 实现。
- **启动器自包含、pkg 不内嵌**：`nebula-launcher` 内置 `nebula` 引擎，单文件包只解压 `start.n`、`nebula-dic`、`np`，再把 `<运行时目录>/start.n` 显式交给宿主执行（`--start <文件>` 可覆盖）；`pkg/` 不打进单文件，发布时放在启动器同目录，启动时同步到本地运行时目录（`<运行时目录>/pkg`），已存在的库按内容更新。不再加载任何宿主动态库；动态库形态只有 `nebula.dll`。

> 当前阶段：原 opui 全量面板、cloudtool、dic-build 原生实现已删除。面板改为 `pkg/管理面板` 纯词库实现：前端产物构建到 `pkg/管理面板/资源/前端`（`npm run build:panel`）后由库内路由直出（`/nebula`、`/assets/*`），没有产物时回退内置占位页；文档也放在面板库里（`pkg/管理面板/文档`），由 `文档.n` 提供列表 / 读取 / 搜索；单文件运行器打包词库已移除；更完整的 UI / 云功能按 `pkg/` 库的约定逐步补回。

## 文档分类入口

全部速查写法见 [速查表](pkg/管理面板/文档/0-词库语法/12-速查表.md)，逐文件索引见 [文档索引](pkg/管理面板/文档/README.md)。

| 分类 | 覆盖内容 | 入口 |
| --- | --- | --- |
| 语言语法 | 文件结构、词条、变量、指针、调用、流程控制、类、网页词库、并发、测试词条 | [00-Nebula2](pkg/管理面板/文档/0-词库语法/00-Nebula2.md) · [速查表](pkg/管理面板/文档/0-词库语法/12-速查表.md) |
| 内置函数 | 字符串、计算、文件、时间、网络、数据库、图表等 30 类 | [01-字符串操作](pkg/管理面板/文档/1-内置函数/01-字符串操作.md) · [分类索引](pkg/管理面板/文档/README.md#内置函数) |
| 机器人功能 | QQ 官方 / NapCat / Secluded / 飞书 / 云湖 | [00-总览](pkg/管理面板/文档/2-机器人功能/00-总览.md) |
| 扩展开发 | 动态库与独立进程扩展 | [动态库](pkg/管理面板/文档/4-扩展开发-动态库.md) · [独立进程](pkg/管理面板/文档/5-扩展开发-独立进程.md) |
| 词库开发 | 开发流程、机器人 / API / 网页词库、库引入 | [00-开发流程](pkg/管理面板/文档/6-词库开发/00-开发流程.md) |
| 工具链 | 格式化、Lint、LSP、DAP、REPL、测试、签名、打包、基准 | [01-格式化](pkg/管理面板/文档/7-工具链/01-格式化.md) · [分类索引](pkg/管理面板/文档/README.md#工具链) |
| 安全与运维 | 审计、反向代理、停机、能力策略、内存配额、多租户、热加载 | [01-审计日志](pkg/管理面板/文档/8-安全与运维/01-审计日志.md) |
| 配置 | 设置文件与常量 | [01-设置文件](pkg/管理面板/文档/9-配置/01-设置文件.md) |
| AI 技能 | 词库工具能力与语法结构 | [1-词库工具能力](pkg/管理面板/文档/skills/1-词库工具能力.md) |

其他权威参考：

- 形式语法：[nebula.ebnf](crates/nebula/docs/nebula.ebnf)
- 语义说明：[semantics.md](crates/nebula/docs/semantics.md)
- C ABI：[ffi.md](crates/nebula/docs/ffi.md)
- 项目规则：[project_rules.md](.trae/rules/project_rules.md)
