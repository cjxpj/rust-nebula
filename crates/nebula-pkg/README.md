# nebula-pkg

Nebula 的独立库管理器（`np`），与语言引擎、启动器解耦，只操作磁盘上的库根：

- `nebula.ini` 解析（名称 / 作者 / `地址` / 版本 / 描述 / `依赖`）
- 扫描平铺库（`pkg/<库名>/main.n`）；散落 `.n` 与嵌套作者目录不识别
- 安装 / 删除（GitHub 仓库、模块路径、zip 直链、本地目录 / zip）
- 运行时 `pkg/` 种子同步（启动器复用）

## 命令

```bash
cargo run -p nebula-pkg --bin np -- list -g
cargo run -p nebula-pkg --bin np -- install github.com/owner/repo/子目录@v1.2.3 -g
cargo run -p nebula-pkg --bin np -- install owner/repo -g
cargo run -p nebula-pkg --bin np -- install ./MyLib --author me
cargo run -p nebula-pkg --bin np -- install ./MyLib --name MyLib2
cargo run -p nebula-pkg --bin np -- remove 库名 -g
```

`-g` 装到程序目录的 `pkg/`；不带 `-g` 以当前目录为库根；`--root` 可直接指定库根。
库根解析顺序：`--root` > `settings.rs` 的 `PKG_ROOT` > `--program/pkg` > 可执行文件同级 `pkg/` > 当前目录 `pkg/`。
GitHub 下载默认走 `settings.rs` 的 `GITHUB_MIRRORS` 国内镜像，镜像全部失败后自动回退官方地址。

## 地址

库可在 `nebula.ini` 声明安装 / 更新地址：

```ini
地址 = github.com/acme/demo/面板
```

- `地址` 是安装地址，也是依赖解析时匹配库的 ID；`np install github.com/acme/demo/面板@v1` 按地址安装。留空表示只跟本地库，不去远程更新。
- 只给仓库地址时，`np` 会扫描仓库里的 `nebula.ini`，找到 `地址` 匹配的目录；不匹配则报错，不会猜目录。
- 版本只写在 `np` 命令里。

本 crate 不依赖 `nebula` 引擎，也不执行词库；随应用启动的库由启动器在 `start.n` 与默认文件之后载入。
