---@meta island.utf8

---@class IslandUtf8
---@field charpattern string
---@field char fun(...: integer): string
---@field codes fun(s: string): (fun(s: string, previous: integer): integer, integer), string, integer
---@field len fun(s: string, i?: integer, j?: integer): integer?, integer? # On error the second result is the one-based byte index.
---@field offset fun(s: string, n: integer, i?: integer): integer?
local utf8 = {}

---@param s string
---@param i? integer
---@param j? integer
---@return integer ... # One result for each character starting in the selected byte range.
function utf8.codepoint(s, i, j) end

return utf8
