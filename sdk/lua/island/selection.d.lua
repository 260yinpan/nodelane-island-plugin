---@meta island.selection

local selection = {}

---监听前台可确认的单一非空选区，只在本地保留范围。换选区或失焦使旧令牌失效。
---@param callback fun(token: string?) # 令牌不含文字，选区失效时为 nil。
---@return (fun())? cancel # 可重复调用，取消后可重新监听。
---@return string? err # 同一模块只支持一个监听。
function selection.watch(callback) end

---检查监听、令牌、工作线程和前台窗口，不取词。焦点控件和选区端点由 read 复核。
---@param token string
---@return boolean
function selection.current(token) end

---用户明确触发后逐段读取，每段至多 4096 个 UTF-16 码元，保留空白和换行。
---选区变化、取消或卸载会丢弃待处理回调。
---@param token string # 最新 watch 回调中的令牌。
---@param callback fun(text: string?, err: "unavailable"|nil, next_cursor: string?) # 成功且无续读游标时读完。
---@param cursor? string # 上次回调的单次续读游标，省略时从头读取。
---@return (fun())? cancel # 撤销本次取词，监听保留，旧句柄不会影响新请求。
---@return string? err # 启动失败返回 unavailable。
function selection.read(token, callback, cursor) end

return selection
