//! IMAP 收件箱。每个账号复用一条 TLS 连接，邮件只保留在本代内存。

mod inbox;
#[allow(dead_code, reason = "复用 Lua 5.1 绑定和宿主 ABI 校验")]
#[path = "../../lua.rs"]
mod lua;
mod message;
mod state;
mod tls;

use inbox::{Account, Inbox, Request};
use lua::{BusyGuard, Lua, Post};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

type Reply = Result<Arc<Inbox>, &'static str>;
struct Worker {
    stop: Arc<AtomicBool>,
    requests: mpsc::Sender<Request>,
    results: mpsc::Receiver<Reply>,
    thread: JoinHandle<()>,
    busy: bool,
}

impl Worker {
    fn start(
        account: Account,
        mut request: Request,
        timeout: Duration,
        post: Post,
        plugin: u64,
    ) -> std::io::Result<Self> {
        let (requests, rx) = mpsc::channel();
        let (tx, results) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let thread = thread::Builder::new()
            .name("island-mail".into())
            .spawn(move || {
                let budget = tls::Budget::new(&cancelled);
                let deliver = |reply| {
                    if !cancelled.load(Ordering::Relaxed) && tx.send(reply).is_ok() {
                        // 事件仅唤醒 VM；正文不进入事件队列，丢事件后仍能取回。
                        post(plugin, c"island.mail.ready".as_ptr(), std::ptr::null(), 0);
                    }
                };
                let run = || -> Result<(), &'static str> {
                    budget.reset(timeout);
                    let _runtime = tls::Runtime::start().map_err(|_| "unavailable")?;
                    let stream = tls::Socket::connect(&account.host, account.port, &budget)?;
                    let mut session = inbox::login(stream, account)?;
                    let mut last = Arc::<Inbox>::default();
                    loop {
                        last = Arc::new(inbox::sync(&mut session, &last, request)?);
                        deliver(Ok(last.clone()));
                        if matches!(request, Request::Test) {
                            return Ok(());
                        }
                        let Ok(next) = rx.recv() else { return Ok(()) };
                        if cancelled.load(Ordering::Relaxed) {
                            return Ok(());
                        }
                        request = next;
                        budget.reset(timeout);
                    }
                };
                if let Err(reason) = run() {
                    deliver(Err(if budget.expired() { "timeout" } else { reason }));
                }
            })?;
        Ok(Self {
            stop,
            requests,
            results,
            thread,
            busy: true,
        })
    }

    fn close(self) {
        self.stop.store(true, Ordering::Relaxed);
        drop(self.requests);
        self.thread.thread().unpark();
        let _ = self.thread.join();
    }
}

type Slot = Option<Worker>;
const TYPE: &CStr = c"island.mail.session";
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, index: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_getfield(l: Lua, index: c_int, key: *const c_char);
    fn lua_pushvalue(l: Lua, index: c_int);
    fn lua_pushboolean(l: Lua, value: c_int);
    fn lua_rawseti(l: Lua, index: c_int, n: c_int);
    fn lua_tonumber(l: Lua, index: c_int) -> f64;
}

fn positive_u32(lua: Lua, index: c_int) -> lua::Argument<u32> {
    // SAFETY: 只读当前帧。端口、UID 和 UIDVALIDITY 都不能隐式转换字符串或截断小数。
    let n = unsafe { lua_tonumber(lua, index) };
    if lua.kind(index) != 3 || n.fract() != 0. || !(1.0..=u32::MAX as f64).contains(&n) {
        return Err(c"invalid");
    }
    Ok(n as u32)
}

fn options(lua: Lua) -> Option<(Account, Duration)> {
    let field = |key| lua.field(1, key, Lua::text).ok().flatten();
    let port = lua.field(1, c"port", positive_u32).ok()?.unwrap_or(993);
    let account = Account {
        host: field(c"host")?.to_ascii_lowercase(),
        port: port.try_into().ok()?,
        user: field(c"user")?,
        password: field(c"password")?,
    };
    let timeout = Duration::from_millis(lua.timeout(1).ok()? as u64);
    account.valid().then_some((account, timeout))
}

