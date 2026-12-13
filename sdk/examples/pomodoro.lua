--[[
==IslandPlugin==
@id      pomodoro
@name    番茄钟
@version 0.1.0
@api     1
@icon    Clock
@tags    专注 计时
==/IslandPlugin==
==Settings==
[minutes]
type = "number"
label = "专注时长"
default = 25
min = 0
max = 1000000
unit = "分钟"

[accent]
type = "color"
label = "番茄钟强调色"
default = "#FF9F0A"
==/Settings==
==Channels==
[timer]
label = "专注倒计时"
description = "显示本轮专注的剩余时长。"
kind     = "activity"
resident = "always"
[done]
label = "专注完成"
description = "一轮专注计时结束时提醒。"
kind  = "alert"
level = "banner"
==/Channels==
]]
local ui, cfg = island.ui, island.settings
local p = require "island.presentation"
local total = math.floor(cfg.minutes * 60 + 0.5)

local function mmss(s) return string.format("%02d:%02d", math.floor(s / 60), s % 60) end

local act, tick
local function done_views()
  return p.alert {
    size = "s", icon = "Bell", color = cfg.accent, title = "专注完成", status = ui.text("专注完成"),
  }
end

local function start_tick()
  tick = island.every(1000, function()
    local s = act.state
    if s.left <= 1 then
      tick:cancel()
      act:finish()
      island.alert { channel = "done", accent = cfg.accent, view = done_views }
    else
      act:set { left = s.left - 1 }
    end
  end)
end

local function resume()
  act:set { paused = false }
  start_tick()
end

local function pause()
  tick:cancel()
  act:set { paused = true }
end

local function timer_views(s)
  local progress = total > 0 and 1 - s.left / total or 1
  local icon = s.paused and "Pause" or "Clock"
  return {
    compact = {
      leading  = ui.symbol(icon, { key = "icon", color = cfg.accent }),
      trailing = ui.text(mmss(s.left), { key = "left", style = "metric", transition = "numeric" }),
    },
    minimal  = p.dial(icon, cfg.accent, progress, p.size.minimal, 14),
    expanded = {
      size     = "m",
      leading  = p.dial(icon, cfg.accent, progress, 48, 20),
      center   = ui.text(mmss(s.left), { key = "left", style = "kpi", transition = "numeric" }),
      bottom   = p.actions {
        { key = s.paused and "resume" or "pause", icon = s.paused and "Play" or "Pause",
          on_click = s.paused and resume or pause, accent = cfg.accent },
      },
    },
  }
end

-- 宿主请求预览时，未支持的 Channel 返回 nil；普通错误只显示摘要，不发桌面 Alert。
local function preview(request)
  if request.kind == "activity" and request.channel == "timer" then
    return { view = timer_views { left = math.floor(total / 2), paused = false }, accent = cfg.accent }
  elseif request.kind == "alert" and request.channel == "done" then
    return { view = done_views(), accent = cfg.accent }
  end
end

island.preferences {
  preview = preview,
  mount = function(ctx)
    local p = island.prefs
    return {
      view = function()
        return p.page { tabs = {{
          id = "focus", title = "专注",
          children = {
            p.island_preview(preview { kind = "activity", channel = "timer" }),
            p.settings_section { title = "专注设置", keys = { "minutes", "accent" } },
          },
        }} }
      end,
    }
  end,
}

act = island.activity {
  channel  = "timer",
  priority = 60,
  accent = cfg.accent,
  state = { left = total, paused = false },
  view = timer_views,
}

start_tick()
