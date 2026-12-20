# monitor_save

面板事件：按请求数据里的 `enabled`（布尔）开启或关闭运行监听，并写入 `private/system/config/运行监听.json`，返回最新状态（同 `monitor_status`）。

```json
{"enabled": true}
```

- 开启后开始拦截新的词库执行；关闭后停止采集并恢复内存统计开关。
- 文件中已开启的监听在下次应用启动时自动恢复。
