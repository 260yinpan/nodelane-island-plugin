//! 仅在用户发起登录并同步后，从专属官网窗口识别登录结果。
use super::{Bridge, session, site, wake};
use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
    sync::mpsc,
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, E_ACCESSDENIED, E_FAIL, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT,
            WPARAM,
        },
        System::{
            Com::{CoTaskMemFree, IStream},
            LibraryLoader::GetModuleHandleW,
            Threading::{
                GetCurrentThreadId, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
            },
        },
        UI::{
            Shell::{IStream_Read, IStream_Size},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, Result as WinResult, w},
};

const ORIGIN: &str = "https://www.nodeseek.com/";
type Approval = std::result::Result<session::Grant, &'static str>;
#[cfg(test)]
pub(super) static ENVIRONMENTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

thread_local! {
    static CLOSED_WINDOW: Cell<bool> = const { Cell::new(false) };
    static RESIZED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 此线程只创建一扇顶层窗口，回调中不等待或重入浏览器控制器。
    unsafe {
        match message {
            WM_CLOSE => {
                CLOSED_WINDOW.set(true);
                let _ = ShowWindow(window, SW_HIDE);
            }
            WM_SIZE => RESIZED.set(true),
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
        wake(GetCurrentThreadId());
        LRESULT(0)
    }
}

struct Frame {
    window: HWND,
    class: HSTRING,
    instance: HINSTANCE,
}

impl Frame {
    fn new() -> WinResult<Self> {
        // SAFETY: 每线程单独注册类，窗口初始隐藏，在插件卸载前成对注销。
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = HSTRING::from(format!("Island.NodeSeek.{}", GetCurrentThreadId()));
            let definition = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: PCWSTR(class.as_ptr()),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            if RegisterClassW(&definition) == 0 {
                return Err(windows::core::Error::from_thread());
            }
            let mut frame = Self {
                window: HWND::default(),
                class,
                instance,
            };
            frame.window = CreateWindowExW(
                Default::default(),
                &frame.class,
                w!("NodeSeek · 登录后自动同步 · www.nodeseek.com"),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                None,
                None,
                Some(instance),
                None,
            )?;
            Ok(frame)
        }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: 当前线程独占窗口与类，控制器已先关闭。
        unsafe {
            if !self.window.is_invalid() {
                let _ = DestroyWindow(self.window);
            }
            let _ = UnregisterClassW(&self.class, Some(self.instance));
        }
    }
}

fn environment(path: &Path) -> WinResult<ICoreWebView2Environment> {
    #[cfg(test)]
    ENVIRONMENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = mpsc::channel();
    let handler =
        CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
            let _ = tx.send(result.and_then(|_| env.ok_or(E_FAIL.into())));
            Ok(())
        }));
    let options: ICoreWebView2EnvironmentOptions = CoreWebView2EnvironmentOptions::default().into();
    // SAFETY: 只在当前 STA 使用专属目录，创建完成回调不执行其他 COM 调用。
    unsafe {
        options
            .cast::<ICoreWebView2EnvironmentOptions2>()?
            .SetExclusiveUserDataFolderAccess(true)?;
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(path),
            &options,
            &handler,
        )?;
    }
    let env = wait_with_pump(rx).map_err(|_| E_FAIL)??;
    let mut actual = PWSTR::null();
    // SAFETY: WebView2 返回 CoTaskMem 字符串；校验策略/环境变量没有重定向用户目录。
    unsafe {
        env.cast::<ICoreWebView2Environment7>()?
            .UserDataFolder(&mut actual)?
    };
    if Path::new(&take_pwstr(actual)) != path {
        return Err(E_ACCESSDENIED.into());
    }
    Ok(env)
}

struct View(ICoreWebView2Controller);

