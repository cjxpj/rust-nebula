// Nebula Android JNI 桥接层（脚手架）
//
// 作用：把 Kotlin（com.nebula.Nebula）的 external fun 转发到 nebula-dll 的 C ABI。
// 导出符号（C ABI）以 `crates/nebula-dll/src/lib.rs` 为准，本文件只做 JNI 名称/编码转换，
// 不臆造引擎符号。
//
// 字符串约定：
//  - Java 侧字符串是 modified UTF-8，需用 GetStringUTFChars/NewStringUTF 转换；
//  - 若词库中包含超出 BMP 的字符（emoji 等），modified UTF-8 与标准 UTF-8 不一致，
//    更稳妥的做法是用 GetStringChars(UTF-16) + 自行编码为 UTF-8 后再喂给引擎
//    （见 README「UTF 转换」一节，脚手架先用最简 GetStringUTFChars）。
//
// TODO(port): 生产实现应：
//   1) 用 jstring_to_utf8() 显式做 UTF-16 → 标准 UTF-8 编码，避免代理对（surrogate）问题；
//   2) 每个 JNI 方法都应检查 env->ExceptionCheck() 并及时返回；
//   3) 大字符串走 GetStringCritical/ReleaseStringCritical 优化拷贝。

#include <jni.h>
#include <cstdlib>
#include <cstring>
#include <string>

// nebula-dll 导出的 C ABI（与 crates/nebula-dll/src/lib.rs 中的 #[no_mangle] 一致）
extern "C" {
char *NebulaInit(const char *cfg_json);
char *NebulaVersion(void);
// 启动编排（仅在 `--features full` 构建的库中存在）：跑 start.n、拉起 HTTP 服务、注册 /nebula 面板。
char *NebulaRun(const char *cfg_json);
char *NebulaGetOpuiUrl(void);
char *NebulaSetDebug(int on);
char *NebulaClose(void);
char *NebulaSetAppDir(const char *dir);
char *NebulaGetAppDir(void);
char *NebulaDicRun(const char *path, const char *content, const char *trigger);
char *NebulaDicRunTimeout(const char *path, const char *content, const char *trigger, long long timeout_ms);
char *NebulaDicRunPrivate(const char *path, const char *content, const char *trigger);
char *NebulaDicRunEvent(const char *path, const char *content, const char *event, const char *trigger);
char *NebulaDicRunWeb(const char *path, const char *content);
char *NebulaDicReadInfo(const char *path, const char *content);
char *NebulaSandboxScan(const char *content);
char *NebulaSetUserCores(int cores, const char *uid);
char *NebulaSetUserVip(long long expire, const char *uid);
char *NebulaAccountStats(void);
char *NebulaPollEvent(void);

// 宿主函数注入：返回值须用 C malloc 分配（引擎读取后 free），文本按 JSON 信封解释。
// l = 最多参数个数，unlimited = 无上限开关（为真时不校验参数个数）。
typedef char *(*NebulaHostFunc)(const char *name, const char *args_json);
char *NebulaInjectFunc(const char *name, unsigned int l, bool unlimited, NebulaHostFunc func);
char *NebulaRemoveFunc(const char *name);

void NebulaFreeString(char *s);
}

namespace {

// jstring → 标准 std::string（UTF-8）。空指针返回空串。
std::string jstring_to_utf8(JNIEnv *env, jstring s) {
    if (s == nullptr) {
        return std::string();
    }
    const char *chars = env->GetStringUTFChars(s, nullptr);
    if (chars == nullptr) {
        return std::string();
    }
    std::string out(chars);
    env->ReleaseStringUTFChars(s, chars);
    return out;
}

// 接收 nebula 返回的 char*（本库分配）→ jstring，并立即用 NebulaFreeString 释放。
// 引擎约定：所有返回值都必须由 NebulaFreeString 释放，宿主不得自行 free。
jstring consume_to_jstring(JNIEnv *env, char *ret) {
    jstring out = env->NewStringUTF(ret != nullptr ? ret : "");
    if (ret != nullptr) {
        NebulaFreeString(ret);
    }
    return out;
}

}  // namespace

