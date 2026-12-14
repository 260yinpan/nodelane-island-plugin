# 媒体会话

随包文件：`island/media.dll`。用 `local media = require "island.media"` 加载。

## 读取与控制

`media.current()` 返回 `IslandMediaState`，无会话返回 `nil`，读取失败返回 `nil, err`。`position` 和 `duration` 以非负秒数表示，时长未知时为 0。有封面时可用 `island.ui.image { bytes = state.cover }`。

`media.watch(event?)` 订阅状态变化，默认事件名 `island.media`。在回调中重新读取 `current()`。订阅的取消方法见[系统订阅](system.md)。

播控传入生成按钮时使用的快照：

- `play(state)`、`pause(state)`、`toggle(state)`、`next(state)`、`previous(state)`、`seek(state, seconds)` 各有独立的 `can_*` 能力。`can_toggle` 只表示原生切换。
- 成功返回 `true`，会话或状态变化、无会话、命令失败返回 `false, err`。
- `session_id` 仅在当前模块内有效。同一应用换会话也要换动作 Key。模块会核对实际会话、`app_id`、`title`、`artist`、`album` 和 `status`。

## 输出设备

| 调用 | 返回或效果 |
| --- | --- |
| `output()` | 默认多媒体播放设备 `{ id, volume, peak }`，不消费回环样本 |
| `output(true)` | 启动或读取 WASAPI 回环，额外返回从低音到高音的七段相对强度 `bands`，静音或不可用时省略 |
| `output(false)` | 停止回环。暂停或不再展示波形时调用 |
| `set_volume(id, level)` | 仅当设备仍为默认输出时设置系统主音量，正值解除静音，返回回读结果 |

主音量、峰值、频带读数均为 0–1。静音时音量与峰值为 0，不支持电平表时峰值为 0。失败返回 `nil, err`。回环只在本机分析混音，不保存音频。

## 同步歌词

`lyrics(state, event)` 要求正时长和独立事件名。启动成功返回 `true`，失败返回 `nil, err`。`island.on(event, fn)` 收到整首 UTF-8 LRC 字符串，未命中或查询失败时收到空串。`state.is_video` 表示播放器明确标记为视频。

新查询会替换旧查询，`lyrics(nil)` 主动取消并回收线程。先取消旧事件订阅，避免消费已入队的回执。[正在播放](../examples/plugins.md)演示了切歌与歌词页的处理。

[随包模块](index.md)
