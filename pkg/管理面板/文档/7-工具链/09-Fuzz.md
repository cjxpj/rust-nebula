# Fuzz 基线（parser / template / zip / JSON）

用 [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz)（libFuzzer）对四个高风险纯函数边界做模糊测试。fuzz 是 **dev-only 独立 crate**（`fuzz/`），不属于主 workspace：主库稳定版编译，只有 fuzz 目标需要 nightly + libFuzzer。

## 工程结构

```text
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
```

四个目标只调用 `crates/nebula/src/fuzz_support.rs` 的薄包装：

- `parser`：`parse_dic_source` → `util::split_lines` + `parser::build_dic`，覆盖行拆分（非法 UTF-8/CRLF）、词条/缩进/条件/循环、`$...$`/`%...%` 语法与诊断。
- `template`：`render_template` → `template::val_text_str`（空根 `Val`），覆盖分段缓存、`URL编码@`/`B64@`/`TYPE@`/`?.`/`@json.path`、时间/随机数/val0..val10。
- `zip`：`unzip_bytes` → `archive::unzip`（先写临时 zip），覆盖中央目录、路径穿越/符号链接拦截、条目数与体积上限。
- `json`：`json_roundtrip` → `util::is_json`/`is_json_result` + `value_to_json`/`json_to_value`。

### 为什么需要 `fuzz_support`

- 模板、zip、JSON 在 crate 外无等价入口（`Val` 构造、unzip 只收路径、`builtins/json.rs` 私有）；由特性 `fuzz-support` 控制、`#[doc(hidden)]`，正常构建不编译，只转发、不吞 panic。
- zip 包装写 `%TEMP%` 后调生产 `unzip`，安全判定仍由生产代码负责；panic 视为缺陷，libFuzzer 保存崩溃输入。

## 安装

```bash
rustup toolchain install nightly
cargo install cargo-fuzz

# Linux: sudo apt install clang llvm
# macOS: xcode-select --install
# Windows: LLVM/clang + VS Build Tools（含 C++ 工具链）
```

## 构建与检查

```bash
cargo check --manifest-path fuzz/Cargo.toml
cargo check --manifest-path fuzz/Cargo.toml --no-default-features
cargo build --manifest-path fuzz/Cargo.toml --no-default-features --bins
target/debug/parser fuzz/corpus/parser/001-minimal.n   # 无 libFuzzer 时的读文件冒烟
cd fuzz && cargo +nightly fuzz build
```

`fuzz/Cargo.toml` 末尾的 `[workspace]` 让 fuzz 独立于主 workspace，主工程不需要 nightly。

## 运行

在 `fuzz/` 内执行：

```bash
cargo +nightly fuzz run parser   -- -runs=100
cargo +nightly fuzz run template -- -runs=100
cargo +nightly fuzz run zip      -- -runs=100
cargo +nightly fuzz run json     -- -runs=100
cargo +nightly fuzz run parser -- -max_total_time=600 -timeout=10 -rss_limit_mb=4096
cargo +nightly fuzz run parser artifacts/parser/crash-<hash>   # 复现崩溃
```

- 默认语料 `fuzz/corpus/<target>/`，新覆盖输入写回（建议提交）；崩溃/超时/OOM 输入进 `fuzz/artifacts/<target>/`（已 gitignore），修复后可移入 `corpus/`。
- `cargo fuzz` 默认构建全部 `[[bin]]`，四个目标共用同一个 `nebula` 依赖。

### 运行时长

| 场景 | 建议 |
| --- | --- |
| 本地提交前 | 每目标 `-runs=100`（秒级） |
| PR CI | 每目标 `-max_total_time=60`，约 4 分钟 |
| 夜间 | 每目标 `-max_total_time=1800`，或按核数并行 |
| Windows 本机 | 不推荐，优先 WSL2 |

## 语料

- `parser`：最小函数、循环/条件/终止、未闭合 `$`、`[引入]`；`template`：普通/特殊变量、JSON 路径与编码前缀；`zip`：单文件包、目录、`../`、符号链接、空包；`json`：嵌套对象、负数、科学计数法、混合数组。
- 语料要小、能命中新分支、可复现；不提交大文件或压缩炸弹。

## CI 短跑

fuzz 任务独立于主构建，避免拖慢 PR：

```yaml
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
```

只在改动 `crates/nebula/src/{parser,template,archive,util,value}.rs` 或 `fuzz/` 时触发；失败上传 artifacts，最小化输入加回 `corpus/`。

## 已知边界

- 本机未实际跑 fuzz：没有 cargo-fuzz、clang，且无法访问 crates.io（`libfuzzer-sys` 下载失败）；只完成离线 `cargo check` 与四目标读文件冒烟。
- Windows 原生 MSVC 对 ASan/libFuzzer 支持有限，推荐 WSL2/Linux/macOS。
- zip 目标有磁盘 I/O：单条目 512 MiB、总量 2 GiB 上限先写盘再拒绝；进程被杀可能残留 `nebula-fuzz-*`。
- parser 首次 `init()` 注册内置函数（`Once`）；template 用空根变量；内置 `$JSON解析$` 的私有路径仅被间接覆盖。
- 不读 `NEBULA_*`；默认 `-max_len=4096`，需更长用 `-max_len=65536`。
