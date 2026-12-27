# Shizuku检查

| 函数名 | 可传参数 | 是否会报错 | 返回类型 | 详细介绍 |
| --- | --- | --- | --- | --- |
| `$Shizuku检查$` | 无 | 是 | JSON | 无 |

检查 Shizuku 是否在运行、Nebula 是否已获授权，返回 JSON 文本。

```n
s:$Shizuku检查$
如果:$JSON判断 %s%$
    可用:$JSON解析 %s% available$
    已授权:$JSON解析 %s% granted$
    版本:$JSON解析 %s% version$
如果尾
```

返回字段：

| 字段 | 含义 |
| ---- | ---- |
| `available` | Shizuku 服务正在运行 |
| `granted` | Nebula 已获 Shizuku 授权 |
| `version` | Shizuku API 版本，服务未运行时为 `0` |

> 未安装或未启动 Shizuku 时返回 `{"available":false,"granted":false,"version":0}`，不抛错。
>
> 只由 Android 宿主注入，桌面启动器没有该函数；属内置高危函数，能力策略按「设备信息」管控。
