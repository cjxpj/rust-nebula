# Nebula C ABI 规范

本文是 `nebula` crate 的 **C ABI 规范**（`crates/nebula/include/nebula.h`、`src/api/ffi.rs`、`src/api/sdk/`）。
规范与头文件、实现由契约测试（`src/api/sdk/contract_tests.rs`）守护；修改任一处必须同步另外两处。

- 作用域：本动态库只提供语言引擎与宿主会话能力。宿主生命周期、面板自动化、`start.n` 编排属于
  `nebula-launcher` 应用，不在本库中。
- 语言语义见 [semantics.md](semantics.md)；错误对象（`ErrorValue`）字段契约以语言层为准。

## 1. 版本与能力握手

### 1.1 版本常量

| 常量 | 当前值 | 含义 |
| --- | --- | --- |
| `NEBULA_ABI_VERSION` | `11` | **整体 C ABI 版本**：导出符号集合、返回形态与语义的总版本 |
| `NEBULA_HOST_ABI_VERSION` | `10` | **宿主会话符号代次**：`NebulaHost*` 会话 / 插件 / 方法回调这一组符号的兼容代次 |
| 引擎版本 | `crate::VERSION`（如 `0.12.6`） | 产物版本，随发布递增，不影响 ABI 兼容判断 |
| 词库适配号 | `crate::LIB_ADAPTER_VERSION` | 语言层库能力破坏性变更时递增，与 ABI 版本独立 |

关系：`NEBULA_ABI_VERSION` 覆盖全部导出符号，`NEBULA_HOST_ABI_VERSION` 是它的子集代次。
v11 只做**加法**（新增 `NebulaAbiInfo`、结构化 `NebulaHost*Result`、能力声明与溢出显式状态），
宿主会话符号本身未变，所以 `NEBULA_HOST_ABI_VERSION` 仍为 `10`。
宿主加载本库后必须调用 `NebulaAbiInfo()`，校验 `abiVersion >= 需要的版本` 且
`hostAbiVersion >= 需要的会话代次`。

### 1.2 `NebulaAbiInfo()`

```c
char *NebulaAbiInfo(void); /* 返回 JSON 信封，用 NebulaFreeString 释放 */
```

`data` 为对象，字段固定（只增不改）：

```json
{
  "ok": true,
  "data": {
    "engineVersion": "0.12.6",
    "adapterVersion": 7,
    "abiVersion": 11,
    "hostAbiVersion": 10,
    "symbolGenerations": ["v9", "v10", "v11"],
    "features": ["jit", "standard", "sqlite"],
    "platform": {
      "os": "windows", "arch": "x86_64", "family": "windows",
      "pointerBytes": 8, "endian": "little"
    },
    "bufferLimits": {
      "callbackOutCapDefault": 65536,
      "callbackOutCapMin": 1024,
      "callbackOutCapMax": 16777216
    }
  }
}
```

- `features` 按固定顺序列出当前构建启用的 Cargo 特性（`jit` / `full` / `standard` / `pinyin` /
  `dns` / `mongodb` / `redis` / `markdown` / `notify` / `mysql` / `sqlite` / `image` / `html` /
  `ui` / `http-client` / `fuzz-support`）；未启用时为空数组。
- `symbolGenerations` 列出已支持的符号代次；宿主据此判断旧年代符号是否可链接。

### 1.3 符号演进规则（只增不改）

1. **只增不改**导出符号：不得删除既有符号、不得改变其调用约定 / 参数类型 / 返回形态 / 语义。
2. 结构体（`NebulaBuf`、`NebulaHostApi` 等）布局变化、符号删除或语义收紧必须递增
   `NEBULA_ABI_VERSION`，并同时递增对应子代次（如 `NEBULA_HOST_ABI_VERSION`）。
3. 旧符号在被替代后至少保留一个次版本的弃用期，并在本文件符号表与头文件中标注 `deprecated`；
   当前唯一弃用项是 `NebulaPollEvent`（见 §2）。
4. 新增符号只追加：优先提供新名字（如 `NebulaHostRunResult`），不要改旧符号签名。
5. CI 校验：契约测试检查头文件与本文中的版本常量、全部关键导出符号、`error_info` 与弃用标注；
   头文件、文档、实现三者不一致即失败。

## 2. 符号表与类型映射

### 2.1 调用约定与通用类型

- 全部导出符号使用 `extern "C"` 调用约定；C++ 侧以 `extern "C"` 包含 `nebula.h`。
- 字符串：UTF-8，NUL 结尾。`const char*` 入参遇 `NULL` 视为空串；非法 UTF-8 做有损替换
  （U+FFFD），不报错、不 panic。
- 整数：`int` = C `int`（32 位状态码，`1` / `-1`），`long long` = 64 位（超时毫秒、代次、回调长度），
  `uint64_t` = 连接 / 函数值句柄。布尔入参使用 C `bool`（`<stdbool.h>`）。
