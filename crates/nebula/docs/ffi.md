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
- **JSON 信封**：除 legacy 的 `NebulaRunN` / `NebulaRunCompiled` 与 **v10 宿主会话符号**
  （`NebulaHost*`，见下）外，其余函数统一返回 `{"ok":true,"data":...}` 或
  `{"ok":false,"error":"..."}`。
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
| `NebulaCallRunning` | `char* NebulaCallRunning(const char* dic, const char* func, const char* argsJSON)` | 调用运行中星云进程执行词库函数（见「调用运行中的星云进程」） |
| `NebulaPanelCall` | `char* NebulaPanelCall(const char* func, const char* argsJSON)` | 调用运行中面板的管理面板公开函数（等价 `dic` 为空） |

### C. v10 宿主会话（`NEBULA_HOST_ABI_VERSION = 10u`）

让宿主注册「对象方法」，从而支持 `$世界.广播 你好$` 这类调用。纯新增，v9 导出未动。
设计取舍（会话隔离、宿主与引擎的分工）见本节末尾「v10 的分工边界与迁移状态」。

```c
// 回调把 UTF-8 结果写进 out（含结尾 NUL），返回写入的字节数；返回 -1 表示失败。
// 没有跨边界的内存所有权转移：Java/宿主不负责分配，引擎也不负责释放。
typedef long long (*NebulaHostMethodCallback)(void *user, const char *args_json,
                                              char *out, long long cap);

void *NebulaHostCreate(const char *cfg_json);         // {"outCap": <字节>}，其余保留
void  NebulaHostDestroy(void *handle);
int   NebulaHostRegisterMethod(void *handle, const char *class_name,
                               const char *method_name,
                               NebulaHostMethodCallback cb, void *user);
int   NebulaHostUnregisterMethod(void *handle, const char *class_name,
                                 const char *method_name);
int   NebulaHostCompile(void *handle, const char *path, const char *text);
char *NebulaHostRun(void *handle, const char *trigger); // 用 NebulaFreeString 释放
char *NebulaHostDispatch(void *handle, const char *event, const char *payload_json);
char *NebulaHostEventTriggers(void *handle);
char *NebulaHostDiagnostics(void *handle);              // JSON 数组，同上释放

/* 插件注册表：宿主自己扫目录、读文件，把源码和 path 传进来 */
int   NebulaHostLoadPlugin(void *handle, const char *id, const char *path,
                           const char *text);
int   NebulaHostUnloadPlugin(void *handle, const char *id);
int   NebulaHostReloadPlugin(void *handle, const char *id, const char *text);
long long NebulaHostEpoch(void *handle);
char *NebulaHostListPlugins(void *handle);              // [{"id","path","entries","events"}]
char *NebulaHostRunPlugin(void *handle, const char *id, const char *trigger);
char *NebulaHostDispatchPlugin(void *handle, const char *id, const char *event,
                               const char *payload_json);
char *NebulaHostDispatchAll(void *handle, const char *event, const char *payload_json);
char *NebulaHostPluginDiagnostics(void *handle, const char *id);
char *NebulaHostPluginEventTriggers(void *handle, const char *id);
```

| 符号 | 返回 | 说明 |
| -- | -- | -- |
| `NebulaHostCreate` | 不透明句柄 | 失败为空指针；`cfg_json` 的 `outCap` 决定回调缓冲（默认 64 KiB） |
| `NebulaHostDestroy` | `void` | 释放句柄；会话的类与实例只在句柄内，不写全局表 |
| `NebulaHostRegisterMethod` | `1` 成功 / `-1` 失败 | 同一类多次调用会逐次追加方法；同名覆盖实现 |
| `NebulaHostUnregisterMethod` | `1` / `-1` | 注销一个方法；类空了就整类回收。方法不存在返回 `-1` |
| `NebulaHostCompile` | `1` / `-1` | 编译主词库；每次调用都重新编译，没有缓存 |
| `NebulaHostRun` | `char*` | 运行主词库的触发词；句柄空或未编译时返回 `NULL` |
| `NebulaHostDispatch` | `char*` | 对主词库执行 `[事件]<event>`；坏 payload 返回 `NULL` |
| `NebulaHostEventTriggers` | `char*` | 主词库声明的事件名（JSON 数组，已排序去重） |
| `NebulaHostDiagnostics` | `char*` | 主词库最近一次 `Compile` 的诊断数组 |
| `NebulaHostLoadPlugin` | `1` / `-1` | 装载或**替换**插件（同名覆盖）；`1` 只代表编译完成 |
| `NebulaHostUnloadPlugin` | `1` / `-1` | 卸载插件；不存在返回 `-1` |
| `NebulaHostReloadPlugin` | `1` / `-1` | 沿用 id/path 重编新源码（热重载）；插件不存在返回 `-1` |
| `NebulaHostEpoch` | `long long` | 注册表代次：装载/卸载/重载各 +1；坏句柄 `-1` |
| `NebulaHostListPlugins` | `char*` | `[{"id","path","entries","events"}]`，按 id 排序；`entries` 是总词条数（正文 + 函数 + 事件） |
| `NebulaHostRunPlugin` | `char*` | 运行指定插件；插件不存在返回 `NULL` |
| `NebulaHostDispatchPlugin` | `char*` | 向指定插件分发事件 |
| `NebulaHostDispatchAll` | `char*` | 向**所有订了该事件**的插件分发，返回 `{"outputs":[{"id","text"}],"epoch":N}` |
| `NebulaHostPluginDiagnostics` | `char*` | 该插件装载时的诊断数组；插件不存在返回 `NULL` |
| `NebulaHostPluginEventTriggers` | `char*` | 该插件声明的事件名（JSON 数组）；插件不存在返回 `NULL` |

