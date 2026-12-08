# 跨平台存储层：设计与迁移计划

本文处理一个具体问题：`db_*` 经济系统在桌面端写 SQLite、在 wasm 端只写进程内 map，
**同名函数在两端语义不同，且 wasm 端静默不持久化**。方案是把存取下沉成一层
平台无关的存储契约，让业务规则只有一份实现。

相关代码：

| 位置 | 职责 |
| --- | --- |
| `crates/nebula/src/builtins/db.rs` | 桌面端实现：`money` 表 + 通用 `key/data` 表 |
| `crates/nebula/src/builtins/misc.rs` | wasm 兜底：`money_store` 进程内 map |
| `crates/nebula/src/builtins/mod.rs` | `db` 模块带 `#[cfg(not(target_arch = "wasm32"))]`，`misc::register()` 先于 `db::register()` |
| `crates/nebula/src/wasm_api.rs` | wasm 导出入口，当前只有 `dic_run` / `run_dic` |
| `crates/nebula/src/sdk.rs` | C ABI 宿主注入先例：`NebulaInjectFunc` |
| `pkg/管理面板/文档/函数/全局数据库.md` | 唯一的 `db_*` 文档 |

## 1. 现状

### 1.1 两端实现对照

| | 桌面端（`db.rs`） | wasm 端（`misc.rs`） |
| --- | --- | --- |
| 存储介质 | SQLite 文件 `data.db` 的 `money` 表 | 进程内 `Mutex<BTreeMap>` |
| 跨进程 / 刷新 | 保留 | 全部丢失 |
| 排名 | SQL `ORDER BY` | 内存排序 |
| 语义来源 | `db_register` 里一套 SQL | `money_*` 里另一套 Rust |

两套实现各自正确，但**同名函数行为不同**：同一个 `$db_添加$` 在桌面端落盘、在网页端只改内存。
调用方无法从代码上判断自己得到的是哪一份语义。

### 1.2 一个有利事实

`db_*` 六个函数在词库里**零调用**。全仓库只有 `全局数据库.md` 提到它们，
没有任何 `.n` 词库或面板逻辑依赖。这意味着迁移的兼容面极小，可以直接改实现。

### 1.3 已经存在的存储抽象

`db.rs` 里已经有一层通用键值表，比 `money` 表更接近「契约」的形态：

```sql
CREATE TABLE IF NOT EXISTS "{table}" (
  key TEXT PRIMARY KEY, data BLOB NOT NULL, updated_at INTEGER NOT NULL
)
```

配套 `ensure_fs_table` / `fs_upsert` / `fs_read` / `fs_keys`，表名由
`normalize_table_name` 限制为 `^[a-zA-Z0-9_]{1,32}$`。
`fs_files` 表就是这套结构的第一个使用者。

结论：**不需要发明新存储，只需要把这层提成契约，并给 wasm 端补一个后端。**

## 2. 目标与非目标

**目标**

1. `db_*` 的业务规则只有一份实现，两端执行同一段代码。
2. 桌面端行为零变化（含既有 `money` 表里的数据）。
3. wasm 端要么真持久化，要么明确报错 —— **不允许静默写内存**。
4. 契约本身可复用：将来的其它内置需要存储时，直接接这层。

**非目标**

1. 不做跨设备 / 跨浏览器同步。
2. 不做多标签页并发一致性（明确声明不支持，见 5.1）。
3. 不改 `SQLite` 类的公开 API —— 那是面向词库的通用数据库能力，与本文的存储契约是两件事。
4. 不把 `db_*` 迁出引擎改成 `.n` 词库。规则留在 Rust 侧才谈得上「一份实现」。

## 3. 设计

分层见下图（文字版）：

```
经济系统规则（结算 / 排名 / 分页）        ← 一份 Rust 实现，平台无关
        │
存储契约：读 / 写 / 删 / 列 / 导出       ← 五个原语，带命名空间
        │
   ┌────┴────┐
桌面 SQLite   wasm 宿主后端
```

### 3.1 契约定义

新增 `crates/nebula/src/storage.rs`：

```rust
/// 平台无关的键值存储后端。所有方法同步返回，命名空间隔离到库级别。
pub trait Backend: Send + Sync {
    fn get(&self, ns: &str, key: &str) -> Option<Vec<u8>>;
    fn put(&self, ns: &str, key: &str, data: &[u8]) -> Result<(), String>;
    fn del(&self, ns: &str, key: &str) -> Result<(), String>;
    fn keys(&self, ns: &str) -> Vec<String>;
    /// 整表导出：排名 / 分页必须靠它，避免 N 次跨界往返。
    fn snapshot(&self, ns: &str) -> Vec<(String, Vec<u8>)>;
    fn ready(&self) -> bool { true }
}
```

四个约束：

- **同步**。契约里没有 `async`，异步全部在宿主侧消化（见 5.1）。
- **`ns` 必填**。桌面映射成表名，wasm 映射成 key 前缀或独立 database。
- **`snapshot` 是必需项**，不是优化项。`db_查询排名` 要全表排序。
- **`put` 的失败要能冒泡**。写没写进去必须让调用方知道，这是本次要修的核心问题。