- 句柄：`void*` 为不透明宿主会话句柄（`NebulaHostCreate` 分配）；`uint64_t` 为连接 / 函数值句柄；
  所有句柄仅在对应对象存活期间有效，禁止伪造或复用已释放句柄。
- 每个导出函数都以 `catch_unwind` 隔离 panic，panic 不会跨 FFI 边界；非结构化符号转为错误信封
  `{"ok":false,"error":"内部异常：panic 已被捕获","error_info":{...}}`，结构化符号转为
  `status:"error"` 的结果。

返回形态总览：

| 形态 | 使用符号 | 释放 / 判错 |
| --- | --- | --- |
| JSON 信封 `{"ok":true,"data":...}` / `{"ok":false,"error":"...","error_info":{...}}` | 非会话的基础符号（`NebulaInit`、`NebulaVersion`、`NebulaDicRun*`、`NebulaAbiInfo`、`NebulaInjectFunc` 等） | `char*` 用 `NebulaFreeString`；解析 `ok` |
| 结构化结果 `{"ok","status","output","error","error_info"}` | v11 `NebulaHost*Result` | `char*` 用 `NebulaFreeString`；始终非空 |
| 裸 `char*` / `NULL` | v10/v11 旧宿主会话符号（`NebulaHostRun`、`NebulaHostDispatch*` 等） | `char*` 用 `NebulaFreeString`；`NULL` 表示失败 / 不存在 |
| `int` 状态 `1` / `-1` | `NebulaHostRegisterMethod*`、`Compile`、`Load/Unload/ReloadPlugin`、`SetMethodCaps` | `1` 成功，`-1` 失败 |
| `long long` | `NebulaHostEpoch` | 坏句柄 `-1` |
| 不透明句柄 / `void` | `NebulaHostCreate` / `NebulaHostDestroy`、`NebulaFreeString` | `NULL` 表示创建失败 |
| 裸字符串（兼容例外） | `NebulaPollEvent`（已废弃，恒返回空串） | 不以信封解释 |

### 2.2 导出符号表

#### v9 基础符号（stable）

| 符号 | 签名 | 说明 |
| --- | --- | --- |
| `NebulaInit` | `char* NebulaInit(const char* cfgJSON)` | 幂等初始化引擎；配置非法返回错误信封 |
| `NebulaVersion` | `char* NebulaVersion(void)` | `data` 为引擎版本字符串 |
| `NebulaSetDebug` | `char* NebulaSetDebug(int on)` | 调试开关 |
| `NebulaClose` | `char* NebulaClose(void)` | 释放本库运行期状态（注入函数与能力、账号表、事件队列、appDir） |
| `NebulaSetAppDir` | `char* NebulaSetAppDir(const char* dir)` | 设置应用目录（空串表示不设置） |
| `NebulaGetAppDir` | `char* NebulaGetAppDir(void)` | `data` 为当前应用目录 |
| `NebulaDicRun` | `char* NebulaDicRun(const char* path, const char* content, const char* trigger)` | 执行词库；`data` 为输出文本（未捕获错误按旧行为写入输出文本，仍为 `ok:true`） |
| `NebulaDicRunTimeout` | `char* NebulaDicRunTimeout(const char* path, const char* content, const char* trigger, long long timeoutMs)` | 带超时执行；`data` 为 `{"output","timedOut","fellBack"}` |
| `NebulaDicRunPrivate` | `char* NebulaDicRunPrivate(const char* path, const char* content, const char* trigger)` | 执行 `[内部]触发词` |
| `NebulaDicRunEvent` | `char* NebulaDicRunEvent(const char* path, const char* content, const char* event, const char* trigger)` | 执行指定类别（如 `事件`）的触发词 |
| `NebulaDicReadInfo` | `char* NebulaDicReadInfo(const char* path, const char* content)` | 读取 `[函数]词库信息`；未定义 / 价格非法返回错误信封 |
| `NebulaDicRunWeb` | `char* NebulaDicRunWeb(const char* path, const char* content)` | 执行网页词库（`.wn`），`data` 为 HTML |
| `NebulaCloudServe` | `char* NebulaCloudServe(const char* reqJSON)` | 网站词库页面请求，`data` 为 `{"status","headers","body"}` |
| `NebulaSandboxScan` | `char* NebulaSandboxScan(const char* content)` | 扫描高危函数名，`data` 为字符串数组 |
| `NebulaSetUserCores` | `char* NebulaSetUserCores(int cores, const char* uid)` | 下发账号并发核数 |
| `NebulaSetUserVip` | `char* NebulaSetUserVip(long long expire, const char* uid)` | 下发账号会员到期时间 |
| `NebulaAccountStats` | `char* NebulaAccountStats(void)` | 账号配置快照（`active` / `percent` 恒为 0） |
| `NebulaPollEvent` | `char* NebulaPollEvent(void)` | **deprecated**：空实现桩，恒返回空串（非信封）；用宿主主动 `Dispatch` / 回调注册模型替代 |
| `NebulaFreeString` | `void NebulaFreeString(char* s)` | 释放本库分配的字符串；`NULL` 安全 |
| `NebulaInjectFunc` | `char* NebulaInjectFunc(const char* name, unsigned int l, bool unlimited, NebulaHostFunc func)` | 注入 / 覆盖宿主全局函数（见 §2.4） |
| `NebulaRemoveFunc` | `char* NebulaRemoveFunc(const char* name)` | 注销宿主全局函数（同时清除其能力声明） |
| `NebulaSetInjectFuncCaps` | `char* NebulaSetInjectFuncCaps(const char* name, const char* caps_json)` | v11：声明宿主全局函数能力（元数据） |
| `NebulaGetInjectFuncCaps` | `char* NebulaGetInjectFuncCaps(const char* name)` | v11：读取宿主全局函数能力数组 |
| `NebulaCallRunning` | `char* NebulaCallRunning(const char* dic, const char* func, const char* argsJSON)` | 调用运行中星云进程的面板公开函数 |
| `NebulaPanelCall` | `char* NebulaPanelCall(const char* func, const char* argsJSON)` | 等价 `NebulaCallRunning` 传空 `dic` |

