package com.nebula

/**
 * Nebula 词库引擎 —— Android JNI 封装（脚手架）。
 *
 * 对接点：底层是 `crates/nebula-dll` 交叉编译出的 C ABI 动态库。
 * 导出符号以 `crates/nebula-dll/src/lib.rs` 为准。
 *
 * 链接方式（二选一，见 README）：
 *  - 静态链接（推荐）：cargo 产出 `libnebula.a`（staticlib），由 jni_bridge.cpp
 *    所在的 `libnebula.so` 静态链接进去 → Kotlin 只需 `loadLibrary("nebula")`；
 *  - 动态链接：cargo-ndk 产出引擎 `libnebula.so`，与桥接层 `libnebula_jni.so`
 *    一起放入 jniLibs，Kotlin 需依次 load 两个库（把下面两行都放开）。
 *
 * 设计约定（与 DLL 一致）：
 *  - 所有返回值均为 JSON 信封字符串：`{"ok":true,"data":...}` / `{"ok":false,"error":"..."}`；
 *  - `libnebula` 返回的 `char*` 由 JNI 桥接层内部用 `NebulaFreeString` 释放，
 *    不把裸指针暴露给 Kotlin 层（避免宿主自己 free 造成崩溃）。
 *
 * 注意：本类为脚手架，未联调；实际设备上 `System.loadLibrary("nebula")` 依赖
 * `app/src/main/jniLibs/<abi>/libnebula.so` 已就位（见 README 的构建步骤）。
 */
object Nebula {

    init {
        // 静态链接方式：桥接层 .so 已包含引擎，单库加载即可。
        System.loadLibrary("nebula")

        // 动态链接方式：桥接层命名为 nebula_jni，先加载引擎再加载桥接层（默认注释，按需放开）。
        // 注意：此时引擎 .so 重命名为 libnebula_engine.so，避免与桥接层同名冲突。
        // System.loadLibrary("nebula_engine")
        // System.loadLibrary("nebula_jni")
    }

    // ---------------- 生命周期 ----------------

    /** 初始化引擎。cfgJson 例：{"botsRoot":".","logDir":".","debug":false}。对应 NebulaInit。 */
    external fun init(cfgJson: String): String

    /** 引擎版本（JSON 信封）。对应 NebulaVersion。 */
    external fun version(): String

    /** 调试开关。对应 NebulaSetDebug（on != 0 打开）。 */
    external fun setDebug(on: Boolean): String

    /**
     * 启动引擎与 HTTP 服务（跑内嵌的 start.n，拉起 `:8080` 与控制面板路由）。
     * 对应 NebulaRun；cfgJson 形如 `{"appDir":"...","listen":"127.0.0.1:8080"}`。
     * 需使用 **链接了全部插件** 的库（`nebula-dll --features full`）构建。
     */
    external fun run(cfgJson: String): String

    /** 控制面板访问路径（信封 data 为字符串，形如 `/nebula`）。对应 NebulaGetOpuiUrl。 */
    external fun getOpuiUrl(): String

    /** 关闭引擎，释放运行期状态。对应 NebulaClose。 */
    external fun close(): String

    /** 设置应用目录（供 DLL 记录）。对应 NebulaSetAppDir。 */
    external fun setAppDir(dir: String): String

    /** 读取已设置的应用目录。对应 NebulaGetAppDir。 */
    external fun getAppDir(): String

    // ---------------- 词库执行 ----------------

    /** 执行一次词库匹配。对应 NebulaDicRun(path, content, trigger)。 */
    external fun dicRun(path: String, content: String, trigger: String): String

    /** 带超时执行（毫秒，0 表示不限制）。对应 NebulaDicRunTimeout。 */
    external fun dicRunTimeout(path: String, content: String, trigger: String, timeoutMs: Long): String

    /** 内部触发执行 `[内部]触发词`。对应 NebulaDicRunPrivate。 */
    external fun dicRunPrivate(path: String, content: String, trigger: String): String

    /** 特殊事件触发。对应 NebulaDicRunEvent(path, content, event, trigger)。 */
    external fun dicRunEvent(path: String, content: String, event: String, trigger: String): String

    /** 执行网页词库（.wn），返回渲染后 HTML。对应 NebulaWebDicRun。 */
    external fun webDicRun(path: String, content: String): String

    /** 静态读取词库信息（名称/描述/价格）。对应 NebulaDicReadInfo。 */
    external fun dicReadInfo(path: String, content: String): String

    /** 沙箱扫描：返回词库中调用的高危函数名数组。对应 NebulaSandboxScan。 */
    external fun sandboxScan(content: String): String

    // ---------------- 账号 / 事件 ----------------

    /** 下发账号并发上限（核）。对应 NebulaSetUserCores(cores, uid)。 */
    external fun setUserCores(cores: Int, uid: String): String

    /** 下发账号会员到期时间（unix 秒）。对应 NebulaSetUserVip(expire, uid)。 */
    external fun setUserVip(expire: Long, uid: String): String

    /** 账号 CPU 占用快照。对应 NebulaAccountStats。 */
    external fun accountStats(): String

    /** 轮询事件（空串表示暂无事件）。对应 NebulaPollEvent。 */
    external fun pollEvent(): String

    // ---------------- 宿主函数注入（手机端能力） ----------------

    /**
     * 手机端函数实现（`设备信息`/`设备电量`/`发送通知`/`执行DEX`/`Shizuku检查`/`Shizuku执行`）。
     * 由 MainActivity 在引擎启动后设置；返回 JSON 信封
     * `{"ok":true,"data":...}` / `{"ok":false,"error":"..."}`，`argsJson` 为参数 JSON 数组。
     */
    @Volatile
    var hostHandler: ((String, String) -> String)? = null

    /**
     * 注册手机端 6 个函数（经 jni_bridge 的 `nebula_host_call` 回调到本对象的 [hostFunc]）。
     * 引擎启动后调用一次。
     */
    external fun injectHostFuncs(): String

    /** 引擎回调入口：由 `nebula_host_call` 反射调用；请勿直接调用。 */
    @Suppress("unused")
    fun hostFunc(name: String, argsJson: String): String {
        val h = hostHandler
            ?: return "{\"ok\":false,\"error\":\"宿主函数未注册：$name\"}"
        return try {
            h(name, argsJson)
        } catch (e: Throwable) {
            "{\"ok\":false,\"error\":\"宿主函数异常：${e.message}\"}"
        }
    }
}
