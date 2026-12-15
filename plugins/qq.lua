--[[
==IslandPlugin==
@id          qq
@name        QQ 消息
@description 在插件设置中开启 QQ 系统通知，接收私聊、群聊和 @我 提醒
@version     0.1.0
@author      Island
@api         1
@min_host    0.4.1
@icon        qq.store/icon.png
==/IslandPlugin==

==Channels==
message = { label = "私聊与其他消息", kind = "alert", level = "banner" }
group = { label = "群聊", kind = "alert", level = "banner" }
mention = { label = "有人@我", kind = "alert", level = "banner" }
==/Channels==
]]
local ui = island.ui
local p = require "island.presentation"
local icon = ui.image("qq.store/icon.png", { size = 48, corner = 24 })
local small = ui.image("qq.store/icon.png", { size = 20, corner = 10 })

local function message(texts)
  local title = texts[1] or ""
  -- QQ 群聊常见顺序为发送者、正文、群名。其他布局保留正文，不按冒号猜发送者。
  local group = #texts == 3 and texts[3] ~= "" and texts[3]
  local body = #texts == 3 and texts[2] or table.concat(texts, " ", 2)
  local channel = title:find("有人@我", 1, true) and "mention" or group and "group" or "message"
  if title == "" then title = "QQ" end
  if group then title = title .. " · " .. group end
  return {
    channel = channel,
    view = {
      compact = { leading = small, trailing = ui.text(title) },
      expanded = { size = "s", leading = icon, center = p.titles(title, body ~= "" and body or "收到一条新消息") },
    },
  }
end

island.preview(function(request)
  local samples = {
    message = { "小林", "明天一起去骑车吗？" },
    group = { "小林", "明早八点在公园门口集合吧", "周末骑行群" },
    mention = { "[有人@我] 小林", "记得带上头盔", "周末骑行群" },
  }
  local texts = samples[request.channel]
  return texts and message(texts)
end)

local alerts = {}
local function show(item)
  -- 同一条系统通知用同一 Alert ID 原位替换；超时后释放句柄。
  local id = item.id
  local spec = message(item.texts)
  spec.id = id
  spec.on_end = function() alerts[id] = nil end
  alerts[id] = island.alert(spec)
end

island.notifications.watch({source = "QQ"}, function(batch)
  for _, id in ipairs(batch.removed) do
    if alerts[id] then alerts[id]:dismiss(); alerts[id] = nil end
  end
  for _, item in ipairs(batch.added) do show(item) end
  for _, item in ipairs(batch.updated) do show(item) end
end)