#### v10 宿主会话符号（stable，返回约定为兼容例外）

| 符号 | 返回 | 说明 |
| --- | --- | --- |
| `NebulaHostCreate` | `void*` | 创建会话；`cfg_json` 支持 `{"outCap": 字节}`（默认 64 KiB，夹在 [1 KiB, 16 MiB]） |
| `NebulaHostDestroy` | `void` | 释放会话；回调执行期间调用被忽略 |
| `NebulaHostRegisterMethod` | `int` | 注册 / 覆盖对象方法；同名覆盖，同 class 追加方法 |
| `NebulaHostRegisterMethodEx` | `int` | 同注册，另以 `kinds` 标记函数值实参位次（`'1'` / `'0'`，从 0 起） |
| `NebulaHostUnregisterMethod` | `int` | 注销方法；类空了整类回收；不存在返回 `-1` |
| `NebulaHostCompile` | `int` | 编译主词库（每次重编，不进缓存）；结果看诊断 |
| `NebulaHostRun` | `char*` | 运行主词库触发词；输出文本（未捕获错误按旧行为写入文本）；坏句柄 / 未编译返回 `NULL` |
| `NebulaHostDispatch` | `char*` | 对主词库执行 `[事件]<event>`；空事件 / 非对象 payload / 坏句柄返回 `NULL` |
| `NebulaHostEventTriggers` | `char*` | 声明的事件名 JSON 数组（已排序去重）；未编译返回 `NULL` |
| `NebulaHostDiagnostics` | `char*` | 最近一次 `Compile` 诊断数组 `[{"code","level","file","line","column","text"}]` |
| `NebulaHostLoadPlugin` | `int` | 装载或替换插件（同 id 覆盖）；`1` 只代表编译完成 |
| `NebulaHostUnloadPlugin` | `int` | 卸载插件；不存在返回 `-1` |
| `NebulaHostReloadPlugin` | `int` | 沿用 id / path 重编新源码（热重载）；不存在返回 `-1` |
| `NebulaHostEpoch` | `long long` | 注册表代次：装载 / 卸载 / 重载各 +1；坏句柄 `-1` |
| `NebulaHostListPlugins` | `char*` | `[{"id","path","entries","events"}]`，按 id 排序；`entries` 只统计插件自身词条 |
| `NebulaHostRunPlugin` | `char*` | 运行指定插件触发词；不存在返回 `NULL` |
| `NebulaHostRunSection` | `char*` | 运行插件指定段（如 `[指令]`）的触发词，payload 键值注入帧变量 |
| `NebulaHostDispatchPlugin` | `char*` | 向指定插件分发事件 |
| `NebulaHostDispatchAll` | `char*` | 向所有订阅该事件的插件分发，返回 `{"outputs":[{"id","text"}],"epoch":N}` |
| `NebulaHostPluginDiagnostics` | `char*` | 该插件装载时的诊断数组；不存在返回 `NULL` |
| `NebulaHostPluginEventTriggers` | `char*` | 该插件声明的事件名 JSON 数组；不存在返回 `NULL` |
| `NebulaHostCallFunc` | `char*` | 回点主词库函数值句柄；失败返回 `NULL` |
| `NebulaHostCallFuncPlugin` | `char*` | 回点指定插件的函数值句柄；失败返回 `NULL` |

#### v11 新增符号（stable，只增不改）

