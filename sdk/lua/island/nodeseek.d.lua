---@meta island.nodeseek

local ns = {}

---@alias NodeSeekFailure "expired"|"network"|"blocked"|"invalid"|"unavailable"|"timeout"|"busy"

---仅在用户点击时打开独立的 NodeSeek 官网窗口，成功表示已受理，关闭时发送 island.nodeseek.closed。
---@param profile string # 由偏好页 ctx.new_id() 生成并存入本插件凭据槽的本地目录标识。
---@param target? "login"|"post"|"at"|"reply"|"message"
---@param id? string|integer # 帖子编号或私信用户编号。
---@param floor? string|integer # 帖子楼层。
---@return 1? accepted
---@return NodeSeekFailure? err
function ns.open(profile, target, id, floor) end

---显示官网窗口及等待其创建时为 true。
---@return boolean
function ns.is_open() end

---同一批次内串行读取一个来源。logout 在清理专属浏览器数据完成后返回空对象。
---@param profile string
---@param kind "profile"|"at"|"reply"|"message"|"logout"
---@param callback fun(json: string?, err: NodeSeekFailure?)
---@return (fun())? cancel
---@return NodeSeekFailure? err
function ns.request(profile, kind, callback) end

---仅解析通过无凭据 HTTP 取得的公开 RSS。
---@param body string
---@return string? json
---@return NodeSeekFailure? err
function ns.posts(body) end

---丢弃本批请求并释放控制器、窗口与工作线程。保留网站专属资料。
function ns.close() end

return ns
