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
   NOTE: INJECTED_CLASSES is process-global, so only one active session is
   supported in this slice. */
typedef long long (*NebulaHostMethodCallback)(void *user, const char *args_json,
                                              char *out, long long cap);

void *NebulaHostCreate(const char *cfg_json);
void NebulaHostDestroy(void *handle);
int NebulaHostRegisterMethod(void *handle, const char *class_name,
                             const char *method_name,
                             NebulaHostMethodCallback cb, void *user);
int NebulaHostCompile(void *handle, const char *path, const char *text);
char *NebulaHostRun(void *handle, const char *trigger);

const char *NebulaVersion(void);
void NebulaFreeString(char *s);

// 直接执行词库（不启动插件）。
char *NebulaDicRun(const char *path, const char *content, const char *trigger);

// 历史插件入口：未由本 SDK 导出，保留仅为旧头文件兼容。
const char *nebula_plugin_info(void);
int nebula_plugin_init(const NebulaHostApi *host);
int nebula_plugin_start(void);
int nebula_plugin_stop(void);

#ifdef __cplusplus
}
#endif

#endif
