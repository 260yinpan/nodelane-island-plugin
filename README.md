# NodeLane Island 插件

**[开发指南](docs/index.md)** · [运行第一个插件](docs/guide/index.md) · [示例](docs/examples/index.md) · [随包模块](docs/modules/index.md)

Windows 11 x64，使用宿主内置的 LuaJIT。新插件可从 [my-status.lua](sdk/examples/my-status.lua) 开始。

## 查接口

- [插件开发契约](docs/guide/api.md)：哪些能力由宿主提供，哪些需要随包交付。
- 宿主 API 参考：在 `island` 仓库打开 `docs/plugin-api/index.md`，查 Header、桌面 View、偏好和原生 ABI。
- [LuaLS 配置](.luarc.json) 同时加载本仓库的[模块声明](sdk/lua/island/) 和并列 `island` 仓库的 `sdk/lua/`。

[维护仓库](CONTRIBUTING.md) · [示例源码](sdk/examples/) · [发行源码](plugins/) · [模块源码](libs/)
