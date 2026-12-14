//! WebView2 的环境、控制器和网络回调只在本插件的 STA 消息泵中使用。

use super::{CLOSED, READY, site};
#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;
use std::{
    cell::{Cell, RefCell},
    ffi::CStr,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};
use webview2_com::{Microsoft::Web::WebView2::Win32::*, *};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IStream},
            LibraryLoader::GetModuleHandleW,
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, Result as WinResult, w},
};

pub type Reply = std::result::Result<String, &'static str>;
type Notify = Arc<dyn Fn(&'static CStr) + Send + Sync>;

pub fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, ch)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                ch == b'-'
            } else {
                ch.is_ascii_hexdigit()
            }
        })
}

#[derive(Default)]
struct State {
    page: Option<String>,
    showing: bool,
    request: Option<String>,
    serial: u64,
    reply: Option<Reply>,
    stop: bool,
    cancel: bool,
}

#[derive(Clone)]
struct Bridge {
    state: Arc<Mutex<State>>,
    notify: Notify,
}

impl Bridge {
    fn active(&self, serial: u64) -> bool {
        let state = self.state.lock().unwrap();
        !state.stop && state.serial == serial && state.reply.is_none()
    }

    fn opening(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.stop && state.showing && state.page.is_none() && !CLOSED_WINDOW.get()
    }

    fn finish(&self, serial: u64, reply: Reply) {
        let mut state = self.state.lock().unwrap();
        if state.stop || serial != state.serial || state.reply.is_some() {
            return;
        }
        state.reply = Some(reply);
        drop(state);
        (self.notify)(READY);
    }

    fn closed(&self) {
        let mut state = self.state.lock().unwrap();
        if state.stop || !state.showing || state.page.is_some() {
            return;
        }
        state.showing = false;
        drop(state);
        (self.notify)(CLOSED);
    }
}

pub struct Worker {
    id: u32,
    state: Arc<Mutex<State>>,
    thread: JoinHandle<WinResult<()>>,
}

fn wake(thread: u32) -> bool {
    // SAFETY: 消息没有载荷，命令和结果只在受控的本代槽中交换。
    unsafe { PostThreadMessageW(thread, WM_NULL, WPARAM(0), LPARAM(0)).is_ok() }
}

