# doc_search

面板 WebSocket 接口：按关键词搜索文档，返回 `{hits:[{path,title,snippet,index}]}`。带 `data.lib` 时只搜该库的文档。面板 WebSocket 接口始终需要登录鉴权；公开文档页改用 HTTP GET `<文档路径>?type=search&q=...` 获取，不经过 WebSocket。
