# 前台文本选区

随包文件为 `island/selection.dll`。模块由本代插件独占，监听不会读取原文。调用方收到令牌后可以展示入口，等用户明确点击后再调用 `read`。

```lua
local selection = require "island.selection"
local current
local cancel = assert(selection.watch(function(token)
  current = token
end))

local function on_click(done)
  if not current then return nil, "unavailable" end
  return selection.read(current, done)
end

island.on("unload", cancel)
```

- `watch(callback)` 成功返回可重复调用的取消函数，失败返回 `nil, err`。同一模块仅支持一个监听，取消后可重新监听。回调收到当前选区的字符串令牌，选区失效或失焦时收到 `nil`。令牌变化时，调用方应取消上一选区的后续请求。
- `read(token, callback)` 成功返回本次取词的取消函数，关闭入口或更改设置时调用，监听保留。过期、未监听或已有取词请求时返回 `nil, "unavailable"`。完成时在插件线程异步回调 `callback(text, err)`。失败时 `text` 为 `nil`，超过 500 个 Unicode 标量返回 `"too_long"`，其余情况返回 `"unavailable"`。不会截断原文。切换选区、取消或卸载会丢弃未完成回调。
- 选区检测依赖 Windows 的文本选区变化或鼠标捕获结束事件。只接受前台焦点控件通过 UI Automation 提供的单一非空选区。控件不支持、密码状态不明确、属于密码框、跨进程焦点不匹配时，均不提供取词。应用未上报事件时不会出现入口。
- 取词前后复核窗口、焦点、控件与选区端点。原生事件仅用于唤醒，正文只保留到领取、选区变化或取消。外部进程无响应或唤醒被淘汰时，1.5 秒后撤销本次请求并报告 `"unavailable"`。模块不读写剪贴板，不请求网络，不落盘。调用方不得把原文写入日志或错误。

[随包模块](index.md)
