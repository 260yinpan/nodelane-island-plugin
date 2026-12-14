use super::{Fixture, Result, accept_peer, modules, read_request, temp};
use island_core::{activity::HostCommand, prefs::ActionId};
use island_script::{PluginEvent, PluginHost, PrefsSession, PrefsUpdate, UnloadResult};
use std::{
    fs,
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::io::AsRawHandle,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        System::{LibraryLoader::GetModuleHandleW, Threading::WaitForSingleObject},
    },
    core::HSTRING,
};

const WAIT: Duration = Duration::from_secs(5);

fn setup() -> Result<(Fixture, TcpListener)> {
    let f = Fixture::new()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    load(&f, &listener)?;
    Ok((f, listener))
}

fn load(f: &Fixture, listener: &TcpListener) -> Result {
    f.lua
        .globals()
        .set("url", format!("http://{}", listener.local_addr()?))?;
    f.lua
        .load(
            r#"
            handlers = {}
            function island.on(event, fn) handlers[event] = fn end
            function island.after(ms, fn)
                assert(ms >= 500 and timer == nil)
                timer = {fire=fn, cancel=function(self) assert(timer == self); timer = nil end}
                return timer
            end
            function tick()
                local fired = assert(timer)
                timer = nil
                fired.fire()
            end
            http = require "island.http"
            assert(timer == nil)
            function drain() handlers["island.http.ready"]() end
            calls = 0
            function count() calls = calls + 1 end
        "#,
        )
        .exec()?;
    Ok(())
}

fn ready(f: &Fixture) -> Result {
    // 只允许固定的空唤醒，包含凭据的请求和响应不能进入宿主队列。
    assert_eq!(
        f.events.recv_timeout(WAIT)?,
        ("island.http.ready".into(), None)
    );
    Ok(())
}

fn disconnected(mut stream: TcpStream) -> io::Result<()> {
    // 请求超时远长于这个期限。服务端必须观察到真实断连，而非仅仅不回调。
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    match stream.read(&mut [0]) {
        Ok(0) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            ) =>
        {
            Ok(())
        }
        other => panic!("WinHTTP request still open: {other:?}"),
    }
}

