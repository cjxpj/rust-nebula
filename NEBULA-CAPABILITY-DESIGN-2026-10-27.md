# Nebula 能力补全设计方案

- 版本：2026-10-29 / v0.33（阶段 0 完成；阶段 1 L1-L5（L4 空值/??/?:/可选链、L5 受检整数与除零）、L6 结构化错误 + finally、L7 函数值、L8 可配置调用层级、L9 模块别名、L10 参数类型最小闭环、S1 TLS 服务端最小闭环、S2 HTTP 客户端安全默认、S5 MySQL TLS、T2 词库格式化 CLI、T1 LSP 最小闭环、T3 lint 最小闭环完成；阶段 2 W1 模板上下文转义硬化、W2/W3 签名会话 + CSRF + Cookie 安全默认 + 登录限速、W4 路由参数 + 通配 + 405/OPTIONS + HEAD 完成、W5 请求体上限与 chunked 解码完成、W7 WebSocket 子协议/背压/帧上限/关闭码/每 IP 连接上限完成、W8 优雅停机（含活动 WS 1001 关闭）完成、静态文件 ETag/Last-Modified/Range/304 完成、R9 健康检查 /healthz /readyz /metrics 与就绪开关完成、S9 类型化配置/设置文件/secret 文件引用完成、T7 Ed25519 包签名/可信发布者/签名锁条目完成、R5 原生扩展 Ed25519 旁签/可信发布者完成、R1 单次分配上限最小闭环、R2 取消传播/文件复制取消最小闭环、T8 可复现归档完成、R6 哈希链审计日志与 nebula-cli audit verify 最小闭环完成、T6 测试/行覆盖率与 lcov 最小闭环完成、H5 静态流式与多段 Range 完成、L14 文本块去缩进/显式原文完成、T10 性能基准完成；返回类型/严格模式/匿名函数/闭包/十进制、T1 的跨文件索引/rename/语义高亮、S1 的 SNI/双向 TLS 白名单/WS over TLS、W1 的默认 CSP、W2 的服务端会话吊销等暂缓）
- 范围：语言表达力、标准库、Web/数据、工具链、运行时与安全模型
- 基线：仓库 972551c + P0/P1 修复；语义以 crates/nebula/docs/semantics.md 与 crates/nebula/docs/nebula.ebnf 为准
- 关联：NEBULA-AUDIT-2026-10-27.md（漏洞与修复记录）

> 本文回答的不是「Nebula 还缺哪些函数」，而是「要让 Nebula 从可用的业务 DSL 长成一门可维护、可诊断、可安全托管的语言，还缺哪些结构能力，按什么顺序补，怎样不破坏现有词库」。
> 所有语法示例都是提案，不代表当前实现；落地前每项都要有 RFC、语法/语义更新、诊断码、正反测试与格式化器支持。

---

## 目录

