-- 宿主仍执行真实插件和 JSON 模块，网页、图像、凭据和时钟仅用本次样本。
local pending, late, target, delay, auth, worker, opened = {}, {}, "", nil, nil, false, 0
local function schedule(id, fn)
    assert(not pending[id], id)
    pending[id] = fn
    return function() late[id], pending[id] = fn, nil end
end
local guid = "10101010-1234-1234-1234-1234567890ab"
local waiting
os.time = function() return 1800000000 end
island.secrets.get = function(slot)
    if slot == "retry" then return "clear:v2:" .. guid end
    if slot == "limited" then return "wait:1800000000:1800001201:v2:" .. guid end
    if slot == "rollback" then return "wait:1800000600:1800001201:v2:" .. guid end
    if slot == "invalid" then return "wait:1800000000:999999999999999:v2:" .. guid end
    assert(slot == "demo" or slot == "fail")
    return "v2:" .. guid
end
island.secrets.set = function(slot, value)
    if value == "v2:" .. guid then waiting = false; return end
    if value == "wait:1800000000:1800001201:v2:" .. guid then waiting = true; return end
    assert(value:match("^clear:v2:") and #value == 45)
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
    elseif op == "opened" then assert(target == arg); target = ""
    elseif op == "webviews" then assert(tonumber(arg) == opened)
    elseif op == "authorized" then assert(auth == "accepted" and worker)
    elseif op == "waiting" then assert(waiting == (arg == "yes"))
    elseif op == "authorization" then assert(auth == "pending"); auth = arg
    elseif op == "absent" then assert(not pending[arg])
    elseif op == "pending" then assert(pending[arg])
    else
        local queue = op:sub(1,1) == "!" and late or pending
        op = op:gsub("^!", "")
        local done = assert(queue[op], op)
        queue[op] = nil
        if op == "timer" then assert(tonumber(arg) == delay); done()
        elseif (op == "posts" or op:match("^face")) and tonumber(arg) then
            done({status=tonumber(arg),headers={["retry-after"]="1200"}})
        elseif op:match("^face") then done({status=200,body=arg == "png" and png or arg})
        elseif op == "posts" then done({status=200,body=arg})
        elseif arg:sub(1,1) == "{" then done(arg)
        elseif arg:match("^limited %d+$") then done(nil,"limited",tonumber(arg:sub(9)))
        else done(nil, arg) end
    end
    island.activity { id = "receipt" }
end)
return {
    open = function(profile, kind, id, floor)
        assert(#profile == 39 and profile:match("^v2:"))
        target = kind .. (id and (":" .. id) or "") .. (floor and (":" .. floor) or "")
        if kind == "login" or kind == "verify" then
            auth, worker, opened = "pending", true, opened + 1
        end
        return 1
    end,
    request = function(profile, kind, cb)
        assert(#profile == 39 and profile:match("^v2:"))
        worker = true
        return schedule(kind, cb)
    end,
    close = function() auth, worker = nil, false end,
    authorization = function() return auth end,
    retry_after = function(value) return tonumber(value) * 1000 end,
    posts = function(body) return body end,
}
