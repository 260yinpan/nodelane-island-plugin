# island-plugins 插件与呈现

[批量打包](../README.md#开发仓库里的插件)时，`plugins/<id>.lua` 成为包内 `init.lua`，下表路径相对该入口。调试时按同样的目录结构[装配原生模块](native-modules.md#调试带模块的插件)。

## 模块随包交付

| 插件 ID | 需放入插件包的 Lua C 模块 |
|---|---|
| `battery` | `island/power.dll` |
| `devices` | `island/devices.dll` |
| `media` | `island/media.dll`、`island/utf8.dll` |
| `privacy`、`timer` | 无；`privacy` 使用 LuaJIT FFI |

`island.presentation` 由宿主按需提供。每个插件都使用公开 API 提供真实预览；测试电池插件时确认默认窗口首屏能直接编辑两个关联阈值。

![原生预览实测：四个 Compact，设备连接、计时结束、隐私、计时、播放、下载、构建、导出，以及同一电量告急在横幅和强提醒下的对照](plugin-presentation.png)

各例独立呈现，桌面同时最多一个展开体。

## 参考实现

| 插件 | 设计选择 |
|---|---|
| [设备连接](../plugins/devices.lua) | 同一设备消抖后报告真实变化。已知电量显示读数，未知时用只读连接结果。 |
| [计时器](../plugins/timer.lua) | 计时和表盘迁移，暂停时表盘显示 `Pause`。到期后「再来一次」与关闭是两个独立动作。[番茄钟](../sdk/examples/pomodoro.lua) 用 `Clock` 区分专注计时。 |
| [隐私指示](../plugins/privacy.lua) | 同一 Activity 聚合来源。单传感器用 S，双传感器用 M，来源列只读。隐藏应用名的偏好同样用于预览。 |
| [正在播放](../plugins/media.lua) | 播控用 M，加时间轴用 L。点击频谱切换详情。有时长且播放器允许跳转时可点按或拖动滑块，松手按当前曲目提交一次；不支持时保留只读进度。播控失败时副标题提示重试，播放器更新后恢复。 |
| [电池](../plugins/battery.lua) | 接电、低电量、告急各自一个 Alert Channel。「知道了」只关闭提醒。 |

[后台任务示例](../sdk/examples/tasks.lua) 用按钮模拟离散事件。同源同批共用一个 Activity。下载按合计完成量除以合计总量，保留已完成项：`10/10 MB + 0/90 MB = 10%`。构建总量未知、导出单位混合时只报项数和阶段。进度达到 `100%` 仍等校验成功；整批成功才退出并提醒。取消不报成功。导出失败保留重试和移除入口，重试撤回提醒并忽略上一轮迟到结果。这些规则均由示例实现。
