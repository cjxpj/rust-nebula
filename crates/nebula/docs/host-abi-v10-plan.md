# C ABI v10：宿主会话与对象方法注入（迁移路线）

> 目标：让外部宿主（典型是 Minecraft Java 版）不再需要一层自写的 Rust JNI 桥，
> 而是直接通过引擎 cdylib 的 C ABI 注册 `世界` 对象方法、管理词库、分发事件。
> 本文记录 P0 垂直切片的成果、不可回避的引擎核心约束，以及后续阶段。

## 1. 为什么需要 v10

v9（`include/nebula.h` 的 `NebulaHostApi` / `src/sdk.rs` 的 31 个导出）提供的注入口只有：

- `NebulaInjectFunc(name, l, unlimited, cb)`：注册**全局函数**，回调是裸函数指针，没有 `void *user`；
- `NebulaDicRun*`：每次 `NebulaDic::from_text` 重新编译，没有实例句柄、插件注册表或事件分发；
- `NebulaHostApi::register_object_method` 只是**宿主提供给插件**的 vtable 声明，并未由本 cdylib 导出。

因此 `javamc/bridge/`（和 `bedrock/bridge/`）各自维护一层按宿主适配的 Rust 代码，
全部依赖引擎的**内部 Rust API**（`imports::register_injected_class` / `DicClass` / `NasFunc` /
`Arc<NebulaDic>` / `call_func_value`），C ABI 表达不了这些带捕获状态的闭包。

## 2. P0 垂直切片（已落地，2026-11-14）

新增符号，**不改动任何 v9 导出**；`NEBULA_HOST_ABI_VERSION` 从 `9u` 提到 `10u`
（全仓只有头文件引用这个宏，bump 不影响现有宿主）。

```c
typedef long long (*NebulaHostMethodCallback)(void *user, const char *args_json,
                                              char *out, long long cap);

void *NebulaHostCreate(const char *cfg_json);
void NebulaHostDestroy(void *handle);
int  NebulaHostRegisterMethod(void *handle, const char *class_name,
                              const char *method_name,
                              NebulaHostMethodCallback cb, void *user);
int  NebulaHostCompile(void *handle, const char *path, const char *text);
char *NebulaHostRun(void *handle, const char *trigger);  /* NebulaFreeString 释放 */
```

- 实现在 `src/sdk.rs` 的 `v10: host session` 段；回调把结果写进引擎提供的 `out` 缓冲区
  并返回字节数，**没有跨边界的内存所有权转移**（`HOST_OUT_CAP` 目前 64 KiB，正式版
  应改成两阶段探测或 `NebulaHostAlloc/Free`）。
- `NebulaHostRegisterMethod` 同时做两件事：`register_injected_class`（parser 需要）和
  `set_system_var` 挂 `DicClass` 实例（运行期需要）。只做前者会让 `$世界.xxx$`
  被当成纯文本 —— 这个坑是在 FFM 冒烟里实测出来的。
- 验证：`cargo test -p nebula --lib host_method_callback_roundtrip` 通过；
  `cargo build -p nebula --release --lib` 产出 `target/release/nebula.dll`（约 22.6 MB）；
  JDK 21.0.12.1 的 FFM 预览程序完成 downcall + upcall 全链路：
  `CREATE / REGISTER=1 / COMPILE=1 / RUN=ECHO:["你好"] / FFM-V10-OK=true`。
  编译需 `javac --enable-preview --release 21`，运行需
  `--enable-preview --enable-native-access=ALL-UNNAMED`。

## 3. 三条硬约束（决定后续工作量）

1. **`INJECTED_CLASSES` 是进程级全局表**（`src/imports.rs:1433`）。`NebulaHostCreate`
   现在只是个不透明句柄，多个会话会互相覆盖注入类。真正的按句柄隔离必须把这张表
   挪进会话，并让 `merge_injected_classes`（`imports.rs:1179`）接收会话上下文 ——
   这是**引擎核心的破坏性改动**，会影响所有复用 rlib 的宿主。P0 明确限制「单活跃会话」。
