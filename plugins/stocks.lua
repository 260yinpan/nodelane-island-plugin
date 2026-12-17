--[[
==IslandPlugin==
@id          stocks
@name        股票
@description 沪深京自选股、指数与场内 ETF，查看分时走势，设置到价和涨跌幅提醒
@version     0.1.1
@author      NodeLane
@api         1
@min_host    0.4.2
@icon        stocks.store/icon.png
@tags        A股 盯盘 自选 行情
==/IslandPlugin==

==Settings==
[watchlist]
type = "custom"
label = "自选股"
default = [
    { id = "shanghai", code = "sh000001" },
    { id = "shenzhen", code = "sz399001" },
    { id = "chinext", code = "sz399006" },
]

[discreet]
type = "toggle"
label = "低调模式"
description = "收起时只显示涨跌幅，提醒隐藏名称、代码和价格。展开自选股可查看详情。"
default = false
==/Settings==

==Channels==
quotes = { kind = "activity", label = "自选行情", resident = "always", description = "设为按需时，盘中收到当日行情后自动显示。" }
threshold = { kind = "alert", label = "到价与涨跌幅", level = "banner", description = "只提醒已设置的条件。点提醒切换关注的股票。" }
==/Channels==
]]
local ui, p, f = island.ui, require "island.presentation", require "island.forms"
local http, json = require "island.http", require "island.json"
local red, green, blue, gray = "#FF626D", "#36D69B", "#6AB6FF", p.color.secondary
local rows, focus, mode, act, alert = {}, 1
local pending, minutes, timer, refresh, select_stock

-- 纯数字按常用证券代码分配市场。000001 是平安银行，上证指数须带 sh。
local function symbol(value)
    if type(value) ~= "string" then return end
    local prefix, code = value:lower():match("^%s*(%a*)(%d%d%d%d%d%d)%s*$")
    if prefix == "" then
        if code:match("^[56]") then prefix = "sh"
        elseif code:match("^[48]") or code:match("^92") then prefix = "bj"
        elseif code:match("^[013]") then prefix = "sz" end
    end
    if prefix == "sh" or prefix == "sz" or prefix == "bj" then return prefix .. code end
end

local function limit(value, max)
    if type(value) ~= "string" or #value > 10 or not value:match("^%d+%.?%d*$") then return end
    local n = tonumber(value)
    if n and n > 0 and n <= max and not value:find("%.%d%d%d%d") then return n end
end

local function rules(v)
    return limit(v.upper, 999999), limit(v.lower, 999999), limit(v.swing, 100)
end

local function validate(v)
    local code = symbol(v.code)
    if not code then return { code = "请输入 6 位代码，可带 sh、sz 或 bj 前缀" } end
    local saved = false
    for _, other in ipairs(island.settings.watchlist) do
        if other.id == v.id then saved = true
        elseif symbol(other.code) == code then return { code = "已在自选中" } end
    end
    if not saved and #island.settings.watchlist >= 24 then return "最多添加 24 只自选" end
    local upper, lower, swing = rules(v)
    if v.upper ~= "" and not upper then return { upper = "请输入正数，最多三位小数" } end
    if v.lower ~= "" and not lower then return { lower = "请输入正数，最多三位小数" } end
    if lower and upper and lower >= upper then return { lower = "下限必须低于上限" } end
    if v.swing ~= "" and (not swing or v.swing:find("%.%d%d%d")) then
        return { swing = "请输入大于 0 且不超过 100 的百分数，最多两位小数" }
    end
end

