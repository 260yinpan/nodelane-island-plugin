--[[
==IslandPlugin==
@id      power-ffi
@name    电源状态
@version 0.1.0
@api     1
==/IslandPlugin==
]]
local ffi = require "ffi"
ffi.cdef [[
  typedef struct {
    uint8_t ACLineStatus, BatteryFlag, BatteryLifePercent, SystemStatusFlag;
    uint32_t BatteryLifeTime, BatteryFullLifeTime;
  } SYSTEM_POWER_STATUS;
  int GetSystemPowerStatus(SYSTEM_POWER_STATUS *status);
]]
local status = ffi.new("SYSTEM_POWER_STATUS[1]")
if ffi.C.GetSystemPowerStatus(status) == 0 then
  island.log.warn("GetSystemPowerStatus 失败")
  return
end

local s = status[0]
local text = s.BatteryLifePercent <= 100 and (s.BatteryLifePercent .. "%") or "未知"
if s.BatteryFlag == 128 then text = "无电池" end
local ui = island.ui
island.activity {
  state = { level = text, plugged = s.ACLineStatus == 1 },
  view = function(state)
    local icon = ui.symbol(state.plugged and "BatteryCharging" or "Battery")
    return {
      compact = { leading = icon, trailing = ui.text(state.level, { style = "metric" }) },
      minimal = icon,
    }
  end,
}
