# Island 插件开发

在 Windows 11 x64 上，写纯 Lua 插件只需编辑器、Island 和作者工具 `island-cli.exe`。以下命令在本仓库根目录用 PowerShell 执行。

**[插件开发契约](docs/contracts.md)**：Header 写 `@api 1`，宿主提供 LuaJIT、`island`、`island.presentation` 和 `island.forms`。原生桥接使用 ABI 2。按需查阅[可运行示例](docs/examples.md)、[随包模块](docs/native-modules.md)和[发行插件](docs/plugins.md)。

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

用 LuaLS 打开本仓库根目录，[`.luarc.json`](.luarc.json) 已配置 `LuaJIT`、宿主 `../island/sdk/lua` 和本仓库的 `sdk/lua`。宿主在其他位置时，把前一个库路径改为对应 SDK 的实际路径。

## 写第一个插件

复制[我的状态](sdk/examples/my-status.lua)，用 UTF-8 编辑。先从托盘退出已运行的 Island，再用开发构建监听**入口的父目录**：

```powershell
New-Item -ItemType Directory -Force .\dev | Out-Null
if (!(Test-Path .\dev\my-status.lua)) { Copy-Item .\sdk\examples\my-status.lua .\dev\ }
& $island --dev-plugins .\dev
```

Compact 应显示「就绪」。打开「Island 插件与偏好 → 插件 → 已安装 → 我的状态」，在「设置」中把「显示文字」改为「忙碌」。切到「渠道与诊断」，确认「当前状态」的预览和桌面读数一致。编辑 `view` 并保存可验证热重载。

没看到变化时，先看插件详情的诊断：同 ID 已安装的包优先于开发源码，设置覆盖也优先于 Header 默认值。

要加交互和完成提醒，看[番茄钟](sdk/examples/pomodoro.lua)；要编辑账号、授权或规则，从[偏好页示例](docs/examples.md#偏好页示例)开始。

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

从托盘退出正在调试的实例，执行 `& $island` 无参数启动同一宿主。在「插件 → 已安装 → 导入插件包」选择 `$package`、核对详情并确认。新装立即启用，卸载后保留设置。

带资源或 DLL 时，将单文件入口移到 `dev\my-status\init.lua`，把 `pack` 的输入改为 `.\dev\my-status`。输出文件和密钥放在打包目录之外。

要发布时，先 `& $cli login --source $source`，再 `& $cli publish $package --source $source`；`$source` 是有发布权限的 NuGet V3 服务索引 URL。发布规则见宿主 `docs/design/plugin-publishing.md`。

## 开发仓库里的插件

带 DLL 的插件先查[依赖表](docs/plugins.md#模块随包交付)，再[装配调试目录](docs/native-modules.md#调试带模块的插件)。批量打包使用 [scripts/pack.ps1](scripts/pack.ps1) 的 `$modules` 清单，`-Key` 指向仓库外的 32 字节 Ed25519 原始种子。省略 `-Cli` 时查找相邻宿主的 `target\release\island-cli.exe`。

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

在 `qa\host` 迭代时，可用 `cargo test --locked --test <目标>` 选跑：

| 目标 | 验证内容 |
|---|---|
| [`runtime`](qa/host/tests/runtime/) | 快速上手的设置更新和预览、交互、FFI、原生线程和随包模块 |
| [`preference_examples`](qa/host/tests/preference_examples.rs) | 在真实会话中回放四类偏好页的输入与动作 |
| [`packages`](qa/host/tests/packages.rs) | 所有示例的 Header 与发布 ID、版本；发行源码和签名包一一对应，逐字节比对入口，验证初装、每个 Channel 的预览及卸载 |
| `plugin_media` 等 `plugin_*`、`lib_*`、`stdlib_libs` | 具体插件与模块的正常行为、失败和恢复 |
