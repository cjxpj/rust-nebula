# 阶段 1 验收示例：登录、订单、后台列表

本目录是阶段 1 新能力的可运行验收示例，三个示例彼此独立，均包含
`nebula.ini`、入口 `main.n` 与必要资源。示例不修改默认 cjxpj 部署，
也不读取任何新增环境变量。

## 目录

```
examples/stage1/
├── login/                 # Argon2id 校验、会话、CSRF、L1/L4/L6/L9/L10
│   ├── main.n
│   ├── login.wn
│   ├── nebula.ini
│   └── private/模块/账户.n
├── order/                 # SQLite 参数绑定、L6/L7/L9/L10
│   ├── main.n
│   ├── nebula.ini
│   └── private/模块/价目.n
├── admin/                 # 路由参数、404、模板转义、L4/L6/L9/L10
│   ├── main.n
│   ├── admin.wn
│   ├── nebula.ini
│   └── private/模块/用户数据.n
└── README.md
```

`private/模块/` 是词库根 `main.n` 的私有模块目录；根词库用
`$引入 ./模块/xxx.n 为 别名$` 引用，避免落入公共词库命名空间。

## 重写前后行数

三个示例都没有历史版本，因此“重写前”统一记为**新写**。当前行数为
worktree 内实测（含空行）；“等价旧风格片段”是按相同功能人工展开的
估算，不是历史文件：旧风格没有 `??`/可选链、`try/finally`、模块别名、
参数类型与单行字符串插值，需要更多条件分支、重复关闭和逐行输出。

| 文件 | 重写前 | 当前行数 | 等价旧风格片段（估算） |
| --- | --- | ---: | ---: |
| `login/main.n` | 新写 | 46 | 约 63 行 |
| `login/login.wn` | 新写 | 23 | 约 31 行 |
| `order/main.n` | 新写 | 37 | 约 53 行 |
| `admin/main.n` | 新写 | 21 | 约 36 行 |
| `admin/admin.wn` | 新写 | 21 | 约 28 行 |
| `login/private/模块/账户.n` | 新写 | 3 | 约 6 行 |
| `order/private/模块/价目.n` | 新写 | 3 | 约 6 行 |
| `admin/private/模块/用户数据.n` | 新写 | 7 | 约 13 行 |

## 使用的新能力

### 登录 `login/`

| 能力 | 位置 | 说明 |
| --- | --- | --- |
| L9 模块别名 | `main.n:1`、`main.n:37` | 引入并调用 `账户.校验` |
| L10 参数类型 | `main.n:3`、`main.n:7`、`main.n:30` | 文本/整数参数边界检查 |
| L1 字符串 | `main.n:12`、`main.n:40` | 单行插值拼接 |
| L4 空值与 `??`/可选链 | `main.n:38-40` | `%资料?.昵称% ?? "匿名"` |
| L6 try/finally | `main.n:42-45` | 无论类型错误与否都执行清理 |
| Argon2id | `main.n:4`、`main.n:8`、`main.n:26`、`账户.n:1-3` | `$密码哈希` / `$密码校验` |
| 会话 | `main.n:10-11` | `$登录成功` + `$设置会话 nebula_session ...` |
| CSRF | `main.n:21-25`、`login.wn:11,18` | `$CSRF校验请求`，失败返回 403 |

### 订单 `order/`

| 能力 | 位置 | 说明 |
| --- | --- | --- |
| 参数绑定 | `main.n:14-16` | 两条 `values(?,?,?,?)` 插入与 `where 用户 = ?` 查询 |
| 注入字面值 | `main.n:10`、`main.n:15` | `x'); drop table 订单; --` 只作为绑定值 |
| L7 函数值 | `main.n:3`、`main.n:7-8` | `$引用 示例用户` 后经变量调用 |
| L9 模块别名 | `main.n:1`、`main.n:13` | 调用 `价目.合计` |
| L10 参数类型 | `main.n:13`、`main.n:34`、`价目.n:1` | 小数/整数，错误信息含参数名 |
| L6 try/finally | `main.n:11-19`、`24-27`、`33-36` | 每条路径都关闭连接 |

### 后台列表 `admin/`

| 能力 | 位置 | 说明 |
| --- | --- | --- |
| 路由参数 | `main.n:4`、`main.n:17` | `GET /examples/stage1/admin/users/:id`，读取 `%路径参数.id%` |
| 404 分支 | `main.n:7-10` | 未知 id 设置状态并输出 JSON 错误 |
| 模板转义 | `admin.wn:9,12,17-18` | `{{.操作人}}`、`{{.名称}}` 自动 HTML 转义 |
| L9 模块别名 | `main.n:1`、`main.n:5` | 调用 `用户数据.查询` |
| L10 参数类型 | `main.n:5`、`用户数据.n:1` | 路由 id 按整数校验 |
| L4 空值与 `??` | `main.n:6-7`、`main.n:11` | `$是空文本` 与 `%用户.名称% ?? %用户%` |
| L6 try/finally | `main.n:16-19` | 注册失败也输出状态 |

## 运行与验证

在仓库根目录执行（Windows PowerShell 下 cargo 返回非 0 时以
`test result: ok` 为准）：

```powershell
# 聚焦测试（5 个用例：登录演示、登录页、登录接口、订单、后台）
$env:CARGO_TARGET_DIR = "target-check"
cargo test -p nebula --offline --test stage1_examples -- --test-threads=1

# lint 三个目录（0 error；当前另有 8 个 warning，见下）
cargo run -p nebula --bin nebula-cli -- lint examples/stage1/login examples/stage1/order examples/stage1/admin
```

在 Nebula 宿主中把某个示例目录设为词库根并加载其 `main.n` 后，可触发：

- 登录：`演示`（Argon2id/L1/L4/L6/L9/L10 自体检查）、`登录接口`
  （HTTP POST，需 CSRF Cookie/头或表单字段）；`login.wn` 提供表单页。
- 订单：`演示`（成功、注入字面值、错误路径、类型错误一次跑完）。
- 后台：先触发 `注册` 注册路由，再请求
  `GET /examples/stage1/admin/users/1`（200，管理员）或 `/9`（404）。

## 已知限制

1. 订单使用 `:内存:` SQLite，每次触发重建库；示例只验证参数绑定与
   `finally`，不演示持久化。
2. 后台路由参数按整数校验，只演示 `1`/`2`；非数字 id 会触发 L10
   参数类型错误，而不是 404。
3. 登录演示保留历史写法，未改用 L7 函数值。HTTP 上下文里 `$引用` 后用
   `$%变量% ...$` 调用已修复：值调用先于类派发，不再报“非Class”；回归见
   `crates/nebula/tests/function_values.rs` 的 `http_route_function_value_dispatch`。
   L7 仍由订单示例的 `$引用 示例用户` + `$%用户函数%$` 覆盖。
4. `nebula-cli lint` 结果为 **0 error / 8 warning**：5 个 T3-006
   （`try` 只在 `finally` 清理、错误在块外读取）与 3 个 T3-002
   （静态规则把 `?` 绑定参数旁的变量误判为 SQL 插值）。订单实际全部
   使用 `?` 绑定，未拼接用户输入。
5. 示例测试在进程内启动临时 HTTP 服务并串行执行，不依赖外部端口或
   浏览器；会话/CSRF 只在 HTTP 请求上下文中可用。
