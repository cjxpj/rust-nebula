# Nebula 语言与运行时审计报告

- 审计对象：rust-nebula，提交 972551c（2026-10-27），版本 0.1.0
- 审计范围：crates/nebula（解析器/编译器/解释器/值模型/沙箱/HTTP/WS/内置函数/C ABI）、crates/nebula-launcher（宿主与面板）、crates/nebula-pkg（包管理）、默认 pkg/cjxpj 词库
- 方法：源码审查 + 最小复现探针 + 现有测试基线。审计时 cargo test -p nebula 通过，说明下列问题不在原有回归覆盖内；P0/P1 修复后新增 security_fixes.rs、import_cycle.rs、native_class_guard.rs，并重跑全量测试（见 §11）。探针已删除。
- 结论（审计时）：不是「少量边界问题」，而是执行边界整体不成立。默认部署同时具备「未鉴权面板 + 全网卡监听 + 默认关闭的沙箱 + 可自关沙箱的执行器 + 路径穿越路由」，构成可远程利用的代码执行链；另有认证绕过、任意写、SSRF、CSWSH、栈溢出崩溃等问题。
- 配套设计：NEBULA-CAPABILITY-DESIGN-2026-10-27.md（缺失能力与分阶段补全方案）。
- 当前状态：报告中的 P0/P1 已全部修复并有回归测试（§11）；P2 中时间格式化 panic、系统变量键不一致已修复，其余 P2 作为后续硬化项保留。

---

## 0. 结论速览

> 下表的「位置/证据」记录的是审计时（提交 972551c）的代码；修复后的实际入口与行为以 §11 为准。标记「已修复」的项都有对应回归测试。

| 级别 | 问题 | 位置 | 状态 |
|---|---|---|---|
| P0 | 面板 WebSocket 无鉴权，调试接口可执行任意词库；默认 创建服务器 监听 0.0.0.0 | crates/nebula-launcher/src/panel_api.rs:45-115、crates/nebula/src/httpd.rs:477-489、pkg/cjxpj/初始化/资源/默认/start.n:12 | 已修复（§11） |
| P0 | 执行器路径沙箱曾可被 设置沙箱 false 关闭，且沙箱状态不向派生执行传播；现一键隔离默认开启，路径关闭需宿主 `EXECUTOR_ALLOW_PATH_SANDBOX_OFF` | crates/nebula/src/builtins/http.rs:316-421, 485-527, 739-770 | 已修复并收紧（§11.1.2） |
| P0 | 默认路由 %网站根目录%%访问路径% 直接拼接未规范化路径，可 ../ 读任意文件并执行 public 下 .n | pkg/cjxpj/.../private/system/router.n:10-41、crates/nebula/src/httpd.rs:721-735 | 已修复（§11） |
| P0 | 沙箱默认关闭，生产代码从不启用；且路径/网络 guard 覆盖不全 | crates/nebula/src/sandbox.rs:101-108, 163-185, 435-473 | 已修复（§11） |
| P0 | ZIP 条目允许盘符，Windows 下解压可写到任意路径 | crates/nebula/src/builtins/zip.rs:566-579, 628 | 已修复（§11） |
| P0 | 面板文件接口可改写应用内 start.n 等 .n 文件，重启后执行 | crates/nebula-launcher/src/panel_api.rs:750-776 | 已修复（§11） |
| P1 | $密码校验 对空 hash 记录恒真，任意口令通过 | crates/nebula/src/builtins/auth.rs:343-364 | 已修复（§11） |
| P1 | 执行器 .执行 在数据未定义 main 时回落到父词库 main，无限递归，宿主进程栈溢出退出 | crates/nebula/src/builtins/http.rs:374-385、crates/nebula/src/model.rs:658-660 | 已修复（§11） |
| P1 | 用户函数无调用深度限制，递归即进程崩溃；catch_unwind 无效 | crates/nebula/src/interp.rs:1595-1605, 3377-3378 | 已修复（§11） |
| P1 | SSRF 防护漏 IPv4-mapped/NAT64/CGNAT 等地址，HTTP 客户端默认跟随 302，guard 只查首个 URL | crates/nebula/src/sandbox.rs:266-289、crates/nebula/src/builtins/net.rs:59-68 | 已修复（§11） |
| P1 | 网页词库响应头只保留 Content-Type，Location/CSP/Set-Cookie 被丢弃，与文档不符；Content-Type 可 CRLF 注入 | crates/nebula/src/httpd.rs:672-679, 737-744、crates/nebula/src/builtins/http.rs:94-105 | 已修复（§11） |
| P1 | WebSocket 升级发生在路由匹配之前，且不校验 Origin；设置跨域 不作用于 WS | crates/nebula/src/httpd.rs:603-631、crates/nebula/src/ws.rs:53-68 | 已修复（§11） |
| P1 | 每个 TCP 连接一个线程且无上限；#: 每条语句一个 OS 线程，无队列/并发上限 | crates/nebula/src/httpd.rs:130-140、crates/nebula/src/interp.rs:3112-3141 | 已修复（§11） |
| P1 | 线程变量落在进程级 global_var()，跨词库/跨请求/跨线程串数据 | crates/nebula/src/value.rs:647-665, 1422-1426 | 已修复（§11） |
| P1 | 扩展目录 *.dll 首次运行自动进程内加载，安装器无签名/哈希校验 | crates/nebula/src/extloader.rs:239-260, 328、crates/nebula-pkg/src/install.rs:811-850 | 已修复（§11） |
| P1 | 循环 $引入 在编译期递归爆栈（无需运行词库） | crates/nebula/src/parser.rs:1412、crates/nebula/src/imports.rs:2215-2257 | 已修复（§11） |
| P2 | $时间格式化 任意 chrono 格式串可 panic | crates/nebula/src/builtins/time.rs:164-202 | 已修复（§11） |
| P2 | 设置系统变量 存 _g_、读 g，%_g_% 读不到 | crates/nebula/src/builtins/var.rs:55-63、crates/nebula/src/value.rs:1411-1420 | 已修复（§11） |
| P2 | i64 溢出静默升 f64 丢精度；部分表达式溢出时静默不赋值 | crates/nebula/src/interp.rs:597-608, 2857-2863、crates/nebula/src/expr.rs:263-276 | 未修复（P2 后续硬化） |
| P2 | 大整数 1 << 4294967295 / pow 无位数上限，可 OOM | crates/nebula/src/count.rs:217-218, 298-303 | 未修复（P2 后续硬化） |
| P2 | AES-CBC 无 MAC、padding 错误可区分；RSA PKCS#1 v1.5 回显详细错误；MySQL 无 TLS；配置/data.db 明文 0644 | crates/nebula/src/builtins/crypto.rs:186-211, 560-567、crates/nebula/src/builtins/db.rs:1366-1382 | 未修复（P2 后续硬化） |

---

## 1. 执行边界类（最高优先）

### 1.1 面板 WebSocket 未鉴权 + 默认全网卡监听 → 远程代码执行

链路：

