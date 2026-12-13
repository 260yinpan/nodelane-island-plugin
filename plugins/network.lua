--[[
==IslandPlugin==
@id          network
@name        网络速度
@description 主接口实时网速、内外网 IP 与本次运行流量
@version     0.1.0
@author      Island
@api         1
@icon        Globe
==/IslandPlugin==

==Settings==
[online_ip]
type = "toggle"
label = "展开时查询外网 IP 和国家或地区"
description = "通过 Cloudflare 查询，不发送内网地址。"
default = true
==/Settings==

==Channels==
[speed]
label = "网络速度"
description = "常驻显示主接口的上传和下载速度。"
kind     = "activity"
resident = "always"
==/Channels==
]]
local network = require "island.network"
local p = require "island.presentation"
local ui, color, gap = island.ui, p.color, p.gap
local act, expanded, pending
local online, serial = island.settings.online_ip, 0

local function cancel()
    if pending then
        pending:cancel()
        pending = nil
        network.lookup(nil)
    end
end

local function result(at, text)
    local ip, country = (text or ""):match("^([%x.:]+)\n([^\r\n]+)$")
    return { ip = ip or "查询失败", country = country, expires = at + (ip and 300 or 30) }
end

local function query(row, cached, force)
    if not online or not row or not expanded then
        cancel()
        if not online or not row or cached.loading or (cached.expires and row.at >= cached.expires) then
            return {}
        end
        return cached
    end
    if pending then
        -- 原生查询限时 4 秒；若队列拥塞丢失回执，下一次采样也能解除加载态。
        if row.at < cached.expires then return cached end
        cancel()
        return result(row.at)
    end
    if not force and row.at < (cached.expires or 0) then return cached end

    -- 每次请求单独订阅，切网或关闭查询前已入队的事件不能写回新地址。
    serial = serial + 1
    local event = "island.network." .. serial
    pending = island.on(event, function(text)
        cancel()
        act:set { wan = result(act.state.row.at, text) }
    end)
    if network.lookup(event) then return { loading = true, expires = row.at + 5 } end
    cancel()
    return result(row.at)
end

local function refresh()
    local s = act.state
    if expanded and online and s.row and not pending then
        act:set { wan = query(s.row, s.wan, true) }
    end
end

local units = { "", "K", "M", "G", "T", "P", "E" }
local function measure(value, suffix)
    -- 十进制单位，按四舍五入后的读数升档，避免紧凑态出现四位整数。
    local n = 1
    while value >= 999.5 and n < #units do
        value, n = value / 1000, n + 1
    end
    local digits = n > 1 and value < 9.95 and "%.1f" or "%.0f"
    return string.format(digits, value), units[n] .. suffix
end

local function speed(icon, tint, rate)
    local value, unit = measure(rate, "B/s")
    -- 预留完整读数宽度，单位切换时不推动相邻插件。
    return ui.zstack { frame = { w = 82 }, align = "start",
        ui.hstack { spacing = gap.inline,
            ui.symbol(icon, { key = icon, size = p.size.icon, color = tint }),
            p.metric { key = icon .. ":rate", value = value, unit = unit, color = color.primary },
        },
    }
end

local function field(key, label, value)
    return ui.hstack { key = key, spacing = gap.controls,
        ui.text(label, { style = "subtitle", color = color.secondary, shrink = false }),
        ui.spacer(0),
        ui.text(value or "—", { style = "metric", color = color.primary, transition = "blur" }),
    }
end

local function addresses(s)
    local enabled = online and s.row
    local message = not online and "联网查询已关闭" or not s.row and "未连接网络"
        or s.wan.loading and "查询中…" or s.wan.ip
    return ui.vstack { key = "addresses", spacing = gap.columns, align = "start",
        field("wan", "外网 IP", message),
        field("lan", "内网 IP", s.row and s.row.ip),
        field("country", "国家或地区", enabled and s.wan.country),
        p.actions {
            { key = "refresh", icon = "Refresh", label = "刷新外网信息", disabled = not enabled,
              loading = s.wan.loading, on_click = enabled and refresh or nil },
        },
    }
end

