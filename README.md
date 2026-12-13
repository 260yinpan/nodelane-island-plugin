# Island 插件开发

在 Windows 11 x64 上，写纯 Lua 插件只需编辑器、Island 和作者工具 `island-cli.exe`。宿主内置 LuaJIT。以下命令在本仓库根目录用 PowerShell 执行。

## 准备工具

- **已有二进制**：将下文的 `$island`、`$cli` 设为两个 exe 的实际路径，各自保留同目录的 `lua51.dll` 和运行库。正式宿主可直接[导入签名包](#打包和导入)；保存即重载需 Debug 或 `dev-tools` 构建。
- **从源码构建**：将 `island` 仓库放在本仓库旁边。安装 Rustup（MSVC）、Visual Studio x64 C++ 工具和 Windows SDK，执行：

```powershell
Push-Location ..\island
git submodule update --init -- third_party/luajit
cargo build --locked -p island --bins
Pop-Location
$island = '..\island\target\debug\island.exe'
$cli = '..\island\target\debug\island-cli.exe'
```

用 LuaLS 时，将 `sdk/lua` 和宿主的 `sdk/lua` 加入 `Lua.workspace.library`，运行时选 `LuaJIT`。完整 API、类型和 C ABI 分别见宿主的 `docs/PLUGIN_API.md`、`sdk/lua/island.d.lua`、`sdk/include/island.h`。

## 写第一个插件

新建 `dev\my-status.lua`，保存为 UTF-8：

```lua
--[[
==IslandPlugin==
@id my-status
@name 我的状态
@version 0.1.0
@api 1
==/IslandPlugin==
==Settings==
[message]
type = "text"
label = "显示文字"
default = "就绪"
==/Settings==
]]
local ui = island.ui
island.activity {
  view = function()
    return { compact = { trailing = ui.text(island.settings.message) } }
  end,
}
```

先从托盘退出已运行的 Island，再用开发构建监听**入口的父目录**：

```powershell
& $island --dev-plugins .\dev
```

Compact 应显示「就绪」。打开「Island 插件与偏好 → 插件 → 已安装 → 我的状态」，修改「显示文字」即可看到变化。编辑 `view` 并保存可验证热重载。没看到变化时，先看插件详情的诊断：同 ID 已安装的包优先于开发源码，设置覆盖也优先于 Header 默认值。

文件首个块注释中的四个 `@` 字段必填。发布 ID 用 1–64 位小写字母或数字，词间可加单个连字符，`host` 保留。版本用三段非负整数。示例使用默认常驻 Channel；需要交互时，看[番茄钟](sdk/examples/pomodoro.lua)如何用 `act:set` 更新状态、用 `act:finish()` 结束 Activity，再用 `island.alert` 提醒。

## 打包和导入

```powershell
New-Item -ItemType Directory -Force .\target | Out-Null
$package = '.\target\my-status-0.1.0.island'
& $cli pack .\dev\my-status.lua --output $package
if ($LASTEXITCODE) { throw '打包失败' }
& $cli verify $package
if ($LASTEXITCODE) { throw '校验失败' }
```

首次签名由 CLI 自动生成密钥，保存在 Windows 凭据管理器，无需登录。`verify` 成功应输出 `my-status-0.1.0.island`，它不执行代码。`pack` 不覆盖已有文件，更新时提高 `@version` 并换用新文件名。

从托盘退出正在调试的实例，执行 `& $island` 无参数启动同一宿主。在「插件 → 已安装 → 导入 .island…」选择 `$package`、核对详情并确认。新装立即启用，卸载后保留设置。

带资源或 DLL 时，将单文件入口移到 `dev\my-status\init.lua`，把 `pack` 的输入改为 `.\dev\my-status`。输出文件和密钥放在打包目录之外。

要发布时，先 `& $cli login --source $source`，再 `& $cli publish $package --source $source`；`$source` 是有发布权限的 NuGet V3 服务索引 URL。发布规则见宿主 `docs/design/plugin-publishing.md`。

## 开发仓库里的插件

- [插件与依赖表](docs/plugins.md)：五个插件的源码、原生模块和预打包文件对应关系。
- [原生模块](docs/native-modules.md)：按需编译、装配 DLL 和订阅系统事件。
- [SDK 示例](docs/examples.md)：从 Lua 交互、偏好页到 FFI、Lua C 模块及原生线程。

批量打包使用 [scripts/pack.ps1](scripts/pack.ps1) 的 `$modules` 清单，`-Key` 指向仓库外的 32 字节 Ed25519 原始种子。省略 `-Cli` 时查找相邻宿主的 `target\release\island-cli.exe`。

```powershell
.\scripts\pack.ps1 -Cli $cli -Key D:\keys\author.ed25519
```

脚本写入 `target/packages/`。提交发行改动时，将已升版的包替换到 [plugins/packages/](plugins/packages/)，每个 ID 仅留一份。这里的包可单独导入，或作为宿主 `scripts/package.ps1 -Plugins` 的输入。

## 验证

根工作区只构建原生模块。`qa/host` 使用相邻宿主的运行时及 SDK，须先完成[源码准备](#准备工具)，再进入测试目录让 Cargo 读取 LuaJIT 链接配置：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
Push-Location qa\host
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --locked
Pop-Location
```

迭代时可在 `qa\host` 只跑 `cargo test --locked --test plugin_media` 等单项。`--test packages` 逐字节比对签名包内的 `init.lua` 与对应的 Lua 源码，并验证初装、预览及卸载；新增随仓库交付的插件需同步[这项联测](qa/host/tests/packages.rs)和打包清单。
