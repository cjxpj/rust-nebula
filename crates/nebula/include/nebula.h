#ifndef NEBULA_H
#define NEBULA_H

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ==========================================================================
 * 版本与能力握手（规范见 crates/nebula/docs/ffi.md）
 *
 * NEBULA_ABI_VERSION    整体 C ABI 版本：新增符号 / 语义扩展时递增；只增不改。
 * NEBULA_HOST_ABI_VERSION 宿主会话（NebulaHost*）符号代次：只在会话符号发生
 *                       不兼容变化时递增；v11 只做加法，会话符号仍为 v10。
 * 宿主加载本库后应调用 NebulaAbiInfo() 校验 abiVersion / hostAbiVersion。
 * ========================================================================== */
#define NEBULA_ABI_VERSION 11u
#define NEBULA_HOST_ABI_VERSION 10u

/* 宿主方法回调返回码（详见 NebulaHostMethodCallback 注释）。 */
#define NEBULA_HOST_CB_FAIL ((long long)-1)
#define NEBULA_HOST_CB_OVERFLOW ((long long)-2)

#define NEBULA_WS_TEXT 0x1u
#define NEBULA_WS_BINARY 0x2u
#define NEBULA_WS_PING 0x9u
#define NEBULA_WS_PONG 0xAu

typedef struct NebulaBuf {
    uint8_t *ptr;
    size_t len;
} NebulaBuf;

// 控制面板 API 回调：req_json 为 UTF-8 JSON，返回 JSON 缓冲区（用 host.free_buf 释放）。
typedef NebulaBuf (*NebulaOpuiCallback)(void *user, const char *req_json);

// WS 连接建立回调：返回 0 接受，非 0 立即关闭。
typedef int (*NebulaWsOpenCallback)(void *user, uint64_t conn, const char *req_json);

// WS 消息回调：返回 0 继续，非 0 关闭连接。
typedef int (*NebulaWsMessageCallback)(void *user, uint64_t conn, uint32_t kind,
                                       const uint8_t *data, size_t len);

// WS 连接关闭回调。
typedef void (*NebulaWsCloseCallback)(void *user, uint64_t conn);

typedef struct NebulaWsCallbacks {
    NebulaWsOpenCallback on_open;
    NebulaWsMessageCallback on_message;
    NebulaWsCloseCallback on_close;
} NebulaWsCallbacks;

typedef struct NebulaHttpResponse {
    uint16_t status;
    NebulaBuf content_type;
    NebulaBuf body;
} NebulaHttpResponse;

// HTTP 请求回调：query_json / headers_json 为 JSON 对象，body/body_len 为原始请求体。
typedef NebulaHttpResponse (*NebulaHttpCallback)(void *user, const char *method, const char *path,
                                                 const char *query_json, const char *headers_json,
                                                 const char *remote_addr, const uint8_t *body,
                                                 size_t body_len);

// runtime_bus 广播订阅回调。
typedef void (*NebulaRuntimeBusSubscriber)(void *user, const char *type_name,
                                           const char *data_json);

// 字典函数回调：args_json 为 JSON 数组（不含函数名），返回 JSON 信封。
typedef NebulaBuf (*NebulaDicFuncCallback)(void *user, const char *args_json);

// 服务器对象方法回调。
typedef NebulaBuf (*NebulaObjectMethodCallback)(void *user, const char *addr,
                                                const char *args_json);

// FRP 隧道应用钩子。
typedef void (*NebulaFrpApplyHook)(void *user, const char *addr, int open,
                                   const char *server_addr, const char *token, int debug);

