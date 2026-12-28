use super::*;

pub(super) fn denial_error(cap: Cap, resource: &str, func: &str) -> EngineError {
    let resource = if resource.trim().is_empty() {
        "任意"
    } else {
        resource
    };
    let msg = format!(
        "权限不足：{} 需要 {}（函数 {}）",
        cap, resource, func
    );
    EngineError::new(
        crate::runtime::core::value::ErrorValue::new(
            crate::runtime::core::value::error_kind::PERMISSION,
            msg,
        )
        .encode(),
    )
}

// ---------------------------------------------------------------------------
// 内置函数 / 原生方法映射
// ---------------------------------------------------------------------------

/// 路径类内置函数 → 能力。返回 None 表示未声明，不再默认按「文件读」放行。
pub(super) fn builtin_path_cap(name: &str) -> Option<Cap> {
    Some(match name {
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
        | "创建mysql"
        | "程序信息"
        | "输出静态" => Cap::FsRead,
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
        _ => return None,
    })
}

/// 高危函数 → 能力表；未映射的高危函数一律默认拒绝。
pub(super) const HIGH_RISK_CAPS: &[(&str, Cap)] = &[
    ("创建执行", Cap::StateShared),
    ("设置一键隔离", Cap::SysConfig),
    ("全局变量", Cap::SysConfig),
    ("设置自启动", Cap::SysConfig),
    ("设置后台", Cap::SysConfig),
    ("执行网页词库", Cap::CodeLoad),
    ("调试执行", Cap::CodeLoad),
    ("调试会话", Cap::CodeLoad),
    ("执行PHP网页词库", Cap::CodeLoad),
    ("执行PHP网页词库文件", Cap::CodeLoad),
    ("STOP", Cap::StateShared),
    ("重启", Cap::StateShared),
    ("添加定时任务", Cap::TaskSpawn),
    ("删除定时任务", Cap::TaskSpawn),
    ("定时任务列表", Cap::TaskSpawn),
    ("创建WS", Cap::NetListen),
    ("注册WS", Cap::NetListen),
    ("创建服务器", Cap::NetListen),
    ("注册路由", Cap::NetListen),
    ("取消路由", Cap::NetListen),
    ("终止服务器", Cap::NetListen),
    ("WS连接", Cap::NetOut),
    ("设置Ngrok", Cap::NetOut),
    // 进程级临时键值：写入即影响后续所有执行，按共享状态管控。
    ("临时写", Cap::StateShared),
    ("回收库", Cap::StateShared),
    ("开启运行监听", Cap::StateShared),
    ("关闭运行监听", Cap::StateShared),
    ("清空运行监听", Cap::StateShared),
    ("监视目录", Cap::StateShared),
    ("注册机器人", Cap::StateShared),
    ("重载机器人", Cap::StateShared),
    ("机器人移除", Cap::StateShared),
    ("设置工作目录", Cap::FsWrite),
    ("PHP", Cap::ProcSpawn),
    ("Python", Cap::ProcSpawn),
    ("执行DEX", Cap::ProcSpawn),
    ("Shizuku执行", Cap::ProcSpawn),
    ("音频转Silk", Cap::ProcSpawn),
    ("Shizuku检查", Cap::DeviceInfo),
    ("设备信息", Cap::DeviceInfo),
    ("设备电量", Cap::DeviceInfo),
    ("进程列表", Cap::DeviceInfo),
    ("进程信息", Cap::DeviceInfo),
    ("回收站", Cap::FsDelete),
    ("打开浏览器", Cap::UiBrowser),
    ("发送通知", Cap::UiNotify),
];

/// 高危但不在路径 / 网络 / 进程表里的函数 → 能力；未映射的高危函数一律默认拒绝。
pub(super) fn high_risk_cap(name: &str) -> Option<Cap> {
    HIGH_RISK_CAPS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, cap)| *cap)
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

