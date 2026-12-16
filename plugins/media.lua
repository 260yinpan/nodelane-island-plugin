--[[
==IslandPlugin==
@id          media
@name        正在播放
@description 系统媒体播控、音量与同步歌词
@version     0.3.1
@author      NodeLane
@api         1
@min_host    0.4.4
@icon        media.store/icon.png
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "媒体强调色"
default = "#30D158"

[show_progress]
type = "toggle"
label = "显示播放进度"
default = true

[online_lyrics]
type = "toggle"
label = "展开时联网匹配歌词"
default = true
==/Settings==

==Channels==
[playback]
label = "正在播放"
description = "系统媒体会话活跃时显示曲目与播控。"
kind     = "activity"
resident = "always"
==/Channels==
]]
local media = require "island.media"
local ffi = require "ffi"
ffi.cdef [[ uint64_t __stdcall GetTickCount64(void); ]]
local p = require "island.presentation"
local ui, cfg = island.ui, island.settings
local activity_id = "playback"
local color = p.color
local act, presentation, accent, tick, period, gap, last_read_error
local lookup, lyric_timer, lyric_duration
local clock_at, clock_position
local track_id, request_id = 0, 0
local toggle_details, seek
local details, prefer_lyrics = true, false

local function now()
    return tonumber(ffi.C.GetTickCount64())
end

local sample_ms = 60
local quiet = { 3/22, 3/22, 3/22, 3/22, 3/22, 3/22, 3/22 }
local function wave(levels, output)
    if not output or output.volume == 0 then return quiet end
    if output.bands then
        -- 各柱独立响应低音到高音；按紧凑态像素量化，静音时不重复发布。
        local bars, changed = {}, false
        for i, level in ipairs(output.bands) do
            bars[i] = (3 + math.floor(19 * level + 0.5)) / 22
            if bars[i] ~= levels[i] then changed = true end
        end
        return changed and bars or levels
    end
    -- 不支持回环的设备仍可显示最近七次实际峰值。
    local h = (3 + math.floor(19 * math.sqrt(output.peak) + 0.5)) / 22
    for i = 1, 7 do
        if levels[i] ~= h then
            return { levels[2], levels[3], levels[4], levels[5], levels[6], levels[7], h }
        end
    end
    return levels
end