| 符号 | 签名 | 说明 |
| --- | --- | --- |
| `NebulaAbiInfo` | `char* NebulaAbiInfo(void)` | 版本与能力握手（§1.2） |
| `NebulaHostRunResult` | `char* NebulaHostRunResult(void* h, const char* trigger)` | 主词库结构化结果（§4.3） |
| `NebulaHostDispatchResult` | `char* NebulaHostDispatchResult(void* h, const char* event, const char* payload_json)` | 主词库事件结构化结果 |
| `NebulaHostRunPluginResult` | `char* NebulaHostRunPluginResult(void* h, const char* id, const char* trigger)` | 插件结构化结果 |
| `NebulaHostDispatchPluginResult` | `char* NebulaHostDispatchPluginResult(void* h, const char* id, const char* event, const char* payload_json)` | 插件事件结构化结果 |
| `NebulaHostSetMethodCaps` | `int NebulaHostSetMethodCaps(void* h, const char* class_name, const char* method_name, const char* caps_json)` | 声明宿主方法能力（字符串数组，元数据） |
| `NebulaHostGetMethodCaps` | `char* NebulaHostGetMethodCaps(void* h, const char* class_name, const char* method_name)` | 读取方法能力数组；方法不存在返回 `NULL` |
| `NebulaSetInjectFuncCaps` | `char* NebulaSetInjectFuncCaps(const char* name, const char* caps_json)` | 声明宿主全局函数能力 |
| `NebulaGetInjectFuncCaps` | `char* NebulaGetInjectFuncCaps(const char* name)` | 读取宿主全局函数能力数组 |

#### Android / `full` 特性（条件导出）

| 符号 | 签名 | 说明 |
| --- | --- | --- |
| `NebulaRun` | `char* NebulaRun(const char* cfg_json)` | Android 入口：启动词库库与 HTTP 服务 |
| `NebulaGetOpuiUrl` | `char* NebulaGetOpuiUrl(void)` | 面板路径（固定 `/nebula`） |

#### 回调类型

```c
/* 宿主全局函数：返回 malloc 分配的文本（引擎读取后 free）。 */
typedef char *(*NebulaHostFunc)(const char *name, const char *args_json);

/* 宿主对象方法：args_json 为实参 JSON 数组（不含方法名）；
 * out / cap 为引擎提供的临时缓冲，返回到达 §3 的缓冲协议。
 * 对象方法若返回 "\x01nebula-obj:<类>:<实例>"，引擎会构造该类的宿主对象实例。 */
typedef long long (*NebulaHostMethodCallback)(void *user, const char *args_json,
                                              char *out, long long cap);
```

#### 未实现项（`// TODO(port)` 语义）

- `NebulaAccountStats`：仅返回账号配置快照（`cores` / `vipExpire`），`active` / `percent` 恒为 0。
- `NebulaPollEvent`：**已废弃**；本 SDK 未链接机器人能力，事件队列恒空，恒返回空串。
  保留导出仅为旧宿主可链接。

### 2.3 词库脚本侧约定

- `$类.方法 参数1 参数2$` 的实参按位置转成字符串数组作为 `args_json`（JSON 数组），**不含方法名**，
  例如 `["甲","乙"]`；对象方法把实例 ID 预置在数组最前面。
- `Dispatch` 的 payload 是 JSON **对象**：`{"伤害":"4.0","攻击者名":"generic"}` 会让事件体里
  `%伤害%` / `%攻击者名%` 直接可用；非字符串值按 JSON 文本注入。返回事件体输出，空串正常。

### 2.4 宿主函数注入

```c
typedef char* (*NebulaHostFunc)(const char* name, const char* args_json);
char* r = NebulaInjectFunc("设备电量", 0, false, myBatteryFunc); /* $设备电量$（最多 0 个参数） */
r = NebulaRemoveFunc("设备电量");
```

- `l` 为最多参数个数，`unlimited` 为无上限开关；同名覆盖先前注入；对所有词库生效。
- 返回文本按信封解释：`{"ok":true,"data":...}` 成功、`{"ok":false,"error":"..."}` 失败；
  其余文本按普通字符串结果。**宿主回调返回的 `char*` 必须由宿主用 C `malloc` 分配**，引擎读取后
  `free`；不要返回静态 / Rust 分配器内存，也不要跨分配器释放。
- `NebulaClose` 回收本库注入的全部函数及其能力声明。
- 能力声明：`NebulaSetInjectFuncCaps(name, "[\"device.info\"]")` / `NebulaGetInjectFuncCaps(name)`。

### 2.5 调用运行中的星云进程

`NebulaCallRunning` / `NebulaPanelCall` 不启动新引擎，而是经面板 WebSocket 执行面板公开函数
（面板在 `[广播函数]服务器启动` 把地址与快捷登录码写到 `<appDir>/private/面板/sdk.json`）。

```c
NebulaSetAppDir("D:/nebula");
char* r = NebulaPanelCall("加文档", "[\"外部/说明.md\",\"D:/docs/说明.md\"]");
```

- `args_json` 必须是 JSON 数组；元素按文本传给目标函数。
- 当前面板公开函数：`加文档 路径 文件`、`加文档内容 路径 正文`；`dic` 目前仅作预留，传空即可。
- 需要运行中进程已加载 `管理面板` 且调用方知道其数据目录；鉴权走面板 WebSocket，不受公开文档开关影响。

## 3. 内存所有权矩阵

