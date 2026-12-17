-- Read only the newly appended bytes. The last partial line stays pending.
local bit = require 'bit'
local function open_log(path, parse)
    local offset, tail, mapping = nil, '', {}
    for b=0,255 do
        local hi=math.floor(b/16)
        mapping[string.char(b)] = string.char(bit.bxor(b%16,hi,8)*16 + bit.bxor(hi,3))
    end
    local marker='【playing】,'
    local function encode(str)
        local inverse={}; for a,b in pairs(mapping) do inverse[b]=a end
        return (str:gsub('.',inverse))
    end
    local token,exit,nl=encode(marker),encode('【app】,{"actionId":"exitApp"'),encode('\n')
    return function(t)
        local file=io.open(path,'rb')
        if not file then return false end
        local size=file:seek('end')
        if not size or size==offset then file:close();return false end
        if not offset or size<offset or size-offset>4194304 then
            offset,tail=math.max(0,size-4194304),''
        end
        file:seek('set',offset)
        local bytes=file:read(math.min(size-offset,524288))
        file:close()
        if not bytes then return false end
        offset=offset+#bytes
        bytes=tail..bytes
        local from,changed=1,false
        while true do
            local e=bytes:find(nl,from,true)
            if not e then break end
            if e-from<65536 then
                local row=bytes:sub(from,e-1)
                if row:find(token,1,true) or row:find(exit,1,true) then
                    local ok,applied=pcall(parse,(row:gsub('.',mapping)),t)
                    if ok and applied then changed=true end
                end
            end
            from=e+1
        end
        tail=bytes:sub(from):sub(-65536)
        return changed,offset<size
    end
end
return open_log
