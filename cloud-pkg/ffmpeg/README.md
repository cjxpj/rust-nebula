# ffmpeg

FFmpeg 的词库封装。和 Python 的 `ffmpeg-python` 一个思路：词库负责拼参数，底层用 `$启动进程$` 以 **argv** 形式拉起 `ffmpeg` / `ffprobe`，不经 shell，不做字符串拼接注入。

- 版本：0.1.3
- 地址：`github.com/cjxpj/rust-nebula/cloud-pkg/ffmpeg`
- 依赖：系统已安装 `ffmpeg` 与 `ffprobe`（在 PATH 里，或用 `$ffmpeg.设置程序$` 指定完整路径）

## 和 dll 的关系

`ffmpeg-python` 本身并不加载 `avcodec` / `avformat` 动态库，它的 `_run.py` 最终就是 `subprocess.Popen([cmd, ...])`。本库同构：词库拼 argv，引擎的进程原语启动 `ffmpeg.exe`。

真正的 `av*` 动态库绑定需要 FFmpeg 开发包（头文件 + 导入库）并手写 C 扩展，运行期还要匹配 dll 大版本；本库不做这件事，换来的是零编译、跨平台、升级 ffmpeg 不用重编。

## 引入

```n
$引入 ffmpeg$
```

函数统一写 `$ffmpeg.函数$`。

## 快速开始

```n
$引入 ffmpeg$

[f]main
可:$ffmpeg.可用$
如果:%可%!=true
    $失败 "没找到 ffmpeg，请先安装或设置程序路径"$
    返回
如果尾
$ffmpeg.截图 video.mp4 cover.jpg 5$
信:$ffmpeg.媒体信息 video.mp4$
%信.duration%
$ffmpeg.裁剪 video.mp4 clip.mp4 00:00:10 30$
```

## 返回值

处理函数（转码 / 截取 / 截图 / …）返回 JSON 对象：

| 字段 | 说明 |
| --- | --- |
| `status` | `ok` / `error` |
| `error` | 失败原因（ffmpeg 的 stderr 原文） |
| `code` | ffmpeg 退出码 |
| `ok` | 是否成功（布尔） |
| `elapsed` | 耗时（毫秒） |
| `command` | 实际执行的参数数组 |
| `输出` | 输出文件绝对路径（成功时） |
| `大小` | 输出文件字节数（成功时） |

`$ffmpeg.封面$` 例外：成功直接返回图片字节，失败 `$失败$` 抛错。

## 配置

| 函数 | 说明 |
| --- | --- |
| `$ffmpeg.设置程序 路径$` | ffmpeg 可执行文件，空则回到 `ffmpeg` |
| `$ffmpeg.设置探测 路径$` | ffprobe 可执行文件，空则回到 `ffprobe` |
| `$ffmpeg.设置超时 毫秒$` | 默认超时，0 不限 |
| `$ffmpeg.配置$` | 返回 `{程序, 探测, 超时}` |
| `$ffmpeg.可用$` | 能否跑 `-version` |
| `$ffmpeg.版本$` | `-version` 原始输出（多行） |

## 路径

- 空值原样；以 `/` 开头或盘符开头视为绝对路径；其余按数据目录（`$租户目录$`）拼成绝对路径。
- 路径里尽量用 `/`；含空格时调用处要套双引号。
- 输出文件的父目录会自动创建（只识别 `/` 分隔）。

## 注意

- 沙箱启用时进程执行默认被拒绝，需 `$执行器.设置进程执行 true$`。
- 转码 / 拼接 / 动图默认重新编码；`去除音频` 用 `-c:v copy`。
- 处理大文件时给选项加 `超时`（毫秒），默认 0 不限。
