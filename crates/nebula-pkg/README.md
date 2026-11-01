# nebula-pkg

Nebula 的独立库管理器（`np`），与语言引擎、启动器解耦，只操作磁盘上的库根：

- `nebula.ini` 解析（名称 / 作者 / 版本 / 描述 / 入口 / `启动 = true` / `模块` / `来源` / `路径`）
- 扫描作者命名空间、旧式顶层目录库与单文件库
- 安装 / 删除（GitHub 仓库、模块路径、zip 直链、本地目录 / zip）
- 运行时 `pkg/` 种子同步（启动器复用）
- `nebula.lock`（v1）记录模块 / 别名 → 本地库、版本、来源、路径与 sha256
- `np vendor` 把锁定的库复制到应用目录，做应用级隔离

## 命令

```bash
cargo run -p nebula-pkg --bin np -- list -g
cargo run -p nebula-pkg --bin np -- install github.com/owner/repo/子目录@v1.2.3 -g
cargo run -p nebula-pkg --bin np -- install owner/repo -g
cargo run -p nebula-pkg --bin np -- install ./MyLib --author me
cargo run -p nebula-pkg --bin np -- remove 作者/库名 -g
cargo run -p nebula-pkg --bin np -- lock --root pkg
cargo run -p nebula-pkg --bin np -- lock --root pkg --force   # 库内容改动后重算哈希
cargo run -p nebula-pkg --bin np -- vendor --from pkg --app .
```

`-g` 装到程序目录的 `pkg/`；不带 `-g` 以当前目录为库根；`--root` 可直接指定库根。
库根解析顺序：`--root` > `settings.rs` 的 `PKG_ROOT` > `--program/pkg` > 可执行文件同级 `pkg/` > 当前目录 `pkg/`。

## 模块路径与锁

库可在 `nebula.ini` 声明全局身份：

```ini
模块 = github.com/acme/demo/面板
来源 = github.com/acme/demo
路径 = libs/面板
```

- `模块` 是规范的全局 ID，`来源` + `路径` 描述它来自哪个仓库的哪个子目录；`np install github.com/acme/demo/libs/面板@v1` 会按模块路径安装。
- 只给仓库地址时，`np` 会扫描仓库里的 `nebula.ini`，找到 `模块` 匹配的目录；不匹配则报错，不会猜目录。
- 安装后写 `nebula.lock`：模块 → 本地库 `作者/库名`、版本、来源、路径、commit、sha256；同时写本地全名别名和唯一短名别名。
- 引擎的 `$引入` 只读锁，不联网：完整模块路径直接查锁；短名 / 别名优先本地同目录，再查锁。缺模块时提示 `np install <模块>@<版本> -g`，URL 引入直接报错。
- 版本只写在 `np` 命令里；`$引入` 不写版本。
- `np lock` 只补缺失条目，不会改已有哈希；本地库内容改动（包括只改 `.n`）后必须 `np lock --force`（全局库用 `np lock -g --force`）重算哈希，否则引擎按锁校验会报「lock 哈希校验失败」，该库导入失败。`--force` 只重算 sha256，保留别名、版本与签名信息。

锁格式是行式的 UTF-8：

```text
# Nebula lock v1
# 模块/库名 = 本地库名@版本|来源|路径|commit|sha256
github.com/acme/demo/面板 = acme/面板@1.2.3|github.com/acme/demo|libs/面板||<sha256>
# 别名 = 模块/库名
面板 = github.com/acme/demo/面板
```

旧版 `库名 = 版本|来源|sha256` 仍可读取；写入统一用 v1。

## vendor

`np vendor --from <源 pkg> [--app <应用目录>]` 按源锁把每个库复制到 `<应用目录>/vendor/<作者>/<库名>/`，并写 vendor 锁。运行时 `vendor/` 优先于程序目录 `pkg/`，适合给单个应用固定一套库版本；单文件库会复制为 `vendor/<库名>.n`。

本 crate 不依赖 `nebula` 引擎，也不执行词库；随应用启动的库由启动器在 `start.n` 与默认文件之后载入。
