# Nebula 剩余路线图：多智能体重新拆分（2026-10-29）

> 状态快照：HEAD `24627dd`，工作树干净；阶段 0/1 与阶段 2 的多数 P0/P1 已落地。
> 本文件替换“单线程按设计稿逐项推进”的旧执行方式，改为按模块所有权拆分的多智能体波次。
> 设计依据仍是 `NEBULA-CAPABILITY-DESIGN-2026-10-27.md`；本文件只负责拆分、排序和验收，不重复设计正文。

## 1. 拆分原则

1. **一个工作流一个所有者**：同一时刻只有一个智能体拥有某组文件；跨工作流共享文件（`lib.rs`、`Cargo.toml`、设计稿、README）由主智能体统一合并，子智能体不得改设计稿/README。
2. **工作树隔离**：需要写代码的智能体在 `.agent/<name>` 的独立 git worktree 与 `agent/<name>` 分支上工作，不在主工作树直接改文件。
3. **小步提交**：每个工作树只提交本工作流文件，提交信息前缀 `agent(<name>):`；不合并、不 rebase 主分支。
4. **测试门禁**：子智能体只跑本工作流的聚焦测试；主智能体按合并顺序跑全量 `cargo test -p nebula --offline -- --test-threads=1` 与 `cargo test -p nebula-pkg -p nebula-launcher --offline -- --test-threads=1`。
5. **不并行共享 target**：每个工作树用自己的 `CARGO_TARGET_DIR=target-check`；cargo 进程不跨工作树复用同一个 target 目录。
6. **兼容优先**：任何 API 变更必须保留旧入口或提供弃用期；文档、测试、错误文本同步更新。

## 2. 工作流总表

| ID | 工作流 | 设计稿条目 | 优先级 | 第一交付物 | 所有权文件 |
| --- | --- | --- | --- | --- | --- |
| D1 | DB 查询取消 | R2（:658-665） | P1 | SQLite 进度回调取消 + 查询前后检查 + 集成测试 | `crates/nebula/src/builtins/db.rs`、`crates/nebula/tests/db_cancel.rs` |
| D2 | DB 连接池/事务块 | S4（:477-485） | P1 | 池设计 + 最小连接复用原型 | `db.rs`、新 `db_pool.rs`、`tests/db_pool.rs` |
| H1 | multipart 流式上传 | W5（:543） | P1 | 有界 multipart 解析器 + 临时文件落盘 | 新 `multipart.rs`、`httpd.rs`、`tests/multipart.rs` |
| H2 | 静态预压缩与多段 Range | W6（:544） | P2 | `.br`/`.gz` 预压缩协商 + Vary | `httpd.rs`、`util.rs`、`tests/static_encoding.rs` |
| C1 | 启动 schema 校验/热加载 | S9（:507-511） | P1 | schema 启动检查 + 白名单热加载接口 | `config.rs`、`logger.rs`、`builtins/config.rs` |
| L1 | 模式匹配 | L11 | P2 | 设计 + 最小 `匹配` 语法切片 | `parser.rs`、`ast.rs`、`compile.rs`、`interp.rs` |
| L2 | 接口/任务/通道 | L12/L13 | P2 | 设计 + 任务取消/通道最小 API | `value.rs`、`interp.rs`、`compile.rs` |
| T1 | DAP 调试器 | T4（:619-624） | P1 | initialize/launch/断点/单步/栈/变量最小闭环 | 新 `dap.rs`、`bin/nebula-cli.rs` |
| T2 | REPL | T5（:623） | P2 | 多行、:load、:time、历史 | `bin/nebula-cli.rs`、`tests/repl_cli.rs` |
| S1 | 能力模型 | R3（:667-675） | P0 | 能力清单/manifest/统一拦截设计 + 兼容层原型 | `sandbox.rs`、新 `capability.rs`、`model.rs` |
| S2 | 子进程隔离 | R4/R5 | P0 | 执行器子进程方案 + 扩展隔离边界 | `runner.rs`、`extloader.rs`、`builtins/http.rs` |
| W1 | WS 压缩/关闭钩子 | W7/W8 | P2 | permessage-deflate 设计 + OS 信号钩子 | `ws.rs`、`httpd.rs`、`builtins/server.rs` |
| O1 | 运维补全 | R6/W9/W10/S11/S14/S15 | P3 | 远端审计、HTTP/2、JSON Schema 等分别立项 | 按子项 |

## 3. 波次计划

### 波次 1（现在）

并行启动 6 个子智能体：

- **实现 D1**：`db-cancel`，工作树 `.agent/db-cancel`，分支 `agent/db-cancel`。
- **实现 H2**：`static-gzip`，工作树 `.agent/static-gzip`，分支 `agent/static-gzip`。
- **实现 T2**：`repl`，工作树 `.agent/repl`，分支 `agent/repl`。
- **规划数据面**：`data-plane`，只读，交付 S4/W5/R2-WS 的详细方案。
- **规划能力与隔离**：`capability`，只读，交付 R3/R4/R5/R7/R8 迁移方案。
- **规划语言与调试**：`language-debug`，只读，交付 L11/L12/L13/T4 方案。

