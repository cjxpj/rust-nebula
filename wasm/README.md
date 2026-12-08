# Nebula WebAssembly 平台端

> **状态：已可构建，产出 wasm 包。** 本目录是**独立 Rust 工程**（`Cargo.toml` 内含空 `[workspace]` 表），
> 不属于仓库根 workspace，不参与 `cargo build --workspace` / `cargo test --workspace`。

## 定位

把 `nebula` 的**执行词库**能力封装为 WebAssembly，供浏览器 / Node 侧 JS 调用。

## 导出接口

```rust
// wasm/src/lib.rs —— 唯一的导出层，函数体只有一行「调引擎」
#[wasm_bindgen] pub fn run_dic(text: &str) -> String                 // = dic_run("main.n", text, "main")
#[wasm_bindgen] pub fn dic_run(path: &str, content: &str, trigger: &str) -> String
#[wasm_bindgen] pub fn set_storage_backend(backend: JsValue) -> Result<(), JsValue>
```

**不要**在引擎侧再开一个 `#[wasm_bindgen]` 入口（原先 `crates/nebula/src/wasm_api.rs` 已删除）：
两份导出会悄悄漂移，`set_storage_backend` 就曾只存在于引擎侧、不在产物里。
`tools/check-bindings.js` 会在构建后比对源码与产物，防止再次发生。

引擎侧通过 `cfg(not(target_arch = "wasm32"))` 裁剪了依赖原生 C 库 / 系统能力的模块与内置函数，
wasm 包只包含「解析 → 编译 → 字节码 VM 执行」这条链路：

| 保留（wasm 可用） | 裁剪（非 wasm 专有） |
| --- | --- |
| `parser`/`ast`/`compile`/`vm`/`interp`/`runner`、`value`/`model`/`inputs`、`funcs`、`计数`/`判断`/`template`/`format`/`ir`/`sandbox`、`layout`/`imports`/`archive` | `globaldb`(SQLite)、`extloader`(动态库)、`httpd`/`ws`/`webdic`(TCP 服务端)、`runtime_bus`(调度线程)、`engine`/`plugin`/`dic_debug` |
| 内置函数：`自然对数`/`变量`/`flow`/`math`/`string`/`regexp`/`sort`/`json`/`编码`/`file`(本地)/`config`/`info`/`cmd`/`time`/`rand`/`zip`/`crypto`/`misc`(除定时任务)/`extra`(除中文转拼音)/`money`/`二维码矩阵` | 内置函数：`db`(SQLite/MySQL)、`net`/`http`(HTTP 客户端)、`server`(创建服务器/创建WS)、`ext`(邮件/HTML/Markdown)、`dns`、`image`(图片/画布字体)、`中文转拼音`，以及 `下载文件`/网络图片等 |
| 依赖：`正则`/`serde`/`rsa`/`ed25519`/`chacha20poly1305`/`encoding_rs` 等纯 Rust 库 | 依赖：`rusqlite`/`mysql`/`libloading`/`tungstenite`/`native-tls`/`ureq`/`comrak`/`html5ever`/`image`/`ab_glyph`/`pinyin`（均在引擎 `Cargo.toml` 的 `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]` 段） |

> `money` 模块是平台无关的，wasm 下同样注册 `db_*`，存取走宿主注入的后端（见「宿主存储后端」）。
>
> **图片 / 画布字体 / 中文转拼音已被裁掉**（体积占大头）。wasm 下它们的表现不一致，
> 迁移已有词库时要留意：
>
> | 调用形式 | 表现 |
> | --- | --- |
> | 内置函数 `$图片缩放$` / `$中文转拼音$` | **原样输出** `$...$`，不报错（引擎对未定义函数的既有约定） |
> | 类型方法 `%文本%.转PNG` | 明确报错「不存在类型函数：转PNG」 |
> | 画布方法 `%画布%.二维码` | 不可用（画布本身依赖 `image`） |
>
> 需要在 Web 端做图片/拼音处理时，应放到宿主侧调用对应 JS 库，而不是依赖引擎内置。
>
> **二维码例外**：它被拆成独立模块 `builtins/qr.rs`，只依赖 `qrcode`，wasm 下同样可用。
> 但出口不是图片，而是模块矩阵，由宿主自己渲染：
>
> ```js
> run_dic(`
> 矩阵:$二维码矩阵 "https://example.com" H$
> 返回 %矩阵%`);
> // {"大小":33,"模块":["1111111010101…","…"]}  1=深色模块，0=浅色
> ```
>
> 画到 `<canvas>` 时按矩阵逐格填色即可，引擎不做图片编解码。
>
> wasm 目标额外启用 `getrandom` 的 `js` 后端与 `uuid` 的 `js` 特性（`rand`/`uuid` 在
> `wasm32-unknown-unknown` 上需要由 JS 提供随机源）。

## 平台限制

`wasm32-unknown-unknown` 既没有时钟也没有线程，写内置函数时要注意：

- `std::time::Instant::now()` / `SystemTime::now()` **一调用就 panic**
  （std 的 "time not implemented on this platform"）。引擎统一走
  `util::monotonic_secs()`：桌面以首次取值为基准保持单调，wasm 取 JS `Date.now()`。
  新增计时代码不要再直接用 `Instant` / `SystemTime`。
