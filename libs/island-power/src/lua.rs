use crate::{
    status::{Apartment, Battery, Manager, Snapshot},
    watch::Subscription,
};
use std::{
    cell::Cell,
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr::{self, NonNull},
    slice,
};

#[repr(transparent)]
#[derive(Clone, Copy)]
struct Lua(NonNull<c_void>);
type Function = extern "C-unwind" fn(Lua) -> c_int;
const REGISTRY: c_int = -10000;
const GLOBALS: c_int = -10002;
const HOST: c_int = GLOBALS - 1;
const SUBSCRIPTION: &CStr = c"island.power.subscription";
const NONE: c_int = -1;
const NIL: c_int = 0;
const LIGHTUSERDATA: c_int = 2;
const NUMBER: c_int = 3;
const STRING: c_int = 4;
const TABLE: c_int = 5;
const FUNCTION: c_int = 6;

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_type(l: Lua, i: c_int) -> c_int;
    fn lua_gettop(l: Lua) -> c_int;
    fn lua_settop(l: Lua, i: c_int);
    fn lua_getfield(l: Lua, i: c_int, key: *const c_char);
    fn lua_setfield(l: Lua, i: c_int, key: *const c_char);
    fn lua_rawget(l: Lua, i: c_int);
    fn lua_rawset(l: Lua, i: c_int);
    fn lua_touserdata(l: Lua, i: c_int) -> *mut c_void;
    fn lua_tonumber(l: Lua, i: c_int) -> f64;
    fn lua_tolstring(l: Lua, i: c_int, len: *mut usize) -> *const u8;
    fn lua_pushstring(l: Lua, value: *const c_char);
    fn lua_pushlstring(l: Lua, value: *const u8, len: usize);
    fn lua_pushinteger(l: Lua, value: isize);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_pushnil(l: Lua);
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_newuserdata(l: Lua, size: usize) -> *mut c_void;
    fn lua_getmetatable(l: Lua, i: c_int) -> c_int;
    fn lua_setmetatable(l: Lua, i: c_int) -> c_int;
    fn lua_pcall(l: Lua, args: c_int, results: c_int, handler: c_int) -> c_int;
    fn luaL_checkudata(l: Lua, i: c_int, name: *const c_char) -> *mut c_void;
    fn luaL_error(l: Lua, fmt: *const c_char, ...) -> c_int;
}

type Post = unsafe extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int;
type Busy = extern "C" fn(u64);

// The append-only prefix from sdk/include/island.h.
#[repr(C)]
struct IslandApi {
    abi_version: u32,
    size: u32,
    post: Option<Post>,
    log: Option<extern "C" fn(u64, c_int, *const c_char)>,
    busy_begin: Option<Busy>,
    busy_end: Option<Busy>,
}

#[derive(Clone, Copy)]
pub(crate) struct Host {
    plugin: u64,
    post: Post,
    begin: Busy,
    end: Busy,
}

impl Host {
    pub fn notify_changes(self, event: CString, initial: Snapshot) -> impl Fn(Snapshot) {
        let last = Cell::new(initial);
        move |next| {
            if next != last.get() {
                // SAFETY: The host copies the terminated name before returning. NULL/0 delivers Lua nil.
                let result = unsafe { (self.post)(self.plugin, event.as_ptr(), ptr::null(), 0) };
                if result == 0 {
                    last.set(next);
                }
            }
        }
    }

    fn busy(self) -> BusyGuard {
        (self.begin)(self.plugin);
        BusyGuard(self)
    }
}

struct BusyGuard(Host);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        (self.0.end)(self.0.plugin);
    }
}

impl Lua {
    fn error(self, message: &CStr) -> c_int {
        // SAFETY: Both strings are terminated. The caller holds no live operation resources.
        unsafe { luaL_error(self, c"%s".as_ptr(), message.as_ptr()) }
    }

    fn failure(self, message: &str) -> c_int {
        // SAFETY: Lua copies the message and the frame has room for both results.
        unsafe {
            lua_pushnil(self);
            lua_pushlstring(self, message.as_ptr(), message.len());
        }
        2
    }

    fn accessor(self, table: c_int, key: &CStr, kind: c_int) -> bool {
        // SAFETY: table is an absolute index of the checked island table. Use raw lookup
        // and a protected call so every bad accessor reaches the same ABI diagnostic.
        unsafe {
            lua_pushstring(self, key.as_ptr());
            lua_rawget(self, table);
            lua_type(self, -1) == FUNCTION
                && lua_pcall(self, 0, 1, 0) == 0
                && lua_type(self, -1) == kind
        }
    }

