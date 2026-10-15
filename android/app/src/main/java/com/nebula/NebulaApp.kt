package com.nebula

import android.app.Application
import android.util.Log

/** Application 入口。 */
class NebulaApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Log.i("NebulaApp", "Nebula 应用启动")
    }
}
