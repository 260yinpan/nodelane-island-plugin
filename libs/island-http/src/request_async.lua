local http, event, poll, stop = ...
local start, on, after = http.request_async, island and island.on, island and island.after
local pending, limit = {}, 8
local listening, closed = false, false
local timer, drain

local function update_timer()
  if closed or not next(pending) then
    if timer then timer:cancel(); timer = nil end
  elseif not timer then
    -- 普通事件即使投递成功也可能被淘汰。只在有任务时共用一次低频排空，不让工作线程重试。
    local current
    current = after(500, function()
      if timer ~= current then return end
      timer = nil
      drain()
    end)
    timer = current
  end
end

local function cancel(i)
  local job = pending[i]
  pending[i] = nil
  stop(job.worker)
  update_timer()
end

drain = function()
  -- 同名唤醒可合并。逐槽检查，先释放槽位，允许回调重入、取消或启动下一项。
  local failed = false
  for i = 1, limit do
    local job = pending[i]
    if job then
      local reply, err = poll(job.worker)
      if reply or err then
        pending[i] = nil
        if not pcall(job.callback, reply, err) then failed = true end
      end
    end
  end
  update_timer()
  -- 一个回调出错不能中断同批结果，也不能把可能含凭据的错误原文交给宿主。
  if failed then error("HTTP callback failed", 0) end
end

function http.request_async(opts, callback)
  if type(callback) ~= "function" then error("expected an HTTP callback", 2) end
  if not on or not after or closed then return nil, "missing Island native API" end
  if not listening then
    on(event, drain)
    on("unload", function()
      closed = true
      for i = 1, limit do
        if pending[i] then cancel(i) end
      end
    end)
    listening = true
  end
  for i = 1, limit do
    if not pending[i] then
      local worker, err = start(opts)
      if not worker then return nil, err end
      pending[i] = { worker = worker, callback = callback }
      update_timer()
      return function()
        -- 旧页面保留的取消函数不能误伤复用同一槽位的新请求。
        if pending[i] and pending[i].worker == worker then cancel(i) end
      end
    end
  end
  return nil, "too many pending HTTP requests"
end