- [0. 摘要](#0-摘要)
- [1. 现状判断](#1-现状判断)
- [2. 设计原则](#2-设计原则)
- [3. 能力缺口矩阵](#3-能力缺口矩阵)
- [4. 语言层详细设计](#4-语言层详细设计)
- [5. 标准库补全](#5-标准库补全)
- [6. Web 框架能力](#6-web-框架能力)
- [7. 工具链](#7-工具链)
- [8. 运行时治理](#8-运行时治理)
- [9. 兼容性与迁移](#9-兼容性与迁移)
- [10. 分阶段路线](#10-分阶段路线)
- [11. 架构落点](#11-架构落点)
- [12. 每特性验收清单](#12-每特性验收清单)
- [13. 风险与对策](#13-风险与对策)
- [14. 待决策问题](#14-待决策问题)
- [15. 结论](#15-结论)
- [附录 A：与本次审计的对应关系](#附录-a与本次审计的对应关系)
- [附录 B：最小示例（目标形态）](#附录-b最小示例目标形态)

---

## 0. 摘要

Nebula 已经具备一套完整的「文本词库 → 编译 → VM → 沙箱」执行链，强项是触发词驱动、布局即语法、热更新和极低的上手成本。当前缺口不在「能不能写业务」，而在四类工程能力：

1. **表达力边界**：没有行内字符串/统一表达式，错误处理只有 try/报错文本，数值溢出静默退化，函数不能作为值，模块没有命名空间。
2. **生产级标准库**：缺 TLS 服务端、数据库参数绑定/事务/迁移、结构化日志、安全密码哈希、JSON Schema、进程与文件的安全封装。
3. **工具链**：已有 LSP/格式化/lint 最小闭环、包签名、可复现归档、测试运行与行覆盖率、审计校验命令；仍缺调试器与 REPL。
4. **运行时治理**：已有 fuel/墙钟/输出/调用层级/单次分配上限与部分取消传播；仍无存活内存累计配额，没有能力模型（仍是黑名单 + 路径白名单），执行器与扩展仍在宿主进程内。

建议按「先补语言地基，再补生产库，再补工具链，最后做隔离与生态」四阶段推进；每一阶段都以**不破坏现有 .n 词库**为前提，通过 nebula.ini 的「语言版本」显式开启新语义。

**最小可用切片（MVP，建议 10 项）**：表达式内字符串与统一优先级、try/finally/抛出、受检数值溢出、可选类型标注、函数引用、模块别名、TLS 服务端与客户端证书校验、数据库参数绑定/事务、LSP 诊断与补全、运行配额与能力清单。

---

## 1. 现状判断

### 1.1 已经做得好的部分

| 维度 | 现状 | 为什么不建议推翻 |
| --- | --- | --- |
| 执行模型 | 词条 + 头部中间件 + 函数/类/库 | 业务作者按「触发词」思考，改成一 main 入口会失去产品差异 |
| 布局 | 缩进块、块外空行分界 | 已经形成稳定书写习惯，改成花括号是破坏性迁移 |
| 文本优先 | 赋值即文本，插值/调用/算术各有段 | 让非程序员可直接写回复、配置、SQL 片段 |
| 模块 | 文件/库/全局 lib，公开/私有函数 | 已有 owner 隔离与库初始化，方向正确 |
| 编译 | AST → 字节码 → VM，缓存与 lowering | 性能与诊断都可继续加，不需要先换执行器 |
| 安全 | 沙箱、路径/网络检查、执行器策略 | 本次已把默认值和高危绕过补上，缺的是「能力模型」而不是重写 |

### 1.2 当前能力的真实边界

- **文本**：赋值右侧是原始文本，调用参数可用双引号包空格并转义，但表达式内没有字符串字面量；拼接动态 SQL/JSON/路径只能靠中间变量与 %插值%。
- **表达式**：[...] 有优先级与括号；$计算$ 是另一套严格从左到右、无括号的实现，二者语义不一致。
- **错误**：try 变量: 捕获后只暴露一个「报错」文本；没有抛出、finally、错误类型、位置、cause，也没有重试/超时语义。
- **数值**：Value::Int 是 i64，溢出时不同路径分别升 f64 或静默不赋值；没有十进制、没有除零错误。
- **函数**：函数框是词条，Value::Func 存在但外部拿不到；没有匿名函数/闭包/函数引用；递归深度硬编码 64。
- **类型**：没有标注；编译器只能做未定义变量/函数、死代码、实参数量等警告。
- **模块**：只能整包引入，不能起别名；多个库同名变量不暴露，函数名冲突只能靠 owner 规则。
- **并发**：#: 是 fire-and-forget，没有句柄、等待、取消、超时、通道；线程变量已改为线程本地，但跨执行状态仍要靠库模块。
- **Web**：自研 HTTP/1.1 服务器，无 TLS 终止、HTTP/2、流式上传、会话/CSRF 框架；模板转义不是上下文感知。
- **数据**：SQLite/MySQL 以字符串 SQL 为主，缺参数绑定、事务块、迁移、连接池；MySQL 构建未启 TLS。
- **工具链**：VS Code 只有高亮与格式化；已有 LSP/格式化/lint，缺 DAP/REPL/覆盖率；包安装已默认校验签名。
- **治理**：无指令数/内存/墙钟/输出配额；执行器与扩展在宿主进程内；沙箱仍是名单 + 路径白名单，新增内置/对象方法容易漏。

### 1.3 「缺失」与「漏洞」要分开

漏洞是「已有承诺没做到」，本次审计的 P0/P1 属于这一类，已按 NEBULA-AUDIT-2026-10-27.md §11 修复。
能力缺失是「语言没提供表达手段」，不能靠补漏洞解决。本文只讨论后者；安全能力（配额、隔离、能力模型、签名）作为地基单列，不再用「再加一个黑名单」方式补。

---

## 2. 设计原则

1. **加法优先，版本门控**：新语法不改变已有合法词库的含义；有歧义的形式先诊断，不静默改义。通过 nebula.ini 的「语言版本 = 2.1」或头部 //@语言版本 2.1 开启。
2. **文本仍是默认**：赋值右侧继续是文本；字符串字面量只进入表达式子语言，避免把「a:hello」变成需要引号的通用语言。
3. **布局不被放弃**：新块继续用「关键字:头 + 缩进」，不引入花括号/分号；单行表达式用 [...]，多行逻辑用块。
4. **可静态分析**：每个新特性都要能被 parser/编译器看到，能产生稳定诊断码；不允许只有运行期才知道的隐式行为。
5. **默认安全**：新 IO/网络/进程 API 默认走能力检查；危险能力必须显式声明，不用环境变量当唯一开关。
6. **渐进类型**：类型标注可选，边界检查、内部动态；严格模式再逐步提高。
7. **可运维**：所有长任务、网络、数据库、文件操作都要有超时、取消、配额与结构化错误。
8. **小核心、可组合**：语言只加少量原语（错误、函数值、任务、通道、类型），其余放标准库/扩展，避免关键字膨胀。

---

## 3. 能力缺口矩阵

优先级：P0 = 没有它业务代码会写歪/无法安全上线；P1 = 显著影响可维护性；P2 = 生态与体验。
工作量：S（1-3 人日）、M（1-2 人周）、L（3-6 人周）、XL（>6 人周）。

### 3.1 语言表达力

| 编号 | 缺口 | 现状 | 影响 | 提案 | 优先级 | 工作量 |
| --- | --- | --- | --- | --- | --- | --- |
| L1 | 表达式内无字符串 | 只能靠变量/插值 | 动态键、SQL、路径、消息拼接笨重 | [...] 内支持双引号字符串与转义 | P0 | M |
| L2 | 两套算术语义 | [...] 有优先级；$计算$ 左到右无括号 | 同一表达式两种结果，易错 | $计算$ 改为同一求值器并告警 | P0 | S |
| L3 | 无统一逻辑/比较表达式 | 条件里可比较，赋值里不能 | 复杂条件要拆很多行 | [...] 支持 ==/!=/&/|/!/in/~= | P0 | M |
| L4 | 空值语义混乱 | 空串、Null、未定义混用 | ?: 只在赋值生效，JSON null 不可控 | 增加 空 字面量、??、空值判断 | P1 | M |
| L5 | 数值溢出静默 | i64→f64 或静默不赋值 | 金额/计数错误不报 | 受检算术，溢出可捕获；十进制类型 | P0 | M |
| L6 | 无错误对象/抛出/finally | try 只有报错文本 | 无法区分错误、无法清理资源 | 错误映射、$抛出$、finally | P0 | M |
| L7 | 函数不是一等值 | Value::Func 内部存在但不可取 | 不能回调、策略注入、测试替身 | 引用 名 / 单行匿名函数 | P1 | L |
| L8 | 递归深度硬编码 | 默认 64，可收紧 | 深递归业务会误伤 | 可配置上限 + 结构化错误；尾调用优化（后续） | P1 | S |
| L9 | 模块无别名/命名空间 | 整包引入 | 同名冲突、可读性差 | $引入 ... 为 别名$、别名.函数 | P1 | M |
| L10 | 无类型标注 | 全动态 | 大库重构风险高 | 可选标注 + 边界检查 + 严格模式 | P1 | L |
| L11 | 匹配只有等值 | 值 / 多值 / 空分支 | 解构、范围、守卫要写很多如果 | 模式、守卫、范围、解构 | P2 | L |
| L12 | 类能力弱 | 单继承、成员/方法 | 无接口、静态成员、属性访问器 | 接口、静态、属性、父调用 | P2 | L |
| L13 | 并发原语缺失 | #: 无句柄/取消/通道 | 无法编排、无法优雅退出 | 任务句柄、等待、取消、通道 | P1 | XL |
| L14 | 文本块不可插值 | 多行文本是原样 | 邮件/HTML 模板要手工拼 | 文本块支持 %变量%（可选） | P2 | S |

### 3.2 标准库与生产接入

| 编号 | 缺口 | 现状 | 影响 | 提案 | 优先级 | 工作量 |
| --- | --- | --- | --- | --- | --- | --- |
| S1 | TLS 服务端 | 只有 WS 客户端 TLS | 不能直接对外 HTTPS | $创建TLS服务器$（rustls） | P0 | M |
| S2 | HTTP 客户端安全 | 默认跟随跳转、无证书 pin/代理 | SSRF/中间人风险 | 默认禁跳转、CA/超时/重试/大小上限 | P0 | M |
| S3 | 数据库参数绑定 | 字符串 SQL | 注入风险、类型转换差 | $查询$ 参数数组、命名参数 | P0 | L |
| S4 | 事务/迁移/连接池 | API 级事务/保存点/迁移/SQLite 加固已落地；事务块与池未做 | 业务一致性部分可保证 | 事务块、迁移目录、池 | P1 | L |
| S5 | MySQL TLS | features=minimal 无 TLS | 明文数据库连接 | 启用 TLS、校验证书 | P1 | M |
| S6 | 密码哈希 | PBKDF2 手写参数 | 参数弱、易误用 | Argon2id 默认，参数封装 | P0 | S |
| S7 | 对称加密 | AES-CBC 无 MAC | padding oracle | 只暴露 AEAD（GCM/ChaCha20） | P0 | M |
| S8 | 结构化日志 | 文本日志 | 无法检索/关联 | 级别、字段、trace_id、轮转 | P1 | M |
| S9 | 配置/密钥 | schema、env 覆盖、secret 引用已落地；启动自动校验与热加载未做 | 明文密钥可外置、配置可校验 | 启动校验、热加载白名单 | P1 | M |
| S10 | 正则安全 | regex crate 本身线性 | 但 API 无超时/大小限制 | 统一封装、命名组、替换上限 | P1 | S |
| S11 | JSON Schema | 无 | 外部输入校验靠手写 | 校验/生成/错误路径 | P2 | M |
| S12 | 进程封装 | shell 字符串 | 注入、无法杀进程树 | argv 数组、env、cwd、超时、kill tree | P1 | M |
| S13 | 原子文件/临时目录 | 原子写/受管临时目录/建议锁已落地；追加与配额未做 | 半写文件、竞态基本消除 | 原子写、临时目录、锁 | P1 | S |
| S14 | 国际化/时区 | 时间函数可用 | 多语言/时区业务难 | 语言包、复数、IANA 时区 | P2 | M |
| S15 | 压缩/归档 | ZIP 已有 | 无 ZIP64/流式/限额 | ZIP64、tar.gz、条目数/解压上限 | P2 | M |

### 3.3 Web 与数据面

| 编号 | 缺口 | 现状 | 影响 | 提案 | 优先级 | 工作量 |
| --- | --- | --- | --- | --- | --- | --- |
| W1 | 上下文转义 | HTML 转义不区分属性/URL/JS | XSS | 按上下文自动转义 + 原始 过滤器 | P0 | L |
| W2 | 会话/CSRF | 只有 set_cookie | 登录态与跨站请求伪造 | 签名会话、CSRF token、SameSite | P0 | M |
| W3 | Cookie 安全默认 | HttpOnly 默认 false | XSS 可偷 cookie | HttpOnly/Secure/SameSite 默认 | P0 | S |
| W4 | 路由能力 | 精确/前缀匹配 | 无参数路由、方法、分组 | /user/:id、路由组、405 | P1 | M |
| W5 | 请求体限制/流式 | 上限与 chunked 解码已补；正文仍完整缓冲 | 大文件/流式上传 | 流式 multipart、上传配额 | P1 | L |
| W6 | 响应流式/范围 | ETag/Range/If-Modified-Since/If-Range 已补；仍一次性写 | 大文件/断点续传 | stream、多段 Range | P2 | M |
| W7 | WebSocket 治理 | 子协议/帧上限/背压/关闭码/每 IP 连接上限已补；心跳已有 | 缺压缩扩展 | 子协议、ping/pong、帧上限、每 IP 上限 | P1 | M |
| W8 | 优雅停机 | drain/超时/健康检查/活动 WS 1001 已补 | 无 OS 信号钩子 | drain、超时、健康检查 | P1 | M |
| W9 | HTTP/2 | 无 | 并发/头部压缩 | 先反代，后续 hyper | P2 | XL |
| W10 | 静态资源 | 基础 | 缓存/预压缩/索引弱 | ETag、Cache-Control、预压缩 | P2 | M |

### 3.4 工具链与生态

| 编号 | 缺口 | 现状 | 影响 | 提案 | 优先级 | 工作量 |
| --- | --- | --- | --- | --- | --- | --- |
| T1 | LSP | 无 | 无补全/跳转/重命名 | nebula lsp（stdio） | P0 | L |
| T2 | 格式化 | VS Code 调用外部？ | 风格不统一 | nebula fmt，幂等 | P0 | M |
| T3 | Linter | 首批 8 条规则与 CLI 已落地 | 规则集仍小、启发式有误报 | 规则集 + 解释 + 修复 | P1 | M |
| T4 | 调试器 | 无 | 只能打印 | DAP：断点/单步/变量/调用栈 | P1 | XL |
| T5 | REPL | 无 | 试验成本高 | 多行块、:load、:type | P2 | M |
| T6 | 测试/覆盖率 | `nebula-cli test` 已落地：进程隔离/过滤/超时/重试/行覆盖率/lcov/阈值 | 无分支覆盖与 HTML 报告 | nebula test + 覆盖率 | P1 | L |
| T7 | 包签名/哈希 | 无签名 | 供应链 | Ed25519 签名、可信公钥、lock 签名者已落地；轮换/撤销待补 | P0 | M |
| T8 | 可复现构建 | `np pack` 已落地：排序、固定时间戳、权限规范化、归档/内容哈希 | ZIP64 与跨工具链字节级复现待补 | 固定时间戳/排序/哈希 | P1 | M |
| T9 | 文档生成 | 手写 | 文档漂移 | 从注释/词条生成并测例 | P2 | M |
| T10 | 基准 | 无 | 性能回归不可见 | criterion + 预算 | P2 | M |

### 3.5 运行时与安全治理

| 编号 | 缺口 | 现状 | 影响 | 提案 | 优先级 | 工作量 |
| --- | --- | --- | --- | --- | --- | --- |
| R1 | 指令/内存/时间配额 | 无 | 死循环/大分配拖垮宿主 | fuel + 墙钟 + 输出 + 调用深度 + 单次分配 64MB（累计内存待做） | P0 | L |
| R2 | 取消传播 | 超时只 cancel 标志 | 线程继续跑 | CancellationToken 贯穿 IO/循环/调用；延迟/子进程/文件复制已接入，DB/WS 等待待补 | P0 | L |
| R3 | 能力模型 | 黑名单 + 路径白名单 | 新 API 易漏 | 能力声明 + 默认拒绝 + 策略文件 | P0 | XL |
| R4 | 进程隔离执行器 | 同进程 | 沙箱逃逸即宿主沦陷 | 子进程 + IPC + Job Object/seccomp | P1 | XL |
| R5 | 扩展签名/隔离 | DLL 进程内加载 | 供应链 RCE | 签名 + 允许列表 + 子进程 | P0 | L |
| R6 | 审计日志 | 已补哈希链/轮转/脱敏/CLI 校验最小闭环 | 事后无法追踪 | 结构化审计、不可篡改 | P1 | M |
| R7 | 多租户 | 全局数据目录 | 串租户 | 租户上下文、配额、密钥隔离 | P2 | XL |
| R8 | 热重载 | 有基础 | 无 drain/回滚 | 原子切换、连接 draining | P2 | L |
| R9 | 健康/指标 | 已补最小闭环（/healthz /readyz /metrics） | 无法运维 | /healthz /readyz /metrics | P1 | S |
| R10 | 模糊测试 | 无 | 解析器/模板/zip 边界 | cargo-fuzz 目标 | P1 | M |


---

## 4. 语言层详细设计

### 4.1 表达式内字符串（L1）

**只允许在 [...] 内出现**，赋值右侧仍是文本，避免改变 a:hello 的既有含义。

~~~nebula
姓名:张三
消息:[ "你好，" + %姓名% + "！" ]
路径:[ "../data/" + %文件名% + ".json" ]
SQL:[ "select * from user where name = '" + %姓名% + "'" ]
~~~

- 分隔符：双引号；转义：\" \\ \n \t \r \0；\u{4F60} 可选；不支持单引号，避免与中文标点混淆。
- 字符串内允许 %变量% 插值，先插值后作为字符串值；$...$ 不进入字符串，保持表达式可预测。
- 字面量：真 / 假 / 空 在 [...] 内为布尔与 Null；文本上下文仍保持字符串。
- 不做隐式数字/布尔转换；需要时用 $整数$ / $浮点$ / $文本$ 显式转换。
- 诊断：NEB0033 未闭合字符串、NEB0034 非法转义、NEB0035 字符串内嵌 $ 调用。
- 兼容：未开启「语言版本 2.1」时，[ "x" ] 仍按旧规则解析（方括号内是算术/文本），只在新版本启用字符串语法。

**实现落点**：syntax 的词法层加 String token 只对 [ ... ] 段生效；parser 在 parse_expr 增 Primary::Str；compile 常量池化；template 不参与；文档补「表达式与文本的边界」。

### 4.2 统一表达式求值（L2/L3）

**问题**：$计算 1 + 2 * 3$ 得 9（严格左到右），[1 + 2 * 3] 得 7，两套规则会让作者在错误的地方得到错误结果。

**方案**：新版本中 $计算$ 与 [...] 共用同一求值器；旧行为保留为 $计算旧$，并对 $计算$ 输出一次迁移警告（NEB0036）。

优先级（从低到高）：

1. | （或）
2. & （且）
3. == != > >= < <= in ~= （比较/成员/正则匹配）
4. + - （加、减、文本拼接）
5. * / % （乘、除、取余）
6. ^ （幂，右结合）
7. 一元 ! - 
8. 括号、字面量、变量、函数调用

规则：

- + 对两个数字做加法，任一为文本则拼接；其他类型报「类型不匹配」。
- / 对整数做整除，结果为整数；要小数用 / 于浮点或 $浮点$ 转换；除零报错，不返回 0/NaN。
- 比较对不同类型先报错，不做隐式转换；== 对 Null 只等于 Null。
- in 用于列表/映射/文本包含；~= 右侧是正则文本。
- 不支持位运算符号（& | ^ 已被逻辑/幂占用），位运算用 $位与$ 等函数，避免歧义。
- 括号可任意嵌套；编译器对常量表达式做折叠，但溢出按 4.4 处理。

**诊断**：NEB0036 旧 $计算$ 语义、NEB0041 类型不匹配、NEB0042 除零常量、NEB0043 未知运算符。

### 4.3 空值与可选链（L4）

- 新增字面量 空，表示 Null；文本「空」仍是两个字，不冲突。
- [...] 内支持 ??（空值合并）与 ?:（三元）：[ %用户.昵称% ?? "匿名" ]、[ %年龄% >= 18 ?: "成年" : "未成年" ]。
- 可选访问：%用户?.昵称%，对映射、列表（数字下标）、类与 JSON 对象生效，缺失返回 空；普通文本 / 数字上使用也返回 空，不报错。
- $是空$ 对 Null 为真；$是空文本$ 对 "" 与 Null 为真；JSON null 解析为 Null 而不是文本 "null"。
- 赋值右侧的空值：a: 仍表示空文本（兼容）；要存 Null 用 a:[空] 或 JSON null。
- 诊断：NEB0044 可选链用于非映射、NEB0045 ?? 两侧类型不可能为空（提示）。**暂缓**：模板渲染没有诊断通道，运行时返回 Null；NEB0045 需要静态类型推断。
- **已落地（2026-10-28）**：crates/nebula/src/count.rs 增加 Cv::Null 与 Tok::{NullLit,Question,Colon,Coalesce}，[...] 支持 空、??、?: cond ?: a : b；crates/nebula/src/util.rs 的 any_to_string 把 Null 转为空串；crates/nebula/src/template.rs 的 optional_path_value 支持 ?.（含 `自己`，类私有成员沿用可见性检查），json_path_value 对 JSON null 保留 Null；crates/nebula/src/builtins/flow.rs 新增 $是空$ 与 $是空文本$（旧 $判断空值$ 保留）。赋值 a:[空]（含 `[ 空 ]`）在 crates/nebula/src/interp.rs 的方括号求值前特判为 Value::Null；函数实参保留 Null 不再转空串；Null 参与算术报错。测试：crates/nebula/tests/null_semantics.rs 5 个集成用例 + count 单测 1 个（含算术与 `12:30` 误判回归），oo_class 覆盖可选链私有可见性；全量 89 suites / 687 passed。

### 4.4 数值语义（L5）

**目标**：金额、计数、ID 不静默出错。

- 整数仍是 i64；变量算术（`+:`、`-:`、`*:`、`/:`）走 checked_add/sub/mul/div，溢出抛「算术溢出」错误（NEB0037），可被 try 捕获。
- 除零抛「除零」错误；取余同。
- **已落地（2026-10-28）**：crates/nebula/src/interp.rs 的 num_add/sub/mul/div 改为 `Result<Option<Value>, String>`，解释器与编译快路径都经 `fail_arith` 走 `handle_func_error`；tests/numeric_limits.rs 覆盖 try 捕获、非 try 终止、乘溢出、除零、正常大数、字符串拼接。**暂缓**：十进制类型、`$整数$` 等显式转换、NaN/Inf 的 JSON 序列化报错。
- 浮点是 f64，遵循 IEEE，但 NaN/Inf 在 JSON 序列化时报错而不是写 null。
- 新增十进制类型：字面量 12.34d，或 $十进制 "12.34"$；内部 i128 存最小单位 + scale，支持加减乘与指定精度除法；用于金额。
- 显式转换：$整数$、$浮点$、$十进制$、$文本$；转换失败抛错，不返回 0。
- BigInt：编译器对超出 i64 的整数字面量可保留 BigInt 常量；运行期算术一旦溢出按错误处理，不自动升 BigInt（避免性能与语义分叉）。后续如需大整数，用 $大整数$ 库。
- 诊断：NEB0046 常量溢出、NEB0047 十进制精度丢失、NEB0048 NaN 进入 JSON。

**兼容**：旧词库若依赖溢出升 f64，会在新版本报错；迁移工具把可疑的 +/* 标注出来，或提供 //@数值 兼容 开关。

### 4.5 错误模型（L6）

**目标**：能区分错误、带上下文、能清理资源。

~~~nebula
try 结果:
  支付:[ $支付.创建订单 %订单% $ ]
否则 错误:
  日志:[ "下单失败：" + %错误.信息% ]
  如果: %错误.类型% == "网络"
    重试:1
  否则:
    $抛出 "业务" "下单失败" %
finally:
  $关闭 %连接%$
~~~

- try 变量: 仍是块；新增 否则 变量:（可选，捕获错误对象）与 finally:（无论成功/失败/返回都执行）。
- 错误对象字段：类型（文本）、信息（文本）、位置（文件:行）、详情（映射，可为空）、原因（错误或空）。
- $抛出 类型 信息$ 抛出错误；$抛出 %错误%$ 重抛；未捕获错误沿调用栈向上，最终由宿主记录并返回失败。
- 内置错误类型：语法、类型、算术、网络、文件、数据库、权限、超时、取消、断言、业务。
- finally 内不要 return/break 改变外层结果；若 finally 自身抛错，覆盖原错误并附 原因。
- $错误链$ 返回从外到内的列表；日志默认打印链而不是只打印最外层。
- 诊断：NEB0038 finally 内非法跳出、NEB0039 否则 变量未使用（NEB0037 已用于 L5 算术溢出）。

**实现状态（2026-10-28）**：L6 已完整落地——`try 变量:` 捕获 `Value::Error`；错误对象字段 `类型/信息/位置/详情/原因` 可用模板点号读取（`%错.详情.键%`、`%错.原因.信息%`）；`$抛出 类型 信息 [详情]$`（详情为紧凑 JSON 对象）、`$抛出 %错误%$` 原样重抛（保留位置、详情、原因链）、`$错误链 %错误%$` 输出「外层 <- 原因」文本；`finally:` 在成功、报错、`>终止` 时都执行，自身报错覆盖原错误并把原错误挂到 `原因`；`finally` 内 `>终止`/`>返回`/`break` 覆盖原有控制流；孤立的 `finally:` 给出 NEB0038 诊断。VM 现在始终记录当前行号，函数体使用词条的绝对 `line_nums`，函数内错误位置不再是 0。测试见 crates/nebula/tests/error_object.rs（7 个用例）与 crates/nebula/tests/error_finally.rs（8 个用例）。暂缓：`否则 变量:` 分支、内置错误类型自动归类（未指定类型时统一为「运行时」）、NEB0039、`$错误链$` 返回列表（当前为文本链）。

**实现落点**：value 增 Error 变体（或映射约定 + 内部标记）；interp 的 try 帧记录错误对象；vm 的异常表扩展 finally 范围；runner 顶层统一格式化；sdk/HTTP 错误响应不泄露内部路径（可配置）。

### 4.6 函数值与闭包（L7）

- 取函数值：引用 函数名 或 &函数名；得到可传递的值，类型显示为 函数。
- 调用函数值：[ %回调%(%参数%) ]；参数数量在运行期检查，静态可查时编译期报错。
- 单行匿名函数：[ 函数(甲, 乙): 甲 + 乙 ]；多行匿名函数用 函数: 块，首行缩进正文，return 用 返回。
- 闭包捕获：默认按值快照捕获（捕获时 deep_copy），避免循环变量串值；需要共享用 引用 捕获 或 类 成员。
- 函数值可存入列表/映射、作为参数、作为返回值；JSON 序列化函数值报错。
- 递归深度：默认 64，可用 `settings.rs` 的 `MAX_CALL_DEPTH` 或宿主 `Quota::with_max_depth` 调整（8..4096）；执行器 `设置调用深度` 只能收紧。超过抛结构化错误 `NEB0055`（类型 `递归`，含上限/当前层级），可被 try 捕获；不再直接栈溢出。默认不提高到 128/256，因为宿主线程栈有限，实测会栈溢出 abort。尾调用优化作为后续优化，不改变语义。
- 诊断：NEB0049 函数值参数数量不符、NEB0050 捕获可变变量提示。

**实现状态（2026-10-28）**：已落地最小闭环——`$引用 函数名$` 从当前词库函数索引取 `[函数]` / `[公开函数]`，生成 `Value::Func`；`$%变量% 参数...$` 调用时按原 `param_rule` 绑定命名参数与默认值，可把函数值作为实参传递（`$应用 %回调%$`）。测试见 crates/nebula/tests/function_values.rs（7 个用例，含函数值直接/间接递归的深度防护），文档见 docs/0-词库语法/03-变量.md 与 05-函数与类.md；函数值递归与普通函数共享可配置上限（默认 64），超限返回「函数调用层级超过上限」而不撞穿宿主栈。暂缓：`&函数名` 语法、匿名函数、闭包捕获、函数值写入列表/映射与 JSON 序列化诊断、NEB0049/50。

**L8 实现状态（2026-10-28）**：新增 `quota::DEFAULT_MAX_CALL_DEPTH=64`、`MIN_MAX_CALL_DEPTH=8`、`MAX_CONFIGURED_CALL_DEPTH=4096`、`Quota::max_depth`/`with_max_depth`（0 表示不限制，其余 clamp 8..=4096）、`settings.rs` 的 `MAX_CALL_DEPTH`（0/非法回退 64）、线程局部 `enter_depth_limit`（只能收紧）。`interp::enter_call_depth` 返回结构化错误：类型 `递归`、文本「函数调用层级超过上限 N（可能存在无限递归）」、`详情.诊断码=NEB0055`/`上限`/`当前`，可被 `try` 捕获；普通函数、函数值、类方法共享计数，异步 `#:`（spawn 前快照上限后从 0 起算）与执行器继承同一上限。执行器新增 `设置调用深度`（8..4096，只能收紧）；`设置沙箱 false` 不再关闭函数级沙箱。测试：crates/nebula/tests/call_depth.rs 4 个集成用例（默认 64、宿主收紧到 16、结构化错误可捕获、执行器 8/4096 只能收紧），quota 单测 2 个。默认仍为 64：实测 96/128/256 在测试线程直接 `STATUS_STACK_OVERFLOW (0xc00000fd)`，提高需同时加大宿主线程栈（暂缓）。

**兼容**：现有 [f] 调用语法不变；引用 是新增关键字，若已有同名变量/函数，用 &名 消歧。

### 4.7 模块别名与导出（L9）

~~~nebula
$引入 张三/支付 为 支付$
$引入 李四/日志 为 日志$

支付:创建订单 %订单%
日志:信息 "下单"
~~~

- 为 别名 只影响本词库；未写 为 时保持旧的扁平合并行为。
- 别名后的成员：函数、类、变量、常量；别名.函数 调用不经过全局函数表，避免同名冲突。
- 冲突：两个别名同名、别名与本地函数同名 → NEB0039；本地优先并警告，或直接报错（建议报错）。
- 循环引入：编译期检测并报「循环引入」，不进入无限递归；运行期重复引入返回同一模块实例。
- $导出 名 为 别名$ 可选：控制库对外暴露的名字；未导出成员默认私有（与现有 私有 规则一致）。
- 版本约束：$引入 作者/库 >=1.2 <2.0$，由 lock 文件解析；不满足报错并列出可用版本。

**实现状态（2026-10-28）**：已落地最小闭环——`$引入 作者/库 为 别名$` 在头部把库装进一个实例变量，`$别名.函数 参数...$` 通过现有类方法分派调用；未写 `为` 时保持旧的扁平合并。别名不能与已引入类/模块重名、不能重复、不能含空白或 `$ % : / \ . [ ] { } " '`，目录库不支持别名，违者报 `NEB0039`（crates/nebula/src/diagnostic.rs）。测试见 crates/nebula/tests/import_alias.rs（4 个用例：成员调用、参数传递、非法别名、重复别名），文档见 docs/6-词库开发/04-库（引入使用）.md。暂缓：`别名:函数` 直接调用语法、类/变量/常量成员导出、`$导出`、版本约束、别名与本地函数同名检测——当前只暴露函数方法，模块变量仍需裸名访问。

### 4.8 渐进类型（L10）

**目标**：大库可维护，但不强迫小脚本写类型。

~~~nebula
类型 用户 = {
  名: 文本,
  年龄: 整数,
  邮箱: 文本?,
  标签: [文本]
}

[函数]创建用户(名: 文本, 年龄: 整数) -> 用户:
  $返回 { "名": %名%, "年龄": %年龄%, "邮箱": 空, "标签": [] }$
~~~

- 基础类型：文本、整数、浮点、十进制、布尔、字节、列表、映射、时间、空、任意；列表元素 [文本]，映射 {文本: 整数}。
- 可选：文本? 等价于 文本 | 空；联合用 |。
- 结构类型：类型 名 = {字段: 类型}；类可标注 实现 接口。
- 位置：参数、返回值（->）、let 变量（let 名:类型 = 值）、类成员、函数值类型。
- 检查：函数边界与 let 赋值做运行期检查（失败抛「类型」错误）；开启 严格模式 后编译期检查可推导的部分；不做泛型，避免复杂度。
- 与 JSON 互操作：$解析JSON$ 可带类型参数做校验；失败返回错误路径（字段/下标）。
- 诊断：NEB0051 类型不匹配、NEB0052 未知类型、NEB0053 缺少字段、NEB0054 多余字段（严格模式）。

**实现状态（2026-10-28）**：已落地最小闭环——命名参数可写 `名称: 类型`（如 `[函数]加(甲:整数, 乙:整数=10)`），覆盖基础类型、`[T]`、`{K:V}`、结构 `{字段:T}`、`T?`、`A|B` 与英文别名；crates/nebula/src/types.rs 负责解析、运行期 `check_value` 与嵌套路径错误，crates/nebula/src/builtins/types.rs 提供 `$类型检查$` / `$类型断言$`。普通函数、类构造、类方法、函数值调用都在调用边界检查；失败抛 `kind=类型` 的结构化错误，可由 `try` 捕获。未知类型在 `check_dic` 阶段报 `NEB0052`。测试见 crates/nebula/tests/types.rs（7 个用例），文档见 docs/0-词库语法/05-函数与类.md 的「参数类型标注」与 docs/1-内置函数/27-类型检查.md。暂缓：`->` 返回类型（与传出变量语法冲突）、`类型 名 = {...}` 声明、`let 名:类型`、类成员类型、严格模式、NEB0053/54 的实际触发（结构当前不拒绝多余字段）、内置函数实参与文本的严格区分。

### 4.9 模式匹配（L11，P2）

在现有 匹配: 的等值分支上扩展：

~~~nebula
匹配: %响应%
  如果: { "状态": 200, "数据": %数据% }
    $返回 %数据%$
  如果: { "状态": 404 }
    $返回 空$
  如果: [%首%, ..%其余%]
    $返回 %首%$
  否则:
    $抛出 "业务" "未知响应"$
~~~

- 对象模式按字段子集匹配；列表模式支持 ..剩余；~ 范围（1~9）；~= 正则；且 守卫 表达式。
- 匹配按书写顺序，重复/不可达分支报 NEB0040；不要求穷尽，但 否则 建议必写。
- 绑定变量作用域仅分支内；不与外层同名变量混淆（可用 作为 重命名）。

### 4.10 类与接口（L12，P2）

- 接口：接口 名: 方法签名（无实现）；类 实现 接口 时编译期检查方法齐全。
- 静态成员：静态 名: 值 / 静态 函数:；通过 类.名 访问，不经过实例。
- 属性：属性 名: 读/写 块；外部 对象.名 触发 getter/setter，内部用 字段 访问，避免递归。
- 父调用：父.方法(...) 显式调用父类实现；构造顺序：父字段 → 父构造 → 子字段 → 子构造。
- 私有：私有 成员/方法 仅在类内可见；反射/JSON 序列化默认跳过私有；诊断 NEB0055 外部访问私有。

### 4.11 任务、取消与通道（L13）

**现状**：#: 是 fire-and-forget；超时只置取消标志，线程继续跑。

~~~nebula
任务:[ #: $同步订单 %订单%$ ]
...
$等待 %任务% 超时 5000$
如果: $任务状态 %任务%$ == "失败"
  $日志.错误 "同步失败：" + $任务错误 %任务%$
~~~

- #: 返回任务句柄；任务状态：运行/成功/失败/取消；$等待$ 支持超时，超时抛「超时」错误但不杀线程（协作取消）。
- $取消 %任务%$ 置取消标记；循环、$延迟$、HTTP、DB、文件读写定期检查；阻塞系统调用用带超时的 API。
- 结构化并发：并发: 块 内启动的任务在块结束时自动等待；任一失败按策略取消其余（快速失败/全部收集）。
- 线程池：默认 min(8, CPU)，队列上限可配；#: 不再每语句起 OS 线程；提交被拒绝时抛「并发上限」。
- 通道：$通道 创建 容量$、$通道.发送$、$通道.接收 超时$、$通道.关闭$、$通道.选择$；关闭后发送报错，接收排空后返回 空。
- 并发遍历：遍历 并发 列表 为 项: ...，结果按输入顺序返回；并发度可配。
- 取消清理：已注册的 finally/清理栈按 LIFO 执行；取消不是「立即杀死」，给清理留时间预算。

### 4.12 文本块插值（L14，P2）

- """ 多行文本 默认原样；新增 """! ... """ 或 //@插值 开启 %变量% 插值，避免破坏现有模板。
- ''' 永远原样（raw），用于代码/正则/SQL 模板。
- 插值只做文本替换，不执行 $...$；需要调用先赋值到变量。
- 缩进：文本块按首行缩进做 dedent；行尾统一 \n；可在开头写 \ 转义首行换行（可选）。


---

## 5. 标准库补全

### 5.1 TLS 服务端与证书（S1）

现状：只有 WS 客户端 TLS；HTTP 服务端是明文 HTTP/1.1，生产部署必须外挂 Nginx/Caddy。

新增内置/类：

~~~nebula
服务器:[ $创建TLS服务器 0.0.0.0:8443$ ]
证书:服务器.加载证书 "cert.pem" "key.pem"
服务器.设置协议 "TLS1.2" "TLS1.3"
服务器.设置客户端证书 "ca.pem" 必需
服务器.路由 "/" 处理函数
服务器.启动
~~~

- 基于 rustls；默认最低 TLS 1.2，禁用已知弱套件；支持 ALPN（h2 可选）。
- 默认监听 127.0.0.1，对外必须显式写 0.0.0.0；证书/私钥文件权限检查（非 0600 警告）。
- 证书热加载：文件变更后原子切换，失败保留旧证书并记录错误。
- 双向 TLS：客户端证书校验 + CN/SAN 白名单；失败返回 403 并审计。
- SNI：多证书按域名选择；未知域名用默认证书或直接拒绝（可配）。
- 诊断/错误：证书过期、链不完整、私钥不匹配、端口占用，错误信息不包含私钥内容。

**实现状态（2026-10-28）**：已落地最小闭环：`$创建TLS服务器$` 创建基于 rustls 0.23 的 HTTP/1.1 服务端；`加载证书` 支持 PEM 证书链与 PKCS#8/PKCS#1/SEC1 私钥并校验证书与私钥匹配；`设置协议` 支持 TLS1.2/TLS1.3 且禁止反转；`设置客户端证书` 支持关闭/可选/必需三种双向 TLS 模式。证书加载失败保留旧配置，新连接使用新配置；Unix 下私钥权限过宽会警告。TLS 分支复用明文服务器的路由、网页词库、静态文件回退、请求体上限与连接数上限。代码在 crates/nebula/src/tls.rs、crates/nebula/src/httpd.rs、crates/nebula/src/builtins/server.rs，测试见 crates/nebula/tests/tls_server.rs（2 个集成用例），文档见 docs/1-内置函数/09-网络操作.md。暂缓：SNI 多证书、客户端证书 CN/SAN 白名单、证书文件监视式自动热加载、证书到期主动审计、ALPN h2、WebSocket over TLS（当前返回 501）；设计示例中的 `服务器.路由` 实际以现有 `$tls.注册路由 ...$` 提供。

### 5.2 HTTP 客户端安全默认（S2）

- 默认校验证书与主机名；禁止 https→http 降级；默认不跟随跳转（需要时 `启用跳转` 显式允许）。
- 每跳都做 SSRF 检查（不仅是首个 URL）；解析后的 IP 与连接目标必须一致，防 DNS rebinding。
- 超时：连接 5s、读 15s、总 30s；响应体默认上限 10MB，流式 API 例外；重定向上限 5。
- 代理：显式配置，默认不走环境代理；代理认证不写日志。
- 错误分类：DNS/连接/TLS/超时/HTTP 状态/响应过大，均可被 try 捕获。
- 提供 $访问$ 的旧行为兼容开关，但新项目默认安全。

**实现状态（2026-10-28）**：已落地默认不跟随 3xx、请求对象 `启用跳转` 后手动逐跳重发（最多 5 跳）、每跳重新做沙箱网络校验、拒绝 https→http 降级、非流式响应 10MB 上限、连接 5s / 读 15s / 总 30s 超时、DNS/连接/TLS/超时/网络错误分类，以及旧行为兼容开关 `settings.rs` 的 `HTTP_FOLLOW_REDIRECTS=true`（沙箱启用时无效）。代码在 crates/nebula/src/builtins/net.rs（build_agent_with、resolve_redirect、redirect_allowed、read_limited、execute_request），测试见同文件 tests 模块 3 个单测与 crates/nebula/tests/http_client.rs 2 个集成用例，文档见 docs/1-内置函数/09-网络操作.md。暂缓：DNS rebinding 的解析 IP 钉扎（当前仍由 ureq 解析并连接）、显式代理配置、HTTP 状态码作为结构化错误字段、流式响应累计上限。

### 5.3 数据库（S3/S4/S5）

**参数绑定**（S3）：

~~~nebula
连接:[ $打开数据库 "sqlite" "app.db"$ ]
用户:[ $查询 %连接% "select * from user where id = ?" [%id%] $ ]
$执行 %连接% "insert into log(kind, msg) values(?, ?)" ["login", %消息%] $
~~~

- 占位符：? 位置参数、:name 命名参数；只允许值绑定，不允许把表名/列名当参数（需白名单标识符）。
- 结果：列表 of 映射；类型映射明确（INTEGER→整数、REAL→浮点、TEXT→文本、BLOB→字节、NULL→空）。
- 错误：唯一约束/外键/超时/连接断开有稳定错误类型；SQL 文本不直接拼进错误消息（避免泄露）。

**事务/迁移/池**（S4）：

~~~nebula
事务: %连接%
  $执行 %连接% "update account set balance = balance - ? where id = ?" [%金额%, %甲%] $
  $执行 %连接% "update account set balance = balance + ? where id = ?" [%金额%, %乙%] $
提交:
  $日志.信息 "转账成功"$
回滚 错误:
  $日志.错误 "转账失败：" + %错误.信息%$
~~~

- 事务块自动 begin/commit/rollback；嵌套事务用 savepoint；隔离级别可配。
- 迁移：migrations/0001_init.sql 按版本号执行，记录 schema_migrations；失败停止并可回滚（DDL 支持因数据库而异）。
- 连接池：最大连接、空闲超时、获取超时、健康检查；池耗尽抛「连接池耗尽」而不是无限等待。
- SQLite：默认 WAL、busy_timeout、外键开启；写事务串行化；备份 API。
- MySQL：启用 TLS（S5），默认 verify-full；禁止 ssl-mode=disabled 除非显式开发开关。

**实现状态（2026-10-28）**：S5 已落地。`$创建mysql <账号> <密码> <地址> [TLS模式] [根证书路径]$` 默认 verify-full（强制 TLS、校验证书链与主机名），可选 `verify-ca`（跳过主机名匹配）与 `disabled`（必须同时设置 `settings.rs` 的 `MYSQL_ALLOW_PLAINTEXT=true`，否则在连接前报错）；根证书支持 PEM/DER，路径受沙箱 PATH_FUNCS 校验；地址支持 `host:port`、`[IPv6]:port` 与裸 IPv6，端口默认 3306。依赖使用 mysql 的 `native-tls` feature（Windows schannel / Linux OpenSSL），原因是 `rustls-tls` 需要的 rustls-pemfile 不在当前离线依赖缓存中。测试见 crates/nebula/src/builtins/db.rs 的 mysql_tls_tests（4 个）与 crates/nebula/tests/mysql_tls.rs（3 个），文档见 docs/1-内置函数/18-MySQL.md。暂缓：连接池、事务块（S4 已落地 API 级事务/迁移/SQLite 加固），以及 MySQL 连接/读写的显式超时配置。

**S4 实现状态（2026-10-28）**：已落地 API 级最小闭环。新增 `$开始事务 <连接>$`、`$提交事务 <连接>$`、`$回滚事务 <连接>$`、`$事务状态 <连接>$`，SQLite 用 `Connection::is_autocommit()` 判断状态，MySQL 在连接状态中记录 `in_tx`；新增 `$保存点 <连接> <名>$`、`$回滚保存点$`、`$释放保存点$`，保存点名限制为 ASCII 字母/数字/下划线且最长 64 字节。新增 `$迁移 <连接> <目录>$`：按文件名排序执行 `.sql`，`_nebula_migrations(version, applied_at, checksum)` 记录 SHA-256，重复执行校验后跳过，同一版本内容变化报错；每个文件单独事务，失败回滚并停止；单文件上限 1 MiB、最多 1000 个；目录与文件路径受沙箱校验；当前仅 SQLite。SQLite 连接默认 `journal_mode=WAL`、`synchronous=NORMAL`、`foreign_keys=ON`，保留 `busy_timeout=5000`。测试见 `crates/nebula/tests/db_transaction.rs`（9 个用例），文档见 `docs/1-内置函数/28-数据库查询.md`。暂缓：连接池、`事务:` 块语法与自动提交/回滚、隔离级别、在线备份 API、MySQL 迁移。

**S3 实现状态（2026-10-28）**：已落地最小闭环——新增 `$打开数据库 <类型> <路径> [失败默认值]$`（当前 sqlite）与统一的 `$查询 %连接% <sql> [参数...]$` / `$执行 %连接% <sql> [参数...]$`；支持 `?` 位置参数、`:name` 命名参数（引擎改写为位置占位符）、单个列表/映射/紧凑 JSON 数组/对象四类参数；结果行是「列名→值」映射，SQLite INTEGER/REAL/TEXT/BLOB/NULL 映射为整数/浮点/文本/字节/空，MySQL 数字/字符串/二进制按列类型映射为整数/浮点/文本/字节；查询上限 10000 行；错误类型默认 `数据库`，并按错误文本细分为 `唯一约束`/`外键约束`/`超时`/`连接断开`，消息不拼接完整 SQL；`$打开数据库` 的路径已加入沙箱 PATH_FUNCS，`:内存:` 不按文件路径检查。测试见 crates/nebula/tests/db_query.rs（7 个用例），文档见 docs/1-内置函数/28-数据库查询.md。事务/保存点/迁移/SQLite 加固已由 S4 落地；暂缓：连接池、事务块语法、动态标识符白名单、MySQL 统一入口的自动选库。

### 5.4 密码学与密钥（S6/S7）

- 密码哈希：$密码哈希$ 默认 Argon2id（m=64MB, t=3, p=1），输出 PHC 字符串；$密码校验$ 只接受 PHC 或明确标记的旧格式，参数低于下限直接拒绝。
- 对称加密：只暴露 AEAD：AES-256-GCM / ChaCha20-Poly1305；nonce 随机 96-bit，禁止复用；API 不接受用户自带 nonce（高级 API 除外并注释风险）。
- 非对称：Ed25519 签名/验签；X25519 交换；RSA 仅保留验签兼容，解密不暴露 padding 错误细节。
- 随机：$随机字节$ 用 OS CSPRNG；$随机整数$ 无模偏；禁止 Math.random 式 API。
- 密钥管理：密钥文件默认 0600；日志/错误/序列化自动脱敏（键名含 password/token/secret/key 的值替换为 ***）。
- 迁移：旧 AES-CBC 数据提供一次性迁移函数，解密后立即用 AEAD 重加密。

**实现状态（2026-10-28）**：S6 已落地最小闭环——`$密码哈希 <密码>` 默认 Argon2id（m=64 MiB、t=3、p=1，16 字节随机盐，输出 PHC）；`$密码哈希 <密码> pbkdf2` 与 `$密码哈希 <密码> <迭代次数>` 保留旧 PBKDF2-SHA256；`$密码校验` 自动识别 PHC 与旧四段格式，对 Argon2id 参数做下限（m=19 MiB、t=2）与上限（m=256 MiB、t=10、p=8）校验，空/弱哈希直接拒绝。测试见 crates/nebula/tests/auth.rs（7 个用例，含弱参数拒绝），文档见 docs/1-内置函数/15-编码与加密.md。暂缓：密钥/日志自动脱敏、AEAD 迁移函数、旧 PBKDF2 哈希的自动重哈希。

S7 已落地最小闭环（2026-10-28）：新增 `$ChaCha20_Poly1305加密` / `$ChaCha20_Poly1305解密`，密钥固定 32 字节，12 字节随机 nonce 前置，输出十六进制，解密失败统一提示；新增 `$随机字节 [长度]`（OS CSPRNG，返回 `[]byte`，1~1048576 字节）与 `$随机整数 最小 最大`（CSPRNG 闭区间，无模偏）；AES-CBC 解密改为严格逐字节校验 PKCS#7，填充错误统一报错。测试见 crates/nebula/tests/crypto_builtins.rs 与 crypto.rs 单元测试，文档见 docs/1-内置函数/15-编码与加密.md。暂缓：旧 CBC 数据的一次性 AEAD 迁移函数、密钥文件 0600、日志/错误自动脱敏、RSA 解密错误细节收敛。

### 5.5 日志、指标与配置（S8/S9）

- 结构化日志：级别（trace/debug/info/warn/error）、时间、消息、字段映射、trace_id/span_id；输出 JSON Lines 或文本；文件轮转按大小/日期，保留个数可配。
- 请求日志：方法、路径（去掉 query 敏感值）、状态、耗时、字节数、客户端 IP（可信代理链才取 X-Forwarded-For）。
- 指标：计数器/仪表/直方图；内置 HTTP 请求数、延迟、错误、连接数、任务队列、DB 池；暴露 /metrics（默认仅本机）。
- 配置：业务配置继续用 config.yaml；进程级开关集中在 crates/nebula/src/settings.rs（每个常量一行注释），启动时 schema 校验；secret 只从文件读，不写入日志；配置热加载仅白名单字段。

**S8 实现状态（2026-10-28）**：结构化日志已落地于 crates/nebula/src/logger.rs（进程级单例，OnceLock+Mutex）。级别 trace/debug/info/warn/error/off，`$设置日志级别$` 接受中英文别名并返回旧级别；格式 text 与 json（JSON Lines，字段 ts/level/msg/target/trace_id/span/span_id/fields/truncated）；warn/error 写 stderr，其余写 stdout；消息超过 64 KiB 按字符边界截断并标 truncated。文件输出按大小轮转：`$设置日志文件 <路径> [上限字节] [保留个数]$` 默认 10 MiB × 5 个（上限 1 GiB × 100 个），轮转为 base.log → base.log.1 → …，每行 write_all+flush。追踪上下文用 thread_local：`$开始追踪 <名>$` 返回 32 位 trace_id，`$开始Span <名>$` 返回 16 位 span_id，未开始追踪时自动创建「自动追踪」。启动默认值来自 settings.rs 的 LOG_LEVEL / LOG_FORMAT / LOG_STDOUT / LOG_FILE / LOG_MAX_BYTES / LOG_MAX_FILES。内置函数新增 `$写日志 <级别> <消息> [字段映射]$`（字段必须是映射）、`$日志级别$`、`$设置日志级别$`、`$设置日志格式$`、`$设置日志文件$`、`$关闭日志文件$`、`$开始追踪$`、`$结束追踪$`、`$追踪编号$`、`$开始Span$`、`$结束Span$`。测试见 logger.rs 的 7 个单元测试与 crates/nebula/tests/logging.rs 的 5 个集成用例，文档见 docs/1-内置函数/13-日志捕获.md。暂缓：请求日志、指标（计数器/直方图/`/metrics`）、按日期轮转、跨进程聚合、异步写入与背压、与 S9 配置热加载打通。

**S9 实现状态（2026-10-28）**：新增 crates/nebula/src/config.rs（零新增依赖），提供 YAML/INI 统一配置层。`Node` 支持 Null/Str/Bool/Int/Float/Map/Seq，YAML 子集支持嵌套映射、块序列（含 `- name: a` 形式的映射项）、flow 序列/映射、引号与注释；`ConfigDoc::load` 在读取前后都检查 4 MiB 上限，`get_node` 按 YAML 点分路径或 INI `section.key` 取值，`effective_text`/`effective_value` 只按「文件 → 默认值」合并，不再读取环境变量覆盖。新增 `validate` schema 校验：规则对象支持类型（字符串/整数/浮点/布尔/列表/映射/任意）、必填、非空、最小/最大、最小长度/最大长度、枚举，中英文别名均可；敏感路径的 `实际` 值脱敏为 `***`。密钥只支持 `secret://file/<相对路径>` 引用，文件路径相对配置文件目录、拒绝 `..` 逃逸并走 `guard_path_arg`，secret 上限 1 MiB，错误信息不回显密钥。`write_setting` 改走 `atomic_fs::write_atomic`。内置函数新增 `$配置值 文件 节点 [默认值]$`（类型化返回）、`$校验配置 文件 规则$`（返回 `有效`/`错误` 列表）、`$配置密钥 文件 节点$`（只解析 secret 引用）；`$读配置`/`$写配置`/`$配置节` 改接新配置层并保留原名与简写路径规则。`sandbox::PATH_FUNCS` 增加 `配置值`/`配置节`/`校验配置`/`配置密钥` 的路径参数。测试见 config.rs 6 个单元测试与 crates/nebula/tests/config_security.rs 6 个集成用例（类型、schema 与脱敏、secret file/越界、原子写回读、INI 兼容、沙箱拦截）。文档见 docs/1-内置函数/16-其他工具.md 的「配置读写」。cargo test -p nebula --offline -- --test-threads=1 为 87 suites / 671 passed / 0 failed，nebula-pkg 19 个与 nebula-launcher 3+1 个测试通过。启动校验已补：`config::validate_startup_with(dir,schema,strict)` 在 `startup::run_start` 加载词库后执行，schema 路径来自 `settings::CONFIG_SCHEMA` 或数据目录默认 `config.schema.json`，缺失时跳过；`settings::CONFIG_STRICT` 为真时报「启动配置校验失败：…」，否则记录前 5 条告警。测试见 crates/nebula/tests/config_startup.rs。

配置热加载决策（2026-10-29）：设置文件是编译期常量，引擎级参数不做运行期热更新，修改后需重新构建/部署；`config.yaml` 每次 `$读配置$`/`$配置值$` 都重新读取，文件内容即时生效，`secret://file/` 同样每次读取。因此不再实现热加载白名单。暂缓：YAML 注释/格式保留、多行标量与锚点/别名、类型化 `$写配置`、secret 文件权限检查与轮换。

**设置模型迁移（2026-10-29）**：用户要求不再用环境变量做配置，改为单独的 Rust 文件并给每个配置一行注释。新增 `crates/nebula/src/settings.rs`（配额、内存/HTTP/WS 上限、日志、审计、会话、扩展与沙箱开关，共 36 个常量，每个常量上方一行 `///`）、`crates/nebula-launcher/src/settings.rs`（`PANEL_PASSWORD`）与 `crates/nebula-pkg/src/settings.rs`（`PKG_ROOT`/`PROGRAM_DIR`）。删除全部 `NEBULA_*` 配置读取、配置文件的 `NEBULA__` 环境变量覆盖和 `secret://env`，密钥只支持 `secret://file`；`$环境变量$`、`PATH`、`SystemRoot` 等运行时环境仍可用。测试改用 `limits::with_max_allocation_bytes` 等显式 API，不再 `set_var`。文档见 docs/9-配置/01-设置文件.md。

### 5.6 文件、进程与系统（S12/S13）

- 原子写：写临时文件 → fsync → rename；跨盘回退并警告；保留原文件权限。
- 临时目录：每任务独立 temp dir，退出清理；可配置保留时间；文件名用 CSPRNG。
- 文件锁：共享/独占锁，带超时；锁文件含 pid/host，崩溃后可诊断。
- 进程：$启动进程 程序 [参数...] 选项$，不经过 shell；env 白名单、cwd、超时、stdout/stderr 上限、退出码、kill 进程树（Windows Job Object / Unix process group）。
- 禁止把用户输入拼进 shell；确需 shell 用 $启动Shell$ 并显式标注危险能力。

**S13 实现状态（2026-10-28）**：原子写、受管临时目录与文件锁三块已落地。原子写在 crates/nebula/src/atomic_fs.rs：同目录临时文件（`.文件名.nebula-tmp-<pid>-<16 hex>`，Unix 0600）→ 写入 → 保留原权限位 → `fsync` → `rename` 覆盖，Unix 下再对父目录 `fsync`，失败路径删除临时文件；临时文件始终与目标同目录，因此不存在跨盘 rename 的回退问题。`$写文件$`（文本/字节两种）与键值写 `$写$`（txt 与 json 两条路径）全部改走原子写，并把原来被 `let _` 吞掉的写失败改成返回「写文件失败：<原因>」。临时目录在 crates/nebula/src/tempdir.rs：根固定为应用私有目录下的 `tmp/`，目录名 `<前缀>-<pid>-<16 hex>`，前缀留空为「任务」、最长 32 字符、禁路径分隔符与控制字符，Unix 0700；进程退出由 `atexit` 统一清理，进程内首次创建时按 `NEBULA_TEMP_RETENTION_SECS`（默认 86400 秒，上限 30 天，0 关闭）清扫陈旧目录，目录内 `.nebula-temp.lock` 独占锁保证多进程下不会被误删。文件锁在 crates/nebula/src/filelock.rs：Unix 用 `flock`、Windows 用 `LockFileEx`（`LOCKFILE_FAIL_IMMEDIATELY`），支持共享/独占、0~3600000 毫秒超时（20 毫秒轮询，超时映射 `WouldBlock`），锁文件为空时写入 pid/host/mode/since 便于崩溃诊断。新增内置函数 `$创建临时目录$`、`$清理临时目录$`（只删本进程登记过的路径，杜绝任意目录删除）、`$加文件锁$`、`$释放文件锁$`，并在 sandbox 的 PATH_FUNCS 为 `清理临时目录`/`加文件锁` 登记路径参数；Windows 端新增 `windows-sys 0.61` 依赖。测试见 `atomic_fs.rs` 3 个、`tempdir.rs` 5 个、`filelock.rs` 3 个单元测试与 `crates/nebula/tests/fs_safety.rs` 5 个集成用例，文档见 docs/1-内置函数/04-文件操作.md 的「原子写入、临时目录与文件锁」；`cargo test -p nebula --offline -- --test-threads=1` 为 84 suites / 636 passed / 0 failed。暂缓：锁的公平排队与租约、锁文件陈旧探测（pid 存活检测）、异步锁等待/条件变量、临时目录按任务隔离到 worker、崩溃后残留目录的精确归属、按任务大小配额、宿主级集中管理、`$追加字节$` 无 fsync、非 Unix 目录 fsync、Windows ACL 保留、`$删除文件$` 等批量操作改走原子写、S15 解压入口统一到受管临时目录。

**S12 实现状态（2026-10-28）**：新增 crates/nebula/src/process.rs，提供 `ProcessSpec`、`ProcessOutput` 与 `run`：直接以 argv 启动程序，不经过 shell；参数最多 4096 个、总长 1 MiB，程序路径 4 KiB，环境变量最多 256 个、总长 64 KiB。默认清空父环境，仅注入 PATH（Windows 另加 SystemRoot/WINDIR）与显式环境，`$继承环境 true$` 才继承。超时默认 30000 ms、最大 600000 ms（0 不限），stdout/stderr 各默认 1 MiB、最大 16 MiB；超时或超限时 Windows 用 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `TerminateJobObject`）、Unix 用独立进程组 + `kill(-pgid, SIGKILL)` 终止整棵树。父进程退出后若后台子孙仍持有管道，读线程最多再等 200 ms，随后同样终止进程树，避免 join 永久挂起。内置函数 `$启动进程 程序 参数 选项$` 支持 JSON 数组/列表参数与映射/JSON 对象选项（超时、输出上限、工作目录、环境、继承环境、解码器），返回映射 `退出码/标准输出/标准错误/超时/输出超限/耗时/成功/程序`；超时与输出超限作为结果字段返回，启动失败与选项非法才抛错。沙箱把 `启动进程` 加入 PROCESS_EXEC 默认拒绝（需 `NEBULA_ALLOW_PROCESS_EXEC=1`），程序路径与工作目录走 `guard_path_arg`。测试见 process.rs 的 7 个单元测试与 crates/nebula/tests/process_exec.rs 的 4 个集成用例，文档见 docs/1-内置函数/10-终端操作.md 的「启动进程（推荐）」。暂缓：stdin 写入、流式输出/回调、进程池与并发上限、Windows 先挂起再 Assign 以消除孙进程竞态、Job 嵌套/已有 Job 的兼容探测、Unix seccomp/namespace 与降权、每用户资源配额、进程监管与重启策略、`继承环境 true` 的敏感变量过滤；`$创建Shell终端$` 仍保留 shell 字符串接口，调用方必须自行保证输入可信。

### 5.7 文本、正则与数据（S10/S11/S15）

- 正则：封装 regex crate，编译缓存、大小限制、替换次数上限；命名组返回映射；错误含位置。
- JSON Schema：$校验JSON %值% %schema%$ 返回 有效/错误列表（路径/规则/期望）；可从类型生成 schema。
- 压缩：ZIP64、tar.gz、流式读写；解压默认限制条目数、单文件大小、总大小、路径穿越（已有 safe_entry，继续用于所有入口）。
- 编码：UTF-8 默认；检测 BOM；非法字节报错而不是替换；URL/Base64/Hex 明确函数名。

**S10 实现状态（2026-10-28）**：正则入口已统一到 crates/nebula/src/regex_util.rs。模式上限 8 KiB，输入上限 8 MiB，替换模板上限 64 KiB，替换结果上限 16 MiB，带次数替换的累计扫描上限 64 MiB；默认最多 10000 次替换，可用 settings.rs 的 REGEX_MAX_REPLACEMENTS 调到 1 到 1000000。替换模板不直接调用 Captures::expand，而是按 regex 的 $name/${name}/$$ 语法逐段展开并在每次追加前检查输出上限，避免 $0 重复放大在检查前分配数 GB 内存。编译使用 RegexBuilder 的 size_limit/dfa_size_limit（各 2 MiB）并带 64 项 FIFO 缓存；无次数参数的替换改为单遍有界扫描，带次数参数保留“每轮在当前结果里找第一个匹配”的旧语义但增加次数/输出/工作量保护。新增 $正则命名$ 返回命名组 JSON 对象（无匹配为 null）。$正则 的语法错误仍返回空串以兼容旧行为；长度/输入/替换超限返回明确错误。另将 $计算 的 ~=（crates/nebula/src/count.rs）与 $JSON正则查找文本$（crates/nebula/src/builtins/json.rs）接入同一编译缓存与模式/输入上限：前者超限直接报错，后者对非法/超长模式保持返回 -1 的旧契约。测试见 regex_util.rs 的 8 个单测、count.rs 的 1 个模式上限单测与 crates/nebula/tests/regex_safety.rs 的 6 个集成用例，文档见 docs/1-内置函数/14-解析与转换.md 的「安全上限」。暂缓：错误位置列号、正则执行超时、跨进程缓存、RE2 语义差异说明、替换模板 $name 的专门文档。

---

## 6. Web 框架能力

### 6.1 路由与中间件（W4/W5）

- 路由：精确、参数 /user/:id、通配 /static/*、方法约束、路由组（前缀 + 中间件）、自动 405/OPTIONS。
- 参数：路径参数、query、表单、JSON body 统一到 请求.参数；类型转换失败返回 400。
- 中间件：函数链 (请求, 下一个) -> 响应；顺序明确；可在中间件短路；错误边界中间件把未捕获错误转 500 并记录 trace_id。
- 请求体：默认上限 1MB（可配）；multipart 流式解析，文件落临时目录并限制大小；超限 413。
- 响应：流式、Range、ETag、Last-Modified、压缩（gzip/br）、HEAD 正确；不再只保留 Content-Type。

**实现状态（2026-10-28）**：W4 路由层最小闭环已落地。路径支持精确、`:name` 单段参数与末尾 `*` 通配，优先级为精确 → 参数 → 通配；`GET` 路由自动支持 `HEAD`（执行处理器但只写响应头），路径存在而方法不匹配时返回 `405` 与 `Allow`，`OPTIONS` 返回 `204` 与同样的 `Allow`。路径参数写入 `HttpRequest.params`，词库侧以 `路径参数` 注入（`请求参数` 仍只表示查询串）；WebSocket 路由同样支持 `:name` / `*`。测试见 `crates/nebula/tests/routing.rs`（1 个集成用例）与 `crates/nebula/src/http_types.rs` 的 3 个单元测试；文档见 `docs/1-内置函数/09-网络操作.md` 的「路由匹配」。暂缓：请求参数统一（路径/query/表单/JSON 合并）、中间件链与路由组、multipart 流式上传、响应流式/gzip、`OPTIONS` 的 CORS 预检细节与 `Access-Control-Allow-Methods` 自动生成。

**实现状态（2026-10-29，W5 部分）**：请求体默认上限从 16MB 降为 1MB，可在创建服务器前用 `settings.rs` 的 `HTTP_MAX_BODY_BYTES` 或服务器的 `$甲.设置请求体上限 2MB$` 调整，最大 64MB；定长正文在读取前、分块正文在累计超限时返回 413。framing 支持 `Content-Length` 与 `Transfer-Encoding: chunked`：crates/nebula/src/chunked.rs 做严格增量解码，只接受恰好一个 `chunked` 或一个 `identity`，拒绝重复/未知编码、`chunked` 与 `identity` 混用、同时出现 `Content-Length` 与 `Transfer-Encoding`（请求走私）、裸 LF、非法块大小与提前断开；块扩展忽略，trailer 最多 32 行 / 8 KiB（单行 1 KiB）；块大小限制 1..=16 个十六进制字符，累计正文超过上限立即 413，不按块头声明值预先分配大缓冲。定长分支仍按 `Content-Length` 截取正文，避免把流水线字节交给业务。实现见 crates/nebula/src/httpd.rs 的 read_http/parse_body_limit、crates/nebula/src/builtins/server.rs 的服务器对象方法，测试见 crates/nebula/src/chunked.rs 的 7 个单元测试、httpd 的 read_http 单元测试与 crates/nebula/tests/body_limit.rs（2 个集成用例，覆盖成功分块、413、CL+TE 与坏块），文档见 docs/1-内置函数/09-网络操作.md 的「请求体与大小限制」。仍暂缓：流式 multipart（边解析边落盘、临时文件/大小配额）、路径/query/表单/JSON 统一参数、中间件链与路由组；chunked 只是解码，完整正文仍会缓冲后交给业务。

### 6.2 模板上下文转义（W1）

- 默认自动转义，按位置选择规则：HTML 文本、属性值、URL 参数、JS 字符串、CSS。
- 无引号属性一律加引号并转义；href/src 做协议白名单（http/https/mailto/tel/相对路径），阻断 javascript:。
- 原始输出必须显式：{{raw .html}} 或 $原始$，并在 linter 中标记为审计点。
- CSP：默认发送 default-src 'self'；内联脚本用 nonce；模板可声明额外来源。
- 单花括号 {键} 与双花括号 {{.键}} 都走同一 escaper，避免遗漏。
- 测试：每个上下文的正/反用例 + 浏览器解析差异（属性、注释、CDATA）。

**实现状态（2026-10-28）**：W1 转义部分已落地。双花括号与单花括号合并为一次扫描，共用 `TmplState` 上下文；新增属性值转义（无引号属性把空白、`=`、反引号、控件字符编码成实体）；URL 协议白名单扩展为 `http` / `https` / `mailto` / `tel` / 相对路径，并先剔除 scheme 中的空白与控制字符（阻断 `java\tscript:` 一类混淆）；`<script>` 表达式位置改为 JSON 序列化后转义 `<`、`>`、`&`、U+2028/U+2029，对象/数组不再生成非法 JS；`<style>` 对 `<` / `>` / `{}` / `()` 等使用 CSS 十六进制转义，不能闭合 `</style>`；新增显式原文输出 `{{raw .键}}`。测试见 crates/nebula/src/webdic.rs（12 个单元测试，含单花括号、无引号属性、URL 混淆、JS 对象、CSS 闭合、raw），文档见 docs/0-词库语法/09-网页词库语法.md。暂缓：默认 CSP 与 nonce 自动注入（会改变现有页面行为，需配 W2/W3 与兼容开关）、模板可声明额外来源、linter 对 raw 的审计标记（T3）、完整 HTML/SVG/MathML 解析。

### 6.3 会话、CSRF 与 Cookie（W2/W3）

- 会话：签名 cookie（HttpOnly/Secure/SameSite=Lax 默认）或服务端 session id；密钥从配置/环境读取，轮换支持。
- CSRF：默认对非 GET 请求校验 token（表单隐藏字段/头 X-CSRF-Token）；SameSite=Lax 作为第二道；API 用 Bearer 时豁免并说明。
- Cookie：set_cookie 默认 HttpOnly=true、SameSite=Lax、Path=/；Secure 在 HTTPS 下自动 true；Max-Age/Expires 明确。
- 登录：失败限速（IP+账号）、恒定时间比较、会话固定攻击防护（登录后换 id）、注销清服务端状态。

**实现状态（2026-10-28）**：W2/W3 最小闭环已落地。会话使用 HMAC-SHA256 签名 Cookie（无服务端状态），密钥来自 `settings.rs` 的 `SESSION_KEY`（至少 32 字符，未配置则每进程随机），`settings.rs` 的 `SESSION_KEY_OLD` 支持轮换；`$设置会话` / `$轮换会话` / `$读取会话` / `$删除会话`，默认 Cookie 名 `nebula_session`（RFC 6265 只允许 ASCII token），Cookie 默认 `Path=/; HttpOnly; SameSite=Lax`，TLS 自动 `Secure`。CSRF 采用签名 `__csrf` Cookie 的双提交：`$CSRF令牌` / `$CSRF校验` / `$CSRF校验请求`，HTTP 服务器在路由前对非 GET/HEAD/OPTIONS/TRACE 请求自动校验 `X-CSRF-Token` 或表单 `_csrf` / `csrf_token`；带 Bearer 的 API 豁免；已有会话 Cookie 但无 CSRF Cookie 同样拒绝；`NEBULA_DISABLE_CSRF=1` 可关闭。`$设置cookie` 改为默认 HttpOnly、SameSite=Lax，新增 SameSite/Secure 参数与 `$cookie` 读取；登录限速提供 `$登录检查` / `$登录失败` / `$登录成功`（IP+账号、默认 5 次/300 秒、锁定 300 秒，进程内存）。测试见 `crates/nebula/tests/session.rs`（6 个）与更新后的 `crates/nebula/tests/cookie.rs`；文档见 `docs/1-内置函数/29-会话与CSRF.md`。暂缓：服务端会话表与单会话吊销、跨进程/分布式限速、自动登录框架与验证码、MFA、`X-Forwarded-Proto` 代理感知、会话加密（当前只签名）。

### 6.4 服务治理（W6/W7/W8/W9/W10）

- 超时：连接、读头、读体、处理、写响应分别可配；总时长上限；慢速攻击用最小速率 + 总时限。
- 连接/并发：连接上限、每 IP 上限、请求队列上限；超限快速 503，不无限 spawn。
- 优雅停机：收到信号停止 accept，等待在飞请求（可配 30s），关闭 DB/日志/任务，最后退出；/readyz 先失败。
- 健康：/healthz 进程存活；/readyz 依赖（DB/磁盘/迁移）就绪；/metrics 仅内网。
- WebSocket：Origin 校验（已补）、子协议协商、ping/pong、帧大小上限、背压（发送队列上限）、关闭码规范。
- 静态资源：ETag/Last-Modified、Cache-Control、预压缩 .gz/.br、目录索引关闭、dotfile 拒绝。
- HTTP/2：短期用反代；长期评估 hyper；在此之前明确文档「不支持 h2」。

**实现状态（2026-10-28，部分）**：静态回退已补 ETag（长度 + 修改时间）、Last-Modified、`Cache-Control: public, max-age=0, must-revalidate`、`Accept-Ranges: bytes`、`If-None-Match` → 304、`If-Modified-Since` → 304（`If-None-Match` 优先）、`If-Range`（强 ETag 或 Last-Modified 精确匹配才应用 Range），以及单段 Range → 206 / 416；任一路径段以 `.` 开头直接 404。实现见 crates/nebula/src/httpd.rs 的 static_fallback/parse_byte_range/parse_http_date_secs 与 crates/nebula/src/util.rs 的 serve_static_asset，测试见 crates/nebula/tests/static_cache.rs 与 util.rs 的 static_assets_reject_dotfiles，文档见 docs/1-内置函数/09-网络操作.md 的「静态文件回退」。暂缓：gzip/br 预压缩与协商、多段 Range、目录索引、响应流式发送。

**实现状态（2026-10-28，R9 部分）**：内置 `/healthz`（200 `ok`）、`/readyz`（就绪 200 `ready`，`$设置就绪 false$` 后 503 `not ready`）与 `/metrics`（Prometheus 文本：请求总数、2xx/3xx/4xx/5xx、活动连接、运行秒数、就绪值、版本）。三个端点只接受 GET/HEAD，其它方法 405 + `Allow: GET, HEAD`；用户注册的同路径路由优先。`/metrics` 默认仅回环访问，`NEBULA_METRICS_PUBLIC=1` 显式放开；反代必须自行拦截。实现见 crates/nebula/src/httpd.rs 的 health_endpoint/metrics_text/set_ready 与 crates/nebula/src/builtins/server.rs 的 `$设置就绪`，测试见 crates/nebula/tests/health.rs 与 httpd.rs 内单元测试。暂缓：readyz 自动探测 DB/磁盘/迁移、延迟直方图、任务队列/DB 池/扩展指标。

**实现状态（2026-10-28，W7 部分）**：`$创建WS` 第 4 参接收子协议列表（列表、逗号分隔或 JSON 数组，最多 16 个），`$WS对象.设置子协议` 可热更新；握手按服务端配置顺序选择双方都支持的协议并写回 `Sec-WebSocket-Protocol`，无交集返回 400。消息上限默认 4 MiB（`settings.rs` 的 `WS_MAX_MESSAGE_BYTES`，1 KiB–16 MiB），分片累计计数；严格校验掩码/RSV/操作码/控制帧与最短长度编码，非法 UTF-8 回 1007、超限回 1009、协议错误回 1002；握手校验 16 字节 Sec-WebSocket-Key 与 Version 13。读帧按实际到达数据增长缓冲区，不按帧头声明长度预分配。发送侧为独立写线程 + 有界队列（默认 8 MiB，`NEBULA_WS_MAX_QUEUE_BYTES`，64 KiB–32 MiB；实际容量取 max(配置, 单条消息上限)），整帧拆头/载荷两次写出以避免复制；写线程不持有发送端，连接处理结束统一入队 Shutdown，并由退出 guard 覆盖 panic 路径（停止心跳、回收写线程），修复 EOF/IO 错误/读超时路径的线程与套接字泄漏。关闭码按 `1000..=1003 | 1007..=1014 | 3000..=4999` 校验并回显，空闲 60 秒发 1001 后退出。实现见 crates/nebula/src/ws.rs 的 WsConn/WsError/CloseFrame、crates/nebula/src/httpd.rs 的 WsWriter/ws_writer_loop、crates/nebula/src/http_types.rs 的 WsRouteMatch 与 crates/nebula/src/builtins/server.rs 的 parse_ws_protocols/ws_serve；测试见 crates/nebula/tests/ws.rs（17 个，含子协议协商/拒绝、1007、1009、关闭码回显）与 crates/nebula/src/httpd.rs 的写线程退出用例（共 18 个），文档见 docs/1-内置函数/09-网络操作.md 的「创建 WS 服务」。进程级每 IP 同时连接上限默认 64（`NEBULA_MAX_CONNS_PER_IP`，0 不限，最大 4096），在 `accept` 后、读取请求前检查，超限直接断开且不返回 HTTP 响应；IPv4-mapped IPv6 归一为同一来源地址，全局硬上限 256 不变。实现见 crates/nebula/src/httpd.rs 的 reserve_conn/ConnGuard/canonical_ip 与 crates/nebula/src/builtins/server.rs 的 `$甲.设置每IP连接上限`/`$甲.每IP连接上限`；测试见 crates/nebula/tests/conn_limit.rs（3 个，含真实套接字超限断开）与 httpd.rs 单元测试（2 个），文档见 docs/1-内置函数/09-网络操作.md 的「连接数限制」。暂缓：permessage-deflate、HTTP/2 WebSocket、多 `Sec-WebSocket-Protocol` 请求头合并、发送队列按消息数限流。

**实现状态（2026-10-28，W8 部分）**：新增 `$优雅停机 [超时毫秒]$`，先置 `/readyz` 未就绪，停止全部监听，向所有活动 WebSocket 发关闭码 1001（原因 `server shutting down`）并断开套接字，再等待在飞连接归零；默认 30000ms、上限 300000ms，排空返回 `true`、超时返回 `false`。请求线程内调用会立即返回并由后台线程完成 drain，避免等待当前请求自身死锁。监听线程的唤醒地址对 `0.0.0.0`/`[::]` 做回环映射，避免 Windows 上唤醒失败。WS 关闭帧不等待对端回复，写线程写完即关闭套接字。Windows 上对复制出的写句柄调用 `shutdown` 不会唤醒另一句柄上的阻塞读，因此 WsConn 增加共享取消标记与 500ms 读轮询：停机时先置位标记，读循环在下一个轮询周期返回，避免 drain 被读阻塞拖到超时。实现见 crates/nebula/src/ws.rs 的 accept_with_cancel/read_exact_cancellable/read_payload，crates/nebula/src/httpd.rs 的 shutdown_and_drain/wait_for_drain/close/close_active_websockets/WsWriter，与 crates/nebula/src/builtins/server.rs 的 `$优雅停机`，测试见 crates/nebula/tests/shutdown.rs 的 graceful_shutdown_closes_active_websockets 与 graceful_shutdown_drains_inflight_request，文档见 docs/1-内置函数/09-网络操作.md 的「优雅停机」。暂缓：操作系统信号注册、DB/日志/任务队列的关闭钩子。

---

## 7. 工具链

### 7.1 LSP（T1）

- 传输：stdio；启动 nebula lsp；支持 workspace/didChange/didSave。
- 能力：诊断（复用编译诊断 + 未使用变量/函数、可疑 API）、补全（触发词、内置函数、变量、类成员、库导出）、悬停（签名/文档/来源）、跳转定义、查找引用、重命名（词条/变量/函数，跨文件）、文档符号、语义高亮、代码动作（加 try、提取变量、格式化）。
- 增量：按文件缓存 AST/诊断；保存时全量校验；大文件（>1MB）降级只做语法。
- 失败：LSP 崩溃不影响语言服务器以外的进程；日志可开关。

**实现状态（2026-10-28）**：T1 已落地最小闭环。新增 crates/nebula/src/lsp.rs（手写 Content-Length JSON-RPC，不引入 LSP 框架）与 `nebula-cli lsp` 子命令；stdout 只写协议帧，日志不污染通道。已实现：initialize/shutdown/exit、textDocument 的 didOpen/didChange/didSave/didClose 全量同步、publishDiagnostics（复用 crate::runner::check_dic，行列转 0 基 + UTF-16，error=1/warning=2，>1 MiB 跳过）、补全（关键字、全部内置函数、当前文档函数/类方法、变量）、悬停（本地词条/内置函数/关键字）、定义与引用（仅当前文档；引用包含定义行）、文档符号、格式化（复用 format_dic/format_web_dic，返回全文 TextEdit）。测试见 crates/nebula/tests/lsp.rs（8 个）与 lsp.rs 内 3 个单测；文档见 docs/7-工具链/02-LSP.md。暂缓：跨文件/跨库索引（$引入 的库不参与补全/定义/引用）、rename、语义高亮、code action、workspace/symbol、签名帮助、增量 AST 缓存、includeDeclaration 过滤、VS Code 扩展接入（vscode-nebula 目前仍只有语法高亮与格式化）。

### 7.2 格式化与 lint（T2/T3）

- nebula-cli fmt：幂等、保留注释、统一缩进（4 空格）、块间空行；不改变语义；--check 用于 CI。
- linter 规则（首批）：
  * 危险内置（创建终端/执行/PHP/Python）在不可信输入路径；
  * SQL 字符串拼接（应参数绑定）；
  * cookie 缺 HttpOnly/Secure；
  * 硬编码密钥/令牌；
  * 递归无终止条件（启发式）；
  * 空 catch/吞错误；
  * 模板 raw 输出；
  * 沙箱关闭/环境变量逃生门。
- 每条规则有编号、解释、反例、修复建议；可按目录/行禁用并记录原因。

**实现状态（2026-10-28）**：T2 已落地最小闭环。新增 `nebula-cli` 可执行文件（crates/nebula/src/bin/nebula-cli.rs，命名避开 `nebula.dll`）：`nebula-cli fmt [--check] [--web] <文件或目录>...` 原地格式化 `.n`/`.wn`，递归目录跳过 `.git`、`target`、`target-*`、`vendor`；`--check` 有变更返回 1、读写失败返回 2；复用 `crates/nebula/src/format.rs` 的 `format_dic`/`format_web_dic`，保留 CRLF 与文件末尾换行，重复格式化幂等。测试见 crates/nebula/tests/fmt_cli.rs（4 个：回写幂等、网页词库、目录跳过 vendor、缺失路径错误），文档见 docs/7-工具链/01-格式化.md。暂缓：运算符空格/行宽/对齐、`--stdin`、把 fmt 集成进 VS Code 保存钩子。

**实现状态（2026-10-28，T3）**：T3 已落地最小闭环。新增 `crates/nebula/src/lint.rs`（零新增依赖）与 `nebula-cli lint [--json] [--deny CODE[,CODE]] [--max-warnings N] [--web] <文件或目录>...`：按行扫描 `.n`/`.wn`，目录递归与 fmt 共用跳过规则；默认全部规则为 warning、退出 0，`--deny` 将指定规则提升为 error，出现 error 或警告数超过 `--max-warnings` 时退出 1，参数/IO 错误退出 2；`--json` 输出含 file/line/column/code/severity/message/help/snippet 的数组。首批规则：T3-001 危险进程或动态执行（创建终端/创建Shell终端/PHP 词库/动态 `$执行词库函数`、`$执行器.执行`）、T3-002 SQL 中直接插值变量（要求 select+from、insert+into、update+set、delete+from，避免把 HTTP DELETE 当 SQL）、T3-003 显式关闭 Cookie 的 HttpOnly/Secure、T3-004 疑似硬编码密码/令牌/密钥、T3-005 函数直接自调用且函数体无控制流、T3-006 try 未读取错误变量且没有 否则/后续错误判断、T3-007 模板 raw/原始输出、T3-008 `$设置沙箱 false` 与安全逃生门环境变量。支持 `// lint-disable-line CODE 原因`、`// lint-disable-next-line`、`// lint-disable`/`// lint-enable`；注释识别跳过双引号与 `$...$`，避免把 URL 的 `//` 当注释。测试：lint.rs 内 9 个单测（各规则、Cookie 默认、动态密钥、HTTP DELETE 不误报、try 后置错误判断、suppression、URL 注释），crates/nebula/tests/lint_cli.rs 5 个集成用例（JSON、--deny、--max-warnings、行级禁用、缺失路径）；对默认 pkg/cjxpj 实测只余 3 条 T3-001 动态执行提示。文档见 docs/7-工具链/03-Lint.md。暂缓：目录级配置/忽略文件、自动修复、跨行 SQL 与字符串拼接数据流、把 lint 接入 LSP/VS Code/CI 模板、更多规则（路径穿越、SSRF、未使用变量）与规则级别可配置。

### 7.3 调试器与 REPL（T4/T5）

- DAP：断点（行/条件/日志点）、单步（步入/步过/步出）、调用栈、作用域变量、表达式求值、异常断点；VM 指令到源码行映射（当前 set_line 已有基础）。
- 调试模式默认关闭 JIT，保证行号与变量可见；性能提示明确。
- REPL：多行块（空行结束）、:load 文件、:type 表达式、:time、:sandbox；历史持久化；错误不退出。
- 远程调试必须 token + 仅本机默认，禁止公网裸露。

### 7.4 测试、覆盖率与包（T6/T7/T8）

- nebula test：发现 [测试] 词条，支持过滤/并行（进程隔离）/超时/重试；失败输出最小复现与期望/实际。
- 覆盖率：按词条/行统计，输出 lcov；CI 阈值；排除生成代码。
- 包签名：发布者 Ed25519 密钥签名 manifest + 文件哈希；安装时验证签名与 lock 哈希；未知发布者需显式信任；密钥轮换/撤销列表。
- 可复现：归档内文件排序、固定 mtime、权限规范化；构建产物记录工具链版本；lock 记录内容哈希而不只是版本。
- nebula audit：列出依赖、许可证、已知漏洞（本地库）、未签名包、权限声明。

**实现状态（2026-10-28）**：T7 最小闭环已落地。新增 `crates/nebula-pkg/src/signature.rs`（ed25519-dalek 2，不依赖引擎 crate）：`PackageKey` 生成/读取/保存 Ed25519 密钥，私钥文件 Unix 0600，`key_id` 为公钥 SHA-256 前 32 个十六进制字符；`sign_package` 写 `nebula.sig`，签名消息为 `NEBULA-PACKAGE-V1\0` + 按序长度前缀的 key_id/publisher/version/manifest/content；清单哈希覆盖 `nebula.ini` 原始字节，内容哈希按相对路径排序覆盖所有普通文件，排除任意层级 `.git/`、`.github/` 与根 `nebula.sig`，拒绝符号链接/特殊文件，上限 100000 文件与 2 GiB。`TrustStore` 读写库根 `trusted-keys.json`，同 `key_id` 不同公钥或发布者冲突报错，写入走临时文件 + rename。安装默认拒绝未签名包；`InstallOptions.allow_unsigned` 显式放行，`trust_key` 一次性信任；`verify_package` 校验签名后重算清单/内容哈希。`nebula.lock` 增加 `签名者|key_id` 两段，未签名仍写 5 段兼容旧格式。CLI 新增 `np keygen` / `np sign` / `np verify` / `np trust`，安装新增 `--allow-unsigned` 与 `--trust-key`。测试：`crates/nebula-pkg` lib 30 passed（signature 8 + 签名安装 4），`tests/signature_cli.rs` 3 passed；文档见 `docs/7-工具链/04-包签名.md`。暂缓：密钥轮换/撤销列表与透明日志、硬件密钥/系统钥匙串、私钥口令加密、Windows ACL 检查、签名时间戳、发布者命名空间绑定、安装时强制比对旧 lock 哈希（当前写入并供 vendor 校验）。

**T8 实现状态（2026-10-28，可复现归档切片）**：新增 `crates/nebula-pkg/src/archive.rs`，`np pack <包目录> [--out <归档>] [--force] [--json]` 生成确定性 zip：条目按 UTF-8 相对路径排序，时间戳固定 1980-01-01 00:00:00，普通文件权限统一 0644，不写目录条目；排除任意层级 `.git/`、`.github/`，包含根 `nebula.sig`；拒绝符号链接/特殊文件/非 UTF-8 路径以及含反斜杠、冒号、控制字符的条目名，内容上限 2 GiB，复用签名侧 100000 文件上限（含 `nebula.sig`）。输出先写同目录临时文件，替换前把旧归档改名为备份，rename 成功后再删备份，失败则恢复旧归档；已存在需 `--force`，输出不能位于源目录内。结果返回 `format=nebula-pack-v1`、`archive`（归档 SHA-256）、`content`（与签名一致的内容哈希）、文件数、字节数与 `toolchain=nebula-pkg <版本>`。默认文件名为 `<名称>-<版本>.zip`，`--out` 指向目录时自动拼默认名。测试：archive.rs 4 个单测（两次打包字节一致、排序/固定时间/权限、签名入包与源目录拒绝、`--force` 无残留、跨平台条目名拒绝）+ `crates/nebula-pkg/tests/pack_cli.rs` 1 个端到端用例；文档见 `docs/7-工具链/06-可复现打包.md`。暂缓：ZIP64、跨工具链/跨压缩实现的字节级复现、Unicode 规范化、归档级签名容器、自动验签、空目录/可执行位保留。
**T6 实现状态（2026-10-29，测试与行覆盖率）**：新增 crates/nebula/src/coverage.rs（begin/finish/hit/executable_lines，零新增依赖）与 nebula-cli test [--filter 正则] [--timeout 毫秒] [--retries N] [--jobs N] [--coverage] [--lcov 文件] [--min-coverage 百分比] [--json] <文件或目录>...。
父进程用 NebulaDic::from_file_with_tests 发现 [测试] 词条并按正则过滤，每条测试通过隐藏子命令 test --run-one <文件> <测试名> [--coverage] 在独立进程运行；子进程 stdout/stderr 由独立线程收集，父进程 10ms 轮询并超时 kill，--retries 重试失败/超时，--jobs 1..64 并行。测试结果以 NEBULA_TEST_RESULT <json> 由子进程回传，包含 passed/error/output/duration_ms/lines/hits。
覆盖率钩子放在 VM 主循环的 Runtime::cover（crates/nebula/src/vm.rs 的 run_with 对每条 line>0 指令调用），由 crates/nebula/src/interp.rs 转发到 coverage::hit，避免只挂 run_leaf 时被 fast path 绕过；executable_lines 按 BuildDic 的 line_nums/text 与源码逐行文本匹配，排除函数 owner 与导入库的无关行，只统计主词库语句。
父进程聚合每个文件的可执行行与命中数，输出文本/JSON，--lcov 生成 TN/SF/DA/LF/LH/end_of_record，--min-coverage 低于阈值退出 1。退出码：0 全部通过且达标、1 失败/超时/低于阈值、2 参数/IO/词库错误。
测试：crates/nebula/tests/test_cli.rs 4 个集成用例（JSON+覆盖率、过滤+重试、超时杀进程、lcov+阈值+缺失路径），coverage.rs 2 个单测；文档见 docs/7-工具链/07-测试与覆盖率.md。暂缓：分支/函数覆盖、HTML 报告、JIT/异步线程/库代码覆盖、测试级覆盖率、CI 模板与缓存、--shard。

---

## 8. 运行时治理

### 8.1 配额（R1）

- 指令配额（fuel）：默认 1e7/次执行；循环回边与函数调用扣减；耗尽抛「指令配额耗尽」，可捕获但不能在同一执行内重置。
- 内存配额：跟踪字符串/列表/映射分配字节；默认 64MB/执行；单次分配超过剩余直接失败；GC/释放归还。当前已落地其中**不可信入口的单次分配硬上限**（默认 64 MiB），存活内存累计计量仍未实现。
- 墙钟：默认 30s/次执行（HTTP 请求 10s）；超时触发取消，宽限 1s 后记录「未及时退出」。
- 输出配额：stdout/返回值/日志默认 1MB；超出截断并标记。
- 其他：最大调用深度、最大循环迭代、最大并发任务、最大打开文件、最大响应体、最大解压大小。
- 子执行继承并收紧（不能大于父配额）；执行器可配但只能更小，除非宿主显式授权。

**R1 实现状态（2026-10-28，单次分配切片）**：新增 `crates/nebula/src/limits.rs`，在真正分配前检查单次字节数，默认 64 MiB，可用 `settings.rs` 的 `MAX_ALLOCATION_BYTES` 调整（64 KiB..=1 GiB，支持 `64KB`/`16MB`/`1GiB`，非法或 0 回退默认）。接入：`$读文件$`/`$读字节$` 及所有整文件读取（先查元数据，再用 `take(limit+1)` 限制读入）、JSON 解析、文本重复（`变量*:次数`）、数组创建（等差/等分/单位阵/重复等）、Base64 解码。超限文本「单次分配超限：{what}需要 {bytes} 字节，上限 {limit} 字节（NEBULA_MAX_ALLOCATION_BYTES）」；`$读文件$`/`$读字节$` 只对超限抛错，文件不存在等仍按旧契约返回默认值。测试：limits.rs 5 个单测 + `crates/nebula/tests/allocation_limits.rs` 3 个集成用例；文档 `docs/1-内置函数/04-文件操作.md`。暂缓：存活字符串/列表/映射字节累计配额与释放归还、GC、最大循环迭代/并发任务/打开文件数、动态数组扩容与所有小分配点的统一记账；因此本轮**不宣称完整 R1**。

### 8.2 取消（R2）

- CancellationToken 贯穿：循环条件、$延迟$、HTTP 连接/读、DB 查询、文件复制、任务等待。
- 取消是协作式：设置标志 + 唤醒等待；阻塞 IO 用带超时/可中断 API；不支持中断的第三方库在文档标注。
- 清理：finally、defer/清理栈、连接归还、临时文件删除；清理本身有独立短配额，不能被无限阻塞。
- 超时/取消/失败在错误对象中区分类型；HTTP 返回 499/504 可配。

**R2 实现状态（2026-10-28，最小切片）**：新增 crates/nebula/src/cancel.rs，用 thread-local 令牌栈传播取消；SysState.cancel 改为 Arc<AtomicBool>，run_ctx_inner 登记令牌，异步 #: 继承完整令牌链（含二级异步），嵌套执行可叠加。quota::sleep_ms 每 20ms 检查取消与剩余墙钟，$延迟$ 的所有单位（毫秒/s/m/h/d/整点/整分）都改走它；取消返回「执行已取消」，墙钟耗尽返回统一「执行配额耗尽：执行时长超过上限」。$启动进程$ 的 10ms 等待循环检测取消并终止整棵进程树，返回 Interrupted（词库层显示「启动进程失败：执行已取消」）。HTTP 的 agent 总超时、连接超时与读取超时会被剩余墙钟预算收紧，但已发出的 ureq 请求仍只能靠 timeout 收敛，不能立即 abort。文件复制按 1 MiB 分块检查取消：先写同目录临时文件 `.<目标名>.nebula-copy-<pid>-<16 hex>`，成功后才 rename，取消/失败删除临时文件，已存在的目标保持原样；目录复制在进入目录和每个条目之间检查取消，取消后可能留下已复制文件或空目录，词库层显示「复制已取消」。测试：cancel.rs 3 个、quota.rs 3 个、process.rs 1 个、builtins/file.rs 2 个单测，crates/nebula/tests/cancellation.rs 3 个集成用例；全量 93 suites / 730 passed / 0 failed。暂缓：DB 查询、WebSocket 等待、连接池获取仍不可中断；无公共 CancellationToken API、无清理栈/defer、无 499/504 映射、错误对象未区分「取消/超时/失败」；因此本轮**不宣称完整 R2**。

### 8.3 能力模型（R3）

把「黑名单 + 路径白名单」升级为声明式能力：

- 能力：文件读/写/删（路径模式）、网络出（域名/端口/协议）、网络入（监听地址）、进程启动（程序白名单）、扩展加载、系统变量、时钟、随机、数据库、密钥、UI/浏览器、剪贴板。
- manifest（nebula.ini 或 package.json 扩展）声明所需能力；未声明默认拒绝；安装时展示权限；运行时可再收紧。
- 策略文件：宿主/租户级策略覆盖，资源级（路径前缀、域名后缀、端口范围）；拒绝时错误含能力名与请求资源，便于诊断。
- 所有入口统一拦截：内置函数、类方法、扩展调用、执行器、HTTP 模板、定时任务、#: 线程；不再依赖一张 PATH_FUNCS 表。
- 审计：每次高危能力调用记录 who/what/when/result（脱敏）；可输出到独立审计文件。
- 环境变量 NEBULA_ALLOW_* 仅开发模式有效，生产构建编译期移除或启动告警。

### 8.4 执行器与扩展隔离（R4/R5）

- 执行器默认子进程：词库在独立进程运行，IPC 只传 JSON 值；文件/网络能力由父进程代理并校验；崩溃不影响宿主。
- 子进程限制：Job Object（Windows）/ seccomp+namespace（Linux）、内存/CPU/句柄上限、无继承句柄、只读根（可配）。
- 扩展：优先 WASM（能力导入显式）；原生 DLL 必须签名 + 允许列表 + 独立进程；默认不自动加载（已改为 `settings.rs` 的 `ALLOW_EXTENSIONS`）。

> R5 实现状态（2026-10-28）：原生扩展启用（`settings.rs` 的 `ALLOW_EXTENSIONS=true`）后默认必须带同名 .sig 旁签，签名覆盖扩展文件 SHA-256；公钥复用库根 trusted-keys.json（np trust 写入），加载前验签并重算内容哈希，未知密钥/篡改/缺签名均拒绝。工具：nebula-cli ext-sign/ext-verify；开发逃生门 settings.rs 的 EXT_ALLOW_UNSIGNED=true 只放行完全无签名的文件，已签名文件仍验签；可信文件可用 settings.rs 的 EXT_TRUST_FILE 覆盖。plugin.json 独立进程扩展不要求签名。信任根从库目录的上一级开始查找，安装包自带的 trusted-keys.json 不会被采信；测试 8 个单元 + 1 个 CLI 端到端（签/验/篡改/默认拒绝/包内信任文件被忽略）。暂缓：依赖 DLL 未纳入旁签、验签与 dlopen 的替换窗口未消除、DLL 仍在进程内（无子进程/seccomp/Job Object 隔离）、无自动撤销/轮换列表、无按能力的最小权限、无可信时间戳/透明日志。

- 供应链：包签名、lock 哈希、安装时静态扫描（仅辅助，不作为安全边界）、依赖权限差异提示。

### 8.5 可观测与运维（R6/R9）

- 审计日志：登录、权限拒绝、配置变更、包安装、执行器启动、密钥使用；只追加、可轮转、可远端。
- 指标：执行次数/时长/失败、配额耗尽、沙箱拒绝、HTTP、DB 池、任务队列、扩展调用。
- 健康：/healthz、/readyz；启动自检（数据目录可写、密钥权限、迁移版本）。
- 脱敏：日志字段级规则；错误响应不返回堆栈/路径；调试模式需显式开启并限本机。

**实现状态（2026-10-29）**：R6 已落地最小闭环。新增 crates/nebula/src/audit.rs：JSON Lines、seq/ts/event/outcome/actor/fields/prev/hash，哈希链为 SHA-256(prev + 换行 + 不含 prev/hash 的规范化 JSON)；默认关闭，settings.rs 的 AUDIT_FILE 或 set_file 启用，AUDIT_ACTOR / AUDIT_MAX_BYTES（1 B–1 GiB）/ AUDIT_MAX_FILES（1–100）；按大小轮转 .1…N，链跨文件连续，启动时从尾部恢复 seq/hash，Unix 新建文件 0600；字段级脱敏 password/secret/token/cookie/authorization/密码/密钥/令牌 等，单行 64 KiB、最多 64 字段。内置挂钩：沙箱拒绝（capability/target）、$写配置（path/node，不记值）、$创建执行（mode）、$密码校验（scheme/result，不记口令或散列）、launcher 面板登录成功/失败、未设口令的远程拒绝与未授权操作（remote/type，不记 key）。新增 nebula-cli audit verify <文件> [--json]，按 .N→…→.1→base 校验 seq 连续、prev/hash 匹配；未轮转时首条 prev 必须为创世，轮转丢弃最旧归档后接受保留段并以 truncated/first_seq 标明，失败退出 1 并给出行号。测试：audit.rs 4 个单测（脱敏/轮转链/尾部损坏拒绝恢复/篡改检出），crates/nebula/tests/audit_log.rs 4 个集成用例（链与脱敏、沙箱拒绝挂钩、密码校验挂钩、CLI 正常与篡改）。文档见 docs/8-安全与运维/01-审计日志.md。暂缓：远端转发、包安装审计（nebula-pkg 不依赖引擎）、不可篡改锚定/签名、查询 UI、每事件限速；哈希链只能防误改与局部删除，能改写全部文件者仍可重算整条链。


---

## 9. 兼容性与迁移

### 9.1 版本门控

- 语言版本：nebula.ini 的「语言版本」或词库头部 //@语言版本；默认按当前版本解释，声明 2.1 才启用新语法/新语义。
- 字节码版本：编译缓存键加入语言版本 + 引擎版本；旧缓存自动失效，不尝试跨版本加载。
- 包版本：库的 nebula.ini 声明最低语言版本；低于时报「库需要语言版本 2.1」而不是运行期怪错。

### 9.2 弃用与迁移

- 每个被替换的 API 至少有 2 个 minor 版本的弃用期；编译警告含替代写法与文档链接。
- $计算$ 旧语义保留为 $计算旧$；迁移工具把 $计算$ 改写为 $计算旧$ 或加括号，由作者选择。
- 溢出：提供 //@数值 兼容 开关临时恢复旧行为；默认新项目受检。
- nebula migrate：扫描 .n/.wn，列出需人工确认的表达式/异常/类型点，生成 patch 而不是静默改文件。
- 文档：docs 与 EBNF 同步更新；每个诊断码有页面与示例；旧文档归档并标注版本。

### 9.3 兼容验收

- 现有仓库 442 个测试全绿；pkg 下 20 个代表性词库在旧版本模式下行为不变。
- 新版本模式下，同一词库的语义变化必须有诊断或迁移说明，不允许静默变义。
- fmt 前后 AST 等价（忽略位置）；LSP 重命名不改变运行结果。
- 性能回归阈值：解释执行不超过基线 10%；编译时间不超过 15%；内存不超过 20%。

---

## 10. 分阶段路线

### 阶段 0：地基与止血（2-3 周）

目标：让后续特性有地方落，不再靠补丁。

- 文档与实现对齐：EBNF/semantics/内置函数文档逐项核对；补「已实现/实验/未实现」标记。
- 诊断框架：统一 Diagnostic（码/级别/位置/提示/修复），所有新特性先定义码；修复现有诊断位置漂移。
- 基础配额：指令数、内存、墙钟、输出；先覆盖解释器主循环与字符串/列表分配。
- 对象方法统一 guard：类方法调用前走能力检查，消灭 PATH_FUNCS 盲区。
- 包哈希与 lock 校验：install 时校验内容哈希；为签名留接口。
- fuzz 基线：parser、模板、zip、JSON 四个目标；CI 跑短时。
- 回归：442 测试 + 新安全测试全绿；发布 2.1-alpha1。

### 阶段 1：语言地基（6-8 周）

- L1 字符串、L2 统一表达式、L3 逻辑/比较；L5 受检溢出；L6 错误/finally；L7 函数值；L9 模块别名；L10 可选类型（先参数/返回值）。
- S1 TLS 服务端；S2 HTTP 客户端安全默认；S3 DB 参数绑定；S5 MySQL TLS；S6 Argon2id；S7 AEAD。
- T1 LSP（诊断/补全/跳转）；T2 fmt。
- 验收：用新能力重写 pkg 中 3 个示例（登录、订单、后台列表），代码量下降且无安全告警；旧测试全绿。

### 阶段 2：生产可用（8-12 周）

- L11 模式匹配、L12 接口/静态/属性、L13 任务/取消/通道。
- S4 事务/迁移/池；S8 日志；S9 配置/secret；S12 进程；S13 原子文件。
- W1 上下文转义、W2 会话/CSRF、W3 cookie、W4 路由、W5 流式上传、W8 优雅停机。
- R1 配额完善（单次分配已落地，累计内存待做）、R2 取消传播（延迟/子进程/异步/HTTP 预算/文件复制已落地，DB/WS 等待待补）、R3 能力模型、R5 扩展签名（旁签+信任库已落地，DLL 进程内隔离待做）、R6 审计日志（哈希链/轮转/脱敏/CLI 校验已落地，远端与包安装审计待补）、R9 健康/指标。
- T3 linter 已完成；T4 DAP 待做；T6 测试/行覆盖率已完成（分支覆盖/HTML 报告待补）；T7 包签名已完成（轮换/撤销待补）；T8 可复现归档已完成（ZIP64 待补）。
- 验收：通过一次内部渗透测试（SSRF/XSS/CSRF/路径/越权/DoS）；压测 1k 并发；故障注入（DB 断/磁盘满/证书过期）有明确错误。

### 阶段 3：生态与隔离（12 周+）

- W6 流式/Range、W9 HTTP/2、W10 静态资源；R4 执行器子进程隔离、R7 多租户、R8 热重载回滚。
- T5 REPL、T9 文档生成、T10 基准；S11 JSON Schema、S14 i18n、S15 ZIP64；L14 文本块插值。
- WASM 扩展/多端（可选）。
- 验收：第三方库可在不读源码的情况下按 manifest 权限运行；发布流程可复现；安全响应流程（CVE/公告）建立。

> 人力假设：1-2 名熟悉 Rust/编译器的工程师 + 1 名全栈/安全评审。阶段可并行，但 L1/L2/L6 与 R1/R3 必须先于生态特性，否则新库会建立在不可诊断/不可治理的地基上。

---

## 11. 架构落点

| 模块 | 改动 |
| --- | --- |
| crates/nebula/src/syntax.rs | 字符串 token、错误类型、版本开关、诊断码表 |
| crates/nebula/src/ast.rs / parser.rs | 表达式 AST（字符串/空/三元/??/函数值/模式）、深度与节点上限、finally |
| crates/nebula/src/compile.rs | 常量折叠受检、异常表、任务/通道指令、类型检查钩子 |
| crates/nebula/src/vm.rs / interp.rs | fuel 扣减、取消检查、调用深度、错误对象、类方法 guard、任务调度 |
| crates/nebula/src/value.rs | Error/Decimal/Func/ Task/Channel 变体；内存计量；脱敏 |
| crates/nebula/src/model.rs / runner.rs | 配额上下文、能力上下文、执行器子进程、审计 |
| crates/nebula/src/sandbox.rs | 能力模型（替代/包裹现有名单）、资源级策略；保留兼容层 |
| crates/nebula/src/imports.rs | 别名/命名空间、版本约束、签名/哈希校验、循环检测 |
| crates/nebula/src/httpd.rs / ws.rs | TLS、路由参数、中间件、会话/CSRF、优雅停机、h2 预留 |
| crates/nebula/src/template.rs / webdic.rs | 上下文转义、raw 过滤器、CSP nonce |
| crates/nebula/src/builtins/* | 新标准库；旧 API 标注弃用；所有路径/网络/进程走能力 |
| 新 crates/nebula-lsp | LSP/DAP/REPL/fmt/lint 共享 frontend |
| 新 crates/nebula-audit | 依赖/权限/签名/漏洞清单 |
| crates/nebula-pkg | 签名、lock 哈希、权限展示、可复现归档 |

**关键设计约束**：

- 不让 VM 直接依赖 std::fs/网络；统一经 capability/io 层，便于测试与子进程代理。
- 错误对象与诊断共用位置模型（文件/行/列/长度），避免两套行号。
- 配额/取消/能力上下文放在 ExecCtx，随调用/线程/子执行继承；不放在全局变量。
- 新语法尽量只在表达式子语言，减少布局歧义；每个新块关键字先做冲突扫描（现有变量/函数名）。

---

## 12. 每特性验收清单

每个特性合并前必须回答：

1. RFC：动机、语法、语义、边界、反例、兼容性影响。
2. 语法：EBNF 更新；parser 正/反测试；错误恢复行为。
3. 语义：解释器与（如启用）JIT 行为一致；字节码版本更新。
4. 诊断：至少 1 个稳定码；位置准确；提示含修复建议。
5. 测试：单元 + 集成 + 回归；失败路径与超时/取消路径。
6. 工具：fmt 能格式化；LSP 能补全/跳转（如适用）；文档示例可运行。
7. 性能：基准对比；无意外分配/复制；大输入不退化。
8. 兼容：旧模式行为不变；迁移说明；缓存失效正确。
9. 安全：能力检查、输入上限、错误不泄露敏感信息；滥用案例测试。
10. 文档：内置函数文档、教程、诊断码页面、变更日志。

---

## 13. 风险与对策

| 风险 | 表现 | 对策 |
| --- | --- | --- |
| 语法膨胀 | 关键字越来越多，布局歧义 | 新能力优先库函数/表达式；关键字需 RFC 与冲突扫描 |
| 两套语义长期并存 | $计算$ 与 [...] 继续分叉 | 阶段 1 必须统一；旧语义只保留一个版本周期 |
| 性能回退 | fuel/取消/能力检查拖慢热路径 | 检查点批量化；编译期消除；基准门槛 |
| 安全回归 | 新 API 绕过能力层 | 统一入口 + lint + 渗透测试 + fuzz；禁止直接 std::fs |
| 生态分裂 | 新版本库不能在旧引擎跑 | 语言版本声明 + 包最低版本 + 迁移工具 |
| 过度设计 | 类型/并发/模式一次做太重 | 渐进类型、先 MVP、每阶段可发布 |
| 工具链成本 | LSP/DAP 维护量大 | 共享 frontend；先诊断/补全，后调试器 |
| 执行器隔离复杂 | IPC/权限/性能 | 先子进程 JSON IPC，WASM 后置；保留同进程兼容开关（仅开发） |

---

## 14. 待决策问题

1. 字符串是否只允许在 [...]，还是也允许函数参数位置直接写？建议只 [...]，参数用变量。
2. $计算$ 统一后是否保留 $计算旧$ 永久，还是 2 个版本后移除？建议保留到 3.0。
3. 溢出默认报错是否会让现有业务大面积失败？需要统计 pkg 中算术使用，再定兼容开关默认值。
4. 类型系统做到「边界检查」还是「严格模式编译期检查」？建议先边界，严格模式后续。
5. 并发模型选 OS 线程池还是 async？建议线程池 + 协作取消，避免彩色函数污染。
6. 执行器默认子进程的兼容性/性能代价？先对不可信词库默认隔离，可信库可同进程。
7. TLS 用 rustls 还是 native-tls？服务端建议 rustls，客户端保留系统证书选项。
8. 包签名信任根：内置发布者密钥、TOFU、还是企业 CA？需要产品决策。
9. 能力粒度：按函数名还是按资源？建议资源级（路径/域名/程序），函数名只做兼容层。
10. 旧 API（如 $访问$ 默认跳转、旧 cookie 默认）弃用期限？建议 2 个 minor + 迁移工具。

---

## 15. 结论

Nebula 的下一阶段不应继续「加内置函数」，而应补五块地基：

1. **可组合的表达**：字符串、统一表达式、错误、函数值、类型标注，让业务代码不必靠拼接和约定。
2. **可依赖的标准库**：TLS、数据库绑定/事务、密码学、日志、配置、进程与文件原子操作，让生产接入不需要外挂。
3. **可诊断的工具链**：LSP、fmt、lint、DAP、测试/覆盖率，让大词库可维护。
4. **可治理的运行时**：配额、取消、能力模型、隔离、审计，让宿主敢运行不可信词库。
5. **可演进的兼容**：版本门控、弃用周期、迁移工具、签名与可复现，让生态不被一次升级撕裂。

建议以阶段 0 的「诊断框架 + 配额 + 对象 guard + 包哈希」为起点，阶段 1 完成语言与标准库最小闭环，阶段 2 达到可上线，阶段 3 再做隔离与生态。每阶段都以现有 442 个测试全绿和一次安全回归为门槛；任何新特性没有诊断码、没有失败路径测试、没有工具支持，不进入主线。

---

## 附录 A：与本次审计的对应关系

| 审计问题 | 本设计对应 |
| --- | --- |
| 沙箱默认关闭、guard 覆盖不全 | R3 能力模型 + 对象方法统一拦截 |
| 执行器可自关沙箱/派生不继承 | R4 子进程隔离 + 能力上下文继承 |
| 面板无鉴权/默认监听 0.0.0.0 | W8 治理 + 启动默认回环 + 认证中间件 |
| 路由穿越/ZIP 盘符 | S13 原子文件/路径规范化 + S15 归档限制 |
| 响应头 CRLF/只留 Content-Type | 6.1 响应模型 + 6.2 上下文转义 |
| WS 无 Origin/连接无上限 | 6.4 WS 治理 + R1 配额 |
| 线程变量进程级共享 | L13 任务上下文 + R7 多租户 |
| 递归/导入循环爆栈 | L8 可配深度 + L9 循环引入诊断 |
| 扩展 DLL 自动加载 | R5 签名/隔离 + 默认不加载 |
| 密码校验空 hash | S6 Argon2id + 参数下限 |
| 时间格式 panic/数值溢出 | L5 数值语义 + 统一错误模型 |

---

## 16. 2026-10-29 多智能体实施追加

本节汇总本轮并行工作树的合并结果；细节仍以各章节和对应文档为准。主工作树全量：122 个测试目标 / 1016 passed / 0 failed（`dap-full2.log`，`NEBULA_EXIT=0`）；此前 cargo 退出码非 0 是并行编译导致的构建产物损坏，清理 `target-check` 后用 `-j 2` 重建即恢复。

| 项 | 状态 | 关键实现 | 已知边界 |
| --- | --- | --- | --- |
| C1 启动配置校验 | 已合并 `5090048` | `config::validate_startup_with`，缺失跳过，严格模式启动失败 | 非法规则报错；不做热加载 |
| J1 JSON Schema | 已合并 `3d513ba` | `jsonschema.rs`，type/required/properties/items/pattern/enum/const/oneOf 等；未知关键字拒绝；26 单测 + 7 集成 | 不支持 $ref/format/依赖关键字 |
| H4 受信代理 | 已合并 `25b81de` | `TRUST_PROXY` + 受信 CIDR + XFF 右到左 + ConnGuard 重绑；httpd 24 + conn_limit 4 | 默认不信任任何转发头；DNS rebinding 仍在 |
| H1 流式 multipart | 已合并 `d0659f1` + `8ab724c` | 定长与 chunked 流式解析、请求级临时目录、`$上传*$` 内置；multipart 5 + chunked_multipart 6 | 流式路径绕过服务器正文上限，只受 `MULTIPART_MAX_BYTES`；临时文件仅请求期间存在 |
| L10 返回类型 | 已合并 `3461ed3` | `=> 类型`，普通/公开/函数值/类方法运行时校验，NEB0056；return_types 12 | 构造器、原生 fn_map、回调未校验；函数值错误用调用点名称 |
| T4.0/T4.1 DAP | 已合并 `9ff65bb`/`cdc7bcb` | 内部调试面 + stdio DAP：断点、暂停/继续、单步、线程/栈；dap_stdio 3 | 条件断点未做；仅 stdio，无鉴权；导入模块断点不校验 |
| T4.2 DAP 变量/求值 | 已合并 `4e2f1d1` | `debug_vars.rs` 作用域快照（局部/参数/全局沿链合并）、敏感字段脱敏、分页/深度上限；受限 evaluate 只允许 `[...]`/`%path%`，燃料 10 万、200ms；debug_vars 单测 2 + dap_stdio 5 | 快照非实时；`m:{...}` 以 JSON 文本显示；evaluate 不能调用 `$函数$` 或赋值 |
| H3 停机钩子 | 已合并 `6f79966` | `shutdown::register/run_all`、优先级、单钩子超时、信号安装；数据库/全局库/调度器/日志/审计/临时目录/扩展钩子；shutdown_hooks 8 + shutdown 2 | Windows 仅控制台事件；不保证强杀进程时执行 |
| G1 原生方法守卫 | 已合并 `ef04455` | 7 个注入类的 38 个方法 + 构造统一 `guard_native`，未知方法 fail-closed；native_class_guard 2 | 匿名 `DicClass`（SQLite/HTTP/JSON/文件/加密等）仍靠函数级 `guard_call` |
| R3 能力策略切片 1 | 已合并 `895daca` | 26 类资源能力、清单/宿主/租户层取交集、路径/主机/名称匹配、执行器子策略只能收窄；capability 8 | 仅接内置函数与原生方法；HTTP/模板/定时/插件入口未接；网络无端口/协议维度；无安装授权提示 |
| X1 阶段 1 示例 | 已合并 `0fd6b0a` | login/order/admin 三例 + stage1_examples 5；README 记录 LOC；lint 0 error/8 warning | login 未演示 L7：HTTP 上下文 `$引用` 后 `$%var% args$` 会被当类派发报「非Class」，待修 |
| T9 文档漂移 | 已合并 `5477897` | `funcs::entries` + `doccheck` + `nebula-cli doc --check/--index`；doc_cli 12 | 只检查内置函数文档，不检查语法章节 |
| A1 远端审计 | 已合并 `3c3706b` | `audit::set_remote`，NDJSON 批量 ≤100 行/256 KiB，at-most-once，不跟随重定向；audit_remote 1 | 远端故障只丢批次，不做重放；本地链仍是权威 |
| Z1 ZIP 限额 | 已合并 `2cc5b2e` | `ZIP_MAX_*` 条目/单条/累计上限，半成品清理，ZIP64 ≥4 GiB；zip_limits 1 | 不解压 tar.gz；不保留可执行位 |
| W1/W4 WS 取消 | 已合并 `b86b3fe` | `WsInbox` 关闭/取消 Condvar，等待与请求可被取消；ws_cancel 9 + ws 17 | 取消是协作式，已进入驱动的调用不可中断 |
| F1 fuzz 基线 | 已合并 `b6ce279` | `fuzz/` 目标与文档 | 只做 nightly fuzz，不接 CI |
| R1 累计内存 | 已合并 `10d4bdb` | `MAX_MEMORY_BYTES` opt-in，`Quota::with_max_memory`，`$内存用量$`/`$内存上限$`；memory_quota 7 | 只统计经 `limits` 的分配，不追踪释放，非 RSS；线程各自窗口 |
| S4 SQLite 池 | 已合并 `2ad8599` | 句柄表只在查找时锁；每库 8 连接/空闲 60s/等待 5s；事务固定连接、嵌套保存点；db_pool 7 | MySQL 未池化；`:内存:` 单连接 |
| S4 `事务:` 块 | 已合并 `dc2c706`，测试修 `60acd55` | `事务:`/`提交:`/`回滚 错误:` 语法，自动 begin/commit/rollback，提前返回或报错回滚，嵌套走保存点；db_tx_block 7 | 只支持单个 `%连接%`；块内手工事务仍可能破坏原子性 |
| R4 执行器隔离 | 已合并 `af2d354` | `nebula-worker` 子进程 + `--nebula-internal=exec-worker`，一行 JSON 请求/响应，请求 8 MiB、输出 1 MiB，超时杀进程树；`设置隔离`/`隔离状态`；executor_isolation 6 | 只支持独立模式与标量变量；无池、变量表为空、无文件/网络代理 |
| W7 permessage-deflate | 已合并 `4629ba2` | 仅 `WS_DEFLATE=true` 且路由允许时协商；RSV1 校验、解压上限/32x 比例、256 字节阈值；ws_deflate 9 | 默认关闭；不支持上下文接管/自定义窗口；压缩在内存完成 |
| H5 静态流式/多段 | 已合并 `a08f862` | `static_meta/open_static` 只 stat；写响应时 seek+流式发送；≤8 段 multipart/byteranges；HEAD/304 不打开文件；static_stream 7 | 多段最多 8 段，总长 >2× 回退 200；预压缩多段回退 200；仍无目录索引 |
| L14 文本块去缩进 | 已合并 `b1bbb36` | 开引号 `!` 去公共缩进、`r` 显式原文、`!r` 组合；`\!`/`\r` 转义；去缩进→插值；text_block 14 | 空格与 tab 按字节比较，混用可能不去缩进；旧分隔符以 !/r 开头需转义 |
| T10 性能基准 | 已合并 `b0878e0` | 离线无 criterion，用 std::time 的 4 个 harness=false bench（词库构建/派发/JSON/静态）；`cargo bench --no-run` 通过；perf_budget 默认 ignored | 只用 bench profile；无 CI 基线回归；T10 文档编号为 12（11 已被文档检查占用） |

第四轮已合并：S4 `事务:` 块（`dc2c706`）、H1 chunked multipart 流式（`8ab724c`）、R4 执行器子进程隔离（`af2d354`）、T4.2 DAP 变量视图与受限求值（`4e2f1d1`）。后续：L11 模式匹配、L12 接口/静态/属性、L13 任务/取消/通道，以及 R5/R7/R8 的扩展隔离、多租户与热重载切片。

## 附录 B：最小示例（目标形态）

~~~nebula
//@语言版本 2.1

类型 订单 = { 编号: 文本, 金额: 十进制, 状态: 文本 }

[函数]创建订单(用户: 文本, 金额: 十进制) -> 订单:
  try:
    编号:[ $随机ID$ ]
    $执行 %数据库% "insert into orders(id,user,amount,status) values(?,?,?,?)" [%编号%, %用户%, %金额%, "待支付"] $
    $返回 { "编号": %编号%, "金额": %金额%, "状态": "待支付" }$
  否则 错误:
    $日志.错误 "创建订单失败" { "user": %用户%, "err": %错误.信息% }$
    $抛出 "业务" "创建订单失败" %错误%$
  finally:
    $日志.调试 "创建订单结束"$

[接口]支付网关:
  支付(订单: 订单) -> 布尔

[函数]处理(网关: 支付网关, 订单: 订单):
  如果: [ %订单.金额% > 0d ]
    $返回 %网关.支付(%订单%)$
  否则:
    $抛出 "业务" "金额必须大于 0"$
~~~

这个示例用到的能力分别来自：L1/L3/L5/L6/L9/L10、S3/S6/S8、R1/R3。它也是阶段 1 的验收样例。

