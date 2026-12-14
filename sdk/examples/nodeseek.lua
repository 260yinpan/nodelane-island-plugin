--[=[
==IslandPlugin==
@id example-nodeseek
@name NodeSeek 规则示例
@version 1.0.0
@api 1
==/IslandPlugin==
==Settings==
[rules]
type = "custom"
label = "帖子规则"

[[rules.default]]
id = "vps"
name = "关注转让的 VPS"
match = "all"
decision = "include"
conditions = [
  { id = "keyword", field = "title", op = "contains", value = "VPS" },
  { id = "sale", field = "title", op = "prefix", value = "转让" },
]

[[rules.default]]
id = "trade"
name = "过滤交易"
match = "any"
decision = "exclude"
conditions = [{ id = "board", field = "board", op = "equals", value = "交易" }]
==/Settings==
]=]

local f, p = require "island.forms", island.prefs
local sample = { board = "交易", title = "转让闲置 VPS" }
local rules = f.rules {
  key = "rules", title = "规则组（首条命中生效）",
  fields = { { value = "title", label = "标题" }, { value = "board", label = "分区" } },
  sample = function() return sample end,
}

-- 样本同时命中两条默认规则，可直接观察调整优先级的效果。
local function result(ctx)
  local decision = f.evaluate(ctx.settings.rules, sample)
  local labels = { include = "包含", exclude = "排除" }
  return p.row { title = "样本 · " .. sample.board .. " / " .. sample.title,
    description = "判定：" .. (labels[decision] or "未命中") }
end

island.on("settings", function() end)
island.preferences { mount = f.page { tabs = {
  { id = "filter", title = "帖子过滤", children = { result, rules } },
} } }
