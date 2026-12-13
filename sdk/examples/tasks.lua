--[[
==IslandPlugin==
@id          tasks
@name        后台任务示例
@description 展开任务，点「模拟」按钮投递下一条来源事件
@version     0.1.0
@api         1
@icon        Download
==/IslandPlugin==
==Channels==
[task]
label = "后台任务"
kind = "activity"
resident = "always"
[success]
label = "整批完成"
kind = "alert"
level = "peek"
[failed]
label = "任务中断"
kind = "alert"
level = "banner"
==/Channels==
]]
local p = require "island.presentation"
local ui, blue = island.ui, p.color.accent

-- 快照包含同源同批的全部成员。已完成项仍参与加权，完成数只认来源回执。
local function progress(items)
  local unit, done, total, completed = items[1].unit, 0, 0, 0
  for _, item in ipairs(items) do
    if item.completed then completed = completed + 1 end
    if unit and item.unit == unit and item.total and item.total > 0 then
      done, total = done + item.done, total + item.total
    else
      unit = nil
    end
  end
  if not unit then return nil, string.format("%d/%d 项完成", completed, #items) end
  return done / total, string.format("%d / %d %s", done, total, unit)
end

local function task_view(s)
  local e = s.event
  local value, amount = progress(e.items)
  local status = value and e.show_percent
    and ui.text(string.format("%.0f%%", value * 100), { key = "percent", style = "metric", transition = "numeric" })
    or ui.text(e.phase, { key = "phase", transition = "blur" })
  local bottom = p.actions(e.actions)
  if value then
    bottom = ui.vstack { spacing = p.gap.controls, align = "start",
      ui.progress(value, { key = "progress", color = blue }),
      ui.text(amount, { key = "amount", style = "caption", transition = "numeric" }),
      ui.spacer(0), bottom,
    }
  end
  return p.activity {
    size = e.size, icon = s.icon, color = blue, title = s.title, compact_title = true,
    subtitle = value and e.detail or amount .. " · " .. e.detail,
    status = status, trailing = status, bottom = bottom,
  }
end

local function alert(batch, channel, icon, color, label, detail)
  local status = ui.text(label, { key = "result", color = color, transition = "blur" })
  return island.alert {
    id = batch.id .. ":" .. channel, channel = channel, accent = color,
    view = p.alert {
      size = "s", icon = icon, color = color, title = batch.title, compact_title = true,
      subtitle = detail, status = status, trailing = status,
    },
  }
end

local function show(batch, event)
  -- 整份替换，避免浅合并把上一阶段的速率、估时或动作带进新快照。
  if batch.act then
    batch.act:set { event = event }
  else
    batch.act = island.activity {
      id = batch.id, channel = "task", accent = blue, view = task_view,
      state = { title = batch.title, icon = batch.icon, event = event },
    }
  end
end

local function success(batch, label)
  batch.act:finish()
  alert(batch, "success", "Check", p.color.positive, label)
end

-- 以下是三个独立的模拟来源。按钮只投递离散事件；实际接入时由来源回调提供快照。
local maps = { id = "download:maps", title = "离线地图", icon = "Download" }
local index = { done = 10, total = 10, unit = "MB", completed = true }
local files = { index, { done = 0, total = 90, unit = "MB" } }
-- 这两个来源同步确认取消，只停止剩余的一项，保留已完成项。
local cancel = { key = "map:cancel", label = "取消地图", on_click = function() maps.act:finish() end }
local function verify()
  -- 两项都到 100% 也必须等校验成功。
  show(maps, { size = "l", items = { index, { done = 90, total = 90, unit = "MB" } },
    phase = "正在校验", detail = "索引已完成", actions = {
      { key = "map:verified", label = "模拟校验成功", on_click = function() success(maps, "已下载") end },
    } })
end
local download
local function paused()
  show(maps, { size = "l", items = files, phase = "已暂停", detail = "索引已完成", actions = {
    { key = "map:resume", label = "继续", on_click = download, accent = blue }, cancel,
  } })
end
local function pause()
  show(maps, { size = "l", items = files, phase = "正在暂停", detail = "等待下载器确认", actions = {
    { key = "map:pause", label = "暂停", disabled = true },
    { key = "map:paused", label = "模拟回执", on_click = paused },
    { key = "map:cancel", label = "取消地图", disabled = true },
  } })
end
download = function()
  show(maps, { size = "l", items = files, phase = "正在下载", show_percent = true,
    detail = "5 MB/s · 预计剩余 18 秒", actions = {
      { key = "map:pause", label = "暂停", on_click = pause, accent = blue },
      { key = "map:verify", label = "模拟校验", on_click = verify }, cancel,
    } })
end
download()

local build = { id = "build:app", title = "构建应用", icon = "Refresh" }
show(build, { size = "m", phase = "正在编译", detail = "主程序",
  items = { { done = 4, total = 4, unit = "个", completed = true }, { done = 3, unit = "个" } }, actions = {
    { key = "app:built", label = "模拟构建成功", on_click = function() success(build, "已构建") end },
    { key = "app:cancel", label = "取消编译", on_click = function() build.act:finish() end },
  } })

local export = { id = "export:album", title = "导出相册", icon = "Video" }
local album = { { done = 18, total = 18, unit = "张", completed = true }, { done = 0, total = 90, unit = "MB" } }
local warning, expanded
island.on("presentation", function(id, mode)
  if id == export.id then expanded = mode == "expanded" end
end)
local function dismiss()
  if warning then warning:dismiss(); warning = nil end
end
local function remove()
  dismiss()
  export.act:finish()
end
local function exported(attempt)
  -- 照片已完成；视频只接受当前轮次的成功回执，迟到的旧结果不能结束整批。
  local s = export.act.state
  if s and s.event.attempt == attempt and not s.event.failed then success(export, "已导出") end
end
island.on("tasks.exported", exported)
local function failed(round)
  local attempt = "video:" .. round
  local function retry()
    dismiss()
    local next_attempt = "video:" .. (round + 1)
    show(export, { size = "m", attempt = next_attempt, items = album, phase = "1 项重试中", detail = "正在写入视频",
      actions = {
        { key = next_attempt .. ":done", label = "模拟导出成功", on_click = function() exported(next_attempt) end },
        { key = next_attempt .. ":fail", label = "模拟中断", on_click = function() failed(round + 1) end },
      } })
  end
  local event = { size = "m", attempt = attempt, items = album, failed = true, phase = "1 项失败",
    detail = "视频：磁盘已满", actions = {
      { key = attempt .. ":retry", label = "重试视频", on_click = retry, accent = blue },
      { key = attempt .. ":remove", label = "移除失败项", on_click = remove },
    } }
  show(export, event)
  if not expanded then
    warning = alert(export, "failed", "Warning", p.color.warning, event.phase, event.detail)
  end
end
failed(1)
