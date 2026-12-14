--[[
==IslandPlugin==
@id my-status
@name 我的状态
@version 0.1.0
@api 1
==/IslandPlugin==
==Settings==
[message]
type = "text"
label = "显示文字"
default = "就绪"
==/Settings==
==Channels==
[default]
kind = "activity"
label = "当前状态"
resident = "always"
==/Channels==
]]
local function view(state)
  local text = island.ui.text(state.message, { key = "message" })
  return { compact = { trailing = text }, expanded = { size = "s", center = text } }
end

local act = island.activity { state = { message = island.settings.message }, view = view }
island.on("settings", function(settings)
  act:set { message = settings.message }
end)

-- 预览复用当前状态和同一个构建函数，不再发布 Activity。
island.preview(function(request)
  if request.kind == "activity" and request.channel == "default" then
    return { view = view(act.state) }
  end
end)
