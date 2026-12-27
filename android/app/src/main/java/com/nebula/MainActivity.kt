package com.nebula

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import android.view.KeyEvent
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.webkit.WebViewClient
import dalvik.system.DexClassLoader
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

class MainActivity : Activity() {

    companion object {
        private const val TAG = "MainActivity"
        private const val HTTP_HOST = "http://127.0.0.1:8080"
        private const val REQ_NOTIFICATION = 101

        private const val DIC_ROOT_DIR = "/storage/emulated/0/Documents/Nebula"

        private const val NOTIFY_CHANNEL_ID = "nebula_notify"
        private const val NOTIFY_CHANNEL_NAME = "Nebula 通知"

        private const val TERMUX_PKG = "com.termux"
        private const val TERMUX_RESULT_ACTION = "com.nebula.TERMUX_RESULT"
    }

    private lateinit var mWebView: WebView
    private val mHandler = Handler(Looper.getMainLooper())
    @Volatile private var mServiceStarted = false
    private var mStoragePermissionRequested = false
    private var mPanelHistoryCleared = false

    private val mDexLoaders = ConcurrentHashMap<String, DexClassLoader>()
    private val mNotifyIdCounter = AtomicInteger(1000)

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        WebView.setWebContentsDebuggingEnabled(true)
        mWebView = WebView(this)
        setContentView(mWebView)
        // 记录 WebView 每个请求的 URL 与状态码，便于定位面板加载问题。
        mWebView.webViewClient = object : WebViewClient() {
            override fun onPageFinished(view: WebView?, url: String?) {
                Log.i(TAG, "WebView 页面加载完成: $url")
                // 首次进入面板后清掉启动占位页（data: 加载页）的历史，避免返回键退到空白页。
                if (!mPanelHistoryCleared && url != null && url.startsWith(HTTP_HOST)) {
                    mPanelHistoryCleared = true
                    view?.clearHistory()
                }
            }

            override fun onReceivedError(view: WebView?, request: android.webkit.WebResourceRequest?, error: android.webkit.WebResourceError?) {
                Log.e(TAG, "WebView 加载失败: ${request?.url} err=${error?.errorCode} ${error?.description}")
            }

            override fun onReceivedHttpError(view: WebView?, request: android.webkit.WebResourceRequest?, errorResponse: android.webkit.WebResourceResponse?) {
                Log.e(TAG, "WebView HTTP 错误: ${request?.url} status=${errorResponse?.statusCode} ${errorResponse?.reasonPhrase}")
            }

            override fun shouldInterceptRequest(view: WebView?, request: android.webkit.WebResourceRequest?): android.webkit.WebResourceResponse? {
                val url = request?.url?.toString() ?: return null
                if (url.contains("127.0.0.1:8080")) Log.d(TAG, "WebView 请求: $url")
                return null
            }
        }

