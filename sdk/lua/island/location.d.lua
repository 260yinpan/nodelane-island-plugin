---@meta island.location

---@class IslandLocationPoint
---@field latitude number # 纬度，取整到 0.1°。
---@field longitude number # 经度，取整到 0.1°。

---@class IslandLocationRequest
local request = {}

---在插件消息泵中低频检查单次取值。尚未完成时无返回值，完成后停止轮询。
---@return IslandLocationPoint? point, "denied"|"unavailable"|"closed"|nil err
function request:poll() end

---停止请求，可重复调用。关闭页面或卸载时同时取消轮询计时器。
function request:cancel() end

---@class IslandLocation
local location = {}

---仅在用户使用定位功能时检查 Windows 授权并取一个点；不订阅位置变化，不接受 IP 来源。
---@return IslandLocationRequest? request, "denied"|"unavailable"|nil err
function location.request() end

return location
