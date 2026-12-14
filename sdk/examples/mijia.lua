--[[
==IslandPlugin==
@id example-mijia
@name 米家设备示例
@version 1.0.0
@api 1
==/IslandPlugin==
]]

local f, p = require "island.forms", island.prefs
local state = { lamp = { power = true, brightness = 60 }, plug = { power = false } }
local history = { 0, 25, 50, 75, 60 }
local power = f.toggle("power", "电源")
local home = { id = "h1", title = "家", children = {
  { id = "study", title = "书房", children = {
    { id = "lamp", title = "台灯", values = state.lamp, capabilities = {
      power, f.slider("brightness", "亮度", { min = 5, max = 100, step = 5, unit = "%", visible_when = { power = true } }),
    } },
  } },
  { id = "kitchen", title = "厨房", children = {
    { id = "plug", title = "插座", disabled = true, values = state.plug, capabilities = { power } },
  } },
} }

local devices = f.devices {
  id = "home", items = function() return { home } end,
  on_change = function(device_id, key, value)
    state[device_id][key] = value
    -- 记录实际亮度；关灯时保留设定值，重新开灯后恢复。
    table.remove(history, 1)
    history[#history + 1] = state.lamp.power and state.lamp.brightness or 0
  end,
}

island.on("settings", function() end)
island.preferences { mount = f.page { tabs = {
  { id = "devices", title = "模拟设备", children = {
    devices,
    function() return p.sparkline { label = "台灯亮度", values = history, unit = "%" } end,
  } },
  { id = "stats", title = "模拟统计", children = {
    p.line_chart { label = "室温", values = { 21, 22, 24, 23, 21 }, unit = "°C" },
    p.bar_chart { label = "用电量", values = { 4, 3, 5 }, labels = { "前天", "昨天", "今天" }, unit = "kWh" },
  } },
} } }