// 历史：原生插件宿主回调表。当前 SDK 不再加载插件，仅保留 ABI 公告。
typedef struct NebulaHostApi {
    uint32_t abi_version;
    uint8_t *(*alloc)(size_t len);
    void (*free_buf)(NebulaBuf buf);
    void (*log)(int level, const char *msg);
    int (*app_dir)(NebulaBuf *out);
    int (*register_opui_api)(const char *types_json, NebulaOpuiCallback cb, void *user);
    int (*register_plugin)(const char *info_json);
    int (*compile_dic)(const char *path, NebulaBuf *out);

    int (*register_ws)(const char *path, NebulaWsCallbacks cb, void *user);
    int (*ws_send_text)(uint64_t conn, const char *text);
    int (*ws_send_binary)(uint64_t conn, const uint8_t *data, size_t len);
    int (*ws_ping)(uint64_t conn);
    int (*ws_pong)(uint64_t conn, const uint8_t *data, size_t len);
    int (*ws_close)(uint64_t conn);

    int (*register_http_route)(const char *method, const char *path, NebulaHttpCallback cb,
                               void *user);

    uint64_t (*runtime_bus_subscribe)(NebulaRuntimeBusSubscriber cb, void *user);
    void (*runtime_bus_unsubscribe)(uint64_t id);
    void (*runtime_bus_broadcast)(const char *type_name, const char *data_json);
    int (*runtime_bus_emit)(const char *event, const char *data_json, NebulaBuf *out);
    void (*runtime_bus_add_client)(const char *id, const char *ip);
    void (*runtime_bus_remove_client)(const char *id);
    int (*runtime_bus_clients)(NebulaBuf *out);

    int (*install_builtin)(const char *name);

    int (*register_dic_func)(const char *name, uint32_t l, int unlimited,
                             NebulaDicFuncCallback cb, void *user);
    void (*unregister_dic_func)(const char *name);
    int (*list_dic_funcs)(NebulaBuf *out);
    int (*call_dic_func)(const char *name, const char *args_json, NebulaBuf *out);
    int (*register_object_method)(const char *name, NebulaObjectMethodCallback cb, void *user);

    int (*httpd_servers)(NebulaBuf *out);
    int (*httpd_get)(const char *addr, NebulaBuf *out);
    int (*httpd_core)(NebulaBuf *out);
    void (*httpd_set_core)(const char *addr);
    int (*httpd_close)(const char *addr);
    int (*httpd_cors_enabled)(void);
    void (*httpd_set_cors)(int on);
    int (*httpd_webui_url)(const char *addr, const char *path, NebulaBuf *out);
    void (*httpd_apply_frp)(const char *addr, int open, const char *server_addr,
                            const char *token, int debug);
    void (*httpd_set_frp_apply_hook)(NebulaFrpApplyHook cb, void *user);
    int (*httpd_take_response_headers)(NebulaBuf *out);
    int (*httpd_take_response_status)(void);

    int (*runtime_bus_tasks)(NebulaBuf *out);
    int (*runtime_bus_add_task)(const char *dic, const char *trigger, const char *interval,
                                int once, int run_at_start, int async_exec, NebulaBuf *out);
    int (*runtime_bus_remove_task)(const char *id, NebulaBuf *out);
    int (*runtime_bus_set_task_enabled)(const char *id, int on, NebulaBuf *out);
    int (*runtime_bus_run_task)(const char *id, NebulaBuf *out);

    int (*imports_dic_cache)(NebulaBuf *out);
    int (*imports_remove_dic_cache)(const char *name, NebulaBuf *out);
    int (*imports_clear_dic_cache)(NebulaBuf *out);

    int (*dic_debug_exec)(const char *req_json, NebulaBuf *out);
    int (*dic_web_debug)(const char *req_json, NebulaBuf *out);
    int (*sandbox_scan)(const char *text, NebulaBuf *out);
} NebulaHostApi;

/* ---- 通用约定（完整规范见 docs/ffi.md） ----
 * - 除 v10/v11 宿主会话符号与废弃的 NebulaPollEvent 外，返回的 char* 均为 JSON 信封：
 *   成功 {"ok":true,"data":...}，失败 {"ok":false,"error":"...","error_info":{...}}。
 * - 所有返回的 char* 由本库分配，调用方必须用 NebulaFreeString 释放；NULL 入参按空串处理，
 *   非法 UTF-8 做有损替换。所有导出函数用 catch_unwind 隔离 panic。
 * - error_info 字段与 ErrorValue 一致：类型 / 信息 / 位置 / 详情 / 堆栈 / 原因。 */

/* 版本与能力握手：返回 JSON 信封，data 含 engineVersion / adapterVersion / abiVersion /
 * hostAbiVersion / symbolGenerations / features / platform / bufferLimits。 */
char *NebulaAbiInfo(void);

/* 引擎生命周期与基础查询。 */
char *NebulaInit(const char *cfgJSON);
char *NebulaVersion(void);
char *NebulaSetDebug(int on);
char *NebulaClose(void);
char *NebulaSetAppDir(const char *dir);
char *NebulaGetAppDir(void);

