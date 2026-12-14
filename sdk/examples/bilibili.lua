--[[
==IslandPlugin==
@id example-bilibili
@name B 站动态示例
@version 1.0.0
@api 1
==/IslandPlugin==
==Settings==
feed = { type = "custom", default = {}, label = "动态订阅" }
==/Settings==
]]

local f = require "island.forms"
local groups = {
  main = { { value = "tech", label = "科技" }, { value = "music", label = "音乐" } },
  study = { { value = "math", label = "数学" }, { value = "code", label = "编程" } },
}

-- 挑战和数据源都异步回执；换账号、返回或关闭偏好页时由 SDK 取消。
local function reply(ms, done, value)
  local timer = island.after(ms, function() done(value) end)
  return function() timer:cancel() end
end

local accounts, attempt = nil, 0
local subscribe = f.wizard {
  key = "feed", title = "设置动态订阅",
  steps = {
    { title = "选择账号", fields = {
      f.search_select("account", "账号", { required = true,
        source = function(_, done) return reply(200, done, accounts) end }),
    } },
    { title = "筛选动态", fields = {
      f.multiselect("groups", "动态分组", { required = true, searchable = true, depends_on = { "account" },
        source = function(v, done) return reply(250, done, groups[v.account]) end }),
    } },
  },
}

local children = {}
children[1] = f.authorization {
  id = "scan", title = "扫码授权（本地模拟）",
  start = function(show, finish)
    attempt = attempt + 1
    show { qr = "island-demo:bilibili:" .. attempt,
      message = attempt == 1 and "首次演示过期，请稍后重新授权" or "即将自动确认，无需扫码" }
    return reply(1500, finish, attempt > 1 and {
      { value = "main", label = "日常号" }, { value = "study", label = "学习号" },
    })
  end,
  -- 授权成功才提供向导；保存的只有模拟账号和分组 ID。
  on_success = function(result) accounts, children[2] = result, subscribe end,
}

island.on("settings", function() end)
island.preferences { mount = f.page { tabs = {
  { id = "feed", title = "动态", children = children },
} } }
