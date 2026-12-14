---@meta island.json

local json = {}

---解码 JSON。数组从 1 开始，null 对应 nil，数字为双精度。
---@param body string # 最多 1 MiB
---@return table|string|number|boolean|nil value
---@return string? err
function json.decode(body) end

---给 UTF-8 文本加双引号并转义为一个 JSON 字符串。
---@param text string # 最多 1 MiB
---@return string? quoted
---@return string? err
function json.quote(text) end

return json
