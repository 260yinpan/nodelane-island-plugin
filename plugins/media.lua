--[[
==IslandPlugin==
@id          media
@name        正在播放
@description 系统媒体会话曲目状态与播控
@version     0.1.2
@author      Island
@api         1
@icon        Music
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
local utf8 = require "island.utf8"
local p = require "island.presentation"
local ui, cfg = island.ui, island.settings
local activity_id = "playback"
local color = p.color
local act, presentation, tick, last_read_error
local track_id = 0
local toggle_details, seek

local function fmt_time(seconds)
    return string.format("%d:%02d", math.floor(seconds / 60), math.floor(seconds % 60))
end

local heights = { 6, 14, 10, 20, 12, 16, 8 }
local function track_seed(s)
    local seed = 0
    for _, code in utf8.codes(s.title .. "\0" .. s.artist .. "\0" .. s.album) do
        seed = (31 * seed + code) % #heights
    end
    return seed
end

local function spectrum(s)
    local tint = s.playing and cfg.accent or color.tertiary
    return ui.canvas(26, 22, function(g)
        for i = 0, 6 do
            local h = s.playing and heights[(i + s.seed) % 7 + 1] or 4
            g:rect(i * 4, (22 - h) * 0.5, 2, h, { corner = 1, color = tint })
        end
    end, { key = "spectrum" })
end

local cover_opts = {
    compact  = { key = "cover", size = p.size.cover, corner = 6 },
    minimal  = { key = "cover", size = p.size.minimal, corner = 11 },
    expanded = { key = "cover", size = 56, corner = 16 },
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

local function show_timeline(s)
    return cfg.show_progress and s.details and s.duration > 0
end

local function same_track(a, b)
    return a.session_id == b.session_id and a.app_id == b.app_id
        and a.title == b.title and a.artist == b.artist and a.album == b.album
end

local function control(command)
    return function()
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

local function view(s)
    local title = s.title ~= "" and s.title or "正在播放"
    local artist = s.artist ~= "" and s.artist or (s.album ~= "" and s.album or "未知艺术家")
    local bars = spectrum(s)
    local trailing = bars
    if cfg.show_progress and s.duration > 0 then
        trailing = ui.button(bars, toggle_details, { key = s.details and "fold" or "expand" })
    end
    -- 优先发明确的播放或暂停命令；有些播放器只提供切换。
    local command = s.can_toggle and toggle or nil
    if s.playing and s.can_pause then command = pause end
    if not s.playing and s.can_play then command = play end
    local bottom = p.actions {
        { key = track_id .. ":prev", icon = "Previous", disabled = not s.can_previous, on_click = s.can_previous and prev_track or nil },
        { key = track_id .. (s.playing and ":pause" or ":play"), icon = s.playing and "Pause" or "Play", size = 20,
          disabled = not command, on_click = command, accent = cfg.accent },
        { key = track_id .. ":next", icon = "Next", disabled = not s.can_next, on_click = s.can_next and next_track or nil },
    }
    local timeline = show_timeline(s)
    if timeline then
        -- 换曲撤销旧滑块的手势；直播、只读会话和旧宿主保留原有行为。
        local value = s.position / s.duration
        local bar = s.can_seek and ui.slider
            and ui.slider(value, seek, { key = track_id .. ":seek", color = cfg.accent })
            or ui.progress(value, { key = "bar", color = cfg.accent })
        bottom = ui.vstack { spacing = p.gap.controls, align = "start",
            bar,
            ui.hstack { spacing = p.gap.controls,
                ui.text(fmt_time(s.position), { key = "pos", style = "caption", color = color.tertiary, transition = "numeric" }),
                ui.spacer(0),
                ui.text(fmt_time(s.duration), { key = "dur", style = "caption", color = color.tertiary, transition = "blur" }),
            },
            ui.spacer(0),
            bottom,
        }
    end
    return {
        compact = {
            leading = ui.hstack { spacing = p.gap.inline,
                s.images.compact or ui.symbol("Music", { key = "cover_icon", color = cfg.accent }),
                ui.text(title, { key = "title", color = color.primary, transition = "blur" }),
            },
            trailing = bars,
        },
        minimal = s.images.minimal or ui.symbol("Music", { key = "cover_icon", color = s.playing and cfg.accent or color.secondary }),
        expanded = {
            size = timeline and "l" or "m",
            leading = s.images.expanded or p.badge("Music", cfg.accent, "cover_icon"),
            center = p.titles(title, s.control_failed and "播控失败，请在播放器中重试" or artist),
            trailing = trailing,
            bottom = bottom,
        },
    }
end

local function stop_tick()
    if tick then
        tick:cancel()
        tick = nil
    end
end

local function needs_tick(s)
    return presentation == "expanded" and s.playing and show_timeline(s) and s.position < s.duration
end

local function publish(s, accent_changed)
    if not act or accent_changed then
        act = island.activity {
            id = activity_id, channel = "playback", priority = 70, accent = cfg.accent,
            state = s, view = view,
        }
    else
        act:set(s)
    end
    if not needs_tick(s) then
        stop_tick()
    elseif not tick then
        tick = island.every(1000, function()
            local state = act.state
            local position = math.min(state.duration, state.position + 1)
            act:set { position = position }
            if position == state.duration then stop_tick() end
        end)
    end
end

seek = function(value)
    local state = act.state
    if not state.can_seek or not show_timeline(state) then return end
    local seconds = value * state.duration
    local ok, err = media.seek(state, seconds)
    if err then island.log.warn(err) end
    -- 播放器确认后才从新位置重新计秒；被拒绝时回传原值让滑块复位。
    if ok then
        stop_tick()
        state.position = seconds
    end
    state.control_failed = not ok
    publish(state)
end

local function refresh(details, accent_changed)
    local s, err = media.current()
    if not s or s.status == "closed" then
        stop_tick()
        if act then
            act:finish()
            act = nil
        end
        if err and err ~= last_read_error then island.log.warn(err) end
        last_read_error = err
        return
    end
    last_read_error = nil
    local previous = act and act.state
    -- 曲目或播放器切换后，拒绝上一首的迟到点击；同曲进度更新保留动作身份。
    if not previous or not same_track(previous, s) then track_id = track_id + 1 end
    s.control_failed = false
    if details == nil then details = not previous or previous.details end
    s.details = details
    s.seed = track_seed(s)
    -- An absent key cannot clear a previous cover in an Activity's shallow state merge.
    s.cover = s.cover or ""
    s.images = previous and previous.cover == s.cover and previous.images or decode_cover(s.cover)
    stop_tick()
    publish(s, accent_changed)
end

toggle_details = function()
    if act.state.details then
        stop_tick()
        act:set { details = false }
    else
        -- The playhead can advance while the timeline is folded.
        refresh(true)
    end
end

island.preview(function(request)
    if request.kind == "activity" and request.channel == "playback" then
        local track = {
            title = "海岸线", artist = "岛屿乐队", album = "沿途",
            position = 96, duration = 243, images = {}, playing = true, details = true,
            can_previous = true, can_toggle = true, can_next = true, can_seek = true,
        }
        track.seed = track_seed(track)
        return { view = view(track), accent = cfg.accent }
    end
end)

island.on("presentation", function(id, p)
    if id ~= activity_id or p == presentation then return end
    -- The host can retain this Presentation across a reload or a coalesced End/Upsert.
    presentation = p
    if not act then return end
    local s = act.state
    if p == "expanded" and s.playing and show_timeline(s) then
        refresh()
    else
        stop_tick()
    end
end)
island.on("settings", function(new_cfg)
    local accent_changed = cfg.accent ~= new_cfg.accent
    cfg = new_cfg
    if not act then return end
    local s = act.state
    if needs_tick(s) and not tick then
        refresh(nil, accent_changed)
    else
        publish(s, accent_changed)
    end
end)
island.on("island.media", function() refresh() end)
local watch, err = media.watch()
if err then island.log.warn(err) end
island.on("unload", function()
    stop_tick()
    if watch then watch:cancel() end
end)
refresh()
