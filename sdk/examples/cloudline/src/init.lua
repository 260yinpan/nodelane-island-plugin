--[[
==IslandPlugin==
@id          cloudline
@name        云音乐横向歌词
@description 网易云音乐同步滚动歌词、随封面配色和展开壁纸，支持便携版网易云播控。
@version     0.4.3
@author      本地改版（基于 NodeLane media）
@api         1
@min_host    0.4.4
@icon        media.store/icon.png
==/IslandPlugin==

==Settings==
[accent]
type = "color"
label = "媒体强调色"
default = "#FFAD89"

[show_progress]
type = "toggle"
label = "显示播放进度"
default = true

[online_lyrics]
type = "toggle"
label = "联网匹配歌词（含网易云收起时）"
default = false

[compact_lyrics]
type = "toggle"
label = "收起时横向显示网易云歌词"
default = true
[cover_theme]
type = "toggle"
label = "随网易云封面配色和显示壁纸"
default = true
==/Settings==

==Channels==
[playback]
label = "正在播放"
description = "显示当前曲目、播放进度和播控。"
kind     = "activity"
resident = "always"
==/Channels==
]]
local media = require "island.media"
local http = require "island.http"
local ffi = require "ffi"
ffi.cdef [[ uint64_t __stdcall GetTickCount64(void); ]]
local p = require "island.presentation"
local art = require "art"
local controls = require "controls"
local ui, cfg = island.ui, island.settings
local activity_id = "playback"
local color = p.color
local act, presentation, accent, tick, period, gap, last_read_error
local lookup, lyric_timer, lyric_duration
local cover_cancel, cover_retry
local clock_at, clock_position, seek_timer
local track_id, request_id = 0, 0
local toggle_details, seek
local details, prefer_lyrics = true, false

local function now()
    return tonumber(ffi.C.GetTickCount64())
end

local sample_ms = 40
local scroll = require "scroll"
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

-- Accept only a unique, exact lyric match near its LRC time. Never join by line number.
local timing = require 'timing'
local parse_lrc, current_line = timing.parse, timing.current

local function can_lookup(s)
    return cfg.online_lyrics and not s.is_video and s.title ~= "" and (s.portable_id or s.artist ~= "") and s.duration > 0
end

local direct_cancel
local function stop_lookup()
    if direct_cancel then direct_cancel();direct_cancel=nil end
    if lyric_timer then lyric_timer:cancel(); lyric_timer = nil end
    if lookup then
        lookup:cancel()
        lookup = nil
        media.lyrics(nil)
    end
end

local function playhead(s)
    if not s.playing then return s.position end
    return math.min(s.duration, clock_position + (now() - clock_at) * s.playback_rate / 1000)
end

-- 仅对网易云启用收起时的联网查询。其他播放器保留原版行为。
local function compact_enabled(s)
    if not (cfg.online_lyrics and cfg.compact_lyrics) or s.is_video then return false end
    if s.demo then return true end
    local id = (s.app_id or ""):lower():gsub("^.*[/\\]", ""):gsub("%.exe$", "")
    return id == "cloudmusic" or id == "netease.cloudmusic" or id == "neteasecloudmusic" or id == "网易云音乐"
end

local function wants_lyrics(s)
    return presentation == "expanded" or (presentation == "compact" and compact_enabled(s))
end

