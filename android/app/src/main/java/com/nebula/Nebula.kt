package com.nebula

object Nebula {

    init {
        System.loadLibrary("nebula")

    }

    // ---------------- 生命周期 ----------------

    // 初始化引擎。
    external fun init(cfgJson: String): String

    // 引擎版本（JSON 信封）。
    external fun version(): String

    // 调试开关。
    external fun setDebug(on: Boolean): String

    // 启动引擎与 HTTP 服务（跑内嵌的 start.n，拉起 :8080 与控制面板路由）。
    external fun run(cfgJson: String): String

    // 控制面板访问路径（信封 data 为字符串，形如 /nebula）。
    external fun getOpuiUrl(): String

    // 关闭引擎，释放运行期状态。
    external fun close(): String

    // 设置应用目录（供 DLL 记录）。
    external fun setAppDir(dir: String): String

    // 读取已设置的应用目录。
    external fun getAppDir(): String

    // ---------------- 词库执行 ----------------

    // 执行一次词库匹配。
    external fun dicRun(path: String, content: String, trigger: String): String

    // 带超时执行（毫秒，0 表示不限制）。
    external fun dicRunTimeout(path: String, content: String, trigger: String, timeoutMs: Long): String

    // 内部触发执行 [内部]触发词。
    external fun dicRunPrivate(path: String, content: String, trigger: String): String

    // 特殊事件触发。
    external fun dicRunEvent(path: String, content: String, event: String, trigger: String): String

    // 执行网页词库（.wn），返回渲染后 HTML。
    external fun webDicRun(path: String, content: String): String

    // 静态读取词库信息（名称/描述/价格）。
    external fun dicReadInfo(path: String, content: String): String

    // 沙箱扫描：返回词库中调用的高危函数名数组。
    external fun sandboxScan(content: String): String

    // ---------------- 账号 / 事件 ----------------

    // 下发账号并发上限（核）。
    external fun setUserCores(cores: Int, uid: String): String

    // 下发账号会员到期时间（unix 秒）。
    external fun setUserVip(expire: Long, uid: String): String

    // 账号 CPU 占用快照。
    external fun accountStats(): String

    // 轮询事件（空串表示暂无事件）。
    external fun pollEvent(): String

    @Volatile
    var hostHandler: ((String, String) -> String)? = null

    // 注册手机端 6 个函数（经 jni_bridge 的 nebula_host_call 回调到本对象的 [hostFunc]）。
    external fun injectHostFuncs(): String

    // 引擎回调入口：由 nebula_host_call 反射调用；请勿直接调用。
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
