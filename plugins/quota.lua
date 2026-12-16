--[[
==IslandPlugin==
@id          quota
@name        AI 额度
@description 自动识别 Codex、Claude Code 和 Antigravity，分卡查看订阅限额、重置倒计时和本机 Token 用量，查询 DeepSeek、Kimi、阶跃星辰和小米 MiMo 余额
@version     0.2.4
@author      NodeLane
@api         1
@min_host    0.4.4
@icon        quota.store/icon.png
==/IslandPlugin==

==Settings==
codex = { type = "toggle", label = "Codex", default = true }
claude = { type = "toggle", label = "Claude Code", default = true }
agy = { type = "toggle", label = "Antigravity", default = true }
environment = { type = "toggle", label = "自动识别环境变量中的平台密钥", default = true }
wallets = { type = "custom", label = "账户余额", default = [] }
==/Settings==

==Channels==
usage = { kind = "activity", label = "额度与余额", resident = "always", description = "点订阅卡看各周期、重置时间和本机 Token 用量，点金额查看余额。显示期间每 5 分钟刷新。" }
==/Channels==
]]
local http, json, quota = require "island.http", require "island.json", require "island.quota"
local ui, p, f, prefs = island.ui, require "island.presentation", require "island.forms", island.prefs
local color = p.color
local pink, lime, aqua = "#FF376B", "#ACF538", "#35DFF6"
local plans = { "codex", "claude", "agy" }
local wallets = { "deepseek", "kimi", "stepfun", "mimo" }
local sources = {
    codex = { name = "Codex", tint = pink, url = "https://chatgpt.com/backend-api/wham/usage" },
    claude = { name = "Claude", tint = lime, url = "https://api.anthropic.com/api/oauth/usage" },
    agy = { name = "Antigravity", tint = aqua },
    deepseek = { name = "DeepSeek", tint = "#507BFF", env = "DEEPSEEK_API_KEY",
        url = "https://api.deepseek.com/user/balance" },
    kimi = { name = "Kimi", tint = "#238AFF", env = "MOONSHOT_API_KEY",
        url = "https://api.moonshot.cn/v1/users/me/balance" },
    stepfun = { name = "阶跃星辰", tint = "#00A8FF", env = "STEPFUN_API_KEY",
        url = "https://api.stepfun.com/v1/accounts" },
    mimo = { name = "小米 MiMo", tint = "#FF8537", env = "MIMO_API_KEY",
        url = "https://api.xiaomimimo.com/v1/platform/balance" },
}

local function object(v)
    return type(v) == "table" and v or {}
end

local function number(v)
    if type(v) == "string" and v:match("^%-?%d+%.?%d*$") then v = tonumber(v) end
    if type(v) == "number" and math.abs(v) < 2^53 then return v end
end

-- os.time 会把无效日期顺延到下个月，统计截止日和重置日期都要回读校验。
local function date(value)
    if type(value) ~= "string" then return end
    local y, m, d = value:match("^(20%d%d)%-(%d%d)%-(%d%d)$")
    if not y or m < "01" or m > "12" or d < "01" or d > "31" then return end
    local fields = { year = y, month = m, day = d, hour = 12 }
    local t = os.time(fields)
    if t and os.date("%Y-%m-%d", t) == value then return fields end
end

-- Codex 用 Unix 秒；ISO 时间按标准时反推 UTC 偏移，避免跨夏令时边界时错一小时。
local function timestamp(value)
    if type(value) == "string" then
        local day, h, min, sec, zone = value:match("^([^T]+)T(%d%d):(%d%d):(%d%d)%.?%d*(.*)$")
        local fields = date(day)
        if not fields or h > "23" or min > "59" or sec > "59" then return end
        local sign, zh, zm = zone:match("^([+-])(%d%d):(%d%d)$")
        if zone ~= "Z" and (not sign or zh > "23" or zm > "59") then return end
        local offset = sign and (zh * 60 + tonumber(zm)) * (sign == "+" and 60 or -60) or 0
        fields.hour, fields.min, fields.sec, fields.isdst = h, min, sec, false
        local t = os.time(fields)
        if not t then return end
        local utc = os.date("!*t", t)
        utc.isdst = false
        value = t + (t - os.time(utc)) - offset
    end
    if number(value) and value > 0 and value < 4102444800 then return math.floor(value) end
end

local function plan_name(value)
    if type(value) ~= "string" or #value > 48 or not value:find("%S") or value:find("%c") then return end
    return ({ plus = "Plus", pro = "Pro", free = "Free", team = "Team", business = "Business",
        enterprise = "Enterprise", edu = "Edu", max = "Max", go = "Go" })[value] or value
