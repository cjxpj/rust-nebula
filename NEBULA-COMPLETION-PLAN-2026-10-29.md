# Nebula 完工计划（多智能体，2026-10-29 重排）

> 状态基线：`d683f54`，全量 99 suites / 778 passed / 0 failed；波次 A 合并后 `b7af85c` 为 103 suites / 815 passed / 0 failed。
> 本文件取代 `NEBULA-REMAINING-PLAN-2026-10-29.md` 的波次安排；设计依据仍是 `NEBULA-CAPABILITY-DESIGN-2026-10-27.md`。
> 目标：把设计稿中所有未完成、未明确取消的条目做完，并补齐阶段 0/1 验收缺口。

## 0. 完成定义（全部满足才算完工）

1. 阶段 0 缺口：parser/template/zip/JSON 四个 fuzz 基线；类构造与原生对象方法统一走能力守卫。
2. 阶段 1 缺口：L10 返回值类型；登录、订单、后台列表 3 个 pkg 示例用新能力重写并通过验收。
3. 设计稿剩余 P0/P1：R2（WS 等待取消）、R3（能力模型）、R4（执行器子进程隔离）、R5（扩展隔离）、R6（远端/安装审计）、R1（累计内存，opt-in）、L13（任务/取消/通道）、S4（连接池/事务块）、S9（启动校验/热加载）、W5（流式 multipart）、W7（deflate）、W8（信号/关闭钩子）、T4（DAP）。
4. 设计稿剩余 P2：L11、L12、L14、W6 多段/流式、W9 反代 XFF 与文档、W10 静态流式、S11 JSON Schema、S15 ZIP 限额/ZIP64、T9 文档漂移、T10 基准、R7 多租户、R8 热重载。
5. 明确取消、不再实现：S14 国际化（引擎错误保持中文）；W9 的 HTTP/2 实现（只做反代部署与 XFF 安全）；tar.gz 归档。
6. 文档、设计稿、README、诊断码与实现一致；每个工作流有聚焦测试；最终全量测试全绿；主工作树干净；`.agent/*` 工作树与 `agent/*` 分支清理完毕。

## 1. 当前盘点

| 项目 | 状态 | 处理 |
| --- | --- | --- |
| 全量测试 | 99/778 绿 | 作为基线，任何合并后重跑 |
| R2 WS 等待取消 | 旧工作树有未提交实现（Condvar 丢唤醒已修） | 波次 1 抢救、补测试、合并 |
| S9 启动 schema 校验 | 分支 `ef7be6a` 已实现，使用旧环境变量 | 波次 1 重做，改为 settings.rs |
| S15 ZIP 限额 | 旧工作树有 278 行未提交实现 | 波次 1 抢救，改为 settings.rs |
| T4.0 调试器内部面 | 已完成 `a97adc9` / `9ff65bb` | DAP 协议（T4.1）进行中 |
| 其余 | 未开始 | 按波次表启动 |

## 2. 全局约束

- 配置只放在 Rust 设置文件：`crates/nebula/src/settings.rs`、`crates/nebula-launcher/src/settings.rs`、`crates/nebula-pkg/src/settings.rs`；每个常量一行用途注释；不新增 `NEBULA_*` 环境变量配置。
- 子智能体只在自己的 `.agent/<name>` worktree 和 `agent/<name>` 分支工作；不合并、不 rebase 主分支、不改设计稿/README/其他工作树。
- 子智能体只跑本工作流聚焦测试，`CARGO_TARGET_DIR=target-check` 放在各自 worktree 内；不要并行跑全量。
- 提交信息：`agent(<name>): ...`。返回：branch、commit sha、变更文件、聚焦测试输出、已知限制。
- 跨工作流共享文件（`Cargo.toml`、`lib.rs`、`model.rs`、设计稿、README）由主智能体统一合并或单独派发。
- 能力/路径/网络/进程相关的新 API 必须走 `sandbox` 守卫；原生类方法必须显式守卫。

## 3. 工作流与文件所有权

