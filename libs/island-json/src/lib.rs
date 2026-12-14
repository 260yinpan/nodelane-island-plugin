#[allow(dead_code, reason = "复用 Lua 5.1 参数、结果和宿主 ABI 校验")]
#[path = "../../island-http/src/lua.rs"]
mod lua;

use lua::Lua;
use serde_json::Value;
use std::ffi::c_int;

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_checkstack(l: Lua, extra: c_int) -> c_int;
    fn lua_pushnil(l: Lua);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushnumber(l: Lua, value: f64);
    fn lua_rawset(l: Lua, index: c_int);
}

fn push(lua: Lua, value: &Value) -> Result<(), &'static str> {
    // SAFETY: 每层保留表和键，另留两个位置供下层扩栈失败时返回 nil 和错误。
    if unsafe { lua_checkstack(lua, 4) } == 0 {
        return Err("JSON too deep");
    }
    match value {
        // SAFETY: 已为 nil 保留栈空间。
        Value::Null => unsafe { lua_pushnil(lua) },
        // SAFETY: 布尔值转换为 0 或 1，已保留栈空间。
        Value::Bool(b) => unsafe { lua_pushboolean(lua, (*b).into()) },
        // SAFETY: 已保留栈空间，数字使用 LuaJIT 的双精度表示。
        Value::Number(n) => unsafe { lua_pushnumber(lua, n.as_f64().expect("finite JSON number")) },
        Value::String(s) => lua.push_bytes(s.as_bytes()),
        Value::Array(items) => {
            lua.table(0);
            for (i, v) in items.iter().enumerate() {
                lua.push_integer((i + 1) as isize);
                push(lua, v)?;
                // SAFETY: 栈顶依次为新表、从 1 开始的下标、一个值。
                unsafe { lua_rawset(lua, -3) };
            }
        }
        Value::Object(fields) => {
            lua.table(fields.len() as c_int);
            for (k, v) in fields {
                lua.push_bytes(k.as_bytes());
                push(lua, v)?;
                // SAFETY: 栈顶依次为新表、保留内嵌 NUL 的字符串键、一个值。
                unsafe { lua_rawset(lua, -3) };
            }
        }
    }
    Ok(())
}

fn input(lua: Lua) -> Option<Vec<u8>> {
    lua.bytes(1).ok().filter(|s| s.len() <= 1024 * 1024)
}

extern "C-unwind" fn decode(lua: Lua) -> c_int {
    let Some(value) = input(lua).and_then(|s| serde_json::from_slice(&s).ok()) else {
        return lua.failure("invalid JSON");
    };
    match push(lua, &value) {
        Ok(()) => 1,
        Err(message) => lua.failure(message),
    }
}

extern "C-unwind" fn quote(lua: Lua) -> c_int {
    let Some(text) = input(lua).and_then(|s| String::from_utf8(s).ok()) else {
        return lua.failure("invalid UTF-8 text");
    };
    lua.push_bytes(&serde_json::to_vec(&text).expect("string is JSON serializable"));
    1
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_json(lua: Lua) -> c_int {
    lua.module(&[(c"decode", decode), (c"quote", quote)])
}
