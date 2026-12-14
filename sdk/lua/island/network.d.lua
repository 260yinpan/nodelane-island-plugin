---@meta island.network

---@class IslandNetworkSample
---@field id string # 不透明的接口与网络标识；结合 ip 判断是否切网。
---@field name string # Windows 接口别名。
---@field ip string # 该路由的本地源地址。
---@field at number # 单调时间（秒），仅用于比较同一模块的样本。
---@field sent number # 接口发送字节计数，可能重置。
---@field received number # 接口接收字节计数，可能重置。
---@field link? number # 接收链路速率（bit/s），未知时没有该字段。

---@class IslandNetworkBytes
---@field sent number # 上传字节。
---@field received number # 下载字节。

---@class IslandNetworkTraffic: IslandNetworkBytes
---@field day_sent number # 最近 24 小时上传字节。
---@field day_received number # 最近 24 小时下载字节。
---@field since number # 累计统计起始时间（Unix 秒）。
---@field hours IslandNetworkBytes[] # 含当前分钟的最近 1440 分钟，每 60 分钟一项，共 24 项，从早到晚。
---@field persistent boolean # 最近一次读写是否正常；失败时在内存中继续统计。

---@class IslandNetwork
---@field sample fun(): IslandNetworkSample? # 仅本地查询主出口，IPv4 优先；无可用路由时返回 nil。
local network = {}

---每秒计入一次差分，返回跨重启累计值和滚动统计。首次和离线传 0, 0；正常卸载时调用 traffic(0, 0, true)。
---@param tx integer # 本次上传字节，非负。
---@param rx integer # 本次下载字节，非负。
---@param flush? boolean # 立即补写尚未保存的增量；默认按分钟保存。
---@return IslandNetworkTraffic
function network.traffic(tx, rx, flush) end

---异步查询 Cloudflare，向 event 投递「外网 IP\n国家或地区」或失败时的空串。
---新请求替换前一项；传 nil 取消并回收线程。调用方须撤销旧事件订阅。
---@param event string|nil
---@return boolean? ok, string? err
function network.lookup(event) end

return network