### 3.2 桌面实现

`storage.rs` 里给一个 `SqliteBackend`，直接复用 `ensure_fs_table` / `fs_upsert` /
`fs_read` / `fs_keys`，新增一个 `fs_snapshot`（`SELECT key, data FROM "{table}"`）。
连接走现有的 `open_dic_db`，不做连接池改造。

经济系统的键编码：

```
key = "{type}\u{1f}{account}"        // 单元分隔符，避免 type 含 "/" 时的切分歧义
data = balance 的十进制文本         // 与 Value::Int 的文本表示一致
```

### 3.3 wasm 实现

`wasm_api.rs` 新增宿主注入入口：

```rust
#[wasm_bindgen]
pub fn set_storage_backend(backend: JsValue) -> Result<(), JsValue>;
```

宿主提供一个对象，五个方法全部同步返回 JSON 文本：

```js
nebula.set_storage_backend({
  get:      (ns, key) => '{"v":"100"}',        // 未命中返回 'null'
  put:      (ns, key, data) => '{"ok":true}',
  del:      (ns, key) => '{"ok":true}',
  keys:     (ns) => '["a","b"]',
  snapshot: (ns) => '[["a","100"],["b","50"]]',
});
```

用 JSON 信封而不是返回值直接传结构，是为了让 `wasm-bindgen` 的签名保持字符串、
错误可以带消息返回，也方便宿主用自己的语言实现。

未注入时的默认后端有两种策略，需要配置项选择（见 7）：

- `unsupported`（默认）：`db_*` 直接报「当前平台不支持持久化」。**这是止血行为**。
- `memory`：退回进程内 map，并在函数返回值的 JSON 里带 `"临时":true`。

### 3.4 规则实现

`db.rs` 里 money 相关函数改成只依赖 `Backend`：

| 函数 | 契约调用 |
| --- | --- |
| `db_添加` / `db_减少` | `get` → 计算 → `put` |
| `db_设置` | `put` |
| `db_查询`（单账号） | `get` + `snapshot` 算排名 |
| `db_查询`（整表） | `snapshot` |
| `db_查询排名` | `snapshot` → 排序 → 分页 |
| `db_清空经济系统` | `keys` → 逐条 `del`（或 `snapshot` 后 `del`） |

排名规则固定为：**余额降序；同分按账号字典序升序**。这条规则写在 Rust 一处，
两端不会再分叉。

## 4. 迁移阶段

### P0 — 契约落地桌面端（纯重构）

**改动**

- 新增 `crates/nebula/src/storage.rs`（`Backend` trait + `SqliteBackend` + `fs_snapshot`）。
- `db.rs` 的 money 系列改为走 `Backend`，逻辑与原 SQL 等价。
- `misc.rs` 的六个 `db_*` 注册改为 `#[cfg(target_arch = "wasm32")]`，
  避免非 wasm 下先注册再被覆盖（同时让那块 wasm 兜底注释不再需要解释「被覆盖」）。

**数据**

首次访问时做一次性整表迁移，写进 `_nebula_migrations` 打标：

```sql
INSERT OR IGNORE INTO "money_kv" (key, data, updated_at)
SELECT type || char(31) || account, CAST(balance AS TEXT), strftime('%s','now')
FROM "money";
```

`money` 表**不删除**，只作只读回退。迁移失败时回退到直接读 `money` 表。

**验收**

- `cargo test -p nebula --lib -j 1 -- builtins::db builtins::misc` 全过。
- 新增测试：`money` 表预置数据 → 走新路径读取 → 余额与排名与原实现逐字段相同。
- 新增测试：同一个账号连续 `db_添加` / `db_减少` 后，`db_查询排名` 的分页边界与旧实现一致。
- `db_*` 在非 wasm 下不再有「先注册后覆盖」的日志噪音。

**回滚**

`money` 表未删，把 `db.rs` 的调用点切回原 SQL 即可，无需数据回滚。

### P1 — wasm 后端接入

**改动**

- `wasm_api.rs` 加 `set_storage_backend`。
- `storage.rs` 加 `HostBackend`，把五个调用转成 JSON 信封。
- 未注入时按配置走 `unsupported` 或 `memory`。

**验收**

- 一个浏览器侧最小样例：注入 localStorage 后端 → `$db_添加$` → 刷新页面 → `$db_查询$` 读到原值。
- 不注入时 `$db_添加$` 返回明确错误，**不静默成功**。
- 注入方法签名错误（少一个方法）时，注册阶段就报错，而不是运行到一半才炸。

**回滚**

`set_storage_backend` 未调用时行为等同 P0 之前的 `memory`（若配置为 `memory`），
或明确报错（若配置为 `unsupported`）。不涉及数据。

### P2 — 版本与文档

**改动**

- `LIB_ADAPTER_VERSION` 由 2 升到 3（`crates/nebula/src/lib.rs`）。
- 库根 `nebula.ini` 的 `适配版本 = 3`，面板库管理卡片会出现升级提示。
- 重写 `全局数据库.md`：写明 `临时` 字段、排名规则、wasm 端的三种宿主观形态。
- `docs/semantics.md` 增加一节「存储契约」，说明本层不属于 `.n` 语言语义。

