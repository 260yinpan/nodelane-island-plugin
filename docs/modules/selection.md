# 前台文本选区

随包文件为 `island/selection.dll`。模块由本代插件独占，监听不会读取原文。调用方收到令牌后可以展示入口，等用户明确点击后再调用 `read`。

```lua
local selection = require "island.selection"
local current, stop_read
local cancel = assert(selection.watch(function(token)
  current, stop_read = token, nil
end))

local function on_click(consume, failed)
  local token = current
  if not token or stop_read then return end
  local function read(cursor)
    local err
    stop_read, err = selection.read(token, function(text, reason, next_cursor)
      stop_read = nil
      if not text then return failed(reason) end
      consume(text)
      if next_cursor then read(next_cursor) end
    end, cursor)
    if not stop_read then failed(err) end
  end
  read()
end

island.on("unload", cancel)
```

- `watch(callback)` 成功返回可重复调用的取消函数，失败返回 `nil, err`。同一模块仅支持一个监听，取消后可重新监听。回调收到当前选区的字符串令牌，选区失效或失焦时收到 `nil`。令牌变化时，调用方应取消上一选区的后续请求。
- `current(token)` 只检查监听、原生令牌、工作线程和前台窗口，不读取文字。异步处理期间，在每次发送或重试前检查令牌，失效即停止。焦点控件和选区端点由每次 `read` 复核。
- `read(token, callback[, cursor])` 成功返回本次取词的取消函数，关闭入口或更改设置时调用，监听保留。过期、游标无效、未监听或已有取词请求时返回 `nil, "unavailable"`。完成时在插件线程异步回调 `callback(text, err, next_cursor)`。失败时返回 `nil, "unavailable"`，切换选区、取消或卸载会丢弃未完成回调。
- 省略游标从头读取。成功后，`next_cursor` 非空表示仍有后文，把它原样传给下次读取。读取失败、超时或取消后，令牌仍有效时可用本次输入游标重试。成功交付才消耗游标。示例按顺序同步消费每段，异步处理时应等上一段处理完再续读。
- 不限制选区总字数。每段至多 4096 个 UTF-16 码元，保留空白和换行。优先按段落、句子、词或字素切分，单个字素超长时按 Unicode 标量切分。分段时需要应用支持 UI Automation 的 `FindText`，无法精确确认续读端点时返回 `"unavailable"`。短选区仅在控件明确报告不支持 `FindText` 时依赖应用按约定提供完整的 `GetText` 结果。
- 选区检测依赖 Windows 的文本选区变化或鼠标捕获结束事件。只接受前台焦点控件通过 UI Automation 提供的单一非空选区。控件不支持、密码状态不明确、属于密码框、跨进程焦点不匹配时，均不提供取词。应用未上报事件时不会出现入口。
- 每段取词前后复核窗口、焦点、控件与选区端点。原生事件仅用于唤醒，正文只保留到领取、选区变化或取消。外部进程无响应或唤醒被淘汰时，1.5 秒后撤销本次读取并报告 `"unavailable"`。段间等待不计时。模块不读写剪贴板，不请求网络，不落盘。调用方不得把原文写入日志或错误。

[随包模块](index.md)
