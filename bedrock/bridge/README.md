# nebula-bridge · 基岩版（MC）插件开发文档

把星云词库引擎（`.n` 词库）挂成 Minecraft Bedrock 专用服务端（BDS）插件。本文是 `bedrock/` 这块的开发与维护手册；星云语言本身的语法/内置函数文档见 [`pkg/管理面板/文档/README.md`](../../pkg/管理面板/文档/README.md)。

> 最近更新：2026-11-05 —— `/nebula` 命令权限由 `Any`（所有玩家）收紧为 `GameDirectors`（仅管理员 / OP）。

## 1. 架构与版本矩阵

```
BDS 1.26.51.1 → PreLoader → LeviLamina 26.51.7 → Pier 26.51.3 (C ABI v2)
              → nebula_bridge.dll (Rust cdylib, pier-rs 2.2.0)
              → nebula rlib（同一进程内静态链接）
```

| 组件 | 版本 | 说明 |
| --- | --- | --- |
| BDS | `1.26.51.1` | 协议版本 2193；压缩包 `bedrock/.tools/bds-1.26.51.1.zip` |
| 客户端 | `26.51`（1.26.51） | 2026-09-15 发布；1.21.x 客户端**连不上** |
| LeviLamina | `26.51.7` | 模组加载器 |
| Pier | `26.51.3` | C ABI v2，接口表 1632 字节 |
| `pier-rs` | `2.2.0` | crate 名是 `levilamina`；绑定 ABI v2 |
| nebula-bridge | `0.1.0` | 本插件 |

基岩版自 `26.0` 起改用年份制版本号。**BDS + LeviLamina + Pier + pier-rs + 本插件必须整套一起升/降级**，单独换 DLL 会因 ABI 不匹配崩溃（典型表现 `0xC0000409`，栈顶落在 `Pier.dll`）。

## 2. 目录与文件

| 路径 | 作用 |
| --- | --- |
| `bedrock/bridge/src/lib.rs` | 插件主体：`on_load` / `on_enable` / `on_disable`、事件订阅、命令注册、词库调用 |
| `bedrock/bridge/Cargo.toml` | 独立 workspace，故意不并入仓库根 workspace |
| `bedrock/bridge/examples/keys.rs` | 调试工具：打印词库段落与触发词 |
| `bedrock/bridge/target/release/nebula_bridge.dll` | 构建产物 |
| `bedrock/server/plugins/nebula-bridge/manifest.json` | Pier 插件清单（name / entry / type / dependencies） |
| `bedrock/server/plugins/nebula-bridge/nebula_bridge.dll` | 部署后的 DLL |
| `bedrock/server/nebula/main.n` | 唯一词库入口（常量 `DIC_REL`） |
| `bedrock/start.bat` | 启动脚本，把 cwd 切到 `server/` |
| `bedrock/server/logs/latest.log`、`.tools/*.log` | 运行日志与历次调试日志 |

## 3. 构建与部署（Windows）

```powershell
cd E:\beer\rust\rust-nebula\bedrock\bridge
cargo build --release
Copy-Item target\release\nebula_bridge.dll ..\server\plugins\nebula-bridge\nebula_bridge.dll -Force
cd ..\server
.\bedrock_server_mod.exe          # 或双击 bedrock\start.bat
```

- **必须先停服再替换 DLL**：Windows 会锁住已加载的 DLL，运行中执行 `Copy-Item` 会失败。
- 进程 cwd 必须是 `bedrock/server`：`./plugins`、`nebula/main.n` 全是相对路径；`start.bat` 已处理，直接跑 exe 时务必自己 `cd`。
- 改 `src/lib.rs` → 重新编译 + 替换 DLL + 重启；改 `main.n` **不需要**重启（见第 5 节）。
- 根目录 `cargo build --workspace` 不构建本插件（独立 workspace）。
- `manifest.json` 的 `type: pier` + `dependencies: [Pier]` 不能改，否则 LeviLamina 不会加载。

## 4. 命令与权限

命令注册在 `src/lib.rs` 的 `on_enable`，通过 `command::register("nebula", ...)` 完成。

| 输入 | 行为 |
| --- | --- |
| `/nebula`（无参） | 执行词库 `[f]自检`，回显返回值 |
| `/nebula 重载` | 执行词库 `[f]重载`（当前只是回显一句「词库已重载」） |
| 其它任意参数 | 与无参相同，走 `[f]自检`；不报错，也不解析子命令 |

