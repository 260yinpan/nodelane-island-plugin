#[allow(dead_code, reason = "复用 Lua 5.1 参数、结果和宿主 ABI 校验")]
#[path = "../../island-http/src/lua.rs"]
mod lua;

use crate::lookup::Lookup;
use lua::{Function, Lua, Post};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    sync::OnceLock,
    time::Instant,
};

struct Owner {
    host: Option<(Post, u64)>,
    worker: Option<Lookup>,
}

const TYPE: &CStr = c"island.network.lookup";
const UPVALUE: c_int = -10002 - 1; // lua_upvalueindex(1)
const _: () = assert!(align_of::<Owner>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_pushnil(l: Lua);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushnumber(l: Lua, value: f64);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, index: c_int, name: *const c_char) -> *mut c_void;
}

extern "C-unwind" fn sample(lua: Lua) -> c_int {
    static START: OnceLock<Instant> = OnceLock::new();
    let Some(row) = crate::current() else {
        // SAFETY: 无可用路由返回 nil，不能沿用上次地址或计数。
        unsafe { lua_pushnil(lua) };
        return 1;
    };
    let at = START.get_or_init(Instant::now).elapsed().as_secs_f64();
    lua.table(7);
    for (k, v) in [
        (c"id", row.id),
        (c"name", row.name),
        (c"ip", row.ip.to_string()),
    ] {
        lua.push_bytes(v.as_bytes());
        lua.set(k);
    }
    for (k, v) in [
        (c"at", Some(at)),
        (c"sent", Some(row.sent as f64)),
        (c"received", Some(row.received as f64)),
        (c"link", row.link.map(|v| v as f64)),
    ] {
        if let Some(value) = v {
            // SAFETY: 结果表始终在当前数值的下一层。
            unsafe { lua_pushnumber(lua, value) };
            lua.set(k);
        }
    }
    1
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    // SAFETY: 只有本模块创建该类型，取走任务后再次终结也安全。
    unsafe {
        (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Owner>())
            .worker
            .take()
    };
    0
}

extern "C-unwind" fn lookup(lua: Lua) -> c_int {
    // SAFETY: 上值持有本代任务。只在 VM 线程操作，不跨 Lua 调用借用内部状态。
    let owner = unsafe { luaL_checkudata(lua, UPVALUE, TYPE.as_ptr()).cast::<Owner>() };
    if lua.kind(1) == 0 {
        unsafe { (*owner).worker.take() };
    } else {
        let Some((post, handle)) = (unsafe { (*owner).host }) else {
            return lua.failure("missing Island native API");
        };
        let event = match lua.text(1) {
            Ok(s) if !s.is_empty() => CString::new(s).expect("lua.text rejects NUL"),
            _ => {
                return lua.finish(Err(
                    c"lookup expects nil or a nonempty UTF-8 event without NUL",
                ));
            }
        };
        // 先取消旧任务，确保同一 VM 至多有一个在途请求。
        unsafe { (*owner).worker.take() };
        let Ok(worker) = Lookup::start(move |body| {
            post(handle, event.as_ptr(), body.as_ptr().cast(), body.len());
        }) else {
            return lua.failure("network lookup worker failed");
        };
        unsafe { (*owner).worker = Some(worker) };
    }
    // SAFETY: 调用帧有一个空闲结果槽。
    unsafe { lua_pushboolean(lua, 1) };
    1
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_network(lua: Lua) -> c_int {
    let host = match lua.push_host() {
        Ok(host) => host,
        Err(err) => return lua.finish(Err(err)),
    };
    lua.table(2);
    // SAFETY: LuaJIT x64 的完整 userdata 按八字节对齐，闭包持有它直到 GC。
    unsafe {
        lua_pushcclosure(lua, sample, 0);
        lua.set(c"sample");
        let owner = lua_newuserdata(lua, size_of::<Owner>()).cast::<Owner>();
        owner.write(Owner { host, worker: None });
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_pushcclosure(lua, finalize, 0);
        lua.set(c"__gc");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
        lua_setmetatable(lua, -2);
        lua_pushcclosure(lua, lookup, 1);
        lua.set(c"lookup");
    }
    1
}
