--[[
==IslandPlugin==
@id          weather
@name        天气
@description 手选城市，查看当前天气、风和未来六小时的降水预报
@version     0.1.0
@author      Island
@api         1
@min_host    0.2.0
@icon        Cloud
==/IslandPlugin==

==Settings==
city = { type = "custom", label = "天气城市", default = {} }
==/Settings==

==Channels==
forecast = { kind = "activity", label = "天气与降水", resident = "always" }
==/Channels==
]]
local ui, p = island.ui, require "island.presentation"
local color, gap = p.color, p.gap
local sky_blue, gold, ice = "#85D9FF", "#FFD479", "#D9F2FF"
local act, refresh
local conditions = {
    [0] = "晴", [1] = "晴间少云", [2] = "多云", [3] = "阴", [45] = "雾", [48] = "雾凇",
    [51] = "毛毛雨", [53] = "毛毛雨", [55] = "毛毛雨", [56] = "冻毛毛雨", [57] = "冻毛毛雨",
    [61] = "小雨", [63] = "中雨", [65] = "大雨", [66] = "冻雨", [67] = "强冻雨",
    [71] = "小雪", [73] = "中雪", [75] = "大雪", [77] = "米雪", [80] = "阵雨",
    [81] = "较强阵雨", [82] = "强阵雨", [85] = "阵雪", [86] = "强阵雪",
    [95] = "雷暴", [96] = "雷暴伴冰雹", [97] = "强雷暴", [99] = "雷暴伴强冰雹",
}
local winds = { "北风", "东北风", "东风", "东南风", "南风", "西南风", "西风", "西北风" }

local function scene(code)
    if not conditions[code] then return "unknown" end
    if code <= 1 then return "clear" end
    if code == 2 then return "cloud" end
    if code == 3 then return "overcast" end
    if code <= 48 then return "fog" end
    if code >= 95 then return "storm" end
    if code >= 85 or code >= 71 and code <= 77 then return "snow" end
    return "rain"
end

local function disc(g, x, y, r, tint)
    g:rect(x - r, y - r, r * 2, r * 2, { corner = r, color = tint })
end

local function icon(kind, day, size)
    return ui.canvas(64, 64, function(g)
        if kind == "clear" or kind == "cloud" then
            local x, y, r = 22, 20, 12
            if kind == "clear" then x, y, r = 32, 32, 18 end
            if day then
                for i = 1, 8 do
                    local a = math.pi * i / 4
                    local dx, dy = math.cos(a), math.sin(a)
                    g:line(x + (r + 4) * dx, y + (r + 4) * dy, x + (r + 9) * dx, y + (r + 9) * dy,
                        { color = gold, width = 3 })
                end
                disc(g, x, y, r, g:linear_gradient(0, y - r, 0, y + r, {{0, "#FFF6BD"}, {1, "#FFAE36"}}))
            else
                disc(g, x, y, r + 3, ice)
                disc(g, x + 8, y - 6, r + 1, color.background)
                disc(g, x + 12, y - 6, 2.5, ice)
            end
            if kind == "clear" then return end
        end
        local y = kind == "cloud" and 46 or kind == "overcast" and 42 or 36
        local cloud = g:linear_gradient(0, 8, 0, y + 8, {{0, color.primary}, {1, "#B4CFE5"}})
        disc(g, 18, y - 3, 12, cloud)
        disc(g, 34, y - 10, 17, cloud)
        disc(g, 49, y - 2, 11, cloud)
        g:rect(18, y - 5, 31, 14, { color = cloud })
        if kind == "storm" then
            g:fill({{32, 37}, {23, 51}, {32, 51}, {28, 62}, {43, 45}, {35, 45}, {41, 37}}, { color = gold })
        elseif kind == "fog" then
            for i = 0, 1 do g:rect(10 + i * 8, 49 + i * 7, 36, 4, { corner = 2, color = ice }) end
        elseif kind == "snow" or kind == "rain" then
            for x = 20, 48, 14 do
                if kind == "snow" then disc(g, x, x == 34 and 57 or 52, 3.5, ice)
                else g:line(x, 48, x - 4, 59, { color = sky_blue, width = 4 }) end
            end
        end
    end, { key = "sky", frame = { w = size, h = size } })
