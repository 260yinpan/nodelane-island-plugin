# NodeSeek 站内会话与公开订阅

随包文件为 `island/nodeseek.dll`。仅从插件线程调用 `local ns = require "island.nodeseek"`。用户登录和验证需要当前 Windows 用户可用的 Microsoft Edge WebView2 Runtime。模块静态链接 x64 MSVC 加载器和 libcurl。站内读取复用当前账号独占的 libcurl 连接池，轮询、恢复和退出均不启动浏览器。

## 独立登录

首次登录时将 `v2:` 与偏好页 `ctx.new_id()` 生成的 GUID 拼接为 `profile`。插件私有凭据槽保存该随机标识，以及必要的限流等待时间和待清理标记。换签名或换开发路径后无法从旧凭据槽恢复。无效授权资料只能由用户主动清除，清除后不会自动登录。配置、日志和异步回执均不应携带登录信息。

- 用户点击「登录并同步」或「验证并同步」，分别调用 `ns.open(profile, "login")` 或 `ns.open(profile, "verify")`。专属窗口使用 WebView2 的系统网络设置。顶层只允许站内导航，子框架和资源另允许[验证组件](https://developers.cloudflare.com/turnstile/get-started/mobile-implementation/)需要的 `about:blank`、`about:srcdoc` 和 Cloudflare 验证域名。禁用下载、新窗口、自动填充和保存密码。仅当当前官网顶层文档包含有效的本人资料，且只有一份有效的站内授权时，才自动完成授权并关窗。跳转后丢弃上一页的检测结果，提前关窗表示取消。
- `ns.authorization()` 返回 `pending`、`accepted`、`cancelled`、`unavailable` 或尚无结果时的 `nil`。`ns.is_open()` 表示正在打开或显示授权页。页面结束时发送无载荷事件 `island.nodeseek.closed`，仅在确认 `accepted` 后启动同步。
- 原生授权与专属网页资料存放在 `%LOCALAPPDATA%\Island\state\nodeseek\<标识摘要>`。长期授权由当前 Windows 用户的 DPAPI 保护，受专属标识和站点有效期约束。站点仅给出的临时授权随工作线程退出失效。不会访问默认浏览器的用户资料。
- 用户点原帖时调用 `ns.open(profile, "post", post, floor)`，私信用 `ns.open(profile, "message", uid)`。省略楼层或私信用户时分别进入主题首页或私信列表。`"at"`、`"reply"` 对应其他两类列表。仅接受数字编号，不接受任意网址。默认浏览器只收到站内 HTTPS 链接，使用它自己的登录，可能需另行登录。成功受理返回 `1`，失败返回 `nil, err`。
- 退出时调用 `ns.request(profile, "logout", callback)`。先停止请求并关闭专属窗口，再移除本机授权和专属浏览器资料。回调成功后再释放工作线程和清除凭据槽。失败或重载时保留清除标志，待用户重试。清理不影响默认浏览器或其他设备的登录。

## 请求与取消

`ns.request(profile, kind, callback)` 同时只接受一个请求，成功返回可重复调用的取消函数，失败返回 `nil, err`。异步回调 `callback(body, err, retry_ms)` 运行在插件线程，成功的 `body` 是提取展示字段后的 JSON 字节串，可用 [JSON 模块](http.md#json) 解码。

| kind | 返回内容 |
| --- | --- |
| `profile` | 本人 `uid` 和 `name`，以及网站提供的等级 `level`、鸡腿余额 `coin` |
| `attendance` | 只读查询本人当天的签到记录。返回 `signed`，已签到时附实际收益 `gain`，包括零 |
| `sign_random`、`sign_fixed` | 分别提交「试试手气」和「固定 5 个鸡腿」。成功返回 `signed: true`，可附本次收益 `gain` 和最新余额 `coin` |
| `counts` | `/api/notification/unread-count` 返回的 `at`、`reply`、`message` 三个非负整数，私信和系统通知共用一组 |
| `at`、`reply` | `items` 内为提及、主题回复及楼层信息；`actor` 为评论者，`uid` 为对应的社区编号，缺失时为 `null` |
| `message` | `items` 内为会话发送者 `actor`、发送者编号 `uid`、接收者编号 `receiver`、短摘要及系统通知 |
| `logout` | 空对象 `{}` |

提及、回复、私信、系统通知和 RSS 新帖的 `created_at` 为 Unix 秒、站点已格式化的中文相对时间或 `null`。无时区的站内日期按北京时间解析；新帖取 RSS 的 `pubDate`。

头像、公开原帖和 RSS 通过宿主内置的 `island.http`（libcurl）匿名读取，使用完整的 Chrome User-Agent，不携带站内会话。头像地址为 `https://www.nodeseek.com/avatar/{uid}.png`，超时 10 秒。仅解码状态为 200、`Content-Type` 为 `image/*` 且不超过 512 KiB 的响应。媒体类型忽略大小写和分号后的参数。

`image/svg+xml` 头像在插件线程调用一次 `ns.avatar_png(bytes)`，成功返回 140×140 PNG 字节串，失败返回 `nil, "invalid"`。输入限 64 KiB，支持静态几何、图内渐变和裁剪，不加载外部资源或执行脚本。Direct2D 忽略蒙版。其他图片字节直接交给 `ui.image`。

站内只请求固定同源 HTTPS 目标，协商 HTTP/2 或 HTTP/1.1，不跟随重定向，不标记已读或请求私信全文。授权时记录专属窗口的 User-Agent 和官网根路径适用的 Cookie，排除 `sortBy`。仅登录窗口可以确认账号授权，其他同站 Cookie 由 libcurl 处理更新和过期，临时项不持久化。旧授权没有记录 User-Agent 时使用 `NodeLane Island`。

读取用 GET。签到前先通过 `attendance` 按北京时间查 `/api/account/credit/page-N` 的本人流水。只认当天的签到收益，倒序查到前一天即停，最多十页。流水不返回 Lua，无法确认时不当作未签到。仅两种签到操作向 `/api/attendance?random=true` 或 `?random=false` 发送带同源 Origin 的空 POST，不自动重放。重复签到可能返回 HTTP 500；回执不明或没有收益数时应再查 `attendance`，不能把余额当成收益。取消不能撤销网站已经受理的签到。

请求带站内 Referer、语言和 `Cache-Control: no-cache, no-store`。首页请求 HTML，接口请求 JSON 并带 `X-Requested-With: XMLHttpRequest`。私信列表的 Referer 为通知页，流水为 `/credit`，其他请求为首页。原始响应不存盘，授权信息不进入 Lua。站内响应解压后及公开 RSS 各限制为 1 MiB。单个站内操作总时限 12 秒；仅对未要求验证且未指定等待时间的 GET 502–504 最多重试两次，取消会唤醒传输或退避等待。

收到 `unauthorized`、`expired` 或 `blocked` 时停止刷新，等待用户授权、重新登录或验证。限流 `limited` 会在可用时附带建议等待的 `retry_ms`。`ns.retry_after(header)` 也可将公开请求的 Retry-After 秒数或 HTTP 日期转换为毫秒，无法解析时返回 `nil`。其他错误包括 `network`、`invalid`、`unavailable`、`timeout` 和 `busy`。15 秒后复核回执，仍无结果才撤销，避免队列唤醒被淘汰后悬挂。

串行读取时跨批次复用工作线程和网络会话。`ns.close()` 取消进行中的请求、丢弃未领取的回执并回收线程，释放临时会话，保留本机持久授权。

`ns.posts(body)` 仅解析 `island.http` 无凭据取得的公开 RSS 字节，成功返回含 `items` 的 JSON 字符串，失败返回 `nil, "invalid"`。只保留标题、作者、帖子编号、板块和发布时间等摘要，忽略外部链接。缺少作者时 `actor` 为「未知作者」。`category` 取每篇帖子的板块标识（如 `trade`、`photo-share`），缺失或格式无效时为 `null`，不从频道级板块列表推断。

RSS 缺少楼主编号。对命中的新帖，匿名读取 `https://www.nodeseek.com/post-{post}-1`，将原帖 HTML（限 1 MiB）和 RSS 的 `post`、`actor` 传给 `ns.post_uid(html, post, actor)`。仅当帖子编号和楼主昵称都相符时返回楼主编号字符串，否则返回 `nil, "invalid"`。原帖查询与头像下载共用两个并发槽，按编号复用头像。

[随包模块](index.md)
