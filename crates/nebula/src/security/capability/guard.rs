use super::*;

pub(super) fn denial_error(cap: Cap, resource: &str, func: &str) -> EngineError {
    let resource = if resource.trim().is_empty() {
        "任意"
    } else {
        resource
    };
    EngineError::new(format!(
        "权限不足：{} 需要 {}（函数 {}）",
        cap, resource, func
    ))
}

// ---------------------------------------------------------------------------
// 内置函数 / 原生方法映射
// ---------------------------------------------------------------------------

/// 路径类内置函数 → 能力。未列出的新路径函数按最保守的「文件读」处理。
pub(super) fn builtin_path_cap(name: &str) -> Cap {
    match name {
        "读"
        | "读文件"
        | "读文件_随机一行"
        | "读文件_行数"
        | "读文件行"
        | "读文件范围"
        | "读文件MD5"
        | "读文件SHA256"
        | "读文件SHA512"
        | "读字节"
        | "读图片"
        | "读配置"
        | "配置值"
        | "配置节"
        | "词库信息"
        | "校验配置"
        | "加载证书"
        | "加载域名证书"
        | "设置客户端证书"
        | "创建mysql" => Cap::FsRead,
        "写" | "写文件" | "读写" | "追加字节" | "输出文件" | "写图片" | "写配置" | "配置密钥"
        | "删配置节" | "B64写文件" | "追加文件" | "追加写文件" | "创建文件夹" | "搜索文件"
        | "设置文件属性" | "复制粘贴" | "重命名" | "解压" | "全部解压" | "下载文件"
        | "加文件锁" | "临时写文件" | "打开文件" => Cap::FsWrite,
        "删除文件" | "删除文件夹" | "清理临时目录" => Cap::FsDelete,
        "文件夹列表" | "文件列表" => Cap::FsList,
        "存在文件" | "存在文件夹" | "存在文件或文件夹" | "文件属性" | "文件夹大小" | "文件大小" => {
            Cap::FsMeta
        }
        "打开sqlite" | "打开数据库" => Cap::DbRead,
        "执行词库文件" | "执行词库函数" | "执行网页词库文件" => Cap::CodeLoad,
        _ => Cap::FsRead,
    }
}

/// 高危但不在路径/网络/进程表里的函数 → 能力；未映射的高危函数一律默认拒绝。
pub(super) fn high_risk_cap(name: &str) -> Option<Cap> {
    Some(match name {
        "创建执行" => Cap::StateShared,
        "设置一键隔离" | "全局变量" | "设置自启动" | "设置后台" => Cap::SysConfig,
        "执行网页词库" => Cap::CodeLoad,
        "STOP" | "重启" => Cap::StateShared,
        "添加定时任务" | "删除定时任务" | "定时任务列表" => Cap::TaskSpawn,
        "创建WS" | "注册WS" | "创建服务器" | "注册路由" | "取消路由" | "终止服务器" => {
            Cap::NetListen
        }
        "WS连接" | "设置Ngrok" => Cap::NetOut,
        // 进程级临时键值：写入即影响后续所有执行，按共享状态管控。
        "临时写" => Cap::StateShared,
        "回收库" | "开启运行监听" | "关闭运行监听" | "清空运行监听" => Cap::StateShared,
        "监视目录" | "注册机器人" | "重载机器人" | "机器人移除" => Cap::StateShared,
        // 调试执行会加载并运行一份词库，等价于执行词库代码。
        // 调试会话起独立 DAP 子进程跑同一份代码，按同一能力管控。
        "调试执行" | "调试会话" | "执行PHP网页词库" | "执行PHP网页词库文件" => Cap::CodeLoad,
        "设置工作目录" => Cap::FsWrite,
        "PHP" | "Python" | "执行DEX" | "Shizuku执行" | "音频转Silk" => Cap::ProcSpawn,
        "Shizuku检查" | "设备信息" | "设备电量" => Cap::DeviceInfo,
        // 进程快照只暴露系统信息，按设备信息管控；结束进程属进程能力，见 PROCESS_EXEC。
        "进程列表" | "进程信息" => Cap::DeviceInfo,
        "回收站" => Cap::FsDelete,
        "打开浏览器" => Cap::UiBrowser,
        "发送通知" => Cap::UiNotify,
        _ => return None,
    })
}

pub(super) fn first_arg(inputs: &crate::runtime::core::inputs::Args) -> Option<String> {
    let raw = inputs.string(1);
    let raw = raw.trim();
    if raw.is_empty() {
        None
    } else {
        Some(raw.split_whitespace().next().unwrap_or(raw).to_string())
    }
}

