# SQLite

```n
连接:$打开sqlite database/data.db$      // 文件记得用 .db 后缀
连接:$打开sqlite :内存:$                // 文件为空或 :内存: 表示内存库
```

`$打开sqlite$` 返回连接对象，后续通过 `$对象.方法$` 操作；打开失败返回第 2 个参数（默认值）。统一接口 `$打开数据库$` / `$查询$` / `$执行$` 见 [28-数据库查询](28-数据库查询.md)。

## 连接对象方法

```n
$连接.写 表单 键 值$
$连接.读$ / $连接.读 表单$ / $连接.读 表单 键 默认值$
$连接.执行 CREATE TABLE IF NOT EXISTS users (name TEXT NOT NULL, email TEXT NOT NULL UNIQUE)$
$连接.执行 INSERT INTO users (name, email) VALUES (?, ?) 甲 a@b.c$
$连接.执行 SELECT name, email FROM users$
$连接.删除文件 键$ / $连接.删除文件夹 键$
$连接.关闭$
```

`$连接.执行$` 返回 JSON，结构同 MySQL。

## 快捷读写

```n
$读sqlite database/data.db 键 默认值$
$读sqlite database/data.db$            // 全部键
$写sqlite database/data.db 键 值$
```

## 数据库浏览

```n
表:$数据库表 database/data.db$
果:$数据库查询 database/data.db SELECT * FROM fs_files LIMIT 20$
$数据库改格 database/data.db fs_files value 新值 3$
```

查询返回 `{columns, rows, editable, table}`，写入返回 `{rows_affected, last_insert_id}`，SQL 出错返回 `{error}`；路径相对数据目录，绝对路径原样使用。
