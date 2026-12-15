--[[
==IslandPlugin==
@id          qq
@name        QQ 消息
@description 好友、群、频道、新邮件和运营活动提醒可单独开关，点击提醒在 QQ 中查看
@version     0.1.2
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        qq.store/icon.png
==/IslandPlugin==

==Channels==
message = { label = "好友消息", kind = "alert", level = "banner" }
group = { label = "群消息", kind = "alert", level = "banner" }
guild = { label = "频道消息", kind = "alert", level = "banner" }
mail = { label = "新邮件提醒", kind = "alert", level = "banner" }
campaign = { label = "运营活动提醒", kind = "alert", level = "banner" }
==/Channels==
]]
local ui = island.ui
local p = require "island.presentation"
local icon = "qq.store/icon.png"
local function image(source, size)
  return ui.image(source, { size = size, corner = size / 2, fit = "cover", fallback = icon })
end
local small, large = image(icon, 22), image(icon, 48)

local chats = { ["1"] = "message", ["2"] = "group", ["4"] = "guild" }
local function classify(item)
  -- QQNT 的协议路由优先于文本布局；@我 跟随原会话。
  local route = item.activation
  if route then
    if route.subcmd == "openEmail" then return "mail" end
    if route.subcmd == "openGuildMsg" or route.subcmd == "openGuildVoiceMic" then return "guild" end
    if chats[route.chattype] then return chats[route.chattype] end
  end
  local texts = item.texts
  -- QQNT 的海报只有正文图和一段文字，聊天头像不算正文图。
  if item.has_inline_image and #texts <= 1 then return "campaign" end
  if texts[1] and texts[1]:match("^新邮件来自 .") then return "mail" end
  -- 频道发言邀请的协议在「去发言」子按钮上，整条通知只有固定的三段式文案。
  if texts[1] == "频道私信" or (#texts == 3 and texts[2] == "轮到你发言啦，"
      and texts[3] == "快回到房间开麦发言吧~") then return "guild" end
  if #texts == 3 and texts[3] ~= "" then return "group" end
  -- shortcut: 无路由的双段群消息、纯文字活动可能与私聊相同，确认稳定标记后再细分。
  return "message"
end

local function message(texts, channel, avatar)
  local title = texts[1] or ""
  local body
  if channel == "campaign" then
    title, body = "运营活动提醒", title ~= "" and title or "QQ 有新活动"
  elseif channel == "group" and #texts == 3 and texts[3] ~= "" then
    -- 三段式群消息依次是发送者、正文、群名；其他布局保留全部正文。
    title, body = title ~= "" and title .. " · " .. texts[3] or texts[3], texts[2]
  else
    body = table.concat(texts, " ", 2)
  end
  if title == "" then title = "QQ" end
  if body == "" then body = "收到一条新消息" end
  -- 无头像时复用随包 QQ 图标；坏图由 ui.image 的 fallback 处理。
  local photo = avatar and { bytes = avatar }
  return {
    compact = { leading = photo and image(photo, 22) or small, trailing = ui.text(title) },
    expanded = { size = "s", leading = photo and image(photo, 48) or large, center = p.titles(title, body) },
  }
end

local function open_qq(activate)
  if activate and activate() then return end
  -- 原动作不可用时只打开注册的 QQ，不把通知内容传给 Shell。
  local ffi = require "ffi"
  ffi.cdef[[intptr_t __stdcall ShellExecuteA(void *, const char *, const char *, const char *, const char *, int);]]
  if ffi.load("shell32").ShellExecuteA(nil, "open", [[shell:AppsFolder\QQ]], nil, nil, 1) <= 32 then
    island.alert { view = message({ "无法打开 QQ", "请检查是否已安装 QQ" }) }
  end
end

island.preview(function(request)
  local samples = {
    message = { "小林", "明天一起去骑车吗？" },
    group = { "小林", "明早八点在公园门口集合吧", "周末骑行群" },
    guild = { "城市骑行频道", "阿远：周末路线已更新" },
    mail = { "新邮件来自 小林", "周末骑行路线图" },
    campaign = { "春日骑行打卡活动开始了" },
  }
  local texts = samples[request.channel]
  return texts and { view = message(texts, request.channel) }
end)

local alerts = {}
local function show(item)
  -- 同一条系统通知用同一 Alert ID 原位替换；超时后释放句柄。
  local id, channel, activate = item.id, classify(item), item.activate
  alerts[id] = island.alert {
    id = id, channel = channel, view = message(item.texts, channel, item.avatar),
    on_click = function() open_qq(activate) end,
    on_end = function() alerts[id] = nil end,
  }
end

island.notifications.watch({
  source = "QQ", default_enabled = true, activation_keys = { "subcmd", "chatType" },
  activation_origins = { "ntqq-notification://ExternalCommand", "guild-notification://ExternalCommand" },
}, function(batch)
  for _, id in ipairs(batch.removed) do
    if alerts[id] then alerts[id]:dismiss(); alerts[id] = nil end
  end
  for _, item in ipairs(batch.added) do show(item) end
  for _, item in ipairs(batch.updated) do show(item) end
end)
