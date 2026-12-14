-- 宿主仍执行真实插件和 JSON 模块，网页、图像、凭据和时钟仅用本次样本。
local pending, late, target, delay, is_open, worker = {}, {}, "", nil, false, false
local function schedule(id, fn)
    assert(not pending[id], id)
    pending[id] = fn
    return function() late[id], pending[id] = fn, nil end
end
local guid = "10101010-1234-1234-1234-1234567890ab"
island.secrets.get = function(slot)
    if slot == "retry" then return "clear:" .. guid end
    assert(slot == "demo" or slot == "fail")
    return guid
end
island.secrets.set = function(slot, value)
    assert(value:match("^clear:") and #value == 42)
    if slot == "fail" then error("synthetic failure") end
end
island.secrets.delete = function() return true end
island.after = function(ms, fn)
    delay = ms
    return { cancel = schedule("timer", fn) }
end
package.loaded["island.http"] = {
    request_async = function(opts, done)
        assert(not opts.headers and not opts.body and opts.timeout_ms and not opts.method)
        if opts.url == "https://rss.nodeseek.com/" then return schedule("posts", done) end
        local id = assert(opts.url:match("^https://www%.nodeseek%.com/avatar/(%d+)%.png$"))
        return schedule("face" .. id, done)
    end,
}
local png = string.char(137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,6,0,0,0,
    31,21,196,137,0,0,0,13,73,68,65,84,120,156,99,248,207,192,240,31,0,5,0,1,
    255,137,153,61,29,0,0,0,0,73,69,78,68,174,66,96,130)
island.on("step", function(input)
    local op, arg = input:match("^(%S+)%s*(.*)$")
    if op == "idle" then assert(not next(pending) and not worker)
    elseif op == "opened" then assert(target == arg); is_open = false
    elseif op == "absent" then assert(not pending[arg])
    elseif op == "pending" then assert(pending[arg])
    else
        local queue = op:sub(1,1) == "!" and late or pending
        op = op:gsub("^!", "")
        local done = assert(queue[op], op)
        queue[op] = nil
        if op == "timer" then assert(tonumber(arg) == delay); done()
        elseif op:match("^face") then done({status=200,body=arg == "png" and png or arg})
        elseif op == "posts" then done({status=200,body=arg})
        elseif arg:sub(1,1) == "{" then done(arg)
        else done(nil, arg) end
    end
    island.activity { id = "receipt" }
end)
return {
    open = function(profile, kind, id, floor)
        assert(#profile == 36)
        target = kind .. (id and (":" .. id) or "") .. (floor and (":" .. floor) or "")
        is_open, worker = true, true
        return 1
    end,
    request = function(profile, kind, cb)
        assert(#profile == 36)
        worker = true
        return schedule(kind, cb)
    end,
    close = function() is_open, worker = false, false end,
    is_open = function() return is_open end,
    posts = function(body) return body end,
}
