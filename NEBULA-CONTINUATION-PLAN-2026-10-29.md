# Nebula 续作计划（2026-10-29，m23609）

> 目标：把设计稿中仍标注“暂缓/待补”的能力拆成多个互不阻塞的子智能体任务，先完善代码，再统一构建、打包、全量测试，最后推送 `origin/main`。
> 基线：`50a18a6`；main 干净；`origin/main` 落后 117 个提交；全量基线 129 目标 / 1075 通过。

## 1. 执行规则

- 每个子智能体独立工作树：`.agent/<name>`，分支 `agent/<name>`，从启动时的 main 创建；只 stage 自己的文件，提交信息 `agent(<name>): ...`。
- 子智能体**不 merge、不 push、不改 main**；完成后在主工作树按顺序合并，合并者解决冲突并跑聚焦测试。
- 所有 cargo 命令串行；`CARGO_TARGET_DIR=target-check`；Windows 用 `-j 2`；以 `test result: ok` / `NEBULA_EXIT=0` 为准（PowerShell 可能成功仍 exit 1）。
- 配置只改 Rust `settings.rs`，每项一行中文注释；不新增 `NEBULA_*` 应用环境变量。
- 不整文件 rustfmt 噪声文件：`httpd.rs`、`nebula-cli.rs`、`db.rs`、`imports.rs`。
- 文档、README、设计稿状态与测试数量同步；新增诊断码先查 `diagnostic.rs` 注册表。

## 2. Wave 1（五个互相独立的切片）

### A. t4-bp：DAP 断点增强

文件：`crates/nebula/src/debug.rs`、`crates/nebula/src/dap.rs`、必要的 `interp.rs` 钩子、`tests/dap_breakpoints.rs`、`docs/7-工具链/10-DAP.md`。

- 断点模型加 `condition`、`hit_condition`、`log_message`；保留旧 `set_breakpoints(path, lines)` API 兼容。
- DAP `setBreakpoints` 读取 `condition`/`hitCondition`/`logMessage`，逐断点返回 `verified`；条件为假不暂停；日志点输出 DAP `output` 事件后继续；命中条件支持 `N`、`>=N`、`%N`。
- `setExceptionBreakpoints` 保存过滤器（全部/未捕获/按类型），解释器抛错路径上报；命中时 `StoppedReason::Exception` 并带异常信息。
- 导入模块断点：允许主词库同目录/导入模块的源文件，按该文件可执行行校验；不再只允许主程序。
- 能力位：`supportsConditionalBreakpoints`、`supportsHitConditionalBreakpoints` 置 true，`exceptionBreakpointFilters` 非空。
- 测试至少 6 个：条件真/假、命中次数、日志点、异常断点、导入模块断点、旧 API 回归。

### B. r4-pool：执行器 worker 池与变量传递

文件：`crates/nebula/src/worker.rs`、`worker_client.rs`、`builtins/http.rs`、`settings.rs`、`tests/executor_isolation.rs`、`docs/1-内置函数/22-词库执行器.md`。

- worker 支持常驻模式（同一隐藏参数下循环读写一行 JSON，请求/响应带 `id`）；单次模式保持兼容。
- 父进程实现有界池（默认 4，可在 `settings.rs` 配；空闲 60s 回收；子进程崩溃/超时后丢弃并重建；并发请求不串响应）。
- 独立模式支持传入标量变量（`设置变量` 的值），worker 注入后再执行；仍拒绝文件/网络代理（文档写明）。
- 池满策略明确：等待空闲或超时报「执行器繁忙」；关闭时回收全部子进程。
- 测试：池复用、并发、崩溃恢复、变量传入、超时、单次模式回归。

### C. r3-http：能力策略接入 HTTP / 模板 / 定时入口

文件：`crates/nebula/src/capability.rs`、`httpd.rs`、`template.rs`、`runtime_bus.rs`、`builtins/server.rs`、`tests/capability_http.rs`、`docs/8-安全与运维/04-能力策略.md`。

- 请求进入路由处理前建立能力作用域：路由注册时捕获当前策略/租户，执行时 `enter_child`，结束后 Drop；模板渲染、定时回调继承同一作用域。
- 定时任务注册时捕获策略，触发线程重新进入；异步/任务已有继承不能回退。
- NetOut/NetListen 资源模式支持 `host:port` 与 `scheme://host`（精确/通配），不匹配拒绝；旧纯 host 模式保持兼容。
- 测试：路由内越权读文件被拒、授权放行；定时回调越权被拒；端口/协议不匹配被拒；Legacy 模式不改变行为。

### D. lang-fix：L7 HTTP 函数值派发 bug + L10 返回类型补齐

文件：`crates/nebula/src/interp.rs`、`model.rs`、`types.rs`、`tests/function_values.rs`、`tests/type_check.rs`、相关文档。

