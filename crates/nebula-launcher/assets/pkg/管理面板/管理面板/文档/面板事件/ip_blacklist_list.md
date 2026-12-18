# ip_blacklist_list

面板 WebSocket 接口：列出 IP 黑名单（存 `data.db` 的 `security/ip_blacklist`，逗号分隔的来源 IP）。命中黑名单即拒绝所有面板接口（本机回环地址不受限制）。详见 [安全检查](../安全检查.md)。
