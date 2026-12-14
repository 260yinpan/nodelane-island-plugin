# 维护插件仓库

先按[开发指南](docs/guide/index.md)准备相邻宿主。根工作区只构建 `libs/`，模块使用 Lua C API，不依赖 `mlua`。只有 `qa/host` 引用宿主 crate。

## 验证

在仓库根目录运行。进入 `qa/host` 后执行第二组命令，让 Cargo 读取该目录的 LuaJIT 链接配置。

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

在 `qa/host` 用 `cargo test --locked --test <目标>` 选跑：

- [`runtime`](qa/host/tests/runtime/)：设置更新、预览、交互、FFI、原生线程与随包模块。
- [`preference_examples`](qa/host/tests/preference_examples.rs)：回放四个偏好示例的页面动作。
- [`packages`](qa/host/tests/packages.rs)：校验示例 Header、发行源码与签名包一一对应、入口逐字节一致、初装、全部 Channel 预览和卸载。
- `plugin_*`、`lib_*`、`stdlib_libs`：各插件与模块的正常行为、失败与恢复。

模块内处理异常，联测覆盖相应的错误、超时和恢复路径。新增插件验证加载、交互和卸载。

## 批量打包

将 `plugins/<id>.lua` 所需的 DLL 登记到[打包清单](scripts/pack.ps1)的 `$modules`。`sdk/examples/` 不参加批量发行。

```powershell
.\scripts\pack.ps1 -Key D:\keys\author.ed25519 -Only battery,devices,privacy,timer
.\scripts\pack.ps1 -Only bilibili,media,network,nodeseek,resources,translate,weather
```

按上一版签名身份分批打包，换签会隔离已保存的插件凭据。`-Key` 指向仓库外的 32 字节 Ed25519 原始种子，省略时使用 CLI 在 Windows 凭据管理器中的身份。省略 `-Only` 打包全部插件；`-Cli` 默认使用相邻宿主的 `target\release\island-cli.exe`。

发行内容变化时提高 `@version`。`plugins/<id>.store/` 中放入 `icon.png` 和实际运行宿主预览得到的 `expanded.png`。先把截图上传至 `https://island.nodelane.net/store/<id>/<version>/expanded.png`，更新同级 `screenshots.json` 的直链和替代文本，再打包。CLI 获取线上原图并签入摘要，`packages` 联测与本地原图核对。

用 `target/packages/` 中的新签名包替换 [plugins/packages/](plugins/packages/) 的旧包，每个 ID 只留一份。可直接导入或交给宿主 `scripts/package.ps1 -Plugins`。包与发布契约见 `island` 仓库的 `docs/design/plugin-publishing.md`。

## 文档

开发指南取本仓库 `docs/`，API 参考取宿主 `docs/plugin-api/`。两棵目录都以 `index.md` 为入口，可直接作为静态站的两个栏目。新页从同级目录页链接，文内只用相对路径引用本栏的 Markdown 和图片。源码链接放在[仓库首页](README.md)，跨仓库引用写仓库名和仓库内路径。
