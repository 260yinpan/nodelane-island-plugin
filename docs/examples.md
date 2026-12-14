# SDK 示例

按[快速上手](../README.md#准备工具)准备开发宿主。宿主提供的 API 和需要随包携带的模块见[插件开发契约](contracts.md)。只复制所选示例，避免同时加载尚未编译 DLL 的目录插件。例如：

```powershell
New-Item -ItemType Directory -Force .\target\examples | Out-Null
Copy-Item .\sdk\examples\pomodoro.lua .\target\examples\
& $island --dev-plugins .\target\examples
```

- [我的状态](../sdk/examples/my-status.lua)：单文件入口，Header 声明设置和一个常驻 Channel，`settings` 事件更新 Activity，预览复用同一个 View 构建函数。
- [番茄钟](../sdk/examples/pomodoro.lua)：自组 View、令牌、暂停与继续、完成提醒和偏好预览。
- [后台任务](../sdk/examples/tasks.lua)：下载、构建、导出三组模拟事件，覆盖批量进度、取消、失败重试与迟到回执。
- [电源 FFI](../sdk/examples/power_ffi.lua)：用 `ffi.cdef` 声明 Win32 函数，调用 `GetSystemPowerStatus`，区分无电池、未知和有效读数。
- [原生模块](../sdk/examples/native_counter/init.lua)：后台线程投递事件，卸载时等待线程结束。按下文构建 [counter.c](../sdk/examples/native_counter/counter.c) 后复制整个 `native_counter` 目录。

## 偏好页示例

将上面命令里的 `pomodoro.lua` 换成下列任一文件名，打开「Island 插件与偏好 → 插件 → 已安装」并选择示例。这四个单文件只提供偏好页，使用本地模拟数据，无需联网、登录或填写个人凭据。监听 `settings` 后，撤销和外部编辑会在当前插件代次刷新页面。

- [AI 额度](../sdk/examples/account.lua)：`f.entities` 管理服务开关和顺序。添加服务，模拟密钥填 `demo` 时「测试连接」成功，其他值失败。把低额度阈值调到 35% 以上，保存后观察警示色。返回可丢弃草稿，提交失败可重试，删除后 5 秒内可撤销。`f.secret` 只把槽名写入配置，页面和读屏不回显输入。
- [B 站动态](../sdk/examples/bilibili.lua)：`f.authorization` 首次展示的二维码会自动过期，点「重新授权」模拟确认，无需扫码。`f.wizard` 分步选择账号、搜索并多选动态分组。返回切换账号会取消旧请求，移除失效选项；只保存所选 ID。
- [NodeSeek 规则](../sdk/examples/nodeseek.lua)：在 `f.rules` 编辑器里组合条件并点「测试规则」。默认样本同时命中两条规则，交换顺序可让 `f.evaluate` 从包含改判为排除。可批量启停筛选结果，清空搜索再排序。
- [米家设备](../sdk/examples/mijia.lua)：`f.devices` 按家庭、房间、设备分组。开关书房台灯、调节亮度，观察微型趋势图；厨房插座离线，控件禁用。「模拟统计」展示折线图和柱状图。

在 `qa\host` 目录运行 `cargo test --locked --test preference_examples`，用真实偏好会话检查四个示例。联测只在内存中接收提交。

## 构建原生示例

以下命令假设 `island` 和 `island-plugins` 并列。使用 x64 Native Tools 命令提示符，分别在注明的目录中执行。`counter.dll` 只需宿主的 `island.h`；构建 `add.dll` 前先在宿主仓库运行 `cargo build -p island-script`，生成 `sdk/lib/lua51.lib`。

```bat
rem island-plugins\sdk\examples\native_counter
cl /nologo /utf-8 /W4 /LD /MD /I..\..\..\..\island\sdk\include counter.c /link /out:counter.dll

rem island-plugins\sdk\examples\lua_c
cl /nologo /W4 /LD /MD /I..\..\..\..\island\third_party\luajit\src add.c ..\..\..\..\island\sdk\lib\lua51.lib /link /out:add.dll
```

[Lua C 模块](../sdk/examples/lua_c/add.c)的 `luaopen_add` 返回一个 Lua 函数。将 `add.dll` 和 [init.lua](../sdk/examples/lua_c/init.lua) 放进同一个目录插件，Compact 会显示 `add(19, 23)` 的结果 `42`。

## 在偏好页测试连接

### 使用 `f.form`

将 [HTTP 模块](native-modules.md) 打入目录插件，把 AI 额度示例的 `mock_connect` 换成下面的函数，`f.form` 指定 `test = test_http`。将示例地址换成服务方可信的 HTTPS 额度端点，并相应修改表单里的模拟提示。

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

`test(values, secret, done)` 可直接返回布尔值，也可返回取消函数，稍后调用 `done(boolean)`。请求未能启动时返回 `false`。修改字段、返回或关闭页面会取消进行中的测试。只在本次测试里用 `secret("key")` 读取待保存的值或原凭据，不把密钥、响应正文或错误原文写入页面或日志。

### 手动管理会话

在插件 Header 的 Settings 中声明 `endpoint` 为 `text`，并将 [HTTP 模块](native-modules.md) 打入插件包。请求在后台执行，插件线程仍可处理输入。关闭偏好页时中止请求；回调可能比 `close` 更早执行，先确认宿主尚未撤销会话。

```lua
local p = island.prefs
local http = require "island.http"
island.preferences {
  mount = function(ctx)
    local cancel
    return {
      state = { testing = false },
      close = function() if cancel then cancel() end end,
      actions = {
        test = function(_, session)
          if cancel then cancel() end
          session:set { testing = true, result = false }
          local function done(reply)
            cancel = nil
            if not session:is_open() then return end
            session:set { testing = false, result = reply and tostring(reply.status) or "连接失败" }
          end
          cancel = http.request_async({ url = ctx.config.get("endpoint") }, done)
          if not cancel then done(nil) end
        end,
      },
      view = function(s)
        local rows = { p.action { label = "测试连接", loading = s.testing, on_click = "test" } }
        if s.result then rows[#rows + 1] = p.callout { title = s.result } end
        return p.page { tabs = {{ id = "service", title = "服务", children = rows }} }
      end,
    }
  end,
}
```
