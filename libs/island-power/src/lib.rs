//! 读取 Windows 电源快照并订阅状态变化的 LuaJIT 原生模块。

// The windows interface/implement macros refer to the bindings by this crate name.
extern crate self as windows_core;
use windows::core::*;

mod lua;
mod status;
mod watch;
