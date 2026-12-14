--[[
==IslandPlugin==
@id example-account
@name AI 额度示例
@version 1.0.0
@api 1
==/IslandPlugin==
==Settings==
services = { type = "custom", default = [], label = "AI 服务" }
==/Settings==
]]

local f, p = require "island.forms", island.prefs

-- 本地适配器只认演示值；明文不进服务列表，也不回显到测试结果。
local remaining = 35
local function mock_connect(_, secret)
  return secret("key") == "demo"
end

local services = f.entities {
  key = "services", title = "服务", add_label = "添加服务", toggleable = true, reorderable = true,
  editor = f.form {
    title = "AI 服务（本地模拟）", test = mock_connect,
    fields = {
      f.text("name", "名称", { required = true }),
      f.secret("key", "模拟密钥", { placeholder = "输入 demo 可通过测试" }),
      f.slider("threshold", "低额度阈值", { min = 0, max = 100, step = 5, default = 20, unit = "%" }),
    },
  },
  item = function(v)
    return { title = v.name, subtitle = "阈值 " .. v.threshold .. "%",
      meter = p.meter { value = remaining, max = 100, text = "模拟剩余 " .. remaining .. "%",
        markers = { v.threshold }, tone = remaining <= v.threshold and "warning" or "positive" } }
  end,
}

-- 监听设置后，撤销与外部编辑都在本代刷新偏好页。
island.on("settings", function() end)
island.preferences { mount = f.page { tabs = {
  { id = "quota", title = "AI 额度", children = { services } },
} } }