1. crates/nebula-launcher/src/host.rs:126-131 注释明确：面板 WS 在 start.n 之前注册进进程级全局路由表，这样 $创建服务器 :8080$ 建好的服务器也能命中 /nebula。
2. crates/nebula-launcher/src/panel_api.rs:40-59 将 /nebula 注册进 nebula::httpd::routes()；:67-84 的 serve 不校验请求、不校验 token、不做 Origin 检查。
3. panel_api.rs:107 的 check_opui_key 恒返回 {"valid":true}。
4. panel_api.rs:460-564 的 dic_debug_run 支持 inline 内容，:474-481 跳过路径检查，:539-540 直接 NebulaDic::from_text，:564 调 dic_run_timeout；docSandbox 默认 false（:464-467），所谓沙箱只是正则黑名单（:523-536）。
5. crates/nebula/src/httpd.rs:477-489 的 normalize_addr 把空地址、:8080、8080 都归一为 0.0.0.0:8080；默认词库 pkg/cjxpj/初始化/资源/默认/start.n:12 正是 $创建服务器 :8080$。
6. panel_api.rs:750-776 的 resolve_rel 虽拒绝绝对路径、.. 和冒号，但允许读写应用目录内任意 .n（如 start.n）；配合未鉴权面板，可先改启动词库再等重启。

影响：局域网/公网任意客户端可连 ws://host:8080/nebula，用调试接口执行任意 Nebula 代码；代码里可 $创建终端$、读写文件、访问内网，等同宿主权限 RCE。即使面板只监听回环，也可被浏览器 CSWSH 利用（见 3.2）。

修复：

- 面板端点强制随机 token + 每次连接校验；check_opui_key 不能恒真。
- 默认只绑定 127.0.0.1；对外监听必须显式配置。
- dic_debug_run 只在开发模式启用，生产构建移除 inline 执行；即使启用也要走独立、鉴权、限权的调试进程。
- 面板与业务服务器分端口/分进程；全局路由表不要把管理端点暴露给业务服务器。

### 1.2 执行器沙箱可自行关闭，且不向派生执行传播

- crates/nebula/src/builtins/http.rs:485-527 创建执行器时写 沙箱="true"，但 设置沙箱 接受 false/0/否/关闭 并写回本地状态。
- http.rs:739-770 的 run_runner 读该值："false" → sandbox=None；只有 Some 时才在 http.rs:353-358 设置 bv.sandbox=true。
- 最小利用：

~~~nebula
$创建执行 独立$
$执行器.设置沙箱 false$
$执行器.执行文件 <任意词库> main$
~~~

子词库的 dic.sandbox=false，创建终端/PHP/Python 等黑名单全部失效。
- 文档 docs/1-内置函数/22-词库执行器.md:58 声称执行器「限制文件读写范围、禁止出网访问内网地址」；实测默认执行器可读沙箱外文件、可访问 127.0.0.1，该承诺不成立。
- 执行网页词库（http.rs:205-214）、执行网页词库文件（:194-203）、执行词库函数（:172-192、:233-271）各自 from_file/from_text 新建 NebulaDic，默认 sandbox=false，从执行器沙箱内调用即可逃逸。

修复：

- 删除 设置沙箱 false，或只允许宿主 C ABI 在可信上下文调用；词库代码不应有开关权限。（2026-10-30 已改为一键隔离：`设置沙箱` 是 `设置一键隔离` 的兼容别名，默认同时开关函数名单与路径/网络沙箱；路径关闭需宿主 `EXECUTOR_ALLOW_PATH_SANDBOX_OFF=true`，否则拒绝且直接改变量也无效，见 §11.1.2。）
- 沙箱是能力继承而非每个 NebulaDic 的布尔值：所有派生执行、指针调用、事件、路由执行都必须继承调用方能力集。
- 黑名单改为默认拒绝 + 能力白名单（文件根、网络域、进程、扩展）。

### 1.3 指针/函数值分派早于沙箱检查

crates/nebula/src/interp.rs:1641-1656 在 ctx.dic.sandbox 检查（:1703）之前直接 return：

~~~rust
if let Some(Value::Ptr(p)) = ctx.val.get(name) {
    return Ok(Value::Str(crate::runner::ptr_run(&p, &args.string_after(1))));
}
~~~

ptr_run（crates/nebula/src/runner.rs:1176-1184）用 NebulaDic::from_file 新建词库，沙箱默认关闭；指针 本身也不在 sandbox.rs:12-45 的 BLOCKED 名单。执行器沙箱内可：

~~~nebula
p:$指针 <任意文件> <函数>$
$p 参数$
~~~

修复：指针调用必须先做与普通函数相同的沙箱/能力检查，再分派；指针 加入受控名单；ptr_run 继承调用方能力，而不是新建默认词库。

### 1.4 沙箱默认关闭 + 覆盖不全

- crates/nebula/src/sandbox.rs:101-108 的 Sandbox 默认 enabled=false；check_path/check_net 在未启用时直接返回 true（:163-165、:183-185）。
- 全仓库只有 crates/nebula/tests/sandbox_guard.rs:17,23 调用 set_sandbox，生产代码零调用。也就是说，除非宿主/词库显式开启，$写文件$/$读文件$/$创建终端$ 没有任何路径或网络隔离。
- docs/crates/nebula/docs/semantics.md:21 说「私有目录是唯一读写区」，:39 说「私有目录限制、沙箱、绝对路径与 .. 越界拒绝」；与实现相反。
- 即使启用沙箱，PATH_FUNCS（sandbox.rs:435-460）只覆盖 23 个函数，以下高危 I/O 不在名单，且对象方法调用完全绕过 guard_call：
  - 追加字节（crates/nebula/src/builtins/file.rs:837-844）——实测沙箱 allow 目录内可写 allow 外文件：$追加字节 <allow 外文件> HACKED$ 成功。
  - 解压/全部解压（crates/nebula/src/builtins/zip.rs:136-158）、备份服务器（zip.rs:19）。
  - 写配置/读配置（crates/nebula/src/builtins/config.rs:331-394）、写图片（image.rs:1915）、输出文件（http.rs:145-170）。
  - 打开sqlite（db.rs:1346-1358）对绝对路径直接 open；sqlite.执行 可 ATTACH/VACUUM INTO 任意文件。
  - 导入（imports.rs:236）对绝对路径/盘符直接放行。

修复：

- 默认启用沙箱，且只允许显式授权的私有目录；对外部/不可信词库强制开启。
- 不要用「函数名黑名单 + 取第 1/2 个参数」做安全边界：在文件系统、网络、进程、数据库 API 层统一做能力检查，方法调用同样覆盖。
- 路径检查必须 canonicalize 后做前缀比较，并防 TOCTOU/符号链接/junction。

### 1.5 ZIP 盘符逃逸

crates/nebula/src/builtins/zip.rs:566-579 的 safe_entry 去掉前导 /、拒绝空段/./..，但允许 C: 段；zip.rs:628 用 Path::new(dest).join(&entry)，Windows 上 C:\... 会直接覆盖 dest。解压/全部解压 又不在 PATH_FUNCS，沙箱也拦不住。

