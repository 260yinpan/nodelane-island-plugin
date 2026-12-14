-- 代替选区、凭据和网络，只记录阶段名，故意允许已取消的回执迟到。
local watch, token, read, late_read, pending, late, key, failure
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

package.loaded["island.http"] = {
  request_async = function(req, done)
    trace("request")
    assert(not pending and req.method == "POST")
    local headers = req.headers
    assert(not headers.Cookie)
    if island.settings.provider == "google" then
      assert(req.url == "https://translate.googleapis.com/translate_a/single?client=gtx&dt=t&dj=1")
      assert(not headers.Authorization and headers["Content-Type"]:match("^application/x%-www%-form%-urlencoded"))
      local target = island.settings.target == "en" and "en" or "zh-CN"
      assert(req.body == "sl=auto&tl=" .. target .. "&q=%E9%9B%AA%20%2B%0A%F0%9F%9A%80%26%25%3F%22")
    else
      local host = key == "free:fx" and "api-free.deepl.com" or "api.deepl.com"
      assert(req.url == "https://" .. host .. "/v2/translate")
      assert(headers.Authorization == "DeepL-Auth-Key " .. key and headers["Content-Type"] == "application/json")
      local body = assert(require("island.json").decode(req.body))
      assert(#body.text == 1 and body.text[1] == sample and not body.source_lang)
      assert(body.target_lang == (island.settings.target == "en" and "EN-US" or "ZH-HANS"))
    end
    if failure == "start" then return nil, "private detail" end
    if failure == "throw" then error("private detail") end
    pending = done
    return function()
      trace("cancel")
      late, pending = done, nil
    end
  end,
}

island.on("step", function(input)
  local op, arg = input:match("^(%S+)%s*(.*)$")
  if op == "select" then
    token = arg ~= "" and arg or nil
    watch(token)
  elseif op == "key" then key = arg
  elseif op == "fail" then failure = arg
  elseif op == "read" then
    local cb = assert(read)
    read = nil
    if arg == "" then cb(sample) else cb(nil, arg) end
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
  read = function(id, cb)
    assert(token and id == token)
    trace("read")
    if failure == "read" then return nil, "unavailable" end
    read = cb
    return function()
      trace("cancel_read")
      late_read, read = read, nil
    end
  end,
}
