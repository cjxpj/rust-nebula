# firewall_save_config

面板 WebSocket 接口：保存访问防火墙配置（`security/firewall`）。启用时没有词库（路径为空或文件不存在）会自动生成默认防火墙词库，并在保存结果里回填 `dic_path` 与 `generated`。详见 [安全检查](../安全检查.md)。
