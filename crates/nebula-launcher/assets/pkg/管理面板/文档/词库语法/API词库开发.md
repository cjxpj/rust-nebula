# API 词库开发

放在网站根目录（`public/` 等）下的 `.n`，被 HTTP 访问时执行 `[f]main`，读取 `GET` / `POST` 数据并输出响应体。

## 一、执行模型

启动词库的路由函数（默认 `start/main.n` 的 `[函数]路由处理`）命中 `.n` 时执行 `$执行词库文件 <网站根目录><访问路径> main$`；入口只有 `[f]main`，空行前是头部（`$引入`、赋值）、之后是词条，正文直接输出即响应体。`.wn` 走网页词库。

```n
输出:%版本%

[f]main
%输出%
```

## 二、读取请求数据

```n
名字:$get 名字 访客$              // 查询参数，默认值可省略
数据:$post 名字 访客$             // 表单 / JSON 体字段
全部:$get$                        // 省略键返回全部参数 JSON（$post$ 同）
名字:%get.名字%                   // 查询参数，等价 $get 名字$
数据:%post.名字%                  // 表单 / JSON 体字段，等价 $post 名字$
路径:%访问数据.path%              // 整个请求 JSON，嵌套写 %访问数据.post.键%
文件:%访问数据.postFile.file%     // 字段名 → 文件数组 {Name, Size, Data}
```

`%访问数据%` 另有 `type` / `queryParams` / `headers` / `ip`（`IP` 等价） / `host`；`Data` 是 base64，同名字段多文件时配 `$JSON长度$` / `$遍历$`。

## 三、设置响应

```n
$设置头部 Content-Type application/json;charset=UTF-8$    // 响应头
$响应状态 404$                                           // 状态码，默认 200
$设置头部 Location /home$                                // 跳转，需配 3xx
$设置cookie 会话 %值% 3600 / false Lax false$            // [有效期秒] [路径] [HttpOnly] [SameSite] [Secure]
```

`$设置cookie$` 可多次调用（同名覆盖；0 为会话 Cookie，路径默认 `/`，HttpOnly 默认 true、SameSite 默认 Lax）；`%输出类型%` 不生效。

## 四、示例

```n
$设置头部 Content-Type application/json;charset=UTF-8$
名字:$get 名字 访客$

[f]main
{"状态":"ok","名字":"%名字%"}
```

```n
$设置头部 Content-Type application/json;charset=UTF-8$

[f]main
列表:%访问数据.postFile.file%
结果:[]
遍历:序号,项=%列表%
    名称:%项.Name%
    字节:$获取上传字节 file %序号%$
    $写文件 public/上传/%名称% %字节%$
    片段:{"name":"%名称%"}
    结果:$JSON追加 %结果% %片段%$
结束
{"code":0,"files":%结果%}
```

上传用 `multipart/form-data`：`$获取上传字节 <字段名> [序号]$` 返回原始字节，要 base64 才用 `%...Data%` 配 `$B64解码$`；`$获取上传文件 <字段名> [序号]$` 返回 `{字段, 文件名, 大小, 路径, 数据}` 结构体，用 `%文件.文件名%` / `%文件.大小%` / `%文件.路径%` 读字段、`%文件.数据%` 取原始字节（可直接 `$写文件 %文件.数据%$`）；`%_请求数据_.xxx%` 取不到值。

## 五、跨域与另一套机制

服务器开启跨域后统一处理 CORS（含 OPTIONS 预检，允许 GET / POST / PUT / DELETE / OPTIONS）；`$创建服务器$` 创建的是独立 HTTP 词库服务器，以 URL 路径作触发词，与 `router.n` 的 `[f]main` 不同；`$get$` / `$post$` 只在 HTTP 访问时有效，机器人词库用 `%参数N%` / `%括号N%`。

## 六、注意事项

不写面向用户消息的内容；`[f]main` 独占一行、上方空一行（贴头部写会被并入），`//` 注释紧贴它。

## 七、前端类型契约

```bash
nebula-cli types --name 登录参数 '{账号:文本, 密码:文本, 记住:布尔?, 标签:[文本]}'
```

```text
export type 登录参数 = { 账号: string; 密码: string; 记住: boolean | null; 标签: Array<string>; };
```

不加 `--name` 只打印类型表达式；映射：`文本` / `字节` → `string`，`整数` / `浮点` / `时间` → `number`，`布尔` → `boolean`，`[T]` → `Array<T>`，`类型?` → `T | null`，`A|B` → `A | B`，`JSON` / `任意` → `any`，多值 → 元组；与 `$JSON模式$`、`=> 类型` 同源。
