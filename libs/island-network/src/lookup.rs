use std::{
    net::IpAddr,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::{
    Foundation::{IUriRuntimeClassFactory, Uri},
    Storage::Streams::{DataReader, IDataReaderFactory},
    Web::Http::{
        Filters::{
            HttpBaseProtocolFilter, HttpCacheReadBehavior, HttpCacheWriteBehavior,
            HttpCookieUsageBehavior, IHttpFilter,
        },
        HttpClient, HttpCompletionOption, HttpStatusCode, IHttpClientFactory,
    },
    Win32::{
        Foundation::{E_ABORT, E_FAIL},
        Globalization::{GEO_FRIENDLYNAME, GetGeoInfoEx},
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::{HSTRING, Interface, Result, Type, factory, h, imp::IGenericFactory},
};

pub(super) struct Lookup {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Lookup {
    pub fn start(post: impl FnOnce(&str) + Send + 'static) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let thread = thread::Builder::new()
            .name("island.network".into())
            .spawn(move || {
                let result = query(&cancel);
                if !cancel.load(Ordering::Relaxed) {
                    // 只回传校验过的结果，错误和响应原文均不进入日志。
                    post(result.as_deref().unwrap_or_default());
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn query(stop: &AtomicBool) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(4);
    // 不向 WinRT 注册指向本 DLL 的回调。所有异步阶段共用一个期限，卸载可直接唤醒等待。
    macro_rules! wait {
        ($start:expr) => {{
            if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                return Err(E_ABORT.into());
            }
            let op = $start?;
            while op.Status()?.0 == 0 {
                if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                    let _ = op.Cancel();
                    return Err(E_ABORT.into());
                }
                thread::park_timeout(Duration::from_millis(25));
            }
            op.GetResults()?
        }};
    }

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: 在工作线程释放所有 WinRT 对象后平衡本次初始化。
            unsafe { CoUninitialize() };
        }
    }
    // SAFETY: 工作线程独占本次 COM 初始化。
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    let _apartment = Apartment;
    let filter: HttpBaseProtocolFilter =
        factory::<HttpBaseProtocolFilter, IGenericFactory>()?.ActivateInstance()?;
    filter.SetAllowUI(false)?;
    filter.SetAllowAutoRedirect(false)?;
    filter.SetCookieUsageBehavior(HttpCookieUsageBehavior::NoCookies)?;
    let cache = filter.CacheControl()?;
    cache.SetReadBehavior(HttpCacheReadBehavior::NoCache)?;
    cache.SetWriteBehavior(HttpCacheWriteBehavior::NoCache)?;

    // 与媒体模块相同，直接调用局部工厂，避免静态投影缓存跨 DLL 热重载泄漏引用。
    let filter: IHttpFilter = filter.cast()?;
    // SAFETY: Create / CreateUri 的参数分别为 IHttpFilter 和固定 HSTRING，返回各自的强引用。
    let (client, uri): (HttpClient, Uri) = unsafe {
        let f = factory::<HttpClient, IHttpClientFactory>()?;
        let mut out = ptr::null_mut();
        (f.vtable().Create)(f.as_raw(), filter.as_raw(), &mut out).ok()?;
        let client = Type::from_abi(out)?;
        let f = factory::<Uri, IUriRuntimeClassFactory>()?;
        let mut out = ptr::null_mut();
        let url = h!("https://www.cloudflare.com/cdn-cgi/trace");
        (f.vtable().CreateUri)(f.as_raw(), std::mem::transmute_copy(url), &mut out).ok()?;
        (client, Type::from_abi(out)?)
    };
    let response =
        wait!(client.GetWithOptionAsync(&uri, HttpCompletionOption::ResponseHeadersRead));
    if response.StatusCode()? != HttpStatusCode::Ok {
        return Err(E_FAIL.into());
    }
    let input = wait!(response.Content()?.ReadAsInputStreamAsync());
    // SAFETY: 工厂在 input 的有效期内返回拥有该输入流的 DataReader。
    let reader: DataReader = unsafe {
        let f = factory::<DataReader, IDataReaderFactory>()?;
        let mut out = ptr::null_mut();
        (f.vtable().CreateDataReader)(f.as_raw(), input.as_raw(), &mut out).ok()?;
        Type::from_abi(out)?
    };
    // 默认等待读满或 EOF；多读一字节辨别超限，禁止对未知长度的响应整包分配。
    let mut body = [0; 4096];
    let len = wait!(reader.LoadAsync(body.len() as u32 + 1)) as usize;
    let data = body.get_mut(..len).ok_or(E_FAIL)?;
    reader.ReadBytes(data)?;
    parse(data).ok_or_else(|| E_FAIL.into())
}

fn parse(data: &[u8]) -> Option<String> {
    let body = str::from_utf8(data).ok()?;
    let field = |prefix: &str| body.lines().find_map(|s| s.strip_prefix(prefix));
    let ip = field("ip=")?.parse::<IpAddr>().ok()?;
    let code = field("loc=")?;
    if code.len() != 2 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    // 只接受两个大写字母，本地解析显示名，系统不认识的地区保留原代码。
    let mut name = [0; 128];
    // SAFETY: 地区码以 NUL 结尾，输出长度由切片提供。
    unsafe { GetGeoInfoEx(&HSTRING::from(code), GEO_FRIENDLYNAME, Some(&mut name)) };
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    let country = if end > 0 {
        String::from_utf16_lossy(&name[..end])
    } else {
        code.to_owned()
    };
    Some(format!("{ip}\n{country}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_only_returns_the_address_and_localized_region() {
        let parsed = parse(b"fl=x\r\nip=2001:db8::1\r\nloc=CN\r\ntls=y\r\n").unwrap();
        let (ip, country) = parsed.split_once('\n').unwrap();
        assert_eq!(ip, "2001:db8::1");
        assert!(!country.is_empty() && !country.contains('\n'));
        assert!(parse(b"ip=203.0.113.1\nloc=US\n").is_some());
        for data in [
            "",
            "ip=bad\nloc=CN",
            "ip=203.0.113.1",
            "ip=203.0.113.1\nloc=ABCD",
        ] {
            assert!(parse(data.as_bytes()).is_none());
        }
    }
}