local function parse_lrc(text)
    local lines = {}
    local offset = tonumber(text:match("%[offset:([+-]?%d+)%]")) or 0
    -- 一句可能复用多个时间戳；跳过标签和空行，按时间重新排列重复的副歌。
    for row in text:gmatch("[^\r\n]+") do
        local times, at = {}, 1
        while true do
            local m, s, fraction, tail = row:match("^%[(%d%d?%d?):([0-5]%d)(%.?%d*)%]()", at)
            if not tail or (fraction ~= "" and fraction:sub(1, 1) ~= ".") then break end
            times[#times + 1] = tonumber(m) * 60 + tonumber(s .. fraction) - offset / 1000
            at = tail
        end
        if #times > 0 and #row - at < 1024 then
            local words = row:sub(at):gsub("<%d+:%d+%.%d+>", ""):match("^%s*(.-)%s*$")
            if words ~= "" then
                for _, time in ipairs(times) do lines[#lines + 1] = { time = time, text = words } end
            end
        end
    end
    table.sort(lines, function(a, b) return a.time < b.time end)
    return lines
end

local function current_line(lines, seconds)
    -- 跳转可能向前或向后；找最后一个已到达的时间戳，前奏期间不提前高亮。
    local lo, hi = 0, lines and #lines or 0
    while lo < hi do
        local mid = math.ceil((lo + hi) / 2)
        if lines[mid].time <= seconds then lo = mid else hi = mid - 1 end
    end
    return lo
end

local function can_lookup(s)
    return cfg.online_lyrics and not s.is_video and s.title ~= "" and s.artist ~= "" and s.duration > 0
end

local function stop_lookup()
    if lyric_timer then lyric_timer:cancel(); lyric_timer = nil end
    if lookup then
        lookup:cancel()
        lookup = nil
        media.lyrics(nil)
    end
end

local function playhead(s)
    if not s.playing then return s.position end
    return math.min(s.duration, clock_position + (now() - clock_at) / 1000)
end

local function request_lyrics(s)
    if presentation ~= "expanded" or not can_lookup(s) or s.lyrics or lyric_timer then return end
    -- 连续切歌只查停稳的曲目。每次请求独占事件名，取消后在途的回执也不会串歌。
    lyric_timer = island.after(300, function()
        request_id = request_id + 1
        local event = "island.media.lyrics." .. request_id
        local function finish(text)
            stop_lookup()
            local lines = parse_lrc(text)
            act:set { lyrics = lines, line = current_line(lines, playhead(act.state)) }
        end
        lookup = island.on(event, finish)
        lyric_duration = act.state.duration
        local ok, err = media.lyrics(act.state, event)
        if ok then
            -- 四个来源各最多 3 秒；队列拥塞丢失回执时也要退出匹配状态。
            lyric_timer = island.after(15000, function() finish("") end)
        else
            island.log.warn(err)
            finish("")
        end
    end)
end

local function lyric_color()
    -- 用户可选黑色等深色强调色。按 sRGB 相对亮度检查黑底对比度，低于 4.5:1 改用白字。
    local function linear(at)
        local v = tonumber(cfg.accent:sub(at, at + 1), 16) / 255
        return v <= 0.04045 and v / 12.92 or ((v + 0.055) / 1.055) ^ 2.4
    end
    local luminance = 0.2126 * linear(2) + 0.7152 * linear(4) + 0.0722 * linear(6)
    return luminance >= 0.175 and cfg.accent or color.primary
end

local function lyrics_page(s, xl)
    local page = { key = "lyrics", frame = { w = "fill" }, spacing = 0 }
    local lines = s.lyrics
    if not lines or #lines == 0 then
        local message = not cfg.online_lyrics and "已关闭联网歌词"
            or (not lines and can_lookup(s) and "正在匹配歌词…" or "暂无同步歌词")
        page[1] = ui.text(message, { style = "subtitle", color = color.tertiary })
    else
        -- 首尾留空位，当前句始终在同一高度，第一句到第二句也随整页上移。
        local count, height = xl and 5 or 2, xl and 28 or 20
        local first = math.max(1, s.line) - (xl and 2 or 0)
        for i = first, first + count - 1 do
            if not lines[i] then
                page[#page + 1] = ui.spacer(height, { frame = { h = height } })
            else
                local words, distance = lines[i].text, math.abs(i - s.line)
                -- 用行号而非槽位做 Key，宿主让同一句边滚动边缩放。按半角估宽，长句改用较小的标题字号。
                local style = xl and "subtitle" or "label"
                if distance == 0 then
                    local big = xl and #words:gsub("[\194-\244][\128-\191]+", "  ") <= 34
                    style = big and "kpi" or "title"
                end
                page[#page + 1] = ui.text(words, {
                    key = track_id .. ":line:" .. i, frame = { h = height },
                    style = style, color = distance == 0 and lyric_color() or color.secondary,
                    opacity = distance <= 1 and 1 or 0.6,
                })
            end
        end
    end
    return ui.vstack(page)
end

local cover_opts = {
    compact  = { key = "cover", size = p.size.cover, corner = 6 },
    minimal  = { key = "cover", size = p.size.minimal, corner = 11 },
    expanded = { key = "cover", size = 64 },
}

local function decode_cover(bytes)
    local images = {}
    if bytes ~= "" then
        local source = { bytes = bytes }
        for p, opts in pairs(cover_opts) do
            local ok, image = pcall(ui.image, source, opts)
            if not ok then return {} end
            images[p] = image
        end
    end
    return images
end

local function same_track(a, b)
    return a.session_id == b.session_id and a.app_id == b.app_id
        and a.title == b.title and a.artist == b.artist and a.album == b.album
end

local function control(command)
    return function()
        if gap then return end
        local state = act.state
        local ok, err = command(state)
        if err then island.log.warn(err) end
        -- 只反馈命令结果，播放状态等播放器事件确认。
        local failed = not ok
        if state.control_failed ~= failed then act:set { control_failed = failed } end
    end
end
local prev_track, next_track = control(media.previous), control(media.next)
local play, pause, toggle = control(media.play), control(media.pause), control(media.toggle)

local function set_volume(value)
    local output = act.state.output
    if gap or not output then return end
    local updated, err = media.set_volume(output.id, value)
    if err then island.log.warn(err) end
    -- 设备已切换或拒绝写入时回读实际值，取消宿主的拖动预览。
    act:set { output = updated or media.output() or false, control_failed = not updated }
end

local function volume_row(output)
    return ui.hstack { spacing = p.gap.controls,
        ui.symbol(output.volume == 0 and "Mute" or "Volume", { size = 16, color = color.secondary }),
        ui.slider(output.volume, set_volume, {
            key = "volume:" .. output.id, color = color.secondary, frame = { h = 4 },
        }),
        ui.zstack { align = "end", frame = { w = 36 },
            ui.text(math.floor(output.volume * 100 + 0.5) .. "%", {
                key = "volume", style = "caption", color = color.tertiary, transition = "numeric",
            }),
        },
    }
end

local function waveform(s, width, height)
    return ui.waveform(s.levels, {
        key = "spectrum", frame = { w = width, h = height },
        color = s.playing and cfg.accent or color.tertiary,
    })
end

-- 收起时把上次所选页放在首位，键盘和点击空白处展开也能命中。展开后按页根 Key
-- 恢复正常顺序，PageUp 始终回播控；翻页过程中不重排，避免打断宿主动效。
local function prepare_open()
    if act and presentation ~= "expanded" and act.state.lyrics_first ~= prefer_lyrics then
        act:set { lyrics_first = prefer_lyrics }
    end
end

local function page_changed(_, key)
    prefer_lyrics = key == "lyrics"
    prepare_open()
end

local function view(s)
    local title = s.title ~= "" and s.title or "正在播放"
    local artist = s.artist ~= "" and s.artist or (s.album ~= "" and s.album or "未知艺术家")
    local timeline = cfg.show_progress and s.duration > 0
    local expandable = timeline or s.output or can_lookup(s)
    local xl = s.details and expandable
    local trailing = waveform(s, 42, 32)
    if expandable then
        trailing = ui.button(trailing, toggle_details, { key = s.details and "fold" or "expand",
            frame = { w = 54, h = 44 },
            accessible_name = s.details and "收起详情" or "展开详情" })
    end
    -- 优先发明确的播放或暂停命令；有些播放器只提供切换。
    local command = s.can_toggle and toggle or nil
    if s.playing and s.can_pause then command = pause end
    if not s.playing and s.can_play then command = play end
    local actions = p.actions {
        { key = track_id .. ":prev", icon = "Previous", accessible_name = "上一首",
          disabled = not s.can_previous, on_click = s.can_previous and prev_track or nil },
        { key = track_id .. (s.playing and ":pause" or ":play"), icon = s.playing and "Pause" or "Play", size = 20,
          accessible_name = s.playing and "暂停" or "播放", disabled = not command, on_click = command, accent = cfg.accent },
        { key = track_id .. ":next", icon = "Next", accessible_name = "下一首",
          disabled = not s.can_next, on_click = s.can_next and next_track or nil },
    }
    -- 进度条和时标保留上下两行，XL 额外高度留给音量和播控之间的间距。
    local controls = { key = "controls", spacing = xl and 22 or p.gap.controls, align = "start" }
    if xl and timeline then
        controls[1] = p.timeline {
            key = s.can_seek and track_id .. ":seek" or "bar", color = cfg.accent,
            position = s.position, duration = s.duration, on_seek = s.can_seek and seek or nil,
        }
    end
    if xl and s.output then controls[#controls + 1] = volume_row(s.output) end
    controls[#controls + 1] = actions
    local first, second = ui.vstack(controls), lyrics_page(s, xl)
    local cover = s.images.minimal or ui.symbol("Music", { key = "cover_icon", color = s.playing and cfg.accent or color.secondary })
    if s.lyrics_first then first, second = second, first end
    return {
        compact = {
            leading = ui.hstack { spacing = p.gap.inline,
                s.images.compact or ui.symbol("Music", { key = "cover_icon", color = cfg.accent }),
                ui.text(title, { key = "title", color = color.primary }),
            },
            trailing = waveform(s, 26, 22),
            vertical = ui.vstack { spacing = 4, cover, waveform(s, 22, 16) },
        },
        minimal = cover,
        expanded = {
            size = xl and "xl" or "m",
            leading = s.images.expanded or p.badge("Music", cfg.accent, "cover_icon"),
            center = p.titles(title, s.control_failed and "播控失败，请在播放器中重试" or artist),
            trailing = trailing,
            bottom = ui.pager { key = "pages", on_change = page_changed, first, second },
        },
    }
end

local function stop_tick()
    if tick then
        tick:cancel()
        if period == sample_ms then media.output(false) end
        tick, period = nil, nil
    end
end

local function sample()
    local s = act.state
    local output = media.output(s.playing) or false
    local levels = s.playing and wave(s.levels, output) or quiet
    local position, line = s.position, s.line
    if presentation == "expanded" and s.playing and s.duration > 0 then
        -- 以最近一次播放器快照为锚，避免回调延迟积累。歌词按小数秒对齐，时标只按秒更新。
        local seconds = playhead(s)
        if cfg.show_progress and s.details and (seconds == s.duration or math.floor(seconds) ~= math.floor(position)) then
            position = seconds
        end
        line = current_line(s.lyrics, seconds)
    end
    if levels ~= s.levels or position ~= s.position or line ~= s.line
        or (output and output.id) ~= (s.output and s.output.id)
        or (output and output.volume) ~= (s.output and s.output.volume) then
        act:set { levels = levels, output = output, position = position, line = line }
    end
end

local function start_tick(s)
    if gap then return end
    -- 只采样可见的电平和音量，柱间插值由宿主完成。暂停后只需低频同步外部调音。
    local ms
    if s.playing and (presentation == "compact" or presentation == "expanded") then
        ms = sample_ms
    elseif presentation == "expanded" and s.details then
        ms = 500
    end
    -- 有些播放器的时间轴事件比采样还密，反复重置定时器会让波形停住。
    if ms == period then return end
    stop_tick()
    if ms then tick, period = island.every(ms, sample), ms end
end

seek = function(seconds)
    local state = act.state
    if gap or not state.can_seek or not state.details or not cfg.show_progress then return end
    local ok, err = media.seek(state, seconds)
    if err then island.log.warn(err) end
    -- 播放器确认后才从新位置重新计秒；被拒绝时回传原值让滑块复位。
    if ok then
        clock_at, clock_position = now(), seconds
        act:set { position = seconds, line = current_line(state.lyrics, seconds), control_failed = false }
    else
        act:set { control_failed = true }
    end
end

local function refresh(expired)
    local s, err = media.current()
    if err and err ~= last_read_error then island.log.warn(err) end
    last_read_error = err
    local previous = act and act.state
    local missing = not s or s.status == "closed"
    -- 切歌会短暂撤销会话或清空元数据。保持原 Activity 和展开档位，连续空事件不延长宽限期。
    if previous and not expired and (missing or s.status == "changing" or s.status == "opened"
        or (s.title == "" and previous.title ~= "") or (s.duration == 0 and previous.duration > 0)) then
        if not gap then
            stop_tick()
            stop_lookup()
            gap = island.after(1800, function() refresh(true) end)
        end
        return
    end
    local resumed = gap ~= nil
    if gap then gap:cancel(); gap = nil end
    if missing then
        stop_tick()
        stop_lookup()
        if act then
            act:finish()
            act = nil
        end
        return
    end
    -- 即使恢复后曲名相同，也撤销断开前的手势。正常的进度和电平更新保留动作身份。
    local same = previous and same_track(previous, s)
    if not same or resumed then track_id = track_id + 1 end
    -- 时长可能分多次修正，须与实际发出的查询比较，不能逐次放宽容差。
    local keep_lyrics = same and can_lookup(s) and (not lyric_duration or math.abs(lyric_duration - s.duration) <= 4)
    if not keep_lyrics then
        stop_lookup()
        lyric_duration = nil
    end
    clock_position, clock_at = s.position, now()
    s.lyrics = keep_lyrics and previous.lyrics or false
    s.line = current_line(s.lyrics, s.position)
    s.output = media.output() or false
    s.levels = same and s.playing and previous.levels or quiet
    s.control_failed = false
    s.details = details
    s.lyrics_first = presentation ~= "expanded" and prefer_lyrics
    -- act:set 浅合并时缺失的键不会清除旧封面。
    s.cover = s.cover or ""
    s.images = previous and previous.cover == s.cover and previous.images or decode_cover(s.cover)
    if not act or accent ~= cfg.accent then
        accent = cfg.accent
        act = island.activity {
            id = activity_id, channel = "playback", priority = 70, accent = accent,
            state = s, view = view,
        }
    else
        act:set(s)
    end
    start_tick(s)
    request_lyrics(s)
end

toggle_details = function()
    if gap then return end
    details = not details
    refresh()
end

island.preview(function(request)
    if request.kind == "activity" and request.channel == "playback" then
        local track = {
            title = "海岸线", artist = "岛屿乐队", album = "沿途",
            position = 96, duration = 243, images = {}, playing = true, details = true,
            can_previous = true, can_toggle = true, can_next = true, can_seek = true,
            output = { id = "preview", volume = 0.65 }, levels = { 0.55, 1, 0.32, 0.78, 0.46, 0.88, 0.23 },
            line = 3, lyrics = cfg.online_lyrics and {
                { text = "风从远处来" }, { text = "掠过安静的站台" }, { text = "沿着海岸线" },
                { text = "灯塔在雾里亮起来" }, { text = "等一艘船靠岸" },
            },
        }
        return { view = view(track), accent = cfg.accent }
    end
end)

island.on("presentation", function(id, p)
    if id ~= activity_id or p == presentation then return end
    -- 热重载时宿主可能在媒体就绪前重放当前呈现。
    presentation = p
    if not act then return end
    if p == "expanded" then
        refresh()
    else
        stop_lookup()
        prepare_open()
        start_tick(act.state)
    end
end)
island.on("settings", function(new_cfg)
    cfg = new_cfg
    if act then refresh() end
end)
island.on("island.media", function() refresh() end)
local watch, err = media.watch()
-- 订阅成功会投递首份快照，失败时才单独读取。
if not watch then
    island.log.warn(err)
    refresh()
end
island.on("unload", function()
    stop_tick()
    stop_lookup()
    if gap then gap:cancel() end
    if watch then watch:cancel() end
end)
