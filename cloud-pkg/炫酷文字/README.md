# 炫酷文字

FIGlet / TOIlet 字符画库：把一行文本渲染成多行艺术字。原始字体文件（`.flf` / `.tlf`）放在 `资源/`，由词库运行时解析，引擎不再内置 `炫酷文字` 函数。

- 版本：1.0.0
- 地址：`github.com/cjxpj/rust-nebula/cloud-pkg/炫酷文字`
- 依赖：无

## 引入

```n
$引入 炫酷文字$
```

函数统一写 `$炫酷文字.渲染$`。

## 快速开始

```n
$引入 炫酷文字$

[f]main
$炫酷文字.渲染 CJXPJ$
$炫酷文字.渲染 CJXPJ slant$
$炫酷文字.渲染 CJXPJ mono12$
$炫酷文字.渲染 CJXPJ wideterm$
```

参数：`渲染 <文本> [字体]`，字体省略时用 `standard`；可选 `standard` / `small` / `big` / `slant` / `future` / `mono9` / `mono12` / `smblock` / `wideterm`；字体不存在会报可捕获的「字体不存在」错误。文本按单行处理，ASCII 之外的字符用 `?` 字形代替。

## 字形来源

`资源/` 下直接放 FIGlet 官方字体 `standard` / `small` / `big` / `slant`（作者 Glenn Chappell、Ian Chai 等，允许在保留署名注释的前提下修改与分发）和 TOIlet 官方字体 `future` / `mono9` / `mono12` / `smblock` / `wideterm`（作者 Sam Hocevar，WTFPL v2）。`mono9` / `mono12` 原为 zip 包，已解出并只保留 ASCII 基础字形以控制体积。
