---@meta island.devices

---@alias IslandDeviceKind "headphones"|"speaker"|"microphone"|"phone"|"camera"|"bluetooth"

---@class IslandDevice
---@field id string
---@field name string
---@field kind IslandDeviceKind
---@field connected boolean
---@field bluetooth boolean
---@field battery? integer # 0–100 when reported by the device.

---@class IslandDeviceEvent: IslandDevice
---@field action "connected"|"disconnected"

---@class IslandDevices
---@field list fun(): IslandDevice[]?, string?
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.devices") when events are queued.
---@field poll fun(): IslandDeviceEvent[]
local devices = {}

return devices
