# SDK 示例

按[快速上手](../README.md#准备工具)准备开发宿主。只复制所选示例，避免同时加载尚未编译 DLL 的目录插件。例如：

```powershell
New-Item -ItemType Directory -Force .\target\examples | Out-Null
Copy-Item .\sdk\examples\pomodoro.lua .\target\examples\
& $island --dev-plugins .\target\examples
```

- [番茄钟](../sdk/examples/pomodoro.lua)：自组 View、令牌、暂停与继续、完成提醒和偏好预览。
- [后台任务](../sdk/examples/tasks.lua)：下载、构建、导出三组模拟事件，覆盖批量进度、取消、失败重试与迟到回执。
- [电源 FFI](../sdk/examples/power_ffi.lua)：用 `ffi.cdef` 声明 Win32 函数，调用 `GetSystemPowerStatus`，区分无电池、未知和有效读数。
- [原生模块](../sdk/examples/native_counter/init.lua)：后台线程投递事件，卸载时等待线程结束。按下文构建 [counter.c](../sdk/examples/native_counter/counter.c) 后复制整个 `native_counter` 目录。
- [账号偏好](../sdk/examples/account.lua)：验证取消草稿、提交失败重试、凭据掩码与删除后 5 秒内撤销。读屏、配置、页面与预览快照、错误和日志均不得包含明文。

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

在插件 Header 的 Settings 中声明 `endpoint` 为 `text`，并将 [HTTP 模块](native-modules.md) 打入插件包。在同步请求之前发出忙碌快照，窗口可继续响应输入。

```lua
local p = island.prefs
island.preferences {
  mount = function(ctx)
    return {
      state = { testing = false },
      actions = {
        test = function(_, session)
          session:set { testing = true }
          local reply, err = require("island.http").get(ctx.config.get("endpoint"))
          session:set { testing = false, result = reply and tostring(reply.status) or err }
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
