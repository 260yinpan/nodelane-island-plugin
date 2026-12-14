# HTTP 请求与测试连接

随包文件：`island/http.dll`。偏好页用异步请求，让插件线程继续响应输入。

## 在表单中测试连接

把 [AI 额度示例](../examples/index.md) 改为目录插件，[装入 HTTP 模块](index.md)。用以下函数替换 `mock_connect`，在 `f.form` 中指定 `test = test_http`。将示例 URL 换成服务方可信的 HTTPS 端点。

```lua
local function test_http(_, secret, done)
  local key = secret("key")
  if not key or key == "" then return false end
  local cancel = require("island.http").request_async({
    url = "https://api.example.invalid/v1/quota",
    headers = { Authorization = "Bearer " .. key },
    timeout_ms = 5000,
  }, function(reply, err)
    done(not err and reply ~= nil and reply.status >= 200 and reply.status < 300)
  end)
  return cancel or false
end
```

`test(values, secret, done)` 可直接返回布尔值，或返回取消函数，稍后调用 `done(ok)`。修改字段、返回或关闭时表单会取消测试。只在本次测试读取待保存的值或原凭据。不要展示或记录密钥、响应正文和错误原文。

## 请求和响应

`local http = require "island.http"`。`http.request(opts)` 和 `http.request_async(opts, callback)` 接受 `url`、`method`（默认 `GET`）、`headers`、`body`、`timeout_ms`（含读取响应体，默认 10000）。

- `http.get(url, opts?)`、`http.post(url, body?, opts?)` 是同步快捷调用。请求和响应正文为字节串。
- 收到响应即返回 `{ status, body, headers }`，包括 4xx、5xx。响应头按小写名称索引，同名取最后一个。同步网络失败返回 `nil, err`；参数类型错误抛出 Lua 错误。
- **不自动跟随重定向**，包括同源跳转。检查 `reply.headers.location` 的协议、主机和端口后另发请求。不得向其他来源转发授权头、Cookie 或含凭据的请求体。

## 异步完成与取消

启动成功返回 `cancel`。在原插件线程回调一次 `callback(reply, nil)` 或 `callback(nil, err)`，超时错误为 `"timeout"`。单个异步响应体上限 8 MiB。

缺少事件或计时器能力、线程启动失败或本模块已有 8 个待处理请求时，返回 `nil, err` 且不回调。`cancel()` 可重复调用，会中止 WinHTTP 并丢弃待分发结果，不能撤回服务端已收到的操作。卸载时自动取消并回收线程。

手写会话时，重试前和 `close` 中取消旧请求；回执先核对请求身份与 `session:is_open()`。`close` 可能还在排队。

模块保留结果，`island.http.ready` 仅用于唤醒，不含请求数据。为补收丢失的唤醒，所有待处理请求共用一个 500 ms 计时器；空闲时撤销。回调抛错只报告固定摘要。

[随包模块](index.md)
