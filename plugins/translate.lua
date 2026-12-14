--[[
==IslandPlugin==
@id          translate
@name        划词翻译
@description 选中文字后点击光标旁的「译」，将选区发送给所选翻译服务
@version     0.1.2
@author      Island
@api         1
@min_host    0.3.0
@icon        Globe
==/IslandPlugin==

==Settings==
[provider]
type = "select"
label = "翻译服务"
description = "点击「译」才向所选服务发送选中文字，长文分段发送。Google 网页翻译无需密钥，非官方接口可能受限。"
default = "google"
style = "dropdown"
options = [{ value = "google", label = "Google · 免密钥" }, { value = "deepl", label = "DeepL API" }]

[target]
type = "select"
label = "目标语言"
description = "自动识别原文，点击结果上的语言按钮可临时换目标并重新翻译。"
default = "zh"
options = [{ value = "zh", label = "简体中文" }, { value = "en", label = "英语" }]

[deepl_key]
type = "secret_ref"
label = "DeepL API 密钥"
description = "仅 DeepL 需要，保存在本机 Windows 凭据库。"
default = ""
==/Settings==

==Channels==
[default]
label = "划词翻译"
description = "在光标旁显示「译」，点击展开译文。"
kind = "activity"
resident = "on_demand"
==/Channels==
]]
local p = require "island.presentation"
local selection = require "island.selection"
local clipboard = require "island.clipboard"
local http = require "island.http"
local json = require "island.json"
local utf8 = require "island.utf8"
local ui, cfg = island.ui, island.settings
local active

local providers = {
  google = {
    name = "Google",
    request = function(text, target)
      local encoded = text:gsub("[^A-Za-z0-9_.~-]", function(b) return string.format("%%%02X", b:byte()) end)
      return {
        url = "https://translate.googleapis.com/translate_a/single?client=gtx&dt=t&dj=1",
        method = "POST",
        headers = { ["Content-Type"] = "application/x-www-form-urlencoded;charset=UTF-8" },
        body = "sl=auto&tl=" .. (target == "zh" and "zh-CN" or "en") .. "&q=" .. encoded,
      }
    end,
    parse = function(data)
      if type(data.sentences) ~= "table" then return end
      local parts, count = {}, 0
      for i, item in pairs(data.sentences) do
        if type(i) ~= "number" or type(item) ~= "table" then return end
        count = count + 1
        if type(item.trans) == "string" then
          parts[i] = item.trans
        elseif type(item.src_translit) == "string" then
          parts[i] = ""
        else
          return
        end
      end
      for i = 1, count do if not parts[i] then return end end
      return table.concat(parts), data.src
    end,
  },
  deepl = {
    name = "DeepL", secret = "deepl_key",
    request = function(text, target, key)
      local host = key:sub(-3) == ":fx" and "api-free.deepl.com" or "api.deepl.com"
      local quoted = json.quote(text)
      if not quoted then return end
      return {
        url = "https://" .. host .. "/v2/translate",
        method = "POST",
        headers = { ["Content-Type"] = "application/json", Authorization = "DeepL-Auth-Key " .. key },
        body = '{"text":[' .. quoted .. '],"target_lang":"' .. (target == "zh" and "ZH-HANS" or "EN-US") .. '"}',
      }
    end,
    parse = function(data)
      local item = type(data.translations) == "table" and data.translations[1]
      if type(item) == "table" then return item.text, item.detected_source_language end
    end,
  },
}

local languages = { zh = "简体中文", en = "英语" }

local function language(source)
  if type(source) ~= "string" or #source > 12 then return "自动" end
  local code = source:match("^%a%a%a?$") or source:match("^(%a%a%a?)%-%a+$")
  if code then return languages[code:lower()] or code:upper() end
  return "自动"
end