插件模型的边界（P1.1 切片）：

- **目录扫描与文件读取在宿主侧**：引擎不猜布局、不碰沙箱外的路径，只按 `id` 收源码。
- `path` 用于相对引入与报错定位，不必是真实存在的文件，但**应当**是插件在宿主眼里的路径。
- 同名 `id` 再装载一次就是热重载（旧词库被替换）；`[f]初始化` 的执行由引擎按词库守卫，
  不会因为重复运行而反复初始化。
- **代次 `Epoch`**：装载/卸载/重载各 +1。宿主可以用它判断「要不要重新订阅事件」，
  不要靠文件时间戳猜；文件监听本来就在宿主侧，引擎只负责按新源码重编。
- **聚合分发 `DispatchAll`**：只跑订了该事件的插件（按事件表过滤），空输出不收录。
  动作队列、取消标记、GUI 点击回调属于**宿主**（宿主方法就是 Java 回调），
  不在这个返回值里 —— 这是 FFM 与 JNI 的结构性差别，别指望 ABI 帮你排队。
- 聚合分发用 `DispatchAll`（只跑订了该事件的插件）；要指定某个插件就用 `DispatchPlugin`。
  它只返回文本，**动作队列与取消标记不在这里**——见下面「分工边界」。

`Dispatch` 的 payload 是**对象**：`{"伤害":"4.0","攻击者名":"generic"}` 会让事件体里
`%伤害%`、`%攻击者名%` 直接可用；非字符串值按 JSON 文本注入。返回的是事件体输出，
多数事件体是副作用（发命令、改方块），返回空串是正常情况。

诊断元素形如 `{"code","level","file","line","column","text"}`，`level` 为 `error` / `warn` 等。
宿主应在 `Compile` 之后立刻取一次，别等到 `Run` 才发现词库有错。

约束（P0 切片，不是 bug）：

- **返回值不是 JSON 信封**（本文件「通用约定」的例外）：`Create` 给句柄，
  `Register/Unregister/Compile` 给 `int`，`Run`/`Diagnostics` 给裸字符串（后者是 JSON 数组，
  但不是信封）。
- `out` 缓冲默认 **64 KiB**（`HOST_OUT_CAP`），可用 `NebulaHostCreate` 的
  `{"outCap": 字节}` 调大（夹在 1 KiB–16 MiB），超出仍截断。大对象应返回引用再二次取数，
  不要指望靠调大缓冲传大 JSON。
- **会话隔离**：类只在本会话的 `Compile` / `Run` 作用域内可见，多个会话可以注册同名类；
  但这两个调用必须在**同一线程**（作用域是线程局部的），且会话编译不进编译缓存
  （产物里嵌着该会话的回调闭包）。
- **同一句柄请串行调用**：引擎侧没有内部锁，并发调用同一句柄是未定义行为。
- `$世界.方法 参数$` 的实参按位置转成字符串数组（JSON），**不含方法名**；多实参形如
  `["甲","乙"]`。回调抛异常时返回 -1，引擎侧该调用结果是空串。

宿主实现参考（Java FFM，含端到端自测）：
`mc-nebula/javamc` 的 `NebulaLoadMod/src/ffm/java/nebula/neoforge/ffm/`。

## v10 的分工边界与迁移状态

| 归属 | 内容 |
| -- | -- |
| **宿主** | 目录扫描与文件读取、文件监视（热重载的“自动”）、动作队列与取消标记、GUI 点击、线程调度 |
| **引擎** | 会话与插件注册表、方法注入、编译与诊断、事件过滤与聚合（`DispatchAll`）、代次 `Epoch` |

为什么这么切：FFM 下宿主方法本身就是 Java 回调，入队、延后执行、取消都是宿主的调度策略；
搬进 ABI 等于把 Java 的线程模型在 Rust 里复制一份，还要维护两份状态同步。

**迁移状态**：Java 侧换绑（用 FFM 取代 `nebula_jni.dll`）的前提是 **JDK 22+** ——
JDK 21 的 `java.lang.foreign` 是预览特性，服务端不带 `--enable-preview` 起不来，
带了又被锁死在 21。在那之前 `nebula_jni.dll` 仍是唯一生产路径，v10 符号只在自测与灰度中验证。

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

## 调用运行中的星云进程

`NebulaCallRunning` / `NebulaPanelCall` 不启动新的引擎实例，而是连接**正在运行**的星云进程，
经面板 WebSocket 执行面板公开函数（面板在 `[广播函数]服务器启动` 里把地址与快捷登录码
写到 `<appDir>/private/面板/sdk.json`）。

```c
// 先让引擎知道运行中应用的数据目录（与运行中进程的 --runpath / DATA_ROOT 一致）。
NebulaSetAppDir("D:/nebula");

// 调用管理面板公开函数：把 pkg/外部库/文档.md 注入面板文档列表。
char* r = NebulaPanelCall("加库文档", "[\"外部库\"]");
// 等价于 NebulaCallRunning("", "加库文档", "[\"外部库\"]")
```

- `args_json` 必须是 JSON 数组；元素按文本传给目标函数。
- `dic` 目前仅作预留：面板公开函数按 `func` 名分派，不区分词库，传空即可。
- 当前支持的面板公开函数：`加库文档`（把库名登记进面板文档列表）、`加文档 路径 文件`
  （登记本地文档文件）、`加文档内容 路径 正文`（正文直接进内存，不落盘，同路径覆盖）。
- 需要运行中的进程已加载 `管理面板`，且调用方知道其数据目录；快捷登录码每次启动都会变化，
  由发现文件自动携带，不需要调用方保存。
- 运行中的面板若修改了公开文档路径，不影响 SDK 调用；`sdk_call` 走面板 WebSocket 鉴权，
  不开放给未登录的公开文档接口。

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
