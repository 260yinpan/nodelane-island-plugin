//! 同步与可取消的异步请求共用 WinHTTP 传输和 Lua 编解码。

mod lua;
mod worker;

use lua::{Argument, BusyGuard, Lua, TABLE};
use std::{
    ffi::{c_int, c_void},
    fmt::Write,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr, slice,
    sync::mpsc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, ERROR_INSUFFICIENT_BUFFER, HANDLE},
        Networking::WinHttp::*,
        System::Threading::{CreateEventW, INFINITE, WaitForSingleObject},
    },
    core::{Error, HRESULT, PCWSTR, PWSTR, Result as WinResult, w},
};

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_rawset(l: Lua, index: c_int);
}

struct Request {
    url: String,
    method: String,
    headers: String,
    body: Vec<u8>,
    timeout: i32,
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
            headers,
            timeout: lua.timeout(options)?,
        })
    }
}

struct Internet(*mut c_void);

impl Internet {
    fn take(handle: *mut c_void) -> WinResult<Self> {
        if handle.is_null() {
            Err(Error::from_thread())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: Each non-null HINTERNET is owned once; closing cancels a pending request.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

struct Response {
    status: u32,
    headers: String,
    body: Vec<u8>,
}

// WinHTTP signals this event after the session's final callback has returned.
// Field order closes the session before waiting, including on cancellation.
struct Session {
    handle: Internet,
    _drain: CallbackDrain,
}

struct CallbackDrain(OwnedHandle);

impl Drop for CallbackDrain {
    fn drop(&mut self) {
        // SAFETY: WinHTTP owns the signal and this object keeps the event handle live.
        unsafe {
            WaitForSingleObject(HANDLE(self.0.as_raw_handle()), INFINITE);
        }
    }
}

impl Session {
    fn open() -> WinResult<Self> {
        // SAFETY: WinHTTP copies the event handle value. Arm the drain only after
        // registration succeeds and before installing any callbacks on child handles.
        unsafe {
            let handle = Internet::take(WinHttpOpen(
                w!("Island"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                WINHTTP_FLAG_ASYNC,
            ))?;
            let event =
                OwnedHandle::from_raw_handle(CreateEventW(None, true, false, PCWSTR::null())?.0);
            let value = (event.as_raw_handle() as usize).to_ne_bytes();
            WinHttpSetOption(
                Some(handle.0),
                WINHTTP_OPTION_UNLOAD_NOTIFY_EVENT,
                Some(&value),
            )?;
            Ok(Self {
                handle,
                _drain: CallbackDrain(event),
            })
        }
    }
}

enum Signal {
    Completed(Result<u32, u32>),
    Cancel,
}

struct Signals {
    tx: mpsc::SyncSender<Signal>,
    rx: mpsc::Receiver<Signal>,
}

impl Signals {
    fn new() -> Self {
        // 串行发起 WinHTTP 操作，最多一个完成通知和一次取消同时在途。
        let (tx, rx) = mpsc::sync_channel(2);
        Self { tx, rx }
    }
}

unsafe extern "system" fn completed(
    _: *mut c_void,
    context: usize,
    status: u32,
    info: *mut c_void,
    size: u32,
) {
    if context == 0 {
        return;
    }
    let result = match status {
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // SAFETY: WinHTTP supplies a WINHTTP_ASYNC_RESULT for this notification.
            Err(unsafe { (*info.cast::<WINHTTP_ASYNC_RESULT>()).dwError })
        }
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => Ok(size),
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE
        | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Ok(0),
        _ => return,
    };
    // SAFETY: SendRequest 传入的发送端一直存活到会话的最后一个回调退出。
    let sender = unsafe { &*(context as *const mpsc::SyncSender<Signal>) };
    let _ = sender.try_send(Signal::Completed(result));
}

fn response_headers(request: &Internet) -> WinResult<String> {
    let mut bytes = 0;
    // SAFETY: A null buffer queries the required byte count, including the terminator.
    let probe = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_RAW_HEADERS_CRLF,
            PCWSTR::null(),
            None,
            &mut bytes,
            ptr::null_mut(),
        )
    };
    if let Err(error) = probe
        && error.code() != ERROR_INSUFFICIENT_BUFFER.to_hresult()
    {
        return Err(error);
    }
    let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
    // SAFETY: The aligned buffer has at least the requested byte capacity.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_RAW_HEADERS_CRLF,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast()),
            &mut bytes,
            ptr::null_mut(),
        )?;
    }
    Ok(String::from_utf16_lossy(&buf[..bytes as usize / 2]))
}

