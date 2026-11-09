# 扩展部署

扩展部署：FFmpeg / Silk V3 组件下载、解压、安装与卸载，自带面板菜单与事件监听。

- 版本：1.0.0
- 地址：`github.com/cjxpj/rust-nebula/扩展部署`

## 引入

```n
$引入 扩展部署$
```

`[广播函数]服务器启动` 通过 `$new 事件$` 监听安装事件，并向 `管理面板` 导航登记菜单项：

```json
{"id":"extension-deploy","title":"扩展部署","icon":"Setting","order":3,"group":"设置"}
```

## 安装位置

```text
private/extensions/ffmpeg/    # FFmpeg（bin/ffmpeg.exe）
private/extensions/silk_v3/   # Silk V3（silk_v3_encoder.exe）
private/tmp/                  # 下载中转的 zip
```

当前仅支持 Windows。

## 公开接口

| 调用 | 说明 |
| --- | --- |
| `$组件状态$` | 返回 `{"ffmpeg":bool,"silk_v3":bool,"host":{"os":"windows"}}` |
| `$安装组件 <JSON>$` | 参数 `{"component":"ffmpeg"}` 或 `silk_v3`，返回 `{"status":"ok","task_id":"..."}` |
| `$安装进度 <JSON>$` | 参数 `{"task_id":"..."}`，返回任务状态 |
| `$取消安装 <JSON>$` | 把任务标记为 `cancelled` |
| `$卸载组件 <JSON>$` | 删除对应组件目录 |

同一组件已有 `running` 任务时，`安装组件` 直接返回该任务 ID。任务状态：`running` / `completed` / `failed` / `cancelled`，带 `progress`、`output`、`error`。

## 事件

| 事件 | 说明 |
| --- | --- |
| `get_install_status` | 同 `组件状态` |
| `install_ffmpeg` | 安装 FFmpeg |
| `install_silk_v3` | 安装 Silk V3 |
| `install_progress` | 查询任务进度 |
| `install_cancel` | 取消任务 |
| `uninstall` | 卸载组件 |

事件数据通常是 JSON，也兼容直接传字符串参数。任务表保存在系统变量 `扩展部署任务表`，跨事件与后台线程可见。

## 数据目录

```text
private/extensions/   # 组件安装目录
private/tmp/          # 下载临时文件
```