impl View {
    fn create(env: &ICoreWebView2Environment, window: HWND) -> WinResult<Self> {
        let (tx, rx) = mpsc::channel();
        let handler =
            CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, view| {
                let _ = tx.send(result.and_then(|_| view.ok_or(E_FAIL.into())));
                Ok(())
            }));
        // SAFETY: 当前 STA 父窗口持续存在直到所有控制器关闭。
        unsafe { env.CreateCoreWebView2Controller(window, &handler)? };
        let view = Self(wait_with_pump(rx).map_err(|_| E_FAIL)??);
        // SAFETY: 完成安全设置之前不显示或导航。
        unsafe { view.0.SetIsVisible(false)? };
        Ok(view)
    }

    fn resize(&self, frame: &Frame) -> WinResult<()> {
        let mut bounds = RECT::default();
        // SAFETY: 使用当前父窗口客户区大小，坐标为物理像素。
        unsafe {
            GetClientRect(frame.window, &mut bounds)?;
            self.0.SetBounds(bounds)
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: 控制器为当前 STA 线程私有，关闭会注销全部关联的事件处理程序。
        unsafe {
            let _ = self.0.Close();
        }
    }
}

struct BrowserExit(HANDLE);

impl Drop for BrowserExit {
    fn drop(&mut self) {
        // SAFETY: 等待本窗口的浏览器释放专属资料，超时由退出清理的错误路径接管。
        unsafe {
            WaitForSingleObject(self.0, 2000);
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Clone, Copy)]
enum Login {
    Waiting,
    SignedIn,
    Saving,
    Failed,
}

pub(super) struct Page {
    view: View,
    frame: Frame,
    _env: ICoreWebView2Environment,
    _exit: BrowserExit,
    login: Rc<Cell<Login>>,
    completed: Rc<RefCell<Option<Approval>>>,
}

impl Page {
    pub(super) fn open(id: &str, url: &str, bridge: &Bridge) -> WinResult<Self> {
        if !bridge.opening() || !navigation(url) {
            return Err(E_ACCESSDENIED.into());
        }
        CLOSED_WINDOW.set(false);
        let path = session::browser_folder(id).map_err(|_| E_ACCESSDENIED)?;
        let env = environment(&path)?;
        if !bridge.opening() {
            return Err(E_ACCESSDENIED.into());
        }
        let frame = Frame::new()?;
        let view = View::create(&env, frame.window)?;
        // SAFETY: 专属 STA 的控制器在窗口策略及用户目录验证通过前不显示、不导航。
        unsafe {
            let core = view.0.CoreWebView2()?;
            restrict(&env, &core)?;
            let login = detect_login(&core)?;
            let mut pid = 0;
            core.BrowserProcessId(&mut pid)?;
            let exit = BrowserExit(OpenProcess(PROCESS_SYNCHRONIZE, false, pid)?);
            if !bridge.opening() || CLOSED_WINDOW.get() {
                return Err(E_ACCESSDENIED.into());
            }
            view.resize(&frame)?;
            core.Navigate(&HSTRING::from(url))?;
            view.0.SetIsVisible(true)?;
            let _ = ShowWindow(frame.window, SW_SHOW);
            let _ = SetForegroundWindow(frame.window);
            let _ = view
                .0
                .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            Ok(Self {
                view,
                frame,
                _env: env,
                _exit: exit,
                login,
                completed: Rc::default(),
            })
        }
    }

    pub(super) fn poll(&mut self) -> Option<Approval> {
        if CLOSED_WINDOW.take() {
            return Some(Err("cancelled"));
        }
        if RESIZED.take() && self.view.resize(&self.frame).is_err() {
            return Some(Err("unavailable"));
        }
        // 只认首次成功，页面接连跳转时也只发起一次保存。
        match self.login.get() {
            Login::Waiting => None,
            Login::Failed => Some(Err("unavailable")),
            Login::SignedIn => {
                self.login.set(Login::Saving);
                self.confirm().err().map(|_| Err("unavailable"))
            }
            Login::Saving => self.completed.borrow_mut().take(),
        }
    }

