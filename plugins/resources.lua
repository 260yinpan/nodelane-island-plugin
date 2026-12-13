--[[
==IslandPlugin==
@id          resources
@name        资源占用
@description 查看 CPU、GPU、内存和磁盘负载，以及运行时间和功耗
@version     0.1.0
@author      Island
@api         1
@icon        
==/IslandPlugin==

==Settings==
[style]
type = "select"
label = "紧凑样式"
default = "rings"
options = [
    { value = "rings", label = "圆环" },
    { value = "percent", label = "圆环和百分比" },
]

[cpu]
type = "toggle"
label = "CPU"
default = true

[gpu]
type = "toggle"
label = "GPU"
description = "显示最忙的 GPU 引擎的使用率。"
default = true

[memory]
type = "toggle"
label = "内存"
default = true

[disk]
type = "toggle"
label = "磁盘"
description = "显示所有物理磁盘的平均活动时间占比。"
default = true
==/Settings==

==Channels==
[usage]
label = "资源占用"
description = "每秒刷新已开启的读数。关闭全部项目后停止采样。"
kind = "activity"
resident = "always"
==/Channels==
]]
local resources = require "island.resources"
local p = require "island.presentation"
local ui, cfg, color = island.ui, island.settings, p.color
local act, sampler, tick
local order = { "cpu", "gpu", "memory", "disk" }
local labels = { cpu = "CPU", gpu = "GPU", memory = "内存", disk = "磁盘" }
local letters = { cpu = "C", gpu = "G", memory = "M", disk = "D" }

