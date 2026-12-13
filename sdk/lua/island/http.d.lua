---@meta island.http

---@class IslandHttpOptions
---@field headers? table<string, string>
---@field timeout_ms? integer # Deadline for the whole request in positive milliseconds, default 10000.

---@class IslandHttpRequest: IslandHttpOptions
---@field url string
---@field method? string # Defaults to GET.
---@field body? string # Bytes.

---@class IslandHttpResponse
---@field status integer
---@field body string # Bytes.
---@field headers table<string, string> # Lowercase names. The last value wins for repeated names.

---@class IslandHttp
---@field request fun(opts: IslandHttpRequest): IslandHttpResponse?, string?
---@field get fun(url: string, opts?: IslandHttpOptions): IslandHttpResponse?, string?
local http = {}

---@overload fun(url: string, opts: IslandHttpOptions): IslandHttpResponse?, string?
---@param url string
---@param body? string
---@param opts? IslandHttpOptions
---@return IslandHttpResponse? response
---@return string? error
function http.post(url, body, opts) end

return http
