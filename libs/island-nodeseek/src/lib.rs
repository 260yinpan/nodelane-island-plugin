//! NodeSeek 只在用户授权时使用专用浏览器，Lua 只接收归一后的业务内容。

mod avatar;
mod browser;
#[allow(dead_code, reason = "复用现有模块的 Lua 5.1 绑定和 ABI 2 校验")]
#[path = "../../lua.rs"]
mod lua;
mod session;
mod site;
mod transport;

use browser::Worker;
use lua::{BusyGuard, Function, Lua};
use std::ffi::{CStr, c_char, c_int, c_void};
use windows::{
    Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    core::{HSTRING, w},
};

const READY: &CStr = c"island.nodeseek.ready";
const CLOSED: &CStr = c"island.nodeseek.closed";
const TYPE: &CStr = c"island.nodeseek.worker";
type Slot = Option<Worker>;
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_pushvalue(l: Lua, index: c_int);
    fn luaL_loadbuffer(l: Lua, data: *const u8, len: usize, name: *const c_char) -> c_int;
    fn lua_call(l: Lua, args: c_int, results: c_int);
}

fn with_worker<T>(lua: Lua, f: impl FnOnce(&mut Slot) -> T) -> T {
    // SAFETY: 当前 VM 独占已验证的 userdata，闭包内不回调 Lua，不把借用传至工作线程。
    unsafe { f(&mut *luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>()) }
}

extern "C-unwind" fn start(lua: Lua) -> c_int {
    let Some((post, handle)) = lua
        .host()
        .and_then(|(api, handle)| Some((api.post?, handle)))
    else {
        return lua.failure("unavailable");
    };
    let Ok(profile) = lua.text(1) else {
        return lua.failure("invalid");
    };
    if !session::valid(&profile) {
        return lua.failure("invalid");
    }
    // SAFETY: VM 以八字节对齐分配完整 userdata，先安装终结器以覆盖加载失败与卸载。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        if luaL_newmetatable(lua, TYPE.as_ptr()) != 0 {
            lua_pushcclosure(lua, finalize, 0);
            lua.set(c"__gc");
        }
        lua_setmetatable(lua, -2);
        slot
    };
    let worker = {
        let _busy = BusyGuard::enter(lua);
        Worker::start(profile, move |event: &'static CStr| {
            post(handle, event.as_ptr(), std::ptr::null(), 0);
        })
    };
    if worker.is_none() {
        return lua.failure("unavailable");
    }
    // SAFETY: 原先的 userdata 仍在栈顶，并且其初值为 None。
    unsafe { slot.write(worker) };
    1
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    if let Some(worker) = with_worker(lua, Option::take) {
        worker.stop();
    }
    0
}

extern "C-unwind" fn close(lua: Lua) -> c_int {
    let _busy = BusyGuard::enter(lua);
    finalize(lua)
}

extern "C-unwind" fn open(lua: Lua) -> c_int {
    let Ok(kind) = lua.text(2) else {
        return lua.failure("invalid");
    };
    let name = match kind.as_str() {
        "login" | "post" => &kind,
        "verify" => "profile",
        "message" => "message_open",
        "at" => "at_open",
        "reply" => "reply_open",
        _ => return lua.failure("invalid"),
    };
    let arg = |index| {
        if lua.kind(index) <= 0 {
            Ok(None)
        } else {
            lua.text(index).map(Some)
        }
    };
    let (Ok(id), Ok(floor)) = (arg(3), arg(4)) else {
        return lua.failure("invalid");
    };
    let Some(url) = site::url(name, id.as_deref(), floor.as_deref()) else {
        return lua.failure("invalid");
    };
    if matches!(kind.as_str(), "login" | "verify") {
        if !with_worker(lua, |w| w.as_ref().is_some_and(|w| w.open(url))) {
            return lua.failure("unavailable");
        }
    } else {
        let _busy = BusyGuard::enter(lua);
        // SAFETY: 仅把经过站内路径及编号校验的 HTTPS 地址交给系统，不附带授权信息。
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &HSTRING::from(url),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if result.0 as isize <= 32 {
            return lua.failure("unavailable");
        }
    }
    lua.push_integer(1);
    1
}

