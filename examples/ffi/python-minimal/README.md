# python-minimal：Python ctypes 最小绑定

用 Python 标准库 `ctypes` 直接加载 `nebula.dll` / `libnebula.so` / `libnebula.dylib`，演示非 C 宿主的端到端调用：

1. `NebulaAbiInfo` 读取版本与 ABI 握手信息；
2. `NebulaInit` 初始化引擎；
3. `NebulaDicRun` 执行 `script.n` 并解析 JSON 信封输出；
4. 所有引擎返回的 `char*` 都通过 `NebulaFreeString` 释放。

## 运行

先构建动态库（仓库根目录）：

```bash
cargo build -p nebula --lib
python examples/ffi/python-minimal/run.py
```

可用环境变量 `NEBULA_DLL` 指定动态库路径。成功时输出 `python-minimal OK (abiVersion=11)`。

## 说明

- 完整 C ABI 规范见 [`crates/nebula/docs/ffi.md`](../../../crates/nebula/docs/ffi.md)。
- 需要宿主对象方法 / 插件热重载 / 多会话隔离时使用 `NebulaHost*` 会话 API（见同目录 C 示例与 Rust 编排示例），Python 侧可按相同思路用 `ctypes.CFUNCTYPE` 注册回调。
