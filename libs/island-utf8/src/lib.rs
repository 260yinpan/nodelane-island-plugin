//! Lua 5.3 UTF-8 operations on LuaJIT byte strings. Indices are one-based byte positions.

use std::{
    ffi::{CStr, c_char, c_int, c_void},
    slice,
};

type Lua = *mut c_void;
type Function = extern "C-unwind" fn(Lua) -> c_int;
type Result<T> = std::result::Result<T, &'static CStr>;

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_gettop(l: Lua) -> c_int;
    fn lua_type(l: Lua, i: c_int) -> c_int;
    fn lua_isnumber(l: Lua, i: c_int) -> c_int;
    fn lua_tonumber(l: Lua, i: c_int) -> f64;
    fn lua_checkstack(l: Lua, extra: c_int) -> c_int;
    fn lua_pushinteger(l: Lua, n: isize);
    fn lua_pushnil(l: Lua);
    fn lua_pushvalue(l: Lua, i: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, n: c_int);
    fn lua_pushlstring(l: Lua, data: *const u8, len: usize);
    fn lua_createtable(l: Lua, array: c_int, fields: c_int);
    fn lua_setfield(l: Lua, i: c_int, key: *const c_char);
    fn luaL_checklstring(l: Lua, i: c_int, len: *mut usize) -> *const u8;
    fn luaL_error(l: Lua, fmt: *const c_char, ...) -> c_int;
}

fn finish(l: Lua, result: Result<c_int>) -> c_int {
    match result {
        Ok(n) => n,
        // SAFETY: No owned buffers remain. The format and argument are terminated strings.
        Err(message) => unsafe { luaL_error(l, c"%s".as_ptr(), message.as_ptr()) },
    }
}

fn with_string(l: Lua, f: impl FnOnce(&[u8]) -> Result<c_int>) -> c_int {
    let mut len = 0;
    // SAFETY: Lua checks/coerces argument 1. It stays rooted and unmodified throughout f.
    let bytes = unsafe { slice::from_raw_parts(luaL_checklstring(l, 1, &mut len), len) };
    finish(l, f(bytes))
}

fn integer(l: Lua, i: c_int) -> Result<isize> {
    // SAFETY: Both queries accept an absent index and do not pop the argument.
    unsafe {
        let n = lua_tonumber(l, i);
        if lua_isnumber(l, i) == 0
            || n.fract() != 0.0
            || !(isize::MIN as f64..-(isize::MIN as f64)).contains(&n)
        {
            return Err(c"integer expected");
        }
        Ok(n as isize)
    }
}

fn position(l: Lua, arg: c_int, default: isize, len: usize) -> Result<isize> {
    // SAFETY: A missing or nil optional argument selects the default.
    let pos = if unsafe { lua_type(l, arg) } <= 0 {
        default
    } else {
        integer(l, arg)?
    };
    Ok(if pos < 0 {
        (len as isize + 1 + pos).max(0)
    } else {
        pos
    })
}

fn continuation(b: u8) -> bool {
    b & 0xc0 == 0x80
}

// Lua 5.3 includes surrogate code points, which Rust's char deliberately excludes.
fn decode(bytes: &[u8]) -> Option<(u32, usize)> {
    let first = *bytes.first()?;
    let (width, mut value, min) = match first {
        0..=0x7f => return Some((u32::from(first), 1)),
        0xc2..=0xdf => (2, u32::from(first & 0x1f), 0x80),
        0xe0..=0xef => (3, u32::from(first & 0x0f), 0x800),
        0xf0..=0xf4 => (4, u32::from(first & 7), 0x10000),
        _ => return None,
    };
    for &b in bytes.get(1..width)? {
        if !continuation(b) {
            return None;
        }
        value = (value << 6) | u32::from(b & 0x3f);
    }
    (min..=0x10ffff).contains(&value).then_some((value, width))
}

extern "C-unwind" fn utf_char(l: Lua) -> c_int {
    let result = (|| {
        // SAFETY: The frame contains precisely the arguments to char.
        let count = unsafe { lua_gettop(l) };
        let mut bytes = Vec::with_capacity(count as usize);
        for i in 1..=count {
            let n = integer(l, i)?;
            if !(0..=0x10ffff).contains(&n) {
                return Err(c"code point out of range");
            }
            if let Some(ch) = char::from_u32(n as u32) {
                bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            } else {
                bytes.extend_from_slice(&[
                    0xed,
                    0x80 | ((n >> 6) as u8 & 0x3f),
                    0x80 | (n as u8 & 0x3f),
                ]);
            }
        }
        // SAFETY: Lua copies the buffer before this function returns.
        unsafe { lua_pushlstring(l, bytes.as_ptr(), bytes.len()) };
        Ok(1)
    })();
    finish(l, result)
}