#[test]
fn one_wake_drains_binary_reply_and_timeout_on_the_plugin_thread() -> Result {
    let (f, listener) = setup()?;
    f.lua
        .load(
            r#"
        assert(not pcall(http.request_async, {url=url}, true))
        assert(not pcall(http.request_async, {url=url, timeout_ms=0}, count))
        assert(not pcall(http.request_async, {url=url, headers={k="bad\r\nvalue"}}, count))
        local opts = {url=url .. "/upload?key=private#local", method="PATCH",
                      headers={Authorization="Bearer private"}, body="\0\255test"}
        cancel = assert(http.request_async(opts, function(...)
            local reply, err = ...
            assert(select('#', ...) == 2 and err == nil and reply.status == 418)
            assert(reply.headers["x-reply"] == "private" and reply.body == "\0\255!")
            assert(reply.headers["set-cookie"] == "sid=last; Path=/")
            assert(#reply.set_cookies == 2 and reply.set_cookies[2] == reply.headers["set-cookie"])
            assert(reply.set_cookies[1] == "session=first; Expires=Tue, 19 Jan 2038 03:14:07 GMT; HttpOnly")
            count()
        end))
        assert(type(cancel) == "function")
        opts.body = "changed"
    "#,
        )
        .exec()?;
    let mut peer = accept_peer(&listener)?;
    let (line, headers, body) = read_request(&peer)?;
    assert_eq!(line, "PATCH /upload?key=private HTTP/1.1\r\n");
    assert!(headers.contains("authorization: bearer private\r\n"));
    assert_eq!(body, b"\0\xfftest");
    peer.write_all(
        b"HTTP/1.1 418 Test\r\nConnection: close\r\nX-Reply: Old\r\nX-Reply: private\r\n\
        Set-Cookie: session=first; Expires=Tue, 19 Jan 2038 03:14:07 GMT; HttpOnly\r\n\
        set-cookie: sid=last; Path=/\r\nContent-Length: 3\r\n\r\n\0\xff!",
    )?;
    ready(&f)?;
    f.lua
        .load(
            r#"
        assert(http.request_async({url=url, timeout_ms=300}, function(...)
            local reply, err = ...
            assert(select('#', ...) == 2 and reply == nil and err == "timeout")
            count()
        end))
        collectgarbage()
    "#,
        )
        .exec()?;
    let mut slow = accept_peer(&listener)?;
    read_request(&slow)?;
    slow.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nx")?;
    ready(&f)?;
    disconnected(slow)?;
    f.lua
        .load("assert(calls == 0); drain(); drain(); cancel(); assert(calls == 2 and not timer)")
        .exec()?;
    f.pairs(0);
    Ok(())
}

#[test]
fn redirects_return_to_the_caller_without_contacting_a_second_origin() -> Result {
    let (f, origin) = setup()?;
    let target = TcpListener::bind("127.0.0.1:0")?;
    target.set_nonblocking(true)?;
    let location = format!("http://{}/target", target.local_addr()?);
    f.lua.globals().set("location", location.as_str())?;
    let server = thread::spawn(move || -> io::Result<()> {
        for _ in 0..4 {
            let mut peer = accept_peer(&origin)?;
            let (_, headers, _) = read_request(&peer)?;
            for header in [
                "authorization: bearer demo",
                "x-api-key: demo",
                "cookie: id=demo",
            ] {
                assert!(headers.contains(header));
            }
            write!(
                peer,
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nConnection: close\r\nContent-Length: 5\r\n\r\nmoved"
            )?;
        }
        Ok(())
    });
    f.lua
        .load(
            r#"
        local opts = {url=url, timeout_ms=1500,
                      headers={Authorization="Bearer demo", ["X-Api-Key"]="demo", Cookie="id=demo"}}
        local function check(reply, err)
            assert(reply and not err and reply.status == 302)
            assert(reply.headers.location == location and reply.body == "moved")
            count()
        end
        check(http.get(url, opts))
        check(http.post(url, "demo", opts))
        check(http.request(opts))
        assert(http.request_async(opts, check))
    "#,
        )
        .exec()?;
    ready(&f)?;
    f.lua
        .load("drain(); assert(calls == 4 and not timer)")
        .exec()?;
    server.join().unwrap()?;
    // 两个端口是不同来源。所有请求均已完成，目标监听队列应连 TCP 连接都没有。
    assert_eq!(
        target.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    f.pairs(3);
    Ok(())
}

#[test]
fn one_timer_recovers_evicted_and_rejected_wakes_without_worker_retries() -> Result {
    let (f, listener) = setup()?;
    let respond = || -> io::Result<()> {
        let mut stream = accept_peer(&listener)?;
        read_request(&stream)?;
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
    };
    f.lua.load(r#"
        function request()
            return assert(http.request_async({url=url}, function(r) assert(r.body == "ok"); count() end))
        end
        request()
        old = timer
        tick()
        assert(timer and timer ~= old and calls == 0)
    "#).exec()?;
    respond()?;
    ready(&f)?; // 投递成功但不分发，模拟队列淘汰。
    let (tx, rejected) = mpsc::channel();
    f.host.rejected.set(tx).unwrap();
    f.lua
        .load("request(); current = timer; old.fire(); assert(timer == current and calls == 0)")
        .exec()?;
    respond()?;
    let worker = rejected.recv_timeout(WAIT)?;
    // SAFETY: 测试持有工作线程句柄；宿主持续拒绝 post 时线程也必须自行退出。
    let state = unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), 1000) };
    assert_eq!(state, WAIT_OBJECT_0);
    assert!(rejected.try_recv().is_err());
    f.lua
        .load("tick(); assert(calls == 2 and not timer); drain(); assert(calls == 2)")
        .exec()?;
    Ok(())
}