| 方向 | 规则 |
| --- | --- |
| 引擎 → 宿主 `char*` | 引擎分配，宿主**必须**用 `NebulaFreeString` 释放；不得用宿主 `free()` |
| 宿主回调（`NebulaHostFunc`）→ 引擎字符串 | 宿主用 C `malloc` 分配，引擎读取后 `free`；不得用引擎分配器，也不得返回栈 / 静态 / 其他分配器内存 |
| 固定输出缓冲 `out / cap` | 引擎提供线程复用的缓冲，回调写入 UTF-8 并 NUL 结尾；所有权不转移；引擎读取 `0..written` 后即失效，回调不得保存 `out` |
| 宿主方法返回对象 / 函数句柄 | `\x01nebula-obj:<类>:<实例>` 与 `\x01nebula-func:<句柄>` 是纯文本约定，不转移所有权；句柄仅在其所属会话存活期间有效 |
| 二进制 / 大对象 | 不走 `out / cap` 扩容硬传；超过 `outCap` 返回显式溢出错误（§4.4）。后续版本提供 `NebulaHostRegisterMethodRef` / 二次取数接口（§3.1 候选） |

### 3.1 回调结果缓冲协议与溢出

`NebulaHostCreate` 的 `{"outCap": N}` 设置回调结果缓冲大小（默认 64 KiB，夹在 `[1 KiB, 16 MiB]`）。
`NebulaHostMethodCallback` 返回 `long long`，语义与 `snprintf` 一致：

| 返回值 | 含义 | 引擎行为 |
| --- | --- | --- |
| `0 .. cap-1` | 实际写入字节数（不含 NUL） | 正常，取该前缀作为结果文本 |
| `>= cap` | 结果被截断，返回完整结果**所需字节数** | 视为**显式溢出**：不再静默截断，语言层得到可 `try` 捕获的错误 |
| `-1`（`NEBULA_HOST_CB_FAIL`） | 失败（旧约定） | 兼容旧语义：语言侧结果为**空串**，不抛错 |
| `-2`（`NEBULA_HOST_CB_OVERFLOW`） | 显式溢出（所需长度未知） | 视为显式溢出错误 |

- 旧回调若仍把 `written` 夹到 `cap-1` 后返回 `cap-1`，引擎无法区分「刚好填满」与「截断」；
  新回调必须按上表返回**所需长度**或 `-2` 才能获得溢出检测。
- 溢出错误的语言可见形态：kind `运行时`，信息含 `outCap=<N>` 与所需字节数；可被 `try=错:` 捕获，
  未捕获时由结构化结果写入 `error_info`。
- 回调内可重入调用会退回临时分配缓冲（不破坏外层缓冲）；缓冲内容在回调返回后即失效。

### 3.2 大对象 / 二次取数接口（候选，尚未导出）

`NebulaHostRegisterMethodRef`（候选接口，排在后续 v12）：回调不写固定缓冲，而是返回一个宿主侧
对象引用；引擎保存引用句柄并把 `\x01nebula-ref:<句柄>` 交给脚本 / 宿主，宿主用
`NebulaHostTakeRef(h, ref_id, offset, out, cap)` 分块取数，最后 `NebulaHostReleaseRef(h, ref_id)`。
在落地前，大结果请由宿主自行分页 / 存盘，再经方法返回小令牌，由脚本二次调用取块。

## 4. 错误模型

### 4.1 统一错误信封

所有信封型符号失败时返回：

```json
{
  "ok": false,
  "error": "库存不足",
  "error_info": {
    "类型": "业务",
    "信息": "库存不足",
    "位置": "order.n:12",
    "详情": {"商品": "A1"},
    "堆栈": [{"函数": "f2", "文件": "order.n", "行号": 12}],
    "原因": {"类型": "运行时", "信息": "底层失败"}
  }
}
```

- `error` 为面向用户的文本（`ErrorValue::text()`），`error_info` 为 `ErrorValue` 的 JSON 投影：
  - `类型`（string）：错误类型，稳定词表 `运行时` / `类型` / `参数` / `权限` / `网络` / `IO` /
    `解析` / `业务` / `递归`；用户自定义类型为开放集合；
  - `信息`（string）：错误消息；
  - `位置`（string，可缺省）：`文件:行` 或调用点；
  - `详情`（object，可缺省）：结构化附加字段；
  - `堆栈`（array，可缺省）：`[{"函数","文件","行号"}]`，外层在前；
  - `原因`（object，可缺省）：嵌套的 `error_info`（错误链）。
- 纯字符串错误（无 `ErrorValue`）归一为 `error_info = {"类型":"运行时","信息": <error>}`。
- 字段只增不改；新增字段不改变既有含义。

### 4.2 旧符号兼容例外与 vN 统一计划

| 符号组 | 现行返回 | 状态 |
| --- | --- | --- |
| `NebulaHost*`（v10） | `void*` / `int` / `long long` / 裸 `char*` / `NULL` | 永久兼容冻结；错误通过 `NULL` / `-1` 表达；推荐改用 v11 结构化结果 |
| `NebulaPollEvent` | 裸空串 | **deprecated**；不纳入信封 |
| `NebulaDicRun*` 等 v9 词库执行 | `ok:true` + 输出文本（未捕获错误按旧行为写入输出文本） | 保持兼容；结构化错误改用宿主会话结果 API |
| `NebulaHost*Result`（v11） | 结构化 JSON（§4.3） | 新接入推荐路径 |