end

local function backdrop(kind, day)
    local clear, snow, rain = kind == "clear", kind == "snow", kind == "rain" or kind == "storm"
    local tint = clear and (day and "#195384" or "#191C4B") or snow and "#34546E"
        or kind == "storm" and "#41365E" or rain and "#164269" or "#354957"
    local sky = ui.canvas(432, 140, function(g)
        local gradient = g:linear_gradient(0, 0, 260, 140, {{0, tint}, {1, day and "#101F30" or "#090D22"}})
        g:rect(0, 0, 432, 140, { color = gradient })
        if clear then
            local glow = g:radial_gradient(216, 28, 86, {{0, day and "#FFC75C66" or "#A5BCFF55"}, {1, "#00000000"}})
            g:rect(0, 0, 432, 140, { color = glow })
            disc(g, 216, 28, 13, day and "#FFE69099" or "#CEDDFF88")
        end
        if not day and not rain then
            for i = 1, 28 do disc(g, i * 137 % 432, i * i * 7 % 90, i % 3 == 0 and 1 or 0.6, "#D9F2FF88") end
        end
    end, { key = "horizon" })
    -- 图元留在单个图块内，回卷时由宿主裁剪并拼接，Lua 不做逐帧更新。
    local motion = ui.canvas(432, 140, function(g)
        if snow or rain then
            local seed = 1583
            for i = 1, 56 do
                seed = seed * 48271 % 2147483647
                local x, y = 7 + i * 7.4, 3 + seed % 118
                if snow then
                    disc(g, x, y, 0.8 + i % 4 * 0.4, i % 3 == 0 and "#D9F2FF6E" or "#D9F2FF38")
                else
                    g:line(x, y, x - 3, y + 7 + i % 10, { width = 1 + i % 2 * 0.5, color = "#91CFFF42" })
                end
            end
        else
            for i = 1, 8 do
                local x, y, r = 52 + (i * 151 % 328), i * 31 % 80, 30 + i % 5 * 5
                disc(g, x, y, r, g:radial_gradient(x, y, r, {{0, "#C9E6FF38"}, {1, "#C9E6FF00"}}))
            end
            if kind == "fog" then
                for i = 1, 6 do g:rect(13 * i * i % 300, 18 * i, 100, 4, { corner = 2, color = "#D9F2FF18" }) end
            end
        end
    end, { key = "air", scroll = { axis = (snow or rain) and "y" or "x",
        period_ms = snow and 4800 or rain and 1050 or clear and 36000 or 22000 } })
    local shade = ui.canvas(432, 140, function(g)
        for _, axis in ipairs({{0, 0, 432, 0}, {0, 0, 0, 140}}) do
            local fade = g:linear_gradient(axis[1], axis[2], axis[3], axis[4],
                {{0, color.background}, {0.08, "#00000012"}, {0.92, "#00000012"}, {1, color.background}})
            g:rect(0, 0, 432, 140, { color = fade })
        end
    end, { key = "edges" })
    return sky, motion, shade
end

local function number(x, low, high)
    if type(x) == "number" and x >= low and x <= high then return x end
end

local function clock(value)
    if type(value) == "string" and value:match("^%d%d%d%d%-%d%d%-%d%dT[0-2]%d:[0-5]%d$")
        and value:sub(12, 13) < "24" then return value:sub(12) end
end

local function decode(data)
    local c = data and data.current
    if type(c) ~= "table" or not clock(c.time) or not number(c.temperature_2m, -150, 100) then return end
    local direction = number(c.wind_direction_10m, 0, 360)
    local speed = number(c.wind_speed_10m, 0, 200)
    local s = {
        at = clock(c.time), day = c.is_day == 1, kind = scene(c.weather_code),
        weather = conditions[c.weather_code] or "天气未知", temperature = ("%.0f°"):format(c.temperature_2m):gsub("^-0°", "0°"),
        wind = speed == 0 and "静风" or direction and winds[math.floor(direction / 45 + 0.5) % 8 + 1] or "风向 —",
        speed = speed and ("%.1f m/s"):format(speed) or "— m/s", hours = {},
    }
    local h = type(data.hourly) == "table" and data.hourly or {}
    -- 首个整点结束的时段已过去。其余各列按原始下标对齐，缺测不能当成零。
    for i = 2, 7 do
        local at = type(h.time) == "table" and clock(h.time[i])
        local function read(column, max)
            if at and type(column) == "table" then return number(column[i], 0, max) end
        end
        local rain, showers = read(h.rain, 1000), read(h.showers, 1000)
        s.hours[i - 1] = { at = at or "—", chance = read(h.precipitation_probability, 100),
            rain = rain and showers and rain + showers }
    end
    return s
