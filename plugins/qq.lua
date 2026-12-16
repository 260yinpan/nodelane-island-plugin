--[[
==IslandPlugin==
@id          qq
@name        QQ 消息
@description 好友、群、频道、新邮件和运营活动提醒可单独开关，有待处理消息时点带红点的 QQ 图标查看
@version     0.2.1
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        qq.store/icon.png
==/IslandPlugin==

==Channels==
inbox = { label = "积压通知", kind = "activity", resident = "on_demand" }
message = { label = "好友消息", kind = "alert", level = "banner" }
group = { label = "群消息", kind = "alert", level = "banner" }
guild = { label = "频道消息", kind = "alert", level = "banner" }
mail = { label = "新邮件提醒", kind = "alert", level = "banner" }
campaign = { label = "运营活动提醒", kind = "alert", level = "banner" }
==/Channels==
]]
local ui = island.ui
local p = require "island.presentation"
local icon, mail = "qq.store/icon.png", "qq.store/mail.png"
local function images(source)
  -- 邮箱保留应用图标的圆角方形，避免圆形头像裁掉信封四角。
  local function image(size)
    return ui.image(source, { size = size, corner = source == mail and size / 4 or size / 2,
      fit = "cover", fallback = icon })
  end
  return { small = image(22), list = image(30), large = image(48) }
end
local qq, envelope = images(icon), images(mail)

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

-- 只识别 QQ 附在标题或正文开头的标记，普通聊天里提到「@我」不计入。
local prefix, blue = "^%[有人@我%]%s*", "#73CBFF"
local function notification(item, channel)
  local texts = item.texts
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
  local photo = channel == "mail" and envelope or item.avatar and images { bytes = item.avatar } or qq
  return { id = item.id, channel = channel, title = title, body = body, activate = item.activate, photo = photo,
    mention = channel ~= "mail" and (title:find(prefix) or body:find(prefix)) }
end

local function message(row)
  return {
    compact = { leading = row.photo.small, trailing = ui.text(row.title) },
    expanded = { size = "s", leading = row.photo.large, center = p.titles(row.title, row.body) },
  }
end

local function open_qq(activate)
  if activate and activate() then return true end
  -- 原动作不可用时只打开注册的 QQ，不把通知内容传给 Shell。
  local ffi = require "ffi"
  ffi.cdef[[intptr_t __stdcall ShellExecuteA(void *, const char *, const char *, const char *, const char *, int);]]
  if ffi.load("shell32").ShellExecuteA(nil, "open", [[shell:AppsFolder\QQ]], nil, nil, 1) > 32 then return true end
  island.alert { view = message { title = "无法打开 QQ", body = "请检查是否已安装 QQ", photo = qq } }
  return false
end

local pending, sequence = {}, 0
local inbox, publish

local function remove(id)
  for i, row in ipairs(pending) do
    if row.id == id then return table.remove(pending, i) end
  end
end

local function entry(row)
  local function ignore()
    if remove(row.id) then publish() end
  end
  local function open()
    if open_qq(row.activate) then ignore() end
  end
  local title = row.mention and row.title:gsub(prefix, "") or row.title
  local body = row.mention and row.body:gsub(prefix, "") or row.body
  local name = row.mention and title .. "，提到我" or title
  local content = ui.hstack { frame = { w = "fill" }, padding = { x = 10 }, spacing = 8,
    row.photo.list, ui.vstack { frame = { w = "fill" }, align = "start", spacing = 1,
      ui.hstack { spacing = 4, ui.text(title), row.mention and ui.text("@我", { color = blue, shrink = false }) or nil },
      ui.text(body, { style = "caption", color = p.color.secondary }) },
    ui.text(row.time, { style = "caption", color = p.color.secondary, shrink = false }) }
  return ui.hstack { frame = { w = "fill" }, spacing = 8,
    ui.button(content, open, { key = "open:" .. row.id, accessible_name = "打开 " .. name,
      frame = { w = "fill", h = 44 } }),
    ui.button(ui.symbol("Dismiss", { size = 14, color = p.color.secondary }), ignore,
      { key = "ignore:" .. row.id, accessible_name = "忽略 " .. name }) }
end

