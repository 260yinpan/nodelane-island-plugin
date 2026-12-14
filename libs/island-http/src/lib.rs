//! 同步与可取消的异步请求共用 WinHTTP 传输和 Lua 编解码。

mod lua;
mod winhttp;
mod worker;

use lua::{Argument, BusyGuard, Lua, TABLE};
use std::{ffi::c_int, fmt::Write};
use windows::{
    Win32::Networking::WinHttp::ERROR_WINHTTP_TIMEOUT,
    core::{HRESULT, Result as WinResult},
};
use winhttp::{Client, Request, Response, channel};

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_rawset(l: Lua, index: c_int);
}

enum Call {
    Request,
    Get,
    Post,
}

fn token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

impl Request {
    fn parse(lua: Lua, call: Call) -> Argument<Self> {
        let (url, method, body, options) = match call {
            Call::Request => (
                lua.field(1, c"url", Lua::text)?
                    .ok_or(c"request requires a URL")?,
                lua.field(1, c"method", Lua::text)?
                    .unwrap_or_else(|| "GET".into()),
                lua.field(1, c"body", Lua::bytes)?.unwrap_or_default(),
                1,
            ),
            Call::Get => (lua.text(1)?, "GET".into(), Vec::new(), 2),
            Call::Post => {
                let (body, options) = match lua.kind(2) {
                    TABLE => (Vec::new(), 2),
                    -1 | 0 => (Vec::new(), 3),
                    _ => (lua.bytes(2)?, 3),
                };
                (lua.text(1)?, "POST".into(), body, options)
            }
        };
        lua.options(options)?;
        if !token(&method) {
            return Err(c"invalid HTTP method");
        }
        let mut headers = String::new();
        for (name, value) in lua
            .field(options, c"headers", Lua::strings)?
            .unwrap_or_default()
        {
            if !token(&name) || value.contains(['\r', '\n']) {
                return Err(c"invalid HTTP header");
            }
            write!(headers, "{name}: {value}\r\n").expect("writing into a String cannot fail");
        }
        Ok(Self {
            url,
            method,
            body,
            headers: headers.encode_utf16().collect(),
            timeout: lua.timeout(options)?,
            disable: 0,
            body_status: None,
        })
    }
}

fn perform(lua: Lua, call: Call) -> Argument<c_int> {
    let request = Request::parse(lua, call)?;
    let result = {
        let _busy = BusyGuard::enter(lua);
        Client::default().send(request, &channel().1, usize::MAX)
    };
    Ok(push_result(lua, result))
}

fn push_result(lua: Lua, result: WinResult<Response>) -> c_int {
    let response = match result {
        Ok(response) => response,
        Err(error) => {
            if error.code() == HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT) {
                return lua.failure("timeout");
            }
            return lua.failure(&error.to_string());
        }
    };
    lua.table(4);
    lua.push_integer(response.status as isize);
    lua.set(c"status");
    lua.push_bytes(&response.body);
    lua.set(c"body");
    let mut cookies = Vec::new();
    lua.table(0);
    for line in response.headers.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim_matches([' ', '\t', '\r']);
            // Set-Cookie 可以重复，Expires 自身含逗号，不能拼接后再拆分。
            if name.eq_ignore_ascii_case("set-cookie") {
                cookies.push(value);
            }
            lua.push_bytes(name.to_ascii_lowercase().as_bytes());
            lua.push_bytes(value.as_bytes());
            // SAFETY: The header table is below its string key and value.
            unsafe { lua_rawset(lua, -3) };
        }
    }
    lua.set(c"headers");
    if !cookies.is_empty() {
        lua.table(0);
        for (i, cookie) in cookies.into_iter().enumerate() {
            lua.push_integer((i + 1) as isize);
            lua.push_bytes(cookie.as_bytes());
            // SAFETY: 栈顶为索引和值，-3 是上面创建的数组。
            unsafe { lua_rawset(lua, -3) };
        }
        lua.set(c"set_cookies");
    }
    1
}

extern "C-unwind" fn request(lua: Lua) -> c_int {
    lua.finish(perform(lua, Call::Request))
}
extern "C-unwind" fn get(lua: Lua) -> c_int {
    lua.finish(perform(lua, Call::Get))
}
extern "C-unwind" fn post(lua: Lua) -> c_int {
    lua.finish(perform(lua, Call::Post))
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_http(lua: Lua) -> c_int {
    lua.module(&[
        (c"request", request),
        (c"get", get),
        (c"post", post),
        (c"request_async", worker::start),
    ]);
    worker::install(lua)
}
