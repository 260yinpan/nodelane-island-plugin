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
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_rawseti(l: Lua, i: c_int, n: c_int);
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn lua_setmetatable(l: Lua, i: c_int) -> c_int;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, name: *const c_char) -> *mut c_void;
}

fn options(lua: Lua) -> Argument<Options> {
    lua.options(1)?;
    let enabled = |name, default| {
        lua.field(1, name, |l, i| {
            if l.kind(i) != 1 {
                return Err(c"expected a boolean resource switch");
            }
            // SAFETY: 已确认该选项为 LUA_TBOOLEAN。
            Ok(unsafe { lua_toboolean(l, i) } != 0)
        })
        .map(|v| v.unwrap_or(default))
    };
    Ok(Options {
        cpu: enabled(c"cpu", true)?,
        gpu: enabled(c"gpu", true)?,
        memory: enabled(c"memory", true)?,
        disk: enabled(c"disk", true)?,
        defer_details: enabled(c"defer_details", false)?,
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

impl Lua {
    fn number(self, key: &CStr, value: f64) {
        // SAFETY: 结果表始终在当前数值的下一层。
        unsafe { lua_pushnumber(self, value) };
        self.set(key);
    }

    fn rows<T>(self, key: &CStr, rows: impl ExactSizeIterator<Item = T>, write: impl Fn(T)) {
        if rows.len() == 0 {
            return;
        }
        // SAFETY: 逻辑处理器数和榜单长度均在 c_int 范围内；每次只压入一张行表。
        unsafe {
            lua_createtable(self, rows.len() as c_int, 0);
            for (i, row) in rows.enumerate() {
                write(row);
                lua_rawseti(self, -2, (i + 1) as c_int);
            }
        }
        self.set(key);
    }
}

extern "C-unwind" fn sample(lua: Lua) -> c_int {
    // SAFETY: 确认首参为本模块的完整 userdata，调用返回前由 Lua 栈持有。
    let slot = unsafe { luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    let details = match lua.kind(2) {
        -1 | 0 => false,
        // SAFETY: 第二个参数为 LUA_TBOOLEAN。
        1 => unsafe { lua_toboolean(lua, 2) != 0 },
        _ => return lua.finish(Err(c"expected a boolean details flag")),
    };
    let snapshot = {
        let _busy = BusyGuard::enter(lua);
        // SAFETY: 仅在本 VM 的插件线程借用采样器，借用期间不调用 Lua。
        unsafe { (*slot).as_mut() }.map(|sampler| sampler.sample(details))
    };
    let Some(snapshot) = snapshot else {
        return lua.finish(Err(c"resource sampler is closed"));
    };
    lua.table(snapshot.values.len() as c_int);
    for (key, value) in snapshot.values {
        lua.number(key, value);
    }
    lua.rows(c"cores", snapshot.cores.into_values(), |core| {
        lua.table(3);
        lua.push_bytes(core.id.as_bytes());
        lua.set(c"id");
        if let Some(usage) = core.usage {
            lua.number(c"usage", usage);
        }
        if let Some((key, mhz)) = core.frequency {
            lua.number(key, mhz);
        }
    });
    for (key, field, rows) in [
        (c"cpu_top", c"usage", snapshot.cpu_top),
        (c"memory_top", c"bytes", snapshot.memory_top),
    ] {
        lua.rows(key, rows.into_iter(), |(name, value)| {
            lua.table(2);
            lua.push_bytes(name.as_bytes());
            lua.set(c"name");
            lua.number(field, value);
        });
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
