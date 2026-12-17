# Cloudline：收起状态下的网易云同步歌词

基于本仓库 `plugins/media.lua` 的独立 SDK 示例（Windows x64，LuaJIT）。保留 `media` 插件及其发布包，建议调试时只启用一个播放活动，避免重复显示。

收起时左侧显示封面，歌词使用固定字高。每句只按整句宽度确定视窗，超宽部分水平移动。展开时可看歌词与封面配色。逐字歌词只用于校时：文本相同、时间相近且匹配唯一时才向后调整，不跨下一句；缺少逐字数据时保留 LRC。启动和重缓冲期间冻结便携版时钟。

## 本地运行

1. 参照仓库开发指南准备宿主和模块。将本仓库编译的 x64 `media.dll`、`json.dll` 放入 `src/island/`，将 `plugins/media.store/` 下的 `icon.png`、`coast.jpg` 和 `NOTICE.txt` 复制到 `src/media.store/`。在临时工作目录打包 `src`，输出和签名密钥放在目录之外。
2. 可选：在启动宿主的进程环境中把 `ISLAND_CLOUDMUSIC_DIR` 设为本机含 `cloudmusic.exe` 的可信目录，使用绝对盘符路径。未设置时不会读取便携版日志。该适配依赖客户端事件格式，其他版本可能不兼容。
3. 可选：在 Windows 上用 PowerShell 运行 `controls/build.ps1`，它会先运行离线检查。将生成的 `CloudControls.exe` 放在 `src/init.lua` 同级。辅助程序只针对指定目录的进程，依赖客户端原生无障碍按钮；爱心只转交操作，不推断收藏状态。
4. 在宿主中单独开启联网歌词。便携版从指定目录下的 `NetEase\CloudMusic\cloudmusic.elog` 增量提取播放事件，向网易云请求对应歌曲编号的歌词。启用封面主题时还会获取封面缩略图。不要提交日志、签名文件或个人配置。

## 验证

在此目录下使用 Windows x64 LuaJIT，分别在独立进程运行 `luajit tests/clock-test.lua`、`luajit tests/timing-test.lua`、`luajit tests/font-test.lua`、`luajit tests/canvas-bench.lua` 和 `luajit tests/integration-test.lua`。这些测试使用模拟事件，不操作真实收藏或切歌。完整宿主加载、交互与卸载仍需另行验证。
