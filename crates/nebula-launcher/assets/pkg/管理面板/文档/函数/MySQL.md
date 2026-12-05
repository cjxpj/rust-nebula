# MySQL

```n
连接:$创建mysql app_user your-password db.example.com:3306$
连接:$创建mysql app_user your-password 10.0.0.8:3306 verify-full /etc/ssl/mysql-ca.pem$
```

`$创建mysql$` 创建即连接（失败报「MySQL连接失败」），后续通过 `$对象.方法$` 操作。地址支持 `host` / `host:端口` / `[IPv6]:端口`，端口默认 3306。

## TLS（默认开启）

默认 `verify-full`：加密 + 校验证书链 + 主机名；自签证书用第 5 参根证书（PEM/DER）。`verify-ca` 跳过主机名匹配，不推荐；`disabled` 为明文，由词库在第 4 参显式写 `disabled` 决定。

```n
连接:$创建mysql root devpass 127.0.0.1:3306 disabled$   // 仅开发环境
```

## 连接池（默认开启）

相同目标（主机 + 端口 + 账号 + 密码指纹 + TLS 模式 + 根证书）共用一个池，参数与 SQLite 共用 `DB_POOL_SIZE` / `DB_POOL_IDLE_MS` / `DB_POOL_ACQUIRE_MS`（默认不限活动连接、空闲 60 秒回收；只有把池大小设为有限值时，获取连接才最多等 5 秒）。关闭句柄时若仍在事务中先强制 `ROLLBACK`；关掉某目标最后一个句柄会一并关闭该目标的空闲连接。

## 连接对象方法

```n
$连接.PING$                                   // true / false
$连接.切换数据库 数据库名称$
$连接.查询 "SELECT * FROM 表"$
$连接.执行 "CREATE DATABASE 数据库名称"$
$连接.执行 数据库名称 "INSERT INTO 表 (name, data) VALUES (?, ?)" 值1 值2$
$连接.开始事务$ / $连接.提交事务$ / $连接.回滚事务$ / $连接.事务状态$
$连接.写 表单 键 值$                          // 需先切换数据库
$连接.读$ / $连接.读 表单$ / $连接.读 表单 键 默认值$
$连接.删除文件 键$ / $连接.删除文件夹 键$
$连接.关闭$                                   // true
```

`$连接.查询$` 返回「列表的映射」，`$连接.执行$` 返回 `{"影响行数": 整数, "最后插入ID": 整数}`；SQL 出错抛出类型为 `数据库` 的错误，可用 `try` 捕获。

参数绑定、事务块与错误分类和 SQLite 相同，见 [SQLite](SQLite.md)；MySQL 可用全限定表名 `app.user`。`$打开数据库$` 只用于 SQLite / [MongoDB](MongoDB.md)，连接对象的 `迁移` 方法只支持 SQLite。
