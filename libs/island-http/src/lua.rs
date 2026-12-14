//! HTTP、进程和常驻监视器共用的 Lua 5.1 与 island.h 绑定。

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr::NonNull,
    slice,
};

// Lua supplies a live, thread-local lua_State* to each C function.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub(crate) struct Lua(NonNull<c_void>);
pub(crate) type Function = extern "C-unwind" fn(Lua) -> c_int;
pub(crate) type Argument<T> = Result<T, &'static CStr>;

const GLOBALS: c_int = -10002;
pub(crate) const TABLE: c_int = 5;
pub(crate) const STRING: c_int = 4;
const NUMBER: c_int = 3;
const LIGHTUSERDATA: c_int = 2;
const FUNCTION: c_int = 6;

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_type(l: Lua, i: c_int) -> c_int;
    fn lua_gettop(l: Lua) -> c_int;
    fn lua_settop(l: Lua, i: c_int);
    fn lua_rawget(l: Lua, i: c_int);
    fn lua_setfield(l: Lua, i: c_int, key: *const c_char);
    fn lua_next(l: Lua, i: c_int) -> c_int;
    fn lua_tolstring(l: Lua, i: c_int, len: *mut usize) -> *const u8;
    fn lua_tonumber(l: Lua, i: c_int) -> f64;
    fn lua_touserdata(l: Lua, i: c_int) -> *mut c_void;
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushinteger(l: Lua, value: isize);
    fn lua_pushlstring(l: Lua, data: *const u8, len: usize);
    fn lua_pushnil(l: Lua);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_pcall(l: Lua, args: c_int, results: c_int, handler: c_int) -> c_int;
    fn luaL_error(l: Lua, fmt: *const c_char, ...) -> c_int;
}

impl Lua {
    pub fn kind(self, index: c_int) -> c_int {
        // SAFETY: lua_type accepts absent argument indices, returning LUA_TNONE.
        unsafe { lua_type(self, index) }
    }

    fn top(self) -> c_int {
        // SAFETY: The callback owns the current Lua stack frame.
        unsafe { lua_gettop(self) }
    }

    fn abs(self, index: c_int) -> c_int {
        if index < 0 && index > -10000 {
            self.top() + index + 1
        } else {
            index
        }
    }

    pub fn pop(self) {
        // SAFETY: Callers pop a value they have just pushed.
        unsafe { lua_settop(self, -2) }
    }

    pub fn options(self, index: c_int) -> Argument<()> {
        match self.kind(index) {
            -1 | 0 | TABLE => Ok(()),
            _ => Err(c"expected an options table"),
        }
    }

    fn get(self, index: c_int, name: &CStr) {
        let table = self.abs(index);
        self.push_bytes(name.to_bytes());
        // SAFETY: table is a verified table or LUA_GLOBALSINDEX, with a key on top.
        unsafe { lua_rawget(self, table) }
    }

    pub fn field<T>(
        self,
        index: c_int,
        name: &CStr,
        read: impl FnOnce(Lua, c_int) -> Argument<T>,
    ) -> Argument<Option<T>> {
        if self.kind(index) <= 0 {
            return Ok(None);
        }
        if self.kind(index) != TABLE {
            return Err(c"expected a table");
        }
        self.get(index, name);
        let result = if self.kind(-1) == 0 {
            Ok(None)
        } else {
            read(self, -1).map(Some)
        };
        self.pop();
        result
    }

    pub fn bytes(self, index: c_int) -> Argument<Vec<u8>> {
        if self.kind(index) != STRING {
            return Err(c"expected a byte string");
        }
        let mut len = 0;
        // SAFETY: Only string values reach here. Their bytes stay rooted until copied.
        unsafe {
            let data = lua_tolstring(self, index, &mut len);
            Ok(slice::from_raw_parts(data, len).to_vec())
        }
    }

    pub fn text(self, index: c_int) -> Argument<String> {
        let text = String::from_utf8(self.bytes(index)?).map_err(|_| c"expected UTF-8 text")?;
        if text.contains('\0') {
            return Err(c"text contains a NUL");
        }
        Ok(text)
    }

    pub fn strings(self, index: c_int) -> Argument<Vec<(String, String)>> {
        if self.kind(index) != TABLE {
            return Err(c"expected a table with string keys and values");
        }
        let table = self.abs(index);
        let mut pairs = Vec::new();
        // SAFETY: lua_next starts at nil, consumes the previous key, and pushes a key/value pair.
        unsafe {
            lua_pushnil(self);
            while lua_next(self, table) != 0 {
                pairs.push((self.text(-2)?, self.text(-1)?));
                self.pop();
            }
        }
        Ok(pairs)
    }

    pub fn timeout(self, options: c_int) -> Argument<i32> {
        self.field(options, c"timeout_ms", |lua, index| {
            // SAFETY: lua_tonumber reads a value within this frame without changing the stack.
            let n = unsafe { lua_tonumber(lua, index) };
            if lua.kind(index) != NUMBER
                || n.fract() != 0.0
                || !(1.0..=i32::MAX as f64).contains(&n)
            {
                return Err(c"timeout_ms must be a positive 32-bit integer");
            }
            Ok(n as i32)
        })
        .map(|value| value.unwrap_or(10_000))
    }

    pub fn table(self, fields: c_int) {
        // SAFETY: Callbacks use fewer than LUA_MINSTACK temporary slots.
        unsafe { lua_createtable(self, 0, fields) }
    }

