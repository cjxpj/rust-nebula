# Nebula C ABI

`nebula` crate 的 **C ABI 动态库**（`sdk` / `ffi` 模块）。
导出符号字符串统一走 `const char*` / `char*`。

## 构建

```sh
# Windows
cargo build -p nebula --lib --release  # 产物 target/release/nebula.dll

# Linux
cargo build -p nebula --lib --release  # 产物 target/release/libnebula.so

# macOS
cargo build -p nebula --lib --release  # 产物 target/release/libnebula.dylib
```

`crate-type = ["rlib", "cdylib"]`：`rlib` 供启动器 / wasm 等 Rust 侧复用；
`cdylib` 生成上面三个动态库。

静态库按需生成（默认构建不产出）：

```sh
cargo rustc -p nebula --release --lib --crate-type staticlib
# 产物 target/release/nebula.lib（Windows）或 libnebula.a（Linux/macOS）
```

> 本 SDK 只提供语言引擎能力。宿主生命周期、面板自动化与 `start.n` 编排属于
> `nebula-launcher` 应用，不在这个动态库中。

## 通用约定

- **返回值释放**：除下列返回值外，所有返回的 `char*` 都**由本库分配**，调用方必须调用
  `NebulaFreeString` 释放；不要用宿主自己的 `free()`。
- **JSON 信封**：除 legacy 的 `NebulaRunN` / `NebulaRunCompiled` 外，其余函数统一返回
  `{"ok":true,"data":...}` 或 `{"ok":false,"error":"..."}`。
- **空指针 / 非法 UTF-8**：所有字符串入参容忍 `NULL`（视为空串），非法 UTF-8 做有损替换。
- **panic 安全**：每个导出函数都用 `catch_unwind` 包裹，panic 不会跨越 FFI 边界
  （转为 `{"ok":false,"error":"内部异常..."}`）。

## 导出符号清单

### A.

| C 符号 | 签名 |
| --- | --- |
| `NebulaInit` | `char* NebulaInit(const char* cfgJSON)` |
| `NebulaVersion` | `char* NebulaVersion(void)` |
| `NebulaSetDebug` | `char* NebulaSetDebug(int on)` |
| `NebulaBotStart` | `char* NebulaBotStart(long long id, const char* appID, const char* secret, const char* name, const char* filePath, const char* cfgJSON)` |
| `NebulaBotStop` | `char* NebulaBotStop(long long id)` |
| `NebulaBotStopAll` | `char* NebulaBotStopAll(void)` |
| `NebulaBotOnline` | `char* NebulaBotOnline(long long id)` |
| `NebulaBotRunning` | `char* NebulaBotRunning(long long id)` |
| `NebulaBotSetExtraDic` | `char* NebulaBotSetExtraDic(long long id, const char* reqJSON)` |
| `NebulaBotRemove` | `char* NebulaBotRemove(long long id, const char* filePath)` |
| `NebulaBotRecall` | `char* NebulaBotRecall(long long id, const char* appID, const char* secret, const char* scene, const char* target, const char* msgID)` |
| `NebulaBotReply` | `char* NebulaBotReply(long long id, const char* appID, const char* secret, const char* scene, const char* target, const char* msgID, const char* content)` |
| `NebulaDicRun` | `char* NebulaDicRun(const char* path, const char* content, const char* trigger)` |
| `NebulaDicRunWeb` | `char* NebulaDicRunWeb(const char* path, const char* content)` |
| `NebulaDicReadInfo` | `char* NebulaDicReadInfo(const char* path, const char* content)` |
| `NebulaSandboxScan` | `char* NebulaSandboxScan(const char* content)` |
| `NebulaCloudServe` | `char* NebulaCloudServe(const char* reqJSON)` |
| `NebulaSetUserCores` | `char* NebulaSetUserCores(int cores, const char* uid)` |
| `NebulaSetUserVip` | `char* NebulaSetUserVip(long long expire, const char* uid)` |
| `NebulaAccountStats` | `char* NebulaAccountStats(void)` |
| `NebulaPollEvent` | `char* NebulaPollEvent(void)` |
| `NebulaFreeString` | `void NebulaFreeString(char* s)` |
| `NebulaRunN`（legacy） | `char* NebulaRunN(const char* text, const char* trigger, const char* path)` |
| `NebulaRunCompiled`（legacy） | `char* NebulaRunCompiled(const void* data, int dataLen, const char* trigger)` |

### B. 附加导出（任务要求的类别）

| C 符号 | 签名 | 说明 |
| --- | --- | --- |
| `NebulaClose` | `char* NebulaClose(void)` | 释放本库运行期状态（账号表 / 事件队列 / appDir） |
| `NebulaSetAppDir` | `char* NebulaSetAppDir(const char* dir)` | 设置应用目录 |
| `NebulaGetAppDir` | `char* NebulaGetAppDir(void)` | 读取已设置的应用目录（信封 `data` 为字符串） |
| `NebulaDicRunTimeout` | `char* NebulaDicRunTimeout(const char* path, const char* content, const char* trigger, long long timeoutMs)` | 带超时执行；信封 `data` 为 `{"output","timedOut","fellBack"}` |
| `NebulaDicRunPrivate` | `char* NebulaDicRunPrivate(const char* path, const char* content, const char* trigger)` | 内部触发执行（真实现，新建局部变量表、共享实例根，执行 `[内部]触发词`，⇒ `runner::dic_run_private`） |
| `NebulaDicRunEvent` | `char* NebulaDicRunEvent(const char* path, const char* content, const char* event, const char* trigger)` | 特殊事件触发（等价 `DicRunEvent`） |
| `NebulaInjectFunc` | `char* NebulaInjectFunc(const char* name, unsigned int l, bool unlimited, NebulaHostFunc func)` | 注入由宿主实现的全局字典函数（见下「宿主函数注入」） |
| `NebulaRemoveFunc` | `char* NebulaRemoveFunc(const char* name)` | 注销宿主注入的函数（未注入时空操作） |

