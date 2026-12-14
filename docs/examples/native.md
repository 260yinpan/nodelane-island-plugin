# 编译原生示例

在 x64 Native Tools 命令提示符中执行。假设 `island` 与 `island-plugins` 并列检出。编译后把含 `init.lua` 和 DLL 的目录放到[开发目录](../guide/index.md)。

## Lua C 模块：计算 19 + 23

先在宿主仓库运行 `cargo build --locked -p island-script`，生成 `sdk/lib/lua51.lib`。然后进入 `island-plugins/sdk/examples/lua_c/`：

```bat
cl /nologo /W4 /LD /MD /I..\..\..\..\island\third_party\luajit\src add.c ..\..\..\..\island\sdk\lib\lua51.lib /link /out:add.dll
```

`require "add"` 调用 `luaopen_add`，得到一个 Lua 函数。Compact 应显示 `42`。运行时共用宿主的 `lua51.dll`，不要复制运行库。

## 原生线程：点击计数

在 `island-plugins/sdk/examples/native_counter/` 中运行。此例只需宿主的 `island.h`：

```bat
cl /nologo /utf-8 /W4 /LD /MD /I..\..\..\..\island\sdk\include counter.c /link /out:counter.dll
```

点「+1」观察读数变化。沿着 `init.lua` 和 `counter.c` 检查三件事：

1. `island.native_api()` 和 `island.native_handle()` 提供接口表和代次句柄。访问 ABI 2 字段前检查 `abi_version >= 2` 和 `size >= sizeof(IslandApi)`。
2. 工作线程只经 `IslandApi::post` 投递，不调用 Lua 或 FFI 回调。返回 0 只表示入队；满队列可丢弃旧事件。可靠取回结果的做法见 [HTTP 模块](../modules/http.md)。
3. `unload` 时停止并回收工作线程。若插件线程需要阻塞等待，配对调用 `busy_begin` 和 `busy_end`。

[可运行示例](index.md) · [随包模块](../modules/index.md)