- 修复 HTTP 路由中 `$引用 f$` 后 `$%f% 参数$` 被误当类派发并报「非Class」：值调用优先于类/对象派发；覆盖普通函数、模块别名、HTTP 路由三种上下文。
- 构造器（`[函数:类]` 且带 `=> 类型`）返回类型校验；原生 `fn_map` 与函数值回调的返回类型按调用点 owner 校验；错误诊断复用 NEB0051/52 体系。
- 测试：HTTP 路由函数值、构造器错误返回、回调错误返回、合法回归。

### E. r6-audit：包安装审计

文件：`crates/nebula-pkg/`、必要时新共享 crate 与 workspace `Cargo.toml`、`docs/7-工具链/`、测试。

- 安装/升级/卸载成功与失败写审计事件：时间、动作、包名/版本、源、内容哈希、签名者、结果、错误摘要。
- 审计为 JSONL 哈希链（prev/hash），支持轮转与脱敏；默认路径在 `crates/nebula-pkg/src/settings.rs` 配置，未配置时不写。
- 复用引擎审计格式；若为避免 pkg 依赖引擎而抽共享 crate，必须保持 `nebula::audit` 公开 API 兼容。
- 测试：成功/失败事件、链校验、轮转、脱敏、未配置不写。

## 3. Wave 2（Wave 1 合并后再启动）

### F. l12-class：静态成员、属性访问器、父类方法

- `[类]` 内静态值/静态函数，经 `类.名` 访问；属性 `读/写` 块，外部 `对象.名` 触发，内部 `字段` 防递归；`父.方法(...)` 显式调用；构造顺序父字段→父构造→子字段→子构造；私有诊断 NEB0074。
- 编译缓存版本递增；接口校验兼容；测试覆盖静态读写、getter/setter、父调用、构造顺序、私有拒绝。

### G. l13-pool：线程池与结构化并发

- `#:`/任务改用有界线程池（默认 min(8,CPU)，队列上限可配）；`并发:` 块结束自动等待，快速失败/全部收集；`遍历 并发` 保序；拒绝抛「并发上限」；取消清理栈 LIFO。
- 保留任务句柄/通道语义；测试池复用、并发块、失败策略、取消清理、顺序。
- 实现状态（2026-10-29，已合并 `f1f4540`，分支提交 `f44c99e`，修复 `b8747d9`）：已完成池化 `#:`/任务（`pool.rs`，默认 min(8,CPU)、队列 256、拒绝「并发上限」、受限逃生线程）、`并发:` 块（快速失败/全部收集、作用域深拷贝、源顺序输出、错误汇总、块结束自动等待）、`遍历 并发` 保序与滚动窗口、`cancel.rs` LIFO 清理栈、`shutdown` 的 `task-pool` 钩子；`DIC_CACHE_VERSION` 21。测试 `tests/concurrency_pool.rs` 10 个（含单元内任务自动等待），回归 task_handle/channel/engine_residual/tenant 等；合并后发现任务句柄未登记到 nursery，已在 `b8747d9` 修复。

### H. r7-tenant：租户认证、独立配额与密钥

- 租户认证令牌（常量时间比较、失败限速）；每租户 fuel/wall/output/memory 配额与密钥文件隔离；HTTP 路由第 5 参绑定租户后强制认证；全局变量/日志/审计按租户分区。
- 默认关闭，启用需显式配置；测试越权、配额、密钥隔离、认证失败限速。
- 状态（2026-10-29，已合并 `adebcca`，分支提交 `5ad4430`）：认证令牌/Bearer+Cookie/429 限速、每租户 `tenant.ini` 配额、`$租户密钥$` 与 `secret://file` 路径隔离、系统变量/日志/审计分区均已实现；tenant 集成 10 + 单测 5 通过。暂缓成员管理、进程隔离、隔离 worker 传租户、扩展缓存分区与 ACL。

### I. r5-ext：进程外扩展宿主（探索性，允许分阶段）

- 扩展 DLL 在独立宿主进程加载，主进程仅经 JSON 帧调用；签名 v2/密封/吊销列表在宿主侧复核；崩溃隔离与超时；不允许回退到进程内加载。
- 若工作量超预期，至少完成宿主进程骨架、协议、超时/崩溃隔离与文档，剩余能力在报告中列明。

> 状态（2026-10-29，已合并 `1bf9325`，分支提交 `723579c`）：已完成宿主进程骨架、长度前缀 JSON 帧协议（请求 id/超时/握手）、宿主侧 v2/封存/吊销复核、超时与崩溃隔离、重启上限与失败关闭、默认关闭配置（`EXT_HOST`/`EXT_HOST_PROGRAM`/`EXT_HOST_TIMEOUT_MS`/`EXT_HOST_MAX_RESTARTS`/`EXT_HOST_SEAL_ROOT`）、`tests/ext_host.rs` 8 项与文档更新。剩余：Job Object/seccomp、内存/CPU/句柄上限、能力白名单、流式/回调/复杂类型、宿主 stderr 诊断回传。

### J. hardening：H1B / R1 / S4 池