后续 vN 统一计划：新增结构化符号而非改旧符号；旧符号在弃用期后仍保留（见 §1.3），
`NebulaPollEvent` 在下一个破坏性大版本（递增 `NEBULA_ABI_VERSION` 与 `NEBULA_HOST_ABI_VERSION`）
评审移除。

### 4.3 结构化结果

`NebulaHostRunResult` / `NebulaHostDispatchResult` / `NebulaHostRunPluginResult` /
`NebulaHostDispatchPluginResult` 始终返回非空 JSON（用 `NebulaFreeString` 释放），字段固定：

| 字段 | 类型 | 含义 |
| --- | --- | --- |
| `ok` | bool | 整次调用是否成功（`true` 仅对应 `status:"ok"`） |
| `status` | string | `"ok"` 成功；`"error"` 词库未捕获错误；`"invalid"` 句柄 / 参数 / 插件无效 |
| `output` | string | 输出文本；`status:"error"` 时为旧渲染文本 `[路径]函数(line:行)：...` |
| `error` | string \| null | 可读错误文本；成功时为 `null` |
| `error_info` | object \| null | 结构化错误对象（同 §4.1）；成功时为 `null` |

- 成功：`{"ok":true,"status":"ok","output":"...","error":null,"error_info":null}`。
- 词库未捕获错误：`{"ok":false,"status":"error","output":"[path]f(line:3)：业务：库存不足","error":"业务：库存不足","error_info":{...}}`。
- 句柄无效 / 未编译 / 插件不存在 / 空事件名 / payload 非对象：
  `{"ok":false,"status":"invalid","output":"","error":"...","error_info":{"类型":"参数","信息":"..."}}`。
- `try=错:` 捕获的错误不会让整次调用失败（`status:"ok"`），错误对象仍可在脚本内使用。

### 4.4 宿主回调的错误语义

- 宿主方法回调返回 `-1`（`NEBULA_HOST_CB_FAIL`）：**兼容旧语义**，语言侧该调用结果为空串，
  不抛错、不设置 `报错`。需要向脚本表达业务失败时，建议：
  1. 在回调结果里返回业务文本（如 `{"ok":false,"error":"库存不足"}`）由脚本判断并 `$报错$` / `$抛出$`；
  2. 或返回 `-2` / `>= cap` 触发溢出错误（§3.1）；
  3. 需要抛语言错误时，由脚本显式 `$抛出 业务 信息$`，宿主在结构化结果里拿到
     `error_info.类型 = "业务"`。
- 宿主全局函数回调：返回文本按信封解释，`{"ok":false,"error":"..."}` 会让引擎侧产生
  `运行时` 错误（可被 `try` 捕获）。
- 宿主方法回调本身在 Rust / Java 侧抛异常属于宿主 bug；跨过 `extern "C"` 的 unwind 是未定义行为，
  宿主必须在回调边界内自行 `catch` 并返回 `-1` / `-2` / 错误文本。

## 5. 线程与重入契约

### 5.1 线程模型

- **句柄串行**：同一 `void*` 会话句柄必须由宿主串行调用（引擎不提供跨线程互斥锁）。
- **会话并发**：不同会话可在不同线程并发使用。注入类表（解析期）与运行期实例表都存放在
  `HostSession` 内，并通过线程局部作用域临时安装到当前线程（退出 / panic 自动恢复）；
  因此多个宿主 / 租户 / 测试可并发注册同名类而互不干扰。进程级 `INJECTED_CLASSES` 只保留内置类
  与旧 `register_injected_class` 兼容注册。
- **Compile / Run 线程**：不再要求同一线程。`NebulaHostCompile` 在调用线程安装类表完成编译后即恢复；
  编译产物中的宿主回调闭包自包含（持有本会话的 `FuncTable` / `ClassSpecs` / 回调 / `outCap`），
  `Run` / `Dispatch` / `CallFunc` 可在别的线程（只要同一句柄串行）执行。
- **并发 Run 隔离**：不同会话的并发 `Run` 各自在线程局部安装自己的宿主变量与回调缓冲，
  互不串扰；同一句柄禁止并发。
- **回调缓冲**：按线程复用（默认 64 KiB）；同一线程嵌套回调时退回临时分配，行为不变。

### 5.2 重入规则

宿主回调（`NebulaHostMethodCallback`）执行期间不持有 `FuncTable` / `ClassSpecs` 锁，引擎也不会在
回调期间持有 `&mut HostSession`：因此回调内可以安全重入以下 API（同一线程、同一会话）：

- **允许**：`NebulaHostRun` / `NebulaHostDispatch` / `NebulaHostRunPlugin` /
  `NebulaHostDispatchPlugin` / `NebulaHostDispatchAll` / `NebulaHostCallFunc*`，
  以及只读查询（`NebulaHostEpoch`、`Diagnostics`、`ListPlugins`、`EventTriggers`、
  `NebulaHostGetMethodCaps`）和 `NebulaFreeString`；
