//! WinHTTP 传输只持有本次请求的数据，不访问 Lua。

use std::{
    ffi::c_void,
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

pub(crate) struct Request {
    pub(crate) url: String,
    pub(crate) method: String,
    pub(crate) headers: Vec<u16>,
    pub(crate) body: Vec<u8>,
    pub(crate) timeout: i32,
    pub(crate) disable: u32,
    pub(crate) body_status: Option<u32>,
}

impl Drop for Request {
    fn drop(&mut self) {
        // 请求头可能携带授权信息，系统回调结束后再擦除临时缓冲区。
        self.headers.fill(0);
        std::hint::black_box(&self.headers);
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

pub(crate) struct Response {
    pub(crate) status: u32,
    pub(crate) headers: String,
    pub(crate) body: Vec<u8>,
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

pub(crate) struct Pending {
    tx: mpsc::SyncSender<Signal>,
    rx: mpsc::Receiver<Signal>,
}

#[cfg(test)]
impl Pending {
    #[allow(dead_code, reason = "由复用此传输的 NodeSeek 回环测试验证")]
    pub(crate) fn assert_released(self) {
        drop(self.tx);
        assert!(matches!(
            self.rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }
}

pub(crate) struct Cancel(mpsc::SyncSender<Signal>);

impl Cancel {
    pub(crate) fn cancel(&self) {
        let _ = self.0.try_send(Signal::Cancel);
    }
}

pub(crate) fn channel() -> (Cancel, Pending) {
    // 串行发起 WinHTTP 操作，最多一个完成通知和一次取消同时在途。
    let (tx, rx) = mpsc::sync_channel(2);
    (Cancel(tx.clone()), Pending { tx, rx })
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
        WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING => {
            // SAFETY: 每个成功登记的上下文由该请求的最后一次回调唯一释放。
            unsafe { drop(Box::from_raw(context as *mut mpsc::SyncSender<Signal>)) };
            return;
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // SAFETY: WinHTTP supplies a WINHTTP_ASYNC_RESULT for this notification.
            Err(unsafe { (*info.cast::<WINHTTP_ASYNC_RESULT>()).dwError })
        }
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => Ok(size),
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE
        | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Ok(0),
        _ => return,
    };
    // SAFETY: 发送端由请求持有，直到 HANDLE_CLOSING。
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

#[derive(Default)]
pub(crate) struct Client(Option<Session>);

impl Client {
    pub(crate) fn send(
        &mut self,
        req: Request,
        signals: &Pending,
        body_limit: usize,
    ) -> WinResult<Response> {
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

        let body_len = u32::try_from(req.body.len())
            .map_err(|_| Error::new(E_INVALIDARG, "body too large"))?;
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
        // 只在完整读到响应后复用连接池。失败或取消时先析构会话，等回调放行缓冲区。
        let session = match self.0.take() {
            Some(active) => active,
            None => Session::open()?,
        };
        // SAFETY: 每次异步操作完成后才重用缓冲区。取消先关闭会话等回调退出；
        // 成功复用时只剩请求独占的上下文，最终在释放客户端时等所有回调退出。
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
            if req.disable != 0 {
                WinHttpSetOption(
                    Some(request.0),
                    WINHTTP_OPTION_DISABLE_FEATURE,
                    Some(&req.disable.to_ne_bytes()),
                )?;
            }
            let previous = WinHttpSetStatusCallback(
                request.0,
                Some(completed),
                WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
                    | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
                    | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
                    | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR
                    | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING,
                0,
            );
            if previous.is_some_and(|f| f as usize == usize::MAX) {
                return Err(Error::from_thread());
            }
            // 工作线程首次得到调度前，页面可能已经关闭。
            if let Ok(Signal::Cancel) = signals.rx.try_recv() {
                return Err(cancelled());
            }
            // 保持回调上下文独立于工作线程，上一请求在后台关闭时不会写入下一请求。
            let sender = Box::new(signals.tx.clone());
            let context = (&raw const *sender) as usize;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_CONTEXT_VALUE,
                Some(&context.to_ne_bytes()),
            )?;
            WinHttpSendRequest(
                request.0,
                (!req.headers.is_empty()).then_some(req.headers.as_slice()),
                (!req.body.is_empty()).then_some(req.body.as_ptr().cast()),
                body_len,
                body_len,
                Box::into_raw(sender) as usize,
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
            if req.body_status.is_some_and(|required| status != required) {
                return Ok(Response {
                    status,
                    headers,
                    body,
                });
            }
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
            self.0 = Some(session);
            Ok(Response {
                status,
                headers,
                body,
            })
        }
    }
}
