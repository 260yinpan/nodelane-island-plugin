package.preload.cloudline_path=function() return 'test-fixture' end
package.path='src/?.lua;'..package.path
arg={'src/init.lua'};package.loaded['island.json']={};local real=require 'ffi';local rtc=real.C
local events, timers, player = {}, {}, {}
local time = 0
local M={watch=function()return true end, current=function() local s={} for k,v in pairs(player) do s[k]=v end return s end, output=function()return false end,lyrics=function(s,event) if s then pending=event end return true end}
local ui=setmetatable({canvas=function(w,h,f,o)
 local rects={};f(setmetatable({rect=function(_,x,y,rw,rh,p) rects[#rects+1]=table.concat({x,y,rw,rh,p and p.color},',') end},{__index=function()return function()end end}));return {value=table.concat(rects,';'),opts={size={w=w,h=h},transition=o and o.transition,key=o and o.key},rects=rects}
end,image=function(v,o)return {value=v.bytes,opts=o}end,text=function(v,o)return {value=v,opts=o} end},{__index=function()return function(v)return v end end})
island={preview=function() end,ui=ui,settings={accent='#FFAD89',show_progress=true,online_lyrics=true,compact_lyrics=true},log={warn=print,info=print},on=function(k,f) events[k]=f; return {cancel=function()events[k]=nil end} end,after=function(ms,f)
    -- island.after 只触发一次，回调中可能会安排新的同周期任务。
    local function once() timers[ms]=nil;f() end
    timers[ms]=once
    return {cancel=function()if timers[ms]==once then timers[ms]=nil end end}
end,every=function(ms,f) sample=f;return {cancel=function()sample=nil end} end,activity=function(a)function a:set(t) for k,v in pairs(t)do self.state[k]=v end end;act=a;return a end}
package.loaded['island.media']=M;package.loaded['island.http']={};package.loaded['ffi']=setmetatable({C=setmetatable({GetTickCount64=function()return time end},{__index=function(_,k)return rtc[k]end})},{__index=real})
package.loaded['island.presentation']=setmetatable({color={},gap={},size={}},{__index=function()return function()return {}end end})
assert(loadfile(arg[1]))()
player={app_id='cloudmusic.exe',source='cloudmusic.exe',app='cloudmusic.exe',title='测试曲目',artist='歌手',album='',playing=true,playback_rate=1,duration=200,position=0,status='playing',thumbnail='',cover=''}
events.presentation('playback','compact'); events['island.media']()
assert(timers[300],'compact: no lyric request')
timers[300]();assert(pending and events[pending]);events[pending]('[00:01.00]短句\n[00:04.00]这是刚刚好十一个汉字呀\n[00:10.00]尾句\n[00:13.00]这是一句无论如何都超出展开歌词区宽度而且平滑滚动到最后一个字的特别特别特别特别长的测试歌词')
local function frame(ms) time=ms;sample();return act.view(act.state).compact.leading[2].value end
local function caption(ms)
 time=ms;sample();return act.view(act.state).compact.leading[2]
end
local short,long=caption(1500),caption(4200)
assert(short.opts.size and long.opts.size and short.opts.size.h==long.opts.size.h,'compact short and long lyrics use different renderers or heights')
print('widths',short.opts.size.w,long.opts.size.w)
assert(short.opts.size.w<long.opts.size.w,'short line did not contract')
assert(short.opts.size.h==20 and short.opts.transition=='none' and long.opts.transition=='none','row height or transition')
local image={marker='album'};act.state.images.compact=image
local bar=act.view(act.state).compact
assert(bar.leading[1]==image,'cover must precede lyrics')
assert(short.opts.key==long.opts.key,'frame migrated to a different content track')
local t0,t1=caption(4250),caption(6100)
assert(t0.value~=t1.value and #t1.rects>0,'long lyric must visibly move in fixed viewport')
assert(#t1.rects<=128*40,'render has too many draw commands')
assert(caption(10500).opts.size.w==short.opts.size.w,'long to short failed')
local last,count=nil,0
for t=13000,20000,40 do local line=caption(t);assert(line.opts.size.w==long.opts.size.w and line.opts.size.h==20,'geometry drift');local f=line.value;if f~=last then count=count+1;last=f end end
assert(count>6,'compact long lyrics stopped moving')
local function expanded(at)
 time=at;sample();act.state.show_lyrics=true
 return act.view(act.state).expanded
end
local function rows(x)
 local r={}
 for _,group in ipairs({x.center,x.bottom[2]}) do
  for _,line in ipairs(group)do
   if type(line)=='table' and line.value then
    assert(line.opts.size and line.opts.size.h==short.opts.size.h,'expanded lyric renderer or height differs')
    r[#r+1]=line
   end
  end
 end
 assert(#r==4,'fixture must see all four rows')
 return r
end
time=0;events.presentation('playback','expanded');act.state.details=true
local begin=rows(expanded(1500));local following=rows(expanded(4200))
assert(begin[1].opts.size.w==following[1].opts.size.w,'short row changed font after highlighting')
assert(begin[2].opts.size.w==following[2].opts.size.w,'long row changed font after highlighting')
assert(begin[1].value~=following[1].value,'highlight should change color')
local head=rows(expanded(13000))[4];local tail=rows(expanded(25000))[4]
assert(head.opts.size.w==tail.opts.size.w and head.value~=tail.value,'expanded long lyric did not scroll')
act.state.details=false
local x=expanded(1500);assert(x.center[2].opts.size.h==short.opts.size.h,'normal expanded row height changed')
return 'PASS fixed 20 DIP rows, compact frames='..count..', expanded scroll and highlight'
