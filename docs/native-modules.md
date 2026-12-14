# island-plugins 原生模块 API

原生模块在 [libs/](../libs/) 中独立维护，使用 Lua C API，动态链接宿主提供的 `lua51.dll`。需要回调宿主时遵守 [`island.h` 的 ABI 2 契约](contracts.md#原生模块与发行)。模块不依赖宿主 crate 或 `mlua`。

## 调试带模块的插件

在仓库根目录按[准备工具](../README.md#准备工具)设置 `$island`。以下示例只编译 [media 所需的模块](plugins.md#模块随包交付)，将可热重载的副本放在 `target\dev\media`：

```powershell
cargo build --release --locked -p island-media
if ($LASTEXITCODE) { throw '编译失败' }
$entry = '.\target\dev\media'
New-Item -ItemType Directory -Force "$entry\island" | Out-Null
Copy-Item .\plugins\media.lua "$entry\init.lua"
Copy-Item .\target\release\island_media.dll "$entry\island\media.dll"
& $island --dev-plugins .\target\dev
```

播放支持 Windows 媒体会话的音频，检查播放状态和控制动作。若已安装同 ID 的插件，先改副本的 `@id`。修改源码或重新编译后，再复制对应文件即可触发重载。`target/` 为临时目录，持久改动应写回源文件。

`require "island.http"` 对应包内 `island/http.dll`，`package.cpath` 只查该插件本代影子目录。按[单包流程](../README.md#打包和导入)打包 `$entry`，只放运行所需文件，不附带 `lua51.dll`。

## 文本、网络和进程

将打包所需的 `island_utf8.dll`、`island_http.dll`、`island_process.dll` 分别放为插件根目录下的 `island/utf8.dll`、`island/http.dll`、`island/process.dll`。

- `island.utf8` 提供 Lua 5.3 的 `charpattern`、`char`、`codes`、`codepoint`、`len` 和 `offset`。位置从第一个字节起按 1 计数，负数从末尾倒数。区间按字符的起始字节选取。`len` 遇到非法编码时返回 `nil, 首个出错字节的位置`。
- `island.http.request { url=..., method=..., headers=..., body=..., timeout_ms=... }` 同步访问 HTTP 或 HTTPS。默认方法为 `GET`，整次请求（含响应体读取）的默认超时为 10000 ms。`get(url, opts?)` 和 `post(url, body?, opts?)` 接受相同的请求头和超时选项。请求体和响应体均为字节串。收到响应即返回 `{ status, body, headers }`，包括 4xx、5xx。响应头以小写名称索引，同名取最后一个值。网络失败返回 `nil, err`，参数类型错误触发 Lua 错误。
  - **所有 HTTP 接口都不自动跟随重定向**，包括同源跳转。3xx 原样返回，目标地址见 `reply.headers.location`。需要继续时由调用方校验目标协议、主机和端口，再创建新请求。不要向其他来源复制 `Authorization`、`X-Api-Key`、`Cookie` 或含凭据的请求体。
- `island.http.request_async(opts, callback)` 接受与 `request` 相同的参数，立即返回 `cancel` 函数。完成后由原插件线程调用一次 `callback(reply, nil)` 或 `callback(nil, err)`；超时错误为 `"timeout"`。缺少宿主事件或计时器能力、工作线程启动失败或本模块已有 8 个待处理请求时返回 `nil, err`，不回调。单个异步响应体上限为 8 MiB，超限按失败回调。
  - `cancel()` 可重复调用，会中止 WinHTTP 请求并丢弃尚未分发的结果。偏好页在 `close` 中调用它，重试前也要取消上一项，见[测试连接](examples.md#在偏好页测试连接)。插件卸载时模块自动取消并回收线程。取消不能撤回服务端已收到的操作。
  - `island.http.ready` 是模块内部的空唤醒事件，不含 URL、请求头、响应或凭据。只有回调收到结果。回调出错时只报告固定摘要；插件也不要把敏感内容写入日志或页面。
  - 工作线程只尝试投递一次就退出。投递可能被拒绝，已入队的事件也可能被淘汰。为避免结果占住槽位，有待处理请求时本模块共用一个 `island.after(500, ...)` 计时器，每秒至多额外检查两次。正常唤醒立即处理；全部完成、取消或卸载时撤销计时器，空闲时不唤醒。
- `island.process.run(cmd, opts?)` 启动进程时不创建控制台。传入 `{ prog, arg1, ... }` 时每项作为一个原样参数。传入字符串时按 Windows 命令行解析。需要 shell 内置命令时显式运行 `cmd.exe`。可设置 `cwd`、覆盖继承环境的 `env`、字节串 `stdin` 与 `timeout_ms`（默认 10000）。结果为 `{ ok, code, stdout, stderr }`，后两项保留原始字节，`ok` 表示退出码为零。超时终止本次调用的进程树并返回 `nil, "timeout"`，其他启动或 I/O 错误返回 `nil, err`。
- `island.process.spawn(cmd, opts?)` 接受相同的命令、工作目录、环境和标准输入。创建子进程后即返回 `{ pid = ... }`，启动失败返回 `nil, err`。同步 HTTP 请求和 `process.run` 在插件线程上成对调用 ABI 2 的 `busy_begin` / `busy_end`，覆盖等待期间的成功与失败路径。

## 系统状态与订阅

这三个模块的包内路径为 `island/{media,power,devices}.dll`。三个库的 `watch(event?)` 都接受可选的事件名，默认与模块名相同。成功时返回可 `:cancel()` 的 `IslandSubscription`，失败时返回 `nil, err`。插件用 `island.on(event, fn)` 接收事件。

- **`island.media`** 的 `current()` 返回当前媒体会话的 `IslandMediaState`，无会话时返回 `nil`，读取失败时返回 `nil, err`。`position` 和 `duration` 以非负秒数表示，时长未知时为 0。若有封面，将编码字节串传给 `ui.image { bytes = state.cover }`。`watch()` 在媒体状态变化时投递 `"island.media"`，回调中可再次调用 `current()`。
  - 播控传入生成按钮的快照：`play(state)`、`pause(state)`、`toggle(state)`、`next(state)`、`previous(state)`、`seek(state, seconds)`。各自对应独立的 `can_*` 能力；`can_toggle` 仅表示原生切换。`seek` 的位置以秒计。
  - `session_id` 只在当前模块内标识系统会话，不持久化。同一应用的不同会话也要更换动作 Key。原生模块核对快照所属的实际会话、`app_id`、`title`、`artist`、`album` 和 `status`。成功返回 `true`；会话或状态已变、无会话或命令失败返回 `false, err`。界面按播放器事件更新，见[正在播放](plugins.md)。
  - `output()` 读取 Windows 默认多媒体播放设备，返回 `{ id, volume, peak }`。主音量和实际输出峰值均为 0–1，静音时为 0；不支持电平表时峰值为 0。`set_volume(id, level)` 仅在设备仍是默认输出时设置 0–1 的系统主音量，正值解除静音，返回设备回读结果。两个函数失败均返回 `nil, err`。
  - `output(true)` 启动或读取该设备的 WASAPI 回环，额外返回 `bands`，即从低音到高音七段相对强度（0–1）。静音或回环不可用时没有该字段。只在本地分析播放端混音，不保存音频。`output()` 不消费样本，`output(false)` 停止回环；暂停或不再显示波形时应立即停止。
  - `lyrics(state, event)` 用当前快照异步查询整首逐行歌词。须有正时长并传入独立事件名。启动成功返回 `true`，失败返回 `nil, err`；`island.on(event, fn)` 收到 UTF-8 LRC 字符串，未命中或请求失败时为空串。新查询会取消前一项，`lyrics(nil)` 主动取消并回收线程，已入队事件由调用方取消订阅。`state.is_video` 表示播放器明确声明为视频。
- **`island.power`** 的 `status()` 返回 `IslandPowerStatus`，读取失败时返回 `nil, err`。状态含电池是否存在、供电、充电与节电状态。有电池且系统报告电量时才提供 `percent`（0–100），可估算剩余放电时间时提供 `remaining_seconds`（正整数秒）。`watch()` 在电源状态变化时投递 `"island.power"`，回调中用 `status()` 读取新状态。
- **`island.devices`** 的 `list()` 返回 `IslandDevice[]`，读取失败时返回 `nil, err`。初始枚举不投递事件。`watch()` 只在枚举完成后的连接或断开事件入队时投递 `"island.devices"`。回调中调用 `poll()` 一次取走当前队列中的 `IslandDeviceEvent[]`，队列为空时返回空数组。每项含设备字段及 `action`（`"connected"` 或 `"disconnected"`）。

```lua
local devices = require "island.devices"
island.on("island.devices", function()
  for _, device in ipairs(devices.poll()) do
    island.log.info(device.action, device.name)
  end
end)
local watch = assert(devices.watch())
island.on("unload", function() watch:cancel() end)
```

## 资源和网速采样

- [**`island.resources`**](../sdk/lua/island/resources.d.lua) 的 `open(options?)` 创建独立采样器。`cpu`、`gpu`、`memory` 和 `disk` 默认全开。约每秒调用一次 `:sample()`；`uptime` 为含休眠的开机秒数，`boot_time` 为由此推算的 Unix 时间。占用率为 0–1，频率为 MHz，功率为 W，容量为字节，读写为字节/秒。预热、关闭的项目和不可用计数器省略对应字段。`:close()` 释放查询，可重复调用。
- [**`island.network`**](../sdk/lua/island/network.d.lua) 的 `sample()` 只查本机路由，返回主接口的 `id`、`name`、源地址 `ip`、单调秒数 `at`、累计字节 `sent` / `received` 和可选的下行链路速率 `link`（bit/s）。无可用路由返回 `nil`。按 `id` 和 `ip` 判断是否切网，计数可能重置。
  - `lookup(event)` 异步查询 Cloudflare，启动成功返回 `true`，启动失败返回 `nil, err`。4 秒内读取至多 4 KiB 的 HTTPS 响应。`island.on(event, fn)` 收到 `外网 IP\n国家或地区`，查询失败收到空串。新请求替换旧请求，`lookup(nil)` 取消并回收线程；调用方应先撤销旧事件订阅，以忽略已入队的回执。

## 实现与验收

| 模块 | 分组 | 来源 | 备注 |
|---|---|---|---|
| `island.http` | 通用 | WinHTTP | 同步请求与可取消的异步请求，默认超时 10 s；仅同步等待暂停看门狗 |
| `island.process` | 通用 | `CreateProcessW` | 无控制台窗口，代替 `os.execute` |
| `island.utf8` | 通用 | Rust `str` / `char` | LuaJIT 无内置 `utf8` |
| `island.media` | 系统状态 | GSMTC、Core Audio、Windows.Web.Http | 曲目、封面、进度、播控、系统主音量、输出电平、在线歌词 |
| `island.power` | 系统状态 | `Windows.System.Power` / `GetSystemPowerStatus` | 电量、充电 |
| `island.devices` | 系统状态 | `DeviceWatcher`（蓝牙/音频端点） | 连接/断开 |
| `island.resources` | 系统状态 | PDH、系统时间、内存和电源 API | GPU 按引擎汇总进程，封装功耗仅累计 RAPL Package，多个硬件功率计取最高单表读数 |
| `island.network` | 系统状态 | IP Helper、Windows.Web.Http | 主出口接口快照与按需外网查询 |

在模块内处理异常；每个模块的无头集成测试应覆盖错误、超时或崩溃恢复路径。原生线程通过 `IslandApi::post` 投递事件，模块在卸载前停止并等待自建线程退出。

## LuaLS 签名

类型声明见 [sdk/lua/island/](../sdk/lua/island/) 中的模块入口。`IslandSubscription` 由宿主的 `island.d.lua` 定义。