修复：拒绝任何含 :、以 / 或 \ 开头、含 .. 的条目；解压后 canonicalize 校验目标在 dest 下；同时限制符号链接条目。

### 1.6 执行器 .执行 递归崩溃

[实测] 最小复现：

~~~nebula
[函数]main
执行器:$创建执行 独立$
$执行器.执行 值:1$
~~~

进程以 STATUS_STACK_OVERFLOW (0xc00000fd) 退出。根因：run_child 在 http.rs:374-385 把父词库的 函数/公开函数/私有函数 合并进子词库，is_merge_reserved（model.rs:658-660）只排除 初始化/@头部/库初始化::，不排除 main。子数据只有 值:1、没有 main 时，触发词 main 命中父 main，再次执行 $执行器.执行 值:1$，无限递归。

影响：任何带 [函数]main 的宿主词库，只要调用 .执行 且数据未自带 main，就会把宿主进程打崩；这是可用性问题，也可被不可信词库用来 DoS。.执行文件 在目标文件自带 main 时未复现崩溃（先命中子 main），但同样不应回落到父 main。

修复：合并父函数时排除 HEADER_TRIGGER/MAIN_TRIGGER/INIT_TRIGGER；子词库找不到触发词时返回明确错误，而不是回落到父词库；同时加调用深度上限和栈保护。

### 1.7 扩展 DLL 自动加载 + 安装无校验

- crates/nebula/src/extloader.rs:239-260 扫描扩展目录，:328 用 libloading::Library::new 进程内加载并调 ext_init；crates/nebula/src/runner.rs:526-531 首次运行自动 ensure_lib_extensions。
- crates/nebula-pkg/src/install.rs:811-850 安装扩展时没有签名/哈希/来源校验；install.rs:776-797, 919-932 的包校验只哈希相对路径与 nebula.ini，全仓无哈希比较点。
- 结果是：安装一个恶意库 = 以宿主权限执行任意原生代码，且没有任何提示或隔离。

修复：扩展必须签名/白名单；首次加载前显式用户确认；能不用进程内 DLL 就不用，改为隔离子进程 + 能力协议；包管理器校验完整哈希与签名。

---

## 2. 文件与网络

### 2.1 默认路由路径穿越（任意读 + .n 执行）

pkg/cjxpj/初始化/资源/默认/private/system/router.n:10-41：

~~~nebula
.*
访问路径:%括号0%
...
存在:$存在文件 %网站根目录%%访问路径%$
...
否则如果:%文件后缀%==.n:
    $执行词库文件 %网站根目录%%访问路径% main$
...
否则:
    $输出文件 %网站根目录%%访问路径%$
~~~

crates/nebula/src/httpd.rs:721-735 的 split_target 只按 ? 切分，不 URL 解码、不规范化 ..；%括号0% 保留原始路径。请求 GET /../private/system/config.yaml 时，%网站根目录%/../private/system/config.yaml 逃出站点根目录，$输出文件$ 直接读；请求 /../public/x.n 则走 $执行词库文件$，可执行站点内任意 .n。

修复：路由匹配前做一次 URL 解码 + 拒绝任何 ../. 段 + canonicalize 后校验前缀；$执行词库文件$ 自己也应再次校验，不能只依赖路由。

### 2.2 SSRF：地址判定漏判 + 重定向绕过

- crates/nebula/src/sandbox.rs:266-289 的 is_lan 对 IPv6 只判 loopback/unspecified/multicast/fc00::/7/fe80::/10；以下实测均返回 false：
  ::ffff:127.0.0.1、::ffff:7f00:1、64:ff9b::7f00:1、100.64.0.1、198.18.0.1、192.0.0.1。
- crates/nebula/src/builtins/net.rs:59-68 的 build_agent 默认跟随跳转（只有 禁用跳转 时置 0）；guard_call 只校验调用参数里的首个 URL，302 到 127.0.0.1 不会再检查。
- DNS rebinding/解析后地址变化也未锁定。

修复：解析后对每一跳重新校验，禁用重定向或逐跳校验，连接时绑定已校验 IP；补齐 ::ffff:0:0/96、64:ff9b::/96、100.64.0.0/10、198.18.0.0/15、192.0.0.0/24、0.0.0.0/8 等特殊段。

### 2.3 SQLite 任意文件

crates/nebula/src/builtins/db.rs:1346-1358 的 打开sqlite 对绝对路径直接 open；sqlite.执行 直接 prepare + execute，可 ATTACH DATABASE '/path' AS x、VACUUM INTO '/path' 写任意文件；打开sqlite 不在 PATH_FUNCS，方法调用也不经过 guard_call。

修复：方法级路径校验；SQLite authorizer 拒绝 ATTACH/VACUUM INTO/扩展加载；只允许私有目录。

### 2.4 导入 路径与符号链接

crates/nebula/src/imports.rs:225-236 对 canonicalize 失败走 Err(_) => Ok(false)（fail-open），且绝对路径/盘符直接放行；is_symlink 不覆盖 Windows junction；ensure_within_private（:442-483）只做词法比较，存在 TOCTOU。

修复：失败即拒绝；统一用 canonicalize + 文件句柄/openat 语义；拒绝 junction/重解析点。

---

## 3. HTTP / WebSocket / 模板

### 3.1 输出头部 被丢弃 + CRLF 注入

- crates/nebula/src/builtins/http.rs:94-105 把 设置头部 的原始 key/val 写入 RESP_HEADERS。
- crates/nebula/src/httpd.rs:672-675 只取 Content-Type；write_response（:737-744）只拼 Content-Type，其余头（Location/CSP/Set-Cookie 等）全部丢弃。
- 文档 docs/0-词库语法/09-网页词库语法.md:50 和 docs/6-词库开发/02-API词库开发.md:32 声称 输出头部:{"Location":"..."} 会统一写入响应头；实际不会，302 跳转、CSP、手动 Set-Cookie 均失效。
- Content-Type 的值原样拼进状态行；若词库把用户输入放进该值，\r\n 可注入额外头/响应体（响应拆分）。

修复：HttpResponse 增加 headers: Vec<(String,String)>，统一输出并过滤 CR/LF、hop-by-hop 头；输出头部 与 设置头部 合并语义按文档实现。

### 3.2 WebSocket CSWSH

crates/nebula/src/httpd.rs:603-631 在 routes.find(path) 之前处理 WS 升级；crates/nebula/src/ws.rs:53-68 的 accept 不校验 Origin，也不校验 token。设置跨域 只设置全局 CORS 标志（httpd.rs:234-243、builtins/server.rs:277），与 WS Origin 无关。

修复：先匹配路由再升级；WS 强制 Origin 白名单 + 会话 token；默认拒绝跨站。

### 3.3 连接/内存 DoS

