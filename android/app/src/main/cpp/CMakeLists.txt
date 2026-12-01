# Nebula Android JNI 桥接层（脚手架）
cmake_minimum_required(VERSION 3.22.1)
project(nebula_jni CXX)

# 桥接层最终产物名为 nebula → libnebula.so，对应 Kotlin 侧 System.loadLibrary("nebula")。
#
# 静态链接方式（推荐）：
#   用 cargo-ndk 编译 nebula 的 staticlib，得到 libnebula.a，然后把 .a 放到
#   src/main/cpp/prebuilt/${ANDROID_ABI}/libnebula.a，本 CMakeLists 会自动链接。
#
# 动态链接方式：
#   用 cargo-ndk 编译 nebula 的 cdylib，把 libnebula.so 放入 jniLibs/，并注释掉
#   下面的静态链接块，改由 Gradle 打包进 APK（此时桥接层需重命名，见 README 说明）。

add_library(nebula SHARED jni_bridge.cpp)

# 引擎静态库（cargo-ndk 产物）按 ABI 分目录放置
set(PREBUILT_DIR ${CMAKE_CURRENT_SOURCE_DIR}/prebuilt/${ANDROID_ABI})
if(EXISTS ${PREBUILT_DIR}/libnebula.a)
    add_library(nebula_engine STATIC IMPORTED)
    set_target_properties(nebula_engine PROPERTIES IMPORTED_LOCATION ${PREBUILT_DIR}/libnebula.a)
    target_link_libraries(nebula nebula_engine)
else()
    message(WARNING "未找到 ${PREBUILT_DIR}/libnebula.a，改为动态链接 jniLibs 中的 libnebula.so")
endif()

# 引擎是 Rust staticlib，Android 上需要链接的运行时依赖（z 供 flate2/libz-sys 使用）
target_link_libraries(nebula log dl m z)

# 体积优化：丢弃未引用段、折叠相同函数、只导出 JNI 符号（Rust 符号一律隐藏）
target_link_options(nebula PRIVATE
    -Wl,--gc-sections
    -Wl,--icf=safe
    -Wl,--exclude-libs,ALL
    -Wl,--strip-all
)
