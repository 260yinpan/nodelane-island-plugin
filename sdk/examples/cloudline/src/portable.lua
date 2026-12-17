-- 仅处理网易云音乐便携版播放事件，时间基准为开机毫秒。
local json = require 'island.json'
local current, pending, anchor, pos, rate, owner
local buffering, fresh, awaiting
local max_wait = 12000
-- 只接受便携版实际使用的两台图片 CDN 和专辑 JPG 原图路径。
-- 不转发原始 URL、查询串或片段；网络开关与禁止重定向由请求方控制。
local function cover_url(raw)
    if type(raw)~='string' or #raw>128 then return nil end
    local shard, token, number=raw:match('^https?://p([34])%.music%.126%.net/([A-Za-z0-9_%-]+)==/([1-9][0-9]*)%.jpg$')
    if not shard or #token~=22 or #number>20 then return nil end
    return 'https://p'..shard..'.music.126.net/'..token..'==/'..number..'.jpg?param=256y256'
end

local function seconds(t)
    if buffering and t-buffering<max_wait then return pos end
    return math.max(0, math.min(current.duration, pos + (t-anchor)*rate/1000))
end
local function parse(line, now)
    if not line then
        if not current or now-anchor>86400000 then return end
        if buffering and now-buffering>=max_wait then buffering=nil end
        local p=seconds(now)
        if rate>0 and p>=current.duration then return end
        return {app_id='cloudmusic.exe',session_id='elog:'..current.id,portable_id=current.id,
            title=current.title,artist=current.artist,album=current.album,cover_url=current.cover_url,
            position=p,duration=current.duration,
            playing=rate==1,playback_rate=buffering and 0 or rate,status=rate==1 and 'playing' or 'paused',is_video=false,pid=owner}
    end
    if #line>65536 then return end
    local pid, stamp=line:match('^%[(%d+):[^:]+:[^:]+:(%d+)')
    if not stamp then return end
    local age=(now-tonumber(stamp)+2147483648)%4294967296-2147483648
    if age < -500 or age > 86400000 then return end
    local t=now-math.max(0,age)
    if owner==pid and line:find('【app】,{"actionId":"exitApp"',1,true) then current,pending=nil,nil;return true end
    local event, body=line:match('【playing】,"([^"]+)",(.*)')
    if not event then return end
    if event=='setPlaying' or event=='playOneTrackInPlayingList' or event=='nativePlay' then
        local info=json.decode(body)
        if type(info)~='table' then return end
        local track=(type(info.trackIn)=='table' and info.trackIn.track) or info.track or info
        if type(track)~='table' or not track.id then return end
        local artist=type(track.artists)=='table' and track.artists[1]
        local album=type(track.album)=='table' and track.album or {}
        pending={id=tostring(track.id),title=track.name,artist=type(artist)=='table' and artist.name or '',
            album=type(album.name)=='string' and album.name or '',cover_url=cover_url(album.picUrl),pid=pid}
    elseif event=='native播放资源load完成，开始播放' then
        local info=json.decode(body)
        if type(info)~='table' then return end
        local id=tostring(info.songId);local dur=tonumber(info.songDuration)
        if not id:match('^%d+$') or #id>18 or not dur or dur<=0 then return end
        local found=(pending and pending.id==id and pending.pid==pid and pending)
            or (current and owner==pid and current.id==id and current)
        current=found or {id=id,title='网易云音乐',artist='',album=''}
        current.duration=dur/1000
        pending,anchor,pos,rate,owner=nil,t,0,1,pid
        buffering,fresh,awaiting=nil,t,true
        return true
    elseif current and owner==pid then
        if event=='PlayerBuffering' or event=='PlayerBufferingEnd' then
            local id=body:match('"(%d+)_')
            if id~=current.id or t<anchor then return end
            if event=='PlayerBuffering' then
                if buffering then return end
                pos,anchor,buffering=(fresh and t-fresh<=1000) and 0 or seconds(t),t,t
                fresh=nil
            else
                if not buffering or t-buffering>=max_wait then return end
                anchor,buffering,awaiting=t,nil,false
            end
            return true
        elseif event=='native播放state' then
            local state,id=body:match('^(%d+),"(%d+)_')
            if id~=current.id or (state~='1' and state~='2' and state~='4') then return end
            if state=='4' then current=nil;return true end
            local first=awaiting and fresh and t-fresh<=1000
            pos,anchor,rate=first and 0 or seconds(t),t,state=='1' and 1 or 0
            awaiting=false
            if state=='2' then fresh=nil end
            return true
        elseif event=='setPlayingPosition' then
            local target=tonumber(body:match('^([%d%.]+)'))
            if target and target<=current.duration then pos,anchor,fresh,awaiting=target,t,nil,false;return true end
        end
    end
end
return parse