| ID | 交付物 | 所有权文件 | 依赖 |
| --- | --- | --- | --- |
| F1 | 四个 fuzz 目标与文档 | `fuzz/`、`docs/7-工具链/09-Fuzz.md` | 无 |
| X1 | 阶段 1 验收三示例 | `pkg/` 下示例目录、`tests/stage1_acceptance.rs`（如需） | 无 |
| Z1 | ZIP 限额、ZIP64 条件启用 | `builtins/zip.rs`、`tests/zip_limits.rs`、`settings.rs` 追加常量 | 无 |
| C1 | 启动 schema 校验 | `config.rs`、`startup.rs`、`tests/config_startup.rs`、文档 | 无 |
| W1 | WS 等待取消 | `builtins/server.rs`、`tests/ws_cancel.rs` | 无 |
| J1 | JSON Schema | `jsonschema.rs`、`builtins/json.rs`、`tests/jsonschema.rs`、文档 | 无 |
| H1 | 流式 multipart | `multipart.rs`、`httpd.rs`、`webdic.rs`、`tests/multipart.rs` | 无 |
| D2 | SQLite 池与事务块 | `builtins/db.rs`、`db_pool.rs`、`parser.rs`、`compile.rs`、`vm.rs`、`tests/db_pool.rs` | 核心串行 |
| R3 | 能力模型 | `sandbox.rs`、`capability.rs`、`model.rs`、`interp.rs`、`builtins/*` | 核心串行 |
| T4 | DAP 调试器 | `debug.rs`、`dap.rs`、`vm.rs`、`interp.rs`、`bin/nebula-cli.rs`、`tests/dap*.rs` | 核心串行 |
| L10 | 返回类型 | `parser.rs`、`types.rs`、`interp.rs`、LSP/fmt、文档 | 核心串行 |
| L11 | 模式匹配 | `pattern.rs`、`parser.rs`、`compile.rs`、`vm.rs`、`interp.rs` | 核心串行 |
| L12 | 接口/静态/属性 | `classes.rs`、`model.rs`、`interp.rs`、`template.rs` | 核心串行 |
| L13 | 任务/取消/通道 | `value.rs`、`interp.rs`、`cancel.rs`、`vm.rs` | 核心串行 |
| L14 | 文本块反缩进 | `interp.rs`、`parser.rs`、`tests/text_block.rs` | 核心串行 |
| G1 | 类/原生对象统一守卫 | `sandbox.rs`、`interp.rs`、`classes.rs`、`builtins/*` | 核心串行，先于 R2 |
| S4 | 池/事务块 | 同 D2 | 核心串行 |
| T9 | 文档漂移检查 | `funcs.rs`、`bin/nebula-cli.rs`、文档 | CLI 串行 |
| T10 | 基准 | `benches/`、`Cargo.toml` | 主智能体合并 |
| A1 | 远端审计 | `audit.rs`、`tests/audit_remote.rs`、文档 | 无 |
| H2 | WS deflate | `ws.rs`、`httpd.rs`、`builtins/server.rs` | 等 W1 |
| H3 | 信号/关闭钩子 | `shutdown.rs`、`engine.rs`、`logger.rs`、`audit.rs`、`runtime_bus.rs` | 无 |
| H4 | 反代 XFF/文档 | `httpd.rs`、`docs/8-安全与运维/` | 无 |
| H5 | 静态流式/多段 Range | `util.rs`、`httpd.rs`、`tests/static_*.rs` | 等 H2 |
| R4 | 执行器子进程隔离 | `runner.rs`、`builtins/http.rs`、`process.rs`、新 worker | 等 R2 |
| R5 | 扩展隔离 | `extloader.rs`、`extsign.rs`、worker | 等 R4 |
| R7 | 多租户 | `tenant.rs`、`layout.rs`、`builtins/file.rs`、`builtins/server.rs`、`interp.rs` | 已完成（存储/路径隔离；无认证/独立配额） |
| R8 | 热重载 | `tests/hot_reload.rs`、文档 | 已完成（按请求重载/无回滚 API） |
| R1 | 累计内存 | `quota.rs`、`limits.rs`、`value.rs` | 核心串行 |

## 4. 波次

### 波次 A（立即并行，互不重叠）
- F1 fuzz 基线；X1 阶段 1 示例；Z1 ZIP；C1 启动校验；W1 WS 取消。
- 五个工作树都从 `d683f54` 新建或重建；旧分支只作补丁来源。

### 波次 B（A 合并后）
- J1 JSON Schema；H1 multipart；A1 远端审计；T9 文档漂移；H3 关闭钩子；H4 XFF。

### 波次 C（核心串行，每次只开一个）
- T4 DAP → L10 返回类型 → G1 统一守卫 → R3 能力模型 → S4 池/事务块。
- 每一分支合并并跑全量后再开下一个，避免 `vm.rs`/`interp.rs` 冲突。

### 波次 D（语言与隔离）
- L11 → L12 → L13 → L14 → R1；R4 → R5 → R7 → R8。
- 每个 XL 项按设计稿切片，先交付最小闭环再扩展。

