---@meta island.http

---@class IslandHttpOptions
---@field headers? table<string, string>
---@field timeout_ms? integer # Deadline for the whole request in positive milliseconds, default 10000.

---@class IslandHttpRequest: IslandHttpOptions
---@field url string
---@field method? string # Defaults to GET.
---@field body? string # Bytes.

---@class IslandHttpResponse
---@field status integer # 所有请求均不自动跳转；3xx 的目标见 headers.location，由调用方校验后另行请求。
---@field body string # Bytes.
---@field headers table<string, string> # Lowercase names. The last value wins for repeated names.
---@field set_cookies? string[] # 按响应顺序保留各条 Set-Cookie 值，含属性。可能含凭据，不得记录。

---@class IslandHttp
---@field request fun(opts: IslandHttpRequest): IslandHttpResponse?, string?
---@field get fun(url: string, opts?: IslandHttpOptions): IslandHttpResponse?, string?
local http = {}

---异步请求，参数与 request 相同。原插件线程回调一次；取消或卸载后不再回调。
---每个模块最多 8 个待处理请求，单个响应体上限 8 MiB。偏好页关闭时调用 cancel()。
---仅有待处理请求时共用一个 500 ms 的 island.after，补收丢失唤醒的结果。
---@param opts IslandHttpRequest
---@param callback fun(reply: IslandHttpResponse?, err: string?)
---@return (fun())? cancel # 可重复调用；中止请求并丢弃已入队的结果。
---@return string? err # 仅启动失败时返回。
function http.request_async(opts, callback) end

---@overload fun(url: string, opts: IslandHttpOptions): IslandHttpResponse?, string?
---@param url string
---@param body? string
---@param opts? IslandHttpOptions
---@return IslandHttpResponse? response
---@return string? error
function http.post(url, body, opts) end

return http
