# Nebula

Nebula 是一门中文、布局敏感、动态类型的嵌入式 DSL：`.n` 词库以**触发词**为执行入口，`.wn` 网页词库以内嵌执行块渲染 HTML。语言引擎是 `crates/nebula`，可单独打包为 `nebula.dll` / `libnebula.so` / `libnebula.dylib`，公开语言 API 见 `sdk` / `ffi` 模块；`crates/nebula-pkg` 是独立的库管理器（`np` CLI，列表 / 安装 / 删除 / 同步 / 签名 / 可复现打包）；`crates/nebula-launcher` 是把引擎内置进来的**面板自动化应用**（宿主装配、`pkg/` 与 `start.n`、单文件运行器与打包器，以及语言工具链 CLI `nebula-cli`）。

```bash
cargo build -p nebula --lib --release             # SDK：nebula.dll / libnebula.so
cargo run -p nebula-launcher --bin nebula-host     # 面板自动化应用（开发 / 服务器形态）
cargo build -p nebula-launcher --no-default-features --bin nebula-cli   # 语言工具链 CLI：fmt / lint / doc / test / lsp / dap / repl
cargo run -p nebula-pkg --bin np -- list -g        # 库管理：列出 / 安装 / 删除 / 同步
cargo test -p nebula                              # 引擎测试（解释器）
cargo test -p nebula --features jit --test jit     # JIT 语义测试（浮点 / 幂 / 溢出回退）
cargo test -p nebula-pkg                          # 库管理器测试
# VSCode 任务：打包win → dist/nebula.exe，打包linux → dist/linux/nebula
```

架构约定：

- **启动词库只编排应用**：启动文件夹（`start/main.n`）的 `[f]初始化` 用 `$系统变量` 确定 `私有目录` / `读写储存目录` / `日志目录` 等路径（数据目录固定为启动器工作目录，必须早于库初始化，不切换 cwd），随后创建并启动服务器；`[f]main` 用 `$@服务器启动 %服务器%$` 把服务器对象作为广播参数传给各库，并打印信息。头部 `$引入` 决定随应用启动的库。
- **默认文件由启动器一次性生成**：启动词库执行完毕、数据目录（启动器工作目录）确定后，启动器检查数据目录：核心 `private/` 不存在（首次初始化）时从 `pkg/初始化/资源/默认` 一次性生成 `private/`、`public/` 等全部默认文件；已初始化则只校验，缺任何文件直接报错退出，不补写、不覆盖。模板不含启动入口；启动词库单独放在启动器同目录的 `start/`（`--start` 可覆盖），缺失时由启动器用内置模板生成，已存在不覆盖。宿主 / 引擎不提前释放默认文件。
- **库管理独立**：`crates/nebula-pkg` 只操作库根（清单、安装、删除、同步），不执行词库；`np` 可单独使用。启动器不扫描 `启动` 标记，随应用启动的库完全由启动词库头部 `$引入` 决定。
- **库身份**：库直接平铺在 `pkg/<库名>/`，文件夹名就是库名；库必须是含 `main.n` 的目录，单文件 `.n`、`pkg/<库名>.n` 与目录通配 `/*` 都不能 `$引入`（散落 `.n` 只允许放在应用数据目录的 `lib/` 下自动并入）。同名冲突时改文件夹名，引入时用 `变量:$引入 库名$` 重新绑定。
- **广播函数**：库用 `[广播函数]服务器启动` 声明；`$@服务器启动 数据$` 会异步并发调用全部同名广播函数，不返回结果；无参广播函数也可直接 `$@名称$` 触发。数据通过 `%数据%` / `%广播数据%` / `%参数1%` / 命名参数读取；服务器对象也作为广播参数传入，库声明 `[广播函数]服务器启动 服务器` 后直接用 `%服务器%`。
- **`_` 丢弃赋值**：没有公开映射函数的库直接写 `_:$引入 库名$`；`_` 赋值会执行右侧（导入 / 调用照常发生），但不保存变量。需要调用公开函数的库才写 `库变量:$引入 库名$`。
- **路由注入服务器**：启动词库在 `[f]main` 广播 `$@服务器启动 %服务器%$`，把服务器对象作为参数传给各库；库声明 `[广播函数]服务器启动 服务器`，直接用 `%服务器%` 调 `$服务器.注册路由 <方法> <路径> <词库> [触发词]$` 注入路由。
- **启动分离**：引擎只做运行环境准备；启动词库负责工作目录、服务器与服务器对象注入，随应用启动的库由启动词库头部 `$引入`，默认文件由启动器在启动词库执行完毕后校验 / 首次生成。启动词库由启动器在宿主 `create` / `run` 之后调用 `run_start_dir` 执行 `<启动器目录>/start/`，宿主不查找、不复制启动词库。
- **引擎与应用分离**：`crates/nebula` 只做语言引擎 / C ABI（解析、编译、VM、内置函数、注入类、库运行环境、公开 SDK 方法）；宿主装配、默认文件、启动库载入、面板自动化、单文件运行器与打包器都在 `crates/nebula-launcher`，业务功能用 `pkg/*.n` 实现。
- **单文件分发**：打包器把 `pkg/` 与 `start/` 压缩内嵌到启动器 exe 尾部（Windows `nebula.exe`、Linux `nebula`）；首次运行释放到启动器同目录，之后只要 `pkg/`、`start/` 存在就直接使用、不再解包。`nebula.exe np ...` 等价于独立 `np`。数据目录默认也是启动器同目录（`--data` 可覆盖）。不再加载任何宿主动态库；动态库形态只有 `nebula.dll`。

