#[allow(dead_code, reason = "复用 Lua 5.1 参数、结果和宿主 ABI 校验")]
#[path = "../../island-http/src/lua.rs"]
mod lua;

use crate::{
    lookup::Lookup,
    traffic::{Bytes, Traffic},
};
use lua::{BusyGuard, Function, Lua, Post};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    sync::OnceLock,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

struct Owner {
    host: Option<(Post, u64)>,
    worker: Option<Lookup>,
    traffic: Option<Traffic>,
}

const TYPE: &CStr = c"island.network.owner";
const UPVALUE: c_int = -10002 - 1; // lua_upvalueindex(1)
const _: () = assert!(align_of::<Owner>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_tonumber(l: Lua, i: c_int) -> f64;
    fn lua_toboolean(l: Lua, i: c_int) -> c_int;
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_rawseti(l: Lua, i: c_int, n: c_int);
    fn lua_pushvalue(l: Lua, i: c_int);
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

extern "C-unwind" fn traffic(lua: Lua) -> c_int {
    let bytes = |i| {
        if lua.kind(i) != 3 {
            return None;
        }
        // SAFETY: 已确认是 Lua number；上界取开区间，避免 u64::MAX 转成 2^64。
        let n = unsafe { lua_tonumber(lua, i) };
        (n.fract() == 0.0 && (0.0..2.0_f64.powi(64)).contains(&n)).then_some(n as u64)
    };
    let (Some(sent), Some(received)) = (bytes(1), bytes(2)) else {
        return lua.finish(Err(c"traffic expects two nonnegative integer byte counts"));
    };
    let flush = match lua.kind(3) {
        -1 | 0 => false,
        // SAFETY: 第三个参数是 LUA_TBOOLEAN。
        1 => unsafe { lua_toboolean(lua, 3) != 0 },
        _ => return lua.finish(Err(c"traffic flush must be a boolean")),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let stats = {
        // SAFETY: 第三个上值为本 VM 独占的 Owner，在调用 Lua 前结束可变借用。
        let owner = unsafe { luaL_checkudata(lua, UPVALUE - 2, TYPE.as_ptr()).cast::<Owner>() };
        let _busy = BusyGuard::enter(lua);
        // SAFETY: 已校验上值类型；读写统计期间不会重入 VM。
        unsafe { &mut (*owner).traffic }
            .get_or_insert_with(|| Traffic::open(now))
            .update(now, Bytes { sent, received }, flush)
    };
    let field = |key, n: u64| {
        // SAFETY: 栈顶始终为当前新建的结果表。
        unsafe { lua_pushnumber(lua, n as f64) };
        lua.set(key);
    };
    lua.table(7);
    field(c"sent", stats.total.sent);
    field(c"received", stats.total.received);
    field(c"day_sent", stats.day.sent);
    field(c"day_received", stats.day.received);
    field(c"since", stats.since);
    // SAFETY: 每个小时表写入数组后即弹栈，最多使用三个临时槽。
    unsafe {
        lua_pushboolean(lua, stats.persistent.into());
        lua.set(c"persistent");
        lua_createtable(lua, 24, 0);
        for (i, hour) in stats.hours.iter().enumerate() {
            lua.table(2);
            field(c"sent", hour.sent);
            field(c"received", hour.received);
            lua_rawseti(lua, -2, (i + 1) as c_int);
        }
        lua.set(c"hours");
    }
    1
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    // SAFETY: 只有本模块创建该类型，取走资源后重复终结也安全。
    unsafe {
        let owner = &mut *luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Owner>();
        owner.worker.take();
        owner.traffic.take();
    };
    0
}

extern "C-unwind" fn lookup(lua: Lua) -> c_int {
    // SAFETY: 上值持有本代任务。只在 VM 线程操作，不跨 Lua 调用借用内部状态。
    let owner = unsafe { luaL_checkudata(lua, UPVALUE, TYPE.as_ptr()).cast::<Owner>() };
    if lua.kind(1) == 0 {
        // SAFETY: 本 VM 独占任务，取走后可重复取消。
        unsafe { (*owner).worker.take() };
    } else {
        // SAFETY: 只复制本代已校验的宿主能力。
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
        // SAFETY: 本 VM 独占任务，先取消旧任务以保证至多一个在途请求。
        unsafe { (*owner).worker.take() };
        let Ok(worker) = Lookup::start(move |body| {
            post(handle, event.as_ptr(), body.as_ptr().cast(), body.len());
        }) else {
            return lua.failure("network lookup worker failed");
        };
        // SAFETY: 闭包上值在当前调用结束前始终持有 Owner。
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
    // SAFETY: LuaJIT x64 的完整 userdata 按八字节对齐，闭包持有它直到 GC。
    unsafe {
        let owner = lua_newuserdata(lua, size_of::<Owner>()).cast::<Owner>();
        owner.write(Owner {
            host,
            worker: None,
            traffic: None,
        });
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_pushcclosure(lua, finalize, 0);
        lua.set(c"__gc");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
        lua_setmetatable(lua, -2);
        lua.table(3);
        lua_pushcclosure(lua, sample, 0);
        lua.set(c"sample");
        lua_pushvalue(lua, -2);
        lua_pushcclosure(lua, lookup, 1);
        lua.set(c"lookup");
        // 模块表下依次是 API、句柄和 Owner，前两个上值供文件 I/O 的 BusyGuard 使用。
        for _ in 0..3 {
            lua_pushvalue(lua, -4);
        }
        lua_pushcclosure(lua, traffic, 3);
        lua.set(c"traffic");
    }
    1
}
