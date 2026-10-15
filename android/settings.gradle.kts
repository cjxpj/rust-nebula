// Nebula Android 平台端（Gradle + JNI 脚手架）
// 独立工程：不参与 Rust workspace 构建，仅为 Android 端对接 crates/nebula-dll 的 C ABI 提供骨架。
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "nebula"
include(":app")