**权限：`CommandPermission::GameDirectors`（值 1，管理员 / OP）**。校验由服务端命令系统完成，非 OP 玩家会被直接拒绝；控制台（Host / Owner）不受影响。

LeviLamina / `pier-rs` 的权限等级：

| 值 | 枚举 | 含义 |
| --- | --- | --- |
| 0 | `Any` | 所有玩家（改回它等于放开） |
| 1 | `GameDirectors` | **管理员(OP)，当前使用** |
| 2 | `Admin` | 服务器管理员（更严格，普通 OP 也用不了） |
| 3 | `Host` | 服务器主机 / 控制台 |
| 4 | `Owner` | 服主 |

调整方式：改 `command::register` 的第三个参数 → 按第 3 节重新编译部署。

**尚不支持**（当前没有子命令解析，也没有插件注册表）：

```
/nebula load <插件名>
/nebula reload <插件名>
/nebula unload <插件名>
/nebula load --all
```

现在输入这些只会落到 `else` 分支执行「自检」，看起来像执行成功，实际什么都没加载/卸载。要支持需补齐：① 定义插件 = `nebula/<名字>.n` 并扫描清单；② `HashMap<名字, 状态>` 注册表与生命周期；③ 事件分发改为遍历已加载插件；④ 参数解析 / 错误提示 / 权限收敛；⑤ unload 时注销事件订阅与缓存。

## 5. 词库接口与热加载

固定读取 `nebula/main.n`。`load_dic()` 在**每次事件**都调用 `NebulaDic::from_file` 重新读盘，所以改词库文件即改即生效，`/nebula 重载` 并不执行真正的重载动作。

`bedrock/server/nebula/main.n` 的段落约定：

```n
[f]自检
星云引擎已加载

[f]重载
词库已重载

[事件]玩家聊天
位置:$查找字 %消息% 星云$
如果:%位置%>-1
    星云在这里，%玩家%
如果尾
```

- `[f]自检` / `[f]重载`：由 `/nebula` 调用，返回值回显给命令执行者（输出会被压成单行）。
- `[事件]玩家聊天`：订阅 `PLAYER_CHAT`，注入 `%消息%` 与 `%玩家%` 两个变量。
- 事件返回值约定：空串 → 不处理；`取消` → `ev.cancel()` 撤销聊天事件；其它内容 → 通过 `Host::execute_command("say ...")` 全服广播。

启动时会跑两次自检（普通触发词 + 模拟一次聊天事件），日志里能看到「[星云] 自检」和「[星云] 事件自检」。

## 6. 已知限制

- **单插件 / 单词库模型**：没有多词库注册表、加载/卸载钩子，因此第 4 节那组子命令无从谈起。
- 权限只在命令层校验；**聊天事件对全体玩家开放**（说「星云」即触发词库），若要限制需在事件回调里另行判断玩家权限。
- Pier 缺 LegacyMoney 后端 → `money::*` 接口读取返回 0、写入失败（非致命）。
- LeviLamina 缺 `plugins/LeviLamina/lang` → i18n 回退英文（非致命）。
- `CommandPermission::Any` 时期任何玩家都能敲 `/nebula`，本次已收紧。

## 7. 排错

- **判活以进程 stdout 为准**：看到 `Server started in (...)` 才算起来。`logs/latest.log` 有写入缓冲，可能停在启动 banner，别据此判断崩溃。
- `bedrock/server/logs/crash/trace_*.log` + `minidump_*.dmp` 是 LeviLamina CrashLogger 产物；强杀进程也会生成，需结合时间判断。
- 服务端配置在 `bedrock/server/server.properties`：当前 `gamemode=survival`、`difficulty=hard`、`allow-list=false`、`online-mode=true`（仍需 Xbox Live 认证）。
- 调试词库：`cargo run --example keys -- ../server/nebula/main.n`。

## 8. 外部参考

- LeviLamina 文档（命令系统 / 事件系统 / 权限等级）：<https://docs.levimc.org/LeviLamina/zh/>
- Pier C ABI 说明：`bedrock/server/plugins/Pier/README.md`（另有 Rust / C++ / Go / Zig 绑定说明）
- BDS 官方使用说明：`bedrock/server/bedrock_server_how_to.html`
- 星云主项目文档索引：[`pkg/管理面板/文档/README.md`](../../pkg/管理面板/文档/README.md)
