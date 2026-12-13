---@meta island.power

---@alias IslandBatteryStatus "not_present"|"discharging"|"idle"|"charging"

---@class IslandPowerStatus
---@field has_battery boolean
---@field status IslandBatteryStatus
---@field plugged boolean
---@field charging boolean
---@field percent? integer # 0–100 when a battery is present and reported.
---@field saver boolean
---@field remaining_seconds? integer # Estimated remaining discharge time in positive seconds.

---@class IslandPower
---@field status fun(): IslandPowerStatus?, string?
---@field watch fun(event?: string): IslandSubscription?, string? # Posts event (default "island.power") when power state changes.
local power = {}

return power
