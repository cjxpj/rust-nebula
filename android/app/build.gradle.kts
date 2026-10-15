// Nebula Android 平台端（Gradle + JNI 脚手架）—— app 模块
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "com.nebula"
    compileSdk = 34

    // 本机 NDK 平铺在 SDK 的非标准目录（sdk/ndk 为 junction，无版本子目录），显式指定；
    // 可用环境变量 ANDROID_NDK_HOME 覆盖（ndkVersion 需与 ndkPath 指向的版本一致）。
    ndkVersion = "26.3.11579264"
    ndkPath = System.getenv("ANDROID_NDK_HOME") ?: "E:\\android-sdk\\ndk"

    defaultConfig {
        // 与 Go 版同包名：便于在同签名（均为 debug key）下覆盖安装/灰度替换。
        applicationId = "com.cjxpj.nebula"
        minSdk = 30
        targetSdk = 34
        versionCode = 1
        versionName = "0.1.0"

        // JNI 桥接层：编译 jni_bridge.cpp 并链接预编译的 libnebula.so
        externalNativeBuild {
            cmake {
                cppFlags += listOf("-std=c++17")
            }
        }
        ndk {
            // 与 cargo-ndk 的目标 ABI 保持一致
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    externalNativeBuild {
        cmake {
            path = file("src/main/cpp/CMakeLists.txt")
        }
    }

    buildTypes {
        release {
            // 与 Go 版一致：release 复用默认调试签名（~/.android/debug.keystore），
            // 使新包与 Go 版 APK 签名一致（便于覆盖安装/灰度替换）。
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    // 预编译的 libnebula.so（由 cargo-ndk 交叉编译）放入该目录，打包时自动包含
    sourceSets["main"].jniLibs.srcDirs("src/main/jniLibs")

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_11
        targetCompatibility = JavaVersion.VERSION_11
    }
    kotlinOptions {
        jvmTarget = "11"
    }
}

dependencies {
    implementation("androidx.appcompat:appcompat:1.6.1")
    implementation("androidx.webkit:webkit:1.8.0")

    // Shizuku：让普通 App 以 ADB 级权限执行终端命令。
    // 固定 13.0.0：13.1.4+ 把 `newProcess` 改为 private，需改用 UserService 模式重写。
    implementation("dev.rikka.shizuku:api:13.0.0")
    implementation("dev.rikka.shizuku:provider:13.0.0")
}
