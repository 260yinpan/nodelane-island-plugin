use crate::uia::{self, Reply, Selection};
use std::{
    cell::Cell,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::Threading::GetCurrentThreadId,
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::*,
        },
    },
    core::Owned,
};

thread_local! {
    // OUTOFCONTEXT 在安装钩子的线程回调，只合并触发源，避免在可重入回调中跨进程查询。
    static CHANGED: Cell<Option<HWND>> = const { Cell::new(None) };
}

fn wake(thread: u32) -> bool {
    // SAFETY: 不传递指针或指令。只有本代共享槽可以授权取词。
    unsafe { PostThreadMessageW(thread, WM_NULL, WPARAM(0), LPARAM(0)).is_ok() }
}

unsafe extern "system" fn changed(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    // SAFETY: 仅查询事件源窗口是否属于前台，按住鼠标时推迟到捕获结束。
    let source = unsafe {
        let foreground = GetForegroundWindow();
        if event != EVENT_SYSTEM_FOREGROUND && GetAncestor(window, GA_ROOT) != foreground {
            return;
        }
        if matches!(
            event,
            EVENT_OBJECT_TEXTSELECTIONCHANGED | EVENT_SYSTEM_CAPTUREEND
        ) && GetAsyncKeyState(VK_LBUTTON.0.into()) >= 0
            && GetAsyncKeyState(VK_RBUTTON.0.into()) >= 0
        {
            foreground
        } else {
            HWND::default()
        }
    };
    if CHANGED.replace(Some(source)).is_none() {
        // SAFETY: WINEVENT_OUTOFCONTEXT 始终在安装线程执行。
        wake(unsafe { GetCurrentThreadId() });
    }
}

fn hook(event: u32) -> Option<Owned<HWINEVENTHOOK>> {
    // SAFETY: 本线程驱动消息循环，Owned 在同一线程退出前卸钩，DLL 随线程回收后才卸载。
    unsafe {
        let flags = if matches!(event, EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_FOCUS) {
            WINEVENT_OUTOFCONTEXT
        } else {
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS
        };
        let handle = SetWinEventHook(event, event, None, Some(changed), 0, 0, flags);
        (!handle.is_invalid()).then(|| Owned::new(handle))
    }
}

#[derive(Default)]
struct State {
    token: Option<u64>,
    window: usize,
    pending: Option<u64>,
    cursor: Option<u64>,
    reply: Option<Reply>,
    closed: bool,
}

fn serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl State {
    fn replace(&mut self, window: Option<HWND>) {
        self.token = window.map(|_| serial());
        self.window = window.unwrap_or_default().0 as usize;
        self.cursor = None;
        self.abort();
    }

    fn abort(&mut self) {
        self.pending = None;
        self.reply = None;
    }

    fn request(&mut self, token: u64, cursor: Option<u64>) -> bool {
        if self.closed
            || self.pending.is_some()
            || self.reply.is_some()
            || self.token != Some(token)
            || cursor.is_some() && cursor != self.cursor
        {
            return false;
        }
        self.cursor = cursor;
        self.pending = Some(serial());
        true
    }

    fn complete(&mut self, id: u64, reply: Reply) -> bool {
        if self.closed || self.pending != Some(id) {
            return false;
        }
        self.pending = None;
        self.reply = Some(reply);
        true
    }

    fn take(&mut self) -> Option<Reply> {
        let reply = self.reply.take()?;
        if let Ok((_, next)) = &reply {
            self.cursor = *next;
        }
        Some(reply)
    }
}

pub struct Worker {
    thread: JoinHandle<()>,
    id: u32,
    slot: Arc<Mutex<State>>,
}

impl Worker {
    pub fn start(notify: impl Fn() + Send + 'static) -> Option<Self> {
        let slot = Arc::new(Mutex::new(State::default()));
        let shared = slot.clone();
        let (ready, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("island.selection".into())
            .spawn(move || {
                let _ = run(&shared, ready, notify);
            })
            .ok()?;
        let Ok(id) = started.recv() else {
            let _ = thread.join();
            return None;
        };
        Some(Self { thread, id, slot })
    }

    pub fn request(&self, token: u64, cursor: Option<u64>) -> bool {
        let mut state = self.slot.lock().unwrap();
        if !state.request(token, cursor) {
            return false;
        }
        if !wake(self.id) {
            state.abort();
            return false;
        }
        true
    }

    pub fn abort(&self) {
        self.slot.lock().unwrap().abort();
    }

    fn checked(&self) -> std::sync::MutexGuard<'_, State> {
        let mut state = self.slot.lock().unwrap();
        // SAFETY: 投递与领取之间可能已经换窗，回调不得拿到旧窗口内容。
        if self.thread.is_finished() || state.window != unsafe { GetForegroundWindow() }.0 as usize
        {
            state.replace(None);
        }
        state
    }

