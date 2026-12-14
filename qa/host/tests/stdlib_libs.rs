//! 按插件的实际调用方式，通过 LuaJIT 的 C 加载器加载模块。
#[path = "stdlib_libs/http_async.rs"]
mod http_async;
#[path = "common/modules.rs"]
mod modules;
#[path = "common/native.rs"]
mod native;
#[path = "common/temp.rs"]
mod temp;
use island_script::trusted_vm;
use mlua::{LightUserData, Lua, Table};
use std::{
    ffi::{CStr, c_char, c_int},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::windows::io::{BorrowedHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[repr(C)]
struct IslandApi {
    abi_version: u32,
    size: u32,
    post: extern "C" fn(u64, *const c_char, *const c_char, usize) -> c_int,
    log: extern "C" fn(u64, c_int, *const c_char),
    busy_begin: extern "C" fn(u64),
    busy_end: extern "C" fn(u64),
}

struct Host {
    begin: AtomicUsize,
    end: AtomicUsize,
    rejected: OnceLock<mpsc::Sender<OwnedHandle>>,
    events: mpsc::Sender<(String, Option<Vec<u8>>)>,
}

fn host<'a>(plugin: u64) -> &'a Host {
    // SAFETY: The mock registers its Arc's stable address as this VM's only handle.
    // The Arc remains owned by Fixture while Lua or its joined example worker can call back.
    unsafe { &*(plugin as *const Host) }
}

extern "C" fn post(plugin: u64, event: *const c_char, payload: *const c_char, len: usize) -> c_int {
    if let Some(rejected) = host(plugin).rejected.get() {
        // SAFETY: 在调用线程内复制当前线程伪句柄，供测试在分发任何回调前验证线程已退出。
        let thread = unsafe {
            BorrowedHandle::borrow_raw(windows::Win32::System::Threading::GetCurrentThread().0)
        };
        if let Ok(handle) = thread.try_clone_to_owned() {
            let _ = rejected.send(handle);
        }
        return -1;
    }
    // SAFETY: island.h requires a terminated event and len readable bytes for a non-null payload.
    let (event, payload) = unsafe {
        let event = CStr::from_ptr(event).to_string_lossy().into_owned();
        let payload =
            (!payload.is_null()).then(|| std::slice::from_raw_parts(payload.cast(), len).to_vec());
        (event, payload)
    };
    if host(plugin).events.send((event, payload)).is_ok() {
        0
    } else {
        -1
    }
}
extern "C" fn log(_: u64, _: c_int, _: *const c_char) {}
extern "C" fn begin(plugin: u64) {
    host(plugin).begin.fetch_add(1, Ordering::SeqCst);
}
extern "C" fn end(plugin: u64) {
    host(plugin).end.fetch_add(1, Ordering::SeqCst);
}

static API: IslandApi = IslandApi {
    abi_version: 2,
    size: size_of::<IslandApi>() as u32,
    post,
    log,
    busy_begin: begin,
    busy_end: end,
};

struct Fixture {
    // Drop the VM (and release the DLLs) before removing its temporary module directory.
    lua: Lua,
    host: Arc<Host>,
    events: mpsc::Receiver<(String, Option<Vec<u8>>)>,
    files: temp::TempDir,
}

impl Fixture {
    fn new() -> Result<Self> {
        let files = temp::TempDir::in_temp("Island SDK")?;
        modules::install_stdlib(&files.dir.join("island"))?;
        // SAFETY: Only our test chunks, SDK examples, and freshly built modules run here.
        let lua = unsafe { trusted_vm() };
        let package = lua.globals().get::<Table>("package")?;
        package.set("cpath", files.dir.join("?.dll").to_str().unwrap())?;
        let (tx, events) = mpsc::channel();
        let host = Arc::new(Host {
            begin: 0.into(),
            end: 0.into(),
            rejected: OnceLock::new(),
            events: tx,
        });
        let handle = Arc::as_ptr(&host) as usize;
        assert_eq!(handle as f64 as usize, handle);
        let island = lua.create_table()?;
        island.set(
            "native_api",
            lua.create_function(|_, ()| Ok(LightUserData((&raw const API).cast_mut().cast())))?,
        )?;
        island.set(
            "native_handle",
            lua.create_function(move |_, ()| Ok(handle))?,
        )?;
        lua.globals().set("island", island)?;
        Ok(Self {
            lua,
            host,
            events,
            files,
        })
    }

    fn pairs(&self, expected: usize) {
        assert_eq!(
            self.host.begin.load(Ordering::SeqCst),
            expected,
            "busy_begin"
        );
        assert_eq!(self.host.end.load(Ordering::SeqCst), expected, "busy_end");
    }
}

#[test]
fn clipboard_validates_before_publish_and_recovers_without_truncation() -> Result {
    let f = Fixture::new()?;
    // 测试入口只将 HGLOBAL 交给合成接收方，不打开系统剪贴板。
    fs::copy(
        modules::cdylib::build(&["clipboard"], true).join("island_clipboard.dll"),
        f.files.dir.join("island/clipboard_fixture.dll"),
    )?;
    f.lua
        .load(
            r#"
        local write = require("island.clipboard_fixture").write
        for _, text in ipairs({false, 42, "", "private\0data", "\255"}) do
            local ok, err = write(text)
            assert(ok == nil and err == "invalid")
        end
        local ok, err = write("private", true)
        assert(ok == nil and err == "busy")
        local text = string.rep("雨\n🌤\r\n風\r", 100000) .. "结尾"
        assert(#text > 1024 * 1024)
        local ok, copy = write(text)
        assert(ok == true and copy == string.rep("雨\r\n🌤\r\n風\r\n", 100000) .. "结尾")
    "#,
        )
        .exec()?;
    f.pairs(2); // 非法输入必须在尝试发布前拒绝。
    Ok(())
}

#[test]
fn utf8_matches_lua53_byte_positions_and_errors() -> Result {
    let f = Fixture::new()?;
    f.lua
        .load(
            r#"
        local u = require "island.utf8"
        local s = u.char(0, 0x7f, 0x80, 0x20ac, 0x1f600, 0x10ffff)
        local starts = {1, 2, 3, 5, 8, 12}
        local points = {0, 0x7f, 0x80, 0x20ac, 0x1f600, 0x10ffff}
        assert(u.char() == "" and #s == 15 and u.len(s) == 6)
        local n = 0
        for i, cp in u.codes(s) do
            n = n + 1
            assert(starts[n] == i and points[n] == cp and u.codepoint(s, i) == cp)
            assert(u.offset(s, n) == i and u.offset(s, n - 7) == i)
        end
        assert(n == 6 and u.char(u.codepoint(s, 1, -1)) == s)
        local iter = u.codes("ab")
        assert(iter("ab", 1.5) == 1 and iter("ab", 1) == 2)
        local match = {}
        for ch in s:gmatch(u.charpattern) do match[#match + 1] = ch end
        assert(#match == 6 and table.concat(match) == s)
        assert(u.offset(s, 7) == #s + 1 and u.offset(s, 8) == nil)
        assert(u.offset(s, -7) == nil and u.offset(s, 0, -1) == 12)
        assert(u.len(s, 5, 5) == 1 and u.len(s, 3, -100) == 0 and u.len("", 1) == 0)
        assert(select('#', u.codepoint(s, 3, 1)) == 0)
        assert(u.char(0xd800) == "\237\160\128" and u.codepoint(u.char(0xdfff)) == 0xdfff)
        for _, bad in ipairs({"\128", "\192\128", "\224\128\128", "\240\128\128\128",
                              "\226\130", "\244\144\128\128", "\255"}) do
            local count, i = u.len("ok" .. bad)
            assert(count == nil and i == 3)
            assert(not pcall(u.codepoint, bad))
            assert(not pcall(function() for _ in u.codes(bad) do end end))
        end
        assert(not pcall(function() for _ in u.codes("a\128") do end end))
        assert(not pcall(u.char, -1) and not pcall(u.char, 0x110000) and not pcall(u.char, 1.5))
        assert(not pcall(u.offset, s, 1, 4) and not pcall(u.len, s, -100))
    "#,
        )
        .exec()?;
    f.pairs(0);
    Ok(())
}

#[test]
fn json_preserves_text_and_array_positions_and_recovers_after_invalid_input() -> Result {
    let f = Fixture::new()?;
    f.lua
        .load(
            r#"
        local json = require "island.json"
        local text = '译文 "}, "secret":true\n\\\0☃'
        local quoted = assert(json.quote(text))
        local reply = assert(json.decode('{"text":[' .. quoted .. ',null,-1.5],"ok":false}'))
        assert(reply.text[1] == text and reply.text[2] == nil and reply.text[3] == -1.5)
        assert(reply.ok == false and reply.secret == nil)
        assert(json.decode('{"a\\u0000b":true}')["a\0b"] == true)
        assert(json.decode("null") == nil and select(2, json.decode("null")) == nil)
        local nested = string.rep("[", 40) .. "1" .. string.rep("]", 40)
        local value = assert(json.decode(nested))
        for i = 1,40 do value = value[1] end
        assert(value == 1)
        local deep = string.rep("[", 200) .. "1" .. string.rep("]", 200)
        for _, body in ipairs({'{"key":', "1e999", deep, "\255", "1"..string.rep(" ", 1024*1024)}) do
            local bad, err = json.decode(body)
            assert(bad == nil and type(err) == "string")
        end
        assert(not json.quote("\255") and json.decode('"\\u2603"') == "☃")
        "#,
        )
        .exec()?;
    f.pairs(0);
    Ok(())
}

// A wrong DLL, URL or command line should fail the test even if no peer ever connects.
fn accept_peer(listener: &TcpListener) -> io::Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(5)))?;
                return Ok(stream);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "peer did not connect",
                    ));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    }
}

fn read_request(stream: &TcpStream) -> io::Result<(String, String, Vec<u8>)> {
    let mut input = BufReader::new(stream);
    let mut request = String::new();
    input.read_line(&mut request)?;
    let mut headers = String::new();
    let mut len = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            len = value.trim().parse::<usize>().unwrap();
        }
        headers.push_str(&line.to_ascii_lowercase());
    }
    let mut body = vec![0; len];
    input.read_exact(&mut body)?;
    Ok((request, headers, body))
}