// JNI 类名与签名：com.nebula.Nebula（Kotlin object 编译为实例方法，第二参数为 jobject）。

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_init(JNIEnv *env, jobject /*thiz*/, jstring cfg_json) {
    std::string cfg = jstring_to_utf8(env, cfg_json);
    return consume_to_jstring(env, NebulaInit(cfg.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_version(JNIEnv *env, jobject /*thiz*/) {
    return consume_to_jstring(env, NebulaVersion());
}

// 启动引擎与 HTTP 服务（跑 start.n）；cfgJson 形如 {"appDir":"...","listen":"127.0.0.1:8080"}。
extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_run(JNIEnv *env, jobject /*thiz*/, jstring cfg_json) {
    std::string cfg = jstring_to_utf8(env, cfg_json);
    return consume_to_jstring(env, NebulaRun(cfg.c_str()));
}

// 控制面板路径（信封 data 为字符串，固定 "/nebula"）。
extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_getOpuiUrl(JNIEnv *env, jobject /*thiz*/) {
    return consume_to_jstring(env, NebulaGetOpuiUrl());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setDebug(JNIEnv *env, jobject /*thiz*/, jboolean on) {
    return consume_to_jstring(env, NebulaSetDebug(on ? 1 : 0));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_close(JNIEnv *env, jobject /*thiz*/) {
    return consume_to_jstring(env, NebulaClose());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setAppDir(JNIEnv *env, jobject /*thiz*/, jstring dir) {
    std::string d = jstring_to_utf8(env, dir);
    return consume_to_jstring(env, NebulaSetAppDir(d.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_getAppDir(JNIEnv *env, jobject /*thiz*/) {
    return consume_to_jstring(env, NebulaGetAppDir());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRun(JNIEnv *env, jobject /*thiz*/, jstring path, jstring content, jstring trigger) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRun(p.c_str(), c.c_str(), t.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRunTimeout(JNIEnv *env, jobject /*thiz*/, jstring path, jstring content,
                                     jstring trigger, jlong timeout_ms) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRunTimeout(p.c_str(), c.c_str(), t.c_str(),
                                                       static_cast<long long>(timeout_ms)));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRunPrivate(JNIEnv *env, jobject /*thiz*/, jstring path, jstring content,
                                     jstring trigger) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRunPrivate(p.c_str(), c.c_str(), t.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRunEvent(JNIEnv *env, jobject /*thiz*/, jstring path, jstring content,
                                   jstring event, jstring trigger) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string e = jstring_to_utf8(env, event);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRunEvent(p.c_str(), c.c_str(), e.c_str(), t.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_webDicRun(JNIEnv *env, jobject /*thiz*/, jstring path, jstring content) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    return consume_to_jstring(env, NebulaDicRunWeb(p.c_str(), c.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicReadInfo(JNIEnv *env, jobject /*thiz*/, jstring path, jstring content) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    return consume_to_jstring(env, NebulaDicReadInfo(p.c_str(), c.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_sandboxScan(JNIEnv *env, jobject /*thiz*/, jstring content) {
    std::string c = jstring_to_utf8(env, content);
    return consume_to_jstring(env, NebulaSandboxScan(c.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setUserCores(JNIEnv *env, jobject /*thiz*/, jint cores, jstring uid) {
    std::string u = jstring_to_utf8(env, uid);
    return consume_to_jstring(env, NebulaSetUserCores(cores, u.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setUserVip(JNIEnv *env, jobject /*thiz*/, jlong expire, jstring uid) {
    std::string u = jstring_to_utf8(env, uid);
    return consume_to_jstring(env, NebulaSetUserVip(static_cast<long long>(expire), u.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_accountStats(JNIEnv *env, jobject /*thiz*/) {
    return consume_to_jstring(env, NebulaAccountStats());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_pollEvent(JNIEnv *env, jobject /*thiz*/) {
    return consume_to_jstring(env, NebulaPollEvent());
}

// ===================== 宿主函数注入（手机端能力） =====================
//
// 手机端 6 个函数（设备信息/设备电量/发送通知/执行DEX/Shizuku检查/Shizuku执行）不在引擎内实现，
// 由本桥接层经 NebulaInjectFunc 注入 `nebula_host_call` 回调，回调再转到 Kotlin/Java 的
// `hostFunc(name, argsJson): String` 执行（Java 负责真正实现与数据采集）。
//
// Kotlin `Nebula` 侧契约（返回 JSON 信封）：见 android/README「宿主函数注入」一节。

namespace {

JavaVM *g_jvm = nullptr;
jobject g_host = nullptr;  // com.nebula.Nebula 实例的全局引用（实现 hostFunc）

// 取当前线程的 JNIEnv；必要时附加当前线程（attached=true 表示需在返回后 Detach）。
JNIEnv *attach_env(bool &attached) {
    attached = false;
    if (g_jvm == nullptr) {
        return nullptr;
    }
    JNIEnv *env = nullptr;
    jint ret = g_jvm->GetEnv(reinterpret_cast<void **>(&env), JNI_VERSION_1_6);
    if (ret == JNI_EDETACHED) {
        if (g_jvm->AttachCurrentThread(&env, nullptr) != JNI_OK) {
            return nullptr;
        }
        attached = true;
    }
    return env;
}

}  // namespace

// 宿主函数 trampoline：回调 Java hostFunc(name, argsJson)，结果拷入 malloc 缓冲交引擎释放。
extern "C" char *nebula_host_call(const char *name, const char *args_json) {
    bool attached = false;
    JNIEnv *env = attach_env(attached);
    if (env == nullptr || g_host == nullptr) {
        return nullptr;
    }

    char *out = nullptr;
    jclass cls = env->GetObjectClass(g_host);
    jmethodID mid = env->GetMethodID(
        cls, "hostFunc",
        "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;");
    if (mid != nullptr) {
        jstring jn = env->NewStringUTF(name != nullptr ? name : "");
        jstring ja = env->NewStringUTF(args_json != nullptr ? args_json : "");
        jobject res = env->CallObjectMethod(g_host, mid, jn, ja);
        if (res != nullptr) {
            const char *chars = env->GetStringUTFChars(reinterpret_cast<jstring>(res), nullptr);
            if (chars != nullptr) {
                size_t len = std::strlen(chars);
                out = static_cast<char *>(std::malloc(len + 1));  // 引擎用 free 释放
                if (out != nullptr) {
                    std::memcpy(out, chars, len + 1);
                }
                env->ReleaseStringUTFChars(reinterpret_cast<jstring>(res), chars);
            }
            env->DeleteLocalRef(res);
        }
        env->DeleteLocalRef(jn);
        env->DeleteLocalRef(ja);
    }
    env->DeleteLocalRef(cls);

    if (attached) {
        g_jvm->DetachCurrentThread();
    }
    return out;
}

// 注册手机端 6 个函数。Java 在引擎启动后调用一次。
extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_injectHostFuncs(JNIEnv *env, jobject thiz) {
    if (g_jvm == nullptr) {
        env->GetJavaVM(&g_jvm);
    }
    if (g_host == nullptr) {
        g_host = env->NewGlobalRef(thiz);  // thiz 即实现 hostFunc 的宿主实例
    }

    NebulaFreeString(NebulaInjectFunc("设备信息", 0, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("设备电量", 0, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("发送通知", 2, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("执行DEX", 4, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("Shizuku检查", 0, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("Shizuku执行", 1, false, nebula_host_call));
    // Android 终端：引擎的「终端/创建Shell终端 → 执行」改由宿主经 Termux 执行（见 cmd.rs）。
    NebulaFreeString(NebulaInjectFunc("终端执行", 1, false, nebula_host_call));
    return env->NewStringUTF("{\"ok\":true,\"data\":null}");
}
