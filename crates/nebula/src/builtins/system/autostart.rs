//! 开机自启动：按当前用户写入 / 移除程序随系统登录启动的启动项。

use crate::base::error::Result;
use crate::builtins::{err, reg};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

pub fn register() {
    reg("设置自启动", 1, false, set_autostart);
    reg("取自启动", 0, false, get_autostart);
}

/// 启动项里的程序与运行目录。
struct StartupCommand {
    program: String,
    run_dir: String,
}

/// 生成当前程序的启动信息：可执行文件 + `--runpath <工作目录>`。
fn startup_command() -> Result<StartupCommand> {
    let program = crate::base::paths::program_file();
    if program.trim().is_empty() {
        return Err(err("无法获取当前程序路径"));
    }
    Ok(StartupCommand {
        program,
        run_dir: crate::base::paths::app_dir(),
    })
}

/// 设置自启动：true 写入当前用户登录启动项，false 移除；返回设置后的状态。
fn set_autostart(d: &mut DicInputs) -> Result<Value> {
    let enable = d.inputs.bool(1);
    if enable {
        let spec = startup_command()?;
        imp::enable(&spec)?;
    } else {
        imp::disable()?;
    }
    Ok(Value::Bool(enable))
}

/// 取自启动：当前用户是否已有本程序的自启动项。
fn get_autostart(_d: &mut DicInputs) -> Result<Value> {
    Ok(Value::Bool(imp::enabled()))
}

#[cfg(windows)]
mod imp {
    use super::*;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const ENTRY_NAME: &str = "Nebula";

    /// Windows 命令行参数引用：始终加双引号，内部引号转义。
    fn quote_arg(s: &str) -> String {
        let mut out = String::from("\"");
        for c in s.chars() {
            if c == '"' {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    }

    /// 注册表 Run 值里的完整命令行。
    fn command_line(spec: &StartupCommand) -> String {
        format!(
            "{} --runpath {}",
            quote_arg(&spec.program),
            quote_arg(&spec.run_dir)
        )
    }

    pub fn enable(spec: &StartupCommand) -> Result<()> {
        let key = windows_registry::CURRENT_USER
            .create(RUN_KEY)
            .map_err(|e| err(format!("打开自启动注册表项失败：{e}")))?;
        key.set_string(ENTRY_NAME, command_line(spec))
            .map_err(|e| err(format!("写入自启动注册表项失败：{e}")))?;
        Ok(())
    }

    pub fn disable() -> Result<()> {
        let Ok(key) = windows_registry::CURRENT_USER
            .options()
            .read()
            .write()
            .open(RUN_KEY)
        else {
            return Ok(());
        };
        if key.get_string(ENTRY_NAME).is_err() {
            return Ok(());
        }
        key.remove_value(ENTRY_NAME)
            .map_err(|e| err(format!("移除自启动注册表项失败：{e}")))?;
        Ok(())
    }

    pub fn enabled() -> bool {
        windows_registry::CURRENT_USER
            .open(RUN_KEY)
            .ok()
            .and_then(|key| key.get_string(ENTRY_NAME).ok())
            .is_some()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn command_line_quotes_program_and_run_dir() {
            let spec = StartupCommand {
                program: r"C:\Program Files\Nebula\nebula.exe".to_string(),
                run_dir: r"D:\my data\nebula".to_string(),
            };
            assert_eq!(
                command_line(&spec),
                r#""C:\Program Files\Nebula\nebula.exe" --runpath "D:\my data\nebula""#
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::path::PathBuf;

    /// 当前用户的 XDG autostart 条目路径。
    fn entry_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from(".config"));
        base.join("autostart").join("nebula.desktop")
    }

    /// Desktop Entry 的 Exec 参数引用：加双引号并转义保留字符。
    fn quote_arg(s: &str) -> String {
        let mut out = String::from("\"");
        for c in s.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        out.push('"');
        out
    }

    /// XDG autostart 桌面条目内容。
    fn desktop_entry(spec: &StartupCommand) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName=Nebula\nExec={} --runpath {}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            quote_arg(&spec.program),
            quote_arg(&spec.run_dir)
        )
    }

    pub fn enable(spec: &StartupCommand) -> Result<()> {
        let path = entry_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| err(format!("创建自启动目录失败：{e}")))?;
        }
        std::fs::write(&path, desktop_entry(spec))
            .map_err(|e| err(format!("写入自启动文件失败：{e}")))?;
        Ok(())
    }

    pub fn disable() -> Result<()> {
        match std::fs::remove_file(entry_path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(err(format!("移除自启动文件失败：{e}"))),
        }
    }

    pub fn enabled() -> bool {
        entry_path().is_file()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn desktop_entry_quotes_program_and_run_dir() {
            let spec = StartupCommand {
                program: "/opt/nebula/nebula".to_string(),
                run_dir: "/home/me/my data".to_string(),
            };
            let text = desktop_entry(&spec);
            assert!(text.contains("Exec=\"/opt/nebula/nebula\" --runpath \"/home/me/my data\""));
            assert!(text.contains("X-GNOME-Autostart-enabled=true"));
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::path::PathBuf;

    /// 当前用户的 LaunchAgents plist 路径。
    fn entry_path() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join("Library")
            .join("LaunchAgents")
            .join("com.nebula.launcher.plist")
    }

    /// XML 文本转义。
    fn xml_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    /// LaunchAgent plist 内容。
    fn launch_plist(spec: &StartupCommand) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
             \t<key>Label</key><string>com.nebula.launcher</string>\n\
             \t<key>ProgramArguments</key>\n\
             \t<array>\n\
             \t\t<string>{}</string>\n\
             \t\t<string>--runpath</string>\n\
             \t\t<string>{}</string>\n\
             \t</array>\n\
             \t<key>RunAtLoad</key><true/>\n\
             </dict>\n\
             </plist>\n",
            xml_escape(&spec.program),
            xml_escape(&spec.run_dir)
        )
    }

    pub fn enable(spec: &StartupCommand) -> Result<()> {
        let path = entry_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| err(format!("创建自启动目录失败：{e}")))?;
        }
        std::fs::write(&path, launch_plist(spec))
            .map_err(|e| err(format!("写入自启动文件失败：{e}")))?;
        Ok(())
    }

    pub fn disable() -> Result<()> {
        match std::fs::remove_file(entry_path()) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(err(format!("移除自启动文件失败：{e}"))),
        }
    }

    pub fn enabled() -> bool {
        entry_path().is_file()
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    use super::*;

    pub fn enable(spec: &StartupCommand) -> Result<()> {
        let _ = (&spec.program, &spec.run_dir);
        Err(err("当前平台不支持开机自启动"))
    }

    pub fn disable() -> Result<()> {
        Ok(())
    }

    pub fn enabled() -> bool {
        false
    }
}