fn send(req: Request, signals: &Signals, body_limit: usize) -> WinResult<Response> {
    let deadline = Instant::now() + Duration::from_millis(req.timeout as u64);
    // Fragments are local to the client. WinHttpCrackUrl splits host, port, path and query.
    let url: Vec<_> = req
        .url
        .split('#')
        .next()
        .unwrap_or_default()
        .encode_utf16()
        .collect();
    if url.is_empty() {
        return Err(Error::new(E_INVALIDARG, "empty URL"));
    }
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        dwHostNameLength: u32::MAX,
        dwUrlPathLength: u32::MAX,
        dwExtraInfoLength: u32::MAX,
        ..Default::default()
    };
    // SAFETY: WinHTTP returns counted component slices into the still-live URL allocation.
    unsafe {
        WinHttpCrackUrl(&url, 0, &mut parts)?;
    }
    let component = |p: PWSTR, count: u32| {
        if count == 0 {
            return &[][..];
        }
        // SAFETY: Called only with pointer/length pairs returned from this URL above.
        unsafe { slice::from_raw_parts(p.0, count as usize) }
    };
    let mut host = component(parts.lpszHostName, parts.dwHostNameLength).to_vec();
    host.push(0);
    let mut path = component(parts.lpszUrlPath, parts.dwUrlPathLength).to_vec();
    if path.is_empty() {
        path.push(u16::from(b'/'));
    }
    path.extend_from_slice(component(parts.lpszExtraInfo, parts.dwExtraInfoLength));
    path.push(0);
    let flags = match parts.nScheme {
        WINHTTP_INTERNET_SCHEME_HTTPS => WINHTTP_FLAG_SECURE,
        WINHTTP_INTERNET_SCHEME_HTTP => WINHTTP_OPEN_REQUEST_FLAGS(0),
        _ => return Err(Error::new(E_INVALIDARG, "expected an HTTP or HTTPS URL")),
    };
    let method: Vec<_> = req.method.encode_utf16().chain([0]).collect();
    let headers: Vec<_> = req.headers.encode_utf16().collect();
    let body_len =
        u32::try_from(req.body.len()).map_err(|_| Error::new(E_INVALIDARG, "body too large"))?;
    // 取消也要等系统回调结束后才能释放上传和读取缓冲区。
    let mut chunk = [0u8; 16 * 1024];
    let cancelled = || Error::from(HRESULT::from_win32(ERROR_WINHTTP_OPERATION_CANCELLED));
    let wait = || -> WinResult<u32> {
        let timeout = || Error::from(HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT));
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or_else(timeout)?;
        match signals.rx.recv_timeout(remaining) {
            Ok(Signal::Completed(result)) => {
                result.map_err(|code| Error::from(HRESULT::from_win32(code)))
            }
            // 直接退出，由拥有句柄的线程关闭请求并等待 WinHTTP 放行 DLL。
            Ok(Signal::Cancel) => Err(cancelled()),
            Err(_) => Err(timeout()),
        }
    };
    let session = Session::open()?;
    // SAFETY: All strings are terminated where required. Each request operation completes
    // before starting the next one. On every exit the handles close and callbacks drain
    // before the borrowed context and buffers can drop or Lua can unload this DLL.
    unsafe {
        let connection = Internet::take(WinHttpConnect(
            session.handle.0,
            PCWSTR(host.as_ptr()),
            parts.nPort,
            0,
        ))?;
        let request = Internet::take(WinHttpOpenRequest(
            connection.0,
            PCWSTR(method.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        ))?;
        // 自动跳转可能把插件自定义凭据头转发到其他来源。同步和异步都把 3xx 交给调用方。
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
        )?;
        let previous = WinHttpSetStatusCallback(
            request.0,
            Some(completed),
            WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
                | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
                | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
                | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR,
            0,
        );
        if previous.is_some_and(|f| f as usize == usize::MAX) {
            return Err(Error::from_thread());
        }
        // 工作线程首次得到调度前，页面可能已经关闭。
        if let Ok(Signal::Cancel) = signals.rx.try_recv() {
            return Err(cancelled());
        }
        WinHttpSendRequest(
            request.0,
            (!headers.is_empty()).then_some(headers.as_slice()),
            (!req.body.is_empty()).then_some(req.body.as_ptr().cast()),
            body_len,
            body_len,
            (&raw const signals.tx) as usize,
        )?;
        wait()?;
        WinHttpReceiveResponse(request.0, ptr::null_mut())?;
        wait()?;
        let mut status = 0u32;
        let mut size = size_of_val(&status) as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            ptr::null_mut(),
        )?;
        let headers = response_headers(&request)?;
        let mut body = Vec::new();
        loop {
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                ptr::null_mut(),
            )?;
            let read = wait()?;
            if read == 0 {
                break;
            }
            if body.len() + read as usize > body_limit {
                return Err(Error::new(E_FAIL, "HTTP response too large"));
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
        Ok(Response {
            status,
            headers,
            body,
        })
    }
}

fn perform(lua: Lua, call: Call) -> Argument<c_int> {
    let request = Request::parse(lua, call)?;
    let result = {
        let _busy = BusyGuard::enter(lua);
        send(request, &Signals::new(), usize::MAX)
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
