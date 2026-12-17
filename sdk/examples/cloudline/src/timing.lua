local function refine(lines, yrc)
    if type(yrc)~='string' or #yrc>1048576 then return 0 end
    local byText={}
    for row in yrc:gmatch('[^\r\n]+') do
        local start,span,words=row:match('^%[(%d+),(%d+)%](.+)$')
        if start and #words<8192 then
            local first=words:match('^%((%d+),%d+,%d+%)')
            local text=words:gsub('%(%d+,%d+,%d+%)',''):match('^%s*(.-)%s*$')
            if first and text~='' and tonumber(first)>=tonumber(start) and tonumber(first)<tonumber(start)+tonumber(span) then
                local bucket=byText[text] or {};byText[text]=bucket
                bucket[#bucket+1]=tonumber(first)/1000
            end
        end
    end
    local count=0
    for i,line in ipairs(lines) do
        local target
        for _,t in ipairs(byText[line.text] or {}) do
            if math.abs(t-line.time)<=0.75 then
                if target then target=nil;break end
                target=t
            end
        end
        if target and target>line.time and (not lines[i+1] or target<lines[i+1].time-0.05) then
            line.time=target;count=count+1
        end
    end
    return count
end
local function parse_lrc(text,yrc)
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
    local adjusted=offset==0 and refine(lines,yrc) or 0
    return lines,adjusted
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
return {parse=parse_lrc,current=current_line}
