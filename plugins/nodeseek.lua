--[[
==IslandPlugin==
@id          nodeseek
@name        NodeSeek
@description 在专属网页登录，接收提及、回复、私信、系统通知和标题命中关键词的新帖
@version     0.1.5
@author      Island
@api         1
@min_host    0.2.0
@icon        nodeseek.store/icon.png
==/IslandPlugin==

==Settings==
account = { type = "custom", label = "本机账号", default = {} }
at = { type = "toggle", label = "@我的", default = true }
reply = { type = "toggle", label = "回复我的", default = true }
message = { type = "toggle", label = "私信", default = true, description = "显示发件人和简短正文。已超时的提醒可在待阅中单独清除。" }
system = { type = "toggle", label = "系统通知", default = true }
keywords = { type = "tags", item_type = "string", label = "新帖标题关键词", default = [], unique = true, max_items = 32, description = "命中任一关键词时提醒，忽略英文字母大小写。留空不监控。" }
==/Settings==

==Channels==
inbox = { kind = "activity", label = "社区头像与未读", resident = "always" }
at = { kind = "alert", label = "@我的", level = "banner" }
reply = { kind = "alert", label = "回复我的", level = "banner" }
message = { kind = "alert", label = "私信", level = "banner" }
system = { kind = "alert", label = "系统通知", level = "banner" }
posts = { kind = "alert", label = "关键词新帖", level = "banner" }
==/Channels==
]]
local ns, http, json = require "island.nodeseek", require "island.http", require "island.json"
local ui, p, prefs = island.ui, require "island.presentation", island.prefs
local color = p.color
local kinds = { "at", "reply", "message", "system", "posts" }
local labels = { at = "@我的", reply = "回复", message = "私信", system = "系统", posts = "新帖" }
local icons = { reply = "\u{E8BD}", message = "Mail", system = "Bell", posts = "Search" }
local tints = { at = "#BF99FF", reply = color.positive, message = color.accent, system = color.warning, posts = "#64D2FF" }
local cfg, slots, alerts = island.settings, {}, {}
local profile, slot, page, act, state, timer, task, notice, clearing
local gate, authorizing
local refresh, publish, open, unavailable
local limited = "请求受限，将按网站要求稍后重试"
local max_wait_s = 366 * 24 * 3600

local function show_page()
    if page and page:is_open() then page:set {} end
end

local function enabled(kind)
    if kind ~= "posts" then return cfg[kind] end
    for _, word in ipairs(cfg.keywords) do if word:find("%S") then return true end end
end

local function matches(title)
    local text = title:lower()
    for _, word in ipairs(cfg.keywords) do
        local term = word:match("^%s*(.-)%s*$")
        if term ~= "" and text:find(term:lower(), 1, true) then return true end
    end
end

local function avatar(s, uid, kind, size, key)
    local photo = uid and s.faces[uid]
    if photo then return photo[size] end
    local tint = tints[kind] or color.accent
    if kind == "at" then return ui.text("@", { key = key, color = tint, style = "title" }) end
    return ui.symbol(icons[kind] or "Bell", { key = key, size = math.min(size, 26), color = tint })
end

local function counter(count, key)
    return ui.zstack { key = key,
        ui.progress(1, { key = key and "counter", color = color.destructive,
            frame = { w = count > 99 and 34 or count > 9 and 26 or 19, h = 19 } }),
        ui.text(count > 99 and "99+" or tostring(count), { style = "caption", color = color.primary, transition = "numeric" }),
    }
end

