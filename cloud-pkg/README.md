# 云端库（各自独立仓库）

云端库不随引擎打包，每个库一个独立仓库：`github.com/cjxpj/nebula-<ASCII 短名>`。GitHub 仓库名不支持中文，中文库名使用英文短名：

| 库名 | 仓库 |
| --- | --- |
| ffmpeg | `github.com/cjxpj/nebula-ffmpeg` |
| Ngrok | `github.com/cjxpj/nebula-Ngrok` |
| openai | `github.com/cjxpj/nebula-openai` |
| P2P | `github.com/cjxpj/nebula-P2P` |
| AI协作 | `github.com/cjxpj/nebula-ai` |
| discord机器人 | `github.com/cjxpj/nebula-discord` |
| QQ官方机器人 | `github.com/cjxpj/nebula-qq` |
| Secluded机器人 | `github.com/cjxpj/nebula-secluded` |
| 云湖机器人 | `github.com/cjxpj/nebula-yunhu` |
| 海龟绘图 | `github.com/cjxpj/nebula-turtle` |
| 炫酷文字 | `github.com/cjxpj/nebula-text-art` |
| 飞书机器人 | `github.com/cjxpj/nebula-feishu` |

本目录存放各云端库的源码工作副本，用于开发和测试；发布时同步到各自的独立仓库。

## 总目录与索引

- 主仓根部的 `pkg-index.json` 是云库总目录：键为库名，值为仓库地址与展示元信息（`address` / `title` / `author` / `version` / `desc` / `icon` / `adapt` / `docs`）。
- 运行时把总目录拉取到数据目录 `private/库索引.json` 缓存：启动器在启动成功前检索索引，启动词库及其依赖引用到的库本地缺失时按地址自动下载；面板「库管理」的云库列表、文档与自动更新也统一读取这份索引。
- 本地已有但索引没有的库，在 `$引入` 或启动扫描时按 `nebula.ini` 的 `地址` 自动补录进索引。

## 目录约定

- 每个库一个平铺子目录，目录名即库名，里面必须有 `main.n` 和 `nebula.ini`。
- `nebula.ini` 的 `地址` 写成对应独立仓库地址（见上表，例如 `github.com/cjxpj/nebula-ai`）——不要写主仓路径，否则面板会把下载来的库误标成「内置」（内置判定是精确匹配 `github.com/cjxpj/rust-nebula/<库名>`）。
- 库文档放在各自仓库的 `文档库/` 下，面板按索引里的仓库地址读取原始文件。

## 加库 / 改库流程

1. 把库目录放进本目录，确认 `nebula.ini` 的 `名称` / `版本` / `描述` / `地址` 完整。
2. 更新该库的 `版本`，否则已安装的用户不会重新释放。
3. 同步更新主仓根 `pkg-index.json` 对应条目（地址、版本、描述等）。
4. 前端面板改动时执行 `npm run build:panel`（构建前先移走管理面板库里的 `public/`）。
