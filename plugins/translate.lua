--[[
==IslandPlugin==
@id          translate
@name        划词翻译
@description 选中文字后点击光标旁的「译」，将选区发送给所选翻译服务
@version     0.1.0
@author      Island
@api         1
@min_host    0.2.0
@icon        Globe
==/IslandPlugin==

==Settings==
[provider]
type = "select"
label = "翻译服务"
description = "点击「译」才发送选中文字。Google 网页翻译无需密钥，非官方接口可能受限。"
default = "google"
style = "dropdown"
options = [{ value = "google", label = "Google · 免密钥" }, { value = "deepl", label = "DeepL API" }]

[target]
type = "select"
label = "目标语言"
description = "自动识别原文语言。"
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

local function view(title, subtitle, body, size, controls)
  local mark = ui.text("译", { key = "mark", style = "title" })
  return {
    compact = { leading = mark }, minimal = mark,
    expanded = {
      size = size or "s",
      leading = ui.text("译", { key = "mark", style = "kpi", color = p.color.accent }),
      center = p.titles(title, subtitle), trailing = controls, bottom = body,
    },
  }
end

-- shortcut: 按 XL 七行的保守字数估算分页，宿主提供排版测量后改为按行分页。
local function paginate(text)
  local pages, start, count, prev, cut, tail = {}, 1, 0, "", nil, 0
  local sentence
  for pos, cp in utf8.codes(text) do
    local ch = utf8.char(cp)
    if count >= 72 then
      local ending = ("。！？"):find(prev, 1, true) or text:sub(pos - 2, pos - 1):match("[.!?] ")
      local word = prev == " " or (cp >= 0x3040 and cp <= 0x9fff)
      if (ending or not sentence and word) and not ("，。！？、；：）】》」”’…,.!?:;)"):find(ch, 1, true)
          and not ("（【《「“‘("):find(prev, 1, true) then
        cut, tail, sentence = pos, 0, ending
      end
    end
    if count >= 120 then
      local joined = cp == 0x200d or prev == "\u{200d}" or cp == 0xfe0f
          or (cp >= 0x300 and cp <= 0x36f) or (cp >= 0x1f3fb and cp <= 0x1f3ff)
      if cut or not joined or count >= 128 then
        if not cut then cut, tail = pos, 0 end
        pages[#pages + 1] = text:sub(start, cut - 1)
        start, count, cut, sentence = cut, tail, nil, nil
      end
    end
    count, prev, tail = count + 1, ch, tail + 1
  end
  pages[#pages + 1] = text:sub(start)
  return pages
end

local function result(text, source, session)
  local provider = providers[cfg.provider]
  local from = type(source) == "string" and #source <= 12
      and (source:match("^%a%a%a?$") or source:match("^(%a%a%a?)%-%a+$")) or "自动"
  local target = cfg.target == "zh" and "简体中文" or "英语"
  local pair = from:upper() .. " → " .. target
  text = text:gsub("[\r\n\t]+", " "):gsub("\u{2028}", " "):gsub("\u{2029}", " ")
  local count = utf8.len(text)
  if count <= 12 then return view(text, provider.name .. " · " .. pair) end
  local pages = paginate(text)
  local two_lines = count <= 32 or (#text == count and count <= 40)
  local size = two_lines and "m" or count <= 72 and "l" or "xl"
  local function page(n)
    local controls, subtitle = nil, provider.name
    if #pages > 1 then
      subtitle = subtitle .. "  ·  " .. n .. " / " .. #pages
      local function arrow(index, icon, label)
        return ui.button(ui.symbol(icon), function()
          if active == session then session.handle:update { view = page(index) } end
        end, { key = icon, accessible_name = label, disabled = not pages[index] })
      end
      controls = ui.hstack { spacing = p.gap.controls,
        arrow(n - 1, "ChevronLeft", "上一页"), arrow(n + 1, "ChevronRight", "下一页") }
    end
    return view(pair, subtitle, ui.text(pages[n], { key = "translation", style = "title", lines = 7 }), size, controls)
  end
  return page(1)
end

island.preview(function(request)
  if request.kind == "activity" and request.channel == "default" then
    local en = cfg.target == "en"
    local sample = en and "A blue kite rises above the trees." or "蓝色的风筝越过树梢，迎着晚风缓缓升高。"
    return { view = result(sample, en and "zh" or "en"), accent = p.color.accent }
  end
end)

local function finish(dismiss)
  local old = active
  active = nil
  if not old then return end
  old.key = nil
  if old.cancel then old.cancel() end
  if dismiss then old.handle:dismiss() end
end

local function translate(session)
  if active ~= session then return end
  local provider = providers[cfg.provider]
  local function fail(message)
    session.handle:update { view = view(message, provider.name) }
  end
  local function received(reply, err)
    if active ~= session then return end
    session.cancel = nil
    if err == "timeout" then return fail("请求超时，请稍后重试") end
    if not reply then return fail("连接失败，请检查网络") end
    if reply.status == 429 then return fail("请求受限，请稍后重试") end
    if provider.secret and reply.status == 456 then return fail("请检查翻译额度") end
    if provider.secret and (reply.status == 401 or reply.status == 403) then
      return fail("请检查偏好中的密钥")
    end
    if reply.status ~= 200 then return fail("服务不可用，请稍后重试") end
    -- 500 个码点的短选区不接受异常大的响应，避免解析和分页长时间占用插件线程。
    if #reply.body > 65536 then return fail("译文过长，请分段选择") end
    local data = json.decode(reply.body)
    local text, source
    if type(data) == "table" then text, source = provider.parse(data) end
    if type(text) ~= "string" or not text:find("%S") or text:find("%z") then
      return fail("译文无效，请稍后重试")
    end
    if #text > 16384 then return fail("译文过长，请分段选择") end
    session.handle:update { view = result(text, source, session) }
  end

  if provider.secret then
    local slot = cfg[provider.secret]
    local ok, value = pcall(island.secrets.get, slot ~= "" and slot or provider.secret)
    if not ok or not value or not value:match("^[!-~]+$") then return fail("请在偏好中配置密钥") end
    session.key = value
  end
  local function selected(text, err)
    if active ~= session then return end
    local key = session.key
    session.key, session.cancel = nil, nil
    if err == "too_long" then return fail("最多 500 字，请缩短选区") end
    if err or not text or not text:find("%S") then return fail("选区失效，请重新选择") end
    local request = provider.request(text, cfg.target, key)
    if not request then return fail("选区无效，请重新选择") end
    local ok, cancel = pcall(http.request_async, request, received)
    if not ok or not cancel then return fail("请求失败，请稍后重试") end
    session.cancel = cancel
  end
  session.cancel = selection.read(session.token, selected)
  if not session.cancel then
    session.key = nil
    fail("选区失效，请重新选择")
  end
end

local stop = selection.watch(function(token)
  if active and active.token == token then return end
  finish(true)
  if not token then return end
  local session = { token = token }
  active = session
  session.handle = island.transient {
    view = view("正在翻译…", providers[cfg.provider].name), accent = p.color.accent,
    on_expand = function() translate(session) end,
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