end

local function caption(value)
    return ui.text(value, { style = "caption", color = color.secondary })
end

local function chart(hours)
    local times, chances, amounts = {}, {}, {}
    for i, hour in ipairs(hours) do
        local function cell(child) return ui.zstack { frame = { w = "fill" }, child } end
        times[i] = cell(ui.text(hour.at, { style = "caption", color = color.primary }))
        chances[i] = cell(ui.text(hour.chance and ("%.0f%%"):format(hour.chance) or "—",
            { style = "metric", color = sky_blue, transition = "numeric" }))
        amounts[i] = cell(caption(hour.rain and ("%.1f"):format(hour.rain) or "—"))
    end
    local curve = ui.canvas(336, 24, function(g)
        local fill = g:linear_gradient(0, 0, 0, 24, {{0, "#85D9FF52"}, {1, "#85D9FF00"}})
        local px, py
        for i, hour in ipairs(hours) do
            if hour.chance then
                local x, y = (i - 0.5) * 56, 21 - 0.18 * hour.chance
                if px then
                    g:fill({{px, py}, {x, y}, {x, 24}, {px, 24}}, { color = fill })
                    g:line(px, py, x, y, { color = sky_blue, width = 1.5 })
                end
                disc(g, x, y, 2.5, ice)
                px, py = x, y
            else px = nil end
        end
    end, { key = "probability", frame = { w = "fill", h = 24 } })
    return ui.hstack {
        ui.vstack { spacing = 4, align = "start", frame = { w = 64 },
            caption("当地时间"), ui.spacer(0, { frame = { h = 24 } }), ui.text("降水概率", { style = "metric" }), caption("雨量 mm") },
        ui.vstack { spacing = 4, frame = { w = "fill" }, ui.hstack(times), curve, ui.hstack(chances), ui.hstack(amounts) },
    }
end

local function source()
    -- 只打开固定的署名链接，不接受服务端返回的 URL。
    local ffi = require "ffi"
    ffi.cdef[[intptr_t __stdcall ShellExecuteA(void *, const char *, const char *, const char *, const char *, int);]]
    if ffi.load("shell32").ShellExecuteA(nil, "open", "https://open-meteo.com/", nil, nil, 1) <= 32 then
        act:set { source_error = true }
    end
end

local function reload(s)
    return ui.button(ui.symbol("Refresh", { size = p.size.icon }), function() refresh(true) end, {
        key = "refresh:" .. (s.revision or 0), accessible_name = "刷新天气",
        frame = { w = p.size.control, h = p.size.control }, loading = s.loading,
    })
end

local function view(s)
    local d = s.data
    if not d then
        local title = s.city and s.city.name or "天气"
        local status = not s.city and "请在插件偏好中选择城市" or s.failed and "暂时无法获取天气，请重试" or "正在获取天气…"
        return p.activity { size = "s", icon = s.city and "Cloud" or "Location", color = sky_blue,
            title = title, subtitle = status, trailing = s.city and reload(s) or nil,
            status = ui.text(not s.city and "选城市" or s.failed and "暂无数据" or "更新中") }
    end
    local function temperature(style)
        return ui.text(d.temperature, { key = "temperature", style = style, transition = "numeric", shrink = false })
    end
    local warning = s.failed and ui.symbol("Warning", { key = "stale", size = p.size.icon, color = color.warning }) or nil
    local bottom
    if s.expanded then
        local sky, air, edges = backdrop(d.kind, d.day)
        bottom = ui.zstack { sky, air, edges,
            ui.vstack { frame = { w = "fill" }, padding = { x = 16 }, spacing = gap.controls,
                ui.hstack { spacing = gap.inline,
                    warning,
                    ui.text(s.failed and "更新失败" or "逐时预报", { style = "title", color = s.failed and color.warning or color.primary }),
                    caption(s.source_error and "见插件偏好" or s.failed and d.at or d.at .. " 更新"),
                    ui.spacer(0),
                    ui.button(ui.text("Open-Meteo", { style = "caption", color = color.primary }), source, {
                        key = "source", accessible_name = "打开天气数据来源 Open-Meteo",
                        frame = { w = 84, h = p.size.control } }),
                    reload(s) },
                chart(d.hours),
            },
        }
    end
    local small = icon(d.kind, d.day, p.size.cover)
    local reading = temperature("metric")
    if warning then reading = ui.hstack { spacing = gap.inline, reading, warning } end
    return {
        compact = { leading = small, trailing = reading }, minimal = small,
        expanded = { size = "xl", leading = icon(d.kind, d.day, 58),
            center = ui.hstack { spacing = gap.columns, p.titles(s.city.name, d.weather), ui.spacer(0), temperature("kpi") },
            trailing = ui.vstack { align = "end", spacing = gap.title,
                ui.text(d.wind, { style = "title" }), ui.text(d.speed, { style = "subtitle", color = color.secondary }) },
            bottom = bottom },
    }