extern "C-unwind" fn authorization(lua: Lua) -> c_int {
    let Some(status) = with_worker(lua, |w| w.as_ref().and_then(Worker::authorization)) else {
        return 0;
    };
    lua.push_bytes(status.as_bytes());
    1
}

extern "C-unwind" fn retry_after(lua: Lua) -> c_int {
    let Some(delay) = lua
        .text(1)
        .ok()
        .and_then(|header| transport::retry_after(&header))
    else {
        return 0;
    };
    lua.push_integer(delay.min(isize::MAX as u64) as isize);
    1
}

extern "C-unwind" fn request(lua: Lua) -> c_int {
    let Ok(kind) = lua.text(2) else {
        return lua.failure("invalid");
    };
    if kind != "logout" && !site::request_kind(&kind) {
        return lua.failure("invalid");
    }
    if !with_worker(lua, |w| w.as_mut().is_some_and(|w| w.request(kind))) {
        return lua.failure("unavailable");
    }
    lua.push_integer(1);
    1
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    match with_worker(lua, |w| w.as_ref().and_then(Worker::poll)) {
        Some(Ok(body)) => {
            lua.push_bytes(body.as_bytes());
            1
        }
        Some(Err((error, delay))) => {
            let count = lua.failure(error);
            if let Some(ms) = delay {
                lua.push_integer(ms.min(isize::MAX as u64) as isize);
                return count + 1;
            }
            count
        }
        None => 0,
    }
}

extern "C-unwind" fn abort(lua: Lua) -> c_int {
    with_worker(lua, |w| {
        if let Some(w) = w {
            w.abort()
        }
    });
    0
}

extern "C-unwind" fn avatar_png(lua: Lua) -> c_int {
    let Some(png) = lua.bytes(1).ok().and_then(|svg| avatar::png(&svg)) else {
        return lua.failure("invalid");
    };
    lua.push_bytes(&png);
    1
}

extern "C-unwind" fn post_uid(lua: Lua) -> c_int {
    let (Ok(html), Ok(post), Ok(actor)) = (lua.text(1), lua.text(2), lua.text(3)) else {
        return lua.failure("invalid");
    };
    let Some(uid) = site::post_uid(&html, &post, &actor) else {
        return lua.failure("invalid");
    };
    lua.push_bytes(uid.as_bytes());
    1
}

extern "C-unwind" fn posts(lua: Lua) -> c_int {
    let Ok(body) = lua.bytes(1) else {
        return lua.failure("invalid");
    };
    match site::parse("posts", &body) {
        Ok(value) => {
            lua.push_bytes(value.to_string().as_bytes());
            1
        }
        Err(_) => lua.failure("invalid"),
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_nodeseek(lua: Lua) -> c_int {
    const SCRIPT: &[u8] = include_bytes!("nodeseek.lua");
    lua.module(&[
        (c"start", start),
        (c"open", open),
        (c"authorization", authorization),
        (c"retry_after", retry_after),
        (c"request", request),
        (c"poll", poll),
        (c"abort", abort),
        (c"avatar_png", avatar_png),
        (c"post_uid", post_uid),
        (c"posts", posts),
        (c"close", close),
    ]);
    // SAFETY: 只将私有绑定和唤醒事件名交给模块内脚本，回调始终在当前 Lua 线程执行。
    unsafe {
        if luaL_loadbuffer(
            lua,
            SCRIPT.as_ptr(),
            SCRIPT.len(),
            c"=island.nodeseek".as_ptr(),
        ) != 0
        {
            return lua.finish(Err(c"cannot load island.nodeseek"));
        }
        lua_pushvalue(lua, -2);
        lua.push_bytes(READY.to_bytes());
        lua_call(lua, 2, 1);
    }
    1
}
