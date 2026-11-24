#ifndef NEBULA_H
#define NEBULA_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* v10 adds NebulaHost* session symbols; v9 exports are unchanged. */
#define NEBULA_HOST_ABI_VERSION 10u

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

// 历史：原生插件宿主回调表。当前 SDK 不再加载插件，仅保留 ABI 声明。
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

// 本 SDK 只导出语言引擎符号；宿主生命周期（NebulaHost*）与面板自动化
// 属于 nebula-launcher 应用，不在本动态库中。

/* ---- v10: host session (opaque handle + object-method injection) ---- */
/* Callback writes UTF-8 into out (cap bytes, NUL included) and returns the
   number of bytes written, or -1 on failure. No ownership crosses the boundary.
   Registering the same class twice merges methods (same name overwrites).
   Destroy() just drops the handle: classes live inside the session and never
   touch global tables, so two sessions can register the same class name.
   A class emptied by NebulaHostUnregisterMethod is dropped the same way.
   NOTE: the session scope is thread-local; Compile() and Run() must be called
   on the same thread, and session compiles bypass the compile cache.
   Call one handle from one thread at a time (no internal locking).
   RETURN CONVENTION: these symbols do NOT use the {"ok":...} JSON envelope.
   NebulaHostCreate -> opaque handle (NULL on failure)
   NebulaHostRegisterMethod / NebulaHostUnregisterMethod / NebulaHostCompile
                    -> 1 on success, -1 on failure
   NebulaHostRun -> char* owned by this library (free with NebulaFreeString),
                    NULL when the handle is invalid or nothing was compiled
   NebulaHostDispatch -> char* event output (free with NebulaFreeString);
                    NULL on bad handle / empty event / payload that is not a JSON object
   NebulaHostEventTriggers -> char* JSON string array (free with NebulaFreeString)
   NebulaHostDiagnostics / NebulaHostPluginDiagnostics -> char* JSON array owned by
                    this library (free with NebulaFreeString)
   NebulaHostListPlugins -> char* JSON array [{id,path,entries,events}]
                    (free with NebulaFreeString)
   NebulaHostRunPlugin / NebulaHostDispatchPlugin -> char* output (free with
                    NebulaFreeString), NULL when the plugin id is unknown
   NebulaHostEpoch -> registry generation (load/unload/reload each +1), -1 on a bad handle */
typedef long long (*NebulaHostMethodCallback)(void *user, const char *args_json,
                                              char *out, long long cap);

/* cfg_json: {"outCap": <bytes>} sets the callback result buffer (default 64 KiB,
   clamped to [1 KiB, 16 MiB]); other keys are reserved for later phases. */
void *NebulaHostCreate(const char *cfg_json);
void NebulaHostDestroy(void *handle);
int NebulaHostRegisterMethod(void *handle, const char *class_name,
                             const char *method_name,
                             NebulaHostMethodCallback cb, void *user);
int NebulaHostUnregisterMethod(void *handle, const char *class_name,
                               const char *method_name);
int NebulaHostCompile(void *handle, const char *path, const char *text);
char *NebulaHostRun(void *handle, const char *trigger);
char *NebulaHostDispatch(void *handle, const char *event, const char *payload_json);
char *NebulaHostEventTriggers(void *handle);
char *NebulaHostDiagnostics(void *handle);

/* Plugin registry. The host scans its own wordlib root and passes the source text;
   `path` is only used for relative imports and error locations. Loading the same
   id twice replaces the previous plugin (hot reload). Load success (1) only means
   "compiled" - check NebulaHostPluginDiagnostics before trusting it. */
int NebulaHostLoadPlugin(void *handle, const char *id, const char *path,
                         const char *text);
int NebulaHostUnloadPlugin(void *handle, const char *id);
int NebulaHostReloadPlugin(void *handle, const char *id, const char *text);
long long NebulaHostEpoch(void *handle);
char *NebulaHostListPlugins(void *handle);
char *NebulaHostRunPlugin(void *handle, const char *id, const char *trigger);
char *NebulaHostDispatchPlugin(void *handle, const char *id, const char *event,
                               const char *payload_json);
char *NebulaHostDispatchAll(void *handle, const char *event, const char *payload_json);
char *NebulaHostPluginDiagnostics(void *handle, const char *id);
char *NebulaHostPluginEventTriggers(void *handle, const char *id);

/* Both return memory owned by this library: free with NebulaFreeString. */
char *NebulaVersion(void);
void NebulaFreeString(char *s);

// 直接执行词库（不启动插件）。
char *NebulaDicRun(const char *path, const char *content, const char *trigger);

/* 设置应用目录：跨进程调用面板时用它定位 <appDir>/private/面板/sdk.json。
   传空串表示不设置；返回 JSON 信封。由宿主在调用 NebulaPanelCall 之前设一次。 */
char *NebulaSetAppDir(const char *dir);
/* 读回当前应用目录（JSON 信封，data 为字符串）。 */
char *NebulaGetAppDir(void);

/* 调用正在运行的星云进程：经面板 WebSocket 执行面板公开函数（加库文档 / 加文档）。
   发现文件位于 <appDir>/private/面板/sdk.json；args_json 为 JSON 数组。
   dic 目前仅作预留（面板公开函数不区分词库），传空即可。
   返回 JSON 信封，data 为函数输出文本。 */
char *NebulaCallRunning(const char *dic, const char *func, const char *args_json);
char *NebulaPanelCall(const char *func, const char *args_json);

// 历史插件入口：未由本 SDK 导出，保留仅为旧头文件兼容。
const char *nebula_plugin_info(void);
int nebula_plugin_init(const NebulaHostApi *host);
int nebula_plugin_start(void);
int nebula_plugin_stop(void);

#ifdef __cplusplus
}
#endif

#endif