impl Worker {
    pub fn start(
        profile: String,
        notify: impl Fn(&'static CStr) + Send + Sync + 'static,
    ) -> Option<Self> {
        let state = Arc::new(Mutex::new(State::default()));
        let bridge = Bridge {
            state: state.clone(),
            notify: Arc::new(notify),
        };
        let (send, recv) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("island.nodeseek".into())
            .spawn(move || {
                // SAFETY: 独立线程先创建 STA 和队列；所有 COM 对象均在 CoUninitialize 前释放。
                unsafe {
                    CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                    let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
                    if send.send(GetCurrentThreadId()).is_ok() {
                        run(&profile, bridge);
                    }
                    CoUninitialize();
                }
                Ok::<(), windows::core::Error>(())
            })
            .ok()?;
        let Ok(id) = recv.recv() else {
            let _ = thread.join();
            return None;
        };
        Some(Self { id, state, thread })
    }

    pub fn open(&self, url: String) -> bool {
        let mut state = self.state.lock().unwrap();
        if self.thread.is_finished() || !wake(self.id) {
            return false;
        }
        state.page = Some(url);
        state.showing = true;
        true
    }

    pub fn is_open(&self) -> bool {
        !self.thread.is_finished() && self.state.lock().unwrap().showing
    }

    pub fn request(&self, kind: String) -> bool {
        let mut state = self.state.lock().unwrap();
        if self.thread.is_finished() || !wake(self.id) {
            return false;
        }
        if kind == "logout" {
            state.page = None;
            state.showing = false;
        }
        state.serial += 1;
        state.request = Some(kind);
        state.reply = None;
        true
    }

    pub fn abort(&self) {
        let mut state = self.state.lock().unwrap();
        state.serial += 1;
        state.request = None;
        state.reply = None;
        state.cancel = true;
        wake(self.id);
    }

    pub fn poll(&self) -> Option<Reply> {
        if self.thread.is_finished() {
            return Some(Err("unavailable"));
        }
        let mut state = self.state.lock().unwrap();
        let result = state.reply.take()?;
        state.serial += 1;
        Some(result)
    }

    pub fn stop(self) {
        self.state.lock().unwrap().stop = true;
        // SAFETY: WM_QUIT 同时打断控制器创建时的消息泵，等待拥有 COM 的线程自行退出。
        if !self.thread.is_finished() {
            unsafe {
                let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        let _ = self.thread.join();
    }
}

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
                w!("NodeSeek · www.nodeseek.com"),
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

fn run(profile: &str, bridge: Bridge) {
    let mut browser: Option<Browser> = None;
    let mut serial = 0;
    let mut msg = MSG::default();
    loop {
        let (page, request, next, cancel) = {
            let mut state = bridge.state.lock().unwrap();
            if state.stop {
                break;
            }
            (
                state.page.take(),
                state.request.take(),
                state.serial,
                std::mem::take(&mut state.cancel),
            )
        };
        if cancel && let Some(browser) = &mut browser {
            browser.reader = None;
        }
        if page.is_some() || request.is_some() {
            if browser.is_none() {
                browser = Browser::new(profile).ok();
            }
            if bridge.state.lock().unwrap().stop {
                break;
            }
            if let Some(url) = page
                && browser
                    .as_mut()
                    .is_none_or(|b| b.open(&url, &bridge).is_err())
            {
                if let Some(browser) = &mut browser {
                    browser.hide();
                }
                bridge.closed();
            }
        }
        if serial != next {
            serial = next;
            if let Some(kind) = request
                && browser
                    .as_mut()
                    .is_none_or(|b| b.request(kind, serial, bridge.clone()).is_err())
            {
                bridge.finish(serial, Err("unavailable"));
            }
        }
        if let Some(browser) = &mut browser {
            if CLOSED_WINDOW.take() {
                browser.hide();
                bridge.closed();
            }
            if RESIZED.take()
                && let Some(page) = &browser.page
            {
                let _ = page.resize(browser.frame.window);
            }
        }
        // 控制器创建期间内层消息泵可能已经消费了唤醒，阻塞前复查本代槽。
        {
            let state = bridge.state.lock().unwrap();
            if state.stop {
                break;
            }
            if state.serial != serial || state.page.is_some() {
                continue;
            }
        }
        // SAFETY: 当前 STA 只分发自己的消息；工作线程之外无浏览器操作。
        unsafe {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn folder(profile: &str) -> WinResult<PathBuf> {
    let denied = || windows::core::Error::from(E_ACCESSDENIED);
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(denied)?;
    if !valid_id(profile) {
        return Err(denied());
    }
    let mut current = root;
    for name in ["Island", "state", "nodeseek", profile] {
        current.push(name);
        if !current.exists() {
            std::fs::create_dir(&current).map_err(|_| denied())?;
        }
        let meta = std::fs::symlink_metadata(&current).map_err(|_| denied())?;
        use std::os::windows::fs::MetadataExt;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err(denied());
        }
    }
    Ok(current)
}

fn environment(path: &Path) -> WinResult<ICoreWebView2Environment> {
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

    fn resize(&self, hwnd: HWND) -> WinResult<()> {
        let mut bounds = RECT::default();
        // SAFETY: 使用当前父窗口客户区大小，坐标为物理像素。
        unsafe {
            GetClientRect(hwnd, &mut bounds)?;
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

struct Browser {
    page: Option<View>,
    reader: Option<Reader>,
    env: ICoreWebView2Environment,
    frame: Frame,
}

impl Browser {
    fn new(profile: &str) -> WinResult<Self> {
        Ok(Self {
            frame: Frame::new()?,
            env: environment(&folder(profile)?)?,
            reader: None,
            page: None,
        })
    }

    fn open(&mut self, url: &str, bridge: &Bridge) -> WinResult<()> {
        if !bridge.opening() {
            return Ok(());
        }
        self.reader = None;
        let frame = self.frame.window;
        let page = match &self.page {
            Some(page) => page,
            None => {
                let view = View::create(&self.env, frame)?;
                // SAFETY: 初始页面未加载，安全策略安装在首次用户导航之前。
                let core = unsafe { view.0.CoreWebView2()? };
                restrict(&self.env, &core, None)?;
                self.page.insert(view)
            }
        };
        if !bridge.opening() {
            return Ok(());
        }
        page.resize(frame)?;
        // SAFETY: 仅在用户主动请求后显示当前 STA 所持有的官网页面。
        unsafe {
            page.0.CoreWebView2()?.Navigate(&HSTRING::from(url))?;
            page.0.SetIsVisible(true)?;
            let _ = ShowWindow(frame, SW_SHOW);
            let _ = SetForegroundWindow(frame);
            let _ = page
                .0
                .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        }
        Ok(())
    }

    fn hide(&mut self) {
        self.page = None;
        // SAFETY: 导航或清理失败时不能留下仍可操作的旧窗口。
        unsafe {
            let _ = ShowWindow(self.frame.window, SW_HIDE);
        }
    }

    fn request(&mut self, kind: String, serial: u64, bridge: Bridge) -> WinResult<()> {
        if kind == "logout" {
            self.hide();
        }
        if !bridge.active(serial) {
            return Ok(());
        }
        if self.reader.is_none() {
            let view = View::create(&self.env, self.frame.window)?;
            // SAFETY: 读取控制器在整个批次内由当前 STA 独占。
            let web = unsafe { view.0.CoreWebView2()? };
            let target = Rc::new(RefCell::new(String::new()));
            restrict(&self.env, &web, Some(target.clone()))?;
            self.reader = Some(Reader {
                _view: view,
                web,
                target,
                events: None,
            });
        }
        let reader = self.reader.as_mut().ok_or(E_FAIL)?;
        let core = &reader.web;
        if !bridge.active(serial) {
            return Ok(());
        }
        if let Some(response) = reader.events.take() {
            // SAFETY: 下一次调用开始前移除上一次读取的回调，不会接收其他 URL 的内容。
            unsafe {
                core.cast::<ICoreWebView2_2>()?
                    .remove_WebResourceResponseReceived(response)?;
                core.Stop()?;
            }
        }
        if kind == "logout" {
            reader.target.borrow_mut().clear();
            let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
                bridge.finish(
                    serial,
                    result.map(|_| "{}".into()).map_err(|_| "unavailable"),
                );
                Ok(())
            }));
            // SAFETY: 只清除经 environment 验证的专有目录，等待完成事件再通知插件。
            unsafe {
                core.cast::<ICoreWebView2_13>()?
                    .Profile()?
                    .cast::<ICoreWebView2Profile2>()?
                    .ClearBrowsingDataAll(&handler)?;
            }
        } else {
            let url = site::url(&kind, None, None).ok_or(E_ACCESSDENIED)?;
            reader.target.borrow_mut().clone_from(&url);
            reader.events = Some(read(&self.env, core, kind, url, serial, bridge)?);
        }
        Ok(())
    }
}

struct Reader {
    _view: View,
    web: ICoreWebView2,
    target: Rc<RefCell<String>>,
    events: Option<i64>,
}

const ORIGIN: &str = "https://www.nodeseek.com/";

fn navigation(uri: &str, target: Option<&str>) -> bool {
    uri.starts_with(ORIGIN) && target.is_none_or(|target| uri == target)
}

fn resource(uri: &str, method: &str, target: Option<&str>) -> bool {
    if target.is_some() {
        return method == "GET" && navigation(uri, target);
    }
    navigation(uri, None) || uri.starts_with("https://challenges.cloudflare.com/")
}

fn uri(request: &ICoreWebView2WebResourceRequest) -> WinResult<(String, String)> {
    let mut value = PWSTR::null();
    // SAFETY: 仅读取 URI 与请求方法两个 CoTaskMem 字符串，不获取请求头和正文。
    unsafe {
        request.Uri(&mut value)?;
        let url = take_pwstr(value);
        request.Method(&mut value)?;
        Ok((url, take_pwstr(value)))
    }
}

fn restrict(
    env: &ICoreWebView2Environment,
    web: &ICoreWebView2,
    target: Option<Rc<RefCell<String>>>,
) -> WinResult<()> {
    let mut token = 0;
    // SAFETY: 仅在当前 STA 注册处理器，处理器随本控制器 Close 解除，不持有控制器强引用。
    unsafe {
        let settings = web.Settings()?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetIsScriptEnabled(target.is_none())?;
        settings
            .cast::<ICoreWebView2Settings3>()?
            .SetAreBrowserAcceleratorKeysEnabled(false)?;
        let privacy = settings.cast::<ICoreWebView2Settings4>()?;
        privacy.SetIsPasswordAutosaveEnabled(false)?;
        privacy.SetIsGeneralAutofillEnabled(false)?;

        let top = target.clone();
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut value = PWSTR::null();
                    let allow = args.Uri(&mut value).is_ok()
                        && navigation(
                            &take_pwstr(value),
                            top.as_ref()
                                .map(|v| v.borrow())
                                .as_deref()
                                .map(String::as_str),
                        );
                    args.SetCancel(!allow)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        let frames = target.is_none();
        web.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut value = PWSTR::null();
                    let allow = frames
                        && args.Uri(&mut value).is_ok()
                        && resource(&take_pwstr(value), "GET", None);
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
                    let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                    let document = target.is_none()
                        || (args.ResourceContext(&mut context).is_ok()
                            && context == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT);
                    let allow = document
                        && args.Request().and_then(|request| uri(&request)).is_ok_and(
                            |(url, method)| {
                                resource(
                                    &url,
                                    &method,
                                    target
                                        .as_ref()
                                        .map(|v| v.borrow())
                                        .as_deref()
                                        .map(String::as_str),
                                )
                            },
                        );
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

fn contents(kind: &str, stream: IStream) -> Reply {
    let mut body = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let mut count = 0;
        // SAFETY: IStream 同步读取至本地固定容量缓冲区，不跨异步回调保存指针。
        unsafe { stream.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut count)) }
            .ok()
            .map_err(|_| "network")?;
        if count == 0 {
            break;
        }
        if body.len() + count as usize > 1024 * 1024 {
            return Err("invalid");
        }
        body.extend_from_slice(&buf[..count as usize]);
    }
    site::parse(kind, &body).map(|v| v.to_string())
}

fn read(
    env: &ICoreWebView2Environment,
    web: &ICoreWebView2,
    kind: String,
    url: String,
    serial: u64,
    bridge: Bridge,
) -> WinResult<i64> {
    let mut token = 0;
    let address = HSTRING::from(&url);
    let response_bridge = bridge.clone();
    // SAFETY: 只在隐藏的只读控制器观察固定目标的 GET 响应，登录窗口从未注册读取处理器。
    unsafe {
        let web = web.cast::<ICoreWebView2_2>()?;
        let request = env
            .cast::<ICoreWebView2Environment2>()?
            .CreateWebResourceRequest(
                &address,
                w!("GET"),
                None,
                w!("Cache-Control: no-cache, no-store\r\nPragma: no-cache"),
            )?;
        web.add_WebResourceResponseReceived(
            &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let (address, method) = uri(&args.Request()?)?;
                if address != url || method != "GET" || !response_bridge.active(serial) {
                    return Ok(());
                }
                let response = args.Response()?;
                let mut status = 0;
                response.StatusCode(&mut status)?;
                let error = match status {
                    200 => None,
                    401 => Some("expired"),
                    301..=303 | 307 | 308 => {
                        let mut location = PWSTR::null();
                        let login = response
                            .Headers()?
                            .GetHeader(w!("Location"), &mut location)
                            .is_ok()
                            && matches!(
                                take_pwstr(location).split(['?', '#']).next(),
                                Some("/signIn.html" | "https://www.nodeseek.com/signIn.html")
                            );
                        Some(if login { "expired" } else { "blocked" })
                    }
                    403 | 429 => Some("blocked"),
                    _ => Some("network"),
                };
                if let Some(error) = error {
                    response_bridge.finish(serial, Err(error));
                    return Ok(());
                }
                let name = kind.clone();
                let done = response_bridge.clone();
                let handler = WebResourceResponseViewGetContentCompletedHandler::create(Box::new(
                    move |status, stream| {
                        if !done.active(serial) {
                            return Ok(());
                        }
                        let result = match (status, stream) {
                            (Ok(()), Some(stream)) => contents(&name, stream),
                            _ => Err("network"),
                        };
                        done.finish(serial, result);
                        Ok(())
                    },
                ));
                if response.GetContent(&handler).is_err() {
                    response_bridge.finish(serial, Err("network"));
                }
                Ok(())
            })),
            &mut token,
        )?;
        if bridge.active(serial) {
            web.NavigateWithWebResourceRequest(&request)?;
        }
        Ok(token)
    }
}
