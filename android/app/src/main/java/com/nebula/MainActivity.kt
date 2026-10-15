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

/**
 * 主 Activity —— WebView 显示 HTTP 服务的控制面板。
 *
 * 流程：
 *   1. 请求必需权限（所有文件访问 + 通知）
 *   2. `Nebula.run(cfg)` 启动插件与服务（跑 start.n，拉起 :8080）
 *   3. 前台保活服务 + 注入手机端 6 个函数 + 采集设备信息
 *   4. WebView 加载 `http://127.0.0.1:8080/nebula`
 */
class MainActivity : Activity() {

    companion object {
        private const val TAG = "MainActivity"
        private const val HTTP_HOST = "http://127.0.0.1:8080"
        private const val REQ_NOTIFICATION = 101

        // 数据主目录：启动词库 start.n 位于该目录，
        // 实际数据目录由 start.n 的「$设置工作目录 NebulaData$」切到其子目录。
        private const val DIC_ROOT_DIR = "/storage/emulated/0/Documents/Nebula"

        private const val NOTIFY_CHANNEL_ID = "nebula_notify"
        private const val NOTIFY_CHANNEL_NAME = "Nebula 通知"

        // Termux 结果回传（RUN_COMMAND 的 PendingIntent 广播）
        private const val TERMUX_PKG = "com.termux"
        private const val TERMUX_RESULT_ACTION = "com.nebula.TERMUX_RESULT"
    }

    private lateinit var mWebView: WebView
    private val mHandler = Handler(Looper.getMainLooper())
    @Volatile private var mServiceStarted = false
    private var mStoragePermissionRequested = false

    private val mDexLoaders = ConcurrentHashMap<String, DexClassLoader>()
    private val mNotifyIdCounter = AtomicInteger(1000)

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        mWebView = WebView(this)
        setContentView(mWebView)

        mWebView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            allowFileAccess = false
            cacheMode = android.webkit.WebSettings.LOAD_NO_CACHE
            mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_ALWAYS_ALLOW
        }
        mWebView.webViewClient = WebViewClient()
        mWebView.webChromeClient = WebChromeClient()

        // 加载中提示
        mWebView.loadData(
            "<html><body style='display:flex;align-items:center;justify-content:center;height:100vh;font-family:sans-serif;background:#1a1a2e;color:#eee'><div style='text-align:center'><h2>Nebula</h2><p>正在启动服务...</p></div></body></html>",
            "text/html", "UTF-8"
        )

        checkPermissionsAndStart()
    }

    // ---------- 权限 ----------

    private fun checkPermissionsAndStart() {
        if (mServiceStarted) return

        // Android 11+：访问 Documents/Nebula 需要「所有文件访问」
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

        // Android 13+：前台服务需要通知权限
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

    // ---------- 启动 ----------

    private fun startAndLoad() {
        // 1) 启动引擎 + 插件 + HTTP 服务
        val cfg = JSONObject()
            .put("appDir", DIC_ROOT_DIR)
            .put("listen", "127.0.0.1:8080")
            .toString()
        val res = try {
            Nebula.run(cfg)
        } catch (e: Throwable) {
            Log.e(TAG, "Nebula.run 异常", e)
            showError("原生服务启动失败: ${e.message}")
            return
        }
        Log.i(TAG, "Nebula.run => $res")
        if (!res.contains("\"ok\":true")) {
            showError("原生服务启动失败: $res")
            return
        }

        // 2) 等待 HTTP 就绪
        if (!waitForHttpReady(30)) {
            showError("HTTP 服务启动超时")
            return
        }

        // 3) 保活服务 + 电池优化 + 注入手机端函数 + 采集设备信息
        startKeepAliveService()
        Nebula.hostHandler = ::handleHostFunc
        try {
            Nebula.injectHostFuncs()
        } catch (e: Throwable) {
            Log.e(TAG, "注入宿主函数失败", e)
        }
        mHandler.post { requestBatteryOptimizationExemption() }

        // 4) 面板地址
        val opuiUrl = try {
            val env = JSONObject(Nebula.getOpuiUrl())
            env.optString("data", "/nebula").ifEmpty { "/nebula" }
        } catch (e: Throwable) {
            "/nebula"
        }
        val url = HTTP_HOST + opuiUrl
        Log.i(TAG, "加载 opui: $url")
        mHandler.post {
            mWebView.clearHistory()
            mWebView.loadUrl(url)
        }
    }

    private fun waitForHttpReady(timeoutSeconds: Int): Boolean {
        val deadline = System.currentTimeMillis() + timeoutSeconds * 1000L
        while (System.currentTimeMillis() < deadline) {
            try {
                val conn = URL("$HTTP_HOST/").openConnection() as HttpURLConnection
                conn.connectTimeout = 2000
                conn.readTimeout = 2000
                conn.requestMethod = "GET"
                val code = conn.responseCode
                conn.disconnect()
                if (code > 0) {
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

    private fun showError(msg: String) {
        Log.e(TAG, msg)
        val safe = msg.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace("\"", "&quot;")
        val html =
            "<html><body style='display:flex;align-items:center;justify-content:center;height:100vh;font-family:sans-serif;background:#1a1a2e;color:#e74c3c'><div style='text-align:center;padding:20px'><h2>错误</h2><p>$safe</p></div></body></html>"
        mHandler.post { mWebView.loadData(html, "text/html", "UTF-8") }
    }

    // ---------- 手机端 6 个函数（hostFunc） ----------

    /** 引擎注入函数的实现入口；返回 JSON 信封。 */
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
                // Android 的终端统一经 Termux 执行（引擎「创建Shell终端 → 执行」走这里）。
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

    /** 发送系统通知（`发送通知`）。 */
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

    /** 动态加载并执行 DEX（`执行DEX`）。argsJson 为 JSON 数组字符串。 */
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

    /** Shizuku 状态（`Shizuku检查`）；未集成 Shizuku 时返回不可用。 */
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

    /** 用 Shizuku 提权执行 shell（`Shizuku执行`）。 */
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

    /**
     * 经 Termux 执行 shell 命令并回传输出（Android 终端实现）。
     *
     * 走 Termux 的 `RUN_COMMAND`（`com.termux.RUN_COMMAND` → `RunCommandService`）：
     *   - 需已安装 Termux，且其 `~/.termux/termux.properties` 中 `allow-external-apps=true`；
     *   - 结果回传（stdout/stderr/exit）需 Termux ≥ 0.118（通过 RUN_COMMAND_PENDING_INTENT）。
     */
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