- httpd.rs:12-13：正文上限 16MB、单次读写超时 30s；:538-555 每次 read 重置 30s，慢速攻击可长期占用连接。
- httpd.rs:130-140 每个 TCP 连接 thread::spawn，无并发上限；头部上限 1MB，可耗尽线程/内存。
- ws.rs:49 MAX_MESSAGE_SIZE=64MB，每连接可预分配大块内存。

修复：连接数信号量/线程池；头部总时长与总连接时长上限；正文流式限额；WS 帧上限降到业务所需；按 IP 限速。

### 3.4 Cookie 安全属性

crates/nebula/src/builtins/http.rs:15-48 的 set_cookie 拒绝 ;/CR/LF，但无 Secure/SameSite，HttpOnly 默认 false。文档也只暴露 HttpOnly 选项。

修复：默认 HttpOnly; Secure; SameSite=Lax，允许显式关闭；__Host- 前缀支持。

---

## 4. 认证、密码学与数据保护

### 4.1 空 hash 认证绕过 [实测]

crates/nebula/src/builtins/auth.rs:343-364：

~~~rust
let parts: Vec<&str> = stored.trim().split(':').collect();
if parts.len() != 4 || parts[0] != "pbkdf2_sha256" { return Ok(Value::Bool(false)); }
...
let expect = b64url_decode(parts[3])?;
let hash = pbkdf2_sha256(password.as_bytes(), &salt, iterations, expect.len());
Ok(Value::Bool(ct_eq(&hash, &expect)))
~~~

b64url_decode("") 返回空 Vec（util.rs:315-318 的 STANDARD.decode("") 为 Ok(vec![])），expect.len()=0，PBKDF2 输出空，ct_eq([],[]) 为真。

实测：

~~~nebula
$密码校验 whatever pbkdf2_sha256:1000:c2FsdA==:$
~~~

输出 true。任何使用该函数校验「空 hash 记录」的登录逻辑都会被任意口令通过。

修复：salt/expect 必须非空且 expect.len() 固定为 32；比较前校验长度；对空/畸形记录直接失败并告警；不要让调用方决定 dklen。

### 4.2 AES-CBC 无 MAC / padding oracle

crates/nebula/src/builtins/crypto.rs:186-211 只检查 padding 范围，不检查每个 padding 字节，也没有 MAC；解密错误可区分。建议改用 AES-GCM/ChaCha20-Poly1305，或 encrypt-then-MAC，并统一错误信息。

### 4.3 RSA PKCS#1 v1.5 错误回显

crates/nebula/src/builtins/crypto.rs:560-567 解密失败返回详细错误，构成 Bleichenbacher oracle。建议只返回统一失败，或改用 OAEP。

### 4.4 传输与落盘

- crates/nebula/src/builtins/db.rs:1366-1382 的 MySQL OptsBuilder 未设置 ssl_opts，Cargo.toml:103 只启用 features=["minimal"]，无 TLS；凭据与数据明文。
- crates/nebula/src/builtins/ext.rs:346-350, 362-385 的 SMTP 只在 465 隐式 TLS，可被降级到明文 AUTH PLAIN。
- crates/nebula/src/config.rs:11, 65-74 与 crates/nebula/src/globaldb.rs:26-30 的配置/data.db 明文落盘，全仓无 set_permissions，默认 0644。
- crates/nebula/src/imports.rs:23-33, 566-572 的 DICT_KEY 为空，无 set_dic_key 调用；「加密发布」实际按明文解析，形成虚假安全感。

---

## 5. 运行时正确性与稳定性

### 5.1 递归无深度限制 → 栈溢出 [实测]

interp.rs:1595-1605、:3377-3378 没有调用深度计数；[函数]f + $f$ 无限递归直接 STATUS_STACK_OVERFLOW，catch_unwind 捕获不到（进程 abort）。任何不可信词库可打崩宿主。

修复：解释器帧深度上限（如 256）、每线程显式 stack_size、超限返回可捕获错误；同时对 deep_copy/to_json/apply_json_placeholders 加深度/大小限制。

### 5.2 时间格式化 panic [实测]

crates/nebula/src/builtins/time.rs:164-202 用 dt.format(pattern).to_string()；$时间格式化 2024-01-01 %$ 触发：

~~~text
a Display implementation returned an error unexpectedly: Error
~~~

（chrono 的 DelayedFormat 在 Display 中返回错误，to_string panic。）模板 format_time（crates/nebula/src/template.rs:449-468）同样。修复：用 format::write 检查错误，或白名单格式字符。

### 5.3 系统变量键不一致 [实测]

crates/nebula/src/builtins/var.rs:55-63 先 trim_matches('_') 再存 format!("_{}_", name)，最终键是 _g_；读取 thread_var_name（value.rs:1411-1420）只去一层下划线得到 g。实测 $设置系统变量 g AAA$ 后 %_g_% 为空、%__g__% 为 AAA。文档 docs/1-内置函数/04-文件操作.md:199 却声称 %_名_% 可读。

修复：设置与读取使用同一个规范化函数；补回归测试。

### 5.4 线程变量进程级共享 [实测]

value.rs:647-665, 1422-1426 的 target_thread()/set_thread_var_raw 实际读写 global_var()。实测词库 A 设置 token=SESSION-A，同线程词库 B 与另一 OS 线程词库 C 都能读到；HTTP 每连接一线程，多租户/并发请求会串会话。文档若声称「线程变量隔离」，不成立。

修复：真正的线程本地存储（thread_local）或按请求上下文隔离；不要用进程级 map。

### 5.5 整数溢出语义分裂 [实测]

- $计算 9223372036854775807 + 1$ 输出 9223372036854776000（静默转 f64）。
- interp.rs:597-608 的快速路径升 f64；expr.rs:263-276 的 checked_add 溢出返回 None；assign_expr_fast（interp.rs:2857-2863）遇到 None 静默不赋值。同一表达式在不同路径结果不同。

修复：统一溢出策略（报错或统一升 f64）；不要静默跳过赋值。

### 5.6 其他资源耗尽

- count.rs:217-218 的 l.pow(e) 只把指数转 u32，无位数上限；:298-303 的 l << n 只查 32 位。1 << 4294967295 约需 512MB，编译期折叠（compile.rs:671, 796）或运行期 [...] 都能 OOM/卡死。
- ast.rs:213-228 嵌套块无深度限制，:69-70 每层闭合克隆整段 raw，O(N²)；compile.rs:394-405, 1107、expr.rs:174-202 递归无上限。
- interp.rs:3112-3141 的 #: 每条语句 thread::Builder::spawn 一个 OS 线程，并 clone_deep 整个作用域，无并发/队列上限；循环 #: 可耗尽内存/线程。
- interp.rs:2414-2429 的 Str.repeat、2841-2851 的大数乘、2505 的 while idx>=len push Null 无内存配额。

修复：全局内存/时间/输出配额；#: 用有界线程池；大整数运算限位数；解析/编译加深度与节点数上限。

### 5.7 编译期 $引入 循环

