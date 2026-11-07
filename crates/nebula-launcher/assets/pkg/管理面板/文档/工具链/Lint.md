# Lint 静态检查（T3）

**不执行词库代码**的静态检查：危险内置、SQL 拼接、凭据泄露、递归失控、错误吞噬、模板原始输出、沙箱逃生门，外加编译期诊断里的 error。与 `nebula-cli fmt` 共用文件发现规则，只处理 `.n` / `.wn`。

## 编译期诊断

- 只收 `error`；`NEB0015` 未定义变量、`NEB0019` 只赋不读等告警留给规则体系；依赖 / 环境类（`NEB0005` / `NEB0006` / `NEB0010` / `NEB0022`）不并入
- `.wn` / `--web` 不跑编译诊断（HTML 缩进会被误判）；编译错误始终是 error，不受 `--deny` 与 `lint-disable-line` 影响

## 用法

```text
nebula-cli lint [--json] [--deny CODE[,CODE]] [--max-warnings N] [--web] <文件或目录>...
```

```bash
nebula-cli lint --deny T3-001,T3-002,T3-004,T3-008 --max-warnings 0 src/
```

不传 `--web` 按扩展名判断；递归跳过 `.git`、`target`、`target-*`；默认全部 warning，CI 用 `--deny` 把安全规则升为 error。退出码：`0` 无 error 且未超 `--max-warnings`，`1` 有 error 或警告超限，`2` 参数 / 路径 / 读写失败。

## 规则

| 编号 | 触发条件（启发式） | 修复建议 |
| --- | --- | --- |
| T3-001 危险进程或动态执行 | `$创建Shell终端$`、`$创建终端$`、PHP 网页词库；或 `$执行词库函数$`、`$执行器.执行$` 目标含变量 | 用 `$启动进程$` 的 argv 形式；路径 / 函数名白名单 |
| T3-002 SQL 直接插值 | 同一行 select+from / insert+into / update+set / delete+from，且关键字后有成对百分号变量 | 用 `$连接.查询$` / `$连接.执行$` 的 `?` 或 `:name` 绑定 |
| T3-003 Cookie 安全属性关闭 | `$设置cookie$` 第 5 参（HttpOnly）或第 7 参（Secure）显式 false/0/off/否/关闭 | 保留默认 HttpOnly 与 TLS 自动 Secure |
| T3-004 硬编码凭据 | 敏感键（password/token/secret/api_key/密码/令牌/密钥等）赋非空字面量，且不以 `%`、`$`、`[`、`{`、`secret://` 开头 | 改 `secret://file/...` 或 `$配置密钥$` |
| T3-005 递归无终止 | `[函数]`/`[公开函数]` 体内直接调同名 `$函数$`，且无 如果/否则/匹配/循环/遍历/返回/终止 | 加终止分支或限制层级 |
| T3-006 错误被吞 | `try=变量:` 体内不用该错误变量，块后也无 否则 或引用它的判断 | 读错误并记录，或用 否则 处理 |
| T3-007 模板原始输出 | 出现 `{{raw`、`{{ raw` 或 `$原始$` | 确认数据可信，优先按上下文转义输出 |
| T3-008 沙箱开关被关闭 | `$设置一键隔离$`、`$设置沙箱$`、`$设置路径沙箱$` 后出现 false/0/off/否/关闭；或引用 `ALLOW_PROCESS_EXEC`、`ALLOW_EXTENSIONS`、`DISABLE_CSRF`、`MYSQL_ALLOW_PLAINTEXT`、`HTTP_FOLLOW_REDIRECTS`、`METRICS_PUBLIC`、`EXECUTOR_ALLOW_PATH_SANDBOX_OFF` 等开关 | 由宿主改 `settings.rs` 并记录原因 |

编号稳定，新增规则只追加。

## 输出

```text
src/a.n:12:5: warning[T3-001]: 动态执行的目标来自变量；对路径与函数名做白名单校验。
    出:$执行词库函数 %路% %函%$ 
    帮助：优先使用 $启动进程$（argv，不经 shell）...
```

`--json` 每项含 `file`、`line`、`column`、`code`、`severity`、`message`、`help`、`snippet`；行列 1 基，列按 Unicode 字符计。

## 行级 / 文件级禁用

```n
$创建Shell终端 旧脚本$ // lint-disable-line T3-001 兼容旧部署脚本
// lint-disable-next-line T3-002 动态表名已白名单
SQL:select * from %表% where id = %id%
// lint-disable T3-004 本地开发占位
密码: dev-only-placeholder
// lint-enable T3-004
```

`lint-disable-line` 只影响当前行、`-next-line` 只影响下一行，`lint-disable` / `lint-enable` 影响后续行；可带一个编号或逗号分隔列表（不带 = 全部），编号后的第一个词起是原因（不校验）。

## 反例

- T3-001：`$创建Shell终端 curl %地址% | sh$` → `$启动进程 "curl" %地址%$`
- T3-002：`where id = %id%` → `where id = ?`
- T3-003：`$设置cookie 会话 %值% 0 / false Lax false$` → 删掉显式 `false`
- T3-004：`db_password: hunter2` → `secret://file/secrets/db-password.txt` 或 `$配置密钥$`
- T3-005：`[函数]倒计时` 内无条件 `$倒计时 %n%$` → 加 `如果:%n% <= 0`
- T3-006：`try=错:` 从不读 `%错%` → 记录 `%错.信息%` 或用 `否则`
- T3-007：`{{raw .用户输入}}` → `{{.用户输入}}`
- T3-008：`$设置一键隔离 false$`（旧别名 `$设置沙箱 false$`）、`$设置路径沙箱 false$` → 宿主开启所需能力；只关函数名单用 `$设置函数沙箱 false$`，不触发本条

## 设计边界

行级 / 缩进启发式，不是语义分析：跨行 SQL、先拼接再执行、别名、动态派发可能漏报；T3-005 / T3-006 依赖缩进，混乱时先跑 `nebula-cli fmt`；T3-004 只识别常见赋值键值；不提供自动修复。规则默认 warning 以免破坏现有项目，安全规则应在 CI 用 `--deny` 升级。

## 严格检测

`nebula-host -check <文件> --strict` 把 NEB0015 未定义变量、NEB0016 未知函数、NEB0020 正则字符类误写、NEB0032 旧语法、NEB0035 字符串内嵌调用、NEB0038 finally 位置错误，以及 NEB0051 / NEB0053 / NEB0054 类型问题从 warning 升为 error。运行期严格模式（`--strict` 或 `NEBULA_STRICT=1`）另外禁止引入方裸名写库模块变量、收敛隐式赋值并让错误附调用栈，两者可独立使用。
