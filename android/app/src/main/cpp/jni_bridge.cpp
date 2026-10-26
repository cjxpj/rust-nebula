#include <jni.h>
#include <cstdlib>
#include <cstring>
#include <string>

extern "C" {
char *NebulaInit(const char *cfg_json);
char *NebulaVersion(void);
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

typedef char *(*NebulaHostFunc)(const char *name, const char *args_json);
char *NebulaInjectFunc(const char *name, unsigned int l, bool unlimited, NebulaHostFunc func);
char *NebulaRemoveFunc(const char *name);

void NebulaFreeString(char *s);
}

namespace {

// jstring → 标准 std::string（UTF-8）。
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
Java_com_nebula_Nebula_init(JNIEnv *env, jobject , jstring cfg_json) {
    std::string cfg = jstring_to_utf8(env, cfg_json);
    return consume_to_jstring(env, NebulaInit(cfg.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_version(JNIEnv *env, jobject ) {
    return consume_to_jstring(env, NebulaVersion());
}

// 启动引擎与 HTTP 服务（跑 start.n）；cfgJson 形如 {"appDir":"...","listen":"127.0.0.1:8080"}。
extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_run(JNIEnv *env, jobject , jstring cfg_json) {
    std::string cfg = jstring_to_utf8(env, cfg_json);
    return consume_to_jstring(env, NebulaRun(cfg.c_str()));
}

// 控制面板路径（信封 data 为字符串，固定 "/nebula"）。
extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_getOpuiUrl(JNIEnv *env, jobject ) {
    return consume_to_jstring(env, NebulaGetOpuiUrl());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setDebug(JNIEnv *env, jobject , jboolean on) {
    return consume_to_jstring(env, NebulaSetDebug(on ? 1 : 0));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_close(JNIEnv *env, jobject ) {
    return consume_to_jstring(env, NebulaClose());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setAppDir(JNIEnv *env, jobject , jstring dir) {
    std::string d = jstring_to_utf8(env, dir);
    return consume_to_jstring(env, NebulaSetAppDir(d.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_getAppDir(JNIEnv *env, jobject ) {
    return consume_to_jstring(env, NebulaGetAppDir());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRun(JNIEnv *env, jobject , jstring path, jstring content, jstring trigger) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRun(p.c_str(), c.c_str(), t.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRunTimeout(JNIEnv *env, jobject , jstring path, jstring content,
                                     jstring trigger, jlong timeout_ms) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRunTimeout(p.c_str(), c.c_str(), t.c_str(),
                                                       static_cast<long long>(timeout_ms)));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRunPrivate(JNIEnv *env, jobject , jstring path, jstring content,
                                     jstring trigger) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRunPrivate(p.c_str(), c.c_str(), t.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicRunEvent(JNIEnv *env, jobject , jstring path, jstring content,
                                   jstring event, jstring trigger) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    std::string e = jstring_to_utf8(env, event);
    std::string t = jstring_to_utf8(env, trigger);
    return consume_to_jstring(env, NebulaDicRunEvent(p.c_str(), c.c_str(), e.c_str(), t.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_webDicRun(JNIEnv *env, jobject , jstring path, jstring content) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    return consume_to_jstring(env, NebulaDicRunWeb(p.c_str(), c.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_dicReadInfo(JNIEnv *env, jobject , jstring path, jstring content) {
    std::string p = jstring_to_utf8(env, path);
    std::string c = jstring_to_utf8(env, content);
    return consume_to_jstring(env, NebulaDicReadInfo(p.c_str(), c.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_sandboxScan(JNIEnv *env, jobject , jstring content) {
    std::string c = jstring_to_utf8(env, content);
    return consume_to_jstring(env, NebulaSandboxScan(c.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setUserCores(JNIEnv *env, jobject , jint cores, jstring uid) {
    std::string u = jstring_to_utf8(env, uid);
    return consume_to_jstring(env, NebulaSetUserCores(cores, u.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_setUserVip(JNIEnv *env, jobject , jlong expire, jstring uid) {
    std::string u = jstring_to_utf8(env, uid);
    return consume_to_jstring(env, NebulaSetUserVip(static_cast<long long>(expire), u.c_str()));
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_accountStats(JNIEnv *env, jobject ) {
    return consume_to_jstring(env, NebulaAccountStats());
}

extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_pollEvent(JNIEnv *env, jobject ) {
    return consume_to_jstring(env, NebulaPollEvent());
}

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
                out = static_cast<char *>(std::malloc(len + 1));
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

// 注册手机端 6 个函数。
extern "C" JNIEXPORT jstring JNICALL
Java_com_nebula_Nebula_injectHostFuncs(JNIEnv *env, jobject thiz) {
    if (g_jvm == nullptr) {
        env->GetJavaVM(&g_jvm);
    }
    if (g_host == nullptr) {
        g_host = env->NewGlobalRef(thiz);
    }

    NebulaFreeString(NebulaInjectFunc("设备信息", 0, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("设备电量", 0, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("发送通知", 2, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("执行DEX", 4, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("Shizuku检查", 0, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("Shizuku执行", 1, false, nebula_host_call));
    NebulaFreeString(NebulaInjectFunc("终端执行", 1, false, nebula_host_call));
    return env->NewStringUTF("{\"ok\":true,\"data\":null}");
}