local function result_size(job)
  if job.long or (#job.original > 36 and utf8.len(job.original) > 20) then return "xl" end
  local length = utf8.len(job.translated)
  if length > 72 then return "xl" end
  return (length <= 32 or #job.translated <= 40) and "m" or "l"
end

local function result(job)
  local mark = ui.text("译", { key = "mark", style = "title" })
  local provider = providers[cfg.provider].name
  local other = job.target == "zh" and "en" or "zh"
  local switch = ui.button(ui.text(job.target == "zh" and "中" or "英", { style = "title" }),
    job.switch, { key = "target-" .. other, accessible_name = "翻译成" .. languages[other] })
  local action, leading, center, body, size
  if job.error then
    local hint = job.count > 0 and ("第 " .. (job.count + 1) .. " 段 · 点右侧续译") or provider .. " · 点右侧重试"
    center = p.titles(job.error, hint)
    action = ui.button(ui.symbol("Refresh"), job.resume, {
      key = "resume", accessible_name = job.count > 0 and "继续翻译" or "重新翻译",
    })
  else
    action = ui.button(ui.symbol(job.feedback == "已复制" and "Check" or "Copy"), job.copy, {
      key = "copy", accessible_name = "复制完整译文", disabled = not job.done,
    })
  end
  if job.count == 0 then
    leading = ui.text("译", { key = "mark", style = "kpi", color = p.color.accent })
    if job.reading then
      size = "xl"
      body = ui.scroll_text(job.reading, { key = "source", style = "title" })
      center = center or p.titles("正在译成" .. languages[job.target] .. "…", provider .. " · 原文")
    elseif not center then
      center = p.titles(job.long and "正在翻译第 1 段…" or "正在翻译…", provider .. " · " .. languages[job.target])
    end
  else
    local pair = job.from .. " → " .. languages[job.target]
    size = result_size(job)
    local source = job.show_source
    local text = source and job.original or job.translated
    local next_view = source and "译文" or "原文"
    leading = ui.button(ui.text(next_view, { color = p.color.accent, padding = { p.gap.controls, 0 } }),
      job.toggle, { key = source and "show-translation" or "show-source", accessible_name = "显示" .. next_view })
    if not center then
      local status = job.feedback or (not job.done and "已译 " .. job.count .. " 段 · 继续中")
      if size ~= "xl" and not source then
        center = ui.vstack { spacing = p.gap.title, align = "start",
          ui.text(status or pair .. " · " .. provider, { key = "pair", style = "subtitle", color = p.color.secondary }),
          ui.text(job.original, { key = "original", style = "label", lines = 2 }),
        }
      else
        center = p.titles(pair, status or provider .. (job.count > 1 and (" · 共 " .. job.count .. " 段") or ""))
      end
    end
    body = ui.scroll_text(text, { key = source and "source" or ("translation-" .. job.target), style = "title" })
  end
  return {
    compact = { leading = mark }, minimal = mark,
    expanded = {
      size = size or "s", leading = leading, center = center, bottom = body,
      trailing = ui.hstack { spacing = p.gap.controls, switch, action },
    },
  }
end

island.preview(function(request)
  if request.kind == "activity" and request.channel == "default" then
    local en = cfg.target == "en"
    local zh_text, en_text = "蓝色的风筝越过树梢。", "A blue kite rises."
    local function preview() end
    return { view = result {
      target = cfg.target, count = 1, done = true, from = en and languages.zh or languages.en,
      original = en and zh_text or en_text, translated = en and en_text or zh_text,
      switch = preview, copy = preview, toggle = preview,
    }, accent = p.color.accent }
  end
end)

local function cancel(session)
  local job = session.job
  session.job = nil
  if job.cancel then job.cancel() end
  job.key, job.cancel, job.part, job.cursor, job.original, job.translated, job.reading = nil
end

local function finish(dismiss)
  local old = active
  active = nil
  if not old then return end
  cancel(old)
  if dismiss then old.handle:dismiss() end
end

local function new_job(session, target)
  local provider = providers[cfg.provider]
  local job = { target = target, original = "", translated = "", count = 0 }
  session.job = job

  local function current()
    if active ~= session or session.job ~= job then return false end
    if selection.current(session.token) then return true end
    finish(true)
    return false
  end
  local function update()
    session.handle:update { view = result(job) }
  end
  function job.toggle()
    if not current() then return end
    job.show_source, job.feedback = not job.show_source, nil
    update()
  end
  function job.copy()
    if not current() or not job.done then return end
    local ok, written = pcall(clipboard.write, job.translated)
    job.feedback = ok and written and "已复制" or "复制失败，请重试"
    update()
  end
  function job.switch()
    if not current() then return end
    local reading = job.reading or (job.count > 0 and result_size(job) == "xl" and job.original)
    cancel(session)
    local next_job = new_job(session, target == "zh" and "en" or "zh")
    next_job.reading = reading
    session.handle:update { view = result(next_job) }
    next_job.resume()
  end

  function job.resume()
    if not current() or job.cancel or job.done then return end
    if job.error then job.error = nil; update() end
    local function fail(message)
      job.key, job.cancel, job.error = nil, nil, message
      update()
    end
    local function append(text, source)
      local part = job.part
      job.original = job.original .. part
      job.translated = job.translated .. (text or part)
      job.part, job.cancel = nil, nil
      if text then
        job.reading = nil
        local name = language(source)
        job.from = job.from and job.from ~= name and "多种语言" or name
        job.count = job.count + 1
      end
      job.done = not job.cursor
      if job.done and job.count == 0 then
        job.done, job.original, job.translated = false, "", ""
        return fail("请选择含文字的内容")
      end
      if job.count > 0 and (job.done or text) then update() end
      if job.cursor then job.resume() end
    end
    local function received(reply, err)
      if not current() then return end
      if err == "timeout" then return fail("请求超时") end
      if not reply then return fail("连接失败，请检查网络") end
      if reply.status == 429 then return fail("请求受限，请稍后重试") end
      if provider.secret and reply.status == 456 then return fail("请检查翻译额度") end
      if provider.secret and (reply.status == 401 or reply.status == 403) then
        return fail("请检查偏好中的密钥")
      end
      if reply.status ~= 200 then return fail("服务不可用") end
      -- JSON 模块最多解码 1 MiB，在复制单段响应前先拒绝超限数据。
      if #reply.body > 1024 * 1024 then return fail("服务响应过大") end
      local data = json.decode(reply.body)
      local text, source
      if type(data) == "table" then text, source = provider.parse(data) end
      if type(text) ~= "string" or not text:find("%S") or text:find("%z") then
        return fail("译文无效")
      end
      -- 有的服务丢弃首尾空白，段间的缩进和换行以选区为准。
      local head, tail = job.part:match("^%s*"), job.part:reverse():match("^%s*"):reverse()
      if head ~= "" then text = head .. text:gsub("^%s+", "") end
      if tail ~= "" then text = text:reverse():gsub("^%s+", ""):reverse() .. tail end
      append(text, source)
    end
    local function send()
      local key = job.key
      job.key = nil
      if not job.part:find("%S") then return append() end
      local request = provider.request(job.part, target, key)
      if not request then return fail("选区无效，请重新选择") end
      if not current() then return end
      local ok, stop = pcall(http.request_async, request, received)
      if not ok or not stop then return fail("请求失败") end
      job.cancel = stop
    end
    if provider.secret then
      local slot = cfg[provider.secret]
      local ok, value = pcall(island.secrets.get, slot ~= "" and slot or provider.secret)
      if not ok or not value or not value:match("^[!-~]+$") then return fail("请在偏好中配置密钥") end
      job.key = value
    end
    if job.part then return send() end
    job.cancel = selection.read(session.token, function(text, err, cursor)
      if not current() then return end
      if err or not text then return fail("选区读取失败") end
      job.part, job.cursor, job.cancel = text, cursor, nil
      if cursor and not job.long then
        job.long = true
        if not job.reading then update() end
      end
      send()
    end, job.cursor)
    if not job.cancel then fail("选区读取失败") end
  end
  return job
end

local stop = selection.watch(function(token)
  if active and active.token == token then return end
  finish(true)
  if not token then return end
  local session = { token = token }
  active = session
  local job = new_job(session, cfg.target)
  session.handle = island.transient {
    view = result(job), accent = p.color.accent,
    on_expand = function() if active == session then session.job.resume() end end,
    on_end = function() if active == session then finish(false) end end,
  }
end)
if not stop then error("无法监听文字选区，请重载插件") end
island.on("settings", function(settings)
  finish(true)
  cfg = settings
end)
island.on("unload", function()
  stop()
  finish(false)
end)
