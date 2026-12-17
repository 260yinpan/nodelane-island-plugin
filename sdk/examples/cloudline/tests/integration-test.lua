package.preload.cloudline_path=function() return 'test-fixture' end
package.path='src/?.lua;'..package.path
arg={'src/init.lua'};package.loaded['island.json']={};local real=require 'ffi';local rtc=real.C
local events, timers, player = {}, {}, {}
local time = 0
local M={watch=function()return true end, current=function() local s={} for k,v in pairs(player) do s[k]=v end return s end, output=function()return false end,lyrics=function(s,event) if s then pending=event end return true end}
local ui=setmetatable({image=function(v,o)return {value=v.bytes,opts=o}end,button=function(v,f,o)return {v=v,run=f,opts=o}end,text=function(v,o)return {value=v,opts=o} end},{__index=function()return function(v)return v end end})
island={preview=function() end,ui=ui,settings={accent='#FFAD89',show_progress=true,online_lyrics=true,compact_lyrics=true},log={warn=print,info=print},on=function(k,f) events[k]=f; return {cancel=function()events[k]=nil end} end,after=function(ms,f)
    -- island.after 只触发一次，回调中可能会安排新的同周期任务。
    local function once() timers[ms]=nil;f() end
    timers[ms]=once
    return {cancel=function()if timers[ms]==once then timers[ms]=nil end end}
end,every=function(ms,f) sample=f;return {cancel=function()sample=nil end} end,activity=function(a)function a:set(t) for k,v in pairs(t)do self.state[k]=v end end;act=a;return a end}
package.loaded['island.media']=M;package.loaded['island.http']={};package.loaded['ffi']=setmetatable({C=setmetatable({GetTickCount64=function()return time end},{__index=function(_,k)return rtc[k]end})},{__index=real})
package.loaded['island.presentation']=setmetatable({color={},gap={},size={}},{__index=function()return function()return {}end end})
local jobs, requests = {}, {};local active = true
local function song(id)
 return {app_id='cloudmusic.exe',session_id='elog:'..id,portable_id=id,pid='688',cover_url='https://p3.music.126.net/test.jpg', title='曲目',artist='歌手',album='',playing=true,playback_rate=1,duration=120,position=10,status='playing'}
end
local current=song('121')
M.current=function() end
package.loaded.portable=function() if active then return current end end
package.loaded.reader=function() return function() return false,false end end
package.loaded.controls={start=function(pid, action)
 assert(pid=='688');jobs[#jobs+1]=action
 if action=='status' then return function() return true,{previous=true,toggle=true,next=true,like=true,mask=31} end end
 return function() return true,true end
end}
local canvas={key='fixture-wallpaper'}
package.loaded.art={build=function(_,s) assert(s=='art-data');return {background=canvas,accent='#65A5FE'} end}
package.loaded['island.http']={request_async=function(opts, cb)
 requests[#requests+1]={opts=opts,cb=cb};return function()end
end}
local poll, older = nil, island.every
island.every=function(ms,f) if ms==350 then poll=f;return {cancel=function()end} end return older(ms,f) end
assert(loadfile(arg[1]))()
events.presentation('playback','compact');events['island.media']()
assert(#jobs==0 and requests[1].opts.follow_redirects==false)
requests[1].cb({status=200,body='art-data'})
assert(act.state.images.art.accent=='#65A5FE' and act.view(act.state).expanded.background==canvas)
events.presentation('playback','expanded');poll()
assert(jobs[1]=='status' and act.state.bridge.next and act.state.bridge.liked==nil)
local function actions() return act.view(act.state).expanded.bottom[1][2] end
local row=actions();assert(row[1].opts.accessible_name=='在网易云切换喜欢' and row[2].opts.accessible_name=='上一首' and row[4].opts.accessible_name=='下一首')
row[4].run();row[4].run();assert(#jobs==2 and jobs[2]=='next' and act.state.bridge_busy);poll();assert(not act.state.bridge_busy)
current=song('122');events['island.media']();row[2].run();assert(#jobs==2,'stale action fired on a different song')
local previous=actions()[2];previous.run();assert(jobs[3]=='previous');poll()
local n=#requests;island.settings.online_lyrics=false;events.settings(island.settings);assert(not act.state.images.art and #requests==n)
requests[1].cb({status=200,body='art-data'});assert(not act.state.images.art,'stale cover was accepted after opt-out')
return 'PASS wallpaper, async next/previous, no repeated or stale actions, heart capability, offline opt-out'
