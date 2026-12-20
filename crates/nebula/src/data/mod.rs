//! 数据源与数据校验：SQLite / MySQL 连接池与 JSON Schema 校验。

#[cfg(all(feature = "sqlite", not(target_arch = "wasm32")))]
pub mod db_pool;
pub mod jsonschema;
#[cfg(all(feature = "mysql", not(target_arch = "wasm32")))]
pub mod mysql_pool;
