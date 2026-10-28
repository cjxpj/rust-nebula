# MySQL

`$创建mysql$` 返回「MySQL 连接对象」，创建时会立即连接（连接失败直接报「MySQL连接失败」），后续通过 `$对象.方法$` 操作。

> 也可用统一的 `$查询$` / `$执行$` 接口；MySQL 需先 `$连接.切换数据库 <库名>$` 或使用全限定表名。见 [28-数据库查询](28-数据库查询.md)。

```
连接:$创建mysql <账号> <密码> <地址[:端口]> [TLS模式] [根证书路径]$
连接:$创建mysql app_user your-password db.example.com:3306$
连接:$创建mysql app_user your-password 10.0.0.8:3306 verify-full /etc/ssl/mysql-ca.pem$
```

地址支持 `host`、`host:端口`、`[IPv6]:端口`，端口默认 3306。

## TLS（默认开启）

从 v0.2 起，`$创建mysql$` **默认 verify-full**：强制 TLS，校验证书链与主机名。自签证书用第 5 个参数指定根证书（PEM/DER）。

| TLS 模式 | 行为 |
| ---- | ---- |
| `verify-full`（默认，可省略） | 加密 + 校验证书链 + 校验主机名 |
| `verify-ca` | 加密 + 校验证书链，但跳过主机名匹配；仅用于证书 SAN 与连接地址不一致的旧部署，不推荐 |
| `disabled` | 明文连接；必须在 `settings.rs` 把 `MYSQL_ALLOW_PLAINTEXT` 设为 `true`，否则直接报错 |

```
// 仅开发环境：显式允许明文
// 先在 crates/nebula/src/settings.rs 把 MYSQL_ALLOW_PLAINTEXT 改为 true 并重新编译
连接:$创建mysql root devpass 127.0.0.1:3306 disabled$
```

> 服务端未启用 TLS、证书过期或主机名不匹配时会连接失败；不要用关闭校验来「修好」生产连接。

## 连接对象方法

| 方法 | 说明 |
| ---- | ---- |
| `$连接.PING$` | 检测连接，返回 `"true"` / `"false"` |
| `$连接.切换数据库 <数据库名称>$` | 切换默认库，后续写 / 读 / 删除操作使用该库 |
| `$连接.执行 <sql>$` | 执行 SQL，返回下方 JSON；带数据库名的 SQL 会自动记住该库 |
| `$连接.执行 <数据库名称> <sql> <绑定内容1> <绑定内容2>...$` | 参数依次绑定 SQL 中的 `?` 占位符 |
| `$连接.写 <表单> <键> <值>$` | 快捷读写，需先切换数据库或执行过带数据库名的 SQL |
| `$连接.读$` | 获取全部表单（JSON 数组） |
| `$连接.读 <表单>$` | 获取全部键（JSON 数组） |
| `$连接.读 <表单> <键>$` | 读取值 |
| `$连接.读 <表单> <键> <默认值>$` | 读取，不存在返回默认值 |
| `$连接.删除文件 <键>$` | 删除 `fs_files` 表中记录 |
| `$连接.删除文件夹 <键>$` | 删除 `fs_files` 表中记录 |
| `$连接.关闭$` | 关闭连接，返回 `"true"` |

```
sql::CREATE DATABASE 数据库名称;
$连接.执行 %sql%$

sql::INSERT INTO 表 (name, data) VALUES (?, ?)
$连接.执行 数据库名称 %sql% 绑定内容1 绑定内容2$
```

`$连接.执行$` 返回 JSON 结构（`data` 仅查询语句返回，为结果行数组；`rows_affected` / `last_insert_id` 仅非查询语句返回）：

```json
{
  "error": "",
  "last_insert_id": 0,
  "rows_affected": 1,
  "data": [{"列名":"值"}]
}
```
