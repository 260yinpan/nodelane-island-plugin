local function test()
local timing=dofile('src/timing.lua')
local parse_lrc,current_line=timing.parse,timing.current
local plain='[00:01.00]A\n[00:04.00]B\n[00:06.00]C\n[00:08.00]A'
local words='[1200,2000](1200,100,0)A\n[3950,700](3950,300,0)B\n[6300,500](6300,200,0)X\n[8200,900](8200,100,0)A'
local lines,count=parse_lrc(plain,words);assert(count==2 and current_line(lines,1.199)==0 and current_line(lines,1.2)==1 and current_line(lines,3.99)==1 and current_line(lines,6)==3 and current_line(lines,8.199)==3 and current_line(lines,8.2)==4)
assert(parse_lrc(plain,nil)[1].time==1 and parse_lrc(plain,'bad')[1].time==1 and parse_lrc('[offset:100]\n'..plain,words)[1].time==.9)
assert(parse_lrc(plain,words..'\n[1300,200](1300,100,0)A')[1].time==1)
return 'PASS word boundaries, repeats, fallback, mismatch, offset, ambiguity'
end
return test()
