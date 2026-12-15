//! 站内请求。每个账号独占 libcurl 连接池，原始响应和凭据不进入 Lua。
#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;

use super::{session, site};
use curl::{
    easy::{Easy2, Handler, HttpVersion, List, WriteError},
    multi::{Multi, MultiWaker},
};
use std::{
    ffi::CString,
    sync::mpsc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

type Failure = (&'static str, Option<u64>);
type Reply<T = Response> = Result<T, Failure>;
const NETWORK: Failure = ("network", None);
const TIMEOUT: Failure = ("timeout", None);
const CANCELLED: Failure = ("cancelled", None);
const TIMEOUT_MS: u64 = 12000;

#[cfg(test)]
pub(crate) static PORT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

pub(crate) struct Client(Multi);
pub(crate) struct Cancel(mpsc::SyncSender<()>, MultiWaker);
pub(crate) type Pending = mpsc::Receiver<()>;

impl Cancel {
    pub(crate) fn cancel(&self) {
        // 信号属于本次请求；连接池可复用，旧唤醒不会取消下一次传输。
        let _ = self.0.try_send(());
        let _ = self.1.wakeup();
    }
}

impl Default for Client {
    fn default() -> Self {
        Self(Multi::new())
    }
}

impl Client {
    pub(crate) fn channel(&self) -> (Cancel, Pending) {
        let (tx, rx) = mpsc::sync_channel(1);
        (Cancel(tx, self.0.waker()), rx)
    }

    pub(crate) fn send(
        &mut self,
        kind: &str,
        grant: &session::Grant,
        pending: &Pending,
    ) -> Reply<(String, Option<session::Cookies>)> {
        if !site::request_kind(kind) {
            return Err(("invalid", None));
        }
        let deadline = Instant::now() + Duration::from_millis(TIMEOUT_MS);
        let mut cookies = None;
        // 本人流水满页且全是今天时才翻页。共享时限，查不完不能当作未签到。
        for page in 1..=10 {
            let number = (page > 1).then(|| page.to_string());
            let url = site::url(kind, number.as_deref(), None).ok_or(("invalid", None))?;
            #[cfg(test)]
            let url = format!(
                "http://www.nodeseek.com:{}{}",
                PORT.get().expect("only local fixtures"),
                url.strip_prefix("https://www.nodeseek.com").unwrap()
            );
            let response = self.request(kind, &url, grant, cookies.as_ref(), pending, deadline)?;
            // 网站也可能在 HTTP 200 的 JSON 中报告限流，仍须遵守响应头的等待时间。
            let data = site::parse(kind, &response.body).map_err(|err| (err, response.retry))?;
            cookies = response.cookies.or(cookies);
            if data["more"] != true {
                return Ok((data.to_string(), cookies));
            }
        }
        Err(("invalid", None))
    }

    fn request(
        &mut self,
        kind: &str,
        url: &str,
        grant: &session::Grant,
        cookies: Option<&session::Cookies>,
        pending: &Pending,
        deadline: Instant,
    ) -> Reply {
        let mut delays = [600, 1200].into_iter();
        loop {
            if pending.try_recv().is_ok() {
                return Err(CANCELLED);
            }
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(TIMEOUT)?;
            let (session, agent) = grant.headers().map_err(|err| (err, None))?;
            let mut easy = request(kind, url, session, agent, remaining).map_err(|_| NETWORK)?;
            for line in cookies.unwrap_or(&grant.cookies).lines() {
                easy.cookie_list(line).map_err(|_| NETWORK)?;
            }
            let response = self.transfer(easy, pending, deadline)?;
            // 只对瞬时网关错误做两次可取消的退避；验证、限流和传输超时不能重放。
            if (502..=504).contains(&response.status) && !response.mitigated {
                if response.retry.is_some() {
                    return Err(("limited", response.retry));
                }
                // 签到可能已在站点生效，网关错误只能回查，不能重发 POST。
                if !site::sign(kind)
                    && let Some(ms) = delays.next()
                {
                    let delay = Duration::from_millis(ms);
                    if Instant::now() + delay >= deadline {
                        return Err(TIMEOUT);
                    }
                    if pending.recv_timeout(delay).is_ok() {
                        return Err(CANCELLED);
                    }
                    continue;
                }
            }
            classify(&response, kind == "profile")?;
            return Ok(response);
        }
    }

    fn transfer(&self, easy: Easy2<Response>, pending: &Pending, deadline: Instant) -> Reply {
        let mut handle = self.0.add2(easy).map_err(|_| NETWORK)?;
        // 仅工作线程操作句柄。中止时先从 Multi 注销请求，空闲时不轮询。
        loop {
            if pending.try_recv().is_ok() {
                return Err(CANCELLED);
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .ok_or(TIMEOUT)?;
            if self.0.perform().map_err(|_| NETWORK)? == 0 {
                break;
            }
            self.0.poll(&mut [], left).map_err(|_| NETWORK)?;
        }
        let mut result = None;
        self.0.messages(|msg| {
            if let Some(done) = msg.result_for2(&handle) {
                result = Some(done);
            }
        });
        let mut response = std::mem::take(handle.get_mut());
        // 拒绝页在响应头结束处主动中止，不下载正文。其他传输错误不能当成完整回复。
        if let Err(error) = result.ok_or(NETWORK)?
            && !(error.is_write_error() && response.stop_at_headers())
        {
            return Err(if error.is_operation_timedout() {
                TIMEOUT
            } else {
                NETWORK
            });
        }
        // CONNECT 被代理拒绝时也收到响应头，此时源站状态码为零，不能撤销站内授权。
        if handle.response_code().map_err(|_| NETWORK)? != response.status {
            return Err(NETWORK);
        }
        // 只在完整的成功响应后取回 libcurl 合并、过期处理后的同站 Cookie。
        if response.status == 200
            && let Some(cookies) = &mut response.cookies
        {
            let mut easy = self.0.remove2(handle).map_err(|_| NETWORK)?;
            for line in &easy.cookies().map_err(|_| NETWORK)? {
                if let Ok(line) = std::str::from_utf8(line) {
                    cookies.add(line);
                }
            }
        }
        Ok(response)
    }
}

fn request(
    kind: &str,
    url: &str,
    session: &str,
    agent: &str,
    timeout: Duration,
) -> Result<Easy2<Response>, curl::Error> {
    let mut easy = Easy2::new(Response::default());
    easy.url(url)?;
    easy.http_version(HttpVersion::V2TLS)?;
    easy.timeout(timeout)?;
    easy.follow_location(false)?;
    easy.accept_encoding("")?;
    easy.useragent(agent)?;
    easy.cookie_file("")?;
    easy.cookie(session)?;
    easy.referer(match kind {
        "message" => "https://www.nodeseek.com/notification",
        "attendance" => "https://www.nodeseek.com/credit",
        _ => "https://www.nodeseek.com/",
    })?;
    #[cfg(test)]
    {
        easy.proxy("")?;
        // 保留 Cookie 的目标域名，测试流量始终发往本机夹具。
        let mut local = List::new();
        local.append("www.nodeseek.com::127.0.0.1:")?;
        easy.connect_to(local)?;
    }
    let mut headers = List::new();
    headers.append("Accept-Language: zh-CN,zh;q=0.9,en;q=0.8")?;
    headers.append("Cache-Control: no-cache, no-store")?;
    headers.append("Sec-Fetch-Site: same-origin")?;
    if site::sign(kind) {
        // 两种签到都是同源空 POST；不用旧连接，避免连接失效时 libcurl 自动重放。
        easy.fresh_connect(true)?;
        easy.post(true)?;
        easy.post_field_size(0)?;
        headers.append("Origin: https://www.nodeseek.com")?;
        headers.append("Content-Type:")?;
    }
    if kind == "profile" {
        headers.append("Accept: text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8")?;
        headers.append("Sec-Fetch-Dest: document")?;
        headers.append("Sec-Fetch-Mode: navigate")?;
        headers.append("Upgrade-Insecure-Requests: 1")?;
    } else {
        headers.append("Accept: application/json, text/plain, */*")?;
        headers.append("X-Requested-With: XMLHttpRequest")?;
        headers.append("Sec-Fetch-Dest: empty")?;
        headers.append("Sec-Fetch-Mode: cors")?;
    }
    easy.http_headers(headers)?;
    Ok(easy)
}

#[derive(Default)]
struct Response {
    status: u32,
    html: bool,
    login: bool,
    mitigated: bool,
    retry: Option<u64>,
    body: Vec<u8>,
    cookies: Option<session::Cookies>,
}

impl Response {
    fn stop_at_headers(&self) -> bool {
        self.status >= 300 || self.mitigated
    }
}

impl Handler for Response {
    fn header(&mut self, data: &[u8]) -> bool {
        let line = data.trim_ascii();
        if line.is_empty() {
            return !self.stop_at_headers();
        }
        if line.starts_with(b"HTTP/") {
            // CONNECT 和 1xx 可能先于真正的响应到达，只认最后一组头。
            *self = Self::default();
            let Some(status) = std::str::from_utf8(line)
                .ok()
                .and_then(|s| s.split_ascii_whitespace().nth(1)?.parse().ok())
            else {
                return false;
            };
            self.status = status;
        } else if let Ok(line) = std::str::from_utf8(line)
            && let Some((name, value)) = line.split_once(':')
        {
            let value = value.trim();
            if name.eq_ignore_ascii_case("cf-mitigated") {
                self.mitigated = true;
            } else if name.eq_ignore_ascii_case("set-cookie") {
                self.cookies = Some(session::Cookies::default());
            } else if name.eq_ignore_ascii_case("retry-after") {
                self.retry = retry_after(value);
            } else if name.eq_ignore_ascii_case("location") {
                self.login = matches!(
                    value.split(['?', '#']).next(),
                    Some("/signIn.html" | "https://www.nodeseek.com/signIn.html")
                );
            } else if name.eq_ignore_ascii_case("content-type") {
                self.html = value
                    .split(';')
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"));
            }
        }
        true
    }

    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        // libcurl 在回调前解压，限制实际解析的字节数。
        if data.len() > site::LIMIT - self.body.len() {
            return Ok(0);
        }
        self.body.extend_from_slice(data);
        Ok(data.len())
    }
}

fn classify(reply: &Response, profile: bool) -> Result<(), Failure> {
    if reply.mitigated {
        return Err(("blocked", None));
    }
    let reason = match reply.status {
        200 if !profile && (reply.html || reply.body.trim_ascii().starts_with(b"<")) => "blocked",
        200 => return Ok(()),
        300..=399 if reply.login => "expired",
        300..=399 | 403 => "blocked",
        401 => "expired",
        429 => return Err(("limited", reply.retry)),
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
    let until = Duration::from_secs(unix_seconds(value)?);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(
        until
            .saturating_sub(now)
            .as_nanos()
            .div_ceil(1_000_000)
            .min(MAX as u128) as u64,
    )
}

pub(crate) fn unix_seconds(value: &str) -> Option<u64> {
    let date = CString::new(value).ok()?;
    // SAFETY: libcurl 同步解析以 NUL 结尾的日期；第二参数已弃用，按约定传空。
    let seconds = unsafe { curl_sys::curl_getdate(date.as_ptr(), std::ptr::null()) };
    seconds.try_into().ok()
}