/// 路径语义能力：需要 `@/` 展开、内存数据库跳过等运行期特例。
fn is_path_cap(cap: Cap) -> bool {
    matches!(
        cap,
        Cap::FsRead
            | Cap::FsWrite
            | Cap::FsDelete
            | Cap::FsList
            | Cap::FsMeta
            | Cap::DbRead
            | Cap::CodeLoad
    )
}

/// 内置函数统一能力守卫：由 sandbox::guard_call 在旧沙箱检查之前调用。
///
/// 优先读取目录元数据里的能力声明；未声明能力的普通函数直接放行，
/// 路径表里出现但没有能力声明的函数按缺失处理（不再兜底 `FsRead`）。
pub fn guard_builtin(name: &str, inputs: &crate::runtime::core::inputs::Args) -> Result<()> {
    if !enforcing() {
        return Ok(());
    }
    super::catalog::ensure_catalog();
    let meta = crate::runtime::registry::find_meta(name);
    let caps: &'static [crate::runtime::registry::CapUse] =
        meta.as_ref().map(|m| m.caps).unwrap_or(&[]);
    if caps.is_empty() {
        if crate::security::sandbox::PATH_FUNCS
            .iter()
            .any(|rule| rule.0 == name)
            && builtin_path_cap(name).is_none()
        {
            return Err(EngineError::new(format!(
                "能力声明缺失：路径函数 {} 未在目录中声明能力",
                name
            )));
        }
        return Ok(());
    }
    // 旧表里只进黑名单、没有映射能力的函数维持「无条件拒绝」。
    if caps.len() == 1 && caps[0].cap == Cap::StateShared.code() && caps[0].arg_indexes.is_empty() {
        return Err(denial_error(Cap::StateShared, "任意", name));
    }
    let mongo_uri = crate::security::sandbox::mongo_open_uri(name, inputs);
    let redis_addr = crate::security::sandbox::redis_open_addr(name, inputs);
    let mongo_or_redis = mongo_uri
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        || redis_addr
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
    let mut net_declared = false;
    for use_ in caps {
        let Some(cap) = Cap::parse(use_.cap) else {
            return Err(EngineError::new(format!(
                "能力声明无效：函数 {} 使用了未知能力代码 {}",
                name, use_.cap
            )));
        };
        if matches!(cap, Cap::NetOut | Cap::NetListen) {
            net_declared = true;
            let Some(&idx) = use_.arg_indexes.first() else {
                continue;
            };
            let raw = inputs.string(idx as usize);
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let resource = if use_.net_resource {
                net_resource(cap, name, raw)
            } else if raw.split_whitespace().count() > 1 {
                raw.split_whitespace().next().unwrap_or(raw).to_string()
            } else {
                raw.to_string()
            };
            check(cap, &resource, name)?;
            continue;
        }
        if is_path_cap(cap) {
            // MongoDB / Redis 的「路径」参数实际是连接地址，交给后面的网络校验。
            if mongo_or_redis {
                continue;
            }
            for &idx in use_.arg_indexes {
                // `@/` 按当前词库资源根展开后再做能力校验。
                let expanded = crate::builtins::expand_at_path(&inputs.string(idx as usize));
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
            continue;
        }
        // 进程 / 共享状态 / 系统配置等：取第 1 参首个词作为资源。
        let raw = if use_.arg_indexes.is_empty() {
            String::new()
        } else {
            first_arg(inputs).unwrap_or_default()
        };
        let resource = if raw.is_empty() {
            "任意".to_string()
        } else {
            raw
        };
        check(cap, &resource, name)?;
    }
    if mongo_or_redis && !net_declared {
        if let Some(raw) = mongo_uri.as_deref() {
            let raw = raw.trim();
            if !raw.is_empty() {
                check(Cap::NetOut, &net_resource(Cap::NetOut, name, raw), name)?;
            }
        } else if let Some(raw) = redis_addr.as_deref() {
            let raw = raw.trim();
            if !raw.is_empty() {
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
