//! 机器人插件（`bot-qq` / `bot-napcat` / …）的**公共设施**。
//!
//! 这些能力不依赖任何具体平台，故从各机器人插件里抽出来共用（重复代码只保留一份）：
//!   - 连接状态表（面板 `*_status` 的数据源）与运行期注册表同步；
//!   - 面板沙箱（消息捕获 + 等待异步发送结束）；
//!   - 消息上下文注册表（词库经全局变量取回当前上下文）；
//!   - 「遍历账号词库并执行」的执行器（含 `$调用 <延迟毫秒> <触发词…>` 延迟回调注入）；
//!   - 面板 live API 的处理函数工厂（沙箱 / 状态 / 重载）；
//!   - 机器人库入口的读取（`<数据目录>/package/<库名>/main.n`，见 [`runtime::lib_entry`]）；
//!   - `private/system/config.yaml` 的读取、取值辅助与 JSON 覆盖；
//!   - 账号目录辅助（`admin.txt` / `groups.txt`）、「只执行一次」工具（默认词库由各库 `[f]_初始化` 生成）。
//!
//! 已删除的机器人插件（`bot-qq` 等）的部分原生能力也迁入此处：
//! [`qq`] 模块保留 QQ 官方原生客户端（HTTP API 客户端 / WS 长连接 / 事件分发），
//! 仅供 `nebula-bot-dll` 建原生 QQ 长连接使用。

pub mod api;
pub mod config;
pub mod once;
pub mod qq;
pub mod runtime;

pub use once::run as run_once;
