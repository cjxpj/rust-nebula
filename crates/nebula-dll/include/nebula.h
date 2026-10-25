/*
 * Nebula 引擎 C ABI（v9）
 *
 * 两类使用方式：
 *   1. 第三方程序直接链接 nebula.dll：调用 NebulaVersion / NebulaDicRun 等；
 *   2. 动态插件：启动器加载 plugin.dll，传入 NebulaHostApi 能力表。
 *
 * 约定：
 *   - 字符串一律 UTF-8、以 NUL 结尾；
 *   - 引擎返回的字符串用 NebulaFreeString 释放；
 *   - NebulaBuf 由分配方（host.alloc）分配，消费方调用 host.free_buf 释放；
 *   - WebSocket 连接用 uint64_t 句柄表示，可从任意线程发送；
 *   - 所有可能执行不可信词库的入口都已在内部捕获 panic，不会跨 FFI 边界展开。
 */
#ifndef NEBULA_H
#define NEBULA_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define NEBULA_HOST_ABI_VERSION 9u

/* WebSocket 消息类型（与 RFC6455 opcode 对齐）。 */
#define NEBULA_WS_TEXT 0x1u
#define NEBULA_WS_BINARY 0x2u
#define NEBULA_WS_PING 0x9u
#define NEBULA_WS_PONG 0xAu

/* 一段字节（不保证以 NUL 结尾）。 */
typedef struct NebulaBuf {
    uint8_t *ptr;
    size_t len;
} NebulaBuf;

/* 控制面板 API 回调：req_json 为 UTF-8 JSON，返回 JSON 缓冲区（用 host.free_buf 释放）。 */
typedef NebulaBuf (*NebulaOpuiCallback)(void *user, const char *req_json);

/* WS 连接建立回调：返回 0 接受，非 0 立即关闭。 */
typedef int (*NebulaWsOpenCallback)(void *user, uint64_t conn, const char *req_json);

/* WS 消息回调：返回 0 继续，非 0 关闭连接。
 * 注意：PING 已由宿主自动回 Pong，插件无需再调用 ws_pong。 */
typedef int (*NebulaWsMessageCallback)(void *user, uint64_t conn, uint32_t kind,
                                       const uint8_t *data, size_t len);

/* WS 连接关闭回调。 */
typedef void (*NebulaWsCloseCallback)(void *user, uint64_t conn);

typedef struct NebulaWsCallbacks {
    NebulaWsOpenCallback on_open;
    NebulaWsMessageCallback on_message;
    NebulaWsCloseCallback on_close;
} NebulaWsCallbacks;

/* HTTP 响应：content_type / body 由插件用 host.alloc 分配，宿主消费后释放。 */
typedef struct NebulaHttpResponse {
    uint16_t status;
    NebulaBuf content_type;
    NebulaBuf body;
} NebulaHttpResponse;

/* HTTP 请求回调：query_json / headers_json 为 JSON 对象，body/body_len 为原始请求体。 */
typedef NebulaHttpResponse (*NebulaHttpCallback)(void *user, const char *method, const char *path,
                                                 const char *query_json, const char *headers_json,
                                                 const char *remote_addr, const uint8_t *body,
                                                 size_t body_len);

/* runtime_bus 广播订阅回调。 */
typedef void (*NebulaRuntimeBusSubscriber)(void *user, const char *type_name,
                                           const char *data_json);

/* 字典函数回调：args_json 为 JSON 数组（不含函数名），返回 JSON 信封。 */
typedef NebulaBuf (*NebulaDicFuncCallback)(void *user, const char *args_json);

/* 服务器对象方法回调。 */
typedef NebulaBuf (*NebulaObjectMethodCallback)(void *user, const char *addr,
                                                const char *args_json);

/* 内嵌资源释放钩子。 */
typedef void (*NebulaAssetReleaser)(void *user, const char *embedded, const char *dest);

/* FRP 隧道应用钩子。 */
typedef void (*NebulaFrpApplyHook)(void *user, const char *addr, int open,
                                   const char *server_addr, const char *token, int debug);

