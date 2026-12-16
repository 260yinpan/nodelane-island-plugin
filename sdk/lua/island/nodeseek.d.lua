---@meta island.nodeseek

local ns = {}

---@alias NodeSeekFailure "unauthorized"|"expired"|"network"|"blocked"|"limited"|"invalid"|"unavailable"|"timeout"|"busy"

---仅在用户选择登录或验证并同步时打开专属授权页。识别到本人资料后自动关窗，结束时发送 island.nodeseek.closed。原帖、私信等走默认浏览器。
---@param profile string # v2: 加偏好页 ctx.new_id()，仅存入本插件凭据槽。
---@param target? "login"|"verify"|"post"|"at"|"reply"|"message"
---@param id? string|integer # 帖子编号或私信用户编号。
---@param floor? string|integer # 帖子楼层。
---@return 1? accepted
---@return NodeSeekFailure? err
function ns.open(profile, target, id, floor) end

---显示官网窗口及等待其创建时为 true。
---@return boolean
function ns.is_open() end

---最后一次授权结果。关闭页面不会授权。ns.close() 后无结果。
---@return "pending"|"accepted"|"cancelled"|"unavailable"|nil
function ns.authorization() end

---解析 Retry-After 的秒数或 HTTP 日期，返回应等待的毫秒数。
---@param header string
---@return integer?
function ns.retry_after(header) end

---以 libcurl 串行请求。profile 返回 uid、name 和可选的 level、coin。counts 返回 at、reply、message 三组站内未读数。
---消息 items 的 created_at 为 Unix 秒、站点给出的中文相对时间或 null。
---attendance 查询北京时间当天的 signed 和签到收益 gain。sign_random 试试手气，sign_fixed 固定 5 个鸡腿；两者会实际签到，回执不明时先查 attendance。
---logout 清除专属网页登录资料和本机授权后返回空对象。
---@param profile string
---@param kind "profile"|"attendance"|"sign_random"|"sign_fixed"|"counts"|"at"|"reply"|"message"|"logout"
---@param callback fun(json: string?, err: NodeSeekFailure?, retry_ms: integer?)
---@return (fun())? cancel
---@return NodeSeekFailure? err
function ns.request(profile, kind, callback) end

---将不超过 64 KiB 的静态 SVG 头像转为 140×140 PNG 字节串。
---@param bytes string
---@return string? png
---@return "invalid"|nil err
function ns.avatar_png(bytes) end

---解析无凭据 HTTP 取得的公开 RSS。缺少作者时 actor 为「未知作者」。
---新帖 items 的 category 为板块标识（如 trade、photo-share）或 null，created_at 为 pubDate 对应的 Unix 秒或 null。
---@param body string
---@return string? json
---@return NodeSeekFailure? err
function ns.posts(body) end

---核对公开原帖的帖子编号和楼主昵称，返回用于加载头像的楼主编号。
---@param html string # 公开原帖首页，最多 1 MiB。
---@param post string # RSS 帖子编号。
---@param actor string # RSS 作者昵称。
---@return string? uid
---@return "invalid"|nil err
function ns.post_uid(html, post, actor) end

---丢弃本批请求，释放工作线程、连接和临时会话。不清除持久授权。
function ns.close() end

return ns