        mWebView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            cacheMode = android.webkit.WebSettings.LOAD_NO_CACHE
            mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_ALWAYS_ALLOW
        }
        mWebView.webChromeClient = WebChromeClient()

        mWebView.loadData(
            "<html><body style='display:flex;align-items:center;justify-content:center;height:100vh;font-family:sans-serif;background:#1a1a2e;color:#eee'><div style='text-align:center'><h2>Nebula</h2><p>正在启动服务...</p></div></body></html>",
            "text/html", "UTF-8"
        )

        checkPermissionsAndStart()
    }

    // ---------- 权限 ----------

    private fun checkPermissionsAndStart() {
        if (mServiceStarted) return

        if (Build.VERSION.SDK_INT >= 30 && !Environment.isExternalStorageManager()) {
            if (!mStoragePermissionRequested) {
                mStoragePermissionRequested = true
                startActivity(
                    Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION)
                        .setData(Uri.parse("package:$packageName"))
                )
                return
            }
            showError("需要「所有文件访问」权限才能运行，请在设置中开启后重新打开应用")
            return
        }

        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQ_NOTIFICATION)
            return
        }

        mServiceStarted = true
        Thread({ startAndLoad() }, "nebula-boot").start()
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQ_NOTIFICATION && !mServiceStarted) {
            mServiceStarted = true
            Thread({ startAndLoad() }, "nebula-boot").start()
        }
    }

    private fun requestBatteryOptimizationExemption() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            val pm = getSystemService(POWER_SERVICE) as? PowerManager
            if (pm != null && !pm.isIgnoringBatteryOptimizations(packageName)) {
                startActivity(
                    Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
                        .setData(Uri.parse("package:$packageName"))
                )
            }
        }
    }

    // ---------- 内置资源释放 ----------

    /**
     * 把 APK assets 里单个 zstd 归档（nebula-res.bin）拷到数据目录，交给引擎 NebulaRun 解压。
     * Kotlin 只做字节搬运，不引入 zstd 依赖；资源目录已存在时跳过，避免覆盖用户对词库的改动。
     * 已存在时返回 null（不下发 resPack），否则返回归档的绝对路径。
     */
    private fun copyAssetPackIfNeeded(): String? {
        val root = java.io.File(DIC_ROOT_DIR)
        if (!root.exists() && !root.mkdirs()) throw java.io.IOException("无法创建数据目录: $root")
        val target = java.io.File(root, "nebula-res.bin")
        val extracted = java.io.File(root, "pkg").isDirectory && java.io.File(root, "start/main.n").isFile
        // 引擎解压成功后删除归档：资源齐全且归档已消失才算释放完成；残留归档说明上次解压中断。
        if (extracted && !target.exists()) {
            Log.i(TAG, "内置资源已存在，跳过释放")
            return null
        }
        Log.i(TAG, "复制内置资源包 → $target")
        assets.open("nebula-res.bin").use { input ->
            java.io.FileOutputStream(target).use { out -> input.copyTo(out) }
        }
        return target.absolutePath
    }

    // 从 pkg/初始化/资源/默认 补齐数据目录缺失的默认文件，不覆盖已有文件。
    private fun ensureDefaults() {
        val root = java.io.File(DIC_ROOT_DIR)
        val source = java.io.File(root, "pkg/初始化/资源/默认")
        if (!source.isDirectory) {
            Log.w(TAG, "默认文件模板缺失：$source")
            return
        }
        var copied = 0
        fun copyMissing(from: java.io.File, to: java.io.File) {
            val items = from.listFiles() ?: return
            for (item in items) {
                val target = java.io.File(to, item.name)
                if (item.isDirectory) {
                    if (!target.exists() && !target.mkdirs()) {
                        throw java.io.IOException("无法创建目录: $target")
                    }
                    if (target.isDirectory) copyMissing(item, target)
                } else if (item.isFile && !target.exists()) {
                    target.parentFile?.mkdirs()
                    item.inputStream().use { input ->
                        target.outputStream().use { out -> input.copyTo(out) }
                    }
                    copied++
                }
            }
        }
        try {
            copyMissing(source, root)
            Log.i(TAG, "默认文件补齐完成：$copied 个")
        } catch (e: Throwable) {
            Log.w(TAG, "补齐默认文件失败", e)
        }
    }

    // ---------- 启动 ----------

    private fun startAndLoad() {
        try {
            startAndLoadInner()
        } catch (e: Throwable) {
            Log.e(TAG, "启动异常", e)
            showError("启动异常：${e.message}")
        }
    }

    private fun startAndLoadInner() {
        // 把 APK assets 里的 zstd 资源包拷到数据目录；引擎在 NebulaRun 里解压并加载词库与面板前端。
        val resPack = try {
            copyAssetPackIfNeeded()
        } catch (e: Throwable) {
            Log.e(TAG, "释放内置资源包失败", e)
            showError("释放内置资源包失败: ${e.message}")
            return
        }
        val cfgObj = JSONObject()
            .put("appDir", DIC_ROOT_DIR)
            .put("listen", "127.0.0.1:8080")
        if (resPack != null) cfgObj.put("resPack", resPack)
        val cfg = cfgObj.toString()
        val res = try {
            Nebula.run(cfg)
        } catch (e: Throwable) {
            Log.e(TAG, "Nebula.run 异常", e)
            showError("原生服务启动失败: ${e.message}")
            return
        }
        Log.i(TAG, "Nebula.run => $res")
        if (!res.contains("\"ok\":true")) {
            // 引擎返回的错误信封带 error；boot 为启动词库的输出，一并显示到手机页面便于真机排查。
            val env = try {
                JSONObject(res)
            } catch (_: Throwable) {
                null
            }
            val err = env?.optString("error", "").orEmpty().ifEmpty { res }
            val boot = env?.optString("boot", "").orEmpty()
            showError(if (boot.isBlank()) err else "$err\n\n启动词库输出：\n$boot")
            return
        }

        ensureDefaults()

        if (!waitForHttpReady(30)) {
            showError("HTTP 服务启动超时")
            return
        }

        startKeepAliveService()
        Nebula.hostHandler = ::handleHostFunc
        try {
            Nebula.injectHostFuncs()
        } catch (e: Throwable) {
            Log.e(TAG, "注入宿主函数失败", e)
        }
        mHandler.post { requestBatteryOptimizationExemption() }

        val opuiUrl = try {
            val env = JSONObject(Nebula.getOpuiUrl())
            env.optString("data", "/nebula").ifEmpty { "/nebula" }
        } catch (e: Throwable) {
            "/nebula"
        }
        // 面板库把本次快捷登录码写进 private/面板/sdk.json（key 字段）；
        // 与桌面启动横幅的 ?key= 一致，拼到 URL 上免密登录，避免手机端无法看到控制台输出的密码。
        var url = HTTP_HOST + opuiUrl
        try {
            val sdk = java.io.File(DIC_ROOT_DIR, "private/面板/sdk.json")
            if (sdk.isFile) {
                val key = JSONObject(sdk.readText()).optString("key", "")
                if (key.isNotEmpty()) {
                    url += "?key=$key"
                }
            }
        } catch (e: Throwable) {
            Log.w(TAG, "读取快捷登录码失败，走密码登录", e)
        }
        Log.i(TAG, "加载 opui: $url")
        mHandler.post { mWebView.loadUrl(url) }
    }

    private fun waitForHttpReady(timeoutSeconds: Int): Boolean {
        val deadline = System.currentTimeMillis() + timeoutSeconds * 1000L
        while (System.currentTimeMillis() < deadline) {
            try {
                // 必须等面板路由（/nebula）真正返回 200：根路径 404 只说明端口在听，
                // 此时面板库的 [广播函数]服务器启动 可能还没注册完 /nebula 路由，
                // WebView 抢跑会拿到 404。用面板页本身作为就绪信号最可靠。
                val conn = URL("$HTTP_HOST/nebula").openConnection() as HttpURLConnection
                conn.connectTimeout = 2000
                conn.readTimeout = 2000
                conn.requestMethod = "GET"
                val code = conn.responseCode
                conn.disconnect()
                if (code == 200) {
                    Log.i(TAG, "HTTP 服务就绪 (HTTP $code)")
                    return true
                }
            } catch (_: Exception) {
            }
            try {
                Thread.sleep(1000)
            } catch (_: InterruptedException) {
            }
        }
        return false
    }

    // 启动失败页：把原因直接渲染到手机 WebView，真机没有 logcat 时也能看到失败详情。
    private fun showError(msg: String) {
        Log.e(TAG, msg)
        val esc = { s: String ->
            s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace("\"", "&quot;")
        }
        val root = java.io.File(DIC_ROOT_DIR)
        val pkgOk = java.io.File(root, "pkg/管理面板/main.n").isFile
        val startOk = java.io.File(root, "start/main.n").isFile
        val html = "<html><head><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"></head>" +
            "<body style=\"margin:0;padding:24px;font-family:sans-serif;background:#1a1a2e;color:#eee\">" +
            "<h2 style=\"color:#e74c3c;margin-top:0\">启动失败</h2>" +
            "<pre style=\"white-space:pre-wrap;word-break:break-all;background:#0f0f1a;padding:12px;border-radius:8px;font-size:13px\">${esc(msg)}</pre>" +
            "<p style=\"color:#888;font-size:12px\">数据目录：${esc(DIC_ROOT_DIR)}<br>" +
            "pkg/管理面板：${if (pkgOk) "已释放" else "缺失"}　start/：${if (startOk) "已释放" else "缺失"}</p>" +
            "</body></html>"
        mHandler.post { mWebView.loadDataWithBaseURL(null, html, "text/html", "UTF-8", null) }
    }

    // ---------- 手机端 6 个函数（hostFunc） ----------

    // 引擎注入函数的实现入口；返回 JSON 信封。
    private fun handleHostFunc(name: String, argsJson: String): String {
        return try {
            when (name) {
                "设备信息" -> envelopeOk(deviceInfo())
                "设备电量" -> envelopeOk(batteryInfo())
                "发送通知" -> {
                    val a = JSONArray(argsJson)
                    sendNotification(a.optString(0), a.optString(1))
                    envelopeOk(null)
                }
                "执行DEX" -> {
                    val a = JSONArray(argsJson)
                    val out = executeDex(
                        a.optString(0), a.optString(1), a.optString(2),
                        if (a.length() > 3) a.optString(3) else ""
                    )
                    envelopeOk(out)
                }
                "Shizuku检查" -> envelopeOk(JSONObject(checkShizuku()))
                "Shizuku执行" -> envelopeOk(executeShizuku(JSONArray(argsJson).optString(0)))
                "终端执行" -> envelopeOk(termuxExec(JSONArray(argsJson).optString(0)))
                else -> envelopeErr("未实现的宿主函数：$name")
            }
        } catch (e: Throwable) {
            envelopeErr("宿主函数异常：${e.message}")
        }
    }

    private fun envelopeOk(data: Any?): String =
        JSONObject().put("ok", true).put("data", data ?: JSONObject.NULL).toString()

    private fun envelopeErr(msg: String): String =
        JSONObject().put("ok", false).put("error", msg).toString()

    private fun deviceInfo(): JSONObject = JSONObject()
        .put("brand", Build.BRAND)
        .put("model", Build.MODEL)
        .put("manufacturer", Build.MANUFACTURER)
        .put("device", Build.DEVICE)
        .put("product", Build.PRODUCT)
        .put("sdk", Build.VERSION.SDK_INT)
        .put("release", Build.VERSION.RELEASE)
        .put("fingerprint", Build.FINGERPRINT)
        .put("hardware", Build.HARDWARE)

    private var mBatteryLevel = -1
    private var mBatteryCharging = false

    private fun batteryInfo(): JSONObject =
        JSONObject().put("level", mBatteryLevel).put("charging", mBatteryCharging)

    private val mBatteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val bm = getSystemService(BATTERY_SERVICE) as? BatteryManager
            var pct = bm?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY) ?: -1
            if (pct < 0) {
                val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
                if (scale > 0) pct = (level * 100 + scale / 2) / scale
            }
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            mBatteryLevel = pct
            mBatteryCharging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
                status == BatteryManager.BATTERY_STATUS_FULL
        }
    }

    // 发送系统通知（发送通知）。
    private fun sendNotification(title: String, content: String) {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            nm.createNotificationChannel(
                NotificationChannel(NOTIFY_CHANNEL_ID, NOTIFY_CHANNEL_NAME, NotificationManager.IMPORTANCE_DEFAULT)
            )
        }
        val pi = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java).setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val n = android.app.Notification.Builder(this, NOTIFY_CHANNEL_ID)
            .setContentTitle(title)
            .setContentText(content)
            .setSmallIcon(android.R.drawable.ic_menu_manage)
            .setContentIntent(pi)
            .setAutoCancel(true)
            .build()
        nm.notify(mNotifyIdCounter.incrementAndGet(), n)
    }

    // 动态加载并执行 DEX（执行DEX）。
    private fun executeDex(dexPath: String, className: String, methodName: String, argsJson: String): String {
        return try {
            val loader = mDexLoaders.getOrPut(dexPath) {
                DexClassLoader(dexPath, cacheDir.absolutePath, null, classLoader)
            }
            val clazz = loader.loadClass(className)
            val instance = clazz.getDeclaredConstructor().newInstance()
            val arr = if (argsJson.isBlank()) JSONArray() else JSONArray(argsJson)
            val args = arrayOfNulls<Any>(arr.length())
            val types = arrayOfNulls<Class<*>>(arr.length())
            for (i in 0 until arr.length()) {
                val v = arr.get(i)
                args[i] = v
                types[i] = v.javaClass
            }
            val m = clazz.getMethod(methodName, *types)
            m.invoke(instance, *args)?.toString() ?: "null"
        } catch (e: Throwable) {
            "DEX 执行失败：${e.message}"
        }
    }

    // Shizuku 状态（Shizuku检查）；未集成 Shizuku 时返回不可用。
    private fun checkShizuku(): String = try {
        val shizuku = Class.forName("rikka.shizuku.Shizuku")
        val ping = shizuku.getMethod("pingBinder").invoke(null) as Boolean
        var granted = false
        var version = 0
        if (ping) {
            granted = (shizuku.getMethod("checkSelfPermission").invoke(null) as Int) == PackageManager.PERMISSION_GRANTED
            version = shizuku.getMethod("getVersion").invoke(null) as Int
        }
        JSONObject().put("available", ping).put("granted", granted).put("version", version).toString()
    } catch (e: Throwable) {
        JSONObject().put("available", false).put("granted", false).put("version", 0).toString()
    }

    // 用 Shizuku 提权执行 shell（Shizuku执行）。
    private fun executeShizuku(command: String): String {
        return try {
            val shizuku = Class.forName("rikka.shizuku.Shizuku")
            val ping = shizuku.getMethod("pingBinder").invoke(null) as Boolean
            if (!ping) {
                return "错误: Shizuku 服务未运行，请先启动 Shizuku App"
            }
            val granted = (shizuku.getMethod("checkSelfPermission").invoke(null) as Int) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                return "错误: 未获得 Shizuku 授权，请在 Shizuku App 中授权 Nebula"
            }
            val newProcess = shizuku.getMethod(
                "newProcess", Array<String>::class.java, Array<String>::class.java, String::class.java
            )
            val p = newProcess.invoke(null, arrayOf("sh", "-c", command), null, null) as Process
            val out = ByteArrayOutputStream()
            val t1 = Thread {
                try {
                    val buf = ByteArray(4096)
                    p.inputStream.use { while (true) { val n = it.read(buf); if (n < 0) break; out.write(buf, 0, n) } }
                } catch (_: Exception) {
                }
            }
            val t2 = Thread {
                try {
                    val buf = ByteArray(4096)
                    p.errorStream.use { while (true) { val n = it.read(buf); if (n < 0) break; out.write(buf, 0, n) } }
                } catch (_: Exception) {
                }
            }
            t1.start(); t2.start(); t1.join(); t2.join()
            val code = p.waitFor()
            val text = out.toString("UTF-8").trim()
            if (code == 0) (if (text.isEmpty()) "[ok]" else text)
            else (if (text.isEmpty()) "" else "$text\n") + "[exit=$code]"
        } catch (e: Throwable) {
            "Shizuku 执行异常: ${e.message}"
        }
    }

    // 经 Termux 执行 shell 命令并回传输出（Android 终端实现）。
    private fun termuxExec(command: String, timeoutMs: Long = 60_000L): String {
        if (command.isBlank()) return "命令为空"
        if (packageManager.getLaunchIntentForPackage(TERMUX_PKG) == null) {
            return "未安装 Termux（$TERMUX_PKG）：请先安装并开启 allow-external-apps"
        }

        val latch = CountDownLatch(1)
        val output = AtomicReference<String>()
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(ctx: Context, intent: Intent) {
                val out = intent.getStringExtra("com.termux.RUN_COMMAND_STDOUT").orEmpty()
                val err = intent.getStringExtra("com.termux.RUN_COMMAND_STDERR").orEmpty()
                val code = intent.getIntExtra("com.termux.RUN_COMMAND_EXIT_CODE", -1)
                val text = (out + err).trim()
                output.set(if (text.isEmpty()) "[exit=$code]" else "$text\n[exit=$code]")
                latch.countDown()
            }
        }

        val filter = IntentFilter(TERMUX_RESULT_ACTION)
        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            @Suppress("UnspecifiedRegisterReceiverFlag")
            registerReceiver(receiver, filter)
        }

        return try {
            val pending = PendingIntent.getBroadcast(
                this, TERMUX_RESULT_ACTION.hashCode(), Intent(TERMUX_RESULT_ACTION),
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
            )
            val run = Intent().apply {
                action = "com.termux.RUN_COMMAND"
                setClassName(TERMUX_PKG, "com.termux.app.RunCommandService")
                putExtra("com.termux.RUN_COMMAND_PATH", "/data/data/com.termux/files/usr/bin/bash")
                putExtra("com.termux.RUN_COMMAND_ARGUMENTS", arrayOf("-c", command))
                putExtra("com.termux.RUN_COMMAND_WORKDIR", "/data/data/com.termux/files/home")
                putExtra("com.termux.RUN_COMMAND_BACKGROUND", false)
                putExtra("com.termux.RUN_COMMAND_SESSION_ACTION", "0")
                putExtra("com.termux.RUN_COMMAND_PENDING_INTENT", pending)
            }
            startService(run)
            if (!latch.await(timeoutMs, TimeUnit.MILLISECONDS)) {
                "Termux 执行超时（需 Termux ≥0.118 回传结果，且 allow-external-apps=true）"
            } else {
                output.get() ?: ""
            }
        } catch (e: Throwable) {
            "调用 Termux 失败：${e.message}"
        } finally {
            try {
                unregisterReceiver(receiver)
            } catch (_: Exception) {
            }
        }
    }

    private fun startKeepAliveService() {
        val intent = Intent(this, NebulaService::class.java)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) startForegroundService(intent) else startService(intent)
    }

    // ---------- 生命周期 ----------

    override fun onResume() {
        super.onResume()
        mWebView.onResume()
        if (!mServiceStarted) checkPermissionsAndStart()
        registerReceiver(mBatteryReceiver, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
    }

    override fun onPause() {
        mWebView.onPause()
        try {
            unregisterReceiver(mBatteryReceiver)
        } catch (_: Exception) {
        }
        super.onPause()
    }

    override fun onDestroy() {
        mWebView.destroy()
        super.onDestroy()
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (keyCode == KeyEvent.KEYCODE_BACK && mWebView.canGoBack()) {
            mWebView.goBack()
            return true
        }
        if (keyCode == KeyEvent.KEYCODE_BACK) {
            moveTaskToBack(true)
            return true
        }
        return super.onKeyDown(keyCode, event)
    }
}
