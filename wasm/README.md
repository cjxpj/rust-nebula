# Nebula WebAssembly 平台端

> **状态：已可构建，产出 wasm 包。** 本目录是**独立 Rust 工程**（`Cargo.toml` 内含空 `[workspace]` 表），
> 不属于仓库根 workspace，不参与 `cargo build --workspace` / `cargo test --workspace`。

## 定位

把 `nebula-engine` 的**执行词库**能力封装为 WebAssembly，供浏览器 / Node 侧 JS 调用。

## 导出接口（只有执行词库接口）

```rust
// wasm/src/lib.rs
#[wasm_bindgen] pub fn run_dic(text: &str) -> String                 // = dic_run("main.n", text, "Main")
#[wasm_bindgen] pub fn dic_run(path: &str, content: &str, trigger: &str) -> String
```

引擎侧通过 `cfg(not(target_arch = "wasm32"))` 裁剪了依赖原生 C 库 / 系统能力的模块与内置函数，
wasm 包只包含「解析 → 编译 → 字节码 VM 执行」这条链路：

| 保留（wasm 可用） | 裁剪（非 wasm 专有） |
| --- | --- |
| `parser`/`ast`/`compile`/`vm`/`interp`/`runner`、`value`/`model`/`inputs`、`funcs`、`count`/`cond`/`template`/`format`/`ir`/`ir_blocks`/`sandbox`、`layout`/`imports`/`archive` | `globaldb`(SQLite)、`extloader`(动态库)、`httpd`/`ws`/`webdic`(TCP 服务端)、`runtime_bus`(调度线程)、`engine`/`plugin`/`dic_debug` |
| 内置函数：`log`/`var`/`flow`/`math`/`string`/`regexp`/`sort`/`json`/`encode`/`file`(本地)/`config`/`info`/`cmd`/`time`/`rand`/`zip`/`crypto`/`misc`(除定时任务)/`image`/`extra` | 内置函数：`db`(SQLite/MySQL)、`net`/`http`(HTTP 客户端)、`server`(创建服务器/创建WS)、`ext`(邮件/HTML/Markdown)、`dns`，以及 `下载文件`/网络图片等 |
| 依赖：`regex`/`serde`/`image`/`pinyin`/`ab_glyph`/`qrcode`/`rsa`/`ed25519`/`chacha20poly1305` 等纯 Rust 库 | 依赖：`rusqlite`/`mysql`/`libloading`/`tungstenite`/`native-tls`/`ureq`/`comrak`/`html5ever`（均在引擎 `Cargo.toml` 的 `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]` 段） |

> wasm 目标额外启用 `getrandom` 的 `js` 后端与 `uuid` 的 `js` 特性（`rand`/`uuid` 在
> `wasm32-unknown-unknown` 上需要由 JS 提供随机源）。

## 所需工具链

```powershell
rustup target add wasm32-unknown-unknown
cargo install wasm-pack --locked
```

## 构建步骤

```powershell
cd wasm
wasm-pack build --target web
# 产物在 wasm/pkg/：nebula_wasm.js + nebula_wasm_bg.wasm + .d.ts + package.json
```

Node/打包器场景可换 `--target bundler` 或 `--target nodejs`。

> **wasm-opt 说明**：wasm-pack 自带的 binaryen 版本偏旧，默认不校验 bulk-memory /
> nontrapping-float-to-int 等特性，会直接报 `wasm-validator error`。本工程已在
> `Cargo.toml` 里通过 `[package.metadata.wasm-pack.profile.release] wasm-opt = ["-O", "--all-features"]`
> 传入 `--all-features` 规避。

## 体积（本次构建实测）

| 文件 | 大小 |
| --- | --- |
| `nebula_wasm_bg.wasm`（wasm-opt `-O` 后） | **4,457,482 B ≈ 4.25 MiB** |
| 同上（gzip，浏览器传输量） | 1,582,521 B ≈ 1.51 MiB |
| `nebula_wasm.js`（JS 胶水） | 14,812 B |
| `nebula_wasm.d.ts` | 2,055 B |

体积主要来自保留下来的纯 Rust 能力：图片编解码（png/jpeg/gif/bmp/webp）、字体渲染
（`ab_glyph`）、二维码（`qrcode`）、拼音表（`pinyin`）、编码转换（`encoding_rs`）、
加密算法（`rsa`/`ed25519`/`chacha20poly1305` 等）以及内嵌的 148 个 figlet 字体。
如需进一步压缩，可继续把这些内置函数模块纳入 `cfg(not(target_arch = "wasm32"))` 裁剪。

### JS 侧调用示例（--target web）

```js
import init, { run_dic, dic_run } from './pkg/nebula_wasm.js';

await init();
console.log(run_dic('名字:世界\n\nMain\n你好，%名字%！')); // "你好，世界！"
console.log(dic_run('main.n', 'Main\nhello', 'Main'));
```

## 后续可选项

- 进一步裁剪内置函数模块（图片/字体/拼音/加密等）以压缩体积。
- 未封装 `dic_run_timeout` / `dic_run_private` / `dic_run_event`（wasm 单线程下超时/线程语义未定）。
- 未处理词库字体、静态资源、`webdic` 渲染在浏览器的加载方式。