end

local function remaining(used)
    used = number(used)
    return used and (100 - used) / 100
end

local function subscription(id, data, plan)
    local windows, main, by_period = {}, {}, {}
    local low
    local function add(label, left, reset, model)
        if not left or left < 0 or left > 1 then return end
        local w = { label = label, left = left, reset = timestamp(reset), model = model }
        windows[#windows + 1] = w
        -- Antigravity 的卡片和胶囊只看 Gemini；其他模型仅列入详情，不补齐缺失的周期。
        if id == "agy" and model ~= "Gemini" then return end
        if not low or left < low.left then low = w end
        local i = by_period[label] or (#main + 1)
        by_period[label] = i
        -- Claude 单独限制某个模型时，周环仍表示全模型周限额；缺少总周窗才用模型窗。
        local current = main[i]
        if not current or (not model or current.model) and left < current.left then main[i] = w end
    end
    if id == "codex" then
        -- 官方用量接口以秒描述窗口，app-server 用分钟；两者共用同一套周期和剩余量校验。
        local limits = object(object(data.rateLimitsByLimitId).codex or data.rateLimits or data.rate_limit)
        plan = limits.planType or object(data.rateLimits).planType or data.plan_type
        for _, key in ipairs({ "primary", "secondary" }) do
            local w = object(limits[key] or limits[key .. "_window"])
            local minutes = number(w.windowDurationMins) or (number(w.limit_window_seconds) or 0) / 60
            -- 免费套餐可能只返回周窗，主窗口不一定是 5 小时。
            local label = key == "primary" and "主周期" or "次周期"
            if minutes > 0 then
                if minutes == 10080 then label = "周限额"
                elseif minutes % 1440 == 0 then label = minutes / 1440 .. " 天"
                elseif minutes % 60 == 0 then label = minutes / 60 .. " 小时"
                else label = minutes .. " 分钟" end
            end
            add(label, remaining(w.usedPercent or w.used_percent), w.resetsAt or w.reset_at)
        end
    elseif id == "claude" then
        local pools = { seven_day_opus = "Opus", seven_day_sonnet = "Sonnet", seven_day_oauth_apps = "应用" }
        for i, key in ipairs({ "five_hour", "seven_day", "seven_day_opus", "seven_day_sonnet", "seven_day_oauth_apps" }) do
            local w = object(data[key])
            add(i == 1 and "5 小时" or "周限额", remaining(w.utilization), w.resets_at, pools[key])
        end
    else
        if data.status and data.status ~= "SUCCESS" then return end
        local groups = object(object(data.command).data).groups or data.groups
        if type(groups) ~= "table" then return end
        for i, group in ipairs(groups) do
            for _, item in ipairs(object(object(group).buckets)) do
                local b = object(item)
                local period = ({ ["5h"] = "5 小时", weekly = "周限额" })[b.window]
                if period and not b.disabled then
                    local family = type(b.id) == "string" and b.id:match("^([%w]+)%-")
                    local model = ({ gemini = "Gemini", ["3p"] = "Claude/GPT" })[family] or "模型组 " .. i
                    add(period, number(b.remaining_fraction or b.remainingFraction), b.reset_time or b.resetTime, model)
                end
            end
        end
    end
    -- 成功查询后若 Gemini 窗口已消失，移除旧卡而非沿用上次的读数。
    if not low then return nil, id == "agy" and "missing" or nil end
    if main[2] and main[2].label == "5 小时" then main[1], main[2] = main[2], main[1] end
    local until_at = timestamp(data.subscriptionExpiresAt)
    return { windows = windows, main = main, low = low, plan = plan_name(plan),
        expiry = until_at and os.date("%Y-%m-%d %H:%M", until_at) }
end

local function money(value, currency)
    local n = number(value)
    local symbol = ({ USD = "$", CNY = "¥" })[currency]
    if symbol and n then return symbol .. string.format("%.2f", n) end
end

local function balance(id, data)
    if data.error or data.status == false or data.success == false then return end
    local amounts = {}
    local function add(currency, total, cash, gift, credit, frozen)
        local value = money(total, currency)
        if not value then return end
        local parts = {}
        local function part(label, n)
            local text = money(n, currency)
            if text then parts[#parts + 1] = label .. " " .. text end
        end
        part("现金", cash)
        part("赠金", gift)
        if credit and credit ~= 0 then part("授信", credit) end
        if frozen and frozen ~= 0 then part("冻结", frozen) end
        amounts[#amounts + 1] = { value = value, detail = table.concat(parts, "   ") }
    end
    if id == "kimi" then
        if data.code and data.code ~= 0 then return end
        local d = object(data.data)
        add(d.currency or "CNY", d.available_balance, d.cash_balance, d.voucher_balance)
    elseif id == "stepfun" then
        -- 阶跃的 total_* 是累计充值/赠送，不能拿来拆分当前余额。
        add("CNY", data.balance)
    else
        for _, entry in ipairs(object(data.balance_infos)) do
            local d = object(entry)
            if id == "deepseek" then
                add(d.currency, d.total_balance, d.topped_up_balance, d.granted_balance)
            else
                -- MiMo 的 total_available 已加回冻结款，与实际可用余额相差 frozen_balance。
                local total = number(d.total_available)
                local frozen = d.frozen_balance == nil and 0 or number(d.frozen_balance)
                if total and frozen then
                    add(d.currency, total - frozen, d.cash_balance, d.gift_balance, number(d.credit_available), frozen)
                end
            end
        end
    end
    -- 余额为零仍是有效读数；不同币种分别显示。
    if #amounts > 0 then return amounts end
end

local function request(id, key, done, login)
    if type(key) ~= "string" or not key:match("^[!-~]+$") then return done(nil, "请检查密钥") end
    local headers = { Authorization = "Bearer " .. key, Accept = "application/json" }
    if id == "codex" then headers["ChatGPT-Account-Id"] = login.account end
    if id == "claude" then headers["anthropic-beta"] = "oauth-2025-04-20" end
    -- 密钥只发给选中平台的固定官方地址，不跟随跳转，也不回显服务端错误正文。
    local ok, cancel = pcall(http.request_async, {
        url = sources[id].url, headers = headers, follow_redirects = false,
        timeout_ms = 10000, connect_timeout_ms = 4000, accept_encoding = "",
    }, function(r, err)
        if not r then return done(nil, err == "timeout" and "查询超时" or "连接失败") end
        if r.status == 401 or r.status == 403 then
            return done(nil, login and "请重新登录" or "密钥无效")
        end
        if r.status == 429 then return done(nil, "请求过于频繁", 429) end
        if r.status ~= 200 then return done(nil, "查询失败") end
        local data = object(json.decode(r.body))
        if not login then return done(balance(id, data)) end
        if id == "codex" then
            if data.account_id ~= login.account then return done(nil, "无法确认当前账号") end
            data.subscriptionExpiresAt = data.plan_type == login.plan and login.expiry or nil
        end
        done(subscription(id, data, login.plan))
    end)
    if ok and cancel then return cancel end
    done(nil, "连接失败")
end

local function poll_job(job, done)
    local poll
    poll = island.every(200, function()
        local body, failure = job:poll()
        if not body and not failure then return end
        poll:cancel()
        done(body and object(json.decode(body)), failure)
    end)
    return function() poll:cancel(); job:cancel() end
end

local function cli(id, done)
    local job, err = quota.start(id)
    if not job then return done(nil, err == "missing" and "missing" or "启动失败") end
    return poll_job(job, function(data, failure)
        if data then return done(subscription(id, data)) end
        done(nil, failure == "timeout" and "查询超时" or "请检查 CLI 登录")
    end)
end

local function query(id, account, done)
    if account then
        local ok, key = pcall(island.secrets.get, account.key)
        return request(id, ok and key, done)
    elseif sources[id].env then
        local key = os.getenv(sources[id].env)
        if not key or key == "" then return done(nil, "missing") end
        return request(id, key, done)
    elseif id == "claude" then
        local token, plan = quota.claude_token()
        if not token then return done(nil, plan == "missing" and "missing" or "请重新登录") end
        return request(id, token, done, { plan = plan })
    elseif id == "agy" then
        return cli(id, done)
    end
    -- 桌面端能读到 ChatGPT 登录时不依赖 CLI。凭据由系统托管或需要续期时交给 app-server。
    local token, account_id, plan, expiry = quota.codex_token()
    if not token then return cli(id, done) end
    local fallback
    local cancel = request(id, token, function(data, err, status)
        local function finish(result)
            if result then return done(result) end
            -- 登录已识别，首次查询失败也显示 Logo 和原因，不伪造额度环。
            done({ main = {}, windows = {} }, err or "暂无读数")
        end
        if data or status == 429 then return finish(data) end
        fallback = cli(id, finish)
    end, { account = account_id, plan = plan, expiry = expiry })
    return function()
        if fallback then fallback() elseif cancel then cancel() end
    end
end

local act, refresh, publish, presentation, session
local preferred = quota.page() or "overview"
local logos = {}
local function logo(id, size, key)
    local cache = key or id .. size
    if not logos[cache] then
        logos[cache] = ui.image("quota.store/logos/" .. id .. ".png", {
            key = key, fit = "contain", size = size, corner = 0, fallback = "quota.store/icon.png",
        })
    end
    return logos[cache]
end

local function text(value, style, tint, key)
    return ui.text(value, { style = style, color = tint or color.primary, key = key,
        transition = key and "numeric" or "fade" })
end

local function percent(w)
    if w.left > 0 and w.left < 0.01 then return "<1%" end
    return math.floor(w.left * 100 + 0.5) .. "%"
end

local function ring(w, tint, size, width, key, center)
    return ui.ring(w.left, { key = key, frame = { w = size, h = size },
        width = width, color = tint, cap = "round", center = center })
end

local cancel_scan
local function stop_scan()
    if cancel_scan then cancel_scan(); cancel_scan = nil end
end

-- Token 统计不拖慢首次识别，只在查看此订阅的详情时读取。
local function scan(id, page)
    stop_scan()
    local job = quota.tokens(id)
    act:set { focus = id, first = page, scanning = job ~= nil, stats = false }
    if not job then return end
    cancel_scan = poll_job(job, function(stats)
        cancel_scan = nil
        if act.state.focus == id then act:set { stats = stats or false, scanning = false } end
    end)
end

local function countdown(w, now, key)
    local s = w.reset and w.reset - now
    -- 满额且没有启动重置窗口时，无需等待；已用过但缺少时间的窗口仍是未知。
    local label
    if not s then label = w.left == 1 and "无需重置" or "重置时间未知"
    elseif s <= 0 then label = "等待重置"
    elseif s >= 86400 then
        label = string.format("%d天 %02d:%02d 后重置", s / 86400, s / 3600 % 24, s / 60 % 60)
    else
        label = string.format("%d:%02d:%02d 后重置", s / 3600, s / 60 % 60, s % 60)
    end
    return ui.text(label, { key = key, style = "caption", color = color.secondary, transition = "none" })
end

local function window_tint(row, w)
    if row.error then return color.tertiary end
    if w.label == "周限额" then return row.id == "agy" and lime or aqua end
    return sources[row.id].tint
end

local function right(width, v)
    return ui.hstack { frame = { w = width }, ui.spacer(0), v }
end

local function card(row, wide, page, now)
    local id, data = row.id, row.data
    local src = sources[id]
    local width, side = wide and 416 or 202, wide and 102 or 70
    local glass = ui.canvas(width, 136, function(g)
        g:rect(0, 0, width, 136, { corner = 23, color = g:linear_gradient(0, 0, width, 136,
            {{0, "#FFFFFF58"}, {0.6, "#FFFFFF13"}, {1, "#FFFFFF2B"}}) })
        g:rect(1, 1, width - 2, 134, { corner = 22, color = "#10141F" })
        g:rect(1, 1, width - 2, 134, { corner = 22, color = g:radial_gradient(5, 0, width,
            {{0, src.tint .. "36"}, {1, src.tint .. "03"}}) })
    end)
    local plan = data.plan
    local subtitle = row.error or (data.expiry and "到期 " .. data.expiry)
    -- 并排卡没有到期日时，第二行放套餐或模型名，让两张卡的标题和圆环保持对齐。
    if not wide and not subtitle then subtitle, plan = plan or data.main[1].model, nil end
    local title = ui.hstack { spacing = 7, text(src.name, "title"),
        plan and ui.text(plan, { style = "subtitle", color = color.secondary, frame = { w = "fill" } }) or ui.spacer(0),
        ui.symbol("ChevronRight", { size = 13, color = color.secondary }) }
    local meta = ui.vstack { align = "start", spacing = 1, title,
        subtitle and text(subtitle, "caption", row.error and color.warning or color.secondary) }
    local rings, periods = {}, { align = "start", spacing = wide and 8 or 4, frame = { w = "fill" } }
    for i, w in ipairs(data.main) do
        local key, tint = id .. ":" .. i, window_tint(row, w)
        rings[i] = ring(w, tint, side - (i - 1) * (wide and 24 or 18), wide and 10 or 7, key)
        -- 周期放在模型名前，长名称只占余宽，不能挤掉百分比和倒计时。
        local label = wide and w.model and w.label .. " · " .. w.model or w.label
        local line = { spacing = 6, ui.text(label, { style = "label", frame = { w = "fill" } }),
            text(percent(w), "metric", tint, "left:" .. key) }
        local reset = countdown(w, now, "reset:" .. key)
        if wide then
            line[3] = right(96, reset)
            periods[i] = ui.hstack(line)
        else
            periods[i] = ui.vstack { align = "start", spacing = 0, ui.hstack(line), reset }
        end
    end
    rings[#rings + 1] = logo(id, wide and 38 or 26)
    local dial = ui.zstack { frame = { w = side, h = side }, ui.zstack(rings) }
    local content = (wide or not data.low) and ui.hstack {
        padding = { x = 18 }, spacing = wide and 18 or 12, data.low and dial or logo(id, 40),
        ui.vstack { align = "start", spacing = 14, frame = { w = "fill" }, meta, data.low and ui.vstack(periods) },
    } or ui.vstack { align = "start", spacing = subtitle and 8 or 23, padding = { x = 14 }, meta,
        ui.hstack { spacing = 11, dial, ui.vstack(periods) } }
    return ui.button(ui.zstack { glass, content }, function() scan(id, page) end,
        { key = "show:" .. id, frame = { w = width, h = 136 }, accessible_name = "查看 " .. src.name .. " 详情" })
end

local units = { "", "K", "M", "B", "T", "P" }
local function token_count(n)
    -- 十进制保留至多两位小数，舍入后达到 1000 就升档。
    local i = 1
    while n >= 999.995 and i < #units do
        n, i = n / 1000, i + 1
    end
    return string.format("%.2f", n):gsub("%.?0+$", "") .. units[i]
end

local function tokens(s)
    local stats = object(s.stats)
    local total = number(stats.total)
    local value, note = s.scanning and "统计中…" or "暂无统计"
    if total then
        value = token_count(total)
        if number(stats.sessions) then
            note = stats.sessions .. " 个会话"
        elseif number(stats.input) and number(stats.output) then
            note = "输入 " .. token_count(stats.input) .. "  ·  输出 " .. token_count(stats.output)
        end
    end
    local label = date(stats.date) and "本机 Token 截至 " .. stats.date or "本机累计 Token"
    return ui.hstack { spacing = 9, text(label, "subtitle", color.secondary), text(value, "title", aqua),
        ui.spacer(0), note and text(note, "caption", color.secondary) }
end

local function detail(row, s)
    local data, src = row.data, sources[row.id]
    local back = ui.button(ui.symbol("ChevronLeft"), function()
        stop_scan()
        act:set { focus = false, stats = false, scanning = false }
    end, { key = "back:" .. row.id, accessible_name = "返回订阅", frame = { w = 38, h = 38 } })
    local center = ui.hstack { spacing = 10,
        logo(row.id, 32),
        p.titles(data.plan and src.name .. " · " .. data.plan or src.name, data.expiry and "到期 " .. data.expiry),
    }
    local count = #data.windows
    local lines = { spacing = count <= 3 and 10 or row.error and 2 or 5, align = "start", tokens(s) }
    if row.error then
        lines[2] = text(row.error, "subtitle", color.warning)
    elseif count <= 3 then
        lines[2] = ui.hstack { spacing = 8, text("周期", "caption", color.secondary), ui.spacer(0),
            text("剩余额度", "caption", color.secondary),
            right(100, text("重置倒计时", "caption", color.secondary)),
            right(66, text("重置时间", "caption", color.secondary)) }
    end
    for i, w in ipairs(data.windows) do
        local tint = window_tint(row, w)
        local label = w.model and w.model .. " · " .. w.label or w.label
        lines[#lines + 1] = ui.hstack { spacing = 8,
            ui.text(label, { style = "label", frame = { w = "fill" } }),
            ui.progress(w.left, { color = tint, frame = { w = 54, h = 6 } }),
            right(36, text(percent(w), "metric", tint)),
            right(100, countdown(w, s.now, "detail:" .. i)),
            right(66, text(w.reset and os.date("%m/%d %H:%M", w.reset) or "—", "caption", color.secondary)),
        }
    end
    return back, center, ui.vstack(lines)
end

-- 余额没有固定上限。多平台在同一张钱包卡内按行对照，不按平台拆页。
local function wallet(rows)
    local single = #rows == 1
    local tint = single and sources[rows[1].id].tint or "#384A83"
    local card = ui.canvas(416, 136, function(g)
        g:rect(0, 0, 416, 136, { corner = 24, color = g:linear_gradient(0, 0, 120, 132,
            {{0, "#FFFFFF66"}, {1, "#FFFFFF13"}}) })
        g:rect(1, 1, 414, 134, { corner = 23, color = g:radial_gradient(380, 118, 390,
            {{0, tint .. "D6"}, {0.55, tint .. "68"}, {1, "#10141F"}}) })
        for i = 0, 3 do
            g:arc(410, 184, 105 + i * 20, 199, 72, { width = 1, color = "#FFFFFF20" })
        end
    end)
    local lines = { align = "start", spacing = single and 6 or 9, frame = { w = "fill" }, padding = { x = 20 } }
    for i, row in ipairs(rows) do
        local id, data = row.id, row.data
        local caption = row.error or (single and "可用余额")
        local title = sources[id].name .. (caption and " · " .. caption or "")
        local line = { spacing = 8, logo(id, single and 24 or 21), text(title, "title", row.error and color.warning) }
        local totals = { spacing = 12 }
        for j, item in ipairs(data or {}) do
            totals[j] = text(item.value, single and "kpi" or "title", row.error and color.secondary, id .. ":total:" .. j)
        end
        if data and single then
            lines[2] = ui.hstack(totals)
            if #data == 1 and data[1].detail ~= "" then lines[3] = text(data[1].detail, "subtitle", color.secondary) end
        elseif data then
            line[3], line[4] = ui.spacer(0), ui.hstack(totals)
        end
        lines[i] = ui.hstack(line)
    end
    return ui.zstack { key = "wallets", card, ui.vstack(lines) }
end

local background = ui.canvas(480, 260, function(g)
    g:rect(0, 0, 480, 260, { color = g:linear_gradient(0, 0, 152, 220,
        {{0, "#252534"}, {0.45, "#10111A"}, {1, "#04050A"}}) })
    g:rect(0, 0, 480, 260, { color = g:radial_gradient(440, -52, 255,
        {{0, "#8ACDFF4A"}, {1, "#8ACDFF00"}}) })
end)

local function page_changed(_, key)
    preferred = key
    quota.page(key)
    -- 宿主异步送达翻页事件，收起后才收到时也要更新下一次首显。
    if presentation ~= "expanded" then publish() end
end

local function view(s)
    local summary, cash, problem = {}, {}
    for _, id in ipairs(plans) do
        -- 只安装了 CLI 不能证明已登录。
        local row = s.rows[id]
        if row and row.data then summary[#summary + 1] = row
        elseif row then problem = problem or (sources[id].name .. " · " .. row.error) end
    end
    for _, id in ipairs(wallets) do
        if s.rows[id] then cash[#cash + 1] = s.rows[id] end
    end
    local open, icons, pages = {}, { spacing = 6, frame = { w = "fit" } }, {}
    local focus = s.rows[s.focus]
    -- 只有三个订阅都存在时才有第二组。收起和从详情返回时，先放回用户原来看到的卡组。
    local function add(key, page)
        if key == s.first then table.insert(pages, 1, page) else pages[#pages + 1] = page end
    end
    for i, row in ipairs(summary) do
        local id, page = row.id, i <= 2 and "overview" or row.id
        local key = "compact:" .. id
        open[key], open[key .. ":logo"] = page, page
        local low = row.data.low
        icons[i] = low and ring(low, row.error and color.tertiary or sources[id].tint,
            22, 2, key, logo(id, 13, key .. ":logo")) or logo(id, 20, key)
        if not focus and i % 2 == 1 then
            local second = summary[i + 1]
            add(page, ui.hstack { key = page, spacing = 12, card(row, not second, page, s.now),
                second and card(second, false, page, s.now) })
        end
    end
    local selected, trailing, money_icon = cash[1]
    if selected then
        local id, item = selected.id, selected.data and selected.data[1]
        money_icon = logo(id, 20, "coin:" .. id)
        open["coin:" .. id], open.amount = "wallets", "wallets"
        trailing = ui.hstack { spacing = 5, frame = { w = "fit" }, money_icon,
            text(item and item.value or "—", "label", selected.error and color.tertiary, "amount") }
        if not focus then add("wallets", wallet(cash)) end
    end
    local leading, center, bottom
    if focus then
        leading, center, bottom = detail(focus, s)
    elseif #pages > 1 then
        pages.key, pages.open_from, pages.on_change = "quota", open, page_changed
        bottom = ui.pager(pages)
    elseif #pages == 1 then
        bottom = pages[1]
    else
        icons[1] = s.loading and ui.spinner {} or ui.symbol("Settings")
        bottom = ui.vstack { key = "empty", spacing = 10,
            text(s.loading and "正在识别订阅…" or problem or "尚未检测到订阅", "title"),
            text("登录本机客户端，或在设置中添加平台 API Key", "subtitle", color.secondary) }
    end
    local vertical = { spacing = 5, unpack(icons) }
    if money_icon then vertical[#vertical + 1] = money_icon end
    local stamp = s.loading and "刷新中…" or s.stamp and (s.stamp .. " 更新")
    if not leading and stamp then leading = text(stamp, "subtitle", color.secondary) end
    return {
        compact = { leading = #icons > 0 and ui.hstack(icons) or trailing,
            trailing = #icons > 0 and trailing or nil, vertical = ui.vstack(vertical) },
        minimal = icons[1] or money_icon,
        expanded = {
            size = "xl", background = background,
            -- 宿主默认居中左栏，右侧弹性留白让返回按钮和更新时间与正文左对齐。
            leading = leading and ui.hstack { spacing = 0, leading, ui.spacer(0) }, center = center,
            trailing = ui.hstack { spacing = 9,
                ui.button(ui.symbol("Refresh"), refresh, { key = "refresh", loading = s.loading,
                    accessible_name = "刷新额度与余额", frame = { w = 38, h = 38 } }),
                ui.button(ui.symbol("Settings"), island.open_settings, { key = "settings",
                    accessible_name = "打开 AI 额度设置", frame = { w = 38, h = 38 } }),
            },
            bottom = bottom,
        },
    }
end

local rows, batch, timer, stamp, tick = {}

publish = function()
    local expanded = presentation == "expanded"
    local focus = expanded and rows[act.state.focus] and act.state.focus or false
    if not focus then stop_scan() end
    -- 只有展开且有重置时刻时才走秒钟；每次按绝对时间计算，休眠回来不会累积漂移。
    if tick then tick:cancel(); tick = nil end
    local next_reset
    if expanded then
        for _, row in pairs(rows) do
            for _, w in ipairs(row.data and row.data.windows or {}) do
                if w.reset and w.reset > stamp and (not next_reset or w.reset < next_reset) then
                    next_reset = w.reset
                end
            end
        end
    end
    if next_reset then
        tick = island.every(1000, function()
            local now = os.time()
            if now >= next_reset and not batch then return refresh() end
            act:set { now = now }
        end)
    end
    -- 首次加载可能在已展开时结束；之后宿主按页根 Key 保持位置。
    local opening = not expanded or not next(act.state.rows)
    act:set { rows = rows, loading = batch ~= nil, stamp = stamp and os.date("%H:%M", stamp) or false,
        focus = focus, now = os.time(), first = focus and act.state.first or opening and preferred or false }
    if session and session:is_open() then session:set {} end
end

local function stop()
    stop_scan()
    if tick then tick:cancel(); tick = nil end
    if timer then timer:cancel(); timer = nil end
    local old = batch
    batch = nil
    for _, cancel in ipairs(old or {}) do cancel() end
end

local function schedule()
    if batch or timer then return end
    local wait = (stamp and stamp + 300 or 0) - os.time()
    if wait <= 0 or wait > 300 then return refresh() end
    if presentation then
        timer = island.after(wait * 1000, function() timer = nil; refresh() end)
    end
end

refresh = function()
    if batch then return end
    stop()
    local settings = island.settings
    local current, next_rows, accounts = {}, {}, {}
    batch = current
    publish()
    if act.state.focus then scan(act.state.focus) end
    for _, a in ipairs(object(settings.wallets)) do
        if type(a) == "table" and sources[a.platform] and sources[a.platform].env then
            accounts[a.platform] = a
        end
    end
    -- 每批都重新识别本机登录。先保留一个计数，避免同步的「未安装」提前结束整批。
    local pending = 1
    local function complete()
        pending = pending - 1
        if pending > 0 then return end
        batch, rows, stamp = nil, next_rows, os.time()
        publish()
        schedule()
    end
    local function start(id, account)
        pending = pending + 1
        local cancel = query(id, account, function(data, err)
            if batch ~= current then return end
            if err ~= "missing" then
                if not data then err = err or "暂无读数" end
                if err and rows[id] then data = rows[id].data or data end
                next_rows[id] = { id = id, data = data, error = err,
                    environment = sources[id].env and not account }
            end
            complete()
        end)
        if cancel then current[#current + 1] = cancel end
    end
    for _, id in ipairs(plans) do if settings[id] then start(id) end end
    for _, id in ipairs(wallets) do
        -- 手填账户优先，停用后也不能自动回退到另一个账号。
        local a = accounts[id]
        if a and a.enabled ~= false or not a and settings.environment then start(id, a) end
    end
    complete()
end

local function apply_settings()
    stop()
    rows, stamp = {}, nil
    if presentation or session then refresh() else publish() end
end

local function status(id)
    local row = rows[id]
    if not row then return batch and "正在识别…" or stamp and "未检测到" or "等待识别" end
    if row.error then return row.error end
    if row.data.low then return "剩余 " .. percent(row.data.low) end
    return row.data[1].value
end

local choices = {}
for i, id in ipairs(wallets) do choices[i] = { value = id, label = sources[id].name } end
local accounts = f.entities {
    key = "wallets", title = "账户余额", add_label = "添加平台", toggleable = true,
    editor = f.form {
        title = "平台余额",
        fields = {
            -- 已保存的密钥绑定原平台，防止改选平台后把旧密钥发到别处。
            f.select("platform", "平台", { options = choices, default = "deepseek",
                disabled_when = function(v) return v.key ~= nil end }),
            f.secret("key", "API Key", { required = true, placeholder = "粘贴平台 API Key" }),
        },
        validate = function(v)
            for _, a in ipairs(island.settings.wallets) do
                if a.id == v.id and a.platform ~= v.platform then return "请单独添加新平台" end
                if a.id ~= v.id and a.platform == v.platform then return "已添加该平台，请直接编辑密钥" end
            end
        end,
    },
    item = function(v)
        local src = sources[v.platform]
        return { title = src and src.name or "未知平台", subtitle = v.enabled == false and "已停用" or status(v.platform) }
    end,
}

local mount = f.page {
    close = function()
        session = nil
        if not presentation and batch then stop(); publish() end
    end,
    tabs = { { id = "quota", title = "AI 额度", children = {
        function(ctx)
            local items, found = {}, {}
            for _, id in ipairs(plans) do
                items[#items + 1] = prefs.setting { key = id }
                if ctx.settings[id] then found[#found + 1] = sources[id].name .. " " .. status(id) end
            end
            return prefs.section { title = "本机订阅", description = table.concat(found, "   "),
                actions = { prefs.action { label = "刷新", icon = "Refresh", loading = batch ~= nil, on_click = refresh } },
                children = items }
        end,
        accounts,
        function()
            local list = { prefs.setting { key = "environment" } }
            for _, id in ipairs(wallets) do
                if rows[id] and rows[id].environment then
                    list[#list + 1] = prefs.key_value { label = sources[id].name, value = status(id) }
                end
            end
            return prefs.stack { children = list }
        end,
    } } },
}

island.preferences { mount = function(ctx)
    -- 从托盘直接打开设置时可能还没有呈现过胶囊。
    schedule()
    session = ctx.session
    -- 只替换密钥时槽名不变，宿主会合并相同的 settings。提交成功后立即清掉旧账号的余额。
    local commit = ctx.config.commit
    ctx.config.commit = function(draft)
        local before = ctx.settings.wallets
        commit(draft)
        for _, a in ipairs(before) do
            if draft.secrets and draft.secrets[a.key] then return apply_settings() end
        end
    end
    return mount(ctx)
end }

island.preview(function(request)
    if request.kind ~= "activity" or request.channel ~= "usage" then return end
    local now = os.time { year = 2026, month = 12, day = 16, hour = 14, min = 32, sec = 0 }
    local function sample_plan(id, plan, expiry, short, weekly, model)
        local a = { label = "5 小时", left = short, reset = now + (id == "codex" and 7052 or 12780), model = model }
        local b = { label = "周限额", left = weekly, reset = now + (id == "codex" and 201600 or 398580), model = model }
        return { id = id, data = { plan = plan, expiry = expiry, main = {a,b}, windows = {a,b}, low = a.left < b.left and a or b } }
    end
    local sample = {
        codex = sample_plan("codex", "Plus", "2027-01-09 16:00", 0.76, 0.53),
        claude = sample_plan("claude", "Max 5x", nil, 0.56, 0.82),
        agy = sample_plan("agy", nil, nil, 0.31, 0.74, "Gemini"),
        deepseek = { id = "deepseek", data = { { value = "¥128.36", detail = "现金 ¥100.00   赠金 ¥28.36" } } },
    }
    return { view = view { rows = sample, now = now, stamp = "14:32" }, accent = aqua }
end)

act = island.activity { id = "usage", channel = "usage", accent = aqua, view = view, state = { rows = rows } }
island.on("presentation", function(id, mode)
    if id ~= "usage" or mode == presentation then return end
    local expanded = presentation == "expanded"
    presentation = mode
    if not mode and not (session and batch) then stop() end
    if expanded or mode == "expanded" or not mode then publish() end
    if mode then schedule() end
end)
island.on("settings", apply_settings)
island.on("unload", stop)