local function enabled()
    local items = {}
    for _, id in ipairs(order) do
        if cfg[id] then items[#items + 1] = id end
    end
    return items
end

local function tint(v)
    if not v then return color.tertiary end
    if v >= 0.85 then return color.destructive end
    if v >= 0.60 then return color.warning end
    return color.positive
end

local function ring(id, v)
    local accent = tint(v)
    return ui.ring(v or 0, {
        key = id, color = accent, cap = "round",
        center = ui.text(letters[id], { style = "caption", color = accent }),
    })
end

local function meters(s, first, last, number_gap)
    if first > last then return end
    local row = { spacing = number_gap and p.gap.controls or 2 * p.gap.inline }
    for i = first, last do
        local id = s.items[i]
        local v = s.data[id]
        local item = ring(id, v)
        if number_gap then
            -- 每侧最多两组，2 × (22 + 6 + 34) + 8 = 132 DIP。展开顶行缩小间距，四组共 256 DIP。
            item = ui.hstack { spacing = number_gap, item,
                ui.text(v and (math.floor(v * 100 + 0.5) .. "%") or "—", {
                    key = id .. ":pct", style = "caption", transition = "numeric",
                    frame = { w = 34 }, color = v and color.primary or color.tertiary,
                }),
            }
        end
        row[#row + 1] = item
    end
    return ui.hstack(row)
end

local function elapsed(seconds)
    local days, hours = math.floor(seconds / 86400), math.floor(seconds / 3600) % 24
    local minutes = math.floor(seconds / 60) % 60
    if days > 0 then return string.format("%d天 %02d:%02d", days, hours, minutes) end
    return string.format("%02d:%02d:%02d", hours, minutes, seconds % 60)
end

local function bytes(n, speed)
    if not n then return end
    local unit = "B"
    for _, next_unit in ipairs({ "KiB", "MiB", "GiB", "TiB" }) do
        if n < 1024 then break end
        n, unit = n / 1024, next_unit
    end
    return string.format((unit == "B" or n >= 100) and "%.0f %s" or "%.1f %s", n, unit)
        .. (speed and "/s" or "")
end

local function watts(value)
    return value and string.format("%.1f W", value)
end

local function reading(key, label, value)
    return ui.hstack { key = key, frame = { w = "fill" }, spacing = p.gap.inline,
        ui.text(label, { style = "subtitle", color = color.secondary }),
        ui.spacer(0),
        ui.text(value or "—", { style = "metric", color = value and color.primary or color.tertiary,
            transition = "numeric" }),
    }
end

local function details(id, d)
    if id == "cpu" then
        local mhz = d.cpu_mhz or d.requested_mhz
        return reading("freq", d.requested_mhz and "请求频率" or "实际频率", mhz and string.format("%.2f GHz", mhz / 1000)),
            reading("package", "封装功耗", watts(d.cpu_watts))
    elseif id == "gpu" then
        return reading("dedicated", "专用显存", bytes(d.gpu_dedicated)),
            reading("shared", "共享显存", bytes(d.gpu_shared))
    elseif id == "memory" then
        return reading("used", "已用", bytes(d.memory_used)), reading("total", "总量", bytes(d.memory_total))
    else
        return reading("read", "读取", bytes(d.disk_read, true)), reading("write", "写入", bytes(d.disk_write, true))
    end
end

local function pages(s)
    local d = s.data
    local rows = { key = "details", spacing = 16, frame = { w = "fill" } }
    for i, id in ipairs(s.items) do
        rows[i] = ui.hstack { key = id .. ":row", spacing = 2 * p.gap.columns,
            ui.text(labels[id], { style = "title", color = color.primary, frame = { w = 42 } }),
            details(id, d),
        }
    end
    local system = { key = "system", spacing = 16, frame = { w = "fill" },
        reading("boot", "开机时间", d.boot_time and os.date("%Y-%m-%d %H:%M", d.boot_time)),
    }
    if d.processors then system[#system + 1] = reading("cores", "逻辑处理器", tostring(d.processors)) end
    if d.meter_watts then system[#system + 1] = reading("meter", "硬件功率计", watts(d.meter_watts)) end
    if d.battery_watts then system[#system + 1] = reading("battery", "电池放电功率", watts(d.battery_watts)) end
    if not d.meter_watts and not d.battery_watts then
        system[#system + 1] = reading("power", "功率计与电池放电", "暂无硬件读数")
    end
    -- 140 DIP 最多容纳四行。开关较少时合并为一页，避免只剩一行的详情页。
    if #rows + #system <= 4 then
        for _, row in ipairs(system) do rows[#rows + 1] = row end
        return ui.vstack(rows)
    end
    return ui.pager { key = "pages", ui.vstack(rows), ui.vstack(system) }
end

local function view(s)
    local count, number_gap = #s.items, s.style == "percent" and p.gap.inline
    -- 纯圆环同槽居中：独占和并排时宿主的槽间距不同，不能拿它分隔中间两环。
    local split = number_gap and math.ceil(count / 2) or count
    local leading = meters(s, 1, split, number_gap)
    if split == count then leading = ui.hstack { spacing = 0, ui.spacer(0), leading, ui.spacer(0) } end
    -- Minimal 保留最忙的可用一项；同一资源在三个呈现中复用 Key。
    local peak = s.items[1]
    for _, id in ipairs(s.items) do
        if (s.data[id] or -1) > (s.data[peak] or -1) then peak = id end
    end
    return {
        compact = { leading = leading, trailing = meters(s, split + 1, count, number_gap) },
        minimal = ring(peak, s.data[peak]),
        expanded = {
            size = "xl",
            leading = p.badge("\u{f120}", color.accent, "icon"),
            center = ui.vstack { spacing = p.gap.inline, align = "start",
                ui.text("资源占用", { key = "title", style = "title", color = color.primary }),
                meters(s, 1, count, p.gap.title),
            },
            trailing = ui.vstack { spacing = p.gap.inline, align = "end", frame = { w = 88 },
                ui.text("已运行", { style = "subtitle", color = color.secondary }),
                ui.text(elapsed(s.data.uptime), {
                    key = "uptime", style = "metric", color = color.primary, transition = "numeric",
                }),
            },
            bottom = pages(s),
        },
    }
end

local function stop()
    if tick then tick:cancel(); tick = nil end
    if sampler then sampler:close(); sampler = nil end
end

local function sample()
    -- 缺失的字段必须随整份快照一起移除，避免计数器重置后继续显示旧值。
    act:set { data = sampler:sample() }
end

local function configure(settings)
    cfg = settings
    local items = enabled()
    if act and table.concat(items) == table.concat(act.state.items) then
        act:set { style = cfg.style }
        return
    end
    stop()
    if #items == 0 then
        if act then act:finish(); act = nil end
        return
    end
    sampler = resources.open(cfg)
    local state = { items = items, style = cfg.style, data = sampler:sample() }
    if act then
        act:set(state)
    else
        act = island.activity {
            id = "usage", channel = "usage", priority = 20, accent = color.accent,
            state = state, view = view,
        }
    end
    tick = island.every(1000, sample)
end

island.on("settings", configure)
island.on("unload", stop)
-- PDH 冷启动可能超过宿主的预览时限，首帧采集完成后再通知偏好窗口可以预览。
configure(cfg)
island.preview(function(request)
    if request.kind ~= "activity" or request.channel ~= "usage" then return end
    local items = enabled()
    local example = {
        cpu = 0.32, gpu = 0.86, memory = 0.625, disk = 0.08, processors = 16,
        cpu_mhz = 4200, cpu_watts = 56.8, gpu_dedicated = 3.5 * 2^30, gpu_shared = 384 * 2^20,
        memory_used = 20 * 2^30, memory_total = 32 * 2^30, disk_read = 24 * 2^20, disk_write = 5 * 2^20,
        uptime = 31563, boot_time = os.time { year = 2026, month = 8, day = 12, hour = 9, min = 16 },
        meter_watts = 112.4,
    }
    if #items > 0 and not cfg.cpu then example.processors = nil end
    return { view = view { items = #items > 0 and items or order, data = example, style = cfg.style },
        accent = color.accent }
end)
