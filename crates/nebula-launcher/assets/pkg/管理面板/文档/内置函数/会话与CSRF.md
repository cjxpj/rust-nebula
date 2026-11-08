# 会话、CSRF 与登录限速

无服务端状态：会话值放在 HMAC-SHA256 签名的 Cookie 里，服务端不保存 session id。

## 一、配置密钥

| 常量 | 说明 |
| --- | --- |
| `SESSION_KEY` | 当前密钥，至少 32 个字符；`None` 时每个进程随机生成，重启后旧会话失效 |
| `SESSION_KEY_OLD` | 只用于验证的旧密钥，轮换过渡期使用 |

密钥不足 32 字符时 `$设置会话$` / `$读取会话$` 直接报错。

## 二、会话函数

| 写法 | 说明 |
| --- | --- |
| `$设置会话 nebula_session alice$` | 写入签名会话，第 3 参是有效期秒数，默认 24 小时 |
| `$轮换会话 nebula_session alice 3600$` | 同 `$设置会话$`，登录成功后用于防会话固定 |
| `$读取会话$` / `$读取会话 名称$` | 验签并检查过期；无效或缺失返回空串 |
| `$删除会话$` / `$删除会话 名称$` | 写入 `Max-Age=-1`，浏览器立即删除 |

默认 Cookie 名 `nebula_session`（只能 ASCII），属性 `Path=/; HttpOnly; SameSite=Lax`，TLS 请求自动加 `Secure`。

```n
[f]main
$设置会话 nebula_session %用户% 86400$
$设置头部 Location /home$
$响应状态 302$
```

## 三、CSRF

### 1. 生成令牌

```n
$CSRF令牌$
```

只能在 HTTP 请求处理中调用；首次生成随机令牌并写入签名 Cookie `__csrf`，同一请求内重复调用返回同一个值。

### 2. 校验

| 写法 | 说明 |
| --- | --- |
| `$CSRF校验 令牌$` | 与 `__csrf` Cookie 比对，返回 `true` / `false` |
| `$CSRF校验请求$` | 从 `X-CSRF-Token` 头或表单 `_csrf` / `csrf_token` 取值校验 |

### 3. 自动拦截

- `GET` / `HEAD` / `OPTIONS` / `TRACE` 不校验；带 `Authorization: Bearer ...` 的请求豁免。
- 有 `__csrf` Cookie 必须提供匹配的 `X-CSRF-Token` 或表单字段，只有会话 Cookie 也 403；两者都没有的旧接口不拦截。`DISABLE_CSRF = true` 可全局关闭。

### 4. 表单示例

```n
[f]main
令牌:$CSRF令牌$
```

```text
<input type="hidden" name="_csrf" value="<?n $CSRF令牌$ ?>">
```

前端 `fetch` 把令牌放进 `X-CSRF-Token` 请求头。

## 四、Cookie 读取与设置

| 写法 | 说明 |
| --- | --- |
| `$cookie 名称$` / `$cookie 名称 默认值$` | 读当前请求的 Cookie，名称区分大小写 |
| `$设置cookie 名称 值 [有效期秒] [路径] [HttpOnly] [SameSite] [Secure]$` | 写 Set-Cookie，同名覆盖 |

```n
$设置cookie 主题 dark 2592000$
$设置cookie 偏好 compact 0 / true Strict auto$
```

第 5 参 `false` 关闭 HttpOnly；第 6 参只接受 `Lax` / `Strict` / `None`（`None` 需 `Secure=true`）；第 7 参强制开关，`auto` 按是否 TLS 决定。

## 五、登录失败限速

`$登录检查 账号 [最多失败次数] [窗口秒]$` 可用返回空串、锁定中返回「请 N 秒后重试」；`$登录失败 账号 [最多失败次数]$` 记录失败并返回剩余锁定秒数（否则 `0`）；`$登录成功 账号$` 清除记录。

默认同一 IP + 账号在 300 秒内失败 5 次后锁定 300 秒；非 HTTP 环境 IP 记为 `local`。

```n
[f]main
限制:$登录检查 %账号%$
如果:%限制%!=
    $响应状态 429$
    %限制%
    返回
如果尾
密码:$post 密码$
如果:$密码校验 %密码% %哈希%$
    $登录失败 %账号%$
    $响应状态 401$
    账号或密码错误
    返回
如果尾
$登录成功 %账号%$
$轮换会话 nebula_session %账号% 86400$
$设置头部 Location /home$
$响应状态 302$
```

限速状态保存在进程内存：重启清零，多实例不共享。

## 六、安全边界

> 会话是**签名**不是加密，别放密码密钥；没有服务端 session 表，轮换密钥即全部旧会话失效；`SameSite=Lax` 不替代 CSRF；限速只防在线暴力破解。