/* 直接执行词库（不启动插件）。 */
char *NebulaDicRun(const char *path, const char *content, const char *trigger);
char *NebulaDicRunTimeout(const char *path, const char *content, const char *trigger,
                          long long timeout_ms);
char *NebulaDicRunPrivate(const char *path, const char *content, const char *trigger);
char *NebulaDicRunEvent(const char *path, const char *content, const char *event,
                        const char *trigger);
char *NebulaDicReadInfo(const char *path, const char *content);
char *NebulaDicRunWeb(const char *path, const char *content);
char *NebulaSandboxScan(const char *content);
char *NebulaCloudServe(const char *reqJSON);

/* 账号配额与事件（NebulaPollEvent 为废弃桩，见 docs/ffi.md）。 */
char *NebulaSetUserCores(int cores, const char *uid);
char *NebulaSetUserVip(long long expire, const char *uid);
char *NebulaAccountStats(void);
/* 已废弃（v10）：本 SDK 未链接机器人能力，事件队列恒空；保留导出以兼容旧宿主。
 * 返回空串（兼容例外，非 JSON 信封）；新代码请用宿主主动 Dispatch / 回调注册模型。 */
char *NebulaPollEvent(void);

/* 宿主全局函数注入：宿主函数返回 C malloc 分配的文本，引擎读取后 free。
 * 文本按信封解释：{"ok":true,"data":...} / {"ok":false,"error":"..."}；其余按普通字符串。 */
typedef char *(*NebulaHostFunc)(const char *name, const char *args_json);
char *NebulaInjectFunc(const char *name, unsigned int l, bool unlimited, NebulaHostFunc func);
char *NebulaRemoveFunc(const char *name);
/* 能力声明（元数据，供宿主 / 沙箱策略判定；与内置目录同一套能力代码，如 "device.info"）。 */
char *NebulaSetInjectFuncCaps(const char *name, const char *caps_json);
char *NebulaGetInjectFuncCaps(const char *name);

/* 调用正在运行的星云进程：经面板 WebSocket 执行面板公开函数。
 * 发现文件位于 <appDir>/private/面板/sdk.json；args_json 为 JSON 数组；
 * dic 目前仅作预留（面板公开函数不区分词库），传空即可。 */
char *NebulaCallRunning(const char *dic, const char *func, const char *args_json);
char *NebulaPanelCall(const char *func, const char *args_json);

/* Android / full 特性入口（其它平台不导出）。 */
char *NebulaRun(const char *cfg_json);
char *NebulaGetOpuiUrl(void);

/* ==========================================================================
 * v10/v11 宿主会话（不透明句柄 + 对象方法注入 + 词库运行）
 *
 * 回调写 UTF-8 结果到 out（容量 cap，含结尾 NUL），返回值协议（snprintf 风格）：
 *   0..cap  实际写入字节数（不含 NUL）；
 *   >= cap  结果被截断，返回完整所需字节数——引擎返回显式溢出错误（不静默截断）；
 *   -1      失败（NEBULA_HOST_CB_FAIL），兼容旧语义：语言侧结果为空串；
 *   -2      显式溢出（NEBULA_HOST_CB_OVERFLOW）。
 * 没有跨边界的内存所有权转移。大对象 / 二次取数接口候选（NebulaHostRegisterMethodRef）
 * 见 docs/ffi.md §3.2，尚未导出。
 *
 * 隔离与线程：
 *   - 每个会话自己持有注入类表与运行期实例表，不写进程级全局表；多个会话可在不同线程
 *     并发注册同名类，互不干扰。
 *   - 同一句柄请串行调用（句柄表无内部锁）；Compile / Run 不再要求同一线程。
 *   - 回调期间不持 FuncTable 锁；允许重入只读 / 运行类 API（Run / Dispatch / CallFunc 等），
 *     修改会话的 API 在回调期间返回 -1 / NULL，Destroy 被忽略（不会释放正在使用的会话）。
 *
 * 返回约定（v10 兼容例外，不使用 JSON 信封）：
 *   NebulaHostCreate -> 不透明句柄（失败 NULL）
 *   Register/Unregister/Compile/Load/Unload/Reload/SetMethodCaps -> 1 成功 / -1 失败
 *   Run / Dispatch / *Plugin / RunSection / CallFunc* -> 本库分配的 char*，NULL 表示失败 / 不存在
 *   Diagnostics / EventTriggers / ListPlugins / MethodCaps -> 本库分配的 JSON 数组
 *   Epoch -> 注册表代次（装载/卸载/重载各 +1），坏句柄 -1
 * v11 新增的 NebulaHost*Result 始终返回结构化 JSON（ok / status / output / error / error_info），
 * 是推荐的宿主接入方式；旧符号继续可用。
 * ========================================================================== */
