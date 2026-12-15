--[[
==IslandPlugin==
@id          devices
@name        设备连接
@description 蓝牙与音频外设连接、断开提示
@version     0.1.4
@author      NodeLane
@api         1
@icon        devices.store/icon.png
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "设备强调色"
default = "#0A84FF"

[show_disconnected]
type = "toggle"
label = "提示设备断开"
default = true
==/Settings==

==Channels==
[connected]
label = "设备已连接"
description = "蓝牙或音频外设连接时提示。"
kind  = "alert"
level = "banner"

[disconnected]
label = "设备已断开"
description = "蓝牙或音频外设断开时提示。"
kind  = "alert"
level = "peek"
==/Channels==
]]
local devices = require "island.devices"
local p = require "island.presentation"
local ui, cfg = island.ui, island.settings
local color = p.color

local kinds = {
  headphones = { symbol = "Headphones", label = "耳机" },
  speaker    = { symbol = "Volume",     label = "音频输出" },
  microphone = { symbol = "Mic",        label = "音频输入" },
  phone      = { symbol = "Phone",      label = "手机音频" },
  camera     = { symbol = "Video",      label = "视频设备" },
  bluetooth  = { symbol = "Bluetooth",  label = "蓝牙设备" },
}

local function battery_text(battery, tint)
  return ui.text(battery .. "%", { key = "bat", style = "metric", color = tint, transition = "numeric" })
end

local function connected_view(dev, kind)
  local compact_trailing, expanded_trailing
  local battery = dev.battery
  if battery ~= nil then
    local tone = battery <= 20 and color.warning or color.positive
    compact_trailing = battery_text(battery, tone)
    expanded_trailing = ui.hstack {
      spacing = p.gap.inline,
      ui.ring(battery / 100, { color = tone }),
      battery_text(battery, color.primary),
    }
  else
    compact_trailing = ui.text("已连接", { color = color.positive })
    expanded_trailing = ui.symbol("Check", { size = 20, color = color.positive })
  end
  return p.alert {
    size = "s", icon = kind.symbol, color = cfg.accent, compact_title = true,
    title = dev.name, subtitle = "已连接 · " .. kind.label,
    status = compact_trailing, trailing = expanded_trailing,
  }
end

local function disconnected_view(dev, kind)
  return p.alert {
    size = "s", icon = kind.symbol, color = color.secondary, background = color.surface,
    title = dev.name, subtitle = kind.label .. "已断开连接", compact_title = true,
    status = ui.text("已断开", { color = color.tertiary }),
  }
end

local known, pending, alerts = {}, {}, {}
local have_baseline = false

island.preview(function(request)
  if request.kind ~= "alert" then return end
  local dev = { name = "蓝牙耳机", battery = 82 }
  if request.channel == "connected" then
    return { view = connected_view(dev, kinds.headphones), accent = cfg.accent }
  elseif request.channel == "disconnected" then
    return { view = disconnected_view(dev, kinds.headphones), accent = cfg.accent }
  end
end)

local function snapshot(settling_id)
  local rows, err = devices.list()
  if not rows then
    island.log.warn("读取设备列表失败", err)
    return
  end
  if not have_baseline then
    for _, dev in ipairs(rows) do
      -- 仅有待结算的设备需要保留防抖窗前的状态。
      if dev.id ~= settling_id and not pending[dev.id] then
        known[dev.id] = dev.connected ~= false or nil
      end
    end
    have_baseline = true
  end
  return rows
end

local function settle(event)
  local id = event.id
  pending[id] = nil
  local rows = snapshot(id)
  if not rows then
    if not have_baseline and not pending[id] then known[id] = nil end
    return
  end

  -- 断开的设备可能已经移出列表，此时用末次事件中的名称与类别。
  local dev, online = event, false
  for _, row in ipairs(rows) do
    if row.id == id then
      dev, online = row, row.connected ~= false
      break
    end
  end
  local was_online = known[id] == true
  known[id] = online or nil
  if online == was_online then return end

  if alerts[id] then
    alerts[id]:dismiss()
    alerts[id] = nil
  end
  if not online and not cfg.show_disconnected then return end
  local kind = kinds[dev.kind] or kinds.bluetooth
  alerts[id] = island.alert {
    id = (online and "device:on:" or "device:off:") .. id,
    channel = online and "connected" or "disconnected",
    accent = cfg.accent,
    view = online and connected_view(dev, kind) or disconnected_view(dev, kind),
    on_end = function() alerts[id] = nil end,
  }
end

snapshot()
local subscription = island.on("island.devices", function()
  for _, event in ipairs(devices.poll()) do
    local id = event.id
    if not have_baseline and known[id] == nil then
      -- watch 只为真实连接变化投递事件：首次断开前在线，首次连接前离线。
      known[id] = event.action == "disconnected"
    end
    if pending[id] then pending[id]:cancel() end
    pending[id] = island.after(250, function() settle(event) end)
  end
end)

local watch, err = devices.watch()
if not watch then
  subscription:cancel()
  island.log.warn("订阅设备事件失败", err)
  return
end

island.on("settings", function(settings)
  cfg = settings
end)

island.on("unload", function()
  watch:cancel()
  for _, timer in pairs(pending) do timer:cancel() end
end)
