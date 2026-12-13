---@meta island.network

---@class IslandNetworkSample
---@field id string # 不透明的接口与网络标识；结合 ip 判断是否切网。
---@field name string # Windows 接口别名。
---@field ip string # 该路由的本地源地址。
---@field at number # 单调时间（秒），仅用于比较同一模块的样本。
---@field sent number # 接口发送字节计数，可能重置。
---@field received number # 接口接收字节计数，可能重置。
---@field link? number # 接收链路速率（bit/s），未知时没有该字段。

---@class IslandNetwork
---@field sample fun(): IslandNetworkSample? # 仅本地查询主出口，IPv4 优先；无可用路由时返回 nil。
local network = {}

---异步查询 Cloudflare，向 event 投递「外网 IP\n国家或地区」或失败时的空串。
---新请求替换前一项；传 nil 取消并回收线程。调用方须撤销旧事件订阅。
---@param event string|nil
---@return boolean? ok, string? err
function network.lookup(event) end

return network
