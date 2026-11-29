// 只在 Windows 目标上给启动器可执行文件嵌入图标与版本信息。

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = "assets/pkg/初始化/资源/默认/public/favicon.ico";
    println!("cargo:rerun-if-changed={icon}");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon)
        .set("FileDescription", "Nebula")
        .set("ProductName", "Nebula")
        .set("CompanyName", "cjxpj")
        .set("OriginalFilename", "nebula.exe")
        .set("InternalName", "nebula")
        .set("LegalCopyright", "Copyright (c) 2026 cjxpj")
        .set("FileVersion", env!("CARGO_PKG_VERSION"))
        .set("ProductVersion", env!("CARGO_PKG_VERSION"));

    if let Err(e) = res.compile() {
        panic!("嵌入 Windows 图标 / 版本信息失败：{e}");
    }
}
