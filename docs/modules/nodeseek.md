# NodeSeek 站内会话与公开订阅

随包文件为 `island/nodeseek.dll`。仅从插件线程调用 `local ns = require "island.nodeseek"`。用户登录和验证需要当前 Windows 用户可用的 Microsoft Edge WebView2 Runtime。模块静态链接 x64 MSVC 加载器，不附带浏览器引擎。日常读取复用系统 WinHTTP 连接，轮询、恢复和退出均不启动浏览器。

## 独立登录

首次登录时将 `v2:` 与偏好页 `ctx.new_id()` 生成的 GUID 拼接为 `profile`。插件私有凭据槽保存该随机标识，以及必要的限流等待时间和待清理标记。换签名或换开发路径后无法从旧凭据槽恢复。无效授权资料只能由用户主动清除，清除后不会自动登录。配置、日志和异步回执均不应携带登录信息。

- 用户点击「登录并同步」或「验证并同步」，分别调用 `ns.open(profile, "login")` 或 `ns.open(profile, "verify")`。专属窗口使用 WebView2 的系统网络设置。顶层只允许站内导航，子框架和资源另允许[验证组件](https://developers.cloudflare.com/turnstile/get-started/mobile-implementation/)需要的 `about:blank`、`about:srcdoc` 和 Cloudflare 验证域名。禁用下载、新窗口、自动填充和保存密码。官网顶层页面返回有效的本人资料时自动完成授权并关窗；登录页、游客页或验证页不算成功，提前关窗表示取消。
- `ns.authorization()` 返回 `pending`、`accepted`、`cancelled`、`unavailable` 或尚无结果时的 `nil`。`ns.is_open()` 表示正在打开或显示授权页。页面结束时发送无载荷事件 `island.nodeseek.closed`，仅在确认 `accepted` 后启动同步。
- 原生授权与专属网页资料存放在 `%LOCALAPPDATA%\Island\state\nodeseek\<标识摘要>`。长期授权由当前 Windows 用户的 DPAPI 保护，受专属标识和站点有效期约束。站点仅给出的临时授权随工作线程退出失效。不会访问默认浏览器的用户资料。
- 用户点原帖时调用 `ns.open(profile, "post", post, floor)`，私信用 `ns.open(profile, "message", uid)`。省略楼层或私信用户时分别进入主题首页或私信列表。`"at"`、`"reply"` 对应其他两类列表。仅接受数字编号，不接受任意网址。默认浏览器只收到站内 HTTPS 链接，使用它自己的登录，可能需另行登录。成功受理返回 `1`，失败返回 `nil, err`。
- 退出时调用 `ns.request(profile, "logout", callback)`。先停止请求并关闭专属窗口，再移除本机授权和专属浏览器资料。回调成功后再释放工作线程和清除凭据槽。失败或重载时保留清除标志，待用户重试。清理不影响默认浏览器或其他设备的登录。

## 读取与取消

`ns.request(profile, kind, callback)` 同时只接受一个请求，成功返回可重复调用的取消函数，失败返回 `nil, err`。异步回调 `callback(body, err, retry_ms)` 运行在插件线程，成功的 `body` 是提取展示字段后的 JSON 字节串，可用 [JSON 模块](http.md#json) 解码。

| kind | 返回内容 |
| --- | --- |
| `profile` | 本人 `uid` 和 `name` |
| `at`、`reply` | `items` 内为提及、主题回复及楼层信息 |
| `message` | `items` 内为会话发送者、短摘要及系统通知 |
| `logout` | 空对象 `{}` |

原生 HTTP 只对固定同源目标发出只读 GET，不跟随重定向，不执行签到、标记已读或请求私信全文。请求带有 `Cache-Control: no-cache, no-store`。原始响应不存盘，授权信息不进入 Lua。站内响应及公开 RSS 各限制为 1 MiB。站点变化可能导致返回格式无法解析。

收到 `unauthorized`、`expired` 或 `blocked` 时停止刷新，等待用户授权、重新登录或验证。限流 `limited` 会在可用时附带建议等待的 `retry_ms`。`ns.retry_after(header)` 也可将公开请求的 Retry-After 秒数或 HTTP 日期转换为毫秒，无法解析时返回 `nil`。其他错误包括 `network`、`invalid`、`unavailable`、`timeout` 和 `busy`。15 秒后复核回执，仍无结果才撤销，避免队列唤醒被淘汰后悬挂。

串行读取时跨批次复用工作线程和网络会话。`ns.close()` 取消进行中的请求、丢弃未领取的回执并回收线程，释放临时会话，保留本机持久授权。

`ns.posts(body)` 仅解析 [HTTP 模块](http.md) 无凭据取得的公开 RSS 字节，成功返回含 `items` 的 JSON 字符串，失败返回 `nil, "invalid"`。只保留标题、作者、帖子编号等摘要，忽略外部链接。

[随包模块](index.md)