fn start(lua: Lua, request: Request) -> c_int {
    let Some((account, timeout)) = options(lua) else {
        return lua.failure("invalid");
    };
    let Some((api, plugin)) = lua.host() else {
        return lua.failure("unavailable");
    };
    let Some(post) = api.post else {
        return lua.failure("unavailable");
    };
    // SAFETY: 先给本 VM 的完整 userdata 安装终结器，再启动线程。创建失败保留空槽。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_setmetatable(lua, -2);
        slot
    };
    match Worker::start(account, request, timeout, post, plugin) {
        Ok(worker) => {
            // SAFETY: 槽仍在本帧栈顶，尚未对外暴露。
            unsafe { slot.write(Some(worker)) };
            1
        }
        Err(_) => lua.failure("unavailable"),
    }
}

extern "C-unwind" fn open(lua: Lua) -> c_int {
    start(lua, Request::Refresh)
}
extern "C-unwind" fn test(lua: Lua) -> c_int {
    start(lua, Request::Test)
}

fn slot(lua: Lua) -> *mut Slot {
    // SAFETY: 按元表校验当前 VM 的首参，调用者仅在该帧内借用。
    unsafe { luaL_checkudata(lua, 1, TYPE.as_ptr()).cast() }
}

extern "C-unwind" fn close(lua: Lua) -> c_int {
    // SAFETY: 先取走再等待；显式关闭和 __gc 可以重复调用。
    if let Some(worker) = unsafe { (*slot(lua)).take() } {
        let _busy = BusyGuard::enter(lua);
        worker.close();
    }
    0
}

extern "C-unwind" fn refresh(lua: Lua) -> c_int {
    request(lua, Request::Refresh)
}

extern "C-unwind" fn mark_read(lua: Lua) -> c_int {
    let (Ok(validity), Ok(uid)) = (positive_u32(lua, 2), positive_u32(lua, 3)) else {
        return lua.failure("invalid");
    };
    request(lua, Request::MarkRead { validity, uid })
}

fn request(lua: Lua, request: Request) -> c_int {
    // SAFETY: 仅在插件线程更新槽；同一连接最多一个未取回的结果。
    let Some(worker) = (unsafe { &mut *slot(lua) }) else {
        return lua.failure("closed");
    };
    if worker.busy {
        return lua.failure("busy");
    }
    if worker.requests.send(request).is_err() {
        return lua.failure("closed");
    }
    worker.busy = true;
    // SAFETY: 返回值占一个栈位。
    unsafe { lua_pushboolean(lua, 1) };
    1
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    // SAFETY: 只从当前帧借用槽，返回结果前结束借用。
    let Some(worker) = (unsafe { &mut *slot(lua) }) else {
        return lua.failure("closed");
    };
    let result = match worker.results.try_recv() {
        Ok(reply) => reply,
        Err(mpsc::TryRecvError::Empty) => return 0,
        Err(mpsc::TryRecvError::Disconnected) => Err("closed"),
    };
    worker.busy = false;
    let inbox = match result {
        Ok(inbox) => inbox,
        Err(reason) => return lua.failure(reason),
    };
    lua.table(1);
    lua.push_integer(inbox.validity as isize);
    lua.set(c"validity");
    for (i, row) in inbox.rows.iter().enumerate() {
        let message = &row.message;
        lua.table(9);
        lua.push_integer(row.uid as isize);
        lua.set(c"uid");
        lua.push_integer(row.time as isize);
        lua.set(c"time");
        for (field, value) in [
            (c"subject", &message.subject),
            (c"sender", &message.sender),
            (c"address", &message.address),
            (c"recipient", &message.recipient),
            (c"body", &message.body),
        ] {
            lua.push_bytes(value.as_bytes());
            lua.set(field);
        }
        if let Some(code) = &message.code {
            lua.push_bytes(code.as_bytes());
            lua.set(c"code");
        }
        // SAFETY: 结果表与本行均在当前栈帧，rawseti 写完弹出本行。
        unsafe {
            lua_pushboolean(lua, row.unread.into());
            lua.set(c"unread");
            lua_rawseti(lua, -2, (i + 1) as c_int);
        }
    }
    1
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_mail(lua: Lua) -> c_int {
    lua.module(&[
        (c"poll", poll),
        (c"refresh", refresh),
        (c"mark_read", mark_read),
        (c"close", close),
    ]);
    // SAFETY: __index 与 __gc 都使用捕获本代宿主能力的闭包。
    unsafe {
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_getfield(lua, -2, c"close".as_ptr());
        lua.set(c"__gc");
        lua_pushvalue(lua, -2);
        lua.set(c"__index");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
    }
    lua.module(&[
        (c"open", open),
        (c"test", test),
        (c"read_state", state::read_state),
    ])
}