    pub fn current(&self, token: u64) -> bool {
        self.checked().token == Some(token)
    }

    pub fn poll(&self) -> (Option<u64>, Option<Reply>) {
        let mut state = self.checked();
        (state.token, state.take())
    }

    pub fn stop(self) {
        self.slot.lock().unwrap().closed = true;
        wake(self.id);
        let _ = self.thread.join();
    }
}

fn run(slot: &Mutex<State>, ready: mpsc::SyncSender<u32>, notify: impl Fn()) -> Option<()> {
    let _apartment = uia::Apartment::new().ok()?;
    let uia = uia::automation().ok()?;
    let _hooks = [
        hook(EVENT_SYSTEM_FOREGROUND)?,
        hook(EVENT_OBJECT_FOCUS)?,
        hook(EVENT_OBJECT_TEXTSELECTIONCHANGED)?,
        hook(EVENT_SYSTEM_CAPTUREEND)?,
    ];
    let mut msg = MSG::default();
    // SAFETY: 在发布线程号前保证 Win32 消息队列已经创建。
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        ready.send(GetCurrentThreadId()).ok()?;
    }
    let mut current = None;
    // SAFETY: 本线程独占消息循环，未注册任何跨线程直接回调。
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        // SAFETY: 只分发本线程队列中的有效消息。
        unsafe { DispatchMessageW(&msg) };
        let pending = {
            let state = slot.lock().unwrap();
            if state.closed {
                break;
            }
            state.pending.map(|id| (id, state.cursor))
        };
        if let Some(window) = CHANGED.take() {
            let was_active = current.is_some();
            if was_active {
                // 查询新选区可能等待外部进程，先撤销旧令牌和未领取的正文。
                slot.lock().unwrap().replace(None);
            }
            current = Selection::detect(&uia, window);
            if was_active || current.is_some() {
                slot.lock()
                    .unwrap()
                    .replace(current.as_ref().map(|s| s.window));
                notify();
            }
        } else if let (Some((id, resume)), Some(selection)) = (pending, &mut current) {
            let reply = selection.read(&uia, id, resume, || {
                let state = slot.lock().unwrap();
                !state.closed && state.pending == Some(id) && CHANGED.get().is_none()
            });
            // SAFETY: 先分发查询期间到达的 WinEvent，再决定是否允许领取结果。
            unsafe {
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            }
            if CHANGED.get().is_none() && slot.lock().unwrap().complete(id, reply) {
                notify();
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_delivery_advances_the_cursor_and_a_new_selection_revokes_it() {
        let mut state = State::default();
        let window = Some(HWND::default());
        state.replace(window);
        let token = state.token.unwrap();

        let mut cursor = None;
        for _ in 0..2 {
            assert!(state.request(token, cursor));
            assert!(!state.request(token, cursor));
            let id = state.pending.unwrap();
            let part = ("part".into(), Some(id));
            assert!(state.complete(id, Ok(part.clone())));
            assert_eq!(state.take(), Some(Ok(part)));
            if cursor.is_some() {
                assert!(!state.request(token, cursor));
            }
            cursor = Some(id);
        }

        assert!(state.request(token, cursor));
        let late = state.pending.unwrap();
        state.abort();
        assert!(state.request(token, cursor));
        assert!(!state.complete(late, Ok(("late".into(), None))));
        assert!(state.complete(state.pending.unwrap(), Err(uia::UNAVAILABLE)));
        assert_eq!(state.take(), Some(Err(uia::UNAVAILABLE)));
        assert!(state.request(token, cursor));
        let last = Ok(("last".into(), None));
        assert!(state.complete(state.pending.unwrap(), last.clone()));
        state.abort();
        assert!(state.take().is_none());
        assert!(state.request(token, cursor));
        assert!(state.complete(state.pending.unwrap(), last.clone()));
        assert_eq!(state.take(), Some(last));
        assert!(!state.request(token, cursor));

        assert!(state.request(token, None));
        let next = state.pending;
        assert!(state.complete(next.unwrap(), Ok(("undelivered".into(), next))));
        state.replace(window);
        assert!(state.reply.is_none() && !state.request(token, None));
        let token = state.token.unwrap();
        assert!(!state.request(token, next));
        assert!(state.request(token, None));
        state.replace(None);
        assert!(state.pending.is_none() && !state.request(token, None));
    }
}