typedef long long (*NebulaHostMethodCallback)(void *user, const char *args_json,
                                              char *out, long long cap);

/* cfg_json: {"outCap": <bytes>} sets the callback result buffer (default 64 KiB,
   clamped to [1 KiB, 16 MiB]); other keys are reserved. */
void *NebulaHostCreate(const char *cfg_json);
void NebulaHostDestroy(void *handle);
int NebulaHostRegisterMethod(void *handle, const char *class_name,
                             const char *method_name,
                             NebulaHostMethodCallback cb, void *user);
/* 同注册，kinds 逐字符标记哪些实参位次是词库函数（'1' 是 / '0' 否，从 0 起）。 */
int NebulaHostRegisterMethodEx(void *handle, const char *class_name,
                               const char *method_name,
                               NebulaHostMethodCallback cb, void *user,
                               const char *kinds);
int NebulaHostUnregisterMethod(void *handle, const char *class_name,
                               const char *method_name);
/* 宿主方法能力声明（元数据）：caps_json 为能力代码字符串数组。 */
int NebulaHostSetMethodCaps(void *handle, const char *class_name,
                            const char *method_name, const char *caps_json);
char *NebulaHostGetMethodCaps(void *handle, const char *class_name,
                              const char *method_name);
int NebulaHostCompile(void *handle, const char *path, const char *text);
char *NebulaHostRun(void *handle, const char *trigger);
char *NebulaHostDispatch(void *handle, const char *event, const char *payload_json);
char *NebulaHostEventTriggers(void *handle);
char *NebulaHostDiagnostics(void *handle);

/* v11 结构化结果（始终非空 JSON；status = ok / error / invalid）。 */
char *NebulaHostRunResult(void *handle, const char *trigger);
char *NebulaHostDispatchResult(void *handle, const char *event, const char *payload_json);
char *NebulaHostRunPluginResult(void *handle, const char *id, const char *trigger);
char *NebulaHostDispatchPluginResult(void *handle, const char *id, const char *event,
                                     const char *payload_json);

/* 插件注册表。目录扫描与文件读取留在宿主侧，引擎只按 id 收源码；path 用于相对引入与
 * 报错定位。同 id 再装载即替换（热重载）；返回 1 只代表编译完成，应查诊断。 */
int NebulaHostLoadPlugin(void *handle, const char *id, const char *path,
                         const char *text);
int NebulaHostUnloadPlugin(void *handle, const char *id);
int NebulaHostReloadPlugin(void *handle, const char *id, const char *text);
long long NebulaHostEpoch(void *handle);
char *NebulaHostListPlugins(void *handle);
char *NebulaHostRunPlugin(void *handle, const char *id, const char *trigger);
char *NebulaHostRunSection(void *handle, const char *id, const char *section,
                           const char *trigger, const char *payload_json);
char *NebulaHostDispatchPlugin(void *handle, const char *id, const char *event,
                               const char *payload_json);
char *NebulaHostDispatchAll(void *handle, const char *event, const char *payload_json);
char *NebulaHostPluginDiagnostics(void *handle, const char *id);
char *NebulaHostPluginEventTriggers(void *handle, const char *id);
char *NebulaHostCallFunc(void *handle, uint64_t handle_id, const char *args_json);
char *NebulaHostCallFuncPlugin(void *handle, const char *id, uint64_t handle_id,
                               const char *args_json);

/* 释放本库返回的任意 C 字符串。 */
void NebulaFreeString(char *s);

// 历史插件入口：未由本 SDK 导出，保留仅为旧头文件兼容。
const char *nebula_plugin_info(void);
int nebula_plugin_init(const NebulaHostApi *host);
int nebula_plugin_start(void);
int nebula_plugin_stop(void);

#ifdef __cplusplus
}
#endif

#endif
