---@meta island.quota

---@class IslandQuotaRequest
local request = {}

---未完成时无返回值。完成或出错即回收子进程或统计线程，调用者应停止轮询。
---@return string? json, "timeout"|"invalid"|"unavailable"|"closed"|nil err
function request:poll() end

---停止并回收请求，可重复调用。
function request:cancel() end

---@class IslandQuota
local quota = {}

---启动本机订阅查询，最长 15 秒，输出上限 1 MiB。
---@param provider "codex"|"agy"
---@return IslandQuotaRequest? request, "missing"|"invalid"|"unavailable"|nil err
function quota.start(provider) end

---按需汇总本机 Token。poll 成功时返回 JSON：total 和可用的 sessions、input、output、date。
---@param provider "codex"|"claude"|"agy"
---@return IslandQuotaRequest? request, "invalid"|"unavailable"|nil err
function quota.tokens(provider) end

---只读 Codex 的 ChatGPT 登录。套餐和到期日只在账户匹配时成对返回，展示前还须核对实时套餐。
---@return string? token, string account_or_error, string? plan, string? expiry
function quota.codex_token() end

---只读 Claude Code 当前登录。成功返回访问令牌和可选套餐名，失败返回 nil 和错误码。
---@return string? token, string? plan_or_error
function quota.claude_token() end

---读取或保存手动翻到的页根 Key。没有有效记录时无返回值。
---@param key? "overview"|"agy"|"wallets"
---@return "overview"|"agy"|"wallets"|nil key, "invalid"|"unavailable"|nil err
function quota.page(key) end

return quota
