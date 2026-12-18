# doc_get

面板 WebSocket 接口：读取单篇文档正文并转成 HTML，返回 `{content, path, title, group, rev}`。正文来源按优先级：注入正文 > 额外路径 > 库文档（`扩展库/<库>/[<子目录>/]<文件>.md`）> 面板公共文档目录。公开文档开启（`doc_public`）时允许未登录调用，否则需要鉴权。
