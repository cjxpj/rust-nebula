# SDK 动态库（nebula.dll）

## 通用约定

- **释放**：返回的 `char*` 由本库分配，统一用 `NebulaFreeString` 释放；`NebulaHost*` 返回 `NULL` 表示失败 / 不存在。
- **JSON 信封**：除 `NebulaHost*` 外，返回 `{"ok":true,"data":…}` 或 `{"ok":false,"error":"…","error_info":{…}}`（`error_info` 对应 `ErrorValue`：类型 / 信息 / 位置 / 详情 / 堆栈 / 原因）；`data` 的类型见各函数。
- **入参宽容**：字符串参数可传 `NULL`（按空串处理），非法 UTF-8 做有损替换。
- **panic 隔离**：每个导出函数都在 `catch_unwind` 内，panic 转成 `{"ok":false,"error":"内部异常…"}`，不会跨 FFI 边界。
- **并发与线程**：全局表没有内部锁；同一 `NebulaHost*` 句柄由宿主串行调用，不同句柄可并发；`NebulaHostCompile` 与 `NebulaHostRunResult` 不再要求在创建线程上执行。宿主回调期间允许重入 `RunResult` / `DispatchResult` / `CallFunc*` 与只读查询，同一会话的写操作（注册 / 注销方法、`Compile`、插件加载 / 卸载 / 重载）会被拒绝（返回 `-1`）以防数据竞争。
- **版本握手**：`NebulaAbiInfo()` 返回引擎版本、适配版本、ABI 版本、宿主 ABI 版本、编译特性、平台与缓冲上限的 JSON；新增符号只追加，删除符号或语义收紧必须递增 ABI 版本并同步头文件 / 文档 / 契约测试。完整规范见 `crates/nebula/docs/ffi.md`。

## 生命周期与版本

| C 符号 | 签名 | 返回 / 说明 |
| --- | --- | --- |
| `NebulaInit` | `char* NebulaInit(const char* cfg_json)` | 幂等初始化，`data` 为 `{"version":"…"}` |
| `NebulaVersion` | `char* NebulaVersion(void)` | `data` 为版本号字符串 |
| `NebulaSetDebug` | `char* NebulaSetDebug(int on)` | `on` 非 0 打开调试；`data` 为 `null` |
| `NebulaClose` | `char* NebulaClose(void)` | 回收注入函数、账号表、事件队列与应用目录 |
| `NebulaSetAppDir` | `char* NebulaSetAppDir(const char* dir)` | 设置应用目录（同时作为程序目录）；空串清空 |
| `NebulaGetAppDir` | `char* NebulaGetAppDir(void)` | `data` 为当前应用目录字符串 |
| `NebulaFreeString` | `void NebulaFreeString(char* s)` | 释放本库返回的所有 `char*` |

`NebulaInit` 的 `cfg_json`（全部可选）：

| 字段 | 说明 |
| --- | --- |
| `botsRoot` | 应用数据目录（同时作为布局数据根） |
| `listen` | HTTP 服务器默认监听地址 |
| `accountLayout` | 账号目录布局：`myDicDir` / `myStoreDir` / `myCloudDir` / `databaseDir` / `botDicDir` / `privateDir` / `sitePrefix` |
| `dicCache` | 是否启用词库编译缓存，缺省 `true` |
| `debug` | 调试开关，等价于 `NebulaSetDebug` |

## 词库执行

