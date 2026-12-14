# 划词翻译

在支持 Windows 文字选区的应用中选中文字，光标旁会出现「译」。点击后在原处展开译文，主岛保持原位。长译文用右上角的左右箭头翻页。按 Esc、点击外部或改变选区即可关闭。

## 选择翻译服务

在「插件 → 已安装 → 划词翻译」中选择服务和目标语言。源语言由服务识别，默认翻成简体中文，也可以改为英语。

| 服务 | 配置和限制 |
| --- | --- |
| Google 网页翻译 | 默认使用。无需账号或密钥。插件直接访问 Google 的非官方网页接口，可能遇到限流、接口变更或网络不可达。收到限流提示请稍后手动重试。 |
| DeepL API | 在「DeepL API 密钥」填入自己的密钥。以 `:fx` 结尾的密钥使用 Free 端点，其他密钥使用 Pro 端点。额度和费用以服务商为准。 |

插件按所选服务发送一次请求。失败不会自动重试、跟随重定向或把选区转发给另一家服务。

Google 只连接 `translate.googleapis.com`，参考社区公开的[网页端点](https://github.com/statickidz/php-google-translate-free/blob/master/src/GoogleTranslate.php)和[表单与响应格式](https://github.com/vitalets/google-translate-api/blob/master/src/index.ts)，使用前请了解 [Google 服务条款](https://policies.google.com/terms?hl=zh-CN)。DeepL 使用[官方认证方式](https://developers.deepl.com/docs/getting-started/auth)和[文本翻译接口](https://developers.deepl.com/api-reference/translate/request-translation)。

## 选区与隐私

- 出现「译」时只在本机判断选区状态。**点击后**才读取原文并通过 HTTPS 的 POST 正文发送给所选服务。请勿提交敏感文字。
- 单次最多选择 500 个 Unicode 码点，超出后会提示缩短选区，整段都不会发送。密码框和未提供可用选区的应用可能没有入口。插件不模拟复制，不读取或改写剪贴板。
- DeepL 密钥保存在本机 Windows 凭据库，配置只存槽名。Google 渠道不会读取它。插件不把原文、译文或密钥写入日志、预览或通知记录。偏好中的预览使用固定示例。
- 关闭、换选区、切换设置或卸载时取消未完成的工作，忽略迟到的结果。已经发给服务商的请求无法撤回。

## 调试

需使用 Island 0.2.0 或更高版本。按[随包模块](../modules/index.md)装配 `island/selection.dll`、`island/http.dll`、`island/json.dll` 和 `island/utf8.dll`。在插件仓库 `qa/host` 目录运行 `cargo test --locked --test plugin_translate` 即可离线回放选区、响应、取消与卸载，无需密钥。

[发行插件](plugins.md) · [HTTP 请求](../modules/http.md)
