# 划词翻译

在支持 Windows 文字选区的应用中选中文字，光标旁会出现「译」。点击后在原处展开，主岛保持原位。按 Esc、点击外部或改变选区即可关闭。

## 阅读和操作

- 短句上方显示原文，下方显示译文。点击左侧「原文」或「译文」可切换完整正文。长文按实际字宽换行，用滚轮或上下拖动阅读，切换后保留各自的阅读位置。
- 右上角的「中」或「英」表示当前目标语言。点击后取消未完成的工作，改用另一种目标语言从头翻译这份选区，仅在本次展开中生效。已提交的内容可能再次产生费用。
- 长文按顺序分段处理。第一段译好即可阅读，后续段落追加在末尾。处理中显示已译段数，全部结束后才可点击复制按钮。即使当前显示原文，复制的也是完整译文。
- 出错时保留已完成的段落。选区仍有效时，点击右侧的重试按钮从失败段继续。遇到限流请稍后再试。

## 选择翻译服务

在「插件 → 已安装 → 划词翻译」中选择服务和目标语言。源语言由服务识别，默认翻成简体中文，也可以改为英语。

| 服务 | 配置和限制 |
| --- | --- |
| Google 网页翻译 | 默认使用。无需账号或密钥。插件直接访问 Google 的非官方网页接口，可能遇到限流、接口变更或网络不可达。收到限流提示请稍后手动重试。 |
| DeepL API | 在「DeepL API 密钥」填入自己的密钥。以 `:fx` 结尾的密钥使用 Free 端点，其他密钥使用 Pro 端点。额度和费用以服务商为准。 |

插件一次只向所选服务发送一段，收到成功回复后才读取下一段。失败不会自动重试、跟随重定向或把选区转发给另一家服务。

Google 只连接 `translate.googleapis.com`，参考社区公开的[网页端点](https://github.com/statickidz/php-google-translate-free/blob/master/src/GoogleTranslate.php)和[表单与响应格式](https://github.com/vitalets/google-translate-api/blob/master/src/index.ts)，使用前请了解 [Google 服务条款](https://policies.google.com/terms?hl=zh-CN)。DeepL 使用[官方认证方式](https://developers.deepl.com/docs/getting-started/auth)和[文本翻译接口](https://developers.deepl.com/api-reference/translate/request-translation)。

## 选区与隐私

- 出现「译」时只在本机判断选区状态。**点击后**才读取原文并通过 HTTPS 的 POST 正文发送给所选服务。请勿提交敏感文字。
- 不限制选区总字数。每次通过[文本选区模块](../modules/selection.md)读取至多 4096 个 UTF-16 码元，优先沿段落和句子拆分。单次回复须符合 [JSON 解码限制](../modules/http.md)，服务端异常时将显示错误。密码框和未提供可用选区的应用可能没有入口。
- 不模拟复制，也不读取剪贴板。只有主动点击复制按钮才会写入当前完整译文，历史记录与云同步取决于 Windows 设置。若剪贴板正忙，译文仍可阅读，可稍后再次点击复制。
- DeepL 密钥保存在本机 Windows 凭据库，配置只存槽名。Google 渠道不会读取它。插件不把原文、译文或密钥写入日志、预览或通知记录。偏好中的预览使用固定示例。
- 关闭、换选区、切换设置或卸载时取消未完成的工作，忽略迟到的结果。已经发给服务商的请求无法撤回。

## 调试

需使用 Island 0.3.0 或更高版本。按[随包模块](../modules/index.md)装配 `island/selection.dll`、`island/clipboard.dll`、`island/http.dll`、`island/json.dll` 和 `island/utf8.dll`。在插件仓库 `qa/host` 目录运行 `cargo test --locked --test plugin_translate` 可离线回放分段选区、响应、切换语言、续译、复制、取消和卸载。用例使用合成数据与内存剪贴板，无需密钥。

[发行插件](plugins.md) · [HTTP 请求](../modules/http.md)
