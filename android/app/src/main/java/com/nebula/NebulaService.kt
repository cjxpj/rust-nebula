package com.nebula

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log

/**
 * 前台保活服务：
 * 常驻通知 + WakeLock 防休眠 + START_STICKY 被杀重启。
 */
class NebulaService : Service() {

    companion object {
        private const val TAG = "NebulaService"
        private const val CHANNEL_ID = "nebula_keepalive"
        private const val CHANNEL_NAME = "Nebula 服务"
        private const val NOTIFICATION_ID = 9527
        private const val WAKELOCK_REFRESH_MS = 9 * 60 * 1000L
    }

    private var mWakeLock: PowerManager.WakeLock? = null
    private val mHandler = Handler(Looper.getMainLooper())

    private val mWakeLockRefresher = object : Runnable {
        override fun run() {
            acquireWakeLock()
            mHandler.postDelayed(this, WAKELOCK_REFRESH_MS)
        }
    }

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
        val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
        mWakeLock = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Nebula:KeepAlive")?.apply {
            setReferenceCounted(false)
        }
        acquireWakeLock()
        mHandler.postDelayed(mWakeLockRefresher, WAKELOCK_REFRESH_MS)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val pi = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java).setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val notification = Notification.Builder(this, CHANNEL_ID)
            .setContentTitle("Nebula")
            .setContentText("管理面板运行中")
            .setSmallIcon(android.R.drawable.ic_menu_manage)
            .setContentIntent(pi)
            .setOngoing(true)
            .build()
        startForeground(NOTIFICATION_ID, notification)
        return START_STICKY
    }

    override fun onDestroy() {
        mHandler.removeCallbacks(mWakeLockRefresher)
        releaseWakeLock()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun acquireWakeLock() {
        mWakeLock?.let { if (!it.isHeld) it.acquire(10 * 60 * 1000L) }
    }

    private fun releaseWakeLock() {
        mWakeLock?.let { if (it.isHeld) it.release() }
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, CHANNEL_NAME, NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Nebula 后台运行状态"
                    setShowBadge(false)
                }
            )
        }
    }
}
