# c-minimal：Nebula C ABI 最小宿主

只包含 `crates/nebula/include/nebula.h` 的 C11 宿主示例，端到端覆盖：

1. `NebulaAbiInfo()` 版本 / 能力握手；
2. `NebulaInit` → `NebulaHostCreate`；
3. `NebulaHostRegisterMethod(h, "消息", "发送", ...)` 注册宿主业务能力；
4. `NebulaHostCompile` + `NebulaHostDiagnostics`；
5. `NebulaHostRunResult` / `NebulaHostDispatchResult` 的成功、未捕获错误（`error_info`）、
   脚本 `try` 捕获（仍为 `status:"ok"`）与事件分发；
6. 旧符号 `NebulaHostRun` 兼容调用；
7. `NebulaHostDestroy` → `NebulaClose`。

脚本 `script.n` 演示 `$消息.发送 客户 "订单已发货"$`、`[事件]订单更新` 与 `try=错:`。

完整规范见 [crates/nebula/docs/ffi.md](../../../crates/nebula/docs/ffi.md)。

## 构建（先构建引擎动态库）

```sh
# 仓库根目录
cargo build -p nebula --lib
# Windows: target/debug/nebula.dll
# Linux:   target/debug/libnebula.so
# macOS:   target/debug/libnebula.dylib
```

### Linux

```sh
gcc -std=c11 -Wall -Wextra -I crates/nebula/include \
    examples/ffi/c-minimal/main.c \
    -L target/debug -lnebula -Wl,-rpath,"$PWD/target/debug" \
    -o target/c-minimal
(cd examples/ffi/c-minimal && ../../../target/c-minimal script.n)
```

### macOS

```sh
clang -std=c11 -Wall -Wextra -I crates/nebula/include \
    examples/ffi/c-minimal/main.c \
    -L target/debug -lnebula -Wl,-rpath,"$PWD/target/debug" \
    -o target/c-minimal
(cd examples/ffi/c-minimal && ../../../target/c-minimal script.n)
```

### Windows（MinGW gcc / MSYS2）

```powershell
gcc -std=c11 -Wall -Wextra -I crates/nebula/include `
    examples/ffi/c-minimal/main.c `
    -L target/debug -lnebula -o target/c-minimal.exe
Copy-Item target/debug/nebula.dll target/ -Force
Push-Location examples/ffi/c-minimal; ../../../target/c-minimal.exe script.n; Pop-Location
```

### Windows（MSVC）

在 "x64 Native Tools Command Prompt"（或 `ilammy/msvc-dev-cmd` 配置好的环境）里：

```bat
cargo build -p nebula --lib
cl /std:c11 /W4 /I crates\nebula\include examples\ffi\c-minimal\main.c ^
   /Fe:target\c-minimal.exe /link target\debug\nebula.dll.lib
copy target\debug\nebula.dll target\
cd examples\ffi\c-minimal
..\..\..\target\c-minimal.exe script.n
```

> 不同 Cargo / MSVC 版本的导入库名可能是 `nebula.dll.lib` 或 `nebula.lib`，以 `target\debug\` 下实际产物为准。

## 退出码

- `0`：全部用例通过，最后打印 `c-minimal OK`；
- `1`：某个断言失败（缺少符号字段 / 错误信息 / 输出不符）；
- `2`：环境 / 词库脚本 / 句柄创建失败。

## CI

`.github/workflows/ffi-examples.yml` 的 `c-example` 任务在 Ubuntu / macOS / Windows 上构建
`nebula` 动态库、编译本示例并运行 `script.n`；命令与上面一致。
