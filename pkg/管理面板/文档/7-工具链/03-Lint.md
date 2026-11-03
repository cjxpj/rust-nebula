# Lint 静态检查（T3）

Nebula 的 lint 是**不执行词库代码**的静态检查，用来在提交或部署前发现危险内置、SQL 拼接、凭据泄露、递归失控、错误吞噬、模板原始输出和沙箱逃生门；同时报告**编译期诊断里的 error 级问题**（语法错误、旧语法、类型不匹配等）。它与 `nebula-cli fmt` 共用文件发现规则，只处理 `.n` 与 `.wn`。

## 编译期诊断

- 只收 `error`：`NEB0015`（未定义变量）、`NEB0019`（只赋不读）这类风格告警仍由规则体系负责，不并入 lint，避免刷屏；
- 依赖 / 环境类错误不并入：`NEB0005` 资源加载、`NEB0006` 引入失败、`NEB0010` 引入错误、`NEB0022` 扩展加载。lint 可能在任意目录、脱离库根运行，这类失败不代表源码有错；
- 网页词库（`.wn` / `--web`）不跑编译诊断：HTML 缩进会被 Nebula2 的缩进规则误判，只保留 T3 规则；
- 编译错误**始终**是 error，不受 `--deny` 与 `lint-disable-line` 影响；退出码按普通 error 计算。

## 用法

~~~text
nebula-cli lint [--json] [--deny CODE[,CODE]] [--max-warnings N] [--web] <文件或目录>...
~~~

- 不传 `--web` 时按扩展名判断网页词库；传了则把所有目标按 `.wn` 处理。
- 目录递归处理，跳过 `.git`、`target`、`target-*`。
- 文件或目录不存在、参数未知时退出 2。

## 退出码

| 退出码 | 含义 |
| --- | --- |
| 0 | 没有 error（含编译期 error）；且未超过 `--max-warnings`（若设置） |
| 1 | 有 error（含编译期 error），或警告数超过 `--max-warnings` |
| 2 | 参数错误、路径不存在、读取/JSON 生成失败 |

默认所有规则都是 warning，因此直接运行不会阻断已有项目。CI 中建议用 `--deny` 把安全规则提升为 error：

~~~text
nebula-cli lint --deny T3-001,T3-002,T3-004,T3-008 --max-warnings 0 src/
~~~

## 规则

| 编号 | 标题 | 触发条件（启发式） | 修复建议 |
| --- | --- | --- | --- |
| T3-001 | 危险进程或动态执行 | 使用 `$创建Shell终端$`、`$创建终端$`、PHP 网页词库；或 `$执行词库函数$`、`$执行器.执行$` 的目标含变量 | 优先 `$启动进程$` 的 argv 形式；对路径/函数名做白名单，禁止拼接用户输入 |
| T3-002 | SQL 中直接插值变量 | 同一行出现 select+from、insert+into、update+set 或 delete+from，且 SQL 关键字之后出现成对百分号变量 | 改用 `$查询$`/`$执行$` 的 `?` 或 `:name` 参数绑定 |
| T3-003 | Cookie 安全属性被关闭 | `$设置cookie$` 第 5 个参数（HttpOnly）或第 7 个参数（Secure）显式为 false/0/off/否/关闭 | 保留默认 HttpOnly 与 TLS 自动 Secure；例外必须记录原因 |
| T3-004 | 疑似硬编码凭据 | 敏感键（password/token/secret/api_key/密码/令牌/密钥等）被赋值为非空字面量，且不以 `%`、`$`、`[`、`{`、`secret://` 开头 | 改用 `secret://file/...` 或 `$配置密钥$` |
| T3-005 | 递归缺少终止条件 | `[函数]`/`[公开函数]` 的函数体直接出现同名 `$函数$` 调用，且函数体内没有 如果/否则/匹配/循环/遍历/返回/终止 | 增加递归终止分支，或限制调用层级 |
| T3-006 | 错误被吞掉 | `try 变量:` 的函数体没有使用该错误变量，且块后没有 否则 或引用该变量的判断 | 在 try 内读取错误，或用 否则/后续判断处理并记录 |
| T3-007 | 模板原始输出 | 出现 `{{raw`、`{{ raw` 或 `$原始$` | 确认数据可信；优先使用按上下文转义的普通输出 |
| T3-008 | 沙箱或安全开关被关闭 | `$设置一键隔离$`、`$设置沙箱$` 或 `$设置路径沙箱$` 后出现 false/0/off/否/关闭；或引用 `ALLOW_PROCESS_EXEC`、`ALLOW_EXTENSIONS`、`DISABLE_CSRF`、`MYSQL_ALLOW_PLAINTEXT`、`HTTP_FOLLOW_REDIRECTS`、`METRICS_PUBLIC`、`EXECUTOR_ALLOW_PATH_SANDBOX_OFF` 等 settings.rs 开关 | 由宿主修改 settings.rs 并记录原因，不要由词库关闭安全边界 |

