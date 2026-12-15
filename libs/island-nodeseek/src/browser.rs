//! 站内请求在工作线程上串行复用 libcurl。只有用户主动授权才创建登录页。
use super::{CLOSED, READY, session, transport};
#[path = "login.rs"]
mod login;
#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;

use std::{
    ffi::CStr,
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::{LPARAM, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Threading::GetCurrentThreadId,
        },
        UI::WindowsAndMessaging::*,
    },
    core::Result as WinResult,
};

pub type Reply = Result<String, (&'static str, Option<u64>)>;
type Notify = Arc<dyn Fn(&'static CStr) + Send + Sync>;

#[derive(Default)]
struct State {
    page: Option<String>,
    authorization: Option<&'static str>,
    request: Option<String>,
    serial: u64,
    reply: Option<Reply>,
    stop: bool,
    cancel: Option<transport::Cancel>,
}

impl State {
    fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.serial += 1;
        self.request = None;
        self.reply = None;
    }

    fn opening(&self) -> bool {
        !self.stop && self.authorization == Some("pending")
    }
}

struct Bridge {
    state: Arc<Mutex<State>>,
    notify: Notify,
}

impl Bridge {
    fn opening(&self) -> bool {
        self.state.lock().unwrap().opening()
    }

    fn closed(
        &self,
        profile: &str,
        result: Result<session::Grant, &'static str>,
        saved: &mut Option<session::Grant>,
    ) {
        let mut state = self.state.lock().unwrap();
        if !state.opening() {
            return;
        }
        state.authorization = Some(match result {
            Ok(grant) if grant.save(profile).is_ok() => {
                *saved = Some(grant);
                "accepted"
            }
            Err("cancelled") => "cancelled",
            _ => "unavailable",
        });
        drop(state);
        (self.notify)(CLOSED);
    }

    fn serve(
        &self,
        profile: &str,
        kind: &str,
        serial: u64,
        client: &mut transport::Client,
        saved: &mut Option<session::Grant>,
    ) {
        let (cancel, pending) = client.channel();
        {
            let mut state = self.state.lock().unwrap();
            if state.stop || state.serial != serial {
                return;
            }
            state.cancel = Some(cancel);
        }
        let result = if kind == "logout" {
            *client = transport::Client::default();
            *saved = None;
            session::clear(profile)
                .map(|_| ("{}".into(), None))
                .map_err(|err| (err, None))
        } else {
            let grant = match saved {
                Some(grant) => Ok(grant),
                None => session::load(profile).map(|grant| saved.insert(grant)),
            };
            grant
                .map_err(|err| (err, None))
                .and_then(|g| client.send(kind, g, &pending))
        };
        let mut state = self.state.lock().unwrap();
        if state.stop || state.serial != serial {
            return;
        }
        state.cancel = None;
        // 只有未取消的当前请求可以提交会话变化；持久化失败时仍保留上次可用的值。
        let result = result.and_then(|(body, cookies)| {
            if let (Some(grant), Some(cookies)) = (saved.as_mut(), cookies)
                && cookies != grant.cookies
            {
                grant
                    .save_with(profile, &cookies)
                    .map_err(|err| (err, None))?;
                grant.cookies = cookies;
            }
            Ok(body)
        });
        if let Err((reason @ ("expired" | "blocked"), _)) = result
            && saved.is_some()
        {
            *saved = None;
            let _ = session::revoke(profile, reason);
        }
        state.reply = Some(result);
        drop(state);
        (self.notify)(READY);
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
        if state.opening() || self.thread.is_finished() || !wake(self.id) {
            return false;
        }
        state.page = Some(url);
        state.authorization = Some("pending");
        true
    }

    pub fn authorization(&self) -> Option<&'static str> {
        if self.thread.is_finished() {
            return Some("unavailable");
        }
        self.state.lock().unwrap().authorization
    }

    pub fn request(&self, kind: String) -> bool {
        let mut state = self.state.lock().unwrap();
        if self.thread.is_finished() || (state.opening() && kind != "logout") || !wake(self.id) {
            return false;
        }
        if kind == "logout" {
            state.page = None;
            state.authorization = None;
        }
        state.cancel();
        state.request = Some(kind);
        true
    }

    pub fn abort(&self) {
        self.state.lock().unwrap().cancel();
    }

    pub fn poll(&self) -> Option<Reply> {
        if self.thread.is_finished() {
            return Some(Err(("unavailable", None)));
        }
        self.state.lock().unwrap().reply.take()
    }

    pub fn stop(self) {
        {
            let mut state = self.state.lock().unwrap();
            state.stop = true;
            state.cancel();
        }
        // SAFETY: WM_QUIT 同时打断登录控制器创建时的消息泵，等待拥有 COM 的线程自行退出。
        if !self.thread.is_finished() {
            unsafe {
                let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        let _ = self.thread.join();
    }
}

fn run(profile: &str, bridge: Bridge) {
    let mut page = None;
    let mut client = transport::Client::default();
    let mut saved = None;
    let mut msg = MSG::default();
    loop {
        let (open, request, serial) = {
            let mut state = bridge.state.lock().unwrap();
            if state.stop {
                break;
            }
            (state.page.take(), state.request.take(), state.serial)
        };
        if let Some(url) = open {
            client = transport::Client::default();
            saved = None;
            // 用户主动切换账号后即使取消授权，也不能在下一代恢复旧账号。
            let retired = matches!(
                session::load(profile),
                Err("blocked" | "expired" | "unauthorized")
            ) || session::revoke(profile, "unauthorized").is_ok();
            if retired {
                page = login::Page::open(profile, &url, &bridge).ok();
            }
            if page.is_none() {
                bridge.closed(profile, Err("unavailable"), &mut saved);
            }
        }
        if let Some(kind) = request {
            if kind == "logout" {
                page = None;
            }
            bridge.serve(profile, &kind, serial, &mut client, &mut saved);
        }
        if let Some(visible) = &mut page {
            if !bridge.opening() {
                page = None;
            } else if let Some(done) = visible.poll() {
                page = None;
                bridge.closed(profile, done, &mut saved);
            }
        }
        // 控制器创建期间内层消息泵可能已消费唤醒，阻塞前复查本代槽。
        {
            let state = bridge.state.lock().unwrap();
            if state.stop {
                break;
            }
            if state.request.is_some() || state.page.is_some() {
                continue;
            }
        }
        // SAFETY: 当前 STA 只分发自己的消息，工作线程之外无浏览器操作。
        unsafe {
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