extern "C-unwind" fn len(l: Lua) -> c_int {
    with_string(l, |s| {
        let first = position(l, 2, 1, s.len())?;
        let last = position(l, 3, -1, s.len())?;
        if !(1..=s.len() as isize + 1).contains(&first) || last > s.len() as isize {
            return Err(c"byte position out of range");
        }
        let mut i = (first - 1) as usize;
        let mut count = 0;
        while i < last as usize {
            let Some((_, width)) = decode(&s[i..]) else {
                // SAFETY: There is room for the two failure results on the callback stack.
                unsafe {
                    lua_pushnil(l);
                    lua_pushinteger(l, i as isize + 1);
                }
                return Ok(2);
            };
            count += 1;
            i += width;
        }
        // SAFETY: The count fits in lua_Integer (bounded by the Lua string's length).
        unsafe { lua_pushinteger(l, count) };
        Ok(1)
    })
}

extern "C-unwind" fn codepoint(l: Lua) -> c_int {
    with_string(l, |s| {
        let first = position(l, 2, 1, s.len())?;
        let last = position(l, 3, first, s.len())?;
        if first < 1 || last > s.len() as isize {
            return Err(c"byte position out of range");
        }
        if last < first {
            return Ok(0);
        }
        let space = c_int::try_from(last - first + 1).map_err(|_| c"too many results")?;
        // SAFETY: Request space for at most one result per byte before pushing any.
        if unsafe { lua_checkstack(l, space) } == 0 {
            return Err(c"too many results");
        }
        let mut i = (first - 1) as usize;
        let mut count = 0;
        while i < last as usize {
            let (cp, width) = decode(&s[i..]).ok_or(c"invalid UTF-8 code")?;
            // SAFETY: The stack was reserved above and cp fits in lua_Integer.
            unsafe { lua_pushinteger(l, cp as isize) };
            i += width;
            count += 1;
        }
        Ok(count)
    })
}

extern "C-unwind" fn next_code(l: Lua) -> c_int {
    with_string(l, |s| {
        // Lua 5.3's iterator treats a missing or non-integral control value as zero.
        let prev = integer(l, 2).unwrap_or(0);
        let mut i = prev.max(0) as usize;
        if prev > 0 {
            while s.get(i).copied().is_some_and(continuation) {
                i += 1;
            }
        }
        if i >= s.len() {
            return Ok(0);
        }
        let (cp, width) = decode(&s[i..]).ok_or(c"invalid UTF-8 code")?;
        if s.get(i + width).copied().is_some_and(continuation) {
            return Err(c"invalid UTF-8 code");
        }
        // SAFETY: The current frame has space for the two iterator results.
        unsafe {
            lua_pushinteger(l, i as isize + 1);
            lua_pushinteger(l, cp as isize);
        }
        Ok(2)
    })
}

extern "C-unwind" fn codes(l: Lua) -> c_int {
    with_string(l, |_| {
        // SAFETY: Argument 1 is a string. The iterator uses the Lua 5.1 callback ABI.
        unsafe {
            lua_pushcclosure(l, next_code, 0);
            lua_pushvalue(l, 1);
            lua_pushinteger(l, 0);
        }
        Ok(3)
    })
}

extern "C-unwind" fn offset(l: Lua) -> c_int {
    with_string(l, |s| {
        let n = integer(l, 2)?;
        let default = if n < 0 { s.len() as isize + 1 } else { 1 };
        let first = position(l, 3, default, s.len())?;
        if !(1..=s.len() as isize + 1).contains(&first) {
            return Err(c"byte position out of range");
        }
        let mut i = (first - 1) as usize;
        let is_cont = |i| s.get(i).copied().is_some_and(continuation);
        if n != 0 && is_cont(i) {
            return Err(c"initial position is a continuation byte");
        }
        let mut remaining = n;
        if n == 0 {
            while i > 0 && is_cont(i) {
                i -= 1;
            }
        } else if n > 0 {
            remaining -= 1;
            while remaining > 0 && i < s.len() {
                i += 1;
                while is_cont(i) {
                    i += 1;
                }
                remaining -= 1;
            }
        } else {
            while remaining < 0 && i > 0 {
                i -= 1;
                while i > 0 && is_cont(i) {
                    i -= 1;
                }
                remaining += 1;
            }
        }
        // SAFETY: Exactly one return value is pushed within the callback frame.
        unsafe {
            if remaining == 0 {
                lua_pushinteger(l, i as isize + 1);
            } else {
                lua_pushnil(l);
            }
        }
        Ok(1)
    })
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_utf8(l: Lua) -> c_int {
    // LuaJIT's Lua 5.1 pattern engine spells the NUL byte %z inside a class.
    const PATTERN: &[u8] = b"[%z\x01-\x7f\xc2-\xf4][\x80-\xbf]*";
    let functions: &[(&CStr, Function)] = &[
        (c"char", utf_char),
        (c"codes", codes),
        (c"codepoint", codepoint),
        (c"len", len),
        (c"offset", offset),
    ];
    // SAFETY: require supplies the current VM. Every function uses its Lua 5.1 ABI.
    unsafe {
        lua_createtable(l, 0, 6);
        for &(key, function) in functions {
            lua_pushcclosure(l, function, 0);
            lua_setfield(l, -2, key.as_ptr());
        }
        lua_pushlstring(l, PATTERN.as_ptr(), PATTERN.len());
        lua_setfield(l, -2, c"charpattern".as_ptr());
    }
    1
}