#[test]
fn http_sends_binary_bodies_headers_and_balances_each_wait() -> Result {
    let f = Fixture::new()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    f.lua
        .globals()
        .set("url", format!("http://{}", listener.local_addr()?))?;
    let (release, stall) = mpsc::channel::<()>();
    let server = thread::spawn(move || -> io::Result<()> {
        for expected in ["GET /?x=1", "POST /upload", "POST /empty", "PATCH /"] {
            let mut stream = accept_peer(&listener)?;
            let (line, headers, body) = read_request(&stream)?;
            assert_eq!(line.trim_end(), format!("{expected} HTTP/1.1"));
            assert!(headers.contains("x-island: sdk\r\n"));
            if expected.starts_with("GET") || expected == "POST /empty" {
                assert!(body.is_empty());
            } else {
                assert_eq!(body, b"\0\xfftest");
            }
            stream.write_all(b"HTTP/1.1 418 Test\r\nConnection: close\r\nX-Reply: Yes\r\nContent-Length: 3\r\n\r\n\0\xff!")?;
        }
        for partial_body in [false, true] {
            let mut stream = accept_peer(&listener)?;
            read_request(&stream)?;
            if partial_body {
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nx")?;
            }
            let _ = stall.recv_timeout(Duration::from_secs(8));
        }
        Ok(())
    });
    f.lua
        .load(
            r#"
        http = require "island.http"
        opts = { headers = { ["X-Island"] = "SDK" } }
        function check(r, err)
            assert(r, err)
            assert(r.status == 418 and r.body == "\0\255!" and r.headers["x-reply"] == "Yes")
        end
        check(http.get(url .. "?x=1#local", opts))
    "#,
        )
        .exec()?;
    f.pairs(1);
    f.lua
        .load(r#"check(http.post(url .. "/upload", "\0\255test", opts))"#)
        .exec()?;
    f.pairs(2);
    f.lua
        .load(r#"check(http.post(url .. "/empty", opts))"#)
        .exec()?;
    f.pairs(3);
    f.lua.load(r#"check(http.request { url=url, method="PATCH", headers=opts.headers, body="\0\255test" })"#).exec()?;
    f.pairs(4);
    for pairs in [5, 6] {
        let started = Instant::now();
        f.lua
            .load(
                r#"
        local r, err = http.get(url, {timeout_ms=100})
        assert(r == nil and err == "timeout", tostring(err))
        "#,
            )
            .exec()?;
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "timeout_ms was not applied"
        );
        f.pairs(pairs);
        release.send(())?;
    }
    server.join().unwrap()?;
    f.lua
        .load(
            r#"
        local r, err = http.get(url, {timeout_ms=300})
        assert(r == nil and type(err) == "string" and #err > 0)
        assert(not pcall(http.request, {url=42}))
        assert(not pcall(http.get, url, {headers={x=23}}))
        assert(not pcall(http.post, url, false))
        assert(not pcall(http.get, url, {timeout_ms="100"}))
    "#,
        )
        .exec()?;
    f.pairs(7);
    let tls = TcpListener::bind("127.0.0.1:0")?;
    f.lua
        .globals()
        .set("secure", format!("https://{}", tls.local_addr()?))?;
    let handshake = thread::spawn(move || -> io::Result<()> {
        let mut record = [0; 5];
        accept_peer(&tls)?.read_exact(&mut record)?;
        assert_eq!(record[..2], [0x16, 0x03], "expected a TLS handshake record");
        Ok(())
    });
    f.lua
        .load(
            r#"
        local r, err = http.get(secure, {timeout_ms=1000})
        assert(r == nil and type(err) == "string")
    "#,
        )
        .exec()?;
    handshake.join().unwrap()?;
    f.pairs(8);
    Ok(())
}

// A native argv/pipe probe makes these assertions independent of shell parsing, console
// encodings, PATH and installed scripting runtimes. It never launches a shell.
fn build_probe(dir: &Path) -> Result<PathBuf> {
    let src = dir.join("probe.rs");
    let exe = dir.join("argv probe.exe");
    fs::write(
        &src,
        r#"
        use std::{env, io::{Read, Write}, net::TcpStream, process, time::Duration};
        fn main() {
            let mut args = env::args().skip(1);
            match args.next().unwrap().as_str() {
                "argv" => for arg in args {
                    std::io::stdout().write_all(arg.as_bytes()).unwrap();
                    std::io::stdout().write_all(&[0]).unwrap();
                },
                "pipes" => {
                    std::io::stdout().write_all(&vec![0xfe; 256*1024]).unwrap();
                    std::io::stderr().write_all(&vec![0xfd; 256*1024]).unwrap();
                    std::io::copy(&mut std::io::stdin(), &mut std::io::stdout()).unwrap();
                    process::exit(7);
                }
                "context" => {
                    assert!(env::var_os("SystemRoot").is_some());
                    print!("{}", env::var("ISLAND_TEST_ENV").unwrap());
                    eprint!("{}", env::current_dir().unwrap().display());
                }
                "spawn" => {
                    let mut stream = TcpStream::connect(args.next().unwrap()).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
                    writeln!(stream, "{}", process::id()).unwrap();
                    std::io::copy(&mut std::io::stdin(), &mut stream).unwrap();
                    let mut ack = [0; 1];
                    stream.read_exact(&mut ack).unwrap();
                    stream.write_all(&ack).unwrap();
                }
                "descendant" => {
                    process::Command::new(env::current_exe().unwrap()).args(["hold", &args.next().unwrap()])
                        .spawn().unwrap();
                }
                "hold" => {
                    use std::os::windows::fs::OpenOptionsExt;
                    let mut marker = std::fs::File::options().write(true).create_new(true)
                        .share_mode(0).open(args.next().unwrap()).unwrap();
                    marker.write_all(b"ready").unwrap();
                    std::thread::sleep(Duration::from_secs(8));
                }
                _ => unreachable!(),
            }
        }
    "#,
    )?;
    let output = Command::new("rustc")
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(exe)
}

#[test]
fn process_quotes_captures_times_out_and_spawns_without_waiting() -> Result {
    let f = Fixture::new()?;
    f.lua
        .globals()
        .set("probe", build_probe(&f.files.dir)?.to_str().unwrap())?;
    f.lua.globals().set("dir", f.files.dir.to_str().unwrap())?;
    f.lua.load(r#"
        p = require "island.process"
        local args = {"", "a b", 'a"b', "space slash\\", 'a\\\\"b', "tab\there", "电源"}
        local r = assert(p.run {probe, "argv", unpack(args)})
        assert(r.ok and r.code == 0 and r.stderr == "" and r.stdout == table.concat(args, "\0") .. "\0")
        r = assert(p.run('"' .. probe .. '" argv "raw argument"'))
        assert(r.stdout == "raw argument\0")
        r = assert(p.run({probe, "context"}, {cwd=dir, env={island_test_env="已覆盖"}}))
        assert(r.ok and r.stdout == "已覆盖" and r.stderr == dir)
        local input = string.rep("a\0\255", 128 * 1024)
        r = assert(p.run({probe, "pipes"}, {stdin=input}))
        assert(not r.ok and r.code == 7)
        assert(r.stdout == string.rep("\254", 256 * 1024) .. input)
        assert(r.stderr == string.rep("\253", 256 * 1024))
        local missing, err = p.run {dir .. "/missing.exe"}
        assert(missing == nil and type(err) == "string" and #err > 0)
        assert(not pcall(p.run, {"x", false}) and not pcall(p.run, {}, {}))
        assert(not pcall(p.run, {probe}, {env={x=false}}))
    "#).exec()?;
    f.pairs(5);
    let marker = f.files.dir.join("descendant.ready");
    f.lua.globals().set("marker", marker.to_str().unwrap())?;
    f.lua
        .load(
            r#"
        local r,err = p.run({probe, "descendant", marker}, {timeout_ms=1500})
        assert(r == nil and err == "timeout", tostring(err))
    "#,
        )
        .exec()?;
    f.pairs(6);
    // A live descendant holds this file with exclusive sharing.
    assert_eq!(fs::read(marker)?, b"ready");

    let listener = TcpListener::bind("127.0.0.1:0")?;
    f.lua
        .globals()
        .set("address", listener.local_addr()?.to_string())?;
    let pid: u32 = f
        .lua
        .load(
            r#"
        local child = assert(p.spawn({probe, "spawn", address}, {stdin="binary\0\255"}))
        return child.pid
    "#,
        )
        .eval()?;
    f.pairs(6);
    let stream = accept_peer(&listener)?;
    let mut peer = BufReader::new(stream);
    let mut line = String::new();
    peer.read_line(&mut line)?;
    assert_eq!(line.trim().parse::<u32>()?, pid);
    let mut input = [0; 8];
    peer.read_exact(&mut input)?;
    assert_eq!(&input, b"binary\0\xff");
    peer.get_mut().write_all(b"!")?;
    peer.read_exact(&mut input[..1])?;
    assert_eq!(
        input[0], b'!',
        "spawn returned while child was still running"
    );
    let mut tail = Vec::new();
    peer.read_to_end(&mut tail)?;
    Ok(())
}

#[test]
fn standalone_modules_and_short_host_tables() -> Result {
    let f = Fixture::new()?;
    // Only the stable ABI header is readable.
    #[repr(C, align(8))]
    struct Header {
        version: u32,
        size: u32,
    }
    static OLD: Header = Header {
        version: 1,
        size: 8,
    };
    static SHORT: Header = Header {
        version: 2,
        size: 8,
    };
    f.lua
        .load(
            r#"
        saved = island
        island = nil
        http = require "island.http"
        p = require "island.process"
        local r, err = http.get("file:///unused")
        assert(r == nil and type(err) == "string")
        local cancel, reason = http.request_async({url="http://unused"}, function() end)
        assert(cancel == nil and reason == "missing Island native API")
        local child = assert(p.run {"cmd.exe", "/d", "/c", "exit 17"})
        assert(child.code == 17 and not child.ok)
        island = saved
    "#,
        )
        .exec()?;
    let island = f.lua.globals().get::<Table>("island")?;
    for header in [&OLD, &SHORT] {
        island.set(
            "native_api",
            f.lua.create_function(move |_, ()| {
                Ok(LightUserData(std::ptr::from_ref(header).cast_mut().cast()))
            })?,
        )?;
        f.lua
            .load(
                r#"
            for _, name in ipairs({"island.http", "island.process"}) do
                package.loaded[name] = nil
                local ok, e = pcall(require, name)
                assert(not ok and tostring(e):find("ABI 2"))
            end
        "#,
            )
            .exec()?;
    }
    f.pairs(0);
    Ok(())
}

#[test]
fn sdk_examples_run_and_join_the_native_worker_on_unload() -> Result {
    let f = Fixture::new()?;
    let dir = &f.files.dir;
    fs::write(
        dir.join("sdk_probe.c"),
        r#"
        #include "lua.h"
        #include "lauxlib.h"
        static int echo(lua_State *L) {
            size_t len;
            const char *bytes = luaL_checklstring(L, 1, &len);
            lua_pushlstring(L, bytes, len);
            return 1;
        }
        __declspec(dllexport) int luaopen_sdk_probe(lua_State *L) {
            lua_pushcfunction(L, echo);
            return 1;
        }
    "#,
    )?;
    native::build_examples(dir, true)?;
    lua_c_example_publishes_compact_42(dir)?;
    f.lua
        .load(
            r#"
        local echo = require "sdk_probe"
        assert(echo("sdk\0\255") == "sdk\0\255")
    "#,
        )
        .exec()?;
    let plugin_dir = dir.clone();
    f.lua.globals().get::<Table>("island")?.set(
        "native",
        f.lua.create_function(move |_, name: String| {
            Ok(plugin_dir.join(name).to_str().unwrap().to_owned())
        })?,
    )?;
    f.lua.load(r#"
        callbacks = {}
        island.log = {warn=function(...) error(...) end}
        island.ui = setmetatable({
            button=function(_, click) return {click=click} end,
            hstack=function(t) return t end,
        }, {__index=function(_, kind) return function(...) return {kind=kind, ...} end end})
        function island.on(event, fn) callbacks[event] = fn; return {cancel=function() callbacks[event]=nil end} end
        function island.activity(spec)
            current = {state=spec.state}
            function current:set(patch)
                for k,v in pairs(patch) do self.state[k] = v end
                views = spec.view(self.state)
            end
            function current:finish() self.finished = true end
            current:set {}
            return current
        end
    "#).exec()?;
    let examples = root().join("sdk/examples");
    f.lua
        .load(fs::read(examples.join("power_ffi.lua"))?)
        .exec()?;
    f.lua
        .load("assert(type(current.state.level) == 'string' and views.minimal.kind == 'symbol')")
        .exec()?;

    struct Unload<'a>(&'a Lua);
    impl Drop for Unload<'_> {
        fn drop(&mut self) {
            let _ = self
                .0
                .load("if callbacks.unload then callbacks.unload() end")
                .exec();
        }
    }
    let _unload = Unload(&f.lua);
    f.lua
        .load(fs::read(examples.join("native_counter/init.lua"))?)
        .exec()?;
    f.lua.load("views.expanded.bottom.click()").exec()?;
    let (event, payload) = f.events.recv_timeout(Duration::from_secs(3))?;
    assert_eq!(event, "counter");
    let data = f.lua.create_string(payload.unwrap())?;
    let callback = f
        .lua
        .globals()
        .get::<Table>("callbacks")?
        .get::<mlua::Function>(event)?;
    callback.call::<()>(data)?;
    f.lua
        .load("assert(current.state.count == 1); callbacks.unload(); callbacks.unload=nil")
        .exec()?;
    Ok(())
}

fn lua_c_example_publishes_compact_42(root_dir: &Path) -> Result {
    use island_core::{activity::HostCommand, view::ViewKind};
    use island_script::{PluginHost, UnloadResult, discover};

    let plugin = root_dir.join("plugins/lua-c-add");
    let shadow = root_dir.join("影子 %TEMP%/lua-c-add/1");
    fs::create_dir_all(&plugin)?;
    fs::create_dir_all(&shadow)?;
    fs::copy(
        root().join("sdk/examples/lua_c/init.lua"),
        plugin.join("init.lua"),
    )?;
    fs::copy(root_dir.join("add.dll"), shadow.join("add.dll"))?;
    let spec = discover(root_dir)?.plugins.remove(0);
    let mut host = PluginHost::new()?;
    // SAFETY: 插件入口和 cl 编译的 DLL 均来自本仓库示例。
    unsafe { host.load(spec, Some(&shadow)) }?;
    let output = host
        .recv_timeout(Duration::from_secs(5))
        .expect("SDK example output");
    let HostCommand::Upsert(snapshot) = output else {
        panic!("expected Activity, got {output:?}")
    };
    assert_eq!(snapshot.id.plugin.as_ref(), "lua-c-add");
    let slot = snapshot
        .views
        .compact_trailing
        .as_ref()
        .expect("Compact trailing Slot");
    assert!(
        matches!(&slot.kind, ViewKind::Text(t) if t.content.as_ref() == "42"),
        "{slot:?}"
    );
    assert_eq!(host.unload("lua-c-add"), UnloadResult::Exited);
    fs::remove_dir_all(shadow)?;
    Ok(())
}
