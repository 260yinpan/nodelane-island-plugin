-- 代替选区、凭据、剪贴板和网络，只记录阶段名，故意允许已取消的回执迟到。
local watch, token, read, late_read, pending, late, key, failure
local cursor, copied, revoked, checking, resume
local sample = "雪 +\n🚀&%?\""
local function trace(event)
  local file = assert(io.open(island.native("events"), "ab"))
  assert(file:write(event, "\n"))
  assert(file:close())
end

island.secrets.get = function(slot)
  trace("secret")
  assert(slot == "deepl_key" or slot == "custom")
  if key == "invalid" then return "test\r\nX-Test: bad" end
  if key == "error" then error("credential detail") end
  return key
end

package.loaded["island.clipboard"] = {
  write = function(text)
    trace("copy")
    if failure == "busy" then return nil, "busy" end
    if failure == "clipboard" then error("private detail") end
    copied = text
    return true
  end,
}

package.loaded["island.http"] = {
  request_async = function(req, done)
    trace("request")
    assert(not pending and req.method == "POST")
    local headers = req.headers
    assert(not headers.Cookie)
    local target = island.settings.target
    if island.settings.provider == "google" then
      assert(req.url == "https://translate.googleapis.com/translate_a/single?client=gtx&dt=t&dj=1")
      assert(not headers.Authorization and headers["Content-Type"]:match("^application/x%-www%-form%-urlencoded"))
      local prefix = "sl=auto&tl=" .. (target == "en" and "en" or "zh-CN") .. "&q="
      assert(req.body:sub(1, #prefix) == prefix)
      local encoded = req.body:sub(#prefix + 1)
      assert(not encoded:find("[^%w_.~%%%-]"))
      assert(encoded:gsub("%%(%x%x)", function(n) return string.char(tonumber(n, 16)) end) == sample)
    else
      local host = key == "free:fx" and "api-free.deepl.com" or "api.deepl.com"
      assert(req.url == "https://" .. host .. "/v2/translate")
      assert(headers.Authorization == "DeepL-Auth-Key " .. key and headers["Content-Type"] == "application/json")
      local body = assert(require("island.json").decode(req.body))
      assert(#body.text == 1 and body.text[1] == sample and not body.source_lang)
      assert(body.target_lang == (target == "en" and "EN-US" or "ZH-HANS"))
    end
    if failure == "start" then return nil, "private detail" end
    if failure == "throw" then error("private detail") end
    pending = done
    return function()
      if pending ~= done then return end
      trace("cancel")
      late, pending = done, nil
    end
  end,
}

island.on("step", function(input)
  local op, arg = input:match("^(%S+)%s?(.*)$")
  if op == "select" or op == "verified" then
    checking = false
    if op == "select" then
      local next_token = arg ~= "" and arg or nil
      if token ~= next_token or revoked then cursor, resume = nil, nil end
      token, revoked = next_token, false
      watch(token)
    end
    if resume then
      local ready = resume
      resume = nil
      ready()
    end
  elseif op == "checking" then checking = true
  elseif op == "key" then key = arg
  elseif op == "fail" then failure = arg
  elseif op == "sample" then sample = arg
  elseif op == "copied" then assert(copied == arg)
  elseif op == "revoke" then revoked = true
  elseif op == "read" or op == "more" then
    local cb = assert(read)
    read = nil
    if arg == "" then
      cursor = op == "more" and ((cursor or "") .. "+") or nil
      cb(sample, nil, cursor)
    else cb(nil, arg) end
  elseif op == "late_read" then
    assert(late_read)(sample)
  elseif op == "late" then
    assert(late)({ status = 200, body = arg })
  else
    local cb = assert(pending)
    pending = nil
    if op == "reply" then cb({ status = 200, body = arg })
    elseif op == "large" then cb({ status = 200, body = '{"sentences":[{"trans":"' .. ("x"):rep(tonumber(arg)) .. '"}]}' })
    elseif op == "status" then cb({ status = assert(tonumber(arg)), body = "private detail" })
    elseif op == "error" then cb(nil, arg)
    else error("unexpected step") end
  end
  island.activity { id = "receipt" }
end)

return {
  watch = function(fn)
    watch = fn
    return function() trace("stop") end
  end,
  current = function(id, ready)
    if id ~= token or revoked then return false end
    if not checking then return true end
    if ready then resume = ready end
  end,
  read = function(id, cb, position)
    assert(token and id == token and not read)
    if not position then cursor = nil end
    assert(position == cursor)
    trace("read")
    if failure == "read" then return nil, "unavailable" end
    read = cb
    return function()
      if read ~= cb then return end
      trace("cancel_read")
      late_read, read = read, nil
    end
  end,
}
