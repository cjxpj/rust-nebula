# Fuzz 基线（parser / template / zip / JSON）

本仓库用 [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz)（libFuzzer）对四个高风险的纯函数边界做模糊测试：词库解析、模板渲染、zip 解压、JSON 解析与转换。fuzz 工程是 **dev-only 的独立 crate**（`fuzz/`），不属于主 workspace：主库始终用稳定版编译，只有 fuzz 目标需要 nightly + libFuzzer。

对应设计稿 R10（模糊测试：解析器/模板/zip 边界）与阶段 0 的「fuzz 基线」条目。

## 工程结构

~~~text
fuzz/
  Cargo.toml          # 独立 workspace（文件末尾 [workspace]），dev-only
  Cargo.lock
  fuzz_targets/
    parser.rs         # 词库源码 -> 解析/构建
    template.rs       # 模板文本 -> %变量% 渲染
    zip.rs            # 任意字节 -> zip 解压入口
    json.rs           # JSON 文本 -> Value 双向转换
  corpus/
    parser/  template/  zip/  json/   # 最小种子语料（随仓库提交）
~~~

四个目标都只调用 `crates/nebula/src/fuzz_support.rs` 的薄包装：

| 目标 | 包装函数 | 实际生产入口 | 覆盖点 |
| --- | --- | --- | --- |
| `parser` | `parse_dic_source` | `util::split_lines` + `parser::build_dic` | 行拆分（含非法 UTF-8/CRLF）、词条/缩进/条件/循环、`$...$` 与 `%...%` 语法检查、诊断收集 |
| `template` | `render_template` | `template::val_text_str`（`Val::new()` 空根） | 分段缓存、`URL编码@`/`B64@`/`TYPE@`/`?.`/`@json.path`、时间/随机数/val0..val10 等特殊变量 |
| `zip` | `unzip_bytes` | `archive::unzip`（先写临时 zip） | 中央目录解析、`enclosed_name` 路径穿越与符号链接拦截、条目数与解压体积上限 |
| `json` | `json_roundtrip` | `util::is_json` + `util::is_json_result` + `value_to_json`/`json_to_value` | 合法性判定、数字/数组/对象到 `Value` 的双向转换 |

### 为什么要 `fuzz_support` 模块

parser 的 `build_dic` 是公开的，但另外三个边界从 crate 外拿不到等价入口：模板渲染需要构造 `Val`，`archive::unzip` 只接受文件路径，JSON 的 `builtins/json.rs` 入口是私有且依赖 `DicInputs`。因此新增 `crates/nebula/src/fuzz_support.rs`：

- 由 Cargo 特性 `fuzz-support` 控制，`#[doc(hidden)]`，**正常构建不编译**，不新增任何运行时依赖；
- 只做「转发」：不做额外校验、不吞 panic、不复制生产逻辑；
- zip 包装把字节写到 `%TEMP%` 下的临时目录再调用生产 `unzip`，路径穿越/符号链接/大小上限仍由生产代码判定。

> 说明：真实 fuzz 会持续生成随机输入，**panic 视为缺陷**，包装层不 `catch_unwind`；只有返回 `Err` 的预期错误被忽略。若目标 panic，libFuzzer 会保存崩溃输入。

## 安装

需要 nightly 工具链、cargo-fuzz 与 C++ 工具链（libfuzzer-sys 会编译 libFuzzer 运行时）：

~~~bash
rustup toolchain install nightly
cargo install cargo-fuzz

# Linux: sudo apt install clang llvm
# macOS: xcode-select --install
# Windows: 安装 LLVM/clang 与 VS Build Tools（含 C++ 工具链）
~~~

## 构建与检查

~~~bash
# 只做类型检查（默认特性会拉取 libfuzzer-sys；需要网络或已缓存的 crate）
cargo check --manifest-path fuzz/Cargo.toml

# 离线/无 libFuzzer 环境：目标退化为「读文件冒烟」程序，仅验证编译与入口
cargo check --manifest-path fuzz/Cargo.toml --no-default-features
cargo build --manifest-path fuzz/Cargo.toml --no-default-features --bins
target/debug/parser fuzz/corpus/parser/001-minimal.n

# 真正的 fuzz 构建
cd fuzz && cargo +nightly fuzz build
~~~

`fuzz/Cargo.toml` 末尾的 `[workspace]` 让它独立于主 workspace，主工程不需要 nightly，也不会把 fuzz 目标打进 `cargo build`/`cargo test`。

## 运行

在 `fuzz/` 目录内执行：

~~~bash
# 短跑：每个目标 100 次执行（本基线建议的最小验证）
cargo +nightly fuzz run parser   -- -runs=100
cargo +nightly fuzz run template -- -runs=100
cargo +nightly fuzz run zip      -- -runs=100
cargo +nightly fuzz run json     -- -runs=100

# 按时间跑（推荐本地/夜间）
cargo +nightly fuzz run parser -- -max_total_time=600 -timeout=10 -rss_limit_mb=4096