## 宿主函数注入

手机端等宿主可把依赖端侧能力的函数（`设备信息`/`设备电量`/`发送通知`/`执行DEX`/
`Shizuku检查`/`Shizuku执行` 等）注入引擎——引擎**不再内置**这些函数，实现体由宿主回调承载。

```c
// 宿主函数实现：入参为函数名与参数 JSON 数组；返回值须用 C malloc 分配（引擎读取后 free）。
// 返回文本按信封解释：{"ok":true,"data":...} / {"ok":false,"error":"..."}；其余文本按普通字符串结果。
typedef char* (*NebulaHostFunc)(const char* name, const char* args_json);

char* r = NebulaInjectFunc("设备电量", 0, false, myBatteryFunc);   // $设备电量$（最多 0 个参数）
// ...
r = NebulaRemoveFunc("设备电量");                              // 生命周期结束时注销
```

- 注入对**所有**词库生效；同名覆盖先前注入；`NebulaClose` 会回收本库注入的全部函数。
- `l` 为**最多参数个数**，`unlimited` 为无上限开关（为真时不校验参数个数）。
- 引擎**不**拥有回调返回的内存以外的任何宿主资源，也不跨 FFI 边界传递 Rust 闭包。

## C 调用示例

```c
#include <stdio.h>
#include <stdlib.h>

extern char *NebulaInit(const char *cfgJSON);
extern char *NebulaVersion(void);
extern char *NebulaDicRun(const char *path, const char *content, const char *trigger);
extern char *NebulaSandboxScan(const char *content);
extern void  NebulaFreeString(char *s);

int main(void) {
    // 1) 初始化（botsRoot/lnDir/debug 可选）
    char *r = NebulaInit("{\"botsRoot\":\".\",\"lnDir\":\".\",\"debug\":false}");
    printf("init: %s\n", r);
    NebulaFreeString(r);

    // 2) 版本
    r = NebulaVersion();
    printf("version: %s\n", r);            // {"ok":true,"data":"0.1.0"}
    NebulaFreeString(r);

    // 3) run_dic（content 为空时按 path 处理；此处直接传源码）
    const char *src = "名字:世界\n\n[f]main\n你好，%名字%！";
    r = NebulaDicRun("test.n", src, "main");
    printf("dicRun: %s\n", r);             // {"ok":true,"data":"你好，世界！"}
    NebulaFreeString(r);

    // 4) 沙箱扫描高危函数
    r = NebulaSandboxScan("$设置工作目录 x$");
    printf("scan: %s\n", r);               // {"ok":true,"data":["set_cwd"]}
    NebulaFreeString(r);
    return 0;
}
```

## 未实现项（`// TODO(port)` 语义）

无法等价实现者保留同名导出并返回 `{"ok":false,"error":"...：暂未实现（原因）"}`：

- **机器人相关**（`NebulaBotStart` / `NebulaBotSetExtraDic` / `NebulaBotRecall` / `NebulaBotReply` 返回错误；
  `NebulaBotStop` / `NebulaBotStopAll` / `NebulaBotRemove` 幂等空操作；
  `NebulaBotOnline` / `NebulaBotRunning` 恒 `false`）：机器人能力由词库库（`QQ官方机器人` 等）实现，
  未链接进本 SDK。
- **`NebulaRunCompiled`**：Rust 引擎未导出 `BuildValue` 反序列化入口，无法从字节恢复编译产物。
- **`NebulaAccountStats`**：仅返回账号配置快照（`cores`/`vipExpire`），`active`/`percent` 恒为 0——
  Rust 引擎未导出「按账号路径反推 + 词库执行钩子」，无法做并发令牌与耗时归集。
- **`NebulaPollEvent`**：本 SDK 未链接机器人能力，事件队列恒空。

已实现（历史里程碑）：

- **`NebulaCloudServe`**（网站词库公开访问）：见 `nebula::webdic::serve_content`
  ——按宿主下发的访问数据与正文执行 `.wn`/`.n`，返回 `{"status","headers","body"}`。
- **`NebulaDicReadInfo`**：运行 `[函数]词库信息` 后读取名称/描述/价格；
  未定义该函数或价格非法时返回错误。
- **账号目录布局**：`NebulaInit` 下发的 `accountLayout` + `botsRoot` 经 `nebula::layout` 生效——
  词库编译缓存收敛到 `<账号>/<私有>/.dic_cache`、账号库落到 `<账号>/<数据库目录>`、
  `$引入` 只解析库目录（账号私有目录内的同名库目录 / 全局 `pkg/<库名>/main.n`），不再按任意文件路径读取。