- 流式 multipart 与 chunked 正文受专用流式总上限（`HTTP_MAX_STREAM_BODY_BYTES`）与 multipart 专用上限约束；普通请求仍受 `HTTP_MAX_BODY_BYTES`，超限 413。
- R1 从“只统计分配”升级为可选释放跟踪（或明确标注不可行并给替代预算）。
- MySQL 连接池（复用 S4 SQLite 池接口），事务/取消语义不回归。
- 状态（2026-10-29，已合并 `16be038`，分支提交 `ded7537`）：J1 流式正文总上限 256MiB 与 multipart 上限取 min，定长 413、chunked 解码层拦截、失败清理；J2 `memtrack` 可选分配跟踪（线程局部 live/peak，仅 cli/worker 安装全局分配器）；J3 `mysql_pool::BoundedPool<C>` 复用 `DB_POOL_*`，泄漏键含密码指纹、失效重建、脏事务回滚。测试 multipart 25、body_limit 3、memtrack 3、mysql_pool 8。暂缓真实 MySQL 端到端与取连接取消。

## 4. 合并与最终验收

1. 每个分支合并后跑该切片测试 + `cargo check` 三 crate。
2. 全部合并后：`cargo test -j 2 -p nebula --offline -- --test-threads=1`；pkg/launcher 全量；`cargo check` 无 warning。
3. `cargo build --release --offline` 三 crate；用 `np pack` 打一个示例包验证可复现打包。
4. `nebula-cli doc --check`；更新 README、设计稿状态、完成计划、测试计数。
5. 清理 `.agent`、`target-check`、日志；`git status` 干净后 `git push origin main`。

## 5. 最终验收记录（2026-10-30，已完成）

- 引擎全量（2026-10-30，执行器沙箱拆分后）：`cargo test -j 2 -p nebula --offline -- --test-threads=1` -> 137 个测试二进制、138 个 `test result` 块（含 Doc-tests）、1174 passed、0 failed、1 ignored（`perf_budget` 默认忽略）、`NEBULA_EXIT=0`（`full-sandbox.log`）；此前第四至第七轮为 136/1170（`full-wave2c.log`）。
- 包/启动器/审计：`nebula-pkg` 42 lib + 1 pack + 3 pkg_audit + 3 signature = 49 passed（必须 `--test-threads=1`）；`nebula-launcher` 3 passed；`nebula-audit` 6 passed。
- 工作区检查：`cargo check --workspace --all-targets --offline -j 2` 1m00s 通过，0 warning（日志里的 `NativeCommandError` 是 PowerShell 包装噪声，不是编译错误）。
- 发布构建：`cargo build --release --offline -j 2` 18m01s，`RELEASE_EXIT=0`，产出 cli/worker/ext-host/host/launcher/dic/pack/np 共 8 个可执行文件。
- 打包：release 版 `np pack examples/stage1/login --out ... --json` 连续两次 archive `sha256:91b93caf...`、content `sha256:b888cedf...` 一致；debug 版 archive 为 `sha256:c618a07c...`，content 相同。跨构建配置的归档字节差异属于设计稿 T8 已记录的暂缓项，同一构建内可复现。
- 文档：`target-check/debug/nebula-cli.exe doc --check` -> 30 个文件 / 583 个注册函数 / 526 条文档记录，`DOC_EXIT=0`。
- 状态：最终验收与收尾已完成；代码与文档已提交，`git status` 干净，`main` 已推送 `origin`（当前 `5339e48`）。

## 6. 执行器一键隔离验收（2026-10-30，已完成）

- 目标：`设置一键隔离` 同时切换函数黑白名单与路径/网络沙箱；省略或 `true` 全开，`false` 仅在宿主 `settings::EXECUTOR_ALLOW_PATH_SANDBOX_OFF = true` 时生效；`设置沙箱` 保留为兼容别名，`设置函数沙箱`/`设置路径沙箱` 仍可单项控制。
- 绕过修复：直接给 `%执行器.路径沙箱%` 赋值不会绕过宿主门禁；`设置路径沙箱 false` 同样受门禁约束，路径关闭时函数名单同步失效。
- 测试：引擎全量 137 个测试二进制 / 138 个 `test result` 块 / 1179 passed / 0 failed / 1 ignored，`NEBULA_EXIT=0`（`full-onekey.log`）；`executor_sandbox_split` 6、`security_fixes` 9、`executor_isolation` 14；`nebula-pkg` 49、`nebula-launcher` 4、`nebula-audit` 6；`cargo check --workspace --all-targets` 48.52s、0 warning；`nebula-cli doc --check` 30 文件 / 583 函数 / 526 记录。
- 发布构建：本轮未重跑 `cargo build --release`；`cargo check --workspace` 与 debug 全量测试已覆盖本次改动。发布前需在具备 MSVC 工具链的环境重新构建，并复测 `np pack`。
- 提交与推送：`5339e48`（13 文件，+301/−57），已推送 `origin/main`；本地与远端一致。
- 结论：一键隔离完成。宿主默认不允许脚本关闭路径/网络沙箱；需要该能力时由部署方打开 `EXECUTOR_ALLOW_PATH_SANDBOX_OFF`，并重新评估执行器边界。
