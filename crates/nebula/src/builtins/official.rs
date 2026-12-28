//! 官方能力包兼容映射（O 线）：内置兼容入口归属哪个官方包、迁移后的命名空间入口。

/// 一条官方包兼容映射：内置兼容入口 → 官方包名与迁移后的入口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfficialCompat {
    /// 引擎仍内置的兼容入口名。
    pub builtin: &'static str,
    /// 官方能力包（平铺文件夹名）。
    pub package: &'static str,
    /// 迁移后的官方包入口写法。
    pub replacement: &'static str,
}

/// 全部官方包兼容入口映射（按包名、内置名排序稳定）。
pub const OFFICIAL_COMPAT: &[OfficialCompat] = &[
    // 官方机器人总线
    OfficialCompat { builtin: "机器人移除", package: "官方机器人总线", replacement: "$机器人总线.移除$" },
    OfficialCompat { builtin: "机器人状态", package: "官方机器人总线", replacement: "$机器人总线.状态$" },
    OfficialCompat { builtin: "注册机器人", package: "官方机器人总线", replacement: "$机器人总线.注册$" },
    OfficialCompat { builtin: "重载机器人", package: "官方机器人总线", replacement: "$机器人总线.重载$" },
    // 官方数据库
    OfficialCompat { builtin: "创建mongodb", package: "官方数据库", replacement: "$数据库.创建mongodb$" },
    OfficialCompat { builtin: "创建mysql", package: "官方数据库", replacement: "$数据库.创建mysql$" },
    OfficialCompat { builtin: "创建redis", package: "官方数据库", replacement: "$数据库.创建redis$" },
    OfficialCompat { builtin: "打开sqlite", package: "官方数据库", replacement: "$数据库.打开sqlite$" },
    OfficialCompat { builtin: "打开数据库", package: "官方数据库", replacement: "$数据库.打开$" },
    OfficialCompat { builtin: "读sqlite", package: "官方数据库", replacement: "$数据库.读sqlite$" },
    OfficialCompat { builtin: "写sqlite", package: "官方数据库", replacement: "$数据库.写sqlite$" },
    // 官方HTTP
    OfficialCompat { builtin: "取消路由", package: "官方HTTP", replacement: "$HTTP.取消路由$" },
    OfficialCompat { builtin: "终止服务器", package: "官方HTTP", replacement: "$HTTP.终止服务器$" },
    OfficialCompat { builtin: "创建WS", package: "官方HTTP", replacement: "$HTTP.创建WS$" },
    OfficialCompat { builtin: "创建服务器", package: "官方HTTP", replacement: "$HTTP.创建服务器$" },
    OfficialCompat { builtin: "注册WS", package: "官方HTTP", replacement: "$HTTP.注册WS$" },
    OfficialCompat { builtin: "注册路由", package: "官方HTTP", replacement: "$HTTP.注册路由$" },
    OfficialCompat { builtin: "WS连接", package: "官方HTTP", replacement: "$HTTP.WS连接$" },
];

/// 查询某个内置名对应的官方包兼容映射。
pub fn official_compat_of(name: &str) -> Option<&'static OfficialCompat> {
    OFFICIAL_COMPAT.iter().find(|c| c.builtin == name)
}

/// 按官方包分组列出兼容入口：`(包名, 内置入口列表)`。
pub fn official_packages() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut out: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
    for c in OFFICIAL_COMPAT {
        match out.iter_mut().find(|(pkg, _)| *pkg == c.package) {
            Some((_, list)) => list.push(c.builtin),
            None => out.push((c.package, vec![c.builtin])),
        }
    }
    out
}
