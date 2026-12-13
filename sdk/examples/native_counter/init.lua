--[[
==IslandPlugin==
@id      native-counter
@name    原生计数器
@version 0.1.0
@api     1
==/IslandPlugin==
]]
local ffi = require "ffi"
ffi.cdef [[
  typedef struct Counter Counter;
  Counter *counter_start(const void *api, uint64_t plugin);
  void counter_increment(Counter *counter);
  void counter_stop(Counter *counter);
]]
local counter = ffi.load(island.native("counter.dll"))
local worker
island.on("unload", function()
  if worker ~= nil then
    counter.counter_stop(worker)
    worker = nil
  end
end)

local ui = island.ui
local act = island.activity {
  state = { count = 0 },
  view = function(s)
    local value = ui.text(tostring(s.count), { key = "count", style = "metric", transition = "numeric" })
    return {
      compact = { trailing = value },
      expanded = { center = value, bottom = ui.button(ui.text("+1"), function()
        if worker ~= nil then counter.counter_increment(worker) end
      end) },
    }
  end,
}
island.on("counter", function(payload)
  act:set { count = tonumber(payload) }
end)
worker = counter.counter_start(island.native_api(), island.native_handle())
assert(worker ~= nil, "counter_start 失败")