2. **`NasFunc = Arc<dyn Fn(&mut DicInputs) -> Result<Value, EngineError> + Send + Sync>`**
   是 Rust 闭包类型。即使扩了 ABI，注入动作仍由引擎侧构造闭包，Java 只提供
   C 回调 + `user` 指针。所以 v10 是「Java 提供方法实现」，不是「Java 直接调引擎注入 API」。
3. **JDK 21 的 FFM 是预览特性**（JEP 442；JDK 22 才由 JEP 454 转正）。整台 MC 服务端
   必须带 `--enable-preview`，且 mod 的 class 文件也要用 `--enable-preview --release 21`
   编译，否则启动即 `UnsupportedClassVersionError`。这是部署硬约束，不是代码问题。

## 4. 迁移阶段

| 阶段 | 内容 | 状态 |
| --- | --- | --- |
| P0 | 句柄 + 对象方法注入 + 单词库执行；FFM downcall/upcall 冒烟 | ✅ 已完成 |
| P1 | 宿主语义下沉进引擎：插件目录扫描、`Arc<NebulaDic>` 编译缓存、epoch 热重载、debug 指纹、事件分发与 payload 注入、动作队列、`CURRENT_PLUGIN`、GUI 对象与 `NValue` 点击回调。并让基岩版共用 | 待做，主要工作量 |
| P2 | 会话级 `INJECTED_CLASSES`（拆掉 §3.1 的全局表），补 `NebulaHostDispatch` / `LoadPlugin` / `Reload` / `EventTriggers` 等符号 | 待做 |
| P3 | Java 宿主改造：去掉 `nebula_jni.dll` 与 `NativeBridge` 的 13 个 JNI 入口，换成 FFM 绑定层；`McApi` / `McActions` 作为动作落地层保持不动 | 待做 |
| P4 | 产物与指纹链重做：jar 改带 `nebula.dll`，manifest 记双 dll 哈希与引擎源码指纹；`pack.ps1` 守卫、`regress.py` 校验、`-SkipRust` 语义重新定义 | 待做 |
| P5 | 26 项真机回归、Linux `.so` / macOS `.dylib` 冒烟、`user_jvm_args.txt` 加预览参数、文档与部署说明 | 待做 |

## 5. 影响面

- **wasm / Android**：走 rlib 与 `src/wasm_api.rs`，不导出这些 C 符号；但若把
  `INJECTED_CLASSES` 改成会话级，wasm 目标也要跟着适配。
- **nebula-launcher**：仍使用 `NebulaHostApi` vtable，v9 导出未动，不受影响。
- **基岩版 bridge**：P1 的 `host_runtime` 若能共用，可减少一份 153 KB 的按宿主适配层；
  但 `世界` 的 C++ 实现与 Java 实现不可能共用，能共用的只有宿主语义层。
- **产物体积**：`nebula.dll` 22.6 MB，比当前 javamc 单 dll（jar 约 13.4 MB）更大；
  若同时保留 JNI 过渡层会变成双 dll，指纹链要覆盖两者。

## 6. 建议

P0 证明路径可行，但 P1 才是主要成本，且会动引擎核心全局表。稳妥路线是
**双通道过渡**：Java 侧继续跑现有 JNI 层（保住回归基线），同时把
「对象方法注入 + 事件分发」按 v10 符号进引擎并单独验证；等 P1/P2 稳定后再切
`NativeBridge`，最后才删 `javamc/bridge/`。另外建议等 JDK 22+ 去掉预览参数约束，
或把 FFM 绑定层做成可选、JNI 作为 fallback。

## 7. 当前状态（2026-11-14 17:03）

- P0 已完成：431/431 引擎单测、FFM downcall + upcall 冒烟均通过。
- **javamc 基线已恢复**：纳入会话期间所有并发改动后全量构建，桥接层 8/8 单测、
  `--verify-only` 全绿、真机回归 **28/28 PASS / 0 告警**。
- **必须记住的耦合**：`javamc/bridge` 静态链接 `nebula` rlib，本文件里的 v10
  新增符号会一起编进 `nebula_jni.dll`。引擎侧任何改动都会改变该 dll 的哈希，
  因此双通道期每动一次引擎，都要重跑 javamc 的全量构建与回归。
- P1–P5 尚未落地，按 §4 分批推进；本文件只记录地基与路线，不代替实现。
