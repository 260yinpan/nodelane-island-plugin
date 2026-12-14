---@meta island.clipboard

local clipboard = {}

---仅在用户明确点击复制时调用。写入整段 Unicode 纯文本，换行统一为 CRLF。
---@param text string # 非空 UTF-8 文本，不能包含 NUL
---@return true? copied
---@return "invalid"|"busy"|"unavailable"|nil err
function clipboard.write(text) end

return clipboard