    fn read_host(self) -> Result<Option<Host>, ()> {
        // SAFETY: Globals and the checked accessors belong to this VM. The trusted host
        // supplies at least a readable ABI header. Do not form a full table reference until
        // both header fields have been checked; old hosts may provide just eight bytes.
        unsafe {
            lua_pushstring(self, c"island".as_ptr());
            lua_rawget(self, GLOBALS);
            let table = lua_gettop(self);
            if lua_type(self, table) == NIL {
                return Ok(None);
            }
            if lua_type(self, table) != TABLE || !self.accessor(table, c"native_api", LIGHTUSERDATA)
            {
                return Err(());
            }
            let api = lua_touserdata(self, -1).cast::<IslandApi>();
            if api.is_null()
                || !api.is_aligned()
                || (*api).abi_version < 2
                || ((*api).size as usize) < size_of::<IslandApi>()
            {
                return Err(());
            }
            let post = (*api).post.ok_or(())?;
            let begin = (*api).busy_begin.ok_or(())?;
            let end = (*api).busy_end.ok_or(())?;
            if !self.accessor(table, c"native_handle", NUMBER) {
                return Err(());
            }
            let value = lua_tonumber(self, -1);
            if value.fract() != 0.0 || !(0.0..2.0_f64.powi(64)).contains(&value) {
                return Err(());
            }
            Ok(Some(Host {
                plugin: value as u64,
                post,
                begin,
                end,
            }))
        }
    }

    fn host(self) -> Option<Host> {
        // SAFETY: Both module functions capture an initialized Option<Host> full userdata.
        unsafe { *lua_touserdata(self, HOST).cast::<Option<Host>>() }
    }

    fn event(self) -> Option<CString> {
        // SAFETY: Read bytes only from an actual string rooted at argument 1 in this frame.
        unsafe {
            match lua_type(self, 1) {
                NONE | NIL => Some(c"island.power".to_owned()),
                STRING => {
                    let mut len = 0;
                    let data = lua_tolstring(self, 1, &mut len);
                    if len == 0 {
                        return None;
                    }
                    let bytes = slice::from_raw_parts(data, len);
                    CString::new(std::str::from_utf8(bytes).ok()?).ok()
                }
                _ => None,
            }
        }
    }

    fn unanchor(self, index: c_int) {
        // SAFETY: index is the absolute stack index of a subscription with its private metatable.
        unsafe {
            lua_getmetatable(self, index);
            lua_pushvalue(self, index);
            lua_pushnil(self);
            lua_rawset(self, -3);
            lua_settop(self, -2);
        }
    }

    fn push_snapshot(self, snapshot: Snapshot) -> c_int {
        // SAFETY: This new table stays just below each value passed to lua_setfield.
        unsafe {
            lua_createtable(self, 0, 7);
            for (key, value) in [
                (c"has_battery", snapshot.battery != Battery::NotPresent),
                (c"plugged", snapshot.plugged),
                (c"charging", snapshot.battery == Battery::Charging),
                (c"saver", snapshot.saver),
            ] {
                lua_pushboolean(self, value.into());
                lua_setfield(self, -2, key.as_ptr());
            }
            lua_pushstring(self, snapshot.battery.name().as_ptr());
            lua_setfield(self, -2, c"status".as_ptr());
            for (key, value) in [
                (c"percent", snapshot.percent.map(u32::from)),
                (c"remaining_seconds", snapshot.remaining_seconds),
            ] {
                if let Some(n) = value {
                    lua_pushinteger(self, n as isize);
                    lua_setfield(self, -2, key.as_ptr());
                }
            }
        }
        1
    }
}

extern "C-unwind" fn status(lua: Lua) -> c_int {
    let read = || {
        let _busy = lua.host().map(Host::busy);
        let _apartment = Apartment::caller()?;
        Manager::open()?.snapshot()
    };
    match read() {
        Ok(snapshot) => lua.push_snapshot(snapshot),
        Err(e) => lua.failure(&e.to_string()),
    }
}

struct Active {
    host: Host,
    _subscription: Subscription,
}

// LuaJIT's GCudata payload is eight-byte aligned on the supported Windows x64 ABI.
const _: () = assert!(align_of::<Option<Active>>() <= 8 && align_of::<Option<Host>>() <= 8);

