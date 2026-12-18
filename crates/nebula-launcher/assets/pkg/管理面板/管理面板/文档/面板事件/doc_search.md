# doc_search

面板 WebSocket 接口：按关键词搜索文档，返回 `{hits:[{path,title,snippet,index}]}`。带 `data.lib` 时只搜该库的文档。公开文档开启（`doc_public`）时允许未登录调用，否则需要鉴权。