end

local function sample()
    local current = { weather_code = 80, is_day = 1, temperature_2m = 23.1, time = "2026-06-12T14:15",
        wind_speed_10m = 3.6, wind_direction_10m = 135 }
    local hourly = {
        time = {"2026-06-12T14:00", "2026-06-12T15:00", "2026-06-12T16:00", "2026-06-12T17:00",
            "2026-06-12T18:00", "2026-06-12T19:00", "2026-06-12T20:00"},
        precipitation_probability = {70, 85, 90, 65, 45, 30, 15},
        rain = {1.5, 2.1, 2.6, 1.2, 0.7, 0.2, 0},
        showers = {0, 0.3, 1, 0, 0.1, 0, 0},
    }
    local city = { name = "杭州" }
    return { accent = sky_blue, view = view { city = city, expanded = true, data = decode { current = current, hourly = hourly } } }
end

island.preview(function(r)
    if r.kind == "activity" and r.channel == "forecast" then return sample() end
end)

local http, json = require "island.http", require "island.json"

local function request(url, done)
    local active = true
    local function receive(reply)
        if not active then return end
        active = false
        local value = reply and reply.status == 200 and json.decode(reply.body)
        done(type(value) == "table" and value or nil)
    end
    local cancel = http.request_async({ url = url, timeout_ms = 10000 }, receive)
    if not cancel then receive(); return end
    return function() active = false; cancel() end
end

local function label(value)
    return type(value) == "string" and #value <= 160 and value:find("%S") and not value:find("%c") and value
end

local function city(value)
    if type(value) == "table" and label(value.name) and number(value.latitude, -90, 90)
        and number(value.longitude, -180, 180) then return value end
    return false
end

local visible, pending, timer
local due = 0
local forecast = "https://api.open-meteo.com/v1/forecast?latitude=%.5f&longitude=%.5f"
    .. "&current=temperature_2m,weather_code,is_day,wind_speed_10m,wind_direction_10m"
    .. "&hourly=precipitation_probability,rain,showers&timezone=auto&wind_speed_unit=ms&forecast_hours=7"

local function stop()
    if pending then pending(); pending = nil end
    if timer then timer:cancel(); timer = nil end
end

refresh = function(force)
    local place = act.state.city
    if not visible or not place or pending then return end
    if timer then
        if not force then return end
        timer:cancel()
        timer = nil
    end
    local wait = due - os.time()
    if not force and wait > 0 and wait <= 900 then
        timer = island.after(wait * 1000, function() timer = nil; refresh() end)
        return
    end
    act:set { loading = true, source_error = false }
    pending = request(forecast:format(place.latitude, place.longitude), function(data)
        pending, due = nil, os.time() + 900
        local result = decode(data)
        act:set { data = result or act.state.data, failed = not result, loading = false }
        refresh()
    end)
end

local function apply(place)
    local old = act.state.city
    if old == place or old and place and old.latitude == place.latitude and old.longitude == place.longitude
        and old.name == place.name then return end
    stop()
    due = 0
    act:set { city = place, revision = (act.state.revision or 0) + 1, data = false, failed = false, loading = false }
    refresh()
