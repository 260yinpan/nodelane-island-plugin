//! 只有四个站内读取目标。原始响应头和授权信息均不进入 Lua。
#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
#[path = "../../island-http/src/winhttp.rs"]
mod winhttp;
use super::site;
use windows::{
    Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Networking::WinHttp::{
            ERROR_WINHTTP_OPERATION_CANCELLED, ERROR_WINHTTP_TIMEOUT,
            WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES, WinHttpTimeToSystemTime,
        },
        System::{SystemInformation::GetSystemTimeAsFileTime, Time::SystemTimeToFileTime},
    },
    core::{HRESULT, HSTRING},
};
pub(crate) use winhttp::{Cancel, Pending, channel};
use winhttp::{Request, Response};

type Reply = Result<Vec<u8>, (&'static str, Option<u64>)>;
const LIMIT: usize = 1024 * 1024;
const TIMEOUT_MS: i32 = 12000;

#[cfg(test)]
pub(crate) static PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

#[derive(Default)]
pub(crate) struct Client(winhttp::Client);

impl Client {
    pub(crate) fn get(&mut self, kind: &str, session: &str, pending: &Pending) -> Reply {
        if !matches!(kind, "profile" | "at" | "reply" | "message") {
            return Err(("invalid", None));
        }
        let url = site::url(kind, None, None).ok_or(("invalid", None))?;
        #[cfg(test)]
        let url = format!(
            "http://127.0.0.1:{}{}",
            PORT.get().expect("only local fixtures"),
            url.strip_prefix("https://www.nodeseek.com").unwrap()
        );
        self.request(url, session, pending, TIMEOUT_MS)
    }

    fn request(&mut self, url: String, session: &str, pending: &Pending, timeout: i32) -> Reply {
        if session.is_empty() || !session.bytes().all(|c| c.is_ascii_graphic() && c != b';') {
            return Err(("unauthorized", None));
        }
        let profile = url.ends_with('/');
        const PREFIX: &str = "Cache-Control: no-cache, no-store\r\nPragma: no-cache\r\nCookie: ";
        let mut headers = Vec::with_capacity(PREFIX.len() + session.len() + 2);
        headers.extend(PREFIX.encode_utf16());
        headers.extend(session.encode_utf16());
        headers.extend([13, 10]);
        let req = Request {
            url,
            method: "GET".into(),
            headers,
            body: Vec::new(),
            timeout,
            disable: WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_COOKIES,
            body_status: Some(200),
        };
        let reply = self.0.send(req, pending, LIMIT).map_err(|error| {
            let reason = if error.code() == HRESULT::from_win32(ERROR_WINHTTP_TIMEOUT) {
                "timeout"
            } else if error.code() == HRESULT::from_win32(ERROR_WINHTTP_OPERATION_CANCELLED) {
                "cancelled"
            } else {
                "network"
            };
            (reason, None)
        })?;
        classify(reply, profile)
    }
}

fn classify(reply: Response, profile: bool) -> Reply {
    let header = |key: &str| {
        reply
            .headers
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value.trim())
    };
    if header("cf-mitigated") == Some("challenge") {
        return Err(("blocked", None));
    }
    let reason = match reply.status {
        200 if !profile
            && (reply.body.trim_ascii().starts_with(b"<")
                || header("content-type")
                    .and_then(|value| value.split(';').next())
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/html"))) =>
        {
            "blocked"
        }
        200 => return Ok(reply.body),
        300..=399 => match header("location").and_then(|s| s.split(['?', '#']).next()) {
            Some("/signIn.html" | "https://www.nodeseek.com/signIn.html") => "expired",
            _ => "blocked",
        },
        401 => "expired",
        403 => "blocked",
        429 => return Err(("limited", header("retry-after").and_then(retry_after))),
        _ => "network",
    };
    Err((reason, None))
}

pub(crate) fn retry_after(value: &str) -> Option<u64> {
    if value.len() > 128 || value.contains(['\r', '\n', '\0']) {
        return None;
    }
    let value = value.trim();
    // LuaJIT 的 number 在这个范围内能精确表示每一个整数毫秒。
    const MAX: u64 = (1 << 53) - 1;
    if !value.is_empty() && value.bytes().all(|c| c.is_ascii_digit()) {
        return Some(
            value
                .parse::<u64>()
                .unwrap_or(MAX)
                .saturating_mul(1000)
                .min(MAX),
        );
    }
    let mut date = SYSTEMTIME::default();
    let mut deadline = FILETIME::default();
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // SAFETY: WinHTTP 解析以 NUL 结尾的 HTTP 日期，两次转换的输出都由本栈持有。
    unsafe {
        WinHttpTimeToSystemTime(&HSTRING::from(value), &mut date).ok()?;
        SystemTimeToFileTime(&date, &mut deadline).ok()?;
        Some(
            ticks(deadline)
                .saturating_sub(ticks(GetSystemTimeAsFileTime()))
                .div_ceil(10_000)
                .min(MAX),
        )
    }
}