crates/nebula/src/parser.rs:1412 每次 build_dic 新建 ImportStack；imports.rs:2255-2258 递归 build_dic 不传栈，:2215 的 MAX_IMPORT_DEPTH=64 与 :2230 的环检测只对当前栈有效。A 引 B、B 引 A 在编译期无限递归爆栈，不需要执行，打开词库即可 DoS。

修复：引入栈/已访问集合作为编译上下文显式传递；深度上限对所有递归生效；load_import 加缓存与超时。

---

## 6. 能力缺口与文档不符

### 6.1 文档承诺但未实现/不生效

| 文档 | 承诺 | 实际 |
|---|---|---|
| docs/crates/nebula/docs/semantics.md:21, 39 | 私有目录唯一读写区；绝对路径/.. 拒绝；沙箱 | 沙箱默认关闭；文件内置大量任意路径；路径穿越可用 |
| docs/1-内置函数/22-词库执行器.md:58 | 执行器限制文件范围、禁止内网 | 默认执行器可读沙箱外文件、访问 127.0.0.1；可 设置沙箱 false |
| docs/0-词库语法/09-网页词库语法.md:50、docs/6-词库开发/02-API词库开发.md:32 | 输出头部 统一写入响应头 | 只保留 Content-Type，Location/CSP 丢弃 |
| docs/1-内置函数/04-文件操作.md:199 | 设置系统变量 g 后 %_g_% 可读 | 存 _g_、读 g，%_g_% 为空 |
| docs/skills、README 多处 | 沙箱/私有目录是安全边界 | 生产代码从不 set_sandbox |

### 6.2 平台/宿主能力缺口

- C ABI 机器人接口未实现：crates/nebula/src/sdk.rs:554-629 的 NebulaBotStart/NebulaBotStop/NebulaBotAuth 等返回 BOT_UNSUPPORTED。注意：词库层的 机器人 注入类与 builtins/bot.rs 是存在的（classes.rs:135、bot.rs:110-153，有界异步池 4 线程/512 队列），缺口只在 C ABI 宿主集成，不等于机器人功能整体缺失。
- C ABI 编译产物加载未实现：sdk.rs:678-685 的 NebulaRunCompiled 恒返回「暂未实现」；而 crates/nebula-launcher/src/bin/nebula-dic.rs:48 已能 unmarshal_build_value，说明反序列化本身存在，C ABI 只差导出。
- PHP 执行未实现：crates/nebula/src/builtins/http.rs:216-223 两个 PHP 内置恒 Err("暂未实现（引擎未内置 PHP 运行时）")；文档未把它列为能力，但执行器黑名单里仍列 PHP/Python，属预留/未收尾。
- 无包签名/完整性校验：crates/nebula-pkg/src/install.rs:776-797, 919-932 下载后只做路径哈希，没有签名验证；配合 DLL 自动加载即供应链 RCE。
- 无资源配额/调用深度/输出上限：见 5.1、5.6。
- 无默认管理面认证：见 1.1。

### 6.3 语言设计层面的限制（非 bug，但影响表达力）

这些是 Nebula 的既有设计选择，文档已有说明，列在此避免误判为漏洞：

- 无字符串字面量：a:"" 是两个引号字符，空值写 a:；无法直接表达任意前导/尾随空格、换行、引号文本。
- $...$ 不能嵌套：函数调用不能作为另一个函数调用的参数，只能先赋值再引用。
- $计算 严格从左到右且不支持括号（docs/1-内置函数/02-计算.md:41）；[...] 才有标准优先级。$计算 1 + 2 * 3$ = 9，[1 + 2 * 3] = 7。
- 动态类型 + 静默数值退化：i64 溢出转 f64 丢精度；非 JSON 基座的箭头写入静默无效。
- 错误处理只有 try 变量:：没有 finally/异常类型/堆栈；$报错$ 可主动抛错，但不可捕获类型化异常。
- 原生扩展无隔离：DLL 在进程内运行，扩展 API 即宿主权限。

---

## 7. 最小复现清单

1. 执行器递归崩溃

~~~nebula
[函数]main
执行器:$创建执行 独立$
$执行器.执行 值:1$
~~~

预期：子词库无 main 时报错；实际：STATUS_STACK_OVERFLOW。

2. 空 hash 认证绕过

~~~nebula
$密码校验 whatever pbkdf2_sha256:1000:c2FsdA==:$
~~~

实际输出 true。

3. 系统变量键不一致

~~~nebula
$设置系统变量 g AAA$
%_g_% / %__g__%
~~~

%_g_% 为空，%__g__% 为 AAA。

4. 时间格式 panic

~~~nebula
$时间格式化 2024-01-01 %$
~~~

报 a Display implementation returned an error unexpectedly: Error，进程/线程 panic。

5. 沙箱外追加写
全局沙箱 allow 目录 A，执行 $追加字节 <A 外文件> HACKED$，文件被改写。

6. 线程变量串号
A 词库 $设置系统变量 token SESSION-A$，B/C 词库 %__token__% 均读到 SESSION-A。

---

## 8. 修复优先级建议

立即（P0，发布阻断）

1. 面板：token 鉴权、默认回环、关闭 dic_debug_run inline、管理面与业务面分离。
2. 执行器：移除 设置沙箱 false，沙箱能力向所有派生执行/指针/事件/路由继承。
3. 路由：URL 解码 + .. 拒绝 + canonicalize 前缀校验；$执行词库文件$/$输出文件$ 自身再校验。
4. 沙箱：默认开启；补齐文件/网络/数据库/进程 API 的方法级检查；路径检查防 symlink/junction/TOCTOU。
5. ZIP：拒绝盘符/绝对路径/..，解压后 canonicalize 校验。
6. 扩展：签名/白名单/用户确认，或改为隔离子进程；包管理器校验完整哈希。

短期（P1）

7. $密码校验 拒绝空 salt/hash，固定 32 字节。
8. 执行器合并不含 main/@头部；找不到触发词报错；加调用深度上限。
9. SSRF：逐跳校验、禁跳转、补齐特殊地址段。
10. 响应头模型重构 + CRLF 过滤；实现 输出头部。
11. WS：路由优先、Origin/token 校验。
12. 连接数/线程池/内存/时间配额；#: 有界池。
13. 引入栈显式传递 + 编译深度上限。
14. 线程变量改为请求/线程隔离。
15. 数据库 TLS、配置/data.db 权限、SMTP 强制 TLS、AES-GCM、RSA-OAEP。

中期（P2）

16. 时间格式安全化、系统变量键统一、溢出策略统一、大整数限位。
17. 补安全回归测试：路径穿越、ZIP 盘符、空 hash、执行器逃逸、SSRF、CRLF、WS Origin、递归深度、连接上限。
18. 文档与实现对齐：沙箱默认值、执行器隔离、响应头、系统变量；对未实现的 PHP/C ABI 能力明确标注。

---

## 9. 已确认安全的点（避免误伤）