end

act = island.activity {
    id = "forecast", channel = "forecast", accent = sky_blue, view = view,
    state = { city = city(island.settings.city), expanded = false },
}
island.on("settings", function(settings) apply(city(settings.city)) end)
island.on("presentation", function(id, mode)
    if id ~= "forecast" then return end
    visible = mode
    if not visible then stop() end
    if act.state.expanded ~= (mode == "expanded") or not visible and act.state.loading then
        act:set { expanded = mode == "expanded", loading = visible and act.state.loading or false }
    end
    refresh()
end)
island.on("unload", stop)

local prefs = island.prefs
local function mount(ctx)
    local query, results, notice, search = "", {}
    local function reset()
        if search then search(); search = nil end
        notice, results = nil, {}
    end
    local function save(place)
        local ok, value
        if place then ok, value = pcall(ctx.config.set, "city", place)
        else ok, value = pcall(ctx.config.reset, "city") end
        if ok then
            reset()
            query = ""
            apply(city(value))
        else notice = "无法保存城市，请重试" end
        ctx.session:set {}
    end
    local function lookup()
        reset()
        local term = label(query:match("^%s*(.-)%s*$"))
        if not term then
            notice = "请输入城市名称，最多 160 字节"
            return ctx.session:set {}
        end
        local encoded = term:gsub("[^A-Za-z0-9_.~-]", function(c) return ("%%%02X"):format(c:byte()) end)
        search = request("https://geocoding-api.open-meteo.com/v1/search?language=zh&count=5&name=" .. encoded, function(data)
            if not ctx.session:is_open() then return end
            search = nil
            local list = data and data.results
            if type(list) == "table" then
                for i = 1, 5 do
                    local item = city(list[i])
                    if item then
                        local region = {}
                        for _, key in ipairs({"admin2", "admin1", "country"}) do
                            if label(item[key]) and item[key] ~= item.name then region[#region + 1] = item[key] end
                        end
                        results[#results + 1] = { name = item.name, region = table.concat(region, " · "),
                            latitude = item.latitude, longitude = item.longitude }
                    end
                end
            end
            if #results == 0 then notice = data and "未找到城市，试试加上省份" or "搜索失败，请重试" end
            ctx.session:set {}
        end)
        ctx.session:set {}
    end
    return {
        actions = {
            edit = function(text) reset(); query = text; ctx.session:set {} end,
            search = lookup,
        },
        view = function()
            local current = city(ctx.settings.city)
            local rows = {
                prefs.row { title = current and current.name or "未选择城市", icon = "Location",
                    description = current and label(current.region) or nil,
                    trailing = current and prefs.action { label = "清除", on_click = function() save(nil) end } or nil },
                prefs.text { id = "query", label = "城市名称", value = query, placeholder = "例如 杭州", on_change = "edit" },
                prefs.action { label = "搜索城市", icon = "Search", on_click = "search", loading = search ~= nil },
            }
            if notice then rows[#rows + 1] = prefs.callout { title = notice, tone = "warning" } end
            for _, item in ipairs(results) do
                rows[#rows + 1] = prefs.row { title = item.name, description = label(item.region) or nil,
                    trailing = prefs.action { label = "选用", on_click = function() save(item) end } }
            end
            return prefs.page { tabs = {{ id = "weather", title = "天气城市", children = {
                prefs.section { title = "选择城市", children = rows,
                    description = "搜索时向 Open-Meteo 发送搜索词。选定后只用城市中心坐标查询天气，不读取设备位置。" },
                prefs.section { title = "数据来源", description = "免费接口仅限非商业使用。天气值已取整或换算，雨量合计降雨与阵雨。", children = {
                    prefs.link { label = "天气数据 · Open-Meteo", url = "https://open-meteo.com/" },
                    prefs.link { label = "地名数据 · GeoNames", url = "https://www.geonames.org/" },
                    prefs.link { label = "署名许可 · CC BY 4.0", url = "https://creativecommons.org/licenses/by/4.0/" },
                    prefs.link { label = "使用条款与隐私", url = "https://open-meteo.com/en/terms" },
                } },
            } }} }
        end,
        close = reset,
    }
end
island.preferences { mount = mount }
