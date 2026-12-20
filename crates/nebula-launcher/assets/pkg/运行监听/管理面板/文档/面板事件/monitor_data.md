# monitor_data

面板事件：返回当前运行快照 JSON，供「运行监听」页面每秒轮询。

- `summary`：`active_runs` / `total_runs` / `active_libraries` / `cpu_ms` / `mem_bytes` / `mem_peak_bytes` 汇总。
- `libraries`：按库聚合的运行中实例、CPU、内存与词库文件列表。
- `runs`：运行中与最近结束的实例列表，含 `id` / `running` / `thread` / `library` / `dict` / `path` / `function` / `line` / `line_text` / `cpu_ms` / `cpu_percent` / `mem_bytes` / `mem_peak_bytes` / `mem_source` / `duration_ms` / `started_at` / `ended_at` / `stack` / `vars`；`vars` 中的类实例、映射、列表等会展开到子项。
- `enabled`：监听是否开启；关闭时页面据此收起数据区。
