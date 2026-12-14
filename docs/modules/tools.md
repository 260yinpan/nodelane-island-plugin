# 文本与进程

## `island.utf8`

随包文件：`island/utf8.dll`。LuaJIT 没有内置 `utf8`，该模块提供 Lua 5.3 的 `charpattern`、`char`、`codes`、`codepoint`、`len` 和 `offset`。

位置按字节从 1 开始，负数从末尾倒数。区间按字符的起始字节选取。`len` 遇到非法编码返回 `nil` 和首个出错字节的位置。

## `island.clipboard`

随包文件为 `island/clipboard.dll`。模块只提供写入。仅在用户点击复制时调用 `require("island.clipboard").write(text)`。成功返回 `true`，写入完整的 Unicode 纯文本，换行统一为 CRLF。Windows 的剪贴板历史和同步设置可能影响复制后的内容。

失败返回 `nil, err`。空串、非法 UTF-8 或内嵌 NUL 返回 `invalid`。剪贴板被占用时立即返回 `busy`。内存不足或系统写入失败返回 `unavailable`。模块在打开剪贴板前准备好全部内容，不做截断。Windows 清空后若写入失败，旧内容可能已丢失。

## `island.process`

随包文件：`island/process.dll`。两个调用均不创建控制台。

```lua
local process = require "island.process"
local result, err = process.run({ "whoami.exe" }, { timeout_ms = 3000 })
```

- `run(cmd, opts?)` 等待完成，返回 `{ ok, code, stdout, stderr }`。退出码为 0 时 `ok` 为真，输出保留原始字节。默认超时 10000 ms，超时终止本次调用的进程树并返回 `nil, "timeout"`。启动或 I/O 失败返回 `nil, err`。
- `spawn(cmd, opts?)` 创建进程后立即返回 `{ pid = ... }`，失败返回 `nil, err`。

`cmd` 用 `{ prog, arg1, ... }` 逐项传原样参数；字符串按 Windows 命令行解析。使用 shell 内置命令时显式调用 `cmd.exe`。

两者都接受工作目录 `cwd`、覆盖继承环境的 `env` 和字节串 `stdin`。只有 `run` 接受 `timeout_ms`。`run` 与同步 HTTP 请求在等待时配对调用 ABI 2 的 `busy_begin` 和 `busy_end`。

[随包模块](index.md)