规则编号稳定，新增规则只追加，不复用旧编号。

## 文本与 JSON 输出

文本格式：

~~~text
src/a.n:12:5: warning[T3-001]: 动态执行的目标来自变量；对路径与函数名做白名单校验。
    出:$执行词库函数 %路% %函%$ 
    帮助：优先使用 $启动进程$（argv，不经 shell）...
~~~

`--json` 输出数组，每项包含 `file`、`line`、`column`、`code`、`severity`、`message`、`help`、`snippet`。行列都从 1 开始，列按 Unicode 字符计数，便于编辑器直接跳转。编译期诊断以 `NEB*` 编号出现，字段与 T3 规则一致。

## 行级/文件级禁用

~~~text
$创建Shell终端 旧脚本$ // lint-disable-line T3-001 兼容旧部署脚本
// lint-disable-next-line T3-002 动态表名已白名单
SQL:select * from %表% where id = %id%
// lint-disable T3-004 本地开发占位
密码: dev-only-placeholder
// lint-enable T3-004
~~~

- `lint-disable-line` 只影响当前行；`lint-disable-next-line` 只影响下一行。
- `lint-disable`/`lint-enable` 影响后续行；可带一个规则编号或逗号分隔列表；不带编号表示全部规则。
- 编号后的第一个词之后的内容视为原因，lint 不会验证原因，但审查时应要求写明。
- 没有原因的行级禁用不报错，便于渐进接入；建议在代码审查中检查。

## 反例

- T3-001：`$创建Shell终端 curl %地址% | sh$`；改为 `$启动进程 "curl" %地址%$`，并对地址做白名单。
- T3-002：`SQL:select * from 用户 where id = %id%`；改为 `SQL:select * from 用户 where id = ?`，再把 `%id%` 作为参数传入。
- T3-003：`$设置cookie 会话 %值% 0 / false Lax false$`；删掉显式的 `false`，保留默认 HttpOnly/Secure。
- T3-004：`db_password: hunter2`；改为 `db_password: secret://file/secrets/db-password.txt` 或 `$配置密钥$`。
- T3-005：`[函数]倒计时` 内无条件调用 `$倒计时 %n%$`；增加 `如果:%n% <= 0` 的终止分支。
- T3-006：`try 错:` 块内只调用下载、从不读取 `%错%`；至少在块内记录 `%错.信息%`，或用 `否则` 处理。
- T3-007：`{{raw .用户输入}}`；确认来源可信，否则改用普通 `{{.用户输入}}`（按上下文转义）。
- T3-008：`$设置一键隔离 false$`（旧别名 `$设置沙箱 false$`）或 `$设置路径沙箱 false$`；由宿主在 `settings.rs` 显式开启所需能力，词库不要关闭路径/网络沙箱。只想关函数名单时用 `$设置函数沙箱 false$`，它不触发本条。

## 设计边界

- lint 是保守的行级/缩进启发式，不是完整语义分析：跨行 SQL、先拼接再执行的字符串、别名引用、动态派发可能漏报。
- T3-005 与 T3-006 依赖缩进判断函数体和 try 块；缩进混乱时先运行 `nebula-cli fmt`。
- T3-004 只识别常见赋值键值；JSON 内嵌凭据、配置对象字面量可能不触发。
- 不提供自动修复，避免误改业务逻辑；后续可对 T3-007/T3-008 做安全的快速修复。
- 规则默认 warning，是为了不破坏现有项目；安全规则应通过 `--deny` 在 CI 中升级。

## 严格检测

`nebula-host -check <文件> --strict` 在普通编译诊断上再做一层升级：未定义变量（NEB0015）、未知函数（NEB0016）、正则字符类误写（NEB0020）、旧语法（NEB0032）、字符串内嵌调用（NEB0035）、finally 位置错误（NEB0038），以及编译期可证明的类型不匹配 / 缺字段 / 多余字段（NEB0051 / NEB0053 / NEB0054）从 warning 变为 error，退出码非 0。

运行期严格模式（`--strict` 或 `NEBULA_STRICT=1`）另外禁止引入方裸名写库模块变量、把普通词条的隐式赋值收敛到当前块 / 当前帧，并让运行期错误附带调用栈。两者可以独立使用：CI 用 `-check --strict`，生产先用普通模式观察，再逐步打开运行期严格模式。