- JWT：算法固定 HS256，签名比较使用恒时比较（crates/nebula/src/builtins/auth.rs:124, 151-157）。
- ZIP 普通条目：已做 ../绝对路径的基础过滤（盘符除外，见 1.5）。
- SQL 标识符：有转义/白名单处理（SQLite ATTACH 仍是缺口）。
- 静态文件回退 util::serve_static（crates/nebula/src/util.rs:320-346）做了 .. 拒绝 + canonicalize 前缀校验，默认 router 没有走这条安全路径。
- JIT：未发现越界/别名/悬垂；MAX_ARGS=8 有检查；溢出回退解释器。
- 全仓无 unsafe impl Send/Sync；FFI 导出经过 guard。

---

## 10. 审计限制

- 未做端到端网络利用（面板 RCE、路由穿越、SSRF、CSWSH 为代码链推演）；未做模糊测试、压力测试、二进制逆向。
- 未覆盖 android/、desktop/、frontend/、wasm/、vscode-nebula/ 的前端/宿主代码；这些目录可能引入额外攻击面。
- 未验证所有 505 个内置函数，仅覆盖与执行边界/文件/网络/认证/DB/HTTP 相关的部分；未做并发/长跑/内存压力测试。
- 现有测试全绿不代表安全：修复前的上述问题均无对应回归用例；修复后新增的回归测试见 §11.5。


---

## 11. 修复记录（P0/P1 与已修 P2）

> 本节记录修复后的状态，覆盖 §1–§7 的审计时描述。基线仍是 972551c；P0/P1 修复与后续能力补全已分批提交，执行器一键隔离为 2026-10-30 追加。
> 验证命令与结果见 §11.6。所有「已修复」项都有回归测试或可重复的代码路径；「残余」单列，不把缓解写成彻底解决。

### 11.1 P0：执行边界

#### 11.1.1 面板 WebSocket 鉴权、默认监听与调试接口

- **鉴权入口**：crates/nebula-launcher/src/panel_api.rs:66-185。panel_password() 读取 crates/nebula-launcher/src/settings.rs 的 PANEL_PASSWORD（编译期配置，trim 后非空才启用；不再使用环境变量）；is_loopback_remote() 识别 [::1]:port、host:port、裸 ::1 与 localhost；password_matches() 定长异或比较；PanelAuth { local, authed } 在每条 WS 连接建立时由 req.remote_addr 初始化。
- **行为**：配置了密码时，除 get_opui / ping 外所有请求都要求先通过 check_opui_key，错误的 key 返回 valid:false；未配置密码时，非回环来源除 get_opui / ping 外一律拒绝，并提示在 settings.rs 设置 PANEL_PASSWORD。check_opui_key 不再恒真（旧 panel_api.rs:107）。
- **默认监听**：crates/nebula/src/httpd.rs:500-511 normalize_addr 把空地址、裸端口、:端口 一律归一为 127.0.0.1:端口；只有显式 0.0.0.0:端口 / [::]:端口 才对外监听。默认 pkg/cjxpj/初始化/资源/默认/start.n:12 的 $创建服务器 :8080$ 因此只绑回环。
- **残余**：管理端点仍注册在业务服务器的全局 WS 路由表（panel_api.rs:44-59），没有与业务分端口/分进程；没有按连接随机 token、登录失败限速/锁定；反向代理把 127.0.0.1 当远端时会被判为本机。生产部署应把面板放独立进程或至少独立端口，并在反代层做来源校验。
- **面板文件接口**：dic_save_content 仍可在鉴权通过后写应用目录内任意 .n（包括 start.n），这是管理员编辑能力，不再是未鉴权写；但口令泄露即等价于启动项持久化，需配合上面的部署隔离。

#### 11.1.2 执行器一键隔离：路径/网络关闭需宿主授权

- **提交**：`5339e48`（2026-10-30）已推送 `origin/main`；一键隔离与路径/网络宿主门禁的回归测试见下。
- **一键开关**：`设置一键隔离 [true|false]` 同时切换函数黑白名单与路径/网络沙箱，`设置沙箱` 保留为兼容别名；省略或 `true` 全部开启。`设置函数沙箱` / `设置路径沙箱` 仍可单项控制；路径关闭时函数名单同步关闭（`func_sandboxed()` 依赖 `sandboxed()`）。
- **宿主门禁**：`false` 只有在 crates/nebula/src/settings.rs 的 `EXECUTOR_ALLOW_PATH_SANDBOX_OFF = true` 时才生效；默认 false 返回「执行器路径沙箱不可关闭（宿主未开启 …）」且不改任何开关。即使直接给 `%执行器.路径沙箱%` 赋 `false`，`path_sandbox_on` 在宿主未允许时仍返回 true，读取/执行/状态三处一致，不能绕过方法门禁。
- **函数名单开关**：crates/nebula/src/model.rs 的 `BuildValue.func_sandbox` 与 `sandbox` 分离，`func_sandboxed()` 只影响 `interp.rs` 的函数黑白名单检查；`sandboxed()` 继续控制路径/网络、JIT 与派生继承。`run_runner` 仅在 `path_sandbox && 函数沙箱` 时把 `Some((blocked, allowed))` 传给 `run_child`，否则清空两表。
- **进程内执行**：crates/nebula/src/builtins/http.rs 的 `run_child` 设置 `bv.sandbox = path_sandbox`、`bv.func_sandbox = sandbox.is_some()`；共享编译产物时直接报「执行器：子词库编译产物被共享，无法应用沙箱与函数黑白名单」而不是静默跳过。
- **隔离 worker**：`WorkerRequest` 新增 `path_sandbox` / `func_sandbox` / `func_block` / `func_allow`（缺省按旧协议 true/不覆盖）；worker 加载后 `Arc::get_mut` 写入 `bv.sandbox` / `bv.func_sandbox` 与名单，只有 `path_sandbox && !allow_paths.is_empty()` 才启用全局 Sandbox；共享编译产物同样失败关闭。
- **父 main 不回落**：http.rs:258-273（exec_dic_func）与 http.rs:385-400（run_child）合并父词库函数表时跳过 MAIN_TRIGGER。这修复了执行数据无 main 时 trigger 回落父 main 导致的无限递归/0xc00000fd。
- **能力层兜底**：crates/nebula/src/sandbox.rs:685-707 guard_call 在存在派生策略时，对内置 BLOCKED 名单（sandbox.rs:13-52，含 创建执行、指针、执行网页词库、执行网页词库文件、执行词库函数、设置工作目录、设置系统变量、创建终端 等）直接拒绝，优先于词库级 删除禁用函数/允许函数；需要显式设置 crates/nebula/src/settings.rs 的 `ALLOW_EXECUTOR_CAPS = true` 才能放开。`设置一键隔离` 也在 BLOCKED / 高危能力表中；`设置路径沙箱` 只受宿主门禁约束。
- **派生执行继承**：crates/nebula/src/runner.rs:884-888 在每次 run_ctx_inner 用 enter_inherit(d.data.sandbox) 建立线程级继承；sandbox.rs:241-290 的 executor_policy() 把可访问路径限制到应用目录/pkg/vendor，check_path/check_net 同时满足全局策略与派生策略；sandbox.rs:310-312 active() 合并两者；interp.rs 用 `func_sandboxed()` 判断是否走函数名黑名单；jit.rs:585/720 仍用 `sandboxed()` 判断 JIT 是否可用。
- **回归测试**：crates/nebula/tests/security_fixes.rs 的 executor_sandbox_still_limits_paths_after_unblock、executor_does_not_fall_back_to_parent_main（`设置沙箱 false` 后显式子词库仍执行且不回落父 main）、executor_blocks_derived_high_risk_builtins；crates/nebula/tests/executor_sandbox_split.rs 6 个用例覆盖默认名单拦截自定义函数、关闭函数名单后路径仍受控、高危能力仍拦截、路径开关默认不可关闭、一键隔离默认开启/拒绝关闭、直接给 `%执行器.路径沙箱%` 赋值不能绕过宿主门禁；crates/nebula/src/builtins/http.rs 的 sandbox_switch_tests 3 个单测覆盖开关组合与直接改变量。
- **残余**：执行器仍在宿主进程内运行，不是独立低权限进程；`ALLOW_EXECUTOR_CAPS` 与 `EXECUTOR_ALLOW_PATH_SANDBOX_OFF` 都是部署方显式逃生门；隔离 worker 无文件/网络代理；对象方法仍需逐个补 guard（ZIP 已补，见 §11.1.4）。

