//! Windows 本机订阅读数。插件线程轮询 CLI 和按需启动的 Token 统计，卸载前回收。

#[allow(dead_code, reason = "复用 Lua 5.1 绑定和宿主 ABI 校验")]
#[path = "../../lua.rs"]
mod lua;
mod tokens;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use lua::{Function, Lua};
use serde_json::Value;
use std::{
    env,
    ffi::{CStr, c_char, c_int, c_void},
    fs,
    io::{self, Read, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use windows::Win32::{Foundation::HANDLE, System::Pipes::PeekNamedPipe};

const LIMIT: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
const NO_WINDOW: u32 = 0x08000000;
// app-server 使用按行分隔的 JSON，初始化成功后才发送读数请求。
const INITIALIZE: &[u8] = br#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"island_quota","version":"0.2.4"}}}
"#;
const READ_LIMITS: &[u8] = br#"{"method":"initialized"}
{"id":2,"method":"account/rateLimits/read","params":null}
"#;
type Result<T> = std::result::Result<T, &'static str>;

fn directory(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn home(key: &str, folder: &str) -> Option<PathBuf> {
    directory(key).or_else(|| directory("USERPROFILE").map(|p| p.join(folder)))
}

fn read_json(path: &Path) -> Result<Value> {
    let file = fs::File::open(path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            "missing"
        } else {
            "unavailable"
        }
    })?;
    let mut buf = Vec::new();
    file.take(LIMIT as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "unavailable")?;
    if buf.len() > LIMIT {
        return Err("invalid");
    }
    serde_json::from_slice(&buf).map_err(|_| "invalid")
}

// 登录文件的值会进入 HTTP 请求头，拒绝空值、空白和控制字符。
fn header_value(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or("invalid")
}

fn claude_login(dir: &Path) -> Result<(String, Option<String>)> {
    let data = read_json(&dir.join(".credentials.json"))?;
    let oauth = &data["claudeAiOauth"];
    // expiresAt 是访问令牌有效期，不是订阅到期日。
    let token = header_value(&oauth["accessToken"])?;
    let plan = match (
        oauth["subscriptionType"].as_str(),
        oauth["rateLimitTier"].as_str(),
    ) {
        (Some("max"), Some("default_claude_max_5x")) => Some("Max 5x"),
        (Some("max"), Some("default_claude_max_20x")) => Some("Max 20x"),
        (plan, _) => plan,
    };
    Ok((token.to_owned(), plan.map(str::to_owned)))
}

extern "C-unwind" fn claude_token(lua: Lua) -> c_int {
    let dir = home("CLAUDE_CONFIG_DIR", ".claude").ok_or("missing");
    let (token, plan) = match dir.and_then(|p| claude_login(&p)) {
        Ok(login) => login,
        Err(e) => return lua.failure(e),
    };
    lua.push_bytes(token.as_bytes());
    if let Some(plan) = plan {
        lua.push_bytes(plan.as_bytes());
        2
    } else {
        1
    }
}

fn codex_auth() -> Result<Value> {
    let dir = home("CODEX_HOME", ".codex").ok_or("missing")?;
    read_json(&dir.join("auth.json"))
}

fn codex_login(auth: &Value) -> Result<(&str, &str)> {
    // 旧版登录文件可能没有 auth_mode；API Key 登录不代表 ChatGPT 订阅。
    let legacy = auth["auth_mode"].is_null() && auth["OPENAI_API_KEY"].is_null();
    if auth["auth_mode"] != "chatgpt" && !legacy {
        return Err("missing");
    }
    let tokens = &auth["tokens"];
    Ok((
        header_value(&tokens["access_token"])?,
        header_value(&tokens["account_id"])?,
    ))
}

fn codex_subscription(auth: &Value, account: &str) -> Option<(String, String)> {
    // ID token 仅提供同一账户的套餐和到期日，查询方还须核对实际套餐。
    let payload = auth["tokens"]["id_token"].as_str()?.split('.').nth(1)?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let profile = &claims["https://api.openai.com/auth"];
    if profile["chatgpt_account_id"].as_str()? != account {
        return None;
    }
    Some((
        profile["chatgpt_plan_type"].as_str()?.to_owned(),
        profile["chatgpt_subscription_active_until"]
            .as_str()?
            .to_owned(),
    ))
}

extern "C-unwind" fn codex_token(lua: Lua) -> c_int {
    let auth = match codex_auth() {
        Ok(auth) => auth,
        Err(e) => return lua.failure(e),
    };
    let (token, account) = match codex_login(&auth) {
        Ok(login) => login,
        Err(e) => return lua.failure(e),
    };
    lua.push_bytes(token.as_bytes());
    lua.push_bytes(account.as_bytes());
    if let Some((plan, until)) = codex_subscription(&auth, account) {
        lua.push_bytes(plan.as_bytes());
        lua.push_bytes(until.as_bytes());
        4
    } else {
        2
    }
}

fn codex_expiry(result: &Value, auth: &Value) -> Option<String> {
    let (expected, until) = codex_subscription(auth, result["accountId"].as_str()?)?;
    let plan = result["rateLimitsByLimitId"]["codex"]["planType"]
        .as_str()
        .or_else(|| result["rateLimits"]["planType"].as_str())?;
    (expected == plan).then_some(until)
}

fn valid_page(key: &str) -> bool {
    matches!(key, "overview" | "agy" | "wallets")
}

// 页名独立于账号、额度和安装目录；重启时只恢复一个短标识。
extern "C-unwind" fn page(lua: Lua) -> c_int {
    let Some(dir) = directory("LOCALAPPDATA").map(|p| p.join("Island/state")) else {
        return lua.failure("unavailable");
    };
    let file = dir.join("quota-page");
    if lua.kind(1) <= 0 {
        let mut key = String::new();
        if let Ok(f) = fs::File::open(file)
            && f.take(33).read_to_string(&mut key).is_ok()
            && valid_page(&key)
        {
            lua.push_bytes(key.as_bytes());
            return 1;
        }
        return 0;
    }
    let Some(key) = lua.text(1).ok().filter(|s| valid_page(s)) else {
        return lua.failure("invalid");
    };
    if fs::create_dir_all(&dir)
        .and_then(|()| fs::write(file, &key))
        .is_err()
    {
        return lua.failure("unavailable");
    }
    lua.push_bytes(key.as_bytes());
    1
}

fn executable(dir: &Path, name: &str) -> Option<PathBuf> {
    let exe = dir.join(name);
    if exe.is_file() {
        return Some(exe);
    }
    // npm 全局安装仅在 PATH 暴露脚本。直接调用对应的 x64 程序，取消时不会遗留 Node 子进程。
    if name != "codex.exe" || !dir.join("codex.cmd").is_file() {
        return None;
    }
    let package = dir.join("node_modules/@openai/codex");
    [
        package.join("node_modules/@openai/codex-win32-x64"),
        package,
    ]
    .into_iter()
    .flat_map(|root| {
        let vendor = root.join("vendor/x86_64-pc-windows-msvc");
        [vendor.join("bin/codex.exe"), vendor.join("codex/codex.exe")]
    })
    .find(|p| p.is_file())
}

struct Request {
    child: Child,
    started: Instant,
    buffer: Vec<u8>,
    consumed: usize,
}

impl Request {
    fn start(kind: &str) -> Result<Self> {
        let (name, default) = match kind {
            "codex" => ("codex.exe", "Programs/OpenAI/Codex/bin"),
            "agy" => ("agy.exe", "agy/bin"),
            _ => return Err("invalid"),
        };
        // 不通过 shell 或当前工作目录解析可执行文件，兼容安装后尚未更新的 PATH。
        let path = env::var_os("PATH").unwrap_or_default();
        let exe = env::split_paths(&path)
            .filter(|p| p.is_absolute())
            .chain(directory("LOCALAPPDATA").map(|p| p.join(default)))
            .find_map(|p| executable(&p, name))
            .ok_or("missing")?;
        let mut cmd = Command::new(exe);
        if let Some(home) = directory("USERPROFILE") {
            cmd.current_dir(home);
        }
        if kind == "codex" {
            cmd.arg("app-server").stdin(Stdio::piped());
        } else {
            cmd.args(["usage", "--json"]).stdin(Stdio::null());
        }
        let child = cmd
            .creation_flags(NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "unavailable")?;
        Self::new(child)
    }

    fn new(child: Child) -> Result<Self> {
        let mut job = Self {
            child,
            started: Instant::now(),
            buffer: Vec::new(),
            consumed: 0,
        };
        if let Some(input) = &mut job.child.stdin {
            input.write_all(INITIALIZE).map_err(|_| "unavailable")?;
        }
        Ok(job)
    }

    fn poll(&mut self) -> Result<Option<Vec<u8>>> {
        if self.started.elapsed() >= TIMEOUT {
            return Err("timeout");
        }
        let exit = self.child.try_wait().map_err(|_| "unavailable")?;
        let output = self.child.stdout.as_mut().unwrap();
        let pipe = HANDLE(output.as_raw_handle());
        let mut available = 0;
        // 匿名管道可能尚未收到完整行，只读已经到达的字节，不能阻塞插件消息泵。
        // SAFETY: stdout 在调用期间保持打开；只请求可读长度，不传数据缓冲区。
        let peek = unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut available), None) };
        if peek.is_err() && exit.is_none() {
            return Ok(None);
        }
        if self.buffer.len() + available as usize > LIMIT {
            return Err("invalid");
        }
        output
            .take(available as u64)
            .read_to_end(&mut self.buffer)
            .map_err(|_| "unavailable")?;
        if let Some(input) = &mut self.child.stdin {
            // App Server 同时发通知。只处理匹配请求 ID 的完整 JSON 行，不返回账户资料。
            for line in self.buffer[self.consumed..].split_inclusive(|&b| b == b'\n') {
                if !line.ends_with(b"\n") {
                    break;
                }
                self.consumed += line.len();
                let Ok(mut msg) = serde_json::from_slice::<Value>(line) else {
                    continue;
                };
                let Some(id @ (1 | 2)) = msg["id"].as_u64() else {
                    continue;
                };
                let result = &mut msg["result"];
                if !result.is_object() {
                    return Err("unavailable");
                }
                if id == 1 {
                    input.write_all(READ_LIMITS).map_err(|_| "unavailable")?;
                    continue;
                }
                if result["accountId"].is_string()
                    && let Ok(auth) = codex_auth()
                    && let Some(until) = codex_expiry(result, &auth)
                {
                    result["subscriptionExpiresAt"] = Value::String(until);
                }
                result.as_object_mut().unwrap().remove("accountId");
                return Ok(Some(result.to_string().into_bytes()));
            }
        } else if exit.is_some_and(|status| status.success()) {
            return Ok(Some(std::mem::take(&mut self.buffer)));
        }
        if exit.is_some() {
            Err("unavailable")
        } else {
            Ok(None)
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum Job {
    Cli(Request),
    Tokens(tokens::Scan),
}

type Slot = Option<Job>;
const TYPE: &CStr = c"island.quota.request";
const _: () = assert!(align_of::<Slot>() <= 8);

#[link(name = "lua51", kind = "raw-dylib")]
unsafe extern "C-unwind" {
    fn lua_newuserdata(l: Lua, bytes: usize) -> *mut c_void;
    fn luaL_newmetatable(l: Lua, name: *const c_char) -> c_int;
    fn luaL_checkudata(l: Lua, index: c_int, name: *const c_char) -> *mut c_void;
    fn lua_setmetatable(l: Lua, index: c_int) -> c_int;
    fn lua_pushvalue(l: Lua, index: c_int);
    fn lua_pushcclosure(l: Lua, f: Function, upvalues: c_int);
    fn lua_pushboolean(l: Lua, value: c_int);
}

extern "C-unwind" fn start(lua: Lua) -> c_int {
    spawn(lua, |kind| Request::start(kind).map(Job::Cli))
}

extern "C-unwind" fn token_usage(lua: Lua) -> c_int {
    spawn(lua, |kind| tokens::Scan::start(kind).map(Job::Tokens))
}

fn spawn(lua: Lua, launch: impl FnOnce(&str) -> Result<Job>) -> c_int {
    let Ok(kind) = lua.text(1) else {
        return lua.failure("invalid");
    };
    // SAFETY: 先为本 VM 的完整 userdata 安装终结器，再启动查询。
    let slot = unsafe {
        let slot = lua_newuserdata(lua, size_of::<Slot>()).cast::<Slot>();
        slot.write(None);
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_setmetatable(lua, -2);
        slot
    };
    match launch(&kind) {
        Ok(job) => {
            // SAFETY: 新槽仍由栈顶持有。
            unsafe { slot.write(Some(job)) };
            1
        }
        Err(e) => lua.failure(e),
    }
}

extern "C-unwind" fn cancel(lua: Lua) -> c_int {
    let _busy = lua::BusyGuard::enter(lua);
    finalize(lua)
}

extern "C-unwind" fn finalize(lua: Lua) -> c_int {
    // SAFETY: 元表校验后取走请求；取消与 GC 可重复执行。
    unsafe { (*luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>()).take() };
    0
}

extern "C-unwind" fn poll(lua: Lua) -> c_int {
    // SAFETY: 首参持有已校验的槽，返回 Lua 前结束借用。
    let slot = unsafe { &mut *luaL_checkudata(lua, 1, TYPE.as_ptr()).cast::<Slot>() };
    let Some(job) = slot else {
        return lua.failure("closed");
    };
    let result = match job {
        Job::Cli(cli) => cli.poll(),
        Job::Tokens(scan) => scan.poll(),
    };
    let Some(result) = result.transpose() else {
        return 0;
    };
    {
        let _busy = lua::BusyGuard::enter(lua);
        slot.take();
    }
    match result {
        Ok(body) => {
            lua.push_bytes(&body);
            1
        }
        Err(e) => lua.failure(e),
    }
}

#[unsafe(no_mangle)]
extern "C-unwind" fn luaopen_island_quota(lua: Lua) -> c_int {
    lua.module(&[(c"poll", poll), (c"cancel", cancel)]);
    // SAFETY: 元表仅本模块可见，方法表在其下方。
    unsafe {
        luaL_newmetatable(lua, TYPE.as_ptr());
        lua_pushvalue(lua, -2);
        lua.set(c"__index");
        lua_pushcclosure(lua, finalize, 0);
        lua.set(c"__gc");
        lua_pushboolean(lua, 0);
        lua.set(c"__metatable");
    }
    lua.module(&[
        (c"start", start),
        (c"tokens", token_usage),
        (c"codex_token", codex_token),
        (c"claude_token", claude_token),
        (c"page", page),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_shim_resolves_to_the_native_cli() {
        let dir = env::temp_dir().join(format!("Island npm {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("codex.cmd"), "exit 1").unwrap();
        assert_eq!(executable(&dir, "codex.exe"), None);
        let bin = dir.join("node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin");
        fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("codex.exe");
        fs::write(&exe, []).unwrap();
        assert_eq!(executable(&dir, "codex.exe"), Some(exe));
        assert_eq!(executable(&dir, "agy.exe"), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_the_current_claude_access_token_is_accepted() {
        let dir = env::temp_dir().join(format!("Island 额度 {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert_eq!(claude_login(&dir), Err("missing"));
        let path = dir.join(".credentials.json");
        for (token, expected) in [
            ("selected", Ok("selected")),
            (r"bad\r\nheader", Err("invalid")),
        ] {
            let bytes = format!(
                r#"{{"claudeAiOauth":{{"accessToken":"{token}","refreshToken":"ignored","subscriptionType":"max","rateLimitTier":"default_claude_max_5x","expiresAt":1800000000}}}}"#
            );
            fs::write(&path, &bytes).unwrap();
            assert_eq!(
                claude_login(&dir),
                expected.map(|t: &str| (t.to_owned(), Some("Max 5x".into())))
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn codex_login_requires_chatgpt_credentials_and_safe_headers() {
        let mut auth = serde_json::json!({"tokens":{
            "access_token":"login","account_id":"a","refresh_token":"ignore"
        }});
        assert_eq!(codex_login(&auth), Ok(("login", "a")));
        auth["OPENAI_API_KEY"] = "key".into();
        assert_eq!(codex_login(&auth), Err("missing"));
        auth["auth_mode"] = "apikey".into();
        assert_eq!(codex_login(&auth), Err("missing"));
        auth["auth_mode"] = "chatgpt".into();
        assert_eq!(codex_login(&auth), Ok(("login", "a")));
        for field in ["account_id", "access_token"] {
            for bad in ["", "a\r\nX: y"] {
                let mut invalid = auth.clone();
                invalid["tokens"][field] = bad.into();
                assert_eq!(codex_login(&invalid), Err("invalid"));
            }
        }
    }

    #[test]
    fn codex_expiry_belongs_to_the_current_subscription() {
        let until = "2027-01-15T08:00:00Z";
        let claims = serde_json::json!({"exp":123, "https://api.openai.com/auth":{
            "chatgpt_account_id":"a","chatgpt_plan_type":"plus","chatgpt_subscription_active_until":until
        }});
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        let auth = serde_json::json!({"tokens":{"id_token":format!("header.{payload}.sig")}});
        for (account, plan, expected) in [
            ("a", Some("plus"), Some(until)),
            ("a", None, None),
            ("a", Some("free"), None),
            ("b", Some("plus"), None),
        ] {
            let result = serde_json::json!({"accountId":account,"rateLimits":{"planType":plan}});
            assert_eq!(codex_expiry(&result, &auth).as_deref(), expected);
        }
    }

    fn app_server_fixture() {
        let mut lines = io::stdin().lines();
        for method in ["initialize", "initialized", "account/rateLimits/read"] {
            let msg: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            assert_eq!(msg["method"], method);
            if method == "initialize" {
                println!("\n{}", serde_json::json!({"id":1,"result":{}}));
            }
        }
        println!("{}", serde_json::json!({"method":"account/updated"}));
        println!("{}", serde_json::json!({"id":2,"result":{"rateLimits":{}}}));
        // 模拟收到结果后仍在等待下一条命令的常驻服务。
        let _ = lines.next();
    }

    #[test]
    fn poll_filters_notifications_and_reaps_the_server() {
        if env::var_os("ISLAND_QUOTA_FIXTURE").is_some() {
            return app_server_fixture();
        }
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env("ISLAND_QUOTA_FIXTURE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut job = Request::new(child).unwrap();
        loop {
            if let Some(body) = job.poll().unwrap() {
                assert_eq!(body, br#"{"rateLimits":{}}"#);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        job.started -= TIMEOUT;
        assert_eq!(job.poll(), Err("timeout"));
        assert!(job.child.try_wait().unwrap().is_none());
        drop(job);
    }
}