    fn confirm(&self) -> WinResult<()> {
        let completed = self.completed.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(move |status, list| {
            let result = match (status, list) {
                (Ok(()), Some(list)) => authorized(&list).map_err(|_| "unavailable"),
                _ => Err("unavailable"),
            };
            *completed.borrow_mut() = Some(result);
            // SAFETY: 只唤醒同一登录窗口的 STA，由外层消息泵复核当前代次及用户意图。
            wake(unsafe { GetCurrentThreadId() });
            Ok(())
        }));
        // SAFETY: 仅在本人登录的页面已识别后，复核当前窗口仍处于官网。
        unsafe {
            let core = self.view.0.CoreWebView2()?;
            let mut source = PWSTR::null();
            core.Source(&mut source)?;
            if !navigation(&take_pwstr(source)) {
                return Err(E_ACCESSDENIED.into());
            }
            core.cast::<ICoreWebView2_2>()?
                .CookieManager()?
                .GetCookies(w!("https://www.nodeseek.com/"), &handler)
        }
    }
}

fn authorized(list: &ICoreWebView2CookieList) -> WinResult<session::Grant> {
    let mut count = 0;
    // SAFETY: WebView2 回调只在创建该专属登录窗口的 STA 上执行，临时字符串按约定释放。
    unsafe {
        list.Count(&mut count)?;
        for i in 0..count {
            let item = list.GetValueAtIndex(i)?;
            let mut text = PWSTR::null();
            item.Name(&mut text)?;
            let name = take_pwstr(text);
            if !matches!(name.as_str(), "session" | "token") {
                continue;
            }
            item.Domain(&mut text)?;
            let domain = take_pwstr(text);
            item.Path(&mut text)?;
            let path = take_pwstr(text);
            if !matches!(
                domain.as_str(),
                "www.nodeseek.com" | ".www.nodeseek.com" | ".nodeseek.com"
            ) || path != "/"
            {
                continue;
            }
            let mut temporary = BOOL::default();
            item.IsSession(&mut temporary)?;
            let mut end = 0.0;
            if !temporary.as_bool() {
                item.Expires(&mut end)?;
                if !end.is_finite() || end < 1.0 {
                    continue;
                }
            }
            item.Value(&mut text)?;
            if text.is_null() {
                continue;
            }
            let value = std::slice::from_raw_parts_mut(text.0, text.len());
            let grant = session::Grant::new(&name, value, end as u64);
            for ch in value {
                std::ptr::write_volatile(ch, 0);
            }
            CoTaskMemFree(Some(text.0.cast()));
            if let Ok(grant) = grant {
                return Ok(grant);
            }
        }
    }
    Err(E_ACCESSDENIED.into())
}

fn navigation(uri: &str) -> bool {
    uri.starts_with(ORIGIN)
}

fn resource(uri: &str) -> bool {
    // Turnstile 用空白子框架、内联文档和验证子域；顶层导航和授权仍只认 NodeSeek。
    navigation(uri)
        || matches!(uri, "about:blank" | "about:srcdoc")
        || uri.starts_with("https://challenges.cloudflare.com/")
        || uri.starts_with("https://brunhild.challenges.cloudflare.com/")
}

fn signed_in(stream: Option<IStream>) -> WinResult<bool> {
    let stream = stream.ok_or(E_FAIL)?;
    // SAFETY: 与站内同步共用响应上限，缓冲区覆盖本次同步读取的全部字节。
    unsafe {
        let size = IStream_Size(&stream)?;
        if size == 0 || size > site::LIMIT as u64 {
            return Err(E_FAIL.into());
        }
        let mut body = vec![0; size as usize];
        IStream_Read(&stream, body.as_mut_ptr().cast(), size as u32)?;
        Ok(site::parse("profile", &body).is_ok())
    }
}