local function traffic(key, label, tint, total, history)
    local value, unit = measure(total, "B")
    -- 两个方向各按本列最近峰值归一化，上传量很小时也能看到趋势。
    local samples, peak = {}, math.max(1, unpack(history))
    for i, v in ipairs(history) do samples[i] = v / peak end
    return ui.vstack { key = key, frame = { w = "fill" }, spacing = gap.controls, align = "start",
        ui.text(label, { style = "subtitle", color = color.secondary }),
        p.metric { key = key .. ":total", value = value, unit = unit, style = "kpi", color = color.primary },
        ui.sparkline(samples, { color = tint, frame = { w = "fill", h = 36 } }),
    }
end

local function view(s)
    local up = speed("Upload", s.row and color.accent or color.tertiary, s.up)
    local down = speed("Download", s.row and color.positive or color.tertiary, s.down)
    local subtitle = s.row and s.row.name or "未连接网络"
    if s.row and s.row.link then
        local value, unit = measure(s.row.link, "bps")
        subtitle = subtitle .. "  ·  下行链路 " .. value .. " " .. unit
    end
    return {
        compact = { leading = up, trailing = down },
        minimal = ui.symbol("Globe", { key = "network", color = s.row and color.accent or color.tertiary }),
        expanded = {
            size = "xl",
            leading = p.badge("Globe", color.accent, "network"),
            center = p.titles("网络速度", subtitle),
            trailing = ui.vstack { spacing = gap.controls, up, down },
            bottom = ui.pager { key = "pages", addresses(s),
                ui.vstack { key = "traffic", spacing = gap.columns, align = "start",
                    ui.hstack { spacing = gap.columns,
                        traffic("sent", "累计上传", color.accent, s.sent, s.uploads),
                        traffic("received", "累计下载", color.positive, s.received, s.downloads),
                    },
                    ui.text("自本次插件启动以来  ·  曲线为最近 30 次主接口速率采样",
                        { style = "caption", color = color.tertiary }),
                },
            },
        },
    }
end

local function history(old, latest)
    local values = {}
    for i = 1, 29 do values[i] = old and old[i + 1] or 0 end
    values[30] = latest
    return values
end

local function sample()
    local s, row = act.state, network.sample() or false
    if not row and not s.row then return end
    local same = row and s.row and row.id == s.row.id and row.ip == s.row.ip
    local up, down, sent, received = 0, 0, s.sent, s.received
    -- 首次、重连、切网和计数回退只建基线；跨接口保留本次运行已确认的增量。
    if same and row.at > s.row.at and row.sent >= s.row.sent and row.received >= s.row.received then
        local dt = row.at - s.row.at
        local tx, rx = row.sent - s.row.sent, row.received - s.row.received
        sent, received = sent + tx, received + rx
        up, down = tx / dt, rx / dt
    end
    if not same then cancel() end
    act:set {
        row = row, wan = query(row, same and s.wan or {}),
        up = up, down = down, sent = sent, received = received,
        uploads = history(same and s.uploads, up), downloads = history(same and s.downloads, down),
    }
end

island.preview(function(request)
    if request.kind == "activity" and request.channel == "speed" then
        local uploads, downloads = {}, {}
        for i = 1, 30 do
            uploads[i], downloads[i] = (i * 7) % 17, (i * i) % 23
        end
        return { accent = color.accent, view = view {
            row = { name = "以太网", ip = "192.0.2.18", link = 1000000000 },
            wan = { ip = "203.0.113.42", country = "新加坡" },
            up = 680000, down = 8400000, sent = 348000000, received = 2600000000,
            uploads = uploads, downloads = downloads,
        } }
    end
end)

act = island.activity {
    id = "speed", channel = "speed", priority = 20, accent = color.accent, view = view,
    state = { row = network.sample() or false, wan = {}, up = 0, down = 0, sent = 0, received = 0,
              uploads = history(nil, 0), downloads = history(nil, 0) },
}
-- 即使暂时不可见也按秒计量，避免把隐藏期间的切网误算成流量。
local tick = island.every(1000, sample)
island.on("presentation", function(id, mode)
    if id ~= "speed" then return end
    expanded = mode == "expanded"
    local s = act.state
    local wan = query(s.row, s.wan)
    if wan ~= s.wan then act:set { wan = wan } end
end)
island.on("settings", function(cfg)
    online = cfg.online_ip
    local s = act.state
    act:set { wan = query(s.row, s.wan) }
end)
island.on("unload", function()
    tick:cancel()
    cancel()
end)