| C 符号 | 签名 | 返回 / 说明 |
| --- | --- | --- |
| `NebulaDicRun` | `char* NebulaDicRun(const char* path, const char* content, const char* trigger)` | 编译并执行 `content`，`data` 为输出文本；`path` 只用于相对引入与报错定位 |
| `NebulaDicRunTimeout` | `char* NebulaDicRunTimeout(const char* path, const char* content, const char* trigger, long long timeout_ms)` | `data` 为 `{"output","timedOut","fellBack"}`；`timeout_ms <= 0` 不限制 |
| `NebulaDicRunPrivate` | `char* NebulaDicRunPrivate(const char* path, const char* content, const char* trigger)` | 新建局部变量表、共享实例根，执行 `[内部]触发词` |
| `NebulaDicRunEvent` | `char* NebulaDicRunEvent(const char* path, const char* content, const char* event, const char* trigger)` | 以 `trigger` 为触发词执行 `[事件]<event>`，`data` 为输出文本 |
| `NebulaDicRunWeb` | `char* NebulaDicRunWeb(const char* path, const char* content)` | 执行网页词库（`.wn`）；`content` 为空时按 `path` 读文件，`data` 为渲染后的 HTML 正文 |
| `NebulaDicReadInfo` | `char* NebulaDicReadInfo(const char* path, const char* content)` | 运行 `[函数]词库信息`，`data` 为 `{"name","desc","price"}`；价格非法时返回错误 |
| `NebulaSandboxScan` | `char* NebulaSandboxScan(const char* content)` | `data` 为命中的高危函数名数组 |
| `NebulaCloudServe` | `char* NebulaCloudServe(const char* req_json)` | 网站词库页面请求，`data` 为 `{"status","headers","body"}` |

- `NebulaDicRunTimeout` 的 `timedOut` 表示超时后已取消执行，`output` 为空；`fellBack` 表示触发词未命中、走了回退执行。
- `NebulaCloudServe` 的请求字段：`filePath` / `ext` / `content` / `webRoot` / `trigger` / `body` / `access`（`来源`、`路径`、`IP`、`Host`、`GET`、`请求头`）；响应 `headers` 的值为字符串数组。
- `NebulaDicRunWeb` 与 `NebulaDicRun` 的 `content` 语义不同：只有网页词库在 `content` 为空时回退读 `path`。

## 宿主函数注入

| C 符号 | 签名 | 返回 / 说明 |
| --- | --- | --- |
| `NebulaInjectFunc` | `char* NebulaInjectFunc(const char* name, unsigned int l, bool unlimited, NebulaHostFunc func)` | 注入（或覆盖）全局函数，对全部词库生效 |
| `NebulaRemoveFunc` | `char* NebulaRemoveFunc(const char* name)` | 注销注入的函数；未注入时为空操作 |

```c
// 入参为函数名与参数 JSON 数组；返回值须用 C malloc 分配，引擎读取后 free。
typedef char* (*NebulaHostFunc)(const char* name, const char* args_json);
```

- 回调返回文本按信封解释：`{"ok":true,"data":…}` / `{"ok":false,"error":"…"}`；其他文本按普通字符串结果。
- `l` 是**最多参数个数**，`unlimited` 为无上限开关（为真时不校验参数个数）。
- `NebulaClose` 会回收本库注入的全部函数。

## 调用运行中的面板

| C 符号 | 签名 | 返回 / 说明 |
| --- | --- | --- |
| `NebulaCallRunning` | `char* NebulaCallRunning(const char* dic, const char* func, const char* args_json)` | 经面板 WebSocket 执行词库函数，`data` 为输出文本 |
| `NebulaPanelCall` | `char* NebulaPanelCall(const char* func, const char* args_json)` | 等价于 `NebulaCallRunning("", func, args_json)` |

- 先 `NebulaSetAppDir` 指向运行中进程的数据目录；发现文件固定为 `<应用目录>/private/面板/sdk.json`（含 `url`、`key`、`dic`）。
- `args_json` 必须是 JSON 数组，元素按文本传给目标函数；`dic` 目前仅预留，面板公开函数按 `func` 名分派，传空即可。
- 当前可调用 `加文档 路径 文件`、`加文档内容 路径 正文`；快捷登录码每次启动都会变，由发现文件自动携带。

## 账号与事件

| C 符号 | 签名 | 返回 / 说明 |
| --- | --- | --- |
| `NebulaSetUserCores` | `char* NebulaSetUserCores(int cores, const char* uid)` | 下发账号并发上限（夹在 1–64），`data` 为 `null` |
| `NebulaSetUserVip` | `char* NebulaSetUserVip(long long expire, const char* uid)` | 下发会员到期时间（unix 秒），`data` 为 `null` |
| `NebulaAccountStats` | `char* NebulaAccountStats(void)` | `data` 为 `{uid:{"cores","active","percent","vipExpire"}}` |