#### 11.1.3 默认路由路径穿越

- crates/nebula/src/httpd.rs:751-789：split_target 对 query 做 percent-decode；normalize_target_path 把 \ 转 /、丢弃 . 与空段、逐段消解 ..、补前导 /。路由匹配、网页词库匹配、静态回退、输出文件 都使用规范化后的 path（httpd.rs:684-735）。
- 默认 pkg/cjxpj/初始化/资源/默认/private/system/router.n 的 %网站根目录%%访问路径% 不再能把 ../ 带进文件读取；%访问路径% 已是规范路径。
- **残余**：规范化是词法层的，不替代 util::serve_static 的 canonicalize；如果后续新增路由直接使用原始 req.path，仍会绕过。

#### 11.1.4 沙箱默认值与能力覆盖

- **默认启用**：crates/nebula/src/engine.rs:58-76 Engine::run 创建 Sandbox::default() 后 enable()，allow_paths = [数据目录, pkg_root]；NEBULA_ALLOW_PATHS / NEBULA_ALLOW_NET 可追加，NEBULA_DISABLE_SANDBOX 可显式关闭。启动器 host.rs:104 走 Engine::new，因此默认部署生效。
- **pkg_root 的必要性**：launcher 的 [f]初始化 会写 %库目录%（host.rs:225）；只放行数据目录会让 pkg/演示库/lib_init.txt 被拦。pkg 是库安装根，放行它是为了让库初始化/升级可写。代价是脚本可改 pkg 下的 .n，属于下一节残余。
- **路径覆盖**：sandbox.rs:567-604 PATH_FUNCS 现含 执行网页词库文件、指针、读配置、写配置、执行词库文件（含第 4 参 real）、追加字节、解压/全部解压、输出文件、写图片/读图片、打开sqlite、执行词库函数 等；sandbox.rs:616-624 NET_FUNCS 含 创建mysql 的 host 参数。
- **进程能力**：sandbox.rs:606-613 PROCESS_EXEC（创建终端/创建Shell终端/终端_监听执行/PHP/Python/执行DEX/Shizuku执行）在沙箱启用且未设 NEBULA_ALLOW_PROCESS_EXEC 时默认拒绝。
- **对象方法**：run_class_method（interp.rs:1913）不走 guard_call，因此给 ZIP/ZIP工具 的路径方法单独加了 guard_path_arg（sandbox.rs:672-683；builtins/zip.rs 各方法）；SQLite 的 执行 在沙箱启用时拒绝 ATTACH/DETACH/VACUUM/LOAD_EXTENSION（builtins/db.rs:1018-1050）。
- **残余**：路径检查是 canonicalize + 词法归一化，存在 symlink/junction 与检查后替换的 TOCTOU 窗口；对象方法没有通用拦截，新增原生类必须逐个补；pkg 可写意味着可持久化改库；直接调用 dic_run 的嵌入式用法不经过 Engine，默认没有沙箱（由宿主自行 sandbox::set_sandbox）。

#### 11.1.5 ZIP 盘符逃逸

- crates/nebula/src/builtins/zip.rs:586-607 safe_entry 拒绝 //、NUL、盘符、绝对路径、非 Component::Normal；解压/全部解压/解压条目 统一使用。单元测试 safe_entry_rejects_windows_and_traversal_names（zip.rs:903 起）。
- **残余**：解压后没有再次 canonicalize 目标目录；如果目标目录本身是符号链接，仍可能落到链接目标（这是「允许写目标目录」的语义边界，不是条目逃逸）。

#### 11.1.6 面板改写 start.n

- 未鉴权路径已关闭（§11.1.1）；resolve_rel（panel_api.rs:830-840 附近）拒绝绝对路径、.. 与冒号，dic_save_content 仍允许写应用目录内 .n。这是「已认证管理员可编辑启动词库」的保留能力，不应再宣传为任意远程写入。
- 建议后续把 start.n 单独标记为只读/需二次确认，或把面板编辑限制到 dic/、public/ 等非启动目录。

### 11.2 P1

