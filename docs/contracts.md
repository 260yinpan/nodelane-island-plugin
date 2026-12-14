# 插件开发契约

目标环境为 Windows 11 x64、LuaJIT 2.1（Lua 5.1 语义）。入口写 **`@api 1`**。只有通过 `IslandApi` 调用宿主的原生模块才需要检查 **ABI 2**。`@version` 是插件自己的发行版本，`@min_host` 是可选的最低宿主版本。

## 以哪里为准

下表的宿主链接按 `island` 和 `island-plugins` 并列检出。开发中多个宿主构建可能同为 `0.1.0`，请用目标构建对应的 SDK 和运行时做联测。

| 要做的事 | 公开入口与依据 | 谁提供 |
|---|---|---|
| 声明入口、Settings 和 Channel | [Header](../../island/docs/PLUGIN_API.md#header) 与[生命周期](../../island/docs/PLUGIN_API.md#生命周期) | 插件声明，宿主在启动 VM 前解析 |
| 订阅事件、发布内容、编辑偏好、读写凭据 | 全局 `island`；[行为说明](../../island/docs/PLUGIN_API.md#内核-api) · [LuaLS 签名](../../island/sdk/lua/island.d.lua) | 宿主 |
| 组合 Activity 和 Alert | `island.ui` 或 `require "island.presentation"`；[构造器与令牌](../../island/sdk/lua/island/presentation.lua) · [呈现规范](../../island/docs/design/plugin-presentation.md) | 宿主 |
| 组合表单、授权、规则和设备 | `island.prefs` 或 `require "island.forms"`；[表单签名](../../island/sdk/lua/island/forms.lua) · [示例](examples.md#偏好页示例) | 宿主 |
| 请求网络、调用进程、读取系统状态 | [原生模块 API](native-modules.md) · [各模块 LuaLS 声明](../sdk/lua/island/) | 插件自带所需 DLL |
| 原生线程投递事件 | [`island.h`](../../island/sdk/include/island.h) · [调用约束](../../island/docs/PLUGIN_API.md#调用-c--c) | 按宿主头文件编译 |
| 签名、校验、发布 | `island-cli` 与[包契约](../../island/docs/design/plugin-publishing.md) | 作者工具 |

`island.` 前缀不表示内置。例如 `island.forms` 无需复制文件，`island.http` 则需要包内的 `island/http.dll`。`sdk/lua` 用于编辑器索引，不能代替运行时依赖。仅 `qa/host` 可引用宿主 crate；插件不依赖 Rust 快照类型、GPUI 对象、表单子模块或 SDK 生成的动作名。

## 入口与运行

1. 从[我的状态](../sdk/examples/my-status.lua)开始。开发入口为单个 `.lua` 或目录中的 `init.lua`，带资源、辅助 Lua 或 DLL 时选目录。首个块注释中填写 `@id`、`@name`、`@version`、`@api`。发布 ID 共 1–64 个字符，用小写字母和数字，词间可加单个连字符，避开 `host` 和 Windows 保留名；版本用规范十进制三段整数。
2. `==Channels==` 用 TOML 声明默认策略。持续状态用 `island.activity`（`resident`），一次变化用 `island.alert`（`level`）。省略声明时分别使用 `default`、`alert`。用户覆盖与仲裁交给宿主。Activity 用 `act:set` 浅合并、`:finish()` 结束；Alert 用 `:update()` 更新、`:dismiss()` 撤回。Alert 必须同时提供 Compact 和 Expanded 内容。
3. 每代有独立 VM 和插件线程。事件回调更新状态，`view` 只构建 View；同一对象和操作保留 Key，切换对象或操作时换 Key。动效由宿主驱动。用 `island.preview(fn)` 注册可选的预览，宿主可在偏好页挂载前调用 `fn`。从请求入队起限时 300 ms，复用业务 View，不发请求、不执行动作。未实现的 Channel 返回 `nil`。
4. 监听 `island.on("settings", fn)` 时，在当前代应用新值；没有监听器时，设置变更触发重载。`unload` 时撤销订阅、计时器与请求，停止并回收自建线程。旧代句柄不得沿用。

## 偏好与数据

所有持久化的 Settings 键都要在 Header 的 `==Settings==` 中声明 `type`、`label`、`default`。宿主校验并合并覆盖值，插件读 `island.settings`，不要自行改写 `config.toml`。

| 需求 | 选择 | 写入时机 |
|---|---|---|
| 简单设置、停用时也可配置 | [第一层](../../island/docs/PLUGIN_API.md#第一层偏好契约)：`toggle`、`number`、`slider`、`select`、`color`、`text`、`tags`、`secret_ref` | 宿主托管；运行时页面可用 `p.setting`、`p.settings_section` 复用 |
| 实时状态、设备控制 | `f.bind`、`f.devices` | `on_change` 交给插件处理；需要持久化时用 `ctx.config.set/reset` |
| 一次保存多项 | 独立的 `f.form`、`f.wizard` 绑定 `custom` 表 | 草稿显式保存，取消和测试连接不写入 |
| 实体列表、规则组 | `f.entities`、`f.rules` 绑定 `custom` 数组 | 新建和编辑用草稿；开关、重排、删除直接提交，删除后 5 秒内可撤销 |
| 需要自定义交互 | [第二层](../../island/docs/PLUGIN_API.md#第二层偏好契约)：`island.preferences` 注册 `mount(ctx)`，由它返回会话声明，`p.page` 组合业务页面 | `session:set` 只刷新临时状态，`ctx.config.commit` 提交设置与凭据 |

这里 `p = island.prefs`，`f = require "island.forms"`。常规页面用 `mount = f.page { tabs = ... }`。字段键和实体 ID 要稳定且在各自作用域唯一；`custom` 表递归继承默认值，数组整体替换。手写动作时，同名动作可跨重建，内联动作只对当前快照有效。详见[偏好表单 SDK](../../island/docs/PLUGIN_API.md#偏好表单-sdk)。

- **凭据**：简单设置用 `secret_ref`，草稿用 `f.secret`，实际字节存入 `island.secrets` 对应的本机凭据槽。设置只存槽引用；`f.secret` 显式清除后为 `false`。明文不得进入快照、日志、错误或预览。凭据按 `@id` 和来源隔离，开发时看入口绝对路径，安装后看签名公钥指纹。
- **异步**：`source`、`test`、`authorization.start` 异步执行时返回取消函数。手写会话在 `close` 中取消，回执先核对请求身份与 `session:is_open()`。网络请求见[测试连接](examples.md#在偏好页测试连接)，3xx 由插件检查目标后处理。

## 原生模块与发行

- Lua C 模块导出 `luaopen_*`，用 x64、`/MD` 和宿主生成的 `sdk/lib/lua51.lib`，运行时共用宿主的 `lua51.dll`。FFI 加载随包 DLL 用 `ffi.load(island.native("路径"))`。按相对路径打包所需 DLL 和依赖，不附带 Lua 运行库。
- 通过 `island.native_api()` 和 `island.native_handle()` 传入接口表和代次句柄。原生端先[检查版本和表长](../sdk/examples/native_counter/counter.c)：`abi_version >= 2` 且 `size >= sizeof(IslandApi)`。插件线程阻塞等待时配对调用 `busy_begin` / `busy_end`。
- 工作线程只经 `IslandApi::post` 投递，不调用 Lua 或 FFI 回调。插件线程用 `island.on(event, fn)` 订阅，见[原生计数器](../sdk/examples/native_counter/init.lua)。`post` 返回 0 只表示已入队，队列满时可能丢弃旧事件。需要可靠取回结果时，参考 [HTTP 模块](native-modules.md#文本网络和进程)保留结果、用事件唤醒的做法。
- [单包](../README.md#打包和导入)从入口生成并验签。仓库发行源码放在 `plugins/<id>.lua`，依赖登记到[批量打包清单](../scripts/pack.ps1)。发行内容变化时提高 `@version`，重新签名并替换旧包。`sdk/examples` 是独立开发示例，不参加批量发行。
