# orchestration：中文编排层完整示例（Rust 宿主 + Nebula 脚本）

演示 Nebula 作为宿主应用的**中文编排层**：宿主保留原有生态与真实资源，只暴露粗粒度业务能力；
Nebula 脚本负责流程、分支、重试、回滚与事件日志，并可在运行时热重载。

完整 ABI 规范见 [crates/nebula/docs/ffi.md](../../../crates/nebula/docs/ffi.md)。

## 目录

```
examples/ffi/orchestration/
├── Cargo.toml                 # 独立工作区，path 依赖 ../../../crates/nebula
├── src/main.rs                # Rust 宿主：注册 订单.查询 / 库存.扣减 / 通知.发送
└── scripts/
    ├── order.n                # 编排脚本：校验→重试→分支→扣库存→通知→回滚
    ├── rule_v1.n / rule_v2.n  # 可热重载的规则插件
    └── tenant.n               # 多租户 / 多会话隔离演示脚本
```

## 构建与运行

```sh
# 在仓库根目录
cargo run --manifest-path examples/ffi/orchestration/Cargo.toml
```

成功时最后打印 `orchestration OK`，退出码 0；任何断言失败打印原因并以非 0 退出。

## 演示内容

1. **版本握手**：`NebulaAbiInfo` 校验 `abiVersion >= 11`。
2. **宿主能力**：`订单.查询`、`库存.扣减`、`通知.发送` 通过 `NebulaHostRegisterMethod`
   以 C 回调实现；宿主用 `Mutex` 持有真实业务状态（库存 / 通知记录 / 查询计数）。
3. **编排流程**（`scripts/order.n`）：
   - 校验与重试：`订单.查询` 第一次返回「繁忙」，脚本在 `条件循环` 中重试并在 3 次后抛
     `网络` 错误；
   - 分支：库存不足时走回滚通知并 `$抛出 业务 库存不足$`；
   - 成功：通知宿主「已发货」并输出结果；
   - 覆盖成功路径（`[f]main`）与失败回滚路径（`[f]大单`）。
4. **结构化错误**：宿主用 `NebulaHostRunResult` 读取 JSON，`大单` 返回
   `{"ok":false,"status":"error","error_info":{"类型":"业务","信息":"库存不足",...}}`。
5. **事件日志**：`NebulaHostDispatchResult` 分发 `[事件]订单已发货`，事件体调用宿主
   `通知.发送`，宿主记录事件日志。
6. **热重载与代次**：`NebulaHostLoadPlugin` 装载 `订单规则` v1 → `NebulaHostReloadPlugin`
   重载 v2，`NebulaHostEpoch` 从 1 变 2，运行与事件输出立即切到新版本；未知插件返回
   `status:"invalid"`。
7. **多租户 / 多会话隔离**：两个会话注册同名类 `租户.名称`（回调分别返回「甲」「乙」），
   同一份 `tenant.n` 交错运行，结果互不串扰。
8. **能力声明元数据**：`NebulaHostSetMethodCaps(h, "订单", "查询", "[\"db.read\"]")`。

## 分工边界

| 归属 | 内容 |
| --- | --- |
| **宿主（Rust / Java / C# / Node…）** | 业务能力与持久化（数据库 / 库存 / 通知渠道）、目录扫描与文件读取、文件监视（热重载的“自动”）、线程调度、动作队列与取消标记、权限策略 |
| **Nebula 引擎 / 脚本** | 中文编排流程、规则分支、重试与回滚补偿、事件日志、热重载后的新版本执行、结构化错误 |

宿主只通过 `NebulaHost*` ABI 暴露粗粒度能力；不要试图让引擎替宿主扫目录或调度线程。
Java FFM 绑定（`mc-nebula/javamc`）与本示例使用同一套 ABI，只是宿主语言不同；C 最小宿主见
[`examples/ffi/c-minimal/`](../c-minimal/)。

## CI

`.github/workflows/ffi-examples.yml` 的 `orchestration-example` 任务执行
`cargo run --manifest-path examples/ffi/orchestration/Cargo.toml`。