- **允许（其他句柄）**：对另一个会话句柄的任何 API 调用；
- **禁止 / 被拒绝**：回调内修改**同一**会话的 API —— `NebulaHostRegisterMethod*`、
  `NebulaHostUnregisterMethod`、`NebulaHostSetMethodCaps`、`NebulaHostCompile`、
  `NebulaHostLoadPlugin` / `UnloadPlugin` / `ReloadPlugin` 返回 `-1`；
  `NebulaHostDestroy` 被忽略（不会释放正在使用的会话）；`NebulaHostCreate` 可正常创建新会话。
- 重入深度由会话内的回调深度计数守卫；只读 / 运行 API 递归调用不会死锁，但宿主应避免无限递归
  （引擎函数调用层级上限仍生效）。
- 禁止在回调内释放 / 销毁外层调用正在使用的句柄（`NebulaHostDestroy` 被忽略但属编程错误）。

### 5.3 异步任务与事件模型

- 事件模型以**宿主主动 `Dispatch` / `DispatchAll` + 回调注册**为主；`NebulaHostDispatchAll`
  聚合所有订阅该事件的插件输出 `{"outputs":[{"id","text"}],"epoch":N}`。
- `NebulaPollEvent` 桩已废弃（§2.2）；异步任务完成回调 / 取消通知由宿主在自己调度层处理，
  引擎不维护跨会话事件队列。

## 6. 生命周期与销毁

### 6.1 引擎级

1. 宿主进程先调用 `NebulaInit(cfg)`（幂等）——或由 `NebulaHostCreate` 内部触发初始化。
2. `NebulaSetAppDir(dir)` 设置应用目录（`$引入` / 面板发现文件定位基准）。
3. 结束时调用 `NebulaClose()`：注销全部 `NebulaInjectFunc` 注入函数与其能力声明、清空账号表 /
   事件队列 / appDir。之后仍可再次 `NebulaInit`。
4. `NebulaFreeString` 只接受本库分配且尚未释放的字符串；重复释放 / 释放栈内存是未定义行为。

### 6.2 会话级

1. `NebulaHostCreate(cfg)` 创建不透明会话；失败返回 `NULL`。
2. 注册宿主方法（`RegisterMethod*`）与能力声明（`SetMethodCaps`）。
3. `NebulaHostCompile(h, path, text)` 编译主词库；随后读取 `NebulaHostDiagnostics(h)` 判断是否有
   错误（`1` 只代表编译流程完成）。
4. `NebulaHostRun*` / `NebulaHostDispatch*` / 插件 API 执行业务。
5. 插件生命周期：`LoadPlugin(id, path, text)` 装载或替换 → `Epoch` +1；`ReloadPlugin(id, text)`
   沿用 id / path 热重载 → +1；`UnloadPlugin(id)` 卸载 → +1。每次变化都递增代次，宿主据此决定
   是否重新订阅事件。
6. `NebulaHostDestroy(h)` 释放会话及其全部类、实例、插件、函数值句柄与能力声明。

与语言层库模块生命周期对齐：插件的 `[f]初始化` 由引擎按词库守卫只执行一次；`LoadPlugin` 同 id
替换等价于热重载；引擎不替宿主监视文件 / 扫目录（这些留在宿主侧）。

### 6.3 句柄失效行为

- 传入 `NULL` 或无效会话句柄：不崩溃，返回错误（`int` 接口 `-1`，`char*` 接口 `NULL`，
  结构化结果 `status:"invalid"`，`NebulaHostEpoch` 返回 `-1`）。
- 已 `NebulaHostDestroy` 的句柄再次传入是**未定义行为**（指针已悬空，引擎无法校验）；
  宿主必须保证销毁后不再使用，且销毁前确认没有回调正在执行。
- 未编译时调用 `Run*`：旧符号返回 `NULL`，结构化结果返回 `status:"invalid"`；`Dispatch*` 同理。
- 事件名为空或 payload 不是 JSON 对象：`Dispatch*` 旧符号返回 `NULL`，结构化结果返回
  `status:"invalid"`（空串 payload 按空对象处理）。

## 7. 安全与权限

- **信任域**：宿主注入的全局函数（`NebulaInjectFunc`）与对象方法（`NebulaHostRegisterMethod*`）
  属于**宿主信任域**，代码与资源由宿主进程提供；引擎沙箱（路径 / 网络限制）**不隔离宿主回调本身**，
  宿主必须自行校验脚本传入的参数并限制回调能访问的资源。
- **沙箱内调用宿主回调**：沙箱词库调用宿主方法时照常触发回调（回调是宿主能力出口），但引擎的
  沙箱策略仍会拦截语言层对文件 / 网络 / 进程等高危内置能力的访问；宿主不应在回调里绕过自己的
  权限策略。需要禁止某类脚本使用宿主能力时，由宿主按会话 / 租户选择是否注册对应方法。