> 当前阶段：原 opui 全量面板、cloudtool、dic-build 原生实现已删除。面板改为 `pkg/管理面板` 纯词库实现：前端产物构建到 `pkg/管理面板/public`（`npm run build:panel`），库启动时发布到数据目录网站根 `public/nebula/`，由启动词库的通用静态路由直出（`/nebula` 页面与 `/nebula/assets/*` 静态资源，不注册面板路由），关闭面板时拦截 `/nebula` 下的访问；文档也放在面板库里（`pkg/管理面板/文档`），由面板 WebSocket（`WS/main.n` 的 `doc_list` / `doc_get` / `doc_search`）提供列表 / 读取 / 搜索；单文件运行器打包词库已移除；更完整的 UI / 云功能按 `pkg/` 库的约定逐步补回。

## 文档分类入口

全部速查写法见 [速查表](crates/nebula-launcher/assets/pkg/管理面板/文档/词库语法/速查表.md)，逐文件索引见 [文档索引](crates/nebula-launcher/assets/pkg/管理面板/文档/README.md)。

| 分类 | 覆盖内容 | 入口 |
| --- | --- | --- |
| 语言语法 | 文件结构、词条、变量、指针、调用、流程控制、类、网页词库、异步与任务、测试词条 | [文件结构](crates/nebula-launcher/assets/pkg/管理面板/文档/词库语法/文件结构.md) · [速查表](crates/nebula-launcher/assets/pkg/管理面板/文档/词库语法/速查表.md) |
| 内置函数 | 字符串、计算、文件、时间、网络、数据库、图表等 30 类 | [字符串操作](crates/nebula-launcher/assets/pkg/管理面板/文档/内置函数/字符串操作.md) · [分类索引](crates/nebula-launcher/assets/pkg/管理面板/文档/README.md#内置函数) |
| 内置扩展库 | 管理面板、AI协作、openai、P2P、Ngrok / BeerFrp 隧道、机器人等 `pkg/` 库 | [总览](crates/nebula-launcher/assets/pkg/管理面板/文档/内置扩展库/README.md) · [QQ官方机器人](crates/nebula-launcher/assets/pkg/管理面板/文档/内置扩展库/QQ官方机器人.md) |
| 扩展开发 | 动态库与独立进程扩展 | [动态库](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发-动态库.md) · [独立进程](crates/nebula-launcher/assets/pkg/管理面板/文档/扩展开发-独立进程.md) |
| 词库开发 | 开发流程、机器人 / API / 网页词库、库引入 | [开发流程](crates/nebula-launcher/assets/pkg/管理面板/文档/词库开发/开发流程.md) |
| 工具链 | 格式化、Lint、LSP、DAP、REPL、测试、签名、打包、基准 | [格式化](crates/nebula-launcher/assets/pkg/管理面板/文档/工具链/格式化.md) · [分类索引](crates/nebula-launcher/assets/pkg/管理面板/文档/README.md#工具链) |
| 安全与运维 | 反向代理、停机、能力策略、内存配额、多租户、热加载 | [反向代理](crates/nebula-launcher/assets/pkg/管理面板/文档/安全与运维/反向代理.md) |
| 配置 | 设置文件与常量 | [设置文件](crates/nebula-launcher/assets/pkg/管理面板/文档/配置/设置文件.md) |
| AI 技能 | 词库工具能力与语法结构 | [词库工具能力](crates/nebula-launcher/assets/pkg/管理面板/文档/skills/词库工具能力.md) |

其他权威参考：

- 形式语法：[nebula.ebnf](crates/nebula/docs/nebula.ebnf)
- 语义说明：[semantics.md](crates/nebula/docs/semantics.md)
- C ABI：[ffi.md](crates/nebula/docs/ffi.md)
- 项目规则：[project_rules.md](.trae/rules/project_rules.md)
- 基岩版（MC）插件开发：[bedrock/bridge/README.md](../mc-nebula/bedrock/bridge/README.md)（已拆分到独立项目 `../mc-nebula`）
