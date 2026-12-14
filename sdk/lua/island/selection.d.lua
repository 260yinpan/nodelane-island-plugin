---@meta island.selection

local selection = {}

---监听前台可确认的单一非空选区，只在本地保留范围。换选区或失焦使旧令牌失效。
---@param callback fun(token: string?) # 令牌不含文字，选区失效时为 nil。
---@return (fun())? cancel # 可重复调用，取消后可重新监听。
---@return string? err # 同一模块只支持一个监听。
function selection.watch(callback) end

---仅在用户明确触发后调用。异步复核并读取最多 500 个 Unicode 标量，超限整段拒绝。
---选区变化、取消或卸载会丢弃待处理回调。
---@param token string # 最新 watch 回调中的令牌。
---@param callback fun(text: string?, err: "too_long"|"unavailable"|nil)
---@return (fun())? cancel # 撤销本次取词，监听保留，旧句柄不会影响新请求。
---@return string? err # 启动失败返回 unavailable。
function selection.read(token, callback) end

return selection
