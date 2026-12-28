# FFI 宿主编排示例

本目录是 [crates/nebula/docs/ffi.md](../../crates/nebula/docs/ffi.md) 规范的可编译示例：
与引擎 / 启动器解耦，每个示例都可单独构建运行，并由
`.github/workflows/ffi-examples.yml` 在 CI 中验证。

| 示例 | 宿主 | 演示内容 | 运行 |
| --- | --- | --- | --- |
| [`c-minimal/`](c-minimal/README.md) | C11（只包含 `include/nebula.h`） | `NebulaAbiInfo` 版本握手、`NebulaHostCreate`、注册 `消息.发送`、`Compile`、`RunResult` / `DispatchResult`、错误信封、`try`、旧符号兼容 | 见 README（gcc / clang / MSVC） |
| [`orchestration/`](orchestration/README.md) | Rust（path 依赖 `crates/nebula`） | 中文编排层：校验 → 重试 → 分支 → 宿主能力（`订单.查询` / `库存.扣减` / `通知.发送`）→ 回滚 → 事件日志；插件热重载与 `epoch`；多会话隔离；结构化错误 | `cargo run --manifest-path examples/ffi/orchestration/Cargo.toml` |
| [`game-mod/`](game-mod/README.md) | Rust（path 依赖 `crates/nebula`） | 游戏模组参考场景最小化：`世界.广播` / `[事件]` 回调 / `DispatchAll` headless 测试 | `cargo test --manifest-path examples/ffi/game-mod/Cargo.toml` |
| [`python-minimal/`](python-minimal/README.md) | Python（ctypes，标准库） | 外部语言绑定：`NebulaAbiInfo` 版本握手、`NebulaInit`、`NebulaDicRun` 执行词库与 JSON 信封解析、`NebulaFreeString` 释放 | `python examples/ffi/python-minimal/run.py` |

## 约定

- 宿主只通过 `crates/nebula/include/nebula.h` 声明与 `NebulaHost*` / `NebulaHost*Result` 等导出符号
  接入引擎；不要依赖引擎内部头文件。
- 返回的 `char*` 一律用 `NebulaFreeString` 释放；宿主方法回调写 `out / outCap`，按 snprintf 约定
  返回完整所需长度（`>= cap` 或 `-2` 表示溢出，由引擎报显式错误，不再静默截断）。
- 详细规范：版本握手、符号表、内存所有权、错误模型、线程 / 重入、生命周期、安全权限与平台交付见
  [crates/nebula/docs/ffi.md](../../crates/nebula/docs/ffi.md)。

## 本地一键检查

```sh
cargo build -p nebula --lib
cargo run --manifest-path examples/ffi/orchestration/Cargo.toml
cargo test --manifest-path examples/ffi/game-mod/Cargo.toml
python examples/ffi/python-minimal/run.py
# c-minimal 需要 C 编译器，详见 examples/ffi/c-minimal/README.md
```