# 复现崩溃（artifacts 里保存的是完整输入；路径相对 fuzz/ 工程目录）
cargo +nightly fuzz run parser artifacts/parser/crash-<hash>
~~~

- 默认语料目录就是 `fuzz/corpus/<target>/`（仓库根视角；fuzz 工程内为 `corpus/<target>/`），无需额外传参；新发现的覆盖输入会写回该目录（新增文件建议提交）。
- 崩溃/超时/OOM 输入写入 `fuzz/artifacts/<target>/`，加入 `.gitignore`，修复后可作为回归语料移入 `corpus/`。
- `cargo fuzz` 默认构建全部 `[[bin]]`，四个目标共用同一个 `nebula` 依赖。

### 运行时长建议

| 场景 | 建议 |
| --- | --- |
| 本地提交前 | 每个目标 `-runs=100`（秒级） |
| PR CI | 每个目标 `-max_total_time=60`，四个目标串行约 4 分钟 |
| 夜间 | 每个目标 `-max_total_time=1800`，或按 CPU 核数并行独立 job |
| Windows 本机 | 不推荐直接跑（见「已知边界」），优先 WSL2 |

## 语料

`fuzz/corpus/<target>/` 只放**最小**种子，保证首次运行就能进入有效分支：

- `parser`：最小函数、循环/条件/终止、未闭合 `$` 与 `[引入]` 等边界（含不带末尾换行的文件）。
- `template`：普通变量、特殊变量（时间/随机数/val0）、JSON 路径与编码前缀。
- `zip`：合法单文件包、目录条目、路径穿越 `../`、符号链接条目、空包。
- `json`：对象（嵌套/负数/科学计数法）与数组（混合类型）。

新增语料的原则：小（几 KB 以内）、能命中新的解析分支、可复现；不要提交大文件或压缩炸弹。

## CI 短跑建议

fuzz 任务独立于主构建，避免拖慢 PR：

~~~yaml
fuzz-smoke:
  runs-on: ubuntu-latest
  if: github.event_name == 'pull_request'
  steps:
    - uses: actions/checkout@v4
    - uses: dtolnay/rust-toolchain@nightly
    - run: cargo install cargo-fuzz --locked
    - run: cd fuzz && cargo +nightly fuzz build
    - run: |
        for t in parser template zip json; do
          (cd fuzz && cargo +nightly fuzz run $t -- -max_total_time=60 -timeout=10 -rss_limit_mb=4096)
        done
    - uses: actions/upload-artifact@v4
      if: failure()
      with:
        name: fuzz-artifacts
        path: fuzz/artifacts
~~~

- 只在改动 `crates/nebula/src/{parser,template,archive,util,value}.rs` 或 `fuzz/` 时触发，可按 `paths` 过滤。
- 用 `-max_total_time` 而不是 `-runs` 控制 CI 时长；超时时间放宽到 10s，避免慢输入误报。
- 失败必须上传 artifacts，修复后把最小化输入加回 `corpus/`，形成回归。

## 已知边界

- **未在本机实际运行 fuzz**：当前机器没有 cargo-fuzz、没有 clang，且无法访问 crates.io（`libfuzzer-sys` 下载失败）；只完成了 `cargo check`（离线模式）与四个目标的「读文件冒烟」。因此 `-runs=100` 的真实覆盖率数据待有网络的机器补齐。
- **Windows 原生 MSVC**：cargo-fuzz 依赖 ASan/libFuzzer 运行时与 C++ 工具链，Windows 上组合支持有限（需要 clang/LLVM，部分场景要求静态 CRT）；推荐 WSL2、Linux 或 macOS 运行。
- **zip 目标有磁盘 I/O**：每次执行写一个临时 zip 并解压到 `%TEMP%` 下的独立目录，吞吐低于纯内存目标；解压体积上限是生产常量（单条目 512 MiB、总量 2 GiB），极端输入会先写盘再被拒绝。实现会在每次执行后尽力清理，进程被杀时可能残留 `nebula-fuzz-*` 临时目录。
- **parser 目标每次调用 `init()`**：首次执行会注册内置函数与嵌入库（`Once`，只做一次），会抬高冷启动时间，不影响后续执行。
- **template 目标使用空根变量**：命中变量解析、特殊变量与 JSON 路径，但不覆盖类实例/全局变量的真实数据形状（构造这些需要完整 Engine）。
- **JSON 目标覆盖 util 公共入口**：内置 `$JSON解析$` 走的是私有 `builtins/json.rs`，包含 `limits::check` 的分配上限；该路径由包装间接覆盖的部分有限。
- **无 `NEBULA_*` 配置**：fuzz 目标不读取任何 `NEBULA_*` 环境变量，也不新增配置项；只使用 `TMP`/`TEMP` 等运行时环境变量定位临时目录。
- **语料上限**：libFuzzer 默认 `-max_len=4096`，如需覆盖更长的词库可用 `-max_len=65536`；更大的输入请通过单独语料驱动，不建议直接放大默认值。
- **文档编号**：同目录已有 `08-REPL.md`，本文件顺延为 `09-Fuzz.md`；后续新增工具链文档继续按序号顺延。