- **能力声明（元数据）**：复用内置目录 `CapUse` 的能力代码词表（`fs.read` / `fs.write` /
  `fs.delete` / `fs.list` / `fs.meta` / `net.out` / `net.listen` / `proc.spawn` / `code.load` /
  `ext.load` / `env.read` / `env.write` / `clock.read` / `random.read` / `db.read` / `db.write` /
  `db.schema` / `key.use` / `ui.notify` / `ui.browser` / `clip.read` / `clip.write` /
  `task.spawn` / `sys.config` / `state.shared` / `device.info`）：
  - 宿主方法：`NebulaHostSetMethodCaps(h, class, method, "[\"db.write\"]")`，`NebulaHostGetMethodCaps`
    读回；会话级存储，随会话销毁。
  - 宿主全局函数：`NebulaSetInjectFuncCaps(name, "[\"device.info\"]")`，`NebulaGetInjectFuncCaps`
    读回；随 `NebulaRemoveFunc` / `NebulaClose` 清除。
  - 声明仅是元数据：引擎不代替宿主做资源级鉴权，宿主 / 沙箱策略（如 `capability_mode` 策略）
    可读取声明决定是否放行；未声明能力的方法视为宿主自担风险 / 纯计算。
- **旧全局注册**：`register_injected_class` / 旧 `INJECTED_CLASSES` 仅用于引擎内置注入类与兼容测试，
  不对应宿主权限模型；新宿主一律使用会话级方法注册。
- **官方扩展信任**：官方词库包与原生扩展的签名 / 信任白名单由 `O` 线（官方包分层发布，见计划 §6.3）
  负责；本 SDK 只做引擎能力边界，不承担包来源校验。原生扩展仅允许放在对应库的 `扩展/` 下，
  加载前由 `ALLOW_EXTENSIONS` / 签名策略放行。

## 8. 平台与交付

### 8.1 产物命名

| 平台 | 动态库 | 静态库（按需 `--crate-type staticlib`） |
| --- | --- | --- |
| Windows | `nebula.dll` + 导入库 | `nebula.lib` |
| Linux | `libnebula.so` | `libnebula.a` |
| macOS | `libnebula.dylib` | `libnebula.a` |
| Android | `libnebula.so`（`--features full`） | — |

```sh
# 动态库（Windows / Linux / macOS 通用）
cargo build -p nebula --lib --release
# 静态库（默认构建不产出）
cargo rustc -p nebula --release --lib --crate-type staticlib
```

`crate-type = ["rlib", "cdylib"]`：`rlib` 供启动器 / wasm / 示例等 Rust 侧复用，`cdylib` 生成动态库。

### 8.2 头文件与示例

- 头文件：`crates/nebula/include/nebula.h`（C11 / C++17 均可包含）。
- 示例目录：`examples/ffi/`（`c-minimal` / `orchestration` / `game-mod`），CI 编译并运行。
- C# / Python / Node / Java FFM 等绑定由各自包装层负责；本 ABI 只保证 **C 契约**。
  参考实现 Java FFM：`mc-nebula/javamc` 的 `NebulaLoadMod/src/ffm/java/nebula/neoforge/ffm/`。

### 8.3 最小 C 调用流程

```c
#include <stdio.h>
#include "nebula.h"

static long long send_msg(void *user, const char *args_json, char *out, long long cap) {
    const char *reply = "已发送";
    long long n = 6; /* 完整字节数（snprintf 约定） */
    long long w = n < cap - 1 ? n : cap - 1;
    for (long long i = 0; i < w; i++) out[i] = reply[i];
    out[w] = '\0';
    return n;
}

int main(void) {
    printf("%s\n", NebulaAbiInfo()); /* 读取后 NebulaFreeString 释放 */
    NebulaInit(NULL);
    void *h = NebulaHostCreate("{\"outCap\":65536}");
    NebulaHostRegisterMethod(h, "消息", "发送", send_msg, NULL);
    const char *src =
        "[f]main\n"
        "$消息.发送 客户 \"订单已发货\"$\n";
    NebulaHostCompile(h, "demo.n", src);
    char *r = NebulaHostRunResult(h, "main");
    printf("%s\n", r); /* {"ok":true,"status":"ok","output":"已发送",...} */
    NebulaFreeString(r);
    NebulaHostDestroy(h);
    NebulaClose();
    return 0;
}
```

完整可编译示例见 `examples/ffi/c-minimal/`、`examples/ffi/orchestration/`、`examples/ffi/game-mod/`。

## 9. 探测 / 调试速查

- 编译后先查诊断：`NebulaHostDiagnostics` / `NebulaHostPluginDiagnostics`。
- 插件列表与规模：`NebulaHostListPlugins`（`entries` 只统计插件自身词条）。
- 事件订阅：`NebulaHostEventTriggers` / `NebulaHostPluginEventTriggers`；聚合分发用 `DispatchAll`。
- 版本握手：`NebulaAbiInfo`；头文件与本文版本常量由契约测试同步。
