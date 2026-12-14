//! 仅在插件明确要求复制时写入 Unicode 纯文本。

#[allow(dead_code, reason = "复用 Lua 5.1 参数、结果和宿主 ABI 校验")]
#[path = "../../island-http/src/lua.rs"]
mod lua;

use lua::{BusyGuard, Lua, STRING};
use std::ffi::c_int;
use windows::{
    Win32::{
        Foundation::HANDLE,
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{
                GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalFlags, GlobalLock, GlobalUnlock,
            },
            Ole::CF_UNICODETEXT,
        },
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
    },
    core::{Owned, w},
};

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_tolstring(l: Lua, i: c_int, len: *mut usize) -> *const u8;
    fn lua_pushboolean(l: Lua, value: c_int);
}

type Result = std::result::Result<(), &'static str>;

fn unicode_text(text: &str) -> impl Iterator<Item = u16> + Clone + '_ {
    const CR: u16 = b'\r' as u16;
    const LF: u16 = b'\n' as u16;
    let mut after_cr = false;
    text.encode_utf16()
        .flat_map(move |unit| {
            let pair = match unit {
                LF if after_cr => [None, None],
                CR | LF => [Some(CR), Some(LF)],
                _ => [Some(unit), None],
            };
            after_cr = unit == CR;
            pair.into_iter().flatten()
        })
        .chain([0])
}

fn transfer(bytes: &[u8], publish: impl FnOnce(HANDLE) -> Result) -> Result {
    if bytes.is_empty() || bytes.contains(&0) {
        return Err("invalid");
    }
    let wide = unicode_text(std::str::from_utf8(bytes).map_err(|_| "invalid")?);
    let len = wide.clone().count();
    let size = len
        .checked_mul(size_of::<u16>())
        .filter(|size| *size <= isize::MAX as usize)
        .ok_or("unavailable")?;
    // SAFETY: 打开剪贴板前完成分配、拷贝和解锁；失败时由 Owned 释放本次分配。
    let memory = unsafe {
        let block = Owned::new(
            GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, size).map_err(|_| "unavailable")?,
        );
        let dest = GlobalLock(*block).cast::<u16>();
        if dest.is_null() {
            return Err("unavailable");
        }
        for (out, unit) in std::slice::from_raw_parts_mut(dest, len)
            .iter_mut()
            .zip(wide)
        {
            *out = unit;
        }
        // GlobalUnlock 解除最后一把锁时也返回零，检查实际锁计数。
        let _ = GlobalUnlock(*block);
        if GlobalFlags(*block) & 0xff != 0 {
            return Err("unavailable");
        }
        block
    };
    publish(HANDLE(memory.0))?;
    std::mem::forget(memory);
    Ok(())
}

fn publish(data: HANDLE) -> Result {
    // SAFETY: 当前线程独占临时消息窗口。成功打开后始终关闭，只有写入成功才移交内存。
    unsafe {
        let owner = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            None,
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .map_err(|_| "unavailable")?;
        let result = if OpenClipboard(Some(owner)).is_ok() {
            let written = EmptyClipboard()
                .and_then(|_| SetClipboardData(CF_UNICODETEXT.0.into(), Some(data)));
            let _ = CloseClipboard();
            written.map(|_| ()).map_err(|_| "unavailable")
        } else {
            Err("busy")
        };
        let _ = DestroyWindow(owner);
        result
    }
}

fn write_to(lua: Lua, publish: impl FnOnce(HANDLE) -> Result) -> c_int {
    if lua.kind(1) != STRING {
        return lua.failure("invalid");
    }
    let mut len = 0;
    // SAFETY: 本帧参数始终留在 Lua 栈上，直接借用字节，避免长文本再分配一份副本。
    let bytes = unsafe { std::slice::from_raw_parts(lua_tolstring(lua, 1, &mut len), len) };
    if let Err(err) = transfer(bytes, |data| {
        let _busy = BusyGuard::enter(lua);
        publish(data)
    }) {
        return lua.failure(err);
    }
    // SAFETY: Lua C 回调栈保留一个布尔返回值的位置。
    unsafe { lua_pushboolean(lua, 1) };
    1
}

extern "C-unwind" fn write(lua: Lua) -> c_int {
    write_to(lua, publish)
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_clipboard(lua: Lua) -> c_int {
    lua.module(&[(c"write", write)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::Memory::GlobalSize;

    fn receive(data: HGLOBAL) -> Option<String> {
        // SAFETY: 合成接收方只接管本次成功移交的全局内存，按实际分配大小读回并释放。
        unsafe {
            let block = Owned::new(data);
            let max = GlobalSize(*block) / size_of::<u16>();
            let src = GlobalLock(*block).cast::<u16>();
            if src.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(src, max);
            let text = units
                .iter()
                .position(|&u| u == 0)
                .and_then(|len| String::from_utf16(&units[..len]).ok());
            let _ = GlobalUnlock(*block);
            text
        }
    }

    extern "C-unwind" fn capture(lua: Lua) -> c_int {
        let mut accepted = None;
        let count = write_to(lua, |handle| {
            if lua.kind(2) > 0 {
                return Err("busy");
            }
            accepted = Some(HGLOBAL(handle.0));
            Ok(())
        });
        if let Some(data) = accepted {
            let Some(text) = receive(data) else {
                return lua.failure("unavailable");
            };
            lua.push_bytes(text.as_bytes());
            return count + 1;
        }
        count
    }

    #[unsafe(no_mangle)]
    extern "C-unwind" fn luaopen_island_clipboard_fixture(lua: Lua) -> c_int {
        lua.module(&[(c"write", capture)])
    }
}