#[test]
fn shared_dll_keeps_oversize_failure_and_success_in_their_own_vms() -> Result {
    let (first, listener) = setup()?;
    let second = Fixture::new()?;
    second
        .lua
        .globals()
        .get::<mlua::Table>("package")?
        .set("cpath", first.files.dir.join("?.dll"))?;
    load(&second, &listener)?;
    // 两代复用同一份 DLL；后加载的 VM 不能接管先前闭包的 post 句柄。
    first
        .lua
        .load(
            r#"
        assert(http.request_async({url=url}, function(reply, err)
            assert(reply == nil and err:find("too large"))
            count()
        end))
    "#,
        )
        .exec()?;
    let mut big = accept_peer(&listener)?;
    read_request(&big)?;
    second
        .lua
        .load(
            r#"
        assert(http.request_async({url=url}, function(reply)
            assert(reply.body == "ok")
            count()
        end))
    "#,
        )
        .exec()?;
    let mut small = accept_peer(&listener)?;
    read_request(&small)?;
    small.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 2\r\n\r\nok")?;
    ready(&second)?;
    second.lua.load("drain(); assert(calls == 1)").exec()?;
    assert!(first.events.try_recv().is_err());
    let len = 8 * 1024 * 1024 + 1;
    write!(
        big,
        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n"
    )?;
    big.write_all(&vec![b'x'; len])?;
    ready(&first)?;
    first.lua.load("drain(); assert(calls == 1)").exec()?;
    assert!(second.events.try_recv().is_err());
    Ok(())
}

#[test]
fn cancel_before_and_after_post_and_close_vm_without_unload() -> Result {
    let (f, listener) = setup()?;
    f.lua
        .load(
            "opts = {url=url, timeout_ms=30000}; cancel = assert(http.request_async(opts, count))",
        )
        .exec()?;
    let slow = accept_peer(&listener)?;
    read_request(&slow)?;
    let start = Instant::now();
    f.lua.load("cancel(); cancel(); assert(not timer)").exec()?;
    assert!(start.elapsed() < Duration::from_secs(2));
    disconnected(slow)?;
    assert!(f.events.try_recv().is_err());

    f.lua
        .load("late = assert(http.request_async(opts, count))")
        .exec()?;
    let mut peer = accept_peer(&listener)?;
    read_request(&peer)?;
    peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    ready(&f)?;
    // 完成通知已入队，此时关窗并在同一槽位重试；旧通知、旧取消函数都必须无害。
    f.lua
        .load(
            r#"
        late()
        assert(http.request_async(opts, count))
        late(); cancel(); drain()
        assert(calls == 0)
    "#,
        )
        .exec()?;
    let slow = accept_peer(&listener)?;
    read_request(&slow)?;
    drop(f.lua);
    disconnected(slow)?;
    fs::remove_file(f.files.dir.join("island/http.dll"))?;
    Ok(())
}

#[test]
fn bounded_workers_recover_from_a_callback_error_without_leaking_its_text() -> Result {
    let (f, _) = setup()?;
    f.lua
        .load(
            r#"
        for i = 1, 8 do
            assert(http.request_async({url="file:///private"}, function(r, err)
                assert(r == nil and type(err) == "string" and not err:find("private"))
                if i == 1 then error("private") end
                count()
            end))
        end
        local cancel, err = http.request_async({url=url}, count)
        assert(cancel == nil and type(err) == "string")
    "#,
        )
        .exec()?;
    for _ in 0..8 {
        ready(&f)?;
    }
    f.lua
        .load(
            r#"
        local ok, err = pcall(drain)
        assert(not ok and not tostring(err):find("private") and calls == 7 and not timer)
        local cancel = assert(http.request_async({url=url}, count))
        handlers.unload(); drain(); cancel()
        assert(calls == 7 and not timer and not http.request_async({url=url}, count))
    "#,
        )
        .exec()?;
    Ok(())
}

fn expect_page(session: &PrefsSession, title: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(update) = session.try_take() {
            match update {
                PrefsUpdate::Page(page) => assert_eq!(page.tabs[0].title, title),
                other => panic!("expected {title}: {other:?}"),
            }
            return;
        }
        let left = deadline
            .saturating_duration_since(Instant::now())
            .as_millis();
        // SAFETY: 会话在整个等待期间持有唤醒句柄，动作完成也可能单独唤醒。
        let wake = unsafe {
            WaitForSingleObject(HANDLE(session.wake_handle().as_raw_handle()), left as u32)
        };
        assert_eq!(wake, WAIT_OBJECT_0, "waiting for {title}");
    }
}