本 SDK 未链接机器人能力，`NebulaAccountStats` 的 `active` / `percent` 恒为 0；事件统一走宿主会话的 `DispatchResult` / 回调注册模型。

## v10 宿主会话

会话把「对象方法注入 + 词库编译运行」收在一个不透明句柄里，类与实例只存在于该句柄，不写全局表。**这些符号不使用 JSON 信封**，返回约定见下表。

```c
// 回调把 UTF-8 结果写进 out（含结尾 NUL），返回写入的字节数；返回 <=0 表示空结果。
typedef long long (*NebulaHostMethodCallback)(void *user, const char *args_json,
                                              char *out, long long cap);

void *NebulaHostCreate(const char *cfg_json);   // {"outCap": 字节}，默认 64 KiB，夹在 [1 KiB, 16 MiB]
void  NebulaHostDestroy(void *handle);
```

### 方法与函数回调

| C 符号 | 返回值 | 说明 |
| --- | --- | --- |
| `NebulaHostRegisterMethod` | `1` / `-1` | 在类上注册方法；同名覆盖，重复注册会合并到同一类 |
| `NebulaHostRegisterMethodEx` | `1` / `-1` | 同注册，另用 `kinds` 标记哪些实参是词库函数（`'1'` = 是，`'0'` = 否，位次从 0 起） |
| `NebulaHostUnregisterMethod` | `1` / `-1` | 注销方法；类空了整类回收，方法不存在返回 `-1` |
| `NebulaHostCallFunc` | `char*` | 回点主词库里的函数值句柄；失败返回 `NULL` |
| `NebulaHostCallFuncPlugin` | `char*` | 在指定插件的词库里回点函数值句柄；插件 / 句柄无效返回 `NULL` |

- 方法回调收到 `args_json`（字符串数组，不含方法名）；实参按词库侧原值转字符串。
- 注册时用 `NebulaHostRegisterMethodEx` 声明为函数的位次，实参里会变成 `\u0001nebula-func:<句柄>`；宿主保存句柄后用 `NebulaHostCallFunc` 回调。
- 宿主方法返回 `\u0001nebula-obj:<类名>:<实例ID>` 时，引擎把它当作对象实例，词库侧可直接 `$对象.方法$`；实例 ID 会作为回调实参的第 0 项传入。
- 回调返回写入 `out` 的字节数（不含结尾 NUL），缓冲容量由 `outCap` 决定；超出时回调应返回所需字节数（`>= cap`）或 `-2`，引擎改为明确报错（错误信息含 `outCap` 与所需字节数），不再静默截断；返回 `-1` 时语言侧收到可 `try` 捕获的错误。

### 主词库

| C 符号 | 返回值 | 说明 |
| --- | --- | --- |
| `NebulaHostCompile` | `1` / `-1` | 编译主词库（每次重新编译，无缓存）；错误看诊断 |
| `NebulaHostRunResult` | `char*` | 结构化运行触发词，返回 `{ok,status,output,error,error_info}`；未编译或句柄无效时 `status:"invalid"` |
| `NebulaHostDispatchResult` | `char*` | 执行 `[事件]<event>` 的结构化结果；空串 payload 按空对象，事件名为空或 payload 不是 JSON 对象时 `status:"invalid"` |
| `NebulaHostEventTriggers` | `char*` | 主词库声明的事件名（JSON 字符串数组，已排序去重）；未编译返回 `NULL` |
| `NebulaHostDiagnostics` | `char*` | 最近一次编译的诊断数组 `[{"code","level","file","line","column","text"}]` |

### 插件注册表

