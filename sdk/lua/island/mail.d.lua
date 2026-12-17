---@meta island.mail

---@class IslandMailOptions
---@field host string # IMAP 服务器名，不含协议或端口。
---@field port? integer # 直接 TLS，默认 993。
---@field user string # 服务商要求的登录名。
---@field password string # 只在发起连接时从凭据槽取用。
---@field timeout_ms? integer # 每轮总时限，默认 10000。

---@class IslandMailMessage
---@field uid integer
---@field unread boolean # 邮箱服务器的未读标志，不含本机静默与已读状态。
---@field time integer # INTERNALDATE 的 Unix 秒，缺失时为 0。
---@field sender string
---@field address string
---@field recipient string # 单一 To 地址，群发或缺失时为空字符串。
---@field subject string
---@field body string # 纯文本预览。
---@field code? string # 本地识别的验证码，保留大小写和前导零。

---@class IslandMailInbox
---@field [integer] IslandMailMessage
---@field validity integer # UIDVALIDITY 变化后，旧 UID 全部失效。

---@class IslandMailSession
local session = {}

---收到 island.mail.ready 后取结果。未完成时无返回值；事件可能丢失，需设兜底定时器。
---@return IslandMailInbox? inbox, "network"|"tls"|"timeout"|"auth"|"mailbox"|"mark_read"|"protocol"|"unavailable"|"closed"|nil err
function session:poll() end

---上一轮结果已取走后复用连接。失败后关闭并重新连接。
---@return true? started, "busy"|"closed"|nil err
function session:refresh() end

---仅同步当前快照内一封邮件的已读标志，随后用 poll 取回收件箱；过期请求只刷新。
---@param validity integer # 收件箱的 UIDVALIDITY。
---@param uid integer # 收件箱内的邮件 UID。
---@return true? started, "invalid"|"busy"|"closed"|nil err
function session:mark_read(validity, uid) end

---取消并回收线程，允许重复关闭。卸载时须调用。
function session:close() end

local mail = {}

---异步登录并只读同步收件箱，成功后可重复刷新。
---@param options IslandMailOptions
---@return IslandMailSession? session, "invalid"|"unavailable"|nil err
function mail.open(options) end

---仅测试登录和打开收件箱；成功时 poll 返回含 validity 的空列表。
---@param options IslandMailOptions
---@return IslandMailSession? session, "invalid"|"unavailable"|nil err
function mail.test(options) end

---读写本机已读记录。省略 data 时读取，首次读取返回空串。不会修改 IMAP 标志。
---@param key string # 账号标识、服务器、端口和登录名组成的稳定键，不含授权码。
---@param data? string # 冒号分隔的 UIDVALIDITY、首次收信起点、普通邮件静默水位和至多 12 个已读 UID。
---@return string? data, "invalid"|"unavailable"|nil err
function mail.read_state(key, data) end

return mail