fn detect_login(web: &ICoreWebView2) -> WinResult<Rc<Cell<Login>>> {
    let login = Rc::new(Cell::new(Login::Waiting));
    let state = login.clone();
    // 官网初始化后会移除 temp-script。直接复用同步时的本人资料解析，不读表单，也不另发请求。
    // SAFETY: 只在所属 STA 读取当前官网顶层文档的响应流，回调的状态不跨窗口复用。
    unsafe {
        web.cast::<ICoreWebView2_2>()?
            .add_WebResourceResponseReceived(
                &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let request = args.Request()?;
                    let mut text = PWSTR::null();
                    request.Uri(&mut text)?;
                    if !navigation(&take_pwstr(text)) {
                        return Ok(());
                    }
                    request
                        .Headers()?
                        .GetHeader(w!("Sec-Fetch-Dest"), &mut text)?;
                    if take_pwstr(text) != "document" {
                        return Ok(());
                    }
                    let response = args.Response()?;
                    let mut status = 0;
                    response.StatusCode(&mut status)?;
                    if status != 200 {
                        return Ok(());
                    }
                    let ready = state.clone();
                    let handler = WebResourceResponseViewGetContentCompletedHandler::create(
                        Box::new(move |result, stream| {
                            // 游客和验证页继续等待；文档读取失败须结束本次尝试，让用户能重试。
                            if matches!(ready.get(), Login::Waiting) {
                                ready.set(match result.and_then(|_| signed_in(stream)) {
                                    Ok(false) => return Ok(()),
                                    Ok(true) => Login::SignedIn,
                                    Err(_) => Login::Failed,
                                });
                                wake(GetCurrentThreadId());
                            }
                            Ok(())
                        }),
                    );
                    if response.GetContent(&handler).is_err()
                        && matches!(state.get(), Login::Waiting)
                    {
                        state.set(Login::Failed);
                        wake(GetCurrentThreadId());
                    }
                    Ok(())
                })),
                &mut 0,
            )?;
    }
    Ok(login)
}

#[test]
fn only_official_pages_can_request_authorization() {
    assert!(navigation(ORIGIN));
    for uri in [
        "about:blank",
        "about:srcdoc",
        "https://challenges.cloudflare.com/turnstile/v0/api.js",
        "https://brunhild.challenges.cloudflare.com/",
    ] {
        assert!(resource(uri));
        assert!(!navigation(uri));
    }
    for uri in [
        "https://www.nodeseek.com.other.invalid/",
        "https://www.nodeseek.com@other.invalid/",
        "https://brunhild.challenges.cloudflare.com.other.invalid/",
        "https://challenges.cloudflare.com@other.invalid/",
        "about:blank#unexpected",
        "https://other.invalid/",
        "file:///local",
        "http://www.nodeseek.com/",
        "https://www.nodeseek.com:443/",
    ] {
        assert!(!navigation(uri));
        assert!(!resource(uri));
    }
}

fn restrict(env: &ICoreWebView2Environment, web: &ICoreWebView2) -> WinResult<()> {
    let mut token = 0;
    // SAFETY: 仅在当前 STA 注册处理器，处理器随本控制器 Close 解除，不持有控制器强引用。
    unsafe {
        let settings = web.Settings()?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings
            .cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;
        let privacy = settings.cast::<ICoreWebView2Settings4>()?;
        privacy.SetIsPasswordAutosaveEnabled(false)?;
        privacy.SetIsGeneralAutofillEnabled(false)?;

        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut value = PWSTR::null();
                    let allow = args.Uri(&mut value).is_ok() && navigation(&take_pwstr(value));
                    args.SetCancel(!allow)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut value = PWSTR::null();
                    let allow = args.Uri(&mut value).is_ok() && resource(&take_pwstr(value));
                    args.SetCancel(!allow)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.cast::<ICoreWebView2_10>()?
            .add_BasicAuthenticationRequested(
                &BasicAuthenticationRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        web.cast::<ICoreWebView2_14>()?
            .add_ServerCertificateErrorDetected(
                &ServerCertificateErrorDetectedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        web.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        web.cast::<ICoreWebView2_22>()?
            .AddWebResourceRequestedFilterWithRequestSourceKinds(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
            )?;
        let refused = env.CreateWebResourceResponse(None, 403, w!("Forbidden"), w!(""))?;
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut value = PWSTR::null();
                    let allow = args.Request().and_then(|r| r.Uri(&mut value)).is_ok()
                        && resource(&take_pwstr(value));
                    if !allow {
                        args.SetResponse(&refused)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}
