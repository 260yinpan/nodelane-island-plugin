# 系统订阅与采样

## 订阅变化

`island.devices`、`island.power` 和 [island.media](media.md) 都提供 `watch(event?)`。默认事件名为模块名。成功返回可 `:cancel()` 的订阅，失败返回 `nil, err`。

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

**`island.devices`**：随包文件 `island/devices.dll`。`list()` 返回设备数组或 `nil, err`。初始枚举不投递事件。之后的连接和断开事件入队时唤醒，`poll()` 一次取走当前队列，空队列返回空数组。每项含设备字段及 `action`（`connected` 或 `disconnected`）。

**`island.power`**：随包文件 `island/power.dll`。收到事件后调用 `status()` 读取电池是否存在、供电、充电与节电状态。系统报告电量时提供 `percent`（0–100），能估算剩余放电时间时提供 `remaining_seconds`（正整数秒）。失败返回 `nil, err`。

## 资源采样

`island.resources` 对应 `island/resources.dll`。`open(options?)` 创建独立采样器，`cpu`、`gpu`、`memory`、`disk` 默认全开。

- 约每秒调用一次 `:sample()`。预热、关闭或不可用的计数器省略对应字段。`:close()` 释放查询，可重复调用。
- `uptime` 为含休眠的开机秒数，`boot_time` 为估算的 Unix 开机时间。占用率 0–1，频率 MHz，功率 W，容量字节，吞吐量字节/秒。
- GPU 取最忙引擎，磁盘取物理盘平均活动时间。CPU 功率只累计 RAPL Package，硬件功率计取最高单表读数。

## 主接口与外网查询

`island.network` 对应 `island/network.dll`。`sample()` 只查本机路由。无可用路由返回 `nil`，否则返回主接口 `id`、`name`、本地 `ip`、单调秒数 `at`、累计字节 `sent` / `received` 和可选链路速率 `link`（bit/s）。切网用 `id` 和 `ip` 一起判断，计数可能重置。

`lookup(event)` 异步查询 Cloudflare，4 秒内读取至多 4 KiB HTTPS 响应。启动成功返回 `true`，失败返回 `nil, err`。事件载荷为 `外网 IP\n国家或地区`，查询失败为空串。

新请求替换旧请求。`lookup(nil)` 取消并回收线程。先取消旧事件订阅，避免接收已入队的旧结果。

[随包模块](index.md) · [资源和网速示例](../examples/plugins.md)
