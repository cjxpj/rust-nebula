# doc_get

面板 WebSocket 接口：读取单篇文档正文并转成 HTML，返回 `{content, path, title, group, mtime}`。转换走 `$MD转HTML$`（GitHub 风格）：表格、任务清单与原生 HTML 排版（如 `<p align="center">`、`<details>`）正常渲染，结果统一过白名单净化——脚本、事件属性、`style`/`id` 与 `javascript:` 等危险协议一律剥除，详见函数文档 `函数/文本/解析与转换.md` 的 Markdown 节。`mtime` 是当前文档文件的修改时间（Unix 秒），内存注入正文没有对应文件时为 `0`，前端在文档页顶部显示修改时间。正文来源按优先级：注入正文 > 额外路径 > 库文档（`扩展库/<库>/[<子目录>/]<文件>.md`）> 面板公共文档目录。面板 WebSocket 接口始终需要登录鉴权；公开文档页改用 HTTP GET `<文档路径>?type=get&doc=...` 获取，不经过 WebSocket。