| C 符号 | 返回值 | 说明 |
| --- | --- | --- |
| `NebulaHostLoadPlugin` | `1` / `-1` | 按 `id` 装载或替换插件（`id` / `path` 不能为空）；`1` 只代表编译完成 |
| `NebulaHostUnloadPlugin` | `1` / `-1` | 卸载插件；不存在返回 `-1` |
| `NebulaHostReloadPlugin` | `1` / `-1` | 沿用 `id` / `path` 重编新源码（热重载）；插件不存在返回 `-1` |
| `NebulaHostEpoch` | `long long` | 注册表代次：装载 / 卸载 / 重载各 +1；坏句柄返回 `-1` |
| `NebulaHostListPlugins` | `char*` | `[{"id","path","entries","events"}]`，按 `id` 排序 |
| `NebulaHostRunPluginResult` | `char*` | 运行插件触发词的结构化结果；插件不存在时 `status:"invalid"` |
| `NebulaHostRunSection` | `char*` | 运行插件指定段（如 `[指令]`）的触发器，`payload_json` 键值注入帧变量；段名或触发词为空返回 `NULL` |
| `NebulaHostDispatchPluginResult` | `char*` | 向指定插件分发事件的结构化结果 |
| `NebulaHostDispatchAll` | `char*` | 向所有**声明了该事件**的插件分发，返回 `{"outputs":[{"id","text"}],"epoch":N}`，空输出不收录 |
| `NebulaHostPluginDiagnostics` | `char*` | 该插件装载时的诊断数组；插件不存在返回 `NULL` |
| `NebulaHostPluginEventTriggers` | `char*` | 该插件声明的事件名（JSON 字符串数组）；插件不存在返回 `NULL` |

- 目录扫描与文件读取留在宿主侧：引擎只按 `id` 收源码，`path` 用于相对引入与报错定位，不必真实存在。
- `NebulaHostListPlugins` 的 `entries` 只统计插件文件自己声明的词条（不含自动并入的内置库），`events` 与 `NebulaHostPluginEventTriggers` 同源。
- 装载后应立刻查一次 `NebulaHostPluginDiagnostics`，别等运行才发现词库有错。
- 同一 `id` 再装载一次就是热重载；`[f]初始化` 由引擎按词库守卫，不会重复执行。

## C 调用示例

```c
#include "nebula.h"
#include <stdio.h>

int main(void) {
    char *r = NebulaInit("{\"botsRoot\":\".\",\"debug\":false}");
    printf("init: %s\n", r);
    NebulaFreeString(r);

    r = NebulaVersion();
    printf("version: %s\n", r);          // {"ok":true,"data":"0.1.0"}
    NebulaFreeString(r);

    const char *src = "名字:世界\n\n[f]main\n你好，%名字%！";
    r = NebulaDicRun("test.n", src, "main");
    printf("run: %s\n", r);              // {"ok":true,"data":"你好，世界！"}
    NebulaFreeString(r);

    r = NebulaSandboxScan("$设置工作目录 x$");
    printf("scan: %s\n", r);             // {"ok":true,"data":["set_cwd"]}
    NebulaFreeString(r);
    return 0;
}
```

## v11 结构化结果与多会话

- 会话级注入类表实现多会话隔离：不同 `NebulaHostCreate` 会话注册同名类互不干扰，可并发使用；不再要求进程内只有一个活跃宿主会话。
- 结构化执行结果：`NebulaHostRunPluginResult` / `NebulaHostDispatchPluginResult` 等返回 `{ok,status,output,error,error_info}`（`status` 为 `ok` / `error` / `invalid`），脚本未捕获错误可被宿主直接取得，无需解析字符串；`try` 捕获的错误仍视为成功。
- 能力声明：`NebulaHostSetMethodCaps` / `NebulaHostGetMethodCaps`（会话级）与 `NebulaSetInjectFuncCaps` / `NebulaGetInjectFuncCaps`（进程级）声明宿主方法 / 注入函数所需能力，供宿主或沙箱策略决定是否放行；宿主回调属于宿主信任域。
- 线程与重入、内存所有权矩阵、错误信封与兼容例外、生命周期与 `epoch`、平台交付约定全部以 [`docs/ffi.md`](../../../../../crates/nebula/docs/ffi.md) 为准。