### 波次 E（P2 收尾）
- H2 deflate；H5 静态流式/多段；T10 基准；S11 JSON Schema（若尚未完成）；最终文档与全量验收。

## 5. 合并与验收

1. 子智能体提交后，主智能体先审查 diff 与测试，再按依赖合并；冲突由主智能体或原智能体修复。
2. 每个分支合并后跑该工作流聚焦测试；每波结束跑一次 `cargo test -p nebula --offline -- --test-threads=1`。
3. 波次 C 的每个分支合并后必须跑全量，失败则回退该合并。
4. 最终验收：全量 nebula、pkg、launcher 全绿；`cargo check` 无 warning；文档/设计稿更新；工作树与分支清理。

## 6. 风险

- XL 项（R2/R4/T4/L13）不能在单轮完成；按切片提交，保持主分支常绿。
- 多个 worktree 各自编译会吃满 CPU/磁盘；同时最多四个实现智能体。
- 暂停的旧工作树含未测试代码，只能作为参考，不能直接合并。
- 任何设置项必须进 settings.rs；发现旧环境变量读取要顺手迁移。

## 7. 执行状态（2026-10-29）

已完成并合并：
- F1 fuzz 基线：`b6ce279`（文档后改为 `docs/7-工具链/09-Fuzz.md`），已合并。
- C1 启动 schema 校验：`9cbed41`，合并 `5090048`；聚焦 10 通过。
- Z1 ZIP 限额/ZIP64：`fa2f375`，合并 `2cc5b2e`；lib 12 + 集成 1 通过。
- W1 WS 等待取消：`31b2565`，合并 `b86b3fe`；ws_cancel 9 + ws 17 通过。
- T4.0 调试器内部面：`a97adc9`，cherry-pick `9ff65bb`；debug_core 5 通过。
- 设置常量：`421caa4`（multipart/JSON Schema/远端审计/停机/反代/WS deflate）。

2026-10-29 第二轮合并：
- A1 远端审计：`3c3706b`，合并后 audit_remote 1 + audit_log 4 通过。
- H4 受信代理 XFF：`25b81de`，合并后 httpd 24 + conn_limit 4 通过；新增 `docs/8-安全与运维/02-反向代理.md`。
- J1 JSON Schema：`f692124`，合并 `3d513ba`；jsonschema 单测 26 + 集成 7 通过。
- X1 阶段 1 示例：`faee292`，合并 `0fd6b0a`；stage1_examples 5 通过，lint 0 error / 8 warning。
- T9 文档漂移：`4b62696`，合并 `5477897`；doc_cli 12 通过，仓库文档检查通过（JSON 别名补文档后 `4f93f16`）。
- H3 停机钩子：`0d017ef`，合并 `6f79966`；shutdown_hooks 8 + shutdown 2 通过。
- T4.1 DAP：`49ad1b8`，合并 `cdc7bcb`；dap_stdio 3 通过；stdio only，无变量视图。
- G1 统一守卫：`790b565`，合并 `ef04455`；native_class_guard 2 通过，fail-closed。

- H1 流式 multipart：`faea306`，合并后 multipart 5 + return_types 12 + stage1_examples 5 通过；流式定长上传，临时目录请求结束清理。
- L10 返回类型：`c2f1dff`，合并 `3461ed3`；`=> 类型`，普通/公开/函数值/类方法运行时校验，NEB0056。

2026-10-29 第三轮合并：
- R3 能力策略切片 1：`09ffa9e`，合并 `895daca`；capability 8 + lib 4 通过。仅接内置函数与原生方法。
- R1 累计内存：`10d4bdb`，合并；`MAX_MEMORY_BYTES` opt-in，memory_quota 7 通过。
- S4 SQLite 连接池：`2ad8599`，合并；db_pool 7/8、db_transaction 7、db_query 9、db_cancel 9 通过。
- W7 permessage-deflate：`4629ba2`，合并；ws_deflate 9、ws 17 通过。
- H5 静态流式/多段：`a08f862`，合并 `d706627`；static_stream 7、static_cache 1、static_encoding 2 通过。
- T10 性能基准：`b0878e0`，合并 `4d3d292`；4 个 bench 可执行目标构建通过。
- L14 文本块去缩进：`b1bbb36`，合并 `fb5b9c0`；text_block 14、dic_run 35 通过。

主工作树全量：128 suites / 1055 passed / 0 failed，`NEBULA_EXIT=0`（`r7-full2.log`）。此前 115/968 时的 cargo 退出码 1 是并行编译导致构建产物损坏；清理 `target-check` 并用 `-j 2` 重建后消失。