1. **空 hash 口令校验**：crates/nebula/src/builtins/auth.rs:359 后新增 salt.len() < 8 || expect.len() != 32 || iterations < 1000 返回 false；回归 empty_password_hash_never_verifies（实测旧实现返回 true）。
2. **执行器递归**：见 §11.1.2；父 main 不再并入子词库，0xc00000fd 复现消失。
3. **函数调用深度**：crates/nebula/src/interp.rs:22-47 MAX_CALL_DEPTH = 64 + thread-local CALL_DEPTH + CallDepthGuard；interp.rs:1297-1305 超限返回「函数调用层级超过上限 64（可能存在无限递归）」，不再栈溢出 abort。回归 recursive_function_is_stopped_at_depth_limit。
4. **SSRF**：sandbox.rs:352-409 is_lan 先处理 IPv4-mapped、NAT64 64:ff9b::/96、6to4 2002::/16，V4 增加 100.64/10、198.18/15、192.0.0.0/24、192.0.2.0/24、198.51.100/24、203.0.113/24；sandbox.rs:411-434 check_lan_addr 接受完整 URL；builtins/net.rs:59-68 与 build_request_agent 在 sandbox::active() 时 redirects(0)，302 不再绕过首跳校验。
5. **响应头与 CRLF**：httpd.rs:202-219 set_response_header 拒绝空名、名含 CR/LF/冒号、值含 CR/LF；httpd.rs:824-880 write_response 遍历额外头，过滤非法名、Content-Type/Content-Length/Transfer-Encoding/Connection、含 CR/LF 的值，并中心化校验 resp.content_type（空/含 CR/LF/NUL 回退 application/octet-stream）；Set-Cookie 值含 CR/LF/NUL 时跳过。Location/CSP/Set-Cookie 现在能透传，不再只保留 Content-Type。
6. **WS Origin 与路由顺序**：httpd.rs:793-822 ws_origin_allowed（无 Origin 放行、Origin: null 拒绝、authority 与 Host 大小写不敏感比较）；httpd.rs:625-660 先校验 Origin 再 find_ws，失败 403、无 handler 404，不再回落到普通路由。仅设置跨域 仍不作用于 WS；浏览器同源策略外的客户端需显式 Origin。
7. **连接/线程上限**：httpd.rs:15-31 MAX_CONNS=256 + ACTIVE_CONNS + ConnGuard；interp.rs:3152-3200 MAX_ASYNC_THREADS=256 + AsyncSlot，超限时 #: 退化为同步执行（不丢语句）。没有排队/背压，达到上限后新连接被直接丢弃。
8. **线程变量隔离**：value.rs:1424-1460 THREAD_VARS 为每 OS 线程一份；global_var() 返回当前线程表；get_thread_var_raw 回退进程级 system_var()；_名_ 赋值走 Val::set 的线程分支（value.rs:691-694）。设置系统变量 改为进程级 set_system_var（value.rs:1441-1444、builtins/var.rs:55-64），系统变量与线程变量分离。回归 thread_variables_do_not_leak_between_threads 与 system_variables_are_visible_across_threads。
9. **扩展 DLL 自动加载**：runner.rs:377-390 extensions_allowed() 仅在 settings::ALLOW_EXTENSIONS 为 true 时加载；未签名扩展还要 EXT_ALLOW_UNSIGNED。EXT_HOST 可把文件型 DLL 移到独立宿主进程。nebula-pkg 已实现 Ed25519 签名、内容哈希与签名锁校验（P2 供应链项已补）。
10. **$引入 循环**：parser.rs:1411-1425 新增 build_dic_with_stack，build_dic/build_dic_with_tests 共用 ImportStack；imports.rs:2185/2257/2400 递归编译传入同一栈，循环检测跨嵌套生效。新增 crates/nebula/tests/import_cycle.rs（a.n ↔ b.n 可加载，不爆栈）。path_has_reparse_point 失败改为 fail-closed。

### 11.3 已修的 P2

- **时间格式 panic**：builtins/time.rs:165-202 fmt_time 对非法 chrono 格式回退原文（%Q 等不再 panic）；时间格式化 2024-01-01 %Q 返回 %Q，回归 invalid_time_format_does_not_panic。
- **系统变量键不一致**：设置系统变量 g AAA 写系统表键 g，%_g_% 读取时去一层下划线得到 g，可读到；回归 system_variable_round_trips_with_documented_key。docs/0-词库语法/03-变量.md:58,285 已同步说明「线程变量 _名_，未命中回退系统变量」，不再把两者混为一谈。

### 11.4 审计时未修的 P2 与后续状态（2026-10-29 更新）

审计后已补齐：
- i64 溢出：L5 起整数运算走 checked 路径，溢出报「算术溢出」而不是静默升 f64；除零显式报错。
- MySQL TLS：S5 起 mysql 使用 native-tls，默认 verify-full；明文连接需显式允许。
- 包供应链：nebula-pkg 已有 Ed25519 签名、内容哈希校验与签名锁条目；可复现归档另有固定时间戳/排序。
- #: 背压：异步改为有界线程池，队列满抛可捕获的「并发上限」，不再静默退化同步。
- 配置/数据文件：配置写入为原子替换；secret://file 引用支持；租户密钥限制在租户目录内。

仍成立或部分成立：
- 大整数：pow/移位仍可能因超大指数或位数造成长时间计算或内存压力，依赖执行配额兜底。
- 密码学兼容面：AES-CBC 无 MAC、padding 错误可区分；RSA PKCS#1 v1.5 错误仍较详细；SMTP 仅 465 隐式 TLS。新代码应优先 AES-GCM/ChaCha20-Poly1305。
- 慢速攻击：httpd 无完整请求总时长/最低速率配额；反代后的 loopback 仍可能被当成本机。
- 设置工作目录 仍改进程级 cwd；pkg 目录可写带来持久化改库风险；面板口令仍是单因子且无失败登录限速。
- 扩展：默认不自动加载，可选进程外宿主；但宿主本身尚无 Job Object/seccomp/内存 CPU 句柄上限，吊销列表为静态文件。

### 11.5 回归测试

新增/修改：

- crates/nebula/tests/security_fixes.rs：递归深度、线程变量隔离、系统变量跨线程、空 hash、执行器删禁用项后仍限路径、执行器不回落父 main、派生高危能力被拦、非法时间格式、系统变量键往返。
- crates/nebula/tests/import_cycle.rs：$引入 循环不爆栈。
- crates/nebula/tests/native_class_guard.rs：ZIP/ZIP工具 在全局沙箱下不能越界写。
- crates/nebula/tests/inline_if.rs：run_src 先 nebula::init()，否则 $计算$ 未注册会让条件循环挂起（原测试自身缺陷，不是语言缺陷）。
- crates/nebula/src/sandbox.rs 单测：IPv4-mapped/NAT64/CGNAT、URL 形态、执行器不能重开高危能力。

### 11.6 验证

~~~powershell
$env:CARGO_TARGET_DIR='C:\Users\admin\Documents\rust\rust-nebula\target-test2'
cargo test -p nebula
cargo test -p nebula-launcher
~~~

结果（本次收口）：

- cargo test -p nebula：60 个测试套件、442 个用例全部通过，0 failed，exit 0；日志 audit-final-test4.log。
- cargo test -p nebula-launcher：7 个测试套件、4 个用例全部通过，0 failed，exit 0；日志 audit-launcher-test.log。曾因 Engine 只放行数据目录、库初始化写 pkg/演示库 失败，已在 engine.rs:63-69 追加 pkg_root 后修复。
- 两轮均使用独立 CARGO_TARGET_DIR，避免默认 target 下 nebula.dll 被占用导致 LNK1114。

### 11.7 审计结论（当前）

审计时的「默认部署可远程 RCE」链路已被拆开：面板默认只绑回环且需要口令/本机身份；执行器不能自关沙箱，派生执行有线程级继承和能力层兜底；路由做了路径规范化；ZIP 盘符逃逸关闭；沙箱默认开启并覆盖文件/网络/进程/主要对象方法；递归、SSRF、WS Origin、连接上限、线程变量、DLL 自动加载、引入循环均已有回归测试。

但这不是「已经安全」的结论：扩展默认不自动加载，也可切到进程外宿主，但宿主本身仍无 OS 级沙箱与资源硬限；pkg 可写带来持久化面；面板口令是单因子且无速率限制；路径检查有 TOCTOU；慢速攻击、大整数与部分兼容密码学仍待硬化。生产部署应至少设置 settings.rs 的 PANEL_PASSWORD、把面板与业务分端口、保持 ALLOW_EXTENSIONS 默认关闭、需要扩展时优先启用 EXT_HOST，并按 §11.4 继续硬化。

