#[allow(dead_code, reason = "复用 Lua 5.1 绑定与宿主看门狗，仅读取布尔选项")]
#[path = "../../island-http/src/lua.rs"]
mod lua;

use super::{Options, Sampler};
use lua::{Argument, BusyGuard, Function, Lua};
use std::ffi::{CStr, c_char, c_int, c_void};

type Slot = Option<Sampler>;
const TYPE: &CStr = c"island.resources.sampler";
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_toboolean(l: Lua, i: c_int) -> c_int;
    fn lua_pushnumber(l: Lua, n: f64);
    fn lua_pushboolean(l: Lua, b: c_int);
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn lua_setmetatable(l: Lua, i: c_int) -> c_int;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, name: *const c_char) -> *mut c_void;
}

fn options(lua: Lua) -> Argument<Options> {
    lua.options(1)?;
    let enabled = |name| {
        lua.field(1, name, |l, i| {
            if l.kind(i) != 1 {
                return Err(c"expected a boolean resource switch");
            }
            // SAFETY: 已确认该选项为 LUA_TBOOLEAN。
            Ok(unsafe { lua_toboolean(l, i) } != 0)
        })
        .map(|v| v.unwrap_or(true))
    };
    Ok(Options {
        cpu: enabled(c"cpu")?,
        gpu: enabled(c"gpu")?,
        memory: enabled(c"memory")?,
        disk: enabled(c"disk")?,
    })
}

extern "C-unwind" fn open(lua: Lua) -> c_int {
    let options = match options(lua) {
        Ok(options) => options,
        Err(err) => return lua.finish(Err(err)),
    };
    // SAFETY: x64 LuaJIT 为完整 userdata 提供 8 字节对齐；创建查询前先安装终结器。
    unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_setmetatable(lua, -2);
        let _busy = BusyGuard::enter(lua);
        slot.write(Some(Sampler::open(options)));
    }
    1
}

extern "C-unwind" fn sample(lua: Lua) -> c_int {
    // SAFETY: 仅在本 VM 的插件线程借用采样器，借用期间不调用 Lua。
    let slot = unsafe { luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    let values = {
        let _busy = BusyGuard::enter(lua);
        unsafe { (*slot).as_mut() }.map(Sampler::sample)
    };
    let Some(values) = values else {
        return lua.finish(Err(c"resource sampler is closed"));
    };
    lua.table(values.len() as c_int);
    for (key, value) in values {
        // SAFETY: 结果表始终在当前数值的下一层。
        unsafe { lua_pushnumber(lua, value) };
        lua.set(key);
    }
    1
}

extern "C-unwind" fn close(lua: Lua) -> c_int {
    // SAFETY: 检查类型后取走所有权，显式关闭和 __gc 重复调用安全。
    unsafe {
        let slot = luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>();
        (*slot).take();
    }
    0
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_resources(lua: Lua) -> c_int {
    lua.module(&[(c"sample", sample), (c"close", close)]);
    // SAFETY: __index 引用刚创建的方法表，元表仅供本模块的采样器使用。
    unsafe {
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_pushvalue(lua, -2);
        lua.set(c"__index");
        lua_pushcclosure(lua, close, 0);
        lua.set(c"__gc");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
    }
    lua.module(&[(c"open", open)])
}
