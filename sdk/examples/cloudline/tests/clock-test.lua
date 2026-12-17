package.loaded['island.json']={decode=function(body) return {songId=body,songDuration=240000} end}
local read=dofile('src/portable.lua')
local function e(t,k,b) read(('[77:0:0:%d]【playing】,"%s",%s'):format(t,k,b),t) end
local function check(t,expected) local p=assert(read(nil,t));assert(math.abs(p.position-expected)<.002,('time %d: got %.3f expected %.3f'):format(t,p.position,expected)) end
local load='native播放资源load完成，开始播放';local state='native播放state';local start='PlayerBuffering';local stop='PlayerBufferingEnd';local id='"123_0"'
e(1000,load,'123');e(1031,start,id);e(1031,state,'1,'..id);e(1734,stop,id);check(2734,1)
e(2800,stop,id);check(3734,2);e(3734,state,'2,'..id);check(4734,2);e(4734,state,'1,'..id);check(5734,3)
e(5734,start,id);e(5800,start,id);e(6234,stop,id);check(7234,4)
e(7234,'setPlayingPosition','17.5');check(8234,18.5);e(8234,start,id);e(8300,load,'456');e(8500,stop,id);check(9300,1)
e(9500,load,'123');e(9510,start,id);e(9520,state,'2,'..id);e(9690,stop,id);check(9990,0)
e(10000,load,'123');e(10010,start,id);assert(read(nil,30000).position>0,'missing end blocked clock')
return 'PASS startup, rebuffer, pause, resume, seek, stale end, missing end'
