# 初始化

默认文件模板库。`start.n` 不需要引入本库：启动器在 `start.n` 执行完毕、数据目录确定后读取 `资源/默认`，处理默认文件。

- 版本：1.0.0
- 地址：`github.com/cjxpj/rust-nebula/初始化`

## 处理规则

- **首次初始化**（数据目录里没有核心 `private/`）：一次性生成全部默认文件。
- **已初始化**：只校验模板文件是否齐全，缺任何文件直接报错退出；不补写、不覆盖已有文件。
- 模板不含 `start.n`；缺省字体随引擎编译进二进制，不落盘。
- 启动器不扫描本库 `nebula.ini` 的启动标记，默认文件处理顺序固定。

## 模板

```text
资源/默认/
  private/system/config.yaml
  private/system/router.n
  private/system/terminal.n
  private/websocket/app.n
  private/websocket/server.n
  public/api.n
  public/index.n
  public/404.wn
  public/favicon.ico
```

## 配置子包

`main.n` 只做 `$引入 配置$`，路径与读取接口在 `配置/main.n`：

| 调用 | 说明 |
| --- | --- |
| `$根$` | 本库数据根 `private/初始化` |
| `$配置路径$` | 系统配置 `private/system/config.yaml` |
| `$配置项 <节> <键> [默认值]$` | 读 `<节>.<键>` |
| `$数据 <相对路径>$` | `private/初始化/<相对路径>` |
| `$资源 <相对路径>$` | `%库目录%/资源/<相对路径>` |
| `$默认文件$` | 模板根 `%库目录%/资源/默认` |