typedef struct NebulaHostApi {
    uint32_t abi_version;
    uint8_t *(*alloc)(size_t len);
    void (*free_buf)(NebulaBuf buf);
    void (*log)(int level, const char *msg); /* 0=info 1=warn 2=error */
    int (*app_dir)(NebulaBuf *out);
    int (*register_opui_api)(const char *types_json, NebulaOpuiCallback cb, void *user);
    int (*register_plugin)(const char *info_json);
    int (*compile_dic)(const char *path, NebulaBuf *out);

    /* ---- v2：WebSocket 句柄 ---- */
    int (*register_ws)(const char *path, NebulaWsCallbacks cb, void *user);
    int (*ws_send_text)(uint64_t conn, const char *text);
    int (*ws_send_binary)(uint64_t conn, const uint8_t *data, size_t len);
    int (*ws_ping)(uint64_t conn);
    int (*ws_pong)(uint64_t conn, const uint8_t *data, size_t len);
    int (*ws_close)(uint64_t conn);

    /* ---- v3：HTTP 路由 ---- */
    int (*register_http_route)(const char *method, const char *path, NebulaHttpCallback cb,
                               void *user);

    /* ---- v4：runtime_bus ---- */
    uint64_t (*runtime_bus_subscribe)(NebulaRuntimeBusSubscriber cb, void *user);
    void (*runtime_bus_unsubscribe)(uint64_t id);
    void (*runtime_bus_broadcast)(const char *type_name, const char *data_json);
    int (*runtime_bus_emit)(const char *event, const char *data_json, NebulaBuf *out);
    void (*runtime_bus_add_client)(const char *id, const char *ip);
    void (*runtime_bus_remove_client)(const char *id);
    int (*runtime_bus_clients)(NebulaBuf *out);

    /* ---- v5：内置插件安装（当前支持 "opui"） ---- */
    int (*install_builtin)(const char *name);

    /* ---- v6：funcs ---- */
    int (*register_dic_func)(const char *name, uint32_t l, int unlimited,
                             NebulaDicFuncCallback cb, void *user);
    void (*unregister_dic_func)(const char *name);
    int (*list_dic_funcs)(NebulaBuf *out);
    int (*call_dic_func)(const char *name, const char *args_json, NebulaBuf *out);
    int (*register_plugin_var)(const char *key, NebulaDicFuncCallback cb, void *user);
    int (*register_object_method)(const char *name, NebulaObjectMethodCallback cb, void *user);

    /* ---- v6：httpd ---- */
    int (*httpd_servers)(NebulaBuf *out);
    int (*httpd_get)(const char *addr, NebulaBuf *out);
    int (*httpd_core)(NebulaBuf *out);
    void (*httpd_set_core)(const char *addr);
    int (*httpd_close)(const char *addr);
    int (*httpd_cors_enabled)(void);
    void (*httpd_set_cors)(int on);
    int (*httpd_webui_url)(const char *addr, const char *path, NebulaBuf *out);
    void (*httpd_set_quick_token)(const char *token);
    void (*httpd_apply_frp)(const char *addr, int open, const char *server_addr,
                            const char *token, int debug);
    void (*httpd_set_asset_releaser)(NebulaAssetReleaser cb, void *user);
    void (*httpd_set_frp_apply_hook)(NebulaFrpApplyHook cb, void *user);
    int (*httpd_take_response_headers)(NebulaBuf *out);
    int (*httpd_take_response_status)(void);

    /* ---- v7：runtime_bus 定时任务 ---- */
    int (*runtime_bus_tasks)(NebulaBuf *out);
    int (*runtime_bus_add_task)(const char *dic, const char *trigger, const char *interval,
                                int once, int run_at_start, int async_exec, NebulaBuf *out);
    int (*runtime_bus_remove_task)(const char *id, NebulaBuf *out);
    int (*runtime_bus_set_task_enabled)(const char *id, int on, NebulaBuf *out);
    int (*runtime_bus_run_task)(const char *id, NebulaBuf *out);

    /* ---- v8：词库编译缓存 / 线程变量 ---- */
    int (*imports_dic_cache)(NebulaBuf *out);
    int (*imports_remove_dic_cache)(const char *name, NebulaBuf *out);
    int (*imports_clear_dic_cache)(NebulaBuf *out);
    int (*thread_vars)(NebulaBuf *out);
    int (*thread_var_set)(const char *key, const char *value, NebulaBuf *out);
    int (*thread_var_del)(const char *key, NebulaBuf *out);
    int (*thread_vars_clear)(NebulaBuf *out);

    /* ---- v9：词库调试执行 ---- */
    int (*dic_debug_exec)(const char *req_json, NebulaBuf *out);
    int (*dic_web_debug)(const char *req_json, NebulaBuf *out);
    int (*sandbox_scan)(const char *text, NebulaBuf *out);
} NebulaHostApi;

/* ===================== 引擎（nebula.dll） ===================== */
/* 引擎 DLL 只提供词库引擎能力；宿主生命周期（NebulaHost*）在 nebula_host.dll 中，
   属于启动器运行时，不随引擎包分发。 */

const char *NebulaVersion(void);
void NebulaFreeString(char *s);

/* 宿主生命周期（nebula_host.dll；启动器使用）。cfg_json 形如 {"dataDir":"...","logDir":"","debug":false}。 */
const NebulaHostApi *NebulaHostApi(void);
char *NebulaHostCreate(const char *cfg_json);
char *NebulaHostRun(void);
char *NebulaHostStop(void);
int NebulaHostServing(void);

/* 直接执行词库（不启动插件）。返回值用 NebulaFreeString 释放。 */
char *NebulaDicRun(const char *path, const char *content, const char *trigger);

/* ===================== 动态插件（plugin.dll） ===================== */

const char *nebula_plugin_info(void);              /* 静态驻留 JSON */
int nebula_plugin_init(const NebulaHostApi *host); /* 0 = 成功 */
int nebula_plugin_start(void);
int nebula_plugin_stop(void);

#ifdef __cplusplus
}
#endif

#endif /* NEBULA_H */