local function view(s)
    local totals, total, pages = {}, 0, { key = s.focus or "overview", open_from = { counter = "recent", summary = "recent" } }
    local categories = { key = "categories", spacing = 4 }
    local rows = {}
    for _, row in ipairs(s.rows) do
        if row.unread then
            totals[row.kind] = (totals[row.kind] or 0) + 1
            total = total + 1
        end
        if not s.focus or s.focus == row.kind then rows[#rows + 1] = row end
    end
    if not s.focus then
        for _, kind in ipairs(kinds) do
            local count = totals[kind] or 0
            local tint = tints[kind]
            local label = labels[kind]
            categories[#categories + 1] = ui.vstack { spacing = 5, frame = { w = "fill" },
                ui.zstack { align = "end", frame = { w = 52, h = 46 },
                    ui.button(avatar(s, nil, kind, 20), function()
                        s.focus = kind
                        publish()
                    end, { key = kind, frame = { w = 48, h = 44 }, accent = tint,
                        accessible_name = label .. "，" .. count .. " 条未读" }),
                    count > 0 and ui.vstack { counter(count), ui.spacer() } or nil,
                },
                ui.text(label, { style = "subtitle", color = count > 0 and color.primary or color.secondary }),
            }
        end
        pages[1] = ui.hstack(categories)
    end
    for first = 1, math.min(s.focus and 16 or 6, #rows), 2 do
        local group = { key = first == 1 and "recent" or "recent" .. first, spacing = 8, frame = { w = "fill" } }
        for i = first, math.min(first + 1, #rows) do
            local row = rows[i]
            local title = (row.unread and "•  " or "") .. row.actor
            group[#group + 1] = ui.button(ui.hstack { frame = { w = "fill" }, padding = { x = 8 }, spacing = 8,
                avatar(s, row.uid, row.kind, 30),
                ui.vstack { align = "start", frame = { w = "fill" },
                    ui.text(title), ui.text(row.title, { style = "caption", color = color.secondary }) },
                ui.text(labels[row.kind], { style = "caption", color = tints[row.kind], shrink = false }),
            }, function() open(s, row) end, { key = row.key, frame = { w = "fill", h = 44 },
                accessible_name = "用浏览器打开" .. labels[row.kind] .. "，" .. row.actor })
        end
        pages[#pages + 1] = ui.vstack(group)
    end
    local unread = s.focus and (totals[s.focus] or 0) or total
    local summary = s.status or (unread > 0 and unread .. " 条未读消息" or "暂无未读消息")
    local photo = avatar(s, s.uid, nil, 22, "avatar")
    local back = s.focus and ui.button(ui.symbol("ChevronLeft"), function()
        s.focus = nil
        publish()
    end, { key = "back", accessible_name = "返回消息" })
    local bottom = pages[1] or ui.text(s.focus == "posts" and not enabled("posts") and "在设置中添加新帖标题关键词" or "暂无这类消息",
        { color = color.secondary })
    return {
        compact = { leading = ui.hstack { spacing = 6, photo, ui.text("NodeSeek", { key = "name" }) },
            trailing = total > 0 and counter(total, "summary") or ui.symbol("Mail", { size = 16, key = "summary", color = color.secondary }) },
        minimal = ui.zstack { align = "end", photo, total > 0 and ui.progress(1,
            { color = color.destructive, frame = { w = 8, h = 8 } }) or nil },
        expanded = { size = "l", leading = back or avatar(s, s.uid, nil, 56, "avatar"),
            center = p.titles(s.focus and labels[s.focus] or s.name, summary),
            trailing = ui.hstack { spacing = 8,
                ui.button(ui.symbol("Refresh", { size = 16 }), function() refresh(true) end,
                    { key = "refresh", accessible_name = "刷新消息", loading = s.loading, disabled = gate == "limited" }),
                ui.button(ui.symbol("Check", { size = 16 }), function()
                    for _, row in ipairs(rows) do row.unread = false end
                    publish()
                end, { key = "read", disabled = unread == 0, accessible_name = s.focus and "本机此类已读" or "本机全部已读" }),
            },
            bottom = #pages > 1 and ui.pager(pages) or bottom,
        },
    }
end

local function alert_view(s, row, n)
    local kind = row.kind
    local label = labels[kind] .. (row.floor and (" · " .. row.floor .. " 楼") or "")
    if n > 1 then label = label .. " · 共 " .. n .. " 条" end
    return {
        compact = { leading = ui.hstack { spacing = 6, avatar(s, row.uid, kind, 20), ui.text(row.actor) },
            trailing = ui.text(label, { color = tints[kind] }) },
        expanded = { size = "m", leading = avatar(s, row.uid, kind, 56),
            center = p.titles(row.actor, "NodeSeek · " .. label),
            trailing = ui.button(ui.symbol("ChevronRight", { color = tints[kind] }), function() open(s, row) end,
                { key = row.key, accent = tints[kind], accessible_name = "用浏览器打开" .. labels[kind] }),
            bottom = ui.text(row.title, { style = "subtitle", color = color.primary, lines = 2 }) },
    }
end

island.preview(function(r)
    local s = { name = "山间来信", faces = {}, rows = {} }
    local examples = { at = "自建相册都有哪些好用的方案？", reply = "小主机的家庭网络配置", message = "周末一起整理一下那份清单吧。",
        system = "你关注的主题有新动态", posts = "家庭影音服务器搭建笔记" }
    if r.channel == "inbox" then
        for _, kind in ipairs(kinds) do
            s.rows[#s.rows + 1] = { actor = "夏日微风", title = examples[kind], kind = kind, key = kind .. ":1", unread = true }
        end
        return { view = view(s), accent = color.accent }
    end
    local kind = r.channel
    if examples[kind] then
        local row = { actor = kind == "system" and "社区通知" or "夏日微风", title = examples[kind], kind = kind, key = kind .. ":1" }
        return { view = alert_view(s, row, 1), accent = tints[kind] }
    end
end)

local function cancel_portraits()
    for _, job in pairs(slots) do if job.cancel then job.cancel() end end
    slots = {}
end

local function reset()
    cancel_portraits()
    for _, alert in pairs(alerts) do alert.handle:dismiss() end
    if act then act:finish() end
    alerts, act, state = {}, nil, nil
end

local function pause()
    if timer then timer:cancel(); timer = nil end
    if task and task.cancel then task.cancel() end
    task = nil
end

local function disconnect()
    pause()
    reset()
    ns.close()
end

local function later(ms)
    local pending
    pending = island.after(ms, function()
        if timer ~= pending then return end
        timer = nil
        if gate == "limited" then
            gate = nil
            pcall(island.secrets.set, slot, profile)
        end
        refresh()
    end)
    timer = pending
end

local function retry_after(reply)
    local value = reply and reply.headers and reply.headers["retry-after"]
    if value then return ns.retry_after(value) end
end

-- 头像只按已校验的社区编号匿名获取。
local function portraits(s)
    if gate or s.no_portraits then return end
    local wanted = { [s.uid] = true }
    local shown = 0
    for _, row in ipairs(s.rows) do
        if not s.focus or s.focus == row.kind then
            if row.uid then wanted[row.uid] = true end
            shown = shown + 1
            if shown >= (s.focus and 16 or 6) then break end
        end
    end
    for _, alert in pairs(alerts) do if alert.row.uid then wanted[alert.row.uid] = true end end
    for id in pairs(s.faces) do if not wanted[id] then s.faces[id] = nil end end
    local pending = 0
    for id, job in pairs(slots) do
        if wanted[id] then pending = pending + 1
        else slots[id] = nil; job.cancel() end
    end
    for id in pairs(wanted) do
        if pending >= 2 then break end
        if s.faces[id] == nil and not slots[id] and id:match("^%d+$") then
            local job = {}
            job.cancel = http.request_async({
                url = "https://www.nodeseek.com/avatar/" .. id .. ".png", timeout_ms = 5000,
            }, function(reply)
                if slots[id] ~= job then return end
                slots[id], s.faces[id] = nil, false
                if reply and reply.status == 429 then return unavailable("limited", retry_after(reply)) end
                if reply and ((reply.status >= 300 and reply.status < 400) or reply.status == 401 or reply.status == 403) then
                    s.no_portraits = true
                    return cancel_portraits()
                end
                local bytes = reply and reply.status == 200 and reply.body
                if bytes and #bytes <= 512 * 1024 then
                    local ok, photos = pcall(function()
                        local result = {}
                        for _, size in ipairs({20, 22, 30, 56}) do
                            result[size] = ui.image({ bytes = bytes }, { size = size, corner = size / 2, fit = "cover" })
                        end
                        return result
                    end)
                    if ok then
                        s.faces[id] = photos
                        for _, alert in pairs(alerts) do
                            if alert.row.uid == id then
                                alert.handle:update { view = alert_view(s, alert.row, alert.count) }
                            end
                        end
                        return publish()
                    end
                end
                portraits(s)
            end)
            if job.cancel then slots[id], pending = job, pending + 1 else s.faces[id] = false end
        end
    end
end

function publish()
    if not state then return end
    if act then act:set { account = state }
    else
        act = island.activity { id = "inbox", channel = "inbox", accent = color.accent, priority = 35,
            state = { account = state }, view = function(v) return view(v.account) end }
    end
    portraits(state)
end

function open(s, row)
    if s ~= state or not profile or clearing then return end
    local target = row.post and "post" or "message"
    if not ns.open(profile, target, row.post or row.uid, row.floor) then
        s.status = "无法打开默认浏览器"
        publish()
    end
end

local function alert(entry)
    local row = entry.row
    local kind = row.kind
    if alerts[kind] then alerts[kind].handle:dismiss() end
    alerts[kind] = entry
    entry.handle = island.alert { id = row.key, channel = kind, accent = tints[kind],
        view = alert_view(state, row, entry.count), on_end = function()
            if alerts[kind] == entry then alerts[kind] = nil end
        end }
end

local function identity(row)
    if row.comment_id then return "comment:" .. row.comment_id end
    if row.post and row.floor then return "floor:" .. row.post .. ":" .. row.floor end
    return row.kind .. ":" .. row.id
end

local function newer(a, b)
    return not b or #a > #b or (#a == #b and a > b)
end

local function merge(s, source, rows, fresh)
    local added, high, known = {}, {}, {}
    for _, row in ipairs(s.rows) do known[row.key] = row end
    for _, row in ipairs(rows) do
        local kind, key = row.kind, identity(row)
        local last = s.latest[kind]
        local other = source ~= "message" or (row.receiver == s.uid and row.uid ~= s.uid)
        local match = source ~= "posts" or (last and matches(row.title))
        if enabled(kind) and other and newer(row.id, high[kind] or last) then high[kind] = row.id end
        if enabled(kind) and other and match and row.unread and newer(row.id, last) and not known[key] then
            if kind == "system" and not cfg.message then row.title = "打开 NodeSeek 查看系统消息" end
            row.key = key
            known[key] = row
            added[#added + 1] = row
            if last then
                local entry = fresh[kind] or { row = row, count = 0 }
                entry.count = entry.count + 1
                fresh[kind] = entry
            end
        end
    end
    -- 私信和系统来自同一页，单独启用任一类都只建立自己的起点。
    for _, kind in ipairs(source == "message" and { "message", "system" } or { source }) do
        if enabled(kind) then s.latest[kind] = high[kind] or s.latest[kind] or "0" end
    end
    if #added == 0 then return false end
    for _, row in ipairs(s.rows) do added[#added + 1] = row end
    s.rows = {}
    local counts = {}
    for _, row in ipairs(added) do
        counts[row.kind] = (counts[row.kind] or 0) + 1
        if counts[row.kind] <= 16 then s.rows[#s.rows + 1] = row end
    end
    return true
end

local function request(kind, cb)
    local job, err = {}
    task = job
    local function done(body, err, retry_ms)
        if task ~= job then return end
        task = nil
        cb(body and json.decode(body) or nil, err, retry_ms)
    end
    if kind == "posts" then
        job.cancel = http.request_async({ url = "https://rss.nodeseek.com/", timeout_ms = 8000 }, function(reply)
            if task ~= job then return end
            local body = reply and reply.status == 200 and ns.posts(reply.body)
            done(body, not body and "network", retry_after(reply))
        end)
    else
        job.cancel, err = ns.request(profile, kind, done)
    end
    if not job.cancel then done(nil, err or "network") end
end

local failures, rss_failures, rss_next = 0, 0, 0
local function backoff(n, retry_ms)
    return math.max(math.min(60000 * 2 ^ n, 900000), retry_ms or 0)
end

local function suspend(reason, message)
    disconnect()
    gate, authorizing, notice = reason, false, message
    local status = reason == "verify" and "需验证" or reason == "login" and "需重新登录" or "需登录"
    local detail = reason == "verify" and "请完成网站验证" or reason == "login" and "请重新登录"
        or "请登录并同步"
    act = island.activity { id = "inbox", channel = "inbox", accent = color.warning, priority = 35,
        view = function()
            local warning = ui.symbol("Warning", { size = 18, color = color.warning })
            return {
                compact = { leading = ui.hstack { spacing = 6, warning, ui.text("NodeSeek") }, trailing = ui.text(status) },
                minimal = warning,
                expanded = { size = "m", leading = warning, center = p.titles("同步已暂停", detail),
                    bottom = ui.text("右键选择“配置「NodeSeek」…”，进入「社区消息」", { lines = 2, color = color.secondary }) },
            }
        end }
    show_page()
end

function unavailable(err, retry_ms)
    if err == "blocked" then
        return suspend("verify", "网站要求验证，同步已暂停。完成验证后自动恢复同步。")
    elseif err == "expired" then
        return suspend("login", "登录已过期，同步已暂停。请重新登录。")
    elseif err == "unauthorized" then
        return suspend(err, "尚未登录，请登录并同步。")
    elseif err == "limited" then
        gate, notice = "limited", limited
        pause()
        cancel_portraits()
        if retry_ms and retry_ms > 0 and retry_ms < max_wait_s * 1000 then
            local now = os.time()
            local until_s = now + math.ceil(retry_ms / 1000) + 1
            pcall(island.secrets.set, slot, "wait:" .. now .. ":" .. until_s .. ":" .. profile)
        end
    else
        notice = "同步失败，将稍后重试"
    end
    if state then state.status, state.loading = notice, false; publish() end
    failures = math.min(failures + 1, 4)
    later(backoff(failures, retry_ms))
    show_page()
end

function refresh(manual)
    if not profile or task or clearing then return end
    if authorizing then
        local status = ns.authorization()
        if status == "pending" then
            if not timer then later(60000) end
            return
        end
        if status ~= "accepted" then
            return suspend(gate, status == "cancelled" and "已取消登录，同步已暂停" or "无法完成授权，请检查 WebView2 运行时后重试")
        end
        authorizing, gate, notice = false, nil, "登录成功，正在同步…"
        show_page()
    end
    if gate then return end
    pause()
    if manual and state then state.loading = true; publish() end
    request("profile", function(account, err, retry_ms)
        if not account or not account.uid then return unavailable(err, retry_ms) end
        local changed = false
        if not state or state.uid ~= account.uid then
            reset()
            state = { uid = account.uid, rows = {}, latest = {}, faces = {} }
            changed = true
        end
        local s, fresh, failed, results = state, {}, false, {}
        if s.name ~= account.name then s.name, changed = account.name, true end
        local sources = {}
        for _, key in ipairs({ "at", "reply", "message", "posts" }) do
            if enabled(key) or (key == "message" and cfg.system) then sources[#sources + 1] = key end
        end
        local function next_source(i)
            local kind = sources[i]
            if not kind then
                -- 整批回执到齐再推进游标，途中切换账号或设置不会吞掉下次提醒。
                for _, source in ipairs(sources) do
                    if results[source] then changed = merge(s, source, results[source], fresh) or changed end
                end
                if manual then
                    for uid, photo in pairs(s.faces) do if not photo then s.faces[uid] = nil end end
                end
                notice = failed and "部分消息同步失败，将稍后重试"
                    or (enabled("posts") and rss_failures > 0 and "新帖订阅暂不可用，稍后重试" or nil)
                for _, name in ipairs(kinds) do if fresh[name] then alert(fresh[name]) end end
                if changed or s.loading or s.status ~= notice then
                    s.loading, s.status = false, notice
                    publish()
                    show_page()
                end
                failures = failed and math.min(failures + 1, 4) or 0
                local rss_only = #sources == 1 and sources[1] == "posts"
                if #sources > 0 then later(backoff(failures, rss_only and (rss_next - os.time()) * 1000)) end
                return
            end
            if kind == "posts" and os.time() < rss_next then return next_source(i + 1) end
            request(kind, function(result, reason, retry)
                if result and result.items then
                    results[kind] = result.items
                    if kind == "posts" then rss_failures, rss_next = 0, 0 end
                elseif kind == "posts" then
                    rss_failures = math.min(rss_failures + 1, 4)
                    rss_next = os.time() + math.ceil(backoff(rss_failures, retry) / 1000)
                elseif reason == "blocked" or reason == "expired" or reason == "unauthorized" or reason == "limited" then
                    return unavailable(reason, retry)
                else failed = true end
                next_source(i + 1)
            end)
        end
        next_source(1)
    end)
end

local function stop()
    disconnect()
    failures, profile, notice, clearing, gate, authorizing = 0, nil, nil, false, nil, false
end

local function account_slot(settings)
    local account = settings.account
    return type(account) == "table" and type(account.slot) == "string" and account.slot ~= "" and account.slot or nil
end

local function load_profile()
    if not slot then return true end
    local ok, saved = pcall(island.secrets.get, slot)
    if not ok then
        notice = "无法读取专属网页资料，请重试"
        return false
    end
    if not saved then return true end
    local issued, deadline, id = saved:match("^wait:(%d+):(%d+):(v2:.+)$")
    saved = id or saved
    profile = saved:match("^clear:(.+)$")
    if profile or cfg.account.clear == true or not saved:match("^v2:") then
        profile = profile or saved
        clearing, notice = "retry", "登录资料需清除，请先点「退出并清除」，再重新登录。"
        return false
    end
    profile = saved
    if id then
        local now, start, finish = os.time(), tonumber(issued), tonumber(deadline)
        -- 系统时间回拨或损坏的截止时间不能让账号永久停刷。
        if start <= now and now < finish and finish - start <= max_wait_s then
            gate, notice = "limited", limited
            later((finish - now) * 1000)
            return false
        end
        pcall(island.secrets.set, slot, profile)
    end
    return true
end

local function restore()
    stop()
    slot = account_slot(cfg)
    if load_profile() then refresh() end
    show_page()
end

-- 配置中只保存凭据槽引用。
local function login(ctx)
    if clearing or authorizing or gate == "limited" then return end
    if not profile and not load_profile() then return show_page() end
    if not profile then
        local id, folder = ctx.new_id(), "v2:" .. ctx.new_id()
        if not pcall(ctx.config.commit, { settings = { account = { slot = id } }, secrets = { [id] = folder } }) then
            notice = "无法保存专属网页设置"
            return show_page()
        end
        slot, profile = id, folder
    end
    disconnect()
    gate = gate == "verify" and "verify" or "login"
    if ns.open(profile, gate) then
        authorizing = true
        notice = "请在专属网页完成登录或验证。登录后自动关闭窗口并同步，提前关窗可取消。"
        later(60000)
    else return suspend(gate, "无法打开专属网页，请检查 WebView2 运行时") end
    show_page()
end

local function logout(ctx)
    if not profile or clearing == true then return end
    pause()
    reset()
    authorizing = false
    -- 清理期间重载也只能重试退出，不能自动恢复会话。
    local marked = pcall(island.secrets.set, slot, "clear:" .. profile)
    if not marked then
        marked = pcall(ctx.config.commit, { settings = { account = { slot = slot, clear = true } } })
    end
    clearing, notice = true, "正在清除专用会话和网页资料…"
    show_page()
    request("logout", function(ok, err)
        ns.close()
        -- 无效标识没有可访问的会话目录，只移除用户明确要求清除的凭据槽。
        if not ok and err ~= "invalid" then
            clearing = "retry"
            notice = marked and "清除未完成，请重试退出并清除" or "清除失败，关闭或重载可能恢复原会话，请先重试"
            return show_page()
        end
        profile, clearing, gate, failures = nil, false, nil, 0
        local saved = ctx.session:is_open() and pcall(ctx.config.commit,
            { settings = { account = {} }, secrets = { [slot] = false } })
        if not saved then saved = pcall(island.secrets.delete, slot) end
        if saved then slot, notice = nil, nil else notice = "专用会话已清除，本机配置无法更新" end
        show_page()
    end)
end

island.preferences { mount = function(ctx)
    page = ctx.session
    return { view = function()
        local label = gate == "verify" and "验证并同步" or (profile and "重新登录并同步" or "登录并同步")
        local login_action = not clearing and prefs.action { label = label, style = "primary", disabled = authorizing or gate == "limited",
            on_click = function() login(ctx) end }
        local clear = profile and prefs.action { label = "退出并清除", style = "destructive", loading = clearing == true,
            on_click = function() logout(ctx) end } or nil
        local info = notice or (state and "已登录，正在通过 HTTP 同步。"
            or "在独立的 Edge WebView2 窗口登录 NodeSeek，成功后自动同步消息和新帖。")
        return prefs.page { tabs = {{ id = "account", title = "社区消息", children = {
            prefs.section { title = state and state.name or "NodeSeek", description = info,
                actions = clearing and { clear } or { login_action, clear }, children = {
                    prefs.row { title = "专用会话由当前 Windows 用户加密保存",
                        description = "帖子和私信在默认浏览器打开，可能需要单独登录。" },
                } },
            prefs.section { title = "计入未读并提醒",
                description = "退出会清除专用会话、网页资料和本机未读。待阅仍可能包含私信片段，可逐条清除，停用或重载插件也会清除。",
                children = { prefs.settings_section { keys = { "at", "reply", "message", "system" } } } },
            prefs.section { title = "监控新帖", description = "从公开 RSS 订阅，只检查标题。首次同步仅记录起点。",
                children = { prefs.setting { key = "keywords" } } },
        } }} }
    end, close = function() page = nil end }
end }

island.on("settings", function(settings)
    local previous = cfg
    cfg = settings
    if slot ~= account_slot(cfg) then return restore() end
    if clearing or authorizing or not profile or (gate and gate ~= "limited") then return end
    if not gate then pause() end
    if state then
        local s = state
        s.focus, s.loading = nil, false
        for _, kind in ipairs(kinds) do
            if not enabled(kind) or (kind == "system" and previous.message and not cfg.message)
                or (kind == "posts" and table.concat(previous.keywords, "\n") ~= table.concat(cfg.keywords, "\n")) then
                if alerts[kind] then alerts[kind].handle:dismiss(); alerts[kind] = nil end
                for i = #s.rows, 1, -1 do if s.rows[i].kind == kind then table.remove(s.rows, i) end end
                s.latest[kind] = nil
            end
        end
        publish()
    end
    refresh()
end)
island.on("island.nodeseek.closed", function()
    if authorizing then refresh() end
end)
island.on("presentation", function(id, mode)
    if id == "inbox" and mode ~= "expanded" and state and state.focus then state.focus = nil; publish() end
end)
island.on("unload", stop)
restore()