/// 内置函数统一能力守卫：由 sandbox::guard_call 在旧沙箱检查之前调用。
pub fn guard_builtin(name: &str, inputs: &crate::runtime::core::inputs::Args) -> Result<()> {
    if !enforcing() {
        return Ok(());
    }
    let mut mapped = false;
    // MongoDB / Redis 的连接参数是地址：`打开数据库 "mongodb|redis" 地址` 不按文件路径校验。
    let mongo_uri = crate::security::sandbox::mongo_open_uri(name, inputs);
    let redis_addr = crate::security::sandbox::redis_open_addr(name, inputs);
    if let Some(rule) = crate::security::sandbox::PATH_FUNCS
        .iter()
        .find(|rule| rule.0 == name)
    {
        mapped = true;
        if mongo_uri.is_none() && redis_addr.is_none() {
            let cap = builtin_path_cap(name);
            for &i in rule.1.iter() {
                // `@/` 按当前词库资源根展开后再做能力校验。
                let expanded = crate::builtins::expand_at_path(&inputs.string(i));
                let raw = expanded.trim();
                if raw.is_empty() {
                    continue;
                }
                if matches!(name, "打开sqlite" | "打开数据库")
                    && crate::security::sandbox::is_memory_database_path(raw)
                {
                    continue;
                }
                check(cap, raw, name)?;
            }
        }
    }
    let mut net_mapped = false;
    if let Some(rule) = crate::security::sandbox::NET_FUNCS.iter().find(|rule| rule.0 == name) {
        mapped = true;
        net_mapped = true;
        let raw = inputs.string(rule.1);
        let raw = raw.trim();
        if !raw.is_empty() {
            check(Cap::NetOut, &net_resource(Cap::NetOut, name, raw), name)?;
        }
    }
    if !net_mapped {
        if let Some(raw) = mongo_uri.as_deref() {
            let raw = raw.trim();
            if !raw.is_empty() {
                mapped = true;
                check(Cap::NetOut, &net_resource(Cap::NetOut, name, raw), name)?;
            }
        } else if let Some(raw) = redis_addr.as_deref() {
            let raw = raw.trim();
            if !raw.is_empty() {
                mapped = true;
                let net_func = if name == "打开数据库" {
                    "创建redis"
                } else {
                    name
                };
                check(
                    Cap::NetOut,
                    &net_resource(Cap::NetOut, net_func, raw),
                    name,
                )?;
            }
        }
    }
    if crate::security::sandbox::PROCESS_EXEC.contains(&name) {
        mapped = true;
        let resource = first_arg(inputs).unwrap_or_else(|| "任意".to_string());
        check(Cap::ProcSpawn, &resource, name)?;
    }
    if mapped {
        return Ok(());
    }
    if let Some(cap) = high_risk_cap(name) {
        let raw = first_arg(inputs).unwrap_or_default();
        let resource = match cap {
            Cap::NetOut | Cap::NetListen => net_resource(cap, name, &raw),
            _ => {
                if raw.is_empty() {
                    "任意".to_string()
                } else {
                    raw
                }
            }
        };
        check(cap, &resource, name)?;
    } else if crate::security::sandbox::is_blocked(name) {
        return Err(denial_error(Cap::StateShared, "任意", name));
    }
    Ok(())
}

pub(super) fn native_path_cap(class: &str, method: &str) -> Cap {
    if matches!(class, "事件" | "词库函数" | "机器人") {
        return Cap::CodeLoad;
    }
    if method.contains("删除") {
        return Cap::FsDelete;
    }
    if ["写", "解压", "压缩", "添加", "重置"]
        .iter()
        .any(|keyword| method.contains(keyword))
    {
        return Cap::FsWrite;
    }
    Cap::FsRead
}

pub(super) fn native_arg<'a>(args: &'a [String], index: usize) -> &'a str {
    args.get(index).map(String::as_str).unwrap_or("").trim()
}

/// 原生方法统一能力守卫：由 sandbox::guard_native 在旧守卫之前调用。
pub fn guard_native_cap(
    class: &str,
    method: &str,
    guard: &NativeGuard,
    args: &[String],
) -> Result<()> {
    if !enforcing() {
        return Ok(());
    }
    let func = format!("{class}.{method}");
    let path_cap = native_path_cap(class, method);
    let path = |indexes: &[usize]| -> Result<()> {
        for &i in indexes {
            let raw = native_arg(args, i);
            if raw.is_empty() {
                continue;
            }
            check(path_cap, raw, &func)?;
        }
        Ok(())
    };
    let net = |indexes: &[usize]| -> Result<()> {
        for &i in indexes {
            let raw = native_arg(args, i);
            if raw.is_empty() {
                continue;
            }
            check(Cap::NetOut, &net_resource(Cap::NetOut, &func, raw), &func)?;
        }
        Ok(())
    };
    match guard {
        NativeGuard::Path(indexes) => path(indexes)?,
        NativeGuard::Net(indexes) => net(indexes)?,
        NativeGuard::PathAndNet { path: p, net: n } => {
            path(p)?;
            net(n)?;
        }
        NativeGuard::Process => {
            let raw = native_arg(args, 0);
            let resource = if raw.is_empty() {
                "任意".to_string()
            } else {
                raw.split_whitespace().next().unwrap_or(raw).to_string()
            };
            check(Cap::ProcSpawn, &resource, &func)?;
        }
        NativeGuard::DbPath(index) => {
            let raw = native_arg(args, *index);
            if raw.is_empty() || crate::security::sandbox::is_memory_database_path(raw) {
                return Ok(());
            }
            check(Cap::DbRead, raw, &func)?;
        }
        NativeGuard::None => {}
    }
    Ok(())
}