-- 无法生成位图时的 UTF-8 文本后备。
local cached, chars, widths, total
local function ribbon(s, line, seconds)
    local row = s.lyrics and s.lyrics[line]
    if not row or not compact_enabled(s) then return false end
    if cached ~= row.text then
        cached, chars, widths, total = row.text, {}, {}, 0
        for c in cached:gmatch("[%z\1-\127\194-\244][\128-\191]*") do
            local w = #c == 1 and 1 or 2
            total = total + w
            chars[#chars + 1], widths[#widths + 1] = c, w
        end
    end
    local limit = 12
    if total <= limit or not row.time then return row.text end
    local next_row = s.lyrics[line + 1]
    local duration = math.max(0.1, math.min(12, (next_row and next_row.time or s.duration) - row.time))
    local progress = math.min(1, math.max(0, ((seconds - row.time) / duration - 0.08) / 0.82))
    local start, skip = 1, (total - limit) * progress
    while start < #chars and skip >= widths[start] do
        skip, start = skip - widths[start], start + 1
    end
    if progress == 1 and skip > 0 then start = start + 1 end
    local stop, used = start - 1, 0
    while widths[stop+1] and used + widths[stop+1] <= limit do
        stop, used = stop + 1, used + widths[stop+1]
    end
    return table.concat(chars, "", start, stop)
end

local function request_lyrics(s)
    if not wants_lyrics(s) or not can_lookup(s) or s.lyrics or lyric_timer then return end
    -- 连续切歌只查停稳的曲目。每次请求独占事件名，取消后在途的回执也不会串歌。
    lyric_timer = island.after(300, function()
        request_id = request_id + 1
        local event = "island.media.lyrics." .. request_id
        local function finish(text,yrc)
            stop_lookup()
            local lines,adjusted = parse_lrc(text,yrc)
            if adjusted>0 then island.log.info("Cloudline word timing: "..adjusted) end
            local seconds = playhead(act.state)
            local line = current_line(lines, seconds)
            act:set { lyrics = lines, line = line, lyric_time = seconds, ribbon = ribbon({ lyrics = lines,
                app_id = act.state.app_id, duration = act.state.duration }, line, seconds) }
        end
        local id = act.state.portable_id
        if id then
            local cancel
            cancel = http.request_async({
                url='https://music.163.com/api/song/lyric?id='..id..'&lv=-1&kv=-1&tv=-1&yv=-1&ytv=-1&yrv=-1',
                headers={Referer='https://music.163.com/'},timeout_ms=5500,accept_encoding=''
            }, function(reply)
                if not cancel or cancel~=direct_cancel or not act or act.state.portable_id~=id then return end
                direct_cancel=nil
                local data=reply and reply.status==200 and require('island.json').decode(reply.body)
                local lrc=type(data)=='table' and type(data.lrc)=='table' and data.lrc.lyric
                local yrc=type(data)=='table' and type(data.yrc)=='table' and data.yrc.lyric
                finish(type(lrc)=='string' and lrc or '',yrc)
                island.log.info('Cloudline synced rows: '..#act.state.lyrics)
            end)
            direct_cancel=cancel
            if not cancel then finish('') else lyric_timer=island.after(7500,function() finish('') end) end
            return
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

local function accent_colors()
    -- 按 sRGB 相对亮度检查与 #141416 底色的对比度，低于 4.5:1 改用白字。
    local function linear(at)
        local v = tonumber(cfg.accent:sub(at, at + 1), 16) / 255
        return v <= 0.04045 and v / 12.92 or ((v + 0.055) / 1.055) ^ 2.4
    end
    local luminance = 0.2126 * linear(2) + 0.7152 * linear(4) + 0.0722 * linear(6)
    if luminance >= 0.207 then return cfg.accent, cfg.accent .. "BF" end
    -- 深色主题在黑底上混入白色保留色相，避免可拖动的条也变成只读灰。
    local tint = cfg.accent:gsub("%x%x", function(channel)
        return string.format("%02X", (tonumber(channel, 16) + 255) / 2)
    end)
    return color.primary, tint .. "BF"
end
local readable_accent, seek_tint = accent_colors()

local function theme(s)
    local the_art = s.images and s.images.art
    return cfg.cover_theme ~= false and the_art or nil
end

local function halfwidth(text)
    -- 按半角估宽，长歌名和长句提前降一档字号。
    return #text:gsub("[\194-\244][\128-\191]+", "  ")
end

-- Compact 单侧仅有 132 DIP，扣除封面、间距和光学余量。
local compact_width = 102 -- leave 24 DIP for art and 6 DIP for spacing
local function lyric_strip(s, i, width, slot, tint, opacity, align)
    local rows = s.lyrics
    local row = rows and rows[i]
    if not row or not row.time or not scroll.draw then return end
    local following = rows[i + 1]
    local span = (following and following.time or s.duration) - row.time
    local elapsed = i == s.line and ((s.lyric_time or s.position) - row.time) or 0
    return scroll.draw(ui, row.text, elapsed, span, tint, width, slot, true, opacity, align)
end

local function compact_label(s, title)
    if not compact_enabled(s) then return ui.text(title, {key='title',color=color.primary,transition='fade'}) end
    local t = theme(s)
    local tint = t and t.accent or '#FFFFFF'
    local label = lyric_strip(s, s.line, compact_width, 'rolling', tint)
    if not label and not s.ribbon and scroll.draw then
        label = scroll.draw(ui, title, 0, 1, tint, compact_width, 'rolling', true)
    end
    return label or ui.text(s.ribbon or title, {key='title', style='title', color=tint,
        transition='none', frame={w=compact_width,h=20}})
end

local function lyrics_page(s, xl)
    local page = { key = "lyrics", frame = { w = "fill" }, align = "center" }
    local lines = s.lyrics
    local t = theme(s)
    if not lines or #lines == 0 then
        local message = not cfg.online_lyrics and "已关闭联网歌词"
            or (not lines and can_lookup(s) and "正在匹配歌词…" or "暂无同步歌词")
        page[1] = ui.text(message, { style = "subtitle", color = color.secondary,
            padding = { bottom = xl and 80 or 20 } })
        return ui.vstack(page)
    end
    -- 分页器只占 bottom，前两行借用顶栏。压低顶栏行心，抵消两个 Slot 之间的固定间隙。
    local top = { frame = { w = "fill" }, padding = { top = xl and 10 or 12 },
        align = "center", spacing = xl and 14 or 12 }
    local count, height = xl and 7 or 4, 20
    page.spacing = xl and 10 or 8
    -- 首尾尽量铺满；整首不足一页时居中。行高固定，当前行只改变颜色。
    local first = math.max(1, math.min(s.line - (xl and 3 or 1), #lines - count + 1))
    if #lines < count then
        -- M 仅有一句时也要落在 bottom，避免分页器失去第二页。
        local blanks = (count - #lines) / 2
        first = 1 - (xl and math.floor(blanks) or math.ceil(blanks))
    end
    for slot = s.show_lyrics and 1 or 3, count do
        local row = slot <= 2 and top or page
        local i = first + slot - 1
        if not lines[i] then
            row[#row + 1] = ui.spacer(height, { frame = { h = height } })
        else
            local words, distance = lines[i].text, math.abs(i - s.line)
            local tint = distance == 0 and ((t and t.accent) or readable_accent or '#FFFFFF') or '#C4C4CB'
            local opacity = distance <= 1 and 1 or (distance == 2 and 0.82 or 0.65)
            local strip
            if s.show_lyrics and presentation == 'expanded' then
                local width = slot <= 2 and (xl and 256 or 182) or (xl and 404 or 310)
                strip = lyric_strip(s, i, width, 'lyric-row:'..slot, tint, opacity, 'center')
            end
            row[#row + 1] = strip or ui.text(words, {
                key = track_id .. ":line:" .. i, frame = { h = height },
                style = 'title', transition = 'none', color = tint, opacity = opacity,
            })
        end
    end
    return ui.vstack(page), s.show_lyrics and ui.vstack(top) or nil
end

local cover_opts = {
    compact  = { key = "cover", size = p.size.cover, corner = 6, fit = "cover", shrink = false },
    minimal  = { key = "cover", size = p.size.minimal, corner = 11, fit = "cover" },
    expanded = { key = "cover", size = 64, corner = 13, fit = "cover" },
}

local function decode_cover(source, colorize)
    local images = {}
    for p, opts in pairs(cover_opts) do
        local ok, image = pcall(ui.image, source, opts)
        if not ok then return {} end
        images[p] = image
    end
    if colorize and source.bytes then images.art = art.build(ui, source.bytes) end
    return images
end

local function stop_cover()
    if cover_cancel then cover_cancel(); cover_cancel = nil end
    cover_retry = nil
end

local function cover_images(s, previous)
    -- act:set 浅合并，显式清掉上一首的来源。同一张图只请求、解码一次。
    local id = (s.app_id or ""):lower():gsub("^.*[/\\]", ""):gsub("%.exe$", "")
    local themed = s.portable_id or id == "cloudmusic" or id == "netease.cloudmusic" or id == "neteasecloudmusic" or id == "网易云音乐"
    local colorize = not not (themed and cfg.cover_theme ~= false)
    s.cover, s.cover_url = s.cover or false, s.cover_url or false
    if s.portable_id and (not colorize or not cfg.online_lyrics) then s.cover_url = false end
    s.cover_colorize = colorize
    if previous and previous.cover == s.cover and previous.cover_url == s.cover_url
        and previous.cover_colorize == colorize and (not cover_retry or now() < cover_retry) then return previous.images end
    stop_cover()
    if s.cover then return decode_cover({ bytes = s.cover }, colorize) end
    if s.cover_url then
        local cancel
        cancel = http.request_async({ url = s.cover_url, timeout_ms = 5000, follow_redirects = false }, function(reply)
            -- 切歌或系统封面迟到时，已取消的请求不能覆盖新图。
            if cover_cancel ~= cancel then return end
            cover_cancel = nil
            if reply and reply.status == 200 and #reply.body <= 512 * 1024 then
                local images = decode_cover({ bytes = reply.body }, colorize)
                if images.art then island.log.info("Cloudline cover theme ready") end
                if images.compact then return act:set { images = images } end
            end
            -- 失败后等下一次媒体事件再试，不随高频时间轴刷新重复下载。
            cover_retry = now() + 5000
        end)
        cover_cancel = cancel
        if not cancel then cover_retry = now() + 5000 end
    end
    return {}
end

local function same_track(a, b)
    return a.session_id == b.session_id and a.app_id == b.app_id
        and a.title == b.title and a.artist == b.artist and a.album == b.album
end

local function control(name)
    local command = media[name]
    return function()
        if gap then return end
        local state = act.state
        local ok, err = command(state)
        if err then island.log.warn("media." .. name .. ": " .. err) end
        -- 只反馈命令结果，播放状态等播放器事件确认。
        local failed = not ok
        if state.control_failed ~= failed then act:set { control_failed = failed } end
    end
end
local prev_track, next_track = control("previous"), control("next")
local play, pause, toggle = control("play"), control("pause"), control("toggle")

local control_pid, availability, checking, sending, check_at, logged_mask
local function bridge_poll()
    local s = act and act.state
    local pid = s and s.portable_id and s.pid or false
    if control_pid ~= pid then
        control_pid, availability, check_at, logged_mask = pid, false, nil, nil
        if s then act:set { bridge = false } end
    end
    if checking then
        local done, result = checking.poll()
        if done then
            if checking.pid == pid then
                availability = result or false
                if result and result.mask ~= logged_mask then
                    logged_mask = result.mask
                    island.log.info('Cloudline controls ready: '..result.mask)
                end
                act:set { bridge = availability }
            end
            checking = nil
        end
    end
    if sending then
        local done, result = sending.poll()
        if done then
            local current = sending.track == track_id and sending.pid == pid
            sending = nil
            if s then
                if current then act:set { bridge_busy = false, control_failed = not result }
                else act:set { bridge_busy = false } end
            end
        end
    end
    if not pid or gap or checking or presentation ~= 'expanded' or (check_at and now() < check_at) then return end
    check_at = now() + 7000
    local poll, err = controls.start(pid, 'status')
    if poll then checking = {pid=pid,poll=poll}
    elseif not logged_mask then
        logged_mask = -1
        island.log.warn('Cloudline controls unavailable: '..tostring(err))
    end
end

local function bridge_action(s, action)
    if not s.bridge or not s.bridge[action] or s.bridge_busy then return end
    local expected_track, pid = track_id, s.pid
    return function()
        local state = act and act.state
        if not state or gap or sending or expected_track ~= track_id or state.pid ~= pid
            or not state.portable_id or not state.bridge or not state.bridge[action] then return end
        local poll = controls.start(pid, action)
        if not poll then return act:set { control_failed = true } end
        sending = {poll=poll, pid=pid, track=expected_track}
        act:set { bridge_busy = true, control_failed = false }
    end
end

local function set_volume(value)
    local output = act.state.output
    if gap or not output then return end
    local updated, err = media.set_volume(output.id, value)
    if err then island.log.warn(err) end
    -- 设备已切换或拒绝写入时回读实际值，取消宿主的拖动预览。
    local current = updated or media.output() or false
    act:set { output = current, volume_open = current and act.state.volume_open, control_failed = not updated }
end

local function waveform(s, width, height)
    return ui.waveform(s.levels, {
        key = "spectrum", frame = { w = width, h = height },
        color = s.playing and ((theme(s) and theme(s).accent) or cfg.accent) or color.tertiary,
    })
end

local background = ui.canvas(1, 1, function(g)
    g:rect(0, 0, 1, 1, { color = "#141416" })
end)
local clear = "#FFFFFF00"
local play_icon = ui.canvas(30, 34, function(g)
    g:fill { {3, 3}, {4, 1}, {6, 1}, {29, 15}, {30, 17}, {29, 19}, {6, 33}, {4, 33}, {3, 31} }
end)
local pause_icon = ui.canvas(26, 34, function(g)
    g:rect(0, 0, 10.5, 34, { corner = 2.5 })
    g:rect(15.5, 0, 10.5, 34, { corner = 2.5 })
end)
local function skip_icon(direction)
    return ui.canvas(34, 20, function(g)
        for x = 0, 17, 17 do
            local a = direction == 1 and x or x + 17
            g:fill { {a, 2}, {a + direction, 0.5}, {a + 3 * direction, 0.5},
                {a + 16 * direction, 8}, {a + 17 * direction, 10}, {a + 16 * direction, 12},
                {a + 3 * direction, 19.5}, {a + direction, 19.5}, {a, 18} }
        end
    end)
end
local prev_icon, next_icon = skip_icon(-1), skip_icon(1)

-- 波形每 60 毫秒可能更新一次，复用普通、静音及其选中态的画布。
local speakers = {}
local function speaker_icon(muted, tint)
    local key = muted and "mute:" .. tint or "sound:" .. tint
    if speakers[key] then return speakers[key] end
    speakers[key] = ui.canvas(27, 22, function(g)
        local ink = { color = tint, width = 2.8, corner = 1.4 }
        g:fill({ {0.5, 7.5}, {1, 6}, {2.5, 5.5}, {5.5, 5.5}, {11.5, 0.8}, {12.5, 0.5},
            {13.5, 1}, {14, 2}, {14, 20}, {13.5, 21}, {12.5, 21.5}, {11.5, 21.2},
            {5.5, 16.5}, {2.5, 16.5}, {1, 16}, {0.5, 14.5} }, ink)
        -- 画布描边是平头，补圆端让声波和静音叉沿用播控的圆角。
        local function stroke(x1, y1, x2, y2, bend)
            if bend then g:bezier({ {x1, y1}, {bend, 11}, {x2, y2} }, ink)
            else g:line(x1, y1, x2, y2, ink) end
            g:rect(x1 - 1.4, y1 - 1.4, 2.8, 2.8, ink)
            g:rect(x2 - 1.4, y2 - 1.4, 2.8, 2.8, ink)
        end
        if muted then
            stroke(18.5, 7.5, 25.5, 14.5)
            stroke(18.5, 14.5, 25.5, 7.5)
        else
            stroke(18, 7, 18, 15, 21)
            stroke(22, 3.5, 22, 18.5, 28)
        end
    end)
    return speakers[key]
end

local function timestamp(seconds)
    if seconds >= 3600 then
        return string.format("%d:%02d:%02d", seconds / 3600, seconds / 60 % 60, seconds % 60)
    end
    return string.format("%d:%02d", seconds / 60, seconds % 60)
end

local function meter(s, volume)
    -- 按总时长预留等宽，跨分钟或切换音量时拖动目标不跳。
    local duration = s.duration
    local width = 8 * (#timestamp(math.ceil(duration)) + 1)
    local left, bar, right, key
    if volume then
        local output = s.output
        key = "volume:" .. output.id
        left = output.volume == 0 and "静音" or "音量"
        bar = ui.slider(output.volume, set_volume, { key = key, color = color.secondary })
        right = math.floor(output.volume * 100 + 0.5) .. "%"
    else
        local position = math.max(0, math.min(s.position, duration))
        key = s.can_seek and track_id .. ":seek" or "bar"
        -- 半透明强调色让宿主的拖动高亮透过已播段，定位点和增厚动效也由宿主驱动。
        local t = theme(s)
        local opts = { key = key, color = t and (t.accent .. "BF") or (s.can_seek and seek_tint or color.tertiary) }
        bar = s.can_seek and ui.slider(position / duration, function(v) seek(v * duration) end, opts)
            or ui.progress(position / duration, opts)
        -- 剩余不足一秒仍显示 -0:01。
        left = timestamp(math.floor(position))
        right = "-" .. timestamp(math.ceil(duration - position))
    end
    local function label(text, suffix)
        return ui.zstack { frame = { w = width },
            ui.text(text, { key = key .. suffix, style = "metric", color = color.secondary, transition = "numeric" }),
        }
    end
    return ui.hstack { spacing = 10, label(left, ":pos"), bar, label(right, ":left") }
end

local function toggle_volume()
    act:set { volume_open = not act.state.volume_open }
end

local function controls_page(s, xl, timeline)
    -- 优先发明确的播放或暂停命令；有些播放器只提供切换。
    local command = s.can_toggle and toggle or nil
    if s.playing and s.can_pause then command = pause end
    if not s.playing and s.can_play then command = play end
    local function action(key, name, icon, run)
        return ui.button(icon, run, { key = track_id .. key, accessible_name = name, disabled = not run,
            accent = clear, frame = { w = "fill", h = xl and 56 or 40 } })
    end
    -- 音量和进度共用一行；两端等宽，输出设备消失时三个播控也不移位。
    local speaker
    if xl and s.output and timeline then
        local icon = speaker_icon(s.output.volume == 0, s.volume_open and readable_accent or color.primary)
        speaker = ui.button(icon, toggle_volume, { key = s.volume_open and "show_progress" or "show_volume",
            frame = { w = 54, h = 44 }, accent = clear,
            accessible_name = s.volume_open and "返回播放进度" or "调节系统音量" })
    end
    local previous = s.can_previous and prev_track or nil
    local following = s.can_next and next_track or nil
    local heart = ui.spacer(0)
    if s.portable_id then
        previous, following = bridge_action(s, 'previous'), bridge_action(s, 'next')
        command = bridge_action(s, 'toggle')
        local t = theme(s)
        heart = action(':like', '在网易云切换喜欢', ui.symbol('Heart', {size=22, color=t and t.accent or color.primary}), bridge_action(s, 'like'))
    end
    local actions = ui.hstack { spacing = 0,
        heart,
        action(":prev", "上一首", prev_icon, previous),
        s.playing and action(":pause", "暂停", pause_icon, command) or action(":play", "播放", play_icon, command),
        action(":next", "下一首", next_icon, following),
        speaker and ui.hstack { frame = { w = "fill" }, ui.spacer(0), speaker } or ui.spacer(0),
    }
    if xl and (timeline or s.output) then
        return ui.vstack { key = "controls", spacing = 28,
            meter(s, s.output and (s.volume_open or not timeline)), actions }
    end
    return ui.vstack { key = "controls", actions }
end

-- 翻页只替换顶栏；收起后才把上次所选页放在首位，键盘展开也能命中。
local function sync_page()
    local first = presentation ~= "expanded" and prefer_lyrics
    if act and (act.state.show_lyrics ~= prefer_lyrics or act.state.lyrics_first ~= first or act.state.volume_open) then
        act:set { show_lyrics = prefer_lyrics, lyrics_first = first, volume_open = false }
    end
end

local function page_changed(_, key)
    prefer_lyrics = key == "lyrics"
    sync_page()
end

local function view(s)
    local title = s.title ~= "" and s.title or "正在播放"
    local artist = s.artist ~= "" and s.artist or (s.album ~= "" and s.album or "未知艺术家")
    local timeline = cfg.show_progress and s.duration > 0
    local expandable = timeline or s.output or can_lookup(s)
    local xl = s.details and expandable
    local first = controls_page(s, xl, timeline)
    local second, center = lyrics_page(s, xl)
    local leading = s.images.expanded or p.badge("Music", cfg.accent, "cover_icon")
    local trailing = waveform(s, 34, 16)
    if s.show_lyrics then
        -- 仍接收 Compact 的同 Key 元素，避免翻页后上方再冒出一条胶囊。两侧等宽让歌词居中。
        leading = ui.zstack { opacity = 0, leading, ui.text(title, { key = "title" }) }
        trailing = ui.zstack { opacity = 0, frame = { w = xl and 64 or 56 }, trailing }
    else
        local big = xl and halfwidth(title) <= 22
        center = ui.vstack { spacing = p.gap.title, align = "start",
            ui.text(title, { key = "title", style = big and "kpi" or "title" }),
            ui.text(s.control_failed and "播控失败，请在播放器中重试" or artist,
                { key = "sub", style = big and "title" or "subtitle", color = color.tertiary }),
        }
        if expandable then
            trailing = ui.button(trailing, toggle_details, { key = s.details and "fold" or "expand",
                frame = { w = 54, h = 44 }, accent = clear,
                accessible_name = s.details and "收起详情" or "展开详情" })
        end
    end
    local cover = s.images.minimal or ui.symbol("Music", { key = "cover_icon", color = s.playing and cfg.accent or color.secondary })
    if s.lyrics_first then first, second = second, first end
    local icon = s.images.compact or ui.symbol("Music", { key = "cover_icon", color = cfg.accent })
    local label = compact_label(s, title)
    local sx = waveform(s, 26, 22)
    local compact_left = ui.hstack {spacing=6, icon, label}
    local compact_right = sx
    return {
        compact = {
            leading = compact_left,
            trailing = compact_right,
            vertical = ui.vstack { spacing = 4, cover, waveform(s, 22, 16) },
        },
        minimal = cover,
        expanded = {
            size = xl and "xl" or "m", background = (theme(s) and theme(s).background) or background,
            leading = leading, center = center, trailing = trailing,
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
    -- 歌词页保留逐句计时，隐藏波形时停止回环采集。
    local analyze = s.playing and not (presentation == "expanded" and s.show_lyrics)
    local output = media.output(analyze) or false
    local levels = analyze and wave(s.levels, output) or quiet
    local position, line = s.position, s.line
    local text, lyric_time = s.ribbon, s.lyric_time
    if wants_lyrics(s) and s.playing and s.duration > 0 then
        -- 以最近一次播放器快照为锚，避免回调延迟积累。歌词按小数秒对齐，时标只按秒更新。
        local seconds = playhead(s)
        if presentation == "expanded" and cfg.show_progress and s.details and (seconds == s.duration or math.floor(seconds) ~= math.floor(position)) then
            position = seconds
        end
        line = current_line(s.lyrics, seconds)
        text = ribbon(s, line, seconds)
        if line > 0 and (presentation == 'compact' or s.show_lyrics) then lyric_time = seconds end
    end
    if lyric_time ~= s.lyric_time or text ~= s.ribbon or levels ~= s.levels or position ~= s.position or line ~= s.line
        or (output and output.id) ~= (s.output and s.output.id)
        or (output and output.volume) ~= (s.output and s.output.volume) then
        act:set { levels = levels, output = output, volume_open = output and s.volume_open,
            position = position, line = line, lyric_time = lyric_time, ribbon = text }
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

local function stop_seek()
    if seek_timer then seek_timer:cancel(); seek_timer = nil end
end

local parse_portable = require 'portable'
-- Portable log access is opt-in. Only read the selected local installation.
local root = require 'cloudline_path'
local log_read = root and require 'reader'(root .. [[\NetEase\CloudMusic\cloudmusic.elog]], parse_portable)
    or function() return false, false end
local function refresh(reason)
    local s, err = media.current()
    local portable = parse_portable(nil,now())
    if portable and (not s or not s.playing or s.status=='closed' or (s.duration==0 and compact_enabled(s))) then
        s=portable
    elseif s then
        s.portable_id=false
    end
    if err and err ~= last_read_error then island.log.warn(err) end
    last_read_error = err
    local previous = act and act.state
    local missing = not s or s.status == "closed"
    local same = previous and not missing and same_track(previous, s)
    if seek_timer then
        -- 跳转后仍可能回送旧位置。仅保护同一曲目，回读接近目标后立即交还播放器。
        local expected = same and s.can_seek and s.duration == previous.duration
            and s.status == previous.status and playhead(previous)
        if reason == "seek" then
            seek_timer = nil
            if expected and expected == s.position then return end
        elseif expected and math.abs(s.position - expected) > 1 then
            s.position = expected
        else
            stop_seek()
        end
    end
    -- 切歌会短暂撤销会话或清空元数据。保持原 Activity 和展开档位，连续空事件不延长宽限期。
    if previous and reason ~= "gap" and (missing or s.status == "changing" or s.status == "opened"
        or (s.title == "" and previous.title ~= "") or (same and s.duration == 0 and previous.duration > 0)) then
        if not gap then
            stop_tick()
            stop_lookup()
            gap = island.after(1800, function() refresh("gap") end)
        end
        return
    end
    local resumed = gap ~= nil
    if gap then gap:cancel(); gap = nil end
    if missing then
        stop_tick()
        stop_lookup()
        stop_cover()
        if act then
            act:finish()
            act = nil
        end
        return
    end
    -- 即使恢复后曲名相同，也撤销断开前的手势。正常的进度和电平更新保留动作身份。
    if not same or resumed then track_id = track_id + 1 end
    -- 时长可能分多次修正，须与实际发出的查询比较，不能逐次放宽容差。
    local keep_lyrics = same and can_lookup(s) and (not lyric_duration or math.abs(lyric_duration - s.duration) <= 4)
    if not keep_lyrics or not wants_lyrics(s) then
        stop_lookup()
        lyric_duration = nil
    end
    clock_position, clock_at = s.position, now()
    s.lyrics = keep_lyrics and previous.lyrics or false
    s.lyric_time = s.position
    s.line = current_line(s.lyrics, s.position)
    s.ribbon = ribbon(s, s.line, s.position)
    s.output = media.output() or false
    s.levels = same and s.playing and previous.levels or quiet
    s.control_failed = same and previous.control_failed or false
    s.pid = s.portable_id and s.pid or false
    s.bridge = s.pid and s.pid == control_pid and availability or false
    s.bridge_busy = sending ~= nil
    s.details = details
    s.show_lyrics = prefer_lyrics
    s.lyrics_first = presentation ~= "expanded" and prefer_lyrics
    s.volume_open = same and previous.volume_open and details and cfg.show_progress and s.output and s.duration > 0 or false
    s.images = cover_images(s, previous)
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
    if presentation == "expanded" then bridge_poll() end
end

seek = function(seconds)
    local state = act.state
    if gap or not state.can_seek or not state.details or not cfg.show_progress then return end
    local ok, err = media.seek(state, seconds)
    if err then island.log.warn("media.seek: " .. err) end
    if ok then
        stop_seek()
        clock_at, clock_position = now(), seconds
        act:set { position = seconds, lyric_time = seconds, line = current_line(state.lyrics, seconds),
            ribbon = ribbon(state, current_line(state.lyrics, seconds), seconds), control_failed = false }
        -- 给每秒上报一次的播放器留一轮采样；没有回执时也要恢复实际进度。
        seek_timer = island.after(1250, function() refresh("seek") end)
    else
        act:set { control_failed = true }
    end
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
            position = 96, duration = 243, images = decode_cover("media.store/coast.jpg"), playing = true, details = true,
            can_previous = true, can_toggle = true, can_next = true, can_seek = true,
            output = { id = "preview", volume = 0.65 }, levels = { 0.55, 1, 0.32, 0.78, 0.46, 0.88, 0.23 },
            line = 4, lyrics = cfg.online_lyrics and {
                { text = "落日沉进了海面" }, { text = "风从远处来" }, { text = "掠过安静的站台" },
                { text = "沿着海岸线" }, { text = "灯塔在雾里亮起来" }, { text = "等一艘船靠岸" },
                { text = "听见潮声说晚安" },
            },
        }
        track.demo = true
        track.ribbon = ribbon(track, track.line, track.position)
        return { view = view(track), accent = cfg.accent }
    end
end)

island.on("presentation", function(id, p)
    if id ~= activity_id or p == presentation then return end
    -- 热重载时宿主可能在媒体就绪前重放当前呈现。
    presentation = p
    if p == "expanded" then check_at = nil end
    if not act then return end
    if p == "expanded" or (p == "compact" and compact_enabled(act.state)) then
        if p == "compact" then sync_page() end
        refresh()
    else
        stop_lookup()
        sync_page()
        start_tick(act.state)
    end
end)
island.on("settings", function(new_cfg)
    cfg, speakers = new_cfg, {}
    readable_accent, seek_tint = accent_colors()
    if act then refresh() end
end)
island.on("island.media", function() refresh() end)
local function poll_portable()
    bridge_poll()
    local t=now()
    local changed,more=log_read(t)
    if act and act.state.portable_id and act.state.playing and act.state.playback_rate==0 then
        local live=parse_portable(nil,t)
        if live and live.playback_rate~=0 then changed=true end
    end
    local before=act and act.state.portable_id
    if not more and (changed or (before and not parse_portable(nil,t)) or (not before and parse_portable(nil,t) and not act)) then refresh() end
end
local portable_timer=island.every(350,poll_portable)
local watch, err = media.watch()
-- 订阅成功会投递首份快照，失败时才单独读取。
if not watch then
    island.log.warn(err)
    refresh()
end
island.on("unload", function()
    stop_tick()
    stop_lookup()
    stop_cover()
    stop_seek()
    if gap then gap:cancel() end
    portable_timer:cancel()
    if watch then watch:cancel() end
end)