三个实现工作流互不共享文件：
- D1 只改 `builtins/db.rs` 并新增 `tests/db_cancel.rs`。
- H2 只改 `httpd.rs`、`util.rs`、`09-网络操作.md` 并新增 `tests/static_encoding.rs`。
- T2 只改 `bin/nebula-cli.rs` 并新增 `tests/repl_cli.rs`。

### 波次 2（波次 1 合并后）

按规划报告实施：
1. **W5 multipart**：先做有界解析器与临时文件落盘，再改 `read_http` 暴露流式 body；需要主智能体统一改 `httpd.rs`，避免与 H2 冲突。
2. **S4 连接池**：在 D1 的取消钩子上加池获取取消与耗尽错误；先 SQLite，再 MySQL。
3. **S9 启动校验/热加载**：在 `config.rs` 增加 `validate_startup` 与白名单重载；默认词库启动时调用。
4. **T4 DAP**：先做协议骨架与只读栈/变量，再做断点/单步。

### 波次 3（阶段 2 收尾）

- R3 能力模型替换 `PATH_FUNCS`（保留兼容层）；R4 执行器子进程隔离。
- L11/L12/L13 语言特性；W7/W8 运维补全。
- 阶段 3：W9/W10、T9/T10、S11/S14/S15、L14。

## 4. 波次 1 验收标准

### D1 DB 取消

- `$查询`/`$执行` 在开始前调用 `cancel::check()`；SQLite 查询安装 progress handler，每 N 个 VM 指令检查取消令牌；取消时返回含“执行已取消”的错误。
- MySQL 至少做到查询前/后检查；文档明确“已发出的 MySQL 查询不能立即中断”。
- 正常查询、事务、参数绑定行为不变。
- `tests/db_cancel.rs` 至少覆盖：未取消正常返回、取消前置检查、SQLite 长查询被中断、取消后连接仍可用（或明确关闭）。
- 聚焦门禁：`cargo test -p nebula --offline --test db_cancel -- --test-threads=1` 与 `cargo test -p nebula --offline --lib builtins::db -- --test-threads=1`。

### H2 静态预压缩

- 请求带 `Accept-Encoding` 且同目录存在 `<file>.br`/`<file>.gz` 时，优先 `.br`，返回对应 `Content-Encoding` 与 `Vary: Accept-Encoding`。
- `q=0` 视为不接受；不存在预压缩文件时回退原文件；不得现场压缩。
- ETag/Last-Modified/If-None-Match/If-Range/Range 对编码后的字节仍然自洽。
- `tests/static_encoding.rs` 覆盖 br/gz 选择、q=0、Vary、回退、304、Range。
- 聚焦门禁：`cargo test -p nebula --offline --test static_encoding -- --test-threads=1` 与 `cargo test -p nebula --offline --test static_cache -- --test-threads=1`。

### T2 REPL

- `nebula-cli repl` 支持多行（空行执行）、`:load <文件>`、`:time`、`:quit`、`:help`；错误不退出。
- 历史写入应用私有目录（可由环境变量覆盖），最多保留 N 条；不记录敏感输入时可关闭。
- `tests/repl_cli.rs` 用管道 stdin 覆盖：表达式输出、多行、`:load`、错误后继续、`:quit` 退出码 0。
- 聚焦门禁：`cargo test -p nebula --offline --test repl_cli -- --test-threads=1`。

### 规划报告

- 每份报告给出：现状、目标 API、数据结构、文件级改动、分阶段步骤、测试矩阵、兼容/回滚、风险与未决问题。
- 报告不直接改代码；由主智能体审阅后拆成下一波实现任务。

## 5. 合并协议

1. 子智能体在分支提交后返回：分支名、commit sha、变更文件、聚焦测试结果、已知风险。
2. 主智能体按 `db-cancel` → `static-gzip` → `repl` 顺序合并；每个分支合并后立即跑该工作流聚焦测试。
3. 三个分支合并完跑一次全量；失败则回退到上一个绿色提交，问题退回原子智能体修复。
4. 合并完成后更新设计稿状态、README（仅在需要时）、版本号；由主智能体统一提交。
5. 清理 `.agent/*` 工作树与分支，保留主工作树干净。

## 6. 风险与边界

- 三个实现工作流都可能触碰 `httpd.rs` 之外的公共类型；若出现跨工作流编译冲突，以“先合并者为准”，后合并者 rebase 后重跑。
- 子智能体不得运行全量测试，避免三个 target 目录同时链接造成 Windows LNK1104；全量只由主智能体串行执行。
- T2 REPL 与未来 T4 DAP 都改 `bin/nebula-cli.rs`；波次 2 开始前 T2 必须已合并，DAP 再基于新 HEAD 开分支。
- D1 的 SQLite progress handler 若在 bundled rusqlite 上不可用，退化为“查询前/后检查 + busy_timeout”，并在报告中明确不能中断长查询。
- H2 的预压缩文件必须由部署方生成；引擎不引入压缩依赖，也不在请求路径压缩。
