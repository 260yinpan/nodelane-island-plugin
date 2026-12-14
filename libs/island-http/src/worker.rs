use super::{
    Call, Request, Response, Signal, Signals,
    lua::{Function, Lua},
    push_result, send,
};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr,
    sync::mpsc,
    thread::{self, JoinHandle},
};
use windows::core::Result as WinResult;

const EVENT: &CStr = c"island.http.ready";
const TYPE: &CStr = c"island.http.worker";
const BODY_LIMIT: usize = 8 * 1024 * 1024;

struct Worker {
    cancel: mpsc::SyncSender<Signal>,
    result: mpsc::Receiver<WinResult<Response>>,
    thread: JoinHandle<()>,
}

type Slot = Option<Worker>;
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, index: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_pushvalue(l: Lua, index: c_int);
    fn luaL_loadbuffer(l: Lua, data: *const u8, len: usize, name: *const c_char) -> c_int;
    fn lua_call(l: Lua, args: c_int, results: c_int);
}

pub(super) extern "C-unwind" fn start(lua: Lua) -> c_int {
    let req = match Request::parse(lua, Call::Request) {
        Ok(req) => req,
        Err(error) => return lua.finish(Err(error)),
    };
    let Some((post, handle)) = lua.host().and_then(|(api, id)| Some((api.post?, id))) else {
        return lua.failure("missing Island native API");
    };
    // SAFETY: LuaJIT x64 的 userdata 按八字节对齐。先安装终结器，再启动线程，
    // 即使脚本加载失败、未收到 unload，lua_close 也会在卸载 DLL 前收回工作线程。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        if luaL_newmetatable(lua, TYPE.as_ptr()) != 0 {
            lua_pushcclosure(lua, cancel, 0);
            lua.set(c"__gc");
        }
        lua_setmetatable(lua, -2);
        slot
    };
    let signals = Signals::new();
    let cancel = signals.tx.clone();
    let (done, result) = mpsc::sync_channel(1);
    let thread = thread::Builder::new()
        .name("island.http".into())
        .spawn(move || {
            let reply = send(req, &signals, BODY_LIMIT);
            // 结果留在本代，只投递一次空唤醒。代次失效时投递可能永久失败，线程必须退出。
            if done.send(reply).is_ok() {
                post(handle, EVENT.as_ptr(), ptr::null(), 0);
            }
        });
    let Ok(thread) = thread else {
        return lua.failure("HTTP worker failed");
    };
    // SAFETY: userdata 仍在栈顶，工作线程从未取得它的指针。
    unsafe {
        slot.write(Some(Worker {
            cancel,
            result,
            thread,
        }))
    };
    1
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    // SAFETY: 先取走所有权，显式取消、完成和 __gc 重复执行安全。
    let worker = unsafe { (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>()).take() };
    if let Some(worker) = worker {
        drop(worker.result);
        let _ = worker.cancel.try_send(Signal::Cancel);
        let _ = worker.thread.join();
    }
    0
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    // SAFETY: 只有 VM 线程能访问此槽位，跨 Lua 调用不持有借用。
    let result = unsafe {
        (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>())
            .as_ref()
            .map(|worker| worker.result.try_recv())
    };
    match result {
        None | Some(Err(mpsc::TryRecvError::Empty)) => 0,
        Some(result) => {
            cancel(lua);
            match result {
                Ok(reply) => push_result(lua, reply),
                Err(_) => lua.failure("HTTP worker failed"),
            }
        }
    }
}

pub(super) fn install(lua: Lua) -> c_int {
    const SCRIPT: &[u8] = include_bytes!("request_async.lua");
    // SAFETY: 内嵌脚本只接收模块表和三个私有参数，在当前 VM 内包装原始启动函数。
    unsafe {
        if luaL_loadbuffer(lua, SCRIPT.as_ptr(), SCRIPT.len(), c"=island.http".as_ptr()) != 0 {
            return lua.finish(Err(c"cannot load island.http"));
        }
        lua_pushvalue(lua, -2);
        lua.push_bytes(EVENT.to_bytes());
        lua_pushcclosure(lua, poll, 0);
        lua_pushcclosure(lua, cancel, 0);
        lua_call(lua, 4, 0);
    }
    1
}
