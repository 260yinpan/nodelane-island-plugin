# NodeSeek 站内会话与公开订阅

随包文件为 `island/nodeseek.dll`。仅从插件线程调用 `local ns = require "island.nodeseek"`。需要当前 Windows 用户可用的 Microsoft Edge WebView2 Runtime。原生模块使用 `webview2-com` 与现有 Windows 绑定，x64 MSVC 静态链接加载器，不附带浏览器引擎。缺少运行时或安全设置不可用时，站内请求失败，公开 RSS 仍可解析。

## 独立登录

首次登录时由偏好页的 `ctx.new_id()` 分配专属目录标识，用插件私有凭据槽保存该标识。只接受标准 GUID，换签名或换开发路径后无法从旧凭据槽恢复。插件配置、回执和日志均不应携带登录信息。

- 用户点击登录时调用 `ns.open(profile, "login")`。窗口直接显示 NodeSeek 官方页面，登录、验证均由用户完成。窗口仅允许站内导航，禁用下载、新窗口、自动填充和保存密码。不会访问系统浏览器的用户资料。网站会话及缓存由 WebView2 保存在 `%LOCALAPPDATA%\Island\state\nodeseek\<GUID>`。
- 帖子用 `ns.open(profile, "post", post, floor)`，私信用 `ns.open(profile, "message", uid)`。省略楼层或私信用户时分别进入主题首页或私信列表。`"at"`、`"reply"` 对应其他两类列表。仅接受数字编号，不接受任意网址。成功受理返回 `1`，失败返回 `nil, err`。
- 用户关闭窗口或窗口无法启动时，以 `island.nodeseek.closed` 唤醒插件。可由 `ns.is_open()` 复核窗口是否仍在启动或显示。用户浏览或登录期间暂停后台读取。
- 退出时调用 `ns.request(profile, "logout", callback)`。先关闭可见窗口，再清除专属 WebView2 站点数据和缓存。确认回调成功后再释放工作线程和清除本插件的目录标识。清理只影响本地专属资料，不撤销其他设备上的登录。

## 读取与取消

`ns.request(profile, kind, callback)` 同时只接受一个请求，成功返回可重复调用的取消函数，失败返回 `nil, err`。异步回调 `callback(body, err)` 运行在插件线程，成功的 `body` 是提取展示字段后的 JSON 字节串，可用 [JSON 模块](http.md#json) 解码。

| kind | 返回内容 |
| --- | --- |
| `profile` | 本人 `uid` 和 `name` |
| `at`、`reply` | `items` 内为提及、主题回复及楼层信息 |
| `message` | `items` 内为会话发送者、短摘要及系统通知 |
| `logout` | 空对象 `{}` |

后台控制器只读取固定地址的 GET 文档响应，不运行页面脚本，不请求私信会话详情，不执行签到或标记已读。后台请求带有 `Cache-Control: no-cache, no-store`，插件不保存原始响应。原生回执只传递业务数据，登录凭据始终由专属浏览器管理。原始响应及公开 RSS 各限制为 1 MiB。来源接口为社区客户端使用的网页功能，站点变化可能导致返回格式无法解析。

失败分类为 `expired`（需重新登录）、`blocked`（受限或需手动验证）、`network`、`invalid`、`unavailable`、`timeout` 和 `busy`。15 秒后再检查一次已经完成的回执，仍无结果才撤销，避免事件队列的唤醒被淘汰时悬挂。取消与卸载丢弃未领取的结果，不在日志中记录正文、地址参数或浏览器状态。

同一批次内串行读取，复用隐藏控制器。批次结束且没有打开站内窗口时调用 `ns.close()`，随即回收控制器和工作线程，保留专属网站资料。新请求按需重新启动浏览器。

`ns.posts(body)` 仅解析 [HTTP 模块](http.md) 无凭据取得的公开 RSS 字节，成功返回含 `items` 的 JSON 字符串，失败返回 `nil, "invalid"`。只保留标题、作者、帖子编号等摘要，忽略外部链接。

[随包模块](index.md)
