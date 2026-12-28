/* Nebula C ABI 最小宿主示例：
 * NebulaInit -> NebulaAbiInfo -> NebulaHostCreate -> 注册 消息.发送 ->
 * NebulaHostCompile -> NebulaHostRunResult / DispatchResult（成功 / 事件 / 错误 / try） ->
 * Destroy -> Close。
 *
 * 只包含 include/nebula.h，不依赖任何内部头文件。
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "nebula.h"

/* 宿主业务能力：消息.发送。返回 snprintf 式完整长度；放不下时由引擎报显式溢出。 */
static long long send_message(void *user, const char *args_json, char *out, long long cap)
{
    (void)user;
    if (cap <= 0) {
        return NEBULA_HOST_CB_FAIL;
    }
    /* 参数里出现「触发失败」时返回 -1（旧语义：语言侧得到空串）。 */
    if (args_json && strstr(args_json, "触发失败") != NULL) {
        out[0] = '\0';
        return NEBULA_HOST_CB_FAIL;
    }
    int need = snprintf(out, (size_t)cap, "已发送:%s", args_json ? args_json : "");
    if (need < 0) {
        return NEBULA_HOST_CB_FAIL;
    }
    return (long long)need;
}

/* 打印一行带标签的返回文本（不释放）。 */
static void show(const char *label, const char *raw)
{
    printf("[%s] %s\n", label, raw ? raw : "(null)");
}

/* 断言文本包含 needle，并打印结果；释放 raw。 */
static int check_and_free(const char *label, char *raw, const char *needle)
{
    show(label, raw);
    int ok = (raw != NULL && strstr(raw, needle) != NULL);
    if (!ok) {
        fprintf(stderr, "断言失败：%s 应包含 %s\n", label, needle);
    }
    if (raw) {
        NebulaFreeString(raw);
    }
    return ok;
}

static char *read_file(const char *path)
{
    FILE *f = fopen(path, "rb");
    if (!f) {
        fprintf(stderr, "无法打开词库脚本：%s\n", path);
        return NULL;
    }
    fseek(f, 0, SEEK_END);
    long len = ftell(f);
    fseek(f, 0, SEEK_SET);
    if (len < 0) {
        fclose(f);
        return NULL;
    }
    char *buf = (char *)malloc((size_t)len + 1);
    if (!buf) {
        fclose(f);
        return NULL;
    }
    size_t n = fread(buf, 1, (size_t)len, f);
    buf[n] = '\0';
    fclose(f);
    return buf;
}

int main(int argc, char **argv)
{
    const char *script_path = (argc > 1) ? argv[1] : "script.n";
    int ok = 1;

    /* 1) 版本握手：先确认 ABI 版本再使用新符号。 */
    {
        char *abi = NebulaAbiInfo();
        show("abi", abi);
        if (!abi || strstr(abi, "\"abiVersion\"") == NULL ||
            strstr(abi, "\"hostAbiVersion\"") == NULL) {
            fprintf(stderr, "断言失败：AbiInfo 缺少版本字段\n");
            ok = 0;
        }
        if (abi) {
            NebulaFreeString(abi);
        }
    }

    /* 2) 引擎初始化（幂等；空配置即可）。 */
    ok &= check_and_free("init", NebulaInit("{\"debug\":false}"), "\"ok\":true");

    /* 3) 创建宿主会话并注册业务能力 消息.发送。 */
    void *h = NebulaHostCreate("{\"outCap\":65536}");
    if (!h) {
        fprintf(stderr, "NebulaHostCreate 失败\n");
        return 2;
    }
    if (NebulaHostRegisterMethod(h, "消息", "发送", send_message, NULL) != 1) {
        fprintf(stderr, "NebulaHostRegisterMethod 失败\n");
        NebulaHostDestroy(h);
        return 2;
    }

    /* 4) 编译脚本并检查诊断。 */
    char *src = read_file(script_path);
    if (!src) {
        NebulaHostDestroy(h);
        NebulaClose();
        return 2;
    }
    int compiled = NebulaHostCompile(h, script_path, src);
    free(src);
    {
        char *diag = NebulaHostDiagnostics(h);
        show("diagnostics", diag);
        if (diag && strstr(diag, "\"level\":\"error\"") != NULL) {
            fprintf(stderr, "断言失败：脚本存在 error 诊断\n");
            ok = 0;
        }
        if (diag) {
            NebulaFreeString(diag);
        }
    }
    if (compiled != 1 || !ok) {
        NebulaHostDestroy(h);
        NebulaClose();
        return 1;
    }

    /* 5) 成功路径：$消息.发送 客户 "订单已发货"$。 */
    ok &= check_and_free("run main ok", NebulaHostRunResult(h, "main"), "\"ok\":true");
    ok &= check_and_free("run main sent", NebulaHostRunResult(h, "main"), "已发送");

    /* 6) 事件分发：payload 键值直接注入事件帧（%客户% / %订单号%）。 */
    ok &= check_and_free(
        "dispatch",
        NebulaHostDispatchResult(h, "订单更新", "{\"客户\":\"李四\",\"订单号\":\"A100\"}"),
        "事件已处理A100");

    /* 7) 错误路径：脚本未捕获错误 → 结构化 error_info。 */
    ok &= check_and_free("run error", NebulaHostRunResult(h, "失败"), "\"error_info\"");

    /* 8) 脚本 try 捕获后继续执行 → 整次调用仍是 ok。 */
    ok &= check_and_free("run caught", NebulaHostRunResult(h, "捕获"), "已捕获");

    /* 9) 旧符号仍可用（返回裸输出文本）。 */
    ok &= check_and_free("legacy run", NebulaHostRun(h, "main"), "已发送");

    NebulaHostDestroy(h);
    check_and_free("close", NebulaClose(), "\"ok\":true");

    if (!ok) {
        fprintf(stderr, "c-minimal 冒烟测试失败\n");
        return 1;
    }
    printf("c-minimal OK\n");
    return 0;
}
