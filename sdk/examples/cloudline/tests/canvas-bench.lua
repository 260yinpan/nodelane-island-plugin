local sc=dofile('src/scroll.lua');island={log={warn=error}}
local cnt=0
local ui={canvas=function(w,h,fn,o)
 assert(w==102 and h==20 and o.transition=='none');local c=0
 fn({rect=function(_,x,y,dx,dy,o)assert(x>=0 and y>=0 and x+dx<=w and y+dy<=h and dx>0);c=c+1 end});cnt=math.max(cnt,c)
 return {ops=c}
end}
local last=-1;local text='这是一段非常长的歌词测试，不能缩放不能重复淡入，必须从句首一直走到句尾的最后一个字。还有更多的一些字。'
local begin=os.clock();local first,unique=0,0
for i=0,150 do
 local v,x,travel=sc.draw(ui,text,i/25,6,'#FFEEDD',102,'rolling',true)
 assert(v and v.ops>0 and x>=last)
 if x~=last then unique=unique+1 end
 last=x;first=travel
end
assert(last==first and unique>100);return ('PASS %d frames; %d peak draw spans; %.2f ms/frame Lua recorder'):format(unique,cnt,(os.clock()-begin)*1000/151)
