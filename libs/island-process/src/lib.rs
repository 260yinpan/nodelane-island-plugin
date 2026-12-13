//! Windowless child processes for a single plugin VM.

mod child;
#[path = "../../island-http/src/lua.rs"]
mod lua;

use lua::{Argument, BusyGuard, Lua, STRING, TABLE};
use std::{cmp::Ordering, os::windows::ffi::OsStrExt};
use std::{ffi::c_int, iter};
use windows::Win32::Globalization::{
    CSTR_EQUAL, CSTR_GREATER_THAN, CSTR_LESS_THAN, CompareStringOrdinal,
};

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_objlen(l: Lua, index: c_int) -> usize;
    fn lua_rawgeti(l: Lua, index: c_int, n: c_int);
    fn lua_pushboolean(l: Lua, n: c_int);
}

fn quote_argument(line: &mut String, arg: &str) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        line.push_str(arg);
        return;
    }
    line.push('"');
    let mut slashes = 0;
    for ch in arg.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        let escapes = if ch == '"' { slashes * 2 + 1 } else { slashes };
        line.extend(iter::repeat_n('\\', escapes));
        line.push(ch);
        slashes = 0;
    }
    line.extend(iter::repeat_n('\\', slashes * 2));
    line.push('"');
}

fn command_line(lua: Lua) -> Argument<String> {
    match lua.kind(1) {
        STRING => lua.text(1),
        TABLE => {
            // SAFETY: Argument 1 is a verified array table.
            let len = unsafe { lua_objlen(lua, 1) };
            let len = c_int::try_from(len).map_err(|_| c"too many arguments")?;
            if len == 0 {
                return Err(c"expected a nonempty command");
            }
            let mut line = String::new();
            for i in 1..=len {
                // SAFETY: lua_rawgeti pushes this table entry (or nil for a hole).
                unsafe { lua_rawgeti(lua, 1, i) };
                let arg = lua.text(-1)?;
                lua.pop();
                if i == 1 {
                    if arg.is_empty() || arg.contains('"') {
                        return Err(c"invalid executable name");
                    }
                    // argv[0] uses the special executable-name quoting rule.
                    line.push('"');
                    line.push_str(&arg);
                    line.push('"');
                } else {
                    line.push(' ');
                    quote_argument(&mut line, &arg);
                }
            }
            Ok(line)
        }
        _ => Err(c"expected a command line or argument array"),
    }
}

fn compare_keys(a: &[u16], b: &[u16]) -> Ordering {
    // SAFETY: The API consumes counted UTF-16 slices, without retaining pointers.
    match unsafe { CompareStringOrdinal(a, b, true) } {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_GREATER_THAN => Ordering::Greater,
        CSTR_EQUAL => Ordering::Equal,
        _ => unreachable!("environment keys have valid lengths"),
    }
}

fn environment(overrides: Vec<(String, String)>) -> Argument<Vec<u16>> {
    let mut entries: Vec<(Vec<u16>, Vec<u16>)> = std::env::vars_os()
        .map(|(key, value)| (key.encode_wide().collect(), value.encode_wide().collect()))
        .collect();
    for (key, value) in overrides {
        if key.is_empty() || key.contains('=') {
            return Err(c"invalid environment variable name");
        }
        let key: Vec<_> = key.encode_utf16().collect();
        entries.retain(|(other, _)| compare_keys(other, &key) != Ordering::Equal);
        entries.push((key, value.encode_utf16().collect()));
    }
    entries.sort_by(|(a, _), (b, _)| compare_keys(a, b));
    let mut block = Vec::new();
    for (key, value) in entries {
        block.extend(key);
        block.push(u16::from(b'='));
        block.extend(value);
        block.push(0);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

struct Command {
    line: Vec<u16>,
    cwd: Option<Vec<u16>>,
    environment: Option<Vec<u16>>,
    stdin: Option<Vec<u8>>,
}

impl Command {
    fn parse(lua: Lua) -> Argument<Self> {
        lua.options(2)?;
        let wide = |text: String| text.encode_utf16().chain([0]).collect();
        Ok(Self {
            line: wide(command_line(lua)?),
            cwd: lua.field(2, c"cwd", Lua::text)?.map(wide),
            environment: lua
                .field(2, c"env", Lua::strings)?
                .map(environment)
                .transpose()?,
            stdin: lua.field(2, c"stdin", Lua::bytes)?,
        })
    }
}

fn run_command(lua: Lua) -> Argument<c_int> {
    let command = Command::parse(lua)?;
    let timeout = lua.timeout(2)?;
    let result = {
        let _busy = BusyGuard::enter(lua);
        child::run(command, timeout as u32)
    };
    let (code, stdout, stderr) = match result {
        Ok(output) => output,
        Err(error) => return Ok(lua.failure(&error.to_string())),
    };
    lua.table(4);
    // SAFETY: Push one boolean directly above the new result table.
    unsafe { lua_pushboolean(lua, (code == 0).into()) };
    lua.set(c"ok");
    lua.push_integer(code as isize);
    lua.set(c"code");
    lua.push_bytes(&stdout);
    lua.set(c"stdout");
    lua.push_bytes(&stderr);
    lua.set(c"stderr");
    Ok(1)
}

extern "C-unwind" fn run(lua: Lua) -> c_int {
    lua.finish(run_command(lua))
}

extern "C-unwind" fn spawn(lua: Lua) -> c_int {
    let result = Command::parse(lua).map(|command| match child::spawn(command) {
        Ok(pid) => {
            lua.table(1);
            lua.push_integer(pid as isize);
            lua.set(c"pid");
            1
        }
        Err(error) => lua.failure(&error.to_string()),
    });
    lua.finish(result)
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_process(lua: Lua) -> c_int {
    lua.module(&[(c"run", run), (c"spawn", spawn)])
}
