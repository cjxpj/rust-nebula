# 飞书机器人

回调 → 签名 / 解密校验 → 执行用户词库 → 回复。

- 版本：0.3.20
- 适配版本：3（引擎词库 API 代次；不一致会提示更新库或引擎）
- 地址：`github.com/cjxpj/rust-nebula/cloud-pkg/飞书机器人`

## 引入

```n
$引入 飞书机器人$
```

`[广播函数]服务器启动 服务器` 直接从参数取 `%服务器%`，按 `访问路径` 注册 `POST /<访问路径>`，并登记面板事件。

## 配置

`private/system/config/飞书.yaml`：

```yaml
启用: true
词库: private/bot/feishu
访问路径: feishu-bot
APPID: cli_xxx
密钥: xxx
加密密钥: ""    # Encrypt Key，留空表示事件未加密
验证令牌: ""    # Verification Token，留空不校验
```

后台请求地址填 `http(s)://你的域名/<访问路径>`，订阅「接收消息」事件。

## 回调校验

- `url_verification`：返回 `{"challenge": ...}`，配置了 `验证令牌` 时先校验 token。
- `加密密钥` 非空时：校验 `x-lark-signature`（sha256(timestamp + nonce + key + body)），再用 AES-CBC 解密 `encrypt`。
- 已见过的 `event_id` 记入模块状态表，重复投递不再执行。

## 用户词库变量

```n
%来源%      // 群聊 / 私聊
%群号%      // 群 chat_id，私聊为 0
%QQ%        // 发送者 open_id
%昵称%
%主人%      // admin.txt 中的 open_id，否则 null
%MsgId% %MessageID%
```

`admin.txt` 放在词库目录，管理员 open_id 用 `,` 分隔。消息正文支持文本、@、图片（转成 `[img=...]` 标记）。

## 主动发送

分发链路用 `$创建执行 独立$` 跑账号词库，用装饰器把 `用户端` 里带 `@$机器人函数$` 的函数指针收进 `f`，再 `$执.注入函数指针 %f%$` 整表注入：直接按裸名调用，不用建实例；文本可含空格。

```n
$群单发 chat_id 文本$
$私聊 open_id 文本$
$回复 消息ID 文本$
$上传图片 图片数据$
$发送图片 chat_id image_key$
$私聊图片 open_id image_key$
$撤回 消息ID$
$表情回复 消息ID THUMBSUP$
$获取群信息 chat_id$
$获取群成员列表 chat_id$
$图片 消息ID file_key$
```

`$设置账号 <APPID>$` 可切换租户。`tenant_access_token` 由本库按配置缓存到模块状态表。

需要显式实例（固定 APPID / 脱离分发）时再用类 `飞书`：`飞:new $飞书$` 后 `$飞.群单发 …$`，方法签名与上面一致。

## 面板事件

| 事件 | 说明 |
| --- | --- |
| `feishu_status` | 启用、路径、词库、凭据 / 加密 / 验证令牌是否配置 |
| `feishu_bot_send` | 面板主动发送文本或图片 |
| `feishu_sandbox_run` | 合成消息执行词库，返回沙箱记录 |

## 数据目录

```text
private/bot/feishu/                    # 用户词库目录
private/system/config/飞书.yaml        # 飞书库配置
资源/飞书默认词库.n                    # 默认词库模板：启用后、词库 dic 文件夹不存在时自动释放
```

## 子包 / 模块

| 路径 | 说明 |
| --- | --- |
| `配置/main.n` | 数据根、配置读取、默认词库目录 |
| `入口/网络回调.n` | 独立执行入口：验签、解密、去重、异步分发 |
| `入口/事件.n` | 独立执行入口：解析飞书消息、执行词库、按群聊 / 私聊回复 |
| `用户端/main.n` | 类 `飞书` 的发送与查询接口 |
| `状态.n` | 共享模块：调试日志与状态表（库根自动并入，入口文件按 `$引入 状态$` 使用） |
| `入口/面板.n` | 独立执行入口：面板事件 |