local watchlist = f.entities {
    key = "watchlist", title = "自选与提醒", add_label = "添加自选", reorderable = true, toggleable = true,
    item = function(v)
        local code, labels = symbol(v.code), {}
        if not code then return { title = "请检查证券代码" } end
        local name, upper, lower, swing = code:upper(), rules(v)
        for _, row in ipairs(rows) do
            if row.code == code and row.q then name = row.q.name .. "   " .. name end
        end
        if upper then labels[#labels + 1] = "涨至 " .. upper end
        if lower then labels[#labels + 1] = "跌至 " .. lower end
        if swing then labels[#labels + 1] = "±" .. swing .. "%" end
        return { title = name, subtitle = #labels > 0 and table.concat(labels, "   ") or "仅看行情" }
    end,
    editor = f.form { title = "自选与提醒", validate = validate, fields = {
        f.text("code", "证券代码", { required = true, placeholder = "如 600519、sz000001、sh000001" }),
        f.text("upper", "价格涨至", { placeholder = "留空不提醒" }),
        f.text("lower", "价格跌至", { placeholder = "留空不提醒" }),
        f.text("swing", "日涨跌幅达到（%）", { placeholder = "如 3 表示上涨或下跌 3%，留空关闭" }),
    } },
}
island.preferences { mount = f.page { tabs = {
    { id = "watch", title = "自选股", children = {
        watchlist, island.prefs.settings_section { keys = { "discreet" } },
        island.prefs.row { title = "点选股票切换常驻行情",
            description = "拖动排序，最多 24 只。000001 为平安银行，上证指数请填 sh000001。无条件时点岛上铃铛可临时盯住今日 ±3%。" },
        island.prefs.row { title = "盘中约每 15 秒检查一次",
            description = "仅将证券代码发往腾讯行情。首次报价不提醒，之后每个条件每个方向当日最多一次。临时提醒和静音在次日或插件重启后失效。" },
    } },
} } }

-- 北京时间 09:30、13:00 开市，两段各两小时，多取一分钟等收盘数据落地。
local AM, PM, session = 34200, 46800, 121 * 60
local function clock()
    local t = os.time() + 8 * 3600
    local h = os.date("!*t", t)
    local sec = t % 86400
    local workday = h.wday > 1 and h.wday < 7
    local start = sec < PM and AM or PM
    local live = workday and sec >= start and sec < start + session
    local label = not workday and "休市" or live and "盘中" or sec < AM and "盘前"
        or sec < PM and "午休" or "收盘"
    local boundary = not workday and 86400 or live and start + session or sec < AM and AM or sec < PM and PM or 86400
    return { day = os.date("!%Y%m%d", t), sec = sec, live = live, label = label, wait = boundary - sec }
end

local function decode(reply)
    if not reply or reply.status ~= 200 then return end
    local data = json.decode(reply.body)
    if type(data) == "table" then return data end
end

local function price(value)
    local n = tonumber(value)
    if n and n > 0 and n < 1000000 then return n end
end

local function quote(code, v)
    -- 腾讯 JSON 沿用行情串的字段次序，Lua 下标从 1 开始。停牌空价、错码和残缺行单独丢弃。
    if type(v) ~= "table" or v[3] ~= code:sub(3) or type(v[2]) ~= "string" or #v[2] > 80
        or not v[2]:find("%S") or v[2]:find("%c") or type(v[31]) ~= "string" then return end
    local day, hh, mm, ss = v[31]:match("^(%d%d%d%d%d%d%d%d)(%d%d)(%d%d)(%d%d)$")
    local last, prev, open, high, low = price(v[4]), price(v[5]), price(v[6]), price(v[34]), price(v[35])
    local pct = tonumber(v[33])
    if not day or hh > "23" or mm > "59" or ss > "59" or not last or not prev or not open or not high
        or not low or low > last or high < last or not (pct and math.abs(pct - (last / prev - 1) * 100) <= 0.02)
        or not (tonumber(v[7]) and tonumber(v[7]) > 0) then return end
    return { name = v[2], last = last, prev = prev, open = open, high = high, low = low, pct = pct,
        day = day, sec = hh * 3600 + mm * 60 + ss, time = hh .. ":" .. mm,
        digits = tostring(v[4]):match("%.%d%d%d$") and 3 or 2 }
end

local function current(q, now)
    return q and now.live and q.day == now.day and q.sec >= (now.sec < PM and AM or PM)
        and now.sec - q.sec <= 120
end

local function enabled(row)
    return not row.muted and (row.upper or row.lower or row.swing or row.quick)
end

local function crossed(row, q, now)
    local old = row.q
    -- 仅比较同一交易时段的连续有效快照。每个方向独立去重，来回穿线不会反复弹出。
    if not enabled(row) or row.failed or not current(q, now) or not current(old, now)
        or q.sec <= old.sec then return end
    local reasons = {}
    local function hit(key, before, after, threshold, label)
        if threshold and not row.sent[key] and before < threshold and after >= threshold then
            row.sent[key] = true
            reasons[#reasons + 1] = label .. math.abs(threshold) .. (key:find("pct") and "%" or "")
        end
    end
    local swing = row.swing or row.quick and 3
    hit("upper", old.last, q.last, row.upper, "涨至 ")
    hit("lower", -old.last, -q.last, row.lower and -row.lower, "跌至 ")
    hit("pctUp", old.pct, q.pct, swing, "涨幅达 ")
    -- 跌幅取涨跌幅的相反数，仍与正阈值比较，不能把涨幅回落当作下跌。
    hit("pctDown", -old.pct, -q.pct, swing, "跌幅达 ")
    if #reasons > 0 then return reasons end
end

local function tint(q)
    return q and q.pct > 0 and red or q and q.pct < 0 and green or "#CAD2DF"
end

local function percent(q)
    return q and string.format(q.pct == 0 and "%.2f%%" or "%+.2f%%", q.pct) or "—"
end

local function amount(q, value)
    return string.format(q.digits == 3 and "%.3f" or "%.2f", value)
end

local function text(value, style, color, key)
    return ui.text(value, { style = style, color = color, key = key,
        transition = key and "numeric" or "fade" })
end

local function direction(q, color, code)
    return ui.canvas(22, 20, function(g)
        local stroke = { color = color, width = 2 }
        if not q or q.pct == 0 then g:line(3, 10, 19, 10, stroke); return end
        local d = q.pct > 0 and 1 or -1
        g:path({{2,10+6*d},{8,10-d},{12,10+2*d},{20,10-6*d}}, stroke)
        g:path({{13,10-6*d},{20,10-6*d},{20,10}}, stroke)
    end, { key = code .. ":direction" })
end

local function vertical(row, mark, color, stale)
    if not row.q then return mark end
    local column = { spacing = 0, mark }
    -- 历史图标替代了涨跌箭头，灰色旧报价仍需标明方向。
    if stale then column[2] = direction(row.q, color, row.code) end
    -- 侧边 22 DIP 能放下 9.99。较长读数在小数点前换行，百分号独占一行，避免把尾数读成涨跌幅。
    local value = string.format("%.2f", math.abs(row.q.pct))
    if #value > 4 then
        local whole, at = value:sub(1, -4), #column + 1
        for i = #whole, 1, -3 do
            table.insert(column, at, text(whole:sub(math.max(1, i - 2), i), "caption", color))
        end
        value = value:sub(-3)
    end
    column[#column + 1] = text(value, "caption", color, row.code .. ":vertical")
    column[#column + 1] = text("%", "caption", color)
    return ui.vstack(column)
end

local function notice(hits, discreet)
    local q, more = hits[1].row.q, #hits > 1
    local color = more and blue or tint(q)
    local name = discreet and "自选股" or q.name
    local title, detail
    if more or discreet then
        title = text(more and #hits .. " 只自选触发提醒" or "自选股触发提醒", "title")
        detail = discreet and "点按切换关注" or name .. "  ·  " .. hits[2].row.q.name
    else
        -- 长名称优先截断，留出完整的触发条件；同时到价和达幅时各占一行。
        local reasons = hits[1].reasons
        title = ui.hstack { spacing = 6, text(name, "title"),
            ui.text(reasons[1], { style = "label", shrink = false }) }
        detail = (reasons[2] or amount(q, q.last)) .. "    " .. percent(q) .. "    " .. q.time
    end
    return {
        compact = { leading = ui.hstack { spacing = 5, ui.symbol("Bell", { color = color }),
            text(more and #hits .. " 只自选" or name, "label") },
            trailing = text(more and "触发提醒" or percent(q), "metric", color) },
        expanded = { size = "s", leading = p.badge("Bell", color),
            center = ui.vstack { align = "start", spacing = 4, title, text(detail, "metric", color) },
            trailing = ui.button(text("今日静音", "label"), function()
                for _, hit in ipairs(hits) do hit.row.muted = true end
                act:set {}
            end, { key = "mute:" .. hits[1].row.code, frame = { w = 84, h = 36 } }),
        },
    }
end

-- 交易分钟映射到固定的 0–240 轴，压掉午休；不把盘中已有的半天数据拉满全天。
local function series(reply, row)
    local body = decode(reply)
    local stock = body and body.code == 0 and type(body.data) == "table" and body.data[row.code]
    local data = type(stock) == "table" and stock.data
    if type(data) ~= "table" or data.date ~= row.q.day or type(data.data) ~= "table" then return end
    local points = {}
    for i, line in ipairs(data.data) do
        if i > 242 or type(line) ~= "string" then return end
        local h, m, value = line:match("^(%d%d)(%d%d) ([%d.]+) ")
        local t, n = h and h * 60 + m, price(value)
        if not t or m > "59" or not n or not (t >= 570 and t <= 690 or t >= 780 and t <= 900) then return end
        local x = t >= 780 and t - 660 or t - 570
        if i > 1 and x < points[i - 1][1] then return end
        points[i] = { x, n }
    end
    if #points > 0 then return points end
end

local function chart(row, color)
    local q, points = row.q, row.points
    if not q or not points then
        return ui.hstack { frame = { w = "fill", h = 92 }, spacing = 8,
            row.loading and ui.spinner { size = 16 },
            text(row.loading and "正在获取分时…" or q and "暂无分时" or row.failed and "暂无报价，请检查代码或网络" or "正在获取行情…", "subtitle", gray) }
    end
    local plot = ui.canvas(320, 74, function(g)
        local high, low = math.max(q.high, q.prev), math.min(q.low, q.prev)
        for _, pt in ipairs(points) do high, low = math.max(high, pt[2]), math.min(low, pt[2]) end
        local function y(n) return high == low and 37 or 6 + (high - n) / (high - low) * 62 end
        local base, line = y(q.prev), {}
        for x = 4, 316, 78 do g:line(x, 3, x, 71, { color = "#FFFFFF14" }) end
        for x = 4, 312, 8 do g:line(x, base, x + 4, base, { color = "#FFFFFF65" }) end
        for i, pt in ipairs(points) do line[i] = { 4 + pt[1] * 1.3, y(pt[2]) } end
        local last = line[#line]
        if #line > 1 then
            g:path(line, { color = color, width = 1.75 })
            line[#line + 1] = { last[1], 74 }
            line[#line + 1] = { line[1][1], 74 }
            g:fill(line, { color = g:linear_gradient(0, 0, 0, 74, {{0, color .. "60"}, {1, color .. "00"}}) })
        end
        g:rect(last[1] - 6, last[2] - 6, 12, 12, { color = color .. "45", corner = 6 })
        g:rect(last[1] - 3, last[2] - 3, 6, 6, { color = color, corner = 3 })
    end, { key = "chart:" .. row.code, transition = "none", frame = { w = "fill" } })
    return ui.vstack { align = "start", spacing = 3, frame = { w = "fill" }, plot,
        ui.hstack { text("09:30", "caption", gray), ui.spacer(), text("11:30 / 13:00", "caption", gray),
            ui.spacer(), text("15:00", "caption", gray) } }
end

local function dashboard(s, row, color)
    local q, stats = row.q, nil
    if q then
        local function stat(label, value)
            return ui.hstack { text(label, "subtitle", gray), ui.spacer(6),
                text(amount(q, value), "metric", value > q.prev and red or value < q.prev and green or gray) }
        end
        stats = ui.vstack { spacing = 6, frame = { w = 88 },
            stat("最高", q.high), stat("今开", q.open), stat("昨收", q.prev), stat("最低", q.low) }
    end
    local start = math.floor((s.focus - 1) / 3) * 3 + 1
    local function arrow(icon, label, target)
        return ui.button(ui.symbol(icon, { size = 14 }), function() select_stock(target) end,
            { key = icon .. ":" .. s.rows[target].code, accessible_name = label, frame = { w = 32, h = 32 } })
    end
    local strip = { spacing = 6, frame = { w = "fill" } }
    local count = #s.rows
    if count > 3 then
        strip[1] = arrow("ChevronLeft", "上一组自选", start == 1 and math.floor((count - 1) / 3) * 3 + 1 or start - 3)
    end
    for i = start, math.min(start + 2, count) do
        local entry = s.rows[i]
        local v = entry.q
        local name = v and v.name or entry.code:upper()
        local stale = entry.failed or s.now.live and not current(v, s.now)
        strip[#strip + 1] = ui.button(ui.hstack { spacing = 4, padding = { x = 6 },
            text(name, "label"), ui.text(stale and "—" or percent(v), { style = count > 3 and "caption" or "metric", color = stale and gray or tint(v),
                key = "pct:" .. entry.code, transition = "numeric", shrink = false }) },
            function() select_stock(i) end, { key = "focus:" .. entry.code, selected = i == s.focus,
                accessible_name = "关注" .. name, frame = { w = "fill", h = 36 } })
    end
    if count > 3 then
        strip[#strip + 1] = arrow("ChevronRight", "下一组自选", start + 3 > count and 1 or start + 3)
    end
    return ui.vstack { spacing = 10, ui.hstack { spacing = 20, chart(row, color), stats }, ui.hstack(strip) }
end

local function view(s)
    local row = s.rows[s.focus]
    local settings = ui.button(ui.symbol("Settings", { size = 17 }), island.open_settings,
        { key = "settings", accessible_name = "管理自选与提醒" })
    if not row then
        return { compact = { leading = p.chip { key = "empty", text = "添加自选", icon = "Add" } },
            minimal = ui.symbol("Add"), expanded = { size = "s",
                center = p.titles("还没有自选股", "点右侧设置添加或启用证券"), trailing = settings } }
    end
    local q, code, now = row.q, row.code, s.now
    local stale = row.failed or now.live and not current(q, now)
    local color = stale and "#ACB5C6" or tint(q)
    local name = q and q.name or code:upper()
    local status = row.failed and (q and "上次报价" or "暂无报价") or not q and "更新中"
        or now.live and q.day ~= now.day and "休市或未更新" or stale and "延迟" or now.label
    local stamp = q and ((q.day ~= now.day and q.day:sub(5,6) .. "/" .. q.day:sub(7) .. " " or "") .. q.time) or ""
    local price_text = q and amount(q, q.last) or "—"
    local function pct() return text(percent(q), "metric", color, code .. ":pct") end
    local mark = stale and ui.symbol("History", { key = code .. ":old", size = 16, color = gray }) or direction(q, color, code)
    local compact = { leading = ui.hstack { spacing = 5, mark,
        ui.text(name, { key = code .. ":name", frame = { max_w = 78 } }) },
        trailing = ui.hstack { spacing = 7, text(price_text, "metric", color, code .. ":price"), pct() } }
    if s.discreet then compact = { leading = ui.hstack { frame = { w = "fit" }, spacing = 4, mark, pct() } } end
    compact.vertical = vertical(row, mark, color, stale)

    local configured = row.upper or row.lower or row.swing
    local on = enabled(row)
    local label = on and "今日静音" or row.muted and "恢复提醒" or "今日盯住涨跌幅 3%"
    local bell = ui.button(ui.vstack { spacing = 3,
        ui.symbol(row.muted and "QuietHours" or "Bell", { size = 20, color = on and blue or gray }),
        text(row.muted and "已静音" or on and "提醒中" or "±3%", "caption", on and blue or gray) },
        function()
            if on then row.muted = true
            else
                row.muted = false
                if not configured then row.quick = true end
            end
            act:set {}
        end, { key = code .. ":" .. label, accessible_name = label, selected = not not on, frame = { w = 58, h = 58 } })
    local title = ui.vstack { align = "start", spacing = 4,
        ui.hstack { spacing = 7,
            ui.text(name, { key = code .. ":name", style = "title", frame = { w = "fill" } }),
            text(price_text, "kpi", color, code .. ":price"), mark, pct() },
        ui.hstack { spacing = 8, text(code:upper(), "caption", gray), text(status, "subtitle", stale and p.color.warning or gray),
            text(stamp, "caption", gray), ui.spacer(),
            q and text((q.last > q.prev and "+" or "") .. amount(q, q.last - q.prev), "metric", color, code .. ":diff") },
    }
    return {
        active = not not s.active, compact = compact, minimal = mark,
        expanded = { size = "xl", leading = bell, center = title,
            trailing = ui.hstack { spacing = 6,
                ui.button(ui.symbol("Refresh", { size = 16 }), function() refresh(true) end,
                    { key = "refresh", accessible_name = "刷新行情", loading = s.busy }),
                settings },
            bottom = dashboard(s, row, color),
            background = ui.canvas(480, 260, function(g)
                g:rect(0, 0, 480, 260, { color = g:radial_gradient(150, 0, 340, {{0, color .. "28"}, {1, "#080B11"}}) })
            end),
        },
    }
end

local function cancel_minutes()
    if minutes then minutes(); minutes = nil end
    if rows[focus] and rows[focus].loading then rows[focus].loading, rows[focus].fetched = false, nil end
end

local function load_minutes(force)
    local row = rows[focus]
    if mode ~= "expanded" or minutes or not row or not row.q or row.failed then return end
    if not force and row.fetched and os.time() - row.fetched < 60 then return end
    row.fetched = os.time()
    local cancel
    cancel = http.request_async({
        url = "https://web.ifzq.gtimg.cn/appstock/app/minute/query?code=" .. row.code, timeout_ms = 6000,
    }, function(reply)
        if minutes ~= cancel then return end
        minutes, row.loading = nil, false
        row.points = series(reply, row)
        act:set {}
    end)
    minutes, row.loading = cancel, cancel ~= nil
end

select_stock = function(index)
    if index == focus or not rows[index] then return end
    cancel_minutes()
    focus = index
    load_minutes()
    act:set { focus = focus }
end

local function reset_day(now)
    if act.state.now.day == now.day then return end
    for _, row in ipairs(rows) do row.sent, row.muted, row.quick = {}, false, false end
end

local function schedule(now, active)
    if timer then timer:cancel() end
    -- 盘中全部缺报或仍为上一交易日（如长假）时降频；午休、盘后及周末只等状态切换。
    local delay = now.live and math.min(now.wait, active and 15 or 60) or now.wait
    timer = island.after(delay * 1000, function()
        timer = nil
        local t = clock()
        if t.live then refresh(); return end
        reset_day(t)
        act:set { now = t, active = false }
        schedule(t)
    end)
end

local function receive(reply, manual)
    local data, now, hits, active = decode(reply), clock(), {}, false
    reset_day(now)
    for i, row in ipairs(rows) do
        local q = data and quote(row.code, data[row.code])
        local old = row.q
        -- 行情源各市场时钟可相差数十秒；拒绝明显超前或倒退的时间，防止错报卡住后续快照。
        if q and (q.day > now.day or q.day == now.day and q.sec > now.sec + 60
            or old and (q.day < old.day or q.day == old.day and q.sec < old.sec)) then q = nil end
        if q then
            if current(q, now) then active = true end
            local reasons = crossed(row, q, now)
            if reasons then hits[#hits + 1] = { row = row, index = i, reasons = reasons } end
            if old and q.day ~= old.day then
                if i == focus then cancel_minutes() end
                row.points, row.fetched = nil, nil
            end
            row.q = q
        end
        row.failed = not q
    end
    schedule(now, active)
    load_minutes(manual)
    act:set { now = now, active = active, busy = false }
    if #hits > 0 then
        alert = island.alert { id = "threshold", channel = "threshold", duration = 5,
            accent = tint(hits[1].row.q), view = notice(hits, island.settings.discreet),
            on_click = function() select_stock(hits[1].index) end,
            on_end = function() alert = nil end }
    end
end

refresh = function(manual)
    if pending or #rows == 0 then return end
    local codes = {}
    for i, row in ipairs(rows) do codes[i] = row.code end
    local cancel
    cancel = http.request_async({
        url = "https://qt.gtimg.cn/utf8/q=" .. table.concat(codes, ",") .. "&fmt=json", timeout_ms = 6000,
    }, function(reply)
        if pending ~= cancel then return end
        pending = nil
        receive(reply, manual)
    end)
    pending = cancel
    if not cancel then receive(nil, manual)
    elseif manual then act:set { busy = true } end
end

local function stop()
    if timer then timer:cancel(); timer = nil end
    if pending then pending(); pending = nil end
    if alert then alert:dismiss(); alert = nil end
    cancel_minutes()
end

local function configure(settings)
    stop()
    local now = clock()
    if act then reset_day(now) end
    local previous, selected = {}, rows[focus]
    for _, row in ipairs(rows) do previous[row.code] = row end
    rows, focus = {}, 1
    local seen = {}
    for _, item in ipairs(type(settings.watchlist) == "table" and settings.watchlist or {}) do
        local code = type(item) == "table" and item.enabled ~= false and symbol(item.code)
        if code and not seen[code] and #rows < 24 then
            seen[code] = true
            local upper, lower, swing = rules(item)
            local row = previous[code]
            if not row or row.upper ~= upper or row.lower ~= lower or row.swing ~= swing then
                row = { code = code, upper = upper, lower = lower, swing = swing, sent = {} }
            end
            rows[#rows + 1] = row
            if selected and code == selected.code then focus = #rows end
        end
    end
    local state = { rows = rows, focus = focus, now = now, discreet = settings.discreet, active = false, busy = false }
    if act then act:set(state)
    else act = island.activity { id = "quotes", channel = "quotes", priority = 35, accent = blue, view = view, state = state } end
    refresh()
end

island.preview(function(request)
    local q = { name = "上证指数", last = 3628.56, prev = 3583.41, high = 3635.20, open = 3590.18,
        low = 3575.64, pct = 1.26, day = "20261217", sec = 52020, time = "14:27", digits = 2 }
    local sample = { code = "sh000001", q = q, swing = 1, points = {} }
    if request.kind == "alert" and request.channel == "threshold" then
        return { accent = red, view = notice({ { row = sample, reasons = { "涨幅达 1%" } } }, island.settings.discreet) }
    elseif request.kind == "activity" and request.channel == "quotes" then
        for i, n in ipairs { 90.18,86,89,81,79,75.64,84,87,83,95,92,96,94,101,105,102,111,108,110,105,
            103,106,99,101,96,101,98,108,112,107,116,114,121,119,122,118,124,120,122,126,119,116,121,
            112,117,115,124,122,130,126,129,135.20,131,126,122,127,124,128.56 } do
            sample.points[i] = { (i - 1) * 207 / 57, 3500 + n }
        end
        return { accent = blue, view = view { focus = 1, discreet = island.settings.discreet,
            now = { live = true, day = q.day, sec = q.sec, label = "盘中" }, rows = { sample,
                { code = "sz399001", q = { name = "深证成指", pct = -0.38, day = q.day, sec = q.sec } },
                { code = "sz399006", q = { name = "创业板指", pct = 0.72, day = q.day, sec = q.sec } } } } }
    end
end)

island.on("presentation", function(id, next_mode)
    if id ~= "quotes" then return end
    mode = next_mode
    if mode == "expanded" then
        load_minutes()
        act:set {}
    else cancel_minutes() end
end)
island.on("settings", configure)
island.on("unload", function()
    stop()
    act:finish()
end)
configure(island.settings)
