local native, ready = ...
local ns = { posts = native.posts }
local worker, profile, pending, timer
local listening, unloaded = false, false

local function reset()
  pending = nil
  if timer then timer:cancel(); timer = nil end
end

local function finish(body, err)
  local done = pending
  reset()
  if not pcall(done, body, err) then error("NodeSeek callback failed", 0) end
end

local function drain()
  if not pending then return end
  local body, err = native.poll(worker)
  if body or err then finish(body, err) end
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

function ns.is_open()
  return worker ~= nil and native.is_open(worker) == 1
end

function ns.open(id, target, member, floor)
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
    local body, failure = native.poll(worker)
    if body or failure then return finish(body, failure) end
    native.abort(worker)
    finish(nil, "timeout")
  end)
  timer = timeout
  return stop
end

return ns
