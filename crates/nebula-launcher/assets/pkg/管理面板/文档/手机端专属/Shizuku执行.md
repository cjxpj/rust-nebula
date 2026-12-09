# Shizuku执行

| 函数名 | 可传参数 | 是否会报错 | 返回类型 | 详细介绍 |
| --- | --- | --- | --- | --- |
| `$Shizuku执行$` | 命令 | 是 | 文本 | 无 |

用 Shizuku 的 shell 权限执行一条命令，返回命令输出。

```n
$Shizuku执行 "settings put global airplane_mode_on 1"$
包:$Shizuku执行 "pm list packages -3"$
```

只接受 1 个参数，整条命令要加引号，经 `sh -c` 执行。

返回规则：

- 退出码 `0`：返回输出文本（已去掉首尾空白），无输出时为 `[ok]`
- 退出码非 `0`：输出后追加 `[exit=码]`，无输出时只返回 `[exit=码]`
- Shizuku 未运行 / 未授权：返回以 `错误: ` 开头的提示文本

> stdout 与 stderr 合并返回，失败也不抛错，调用方需自行判断文本。
>
> 需要先安装 Shizuku App 并在其中授权 Nebula，可用 [Shizuku检查](Shizuku检查.md) 判断状态。
>
> 只由 Android 宿主注入，桌面启动器没有该函数；属内置高危函数，`$创建执行$` 的沙箱默认拦截，能力策略按「进程启动」管控。