- `std::thread::spawn` / `thread::sleep` 不可用；依赖它们的模块
  （`server` / `ext` / `runtime_bus` 等）已在非 wasm 裁剪掉。
- 编译缓存没有磁盘层；内存 TTL 判断用的是同一套单调秒。

这些限制不满足时，产物能构建成功但一执行就 `RuntimeError: unreachable`
（`panic=abort` 把 panic 编译成 wasm 的 `unreachable`，看不到原因）。
排查可用 `wasm-pack build --dev --target nodejs`，dev 产物未 strip，能打出调用栈。

## 目录

| 路径 | 作用 |
| --- | --- |
| `src/lib.rs` | 唯一导出层（薄包装） |
| `host/storage.browser.js` | 浏览器宿主后端：IndexedDB + 内存镜像 + 写穿 |
| `host/storage.node.js` | Node 宿主后端：文件（整表 JSON）或内存 |
| `host/storage.test.js` | 宿主后端契约测试 |
| `tools/check-bindings.js` | 产物与源码导出一致性检查 |
| `tools/test-runtime.js` | 真实加载 wasm 的端到端测试（需 nodejs 产物） |
| `example/index.html` | 浏览器端演示：注入 → 写入 → 刷新 → 读回 |

## 所需工具链

```text
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
```

## 构建步骤

```text
cd wasm
wasm-pack build --target web
# 产物在 wasm/pkg/：nebula_wasm.js + nebula_wasm_bg.wasm + .d.ts + package.json

# 改动 src/lib.rs 后必须重跑，校验产物与源码导出一致
node tools/check-bindings.js
```

Node/打包器场景可换 `--target bundler` 或 `--target nodejs`。端到端测试需要 nodejs 产物：

```text
cd wasm
wasm-pack build --target nodejs --out-dir target/node-pkg
node tools/test-runtime.js
```

> **wasm-opt 说明**：wasm-pack 自带的 binaryen 版本偏旧，默认不校验 bulk-memory /
> nontrapping-float-to-int 等特性，会直接报 `wasm-validator error`。本工程已在
> `Cargo.toml` 里通过 `[package.metadata.wasm-pack.profile.release] wasm-opt = ["-O", "--all-features"]`
> 传入 `--all-features` 规避。

## 体积（本次构建实测）

| 文件 | 大小 |
| --- | --- |
| `nebula_wasm_bg.wasm`（wasm-opt `-O` 后） | 见下方说明 |
| 同上（gzip，浏览器传输量） | 同上 |
| `nebula_wasm.js`（JS 胶水） | 20,752 B ≈ 20 KB |
| `nebula_wasm.d.ts` | 3,072 B ≈ 3 KB |

裁掉图片 / 画布字体 / 拼音后，wasm 从 4.5 MB 降到约 3.4 MB（gzip 约 1.41 MB）；
把二维码拆成独立模块接回来只多几十 KB（`qrcode` 是纯 Rust 的小 crate）。

剩余体积主要在：加密算法（`rsa`/`ed25519`/`chacha20poly1305`）、编码转换（`encoding_rs`）、
正则（`regex`）、序列化（`serde_json`）。这些是执行词库的常用能力，暂不裁；
真要再压，下一步是 `encoding_rs`（词库里 `$编码转换$` 用得少的话收益明显）。
页面侧仍建议懒加载（`example/index.html` 就是这么做的）。

### JS 侧调用示例（--target web）

```js
import init, { run_dic, dic_run } from './pkg/nebula_wasm.js';

await init();
console.log(run_dic('名字:世界\n\n[f]main\n你好，%名字%！')); // "你好，世界！"
console.log(dic_run('main.n', '[f]main\nhello', 'main'));
```

## 宿主存储后端

`db_*` 经济系统依赖一层平台无关的键值存储。浏览器 / Node 侧需要调用
`set_storage_backend` 注入后端，否则 `db_*` 会**明确报错**（默认不静默降级）。

```js
import init, { set_storage_backend } from './pkg/nebula_wasm.js';
import { createIndexedDbBackend } from './host/storage.browser.js';

await init();
set_storage_backend(await createIndexedDbBackend());
```

五个方法必须**同步**返回 JSON 文本：`get` / `put` / `del` / `keys` / `snapshot`
（详见 `crates/nebula/docs/semantics.md` 第 9 节）。可选地声明 `persistent: false`
表示后端不落盘（如 Node 内存版），引擎会把 `db_查询` 结果标成 `"临时": true`。IndexedDB 是异步的，
`storage.browser.js` 用「启动预载 + 内存读 + 串行 flush」把它包成同步接口；
一致性模型为「单实例强一致 / 崩溃可能丢最后一次 flush / 多标签页并发不安全」。

确实不需要落盘时，可用系统变量显式选择内存后端，此时 `db_查询` 带 `"临时":true`：

```n
$系统变量 存储降级 memory$
```

## 后续可选项

- 进一步裁剪内置函数模块（`encoding_rs` 编码转换、加密算法）以压缩体积。
- 未封装 `dic_run_timeout` / `dic_run_private` / `dic_run_event`（wasm 单线程下超时/线程语义未定）。
- 未处理词库字体、静态资源、`webdic` 渲染在浏览器的加载方式。