-- 各种停靠方向共用企鹅和红点；展开时按同一 Key 迁入卡片。
local badge = ui.zstack { key = "source", align = "end", frame = { w = "fit" }, qq.small,
  ui.progress(1, { color = p.color.destructive, frame = { w = 8, h = 8 } }) }
local function inbox_view(s)
  -- 分页器最多八页，汇总仍包括尚未补位的消息。
  local count, mentions, pages = #s.rows, 0, { key = "pages" }
  for _, row in ipairs(s.rows) do
    if row.mention then mentions = mentions + 1 end
  end
  local summary = { count .. " 条待处理" }
  if mentions > 0 then
    summary[2], summary[3] = " · ", { text = mentions .. " 条提到我", color = blue }
  end
  for first = 1, math.min(count, 16), 2 do
    pages[#pages + 1] = ui.vstack { key = "page:" .. first, spacing = 8, frame = { w = "fill" },
      entry(s.rows[first]), s.rows[first + 1] and entry(s.rows[first + 1]) }
  end
  return {
    active = true, compact = { leading = badge, vertical = badge }, minimal = badge,
    expanded = {
      size = count == 1 and "m" or "l", leading = ui.zstack { key = "source", qq.large },
      center = ui.vstack { align = "start", spacing = 2, ui.text("QQ 通知", { style = "title" }),
        ui.text(summary, { style = "subtitle", color = p.color.secondary }) },
      trailing = count > 1 and ui.button(ui.text("全部忽略"), function() pending = {}; publish() end,
        { key = "clear", frame = { w = 78, h = 36 }, accessible_name = "忽略岛上的全部积压通知" }) or nil,
      bottom = #pages > 1 and ui.pager(pages) or pages[1],
    },
  }
end

publish = function()
  if #pending == 0 then
    if inbox then inbox:finish(); inbox = nil end
  elseif inbox then
    inbox:set { rows = pending }
  else
    inbox = island.activity { id = "inbox", channel = "inbox", state = { rows = pending }, view = inbox_view }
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
  if request.channel == "inbox" then
    local rows, times = {}, { "10:42", "10:41", "10:38", "10:36" }
    samples.group[1] = "[有人@我] 小林"
    for i, channel in ipairs { "group", "mail", "message", "guild" } do
      rows[i] = notification({ id = channel, texts = samples[channel] }, channel)
      rows[i].time = times[i]
    end
    return { view = inbox_view { rows = rows } }
  end
  local texts = samples[request.channel]
  return texts and { view = message(notification({ texts = texts }, request.channel)) }
end)

local alerts = {}
local function show(item)
  local id, channel = item.id, classify(item)
  local row = notification(item, channel)
  sequence = sequence + 1
  -- 系统通知不提供发送时间，在接收时记录，不能用横幅结束或翻页的时间。
  row.sequence, row.time = sequence, os.date("%H:%M")
  -- 同一通知已在列表里时同步替换内容和动作；改类则重新走新渠道的开关。
  local previous = remove(id)
  if previous and previous.channel == channel then
    table.insert(pending, 1, row)
    return true
  end
  alerts[id] = island.alert {
    id = id, channel = channel, view = message(row), ttl = 1,
    on_click = function() open_qq(row.activate) end,
    on_end = function(reason)
      alerts[id] = nil
      -- 只保留未处理的消息；用户关闭、渠道禁用或宿主隐藏时不补发。
      if channel ~= "campaign" and (reason == "timeout" or reason == "expired" or reason == "preempted") then
        -- 首条横幅可能晚于后续排队消息结束，按收到顺序倒排。
        local i = 1
        while pending[i] and pending[i].sequence > row.sequence do i = i + 1 end
        table.insert(pending, i, row)
        publish()
      end
    end,
  }
  return previous ~= nil
end

island.notifications.watch({
  source = "QQ", default_enabled = true, activation_keys = { "subcmd", "chatType" },
  activation_origins = { "ntqq-notification://ExternalCommand", "guild-notification://ExternalCommand" },
}, function(batch)
  local changed = false
  for _, id in ipairs(batch.removed) do
    if alerts[id] then alerts[id]:dismiss(); alerts[id] = nil end
    if remove(id) then changed = true end
  end
  for _, item in ipairs(batch.added) do changed = show(item) or changed end
  for _, item in ipairs(batch.updated) do changed = show(item) or changed end
  if changed then publish() end
end)
