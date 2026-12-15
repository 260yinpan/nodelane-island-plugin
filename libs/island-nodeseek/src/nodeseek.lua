local native, ready = ...
local ns = { posts = native.posts, post_uid = native.post_uid, retry_after = native.retry_after, avatar_png = native.avatar_png }
local worker, profile, pending, timer
local listening, unloaded = false, false

local function reset()
  pending = nil
  if timer then timer:cancel(); timer = nil end
end

local function finish(body, err, retry_ms)
  local done = pending
  reset()
  if not pcall(done, body, err, retry_ms) then error("NodeSeek callback failed", 0) end
end

local function drain(timeout)
  if not pending then return end
  local body, err, retry_ms = native.poll(worker)
  if body or err then return finish(body, err, retry_ms) end
  if timeout == true then
    native.abort(worker)
    finish(nil, "timeout")
  end
end

function ns.close()
  reset()
  if worker then native.close(worker) end
  worker, profile = nil, nil
end

local function attach(id)
  if not island or unloaded then return nil, "unavailable" end
  if worker and id ~= profile then return nil, "busy" end
  if not listening then
    island.on(ready, drain)
    island.on("unload", function() unloaded = true; ns.close() end)
    listening = true
  end
  if not worker then
    local active, err = native.start(id)
    if not active then return nil, err end
    worker, profile = active, id
  end
  return true
end

function ns.authorization()
  if worker then return native.authorization(worker) end
end

function ns.is_open()
  return ns.authorization() == "pending"
end

function ns.open(id, target, member, floor)
  if unloaded then return nil, "unavailable" end
  if target and target ~= "login" and target ~= "verify" then
    return native.open(nil, target, member and tostring(member), floor and tostring(floor))
  end
  if type(id) ~= "string" or id:sub(1, 3) ~= "v2:" then return nil, "unauthorized" end
  local ok, err = attach(id)
  if not ok then return nil, err end
  if pending then return nil, "busy" end
  return native.open(worker, target or "login", member and tostring(member), floor and tostring(floor))
end

function ns.request(id, kind, callback)
  if type(callback) ~= "function" then error("expected a NodeSeek callback", 2) end
  if pending or (kind ~= "logout" and ns.is_open()) then return nil, "busy" end
  local ok, err = attach(id)
  if not ok then return nil, err end
  ok, err = native.request(worker, kind)
  if not ok then return nil, err end
  local timeout
  local function stop()
    if not timer or timer ~= timeout then return end
    native.abort(worker)
    reset()
  end
  pending = callback
  -- 延迟的唤醒可能被淘汰，超时时先取回已经完成的结果。
  timeout = island.after(15000, function()
    if timer ~= timeout then return end
    timer = nil
    drain(true)
  end)
  timer = timeout
  return stop
end

return ns