**验收**

- `nebula doc --check` 通过（库版本三处一致）。
- 低版本库加载时出现 `NEB0101` 警告，不再静默运行。

### P3 — Web 端联调

依赖宿主形态确定（见 7）。这一阶段的具体内容在形态确定后补写，避免现在写空话。

## 5. 关键决策

### 5.1 同步 / 异步

IndexedDB 是异步的，引擎是同步的。唯一可行解是宿主侧**内存镜像 + 写穿**：

- 初始化时一次 `getAll` 把整库预载进 `Map`；
- 引擎的 `get` / `keys` / `snapshot` 全部读内存，同步返回；
- `put` / `del` 先改内存再排队异步 flush，flush 失败只记录、不回滚内存（避免引擎中途看到不一致状态）。

**一致性模型（必须写进文档与测试）**

- 单实例内强一致；
- 页面崩溃 / 刷新可能丢最后一次 flush；
- **多标签页并发不安全**，明确不支持。

这三条与桌面端 SQLite 的差异只体现在崩溃窗口，属于同一量级的语义。

### 5.2 为什么必须有 `snapshot`

若只提供 `keys` + 逐键 `get`，`db_查询排名` 在 1000 个账号时要跨 1001 次 JS 边界。
`snapshot` 把跨界压到 1 次：桌面一条 SQL，wasm 一次 `getAll`。

### 5.3 命名空间编码

`ns` 在桌面映射为表名，受 `normalize_table_name` 的 `^[a-zA-Z0-9_]{1,32}$` 限制。
经济系统的 `type` 参数（如「金币」）是**数据不是表名**，因此：

- 表名固定为 `money_kv`；
- `type` 编进 key，用 `\u{1f}` 分隔，避免 `type` 含 `/` 或空串时切分歧义。

### 5.4 不迁出引擎

把 `db_*` 写进 `.n` 词库看起来更「解耦」，但会让排名 / 分页规则散到词库层，
每个库可以改一份，反而破坏「一份实现」。规则留 Rust，只把存取下沉，是本方案的支点。

## 6. 风险与缓解

| 风险 | 影响 | 缓解 |
| --- | --- | --- |
| IndexedDB 异步阻抗 | 引擎看到中间态 | 内存镜像 + 写穿；一致性模型写进文档与测试 |
| 迁移脚本在旧数据上失败 | 读不到历史余额 | `money` 表只读保留，失败即回退旧路径 |
| 宿主未注入时静默成功 | 用户以为存上了 | 默认 `unsupported` 报错；`memory` 必须在返回值带 `临时` 标记 |
| 表名规则与 `type` 冲突 | 中文 type 建表失败 | 固定表名 `money_kv`，type 只进 key |
| `适配版本` 升级误伤存量库 | 大面积 NEB0101 | P2 单独一步；面板卡片给明确升级指引 |

## 7. 开放问题

1. **web 端宿主形态未定**，直接决定 P1 的实现方式：

   | 形态 | 宿主是谁 | P1 的实现 |
   | --- | --- | --- |
   | 浏览器跑 wasm 引擎 | JS | `set_storage_backend` + IndexedDB / localStorage |
   | 服务端 wasm 沙箱 | Rust | 直接给 `SqliteBackend`，跳过注入 |
   | `NebulaCloudServe` 无状态渲染 | 无 | 不给存储，`db_*` 一律报不支持 |

2. **默认后端策略**：`unsupported` 还是 `memory`？建议 `unsupported`，
   理由是静默写内存比报错更危险。但这会让现有网页端 `db_*` 调用从「行为不对」变成「直接失败」，
   需要确认没有线上词库依赖它。

3. **是否需要 `del` 的批量原语**：`db_清空经济系统` 目前是 `keys` + 逐条 `del`，
   数据量大时跨界次数线性增长。是否加 `clear(ns)` 需要看实际账号规模。

## 8. 测试策略

- **契约层**：给 `Backend` 写一套共用用例（读未命中、写后读、删除、`keys` 前缀、
  `snapshot` 与逐键读一致），两个后端各跑一遍。这是防两端分叉的主要手段。
- **规则层**：排名 / 分页 / 负数余额 / 同分字典序，用固定数据集对桌面与 memory 后端
  断言同一份期望输出。
- **迁移层**：预置 `money` 表 → 触发迁移 → 断言 `money_kv` 行数与余额逐条相等。
- **wasm**：`dic_run` 级别的最小样例，注入假后端验证五个方法都被调用到。

## 9. 附录：现有 `money` 表

```sql
CREATE TABLE IF NOT EXISTS "money" (
  type    TEXT    NOT NULL,
  account TEXT    NOT NULL,
  balance INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (type, account)
)
```

`type` 与 `account` 均为任意文本；`balance` 是 i64，允许负数。
现有六个函数：`db_添加` / `db_减少` / `db_设置` / `db_查询` / `db_查询排名` / `db_清空经济系统`。