extern "C-unwind" fn watch(lua: Lua) -> c_int {
    let Some(event) = lua.event() else {
        return lua.error(c"watch expects a nonempty UTF-8 event string without NUL bytes");
    };
    let Some(host) = lua.host() else {
        return lua.failure("missing Island native API");
    };
    // SAFETY: Install the finalizer and allocate the strong key before acquiring any
    // tokens. After start succeeds no Lua allocation can interrupt transfer of ownership.
    let (slot, index) = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Option<Active>>()).cast::<Option<Active>>();
        slot.write(None);
        let index = lua_gettop(lua);
        lua_getfield(lua, REGISTRY, SUBSCRIPTION.as_ptr());
        lua_pushvalue(lua, index);
        lua_pushboolean(lua, 1);
        lua_rawset(lua, -3);
        lua_setmetatable(lua, -2);
        (slot, index)
    };
    let result = {
        let _busy = host.busy();
        Subscription::start(host, event)
    };
    match result {
        Ok(subscription) => {
            // SAFETY: The anchored userdata is still on top and its slot contains None.
            unsafe {
                slot.write(Some(Active {
                    host,
                    _subscription: subscription,
                }));
            }
            1
        }
        Err(e) => {
            lua.unanchor(index);
            lua.failure(&e.to_string())
        }
    }
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    // SAFETY: Only watch constructs this full userdata. take leaves None for repeat calls
    // from Lua or lua_close; no Lua operations occur while the worker is being joined.
    unsafe {
        let slot = luaL_checkudata(lua, 1, SUBSCRIPTION.as_ptr()).cast::<Option<Active>>();
        if let Some(active) = (*slot).take() {
            {
                let _busy = active.host.busy();
                drop(active);
            }
            lua.unanchor(1);
        }
    }
    0
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_power(lua: Lua) -> c_int {
    let Ok(host) = lua.read_host() else {
        return lua.error(c"island.power requires a valid Island native API (ABI 2)");
    };
    // SAFETY: The stack is local to the module loader. The registry owns the metatable,
    // both closures own the checked host userdata, and Lua receives the topmost table.
    unsafe {
        lua_settop(lua, 0);
        lua_getfield(lua, REGISTRY, SUBSCRIPTION.as_ptr());
        if lua_type(lua, -1) == NIL {
            lua_settop(lua, 0);
            lua_createtable(lua, 0, 3);
            lua_createtable(lua, 0, 1);
            lua_pushcclosure(lua, cancel, 0);
            lua_setfield(lua, -2, c"cancel".as_ptr());
            lua_setfield(lua, -2, c"__index".as_ptr());
            lua_pushcclosure(lua, cancel, 0);
            lua_setfield(lua, -2, c"__gc".as_ptr());
            lua_pushboolean(lua, 0);
            lua_setfield(lua, -2, c"__metatable".as_ptr());
            // Publish only the complete metatable, including its finalizer.
            lua_pushvalue(lua, -1);
            lua_setfield(lua, REGISTRY, SUBSCRIPTION.as_ptr());
        }
        lua_newuserdata(lua, size_of::<Option<Host>>())
            .cast::<Option<Host>>()
            .write(host);
        lua_createtable(lua, 0, 2);
        for (key, function) in [(c"status", status as Function), (c"watch", watch)] {
            lua_pushvalue(lua, 2);
            lua_pushcclosure(lua, function, 1);
            lua_setfield(lua, -2, key.as_ptr());
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_bursts_post_one_nil_event_per_change_and_retry_a_rejected_post() {
        type Posts = Vec<(Vec<u8>, bool, usize)>;
        extern "C" fn record(
            plugin: u64,
            event: *const c_char,
            payload: *const c_char,
            len: usize,
        ) -> c_int {
            // SAFETY: The test owns this Posts throughout the synchronous calls and the host
            // ABI guarantees a terminated event name. Record arguments before returning.
            let posts = unsafe { &mut *(plugin as *mut Posts) };
            // SAFETY: notify_changes passes its live CString for the duration of post.
            let name = unsafe { CStr::from_ptr(event) }.to_bytes().to_vec();
            posts.push((name, payload.is_null(), len));
            if posts.len() == 1 { -1 } else { 0 }
        }
        extern "C" fn busy(_: u64) {}
        let mut posts = Posts::new();
        let host = Host {
            plugin: (&raw mut posts) as u64,
            post: record,
            begin: busy,
            end: busy,
        };
        let before = Snapshot {
            battery: Battery::Discharging,
            percent: Some(75),
            plugged: false,
            saver: false,
            remaining_seconds: None,
        };
        let after = Snapshot {
            battery: Battery::Charging,
            plugged: true,
            ..before
        };
        let name = c"custom.power";
        let notify = host.notify_changes(name.to_owned(), before);
        notify(before);
        assert!(posts.is_empty());
        for _ in 0..4 {
            notify(after);
        }
        assert_eq!(posts.len(), 2, "one rejection and one successful delivery");
        notify(before);
        let estimated = Snapshot {
            remaining_seconds: Some(60),
            ..before
        };
        notify(estimated);
        notify(estimated);
        assert_eq!(posts, vec![(name.to_bytes().to_vec(), true, 0); 4]);
    }
}