#[test]
fn preferences_can_process_events_close_and_unload_during_http() -> Result {
    let files = temp::TempDir::in_temp("Island async HTTP")?;
    let lib = files.dir.join("plugins/island");
    modules::install_stdlib(&lib)?;
    let dll = HSTRING::from(lib.join("http.dll").canonicalize()?.as_path());
    // SAFETY: 只按绝对路径查询映射，不增加加载器引用。
    let mapped = || unsafe { GetModuleHandleW(&dll) }.is_ok();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let gate = TcpListener::bind("127.0.0.1:0")?;
    let script = r#"--[[
==IslandPlugin==
@id async-http
@name Async HTTP
@version 1
@api 1
==/IslandPlugin==
]]
local ffi = require "ffi"
ffi.cdef "unsigned long GetCurrentThreadId(void);"
local owner = ffi.C.GetCurrentThreadId()
local http, p = require "island.http", island.prefs
local opts = { url="http://ADDRESS", timeout_ms=30000 }
local calls = 0
island.preferences {
  mount = function()
    local cancel
    return {
      state = { title = "ready" },
      actions = {
        test = function(_, session)
          session:set { title = "waiting" }
          cancel = assert(http.request_async(opts, function(reply, err)
            calls = calls + 1
            assert(owner == ffi.C.GetCurrentThreadId())
            session:set { title = reply and reply.body or err }
          end))
        end,
      },
      close = function() if cancel then cancel() end end,
      view = function(s)
        return p.page { tabs = {{ id = "service", title = s.title,
          children = { p.action { label = "test", on_click = "test" } } }} }
      end,
    }
  end,
}
island.on("probe", function() island.activity { id = "calls-" .. calls } end)
island.on("overflow", function()
  island.on("island.http.ready", function() island.activity { id = "wake-survived" } end)
  assert(http.request_async(opts, function(reply)
    calls = calls + 1
    island.activity { id = reply.body }
  end))
  -- 用独立的同步请求拦住消息泵，直到测试端填满真实的宿主收件箱。
  assert(http.get("http://GATE"))
end)
island.on("hang", function() assert(http.request_async(opts, function() calls = calls + 1 end)) end)
island.activity { id = "loaded" }
"#;
    fs::write(
        files.dir.join("plugins/async-http.lua"),
        script
            .replace("ADDRESS", &listener.local_addr()?.to_string())
            .replace("GATE", &gate.local_addr()?.to_string()),
    )?;
    // SAFETY: 临时目录只包含上面的测试脚本和本工作区构建的 DLL。
    let mut host = unsafe { PluginHost::open(&files.dir) }?;
    let expect = |id: &str| {
        let cmd = host.recv_timeout(WAIT);
        assert!(
            matches!(&cmd, Some(HostCommand::Upsert(a)) if a.id.id.as_ref() == id),
            "{cmd:?}"
        );
    };
    let send = |name: &str| {
        assert!(host.send(
            "async-http",
            PluginEvent::Custom {
                name: name.into(),
                payload: None
            }
        ))
    };
    expect("loaded");
    assert!(mapped());
    let session = host.router().open_preferences("async-http")?.unwrap();
    expect_page(&session, "ready");
    let request = || -> Result<TcpStream> {
        assert!(session.action(ActionId::Named("test".into()), None));
        expect_page(&session, "waiting");
        let stream = accept_peer(&listener)?;
        read_request(&stream)?;
        Ok(stream)
    };
    let mut peer = request()?;
    send("probe");
    expect("calls-0");
    peer.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 4\r\n\r\ndone")?;
    expect_page(&session, "done");
    let mut slow = request()?;
    slow.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nx")?;
    drop(session);
    disconnected(slow)?;
    send("probe");
    expect("calls-1");

    send("overflow");
    let mut hold = accept_peer(&gate)?;
    read_request(&hold)?;
    let mut peer = accept_peer(&listener)?;
    read_request(&peer)?;
    peer.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 9\r\n\r\nrecovered")?;
    disconnected(peer)?;
    // 断连后 WinHTTP 还需排空系统回调才投递。此时消息泵被拦住，不应已有输出。
    assert!(host.recv_timeout(Duration::from_millis(100)).is_none());
    for i in 0..512 {
        send(&format!("burst-{i}"));
    }
    hold.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
    expect("recovered");
    send("probe");
    expect("calls-2");

    send("hang");
    let slow = accept_peer(&listener)?;
    read_request(&slow)?;
    assert_eq!(host.unload("async-http"), UnloadResult::Exited);
    disconnected(slow)?;
    assert!(!mapped(), "http.dll still mapped after unload");
    Ok(())
}