2026-10-29 第四轮合并：
- S4 `事务:` 块：`bf2ad0a`，合并 `dc2c706`；测试夹具缺 `$` 修复 `60acd55`；db_tx_block 7 通过。
- H1 chunked multipart 流式：`8ab724c`；`ChunkedReader` 增量解码 + 逐块写临时文件；chunked 11、chunked_multipart 6、multipart 18、httpd 24 通过。
- R4 执行器子进程隔离：`050e1f9`，合并 `af2d354`；executor_isolation 6、executor_import 1、executor_inject 1、native_class_guard 2 通过。
- T4.2 DAP 变量/求值：`8315f61`，合并 `4e2f1d1`；debug_vars 单测 2、dap_stdio 5、debug_core 5 通过。
- L11 模式匹配：`19541a2`，合并 `8e5768e`；pattern 9 通过。
- L12 接口：`51212da`，合并 `8ef3845`；interface 9 通过；编译缓存补 interfaces 字段 `908ed38`。
- L13 任务句柄：`0bf8ec1`，合并 `1d6fc95`；task_handle 7、engine_residual 33 通过。
- L13 通道：`bb4fcdc`，合并 `d4fb824`；channel 单测 12、集成 8、task_handle 7 通过；文本句柄保活到进程退出，累计上限 4096，只传文本。

- R5 扩展签名 v2/密封：`2cbef5c`，合并；ext_deps 6、ext_sign_cli 1 通过。
- R8 热加载：无需引擎改动；`hot_reload` 2 通过（每请求重编译 + 在飞快照），文档 `docs/8-安全与运维/07-热加载.md`。
- R7 多租户（`7872ac7`）：`tenant.rs` 租户根与线程作用域、`layout::app_dir` 重定向、文件相对路径解析、路由第 5 参绑定、异步/任务继承；`tenant` 3 通过；文档 `docs/8-安全与运维/08-多租户.md`。

最终验证（2026-10-29，第四至第七轮合并后）：`cargo test -j 2 -p nebula --offline -- --test-threads=1` 为 136 个测试二进制 / 1170 passed / 0 failed / 1 ignored（`perf_budget` 默认忽略，需 `--ignored`）/ `NEBULA_EXIT=0`（`full-wave2c.log`）；`nebula-pkg` 49 passed、`nebula-launcher` 1 passed、`nebula-audit` 6 passed；`cargo check --workspace --all-targets` 通过；release 版 `np pack examples/stage1/login` 连续两次输出一致（归档 `sha256:91b93caf588a81b7e6316cf789db9ddc2e6c5f005fbc43014e7f859356438bb0`，内容 `sha256:b888cedf1a3a327efb6f8f42dbecf043e9e4251ba6408d26e4778a1c41f10b4a`；debug 版归档为 `sha256:c618a07c...`，内容哈希相同，跨构建配置的归档字节差异按设计稿 T8 仍属暂缓项）；`nebula-cli doc --check` 为 30 个文件 / 583 个注册函数 / 526 条文档记录通过。清单内功能项已全部落地；剩余为设计稿记录的暂缓/扩展项（R4 文件/网络代理与资源硬限、R3 插件/安装器接线与端口范围、R7 ACL/进程隔离、L13 结构化通道、T4 函数/数据断点、R5 宿主硬隔离等）。

2026-10-30 追加执行器一键隔离（`5339e48`，已推送 `origin/main`）：`设置一键隔离` 同时切换函数名单与路径/网络沙箱，`false` 需宿主 `EXECUTOR_ALLOW_PATH_SANDBOX_OFF`；引擎全量 137 个测试二进制 / 1179 passed / 0 failed / 1 ignored，`nebula-pkg` 49、`nebula-launcher` 4、`nebula-audit` 6，`cargo check --workspace --all-targets` 0 warning，`doc --check` 30 文件 / 583 函数 / 526 记录。本轮未重跑 release。

S9 热加载决策（2026-10-29）：设置文件是编译期常量，引擎级参数（配额、连接上限、日志格式、审计、CSRF 等）不做运行期热更新，修改后需重新构建/部署；`config.yaml` 每次 `$读配置$`/`$配置值$` 都重新读取，文件内容本身即时生效，`secret://file/` 也每次读取。因此 S9 以“启动 schema 校验 + 文件级 secret + 设置文件”为完成形态，热加载白名单不再实现，文档中说明重启语义。

