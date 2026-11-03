# 会话、CSRF 与登录限速

Nebula 内置一套无服务端状态的会话方案：会话值放在 HMAC-SHA256 签名的 Cookie 里，服务端不保存 session id。适合单机或共享同一密钥的多实例部署；需要主动吊销、跨设备会话列表时，应自行落库。

## 一、配置密钥

会话签名密钥从 `crates/nebula/src/settings.rs` 读取：

| 常量 | 说明 |
| --- | --- |
| `SESSION_KEY` | 当前密钥，至少 32 个字符；`None` 时每个进程随机生成，重启后旧会话全部失效 |
| `SESSION_KEY_OLD` | 只用于验证的旧密钥；轮换时把旧密钥放这里，过渡期结束后删除 |

```rust
pub const SESSION_KEY: Option<&str> = Some("请换成至少32字符的随机串_xxxxxxxx");
```

修改后重新编译并重启生效；密钥不足 32 字符时，`$设置会话$` / `$读取会话$` 会报错，而不是静默降级。

## 二、会话函数

| 写法 | 说明 |
| --- | --- |
| `$设置会话 nebula_session alice$` | 写入签名会话，默认有效期 24 小时；第 3 个参数是秒数 |
| `$轮换会话 nebula_session alice 3600$` | 与 `$设置会话$` 相同，语义上用于登录成功后更换会话（防会话固定） |
| `$读取会话$` / `$读取会话 名称$` | 验签并检查过期；无效或缺失返回空串 |
| `$删除会话$` / `$删除会话 名称$` | 写入 `Max-Age=-1`，浏览器立即删除 |

默认 Cookie 名是 ASCII 的 `nebula_session`（RFC 6265 的 cookie-name 只允许 ASCII token，中文名会被浏览器丢弃）。Cookie 默认属性：`Path=/; HttpOnly; SameSite=Lax`，TLS 请求自动加 `Secure`。

```n
[f]main
$设置会话 nebula_session %用户% 86400$
$设置头部 Location /home$
响应状态:302
```

登录成功后应调用 `$轮换会话$`，不要复用登录前的会话值。

## 三、CSRF

### 1. 生成令牌

```n
$CSRF令牌$
```

- 只能在 HTTP 请求处理中调用；没有请求上下文时报错；
- 首次调用生成随机令牌，写入签名 Cookie `__csrf`，并在同一请求内缓存，重复调用返回同一个值；
- 页面里通常放进隐藏字段或 `<meta>`：

```html
<input type="hidden" name="_csrf" value="<?n $CSRF令牌$ ?>">
```

### 2. 校验

| 写法 | 说明 |
| --- | --- |
| `$CSRF校验 令牌$` | 令牌与 `__csrf` Cookie 是否一致，返回 `true` / `false` |
| `$CSRF校验请求$` | 从 `X-CSRF-Token` 头或表单 `_csrf` / `csrf_token` 取值并校验 |

### 3. 自动拦截

HTTP 服务器在进入路由前自动执行 `session::csrf_guard`：

- `GET` / `HEAD` / `OPTIONS` / `TRACE` 不校验；
- 带 `Authorization: Bearer ...` 的 API 请求豁免（无 Cookie 凭据，不受 CSRF 影响）；
- 请求带了 `__csrf` Cookie：必须提供匹配的 `X-CSRF-Token` 头或表单字段，否则返回 403 `CSRF 校验失败：...`；
- 请求没有 `__csrf` Cookie 但带了会话 Cookie（默认 `nebula_session`）：同样返回 403，避免已登录用户被跨站表单借用会话；
- 两者都没有的旧接口保持兼容，不做拦截；
- `settings.rs` 的 `DISABLE_CSRF` 设为 `true` 可全局关闭（仅建议测试或已有其他防护时使用）。

### 4. 表单示例

```n
[f]main
令牌:$CSRF令牌$
```

```html
<form method="post" action="/save">
  <input type="hidden" name="_csrf" value="<?n $CSRF令牌$ ?>">
  <input name="标题">
  <button>保存</button>
</form>
```

前端 `fetch` 场景把令牌放进请求头：

```js
fetch('/save', {
  method: 'POST',
  headers: { 'X-CSRF-Token': document.querySelector('meta[name=csrf]').content },
  body: new URLSearchParams({ 标题: 'x' }),
});
```

## 四、Cookie 读取与设置

| 写法 | 说明 |
| --- | --- |
| `$cookie 名称$` / `$cookie 名称 默认值$` | 读当前请求的 Cookie，名称区分大小写 |
| `$设置cookie 名称 值 [有效期秒] [路径] [HttpOnly] [SameSite] [Secure]$` | 写 Set-Cookie，同名覆盖 |

`$设置cookie$` 默认 `HttpOnly=true`、`SameSite=Lax`、`Path=/`，TLS 请求自动 `Secure`：

```n
$设置cookie 主题 dark 2592000$
$设置cookie 偏好 compact 0 / true Strict auto$
```

- 第 5 参传 `false` 可显式关闭 HttpOnly（仅在前端必须读取时使用）；
- 第 6 参只接受 `Lax` / `Strict` / `None`；`None` 必须同时 `Secure=true`；
- 第 7 参传 `true/false` 强制开关 Secure，传 `auto` 或省略按当前请求是否 TLS 决定。

## 五、登录失败限速

| 写法 | 说明 |
| --- | --- |
| `$登录检查 账号 [最多失败次数] [窗口秒]$` | 可用返回空串；锁定中返回「请 N 秒后重试」 |
| `$登录失败 账号 [最多失败次数]$` | 记录一次失败；达到上限返回剩余锁定秒数，否则 `0` |
| `$登录成功 账号$` | 清除该账号的失败记录 |

默认同一 IP + 账号在 300 秒内失败 5 次后锁定 300 秒。IP 取自当前请求的 `remote_addr`，非 HTTP 环境记为 `local`。

```n
[f]main
限制:$登录检查 %账号%$
如果:[%限制% != ""]
    响应状态:429
    %限制%
    返回
如果尾
密码:$post 密码$
如果:[$密码校验 %密码% %哈希%$]
    $登录失败 %账号%$
    响应状态:401
    账号或密码错误
    返回
如果尾
$登录成功 %账号%$
$轮换会话 nebula_session %账号% 86400$
响应状态:302
```

限速状态保存在当前进程内存中：重启清零，多进程 / 多实例不共享；需要跨实例限速时用 Redis 或数据库自行实现。

## 六、安全边界

- 会话是**签名**不是加密：客户端能看到会话内容，不要放密码、密钥等敏感数据；
- 没有服务端 session 表，无法单独吊销某个会话；轮换密钥会让全部旧会话失效；
- `SameSite=Lax` 是第二道防线，不替代 CSRF 校验；
- 登录限速只防在线暴力破解，不防已泄露密码的撞库；生产环境还应加验证码、MFA、异常登录告警；
- 反向代理若把 `X-Forwarded-Proto` 转成 HTTP，`Secure` 自动判定会失效；TLS 终止在代理时，应显式传 `Secure=true`。