    pub fn set(self, key: &CStr) {
        // SAFETY: Callers push a value directly above a freshly created table.
        unsafe { lua_setfield(self, -2, key.as_ptr()) }
    }

    pub fn push_bytes(self, bytes: &[u8]) {
        // SAFETY: Lua copies these bytes synchronously, including embedded NULs.
        unsafe { lua_pushlstring(self, bytes.as_ptr(), bytes.len()) }
    }

    pub fn push_integer(self, value: isize) {
        // SAFETY: All callers reserve at most LUA_MINSTACK temporary slots.
        unsafe { lua_pushinteger(self, value) }
    }

    pub fn module(self, functions: &[(&CStr, Function)]) -> c_int {
        if let Err(error) = self.push_host() {
            return self.finish(Err(error));
        }
        let handle = self.top();
        self.table(functions.len() as c_int);
        for &(key, function) in functions {
            // SAFETY: push_host left the checked API and handle (or two nils) on top.
            // Each closure captures this VM's generation without process-global state.
            unsafe {
                lua_pushvalue(self, handle - 1);
                lua_pushvalue(self, handle);
                lua_pushcclosure(self, function, 2);
            }
            self.set(key);
        }
        1
    }

    pub fn host(self) -> Option<(IslandApi, u64)> {
        // SAFETY: module 已校验 ABI 2；只从当前闭包的两个上值复制本代能力。
        unsafe {
            let ptr = lua_touserdata(self, GLOBALS - 1).cast::<IslandApi>();
            Some((*ptr.as_ref()?, lua_tonumber(self, GLOBALS - 2) as u64))
        }
    }

    pub fn failure(self, message: &str) -> c_int {
        // SAFETY: There is room for both return values on the callback stack.
        unsafe { lua_pushnil(self) };
        self.push_bytes(message.as_bytes());
        2
    }

    pub fn finish(self, result: Argument<c_int>) -> c_int {
        match result {
            Ok(count) => count,
            // SAFETY: All owned operation state has been dropped. Format and message are C strings.
            Err(error) => unsafe { luaL_error(self, c"%s".as_ptr(), error.as_ptr()) },
        }
    }

    fn host_result(self, table: c_int, function: &CStr) -> Argument<()> {
        self.get(table, function);
        if self.kind(-1) != FUNCTION {
            return Err(c"invalid Island native API accessor");
        }
        // SAFETY: A function is on top. pcall contains Lua errors and leaves one result.
        if unsafe { lua_pcall(self, 0, 1, 0) } != 0 {
            return Err(c"Island native API accessor failed");
        }
        Ok(())
    }

    // 除了为同步方法压入两个上值，异步模块只需复制本代 post 和句柄。
    pub fn push_host(self) -> Argument<Option<(Post, u64)>> {
        self.get(GLOBALS, c"island");
        let table = self.top();
        if self.kind(table) == 0 {
            // SAFETY: Duplicate the absent island value into the second upvalue slot.
            unsafe { lua_pushnil(self) };
            return Ok(None);
        }
        if self.kind(table) != TABLE {
            return Err(c"expected the global island table");
        }
        self.host_result(table, c"native_api")?;
        if self.kind(-1) != LIGHTUSERDATA {
            return Err(c"expected IslandApi lightuserdata");
        }
        // SAFETY: The trusted host supplies a live, aligned island.h header for this VM.
        let api = unsafe { lua_touserdata(self, -1) }.cast::<IslandApi>();
        if api.is_null() || !api.is_aligned() {
            return Err(c"invalid IslandApi pointer");
        }
        // SAFETY: Inspect only the two stable header fields before reading any ABI 2 field.
        if unsafe { (*api).abi_version < 2 || ((*api).size as usize) < size_of::<IslandApi>() } {
            return Err(c"expected IslandApi ABI 2 or later");
        }
        // SAFETY: Both callback slots lie within the verified ABI 2 prefix.
        if unsafe { (*api).busy_begin.is_none() || (*api).busy_end.is_none() } {
            return Err(c"missing IslandApi watchdog callbacks");
        }
        self.host_result(table, c"native_handle")?;
        // SAFETY: The accessor result is on top. Lua 5.1 exposes the handle as a number.
        let handle = unsafe { lua_tonumber(self, -1) };
        if self.kind(-1) != NUMBER
            || handle.fract() != 0.0
            || !(0.0..2.0_f64.powi(64)).contains(&handle)
        {
            return Err(c"invalid IslandPlugin handle");
        }
        // SAFETY: 已校验 ABI 2 表长度，工作线程不保存表指针。
        Ok(unsafe { (*api).post }.map(|post| (post, handle as u64)))
    }
}

pub(crate) type Post = extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int;

// Mirrors sdk/include/island.h. Read the fixed header before accessing the ABI 2 tail.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct IslandApi {
    abi_version: u32,
    size: u32,
    pub(crate) post: Option<Post>,
    log: Option<extern "C" fn(u64, c_int, *const c_char)>,
    busy_begin: Option<extern "C" fn(u64)>,
    busy_end: Option<extern "C" fn(u64)>,
}

pub(crate) struct BusyGuard {
    plugin: u64,
    end: extern "C" fn(u64),
}

impl BusyGuard {
    pub fn enter(lua: Lua) -> Option<Self> {
        let (api, plugin) = lua.host()?;
        let (begin, end) = (api.busy_begin?, api.busy_end?);
        begin(plugin);
        Some(Self { plugin, end })
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        (self.end)(self.plugin);
    }
}
