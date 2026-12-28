# game-mod：游戏模组宿主最小示例（headless）

以 Java FFM 实践（`mc-nebula/javamc`）为蓝本的最小 headless 示例，**不依赖完整 Minecraft 环境**：

- 宿主注册对象方法 `世界.广播`（`NebulaHostRegisterMethod`，回调记录广播日志并返回确认文本）；
- 两个模组插件（`掉落` / `成就`）声明 `[事件]玩家死亡`，事件体内调用 `$世界.广播 ...$`；
- 宿主编译主词库后调用 `NebulaHostDispatchAll` 聚合分发，只跑订阅该事件的插件，返回
  `{"outputs":[{"id","text"}],"epoch":N}`；
- 同时演示单插件事件回调（`NebulaHostDispatchPluginResult`）与主词库事件回调
  （`NebulaHostDispatchResult`）、事件声明查询（`EventTriggers` / `PluginEventTriggers`）与代次 `epoch`。

完整 ABI 规范见 [crates/nebula/docs/ffi.md](../../../crates/nebula/docs/ffi.md)。

## 运行

```sh
# 仓库根目录
cargo run --manifest-path examples/ffi/game-mod/Cargo.toml
# 或只跑 headless 测试
cargo test --manifest-path examples/ffi/game-mod/Cargo.toml
```

成功时最后打印 `game-mod OK`。

## 脚本

```nebula
[事件]玩家死亡
$世界.广播 掉落:%玩家%$
```

`DispatchAll` 只把 `%玩家%` 等 payload 键值注入事件帧，插件输出文本由宿主方法回调决定；
动作队列、取消标记、GUI 点击等仍是宿主职责（见 [orchestration README](../orchestration/README.md) 的分工边界）。

## CI

`.github/workflows/ffi-examples.yml` 的 `game-mod-example` 任务运行
`cargo test --manifest-path examples/ffi/game-mod/Cargo.toml`。
