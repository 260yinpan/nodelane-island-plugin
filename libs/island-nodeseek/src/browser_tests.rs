use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::CloseHandle,
        System::{JobObjects::*, Threading::GetCurrentProcess},
    },
    core::{GUID, PCWSTR},
};

fn grant(until: u64) -> session::Grant {
    session::Grant::new(
        "session",
        &"synthetic-only".encode_utf16().collect::<Vec<_>>(),
        until,
        "synthetic client/1",
    )
    .unwrap()
}

#[test]
fn rejects_invalid_profiles_and_grants() {
    for id in [
        "",
        ".",
        "../x",
        "v2:../x",
        "12345678-1234-1234-1234-1234567890/1",
    ] {
        assert!(!session::valid(id));
    }
    for value in [&[13][..], &[65, 0, 66], &[59]] {
        assert!(session::Grant::new("session", value, 0, "test").is_err());
    }
    for agent in ["", " ", "agent\r\nX: injected", "agent\0other"] {
        assert!(session::Grant::new("session", &[65], 0, agent).is_err());
    }
    assert!(session::Grant::new("unrelated", &[65], 0, "test").is_err());
    assert!(matches!(
        session::Grant::new("session", &[65], 1, "test"),
        Err("expired")
    ));
}

fn worker(id: &str) -> (Worker, mpsc::Receiver<()>) {
    let (tx, rx) = mpsc::channel();
    let worker = Worker::start(id.into(), move |event| {
        if event == READY {
            let _ = tx.send(());
        }
    })
    .unwrap();
    (worker, rx)
}

fn call(w: &Worker, rx: &mpsc::Receiver<()>, kind: &str) -> Reply {
    assert!(w.request(kind.into()));
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    w.poll().unwrap()
}

fn run(id: &str) {
    // SAFETY: 只计数这个合成测试进程及其派生进程，包含测试期间已经自行退出的子进程。
    let job = unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).unwrap();
        AssignProcessToJobObject(job, GetCurrentProcess()).unwrap();
        job
    };

    assert!(!session::valid(id));
    let profile = format!("v2:{id}");
    session::tests::check_storage(&profile);
    let (w, rx) = worker(&profile);
    assert_eq!(call(&w, &rx, "at"), Err(("unauthorized", None)));
    let bridge = Bridge {
        state: w.state.clone(),
        notify: Arc::new(|_| {}),
    };
    let mut saved = None;
    bridge.state.lock().unwrap().authorization = Some("pending");
    bridge.closed(&profile, Err("cancelled"), &mut saved);
    bridge.closed(&profile, Ok(grant(0)), &mut saved);
    assert_eq!(w.authorization(), Some("cancelled"));
    assert!(saved.is_none());
    bridge.state.lock().unwrap().authorization = Some("pending");
    bridge.closed(&profile, Ok(grant(u64::MAX)), &mut saved);
    assert_eq!(w.authorization(), Some("accepted"));
    w.stop();
    bridge.state.lock().unwrap().authorization = Some("pending");
    bridge.closed(&profile, Ok(grant(0)), &mut None);
    assert_ne!(bridge.state.lock().unwrap().authorization, Some("accepted"));

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    transport::PORT
        .set(server.local_addr().unwrap().port())
        .unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let redirect = format!(
        "302 Found\r\nLocation: http://{}/",
        other.local_addr().unwrap()
    );
    const OK: (&str, &str) = ("200 OK", r#"{"data":[],"private":"discard"}"#);
    let (started, waiting) = mpsc::channel();
    let (resume, released) = mpsc::channel();
    let responder = thread::spawn(move || {
        for (status, body) in [
            (
                "200 OK\r\nSet-Cookie: theme=blue; Path=/; Max-Age=3600\r\nSet-Cookie: token=other; Path=/\r\nSet-Cookie: session=other; Path=/\r\nSet-Cookie: sortBy=postTime; Path=/",
                r#"<script id="temp-script">eyJ1c2VyIjp7Im1lbWJlcl9pZCI6NywibWVtYmVyX25hbWUiOiJkZW1vIn19</script>"#,
            ),
            (
                "200 OK\r\nSet-Cookie: theme=; Path=/; Max-Age=0",
                r#"{"data":{"atMe":2,"reply":0,"message":1}}"#,
            ),
            ("200 OK", r#"{"success":true,"data":[]}"#),
            (
                "200 OK\r\nRetry-After: 1200",
                r#"{"success":false,"code":429}"#,
            ),
            ("502 Bad Gateway", ""),
            ("200 OK", r#"{"success":true,"gain":5,"current":211}"#),
            (
                "500 Internal Server Error",
                r#"{"success":false,"message":"今天已完成签到，请勿重复操作"}"#,
            ),
            ("stale", OK.1),
            OK,
            OK,
            OK,
            ("429 Too Many Requests\r\nRetry-After: 7", ""),
            ("403 Forbidden", ""),
            (&redirect, ""),
            ("401 Unauthorized", ""),
            ("200 OK", "<html>verification required</html>"),
            ("200 OK", r#"{"success":false,"code":403}"#),
            ("cut", ""),
            ("wait", ""),
            ("wait", ""),
        ] {
            let (mut socket, _) = server.accept().unwrap();
            let lines = BufReader::new(&socket)
                .lines()
                .map_while(Result::ok)
                .take_while(|l| !l.is_empty())
                .collect::<Vec<_>>();
            let mut cookies = lines
                .iter()
                .filter(|line| line.to_ascii_lowercase().starts_with("cookie:"));
            let expected = if body.contains("atMe") {
                "Cookie: theme=blue; session=synthetic-only"
            } else {
                "Cookie: session=synthetic-only"
            };
            assert!(cookies.next().unwrap().eq_ignore_ascii_case(expected));
            assert!(cookies.next().is_none());
            assert!(
                lines
                    .iter()
                    .any(|line| line.eq_ignore_ascii_case("User-Agent: synthetic client/1"))
            );
            let referer = if lines[0].starts_with("GET /api/notification/message/") {
                "Referer: https://www.nodeseek.com/notification"
            } else if lines[0].starts_with("GET /api/account/credit/") {
                assert_eq!(lines[0], "GET /api/account/credit/page-1 HTTP/1.1");
                "Referer: https://www.nodeseek.com/credit"
            } else {
                "Referer: https://www.nodeseek.com/"
            };
            if lines[0].contains("/api/attendance") {
                let random = status.starts_with("502");
                assert_eq!(
                    lines[0],
                    format!("POST /api/attendance?random={random} HTTP/1.1")
                );
                for expected in [
                    "Origin: https://www.nodeseek.com",
                    "Content-Length: 0",
                    "X-Requested-With: XMLHttpRequest",
                ] {
                    assert!(lines.iter().any(|h| h.eq_ignore_ascii_case(expected)));
                }
            }
            assert!(lines.iter().any(|line| line.eq_ignore_ascii_case(referer)));
            if body.contains("atMe") {
                assert_eq!(lines[0], "GET /api/notification/unread-count HTTP/1.1");
            }
            if lines[0].starts_with("GET / ") {
                assert!(
                    lines
                        .iter()
                        .any(|line| line.starts_with("Accept: text/html"))
                );
                assert!(
                    !lines
                        .iter()
                        .any(|line| line.starts_with("X-Requested-With:"))
                );
            }
            if status == "wait" {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(5)).unwrap();
                continue;
            }
            if status == "stale" {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(5)).unwrap();
                write!(socket, "HTTP/1.1 200 OK\r\nConnection: close\r\nSet-Cookie: theme=stale; Path=/; Max-Age=3600\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                assert_eq!(socket.read(&mut [0]).unwrap(), 0);
                started.send(()).unwrap();
                continue;
            }
            let (status, len) = match status {
                "cut" => ("200 OK", 500),
                s if s.starts_with("302") || s.starts_with("429") => (s, 6_000_000),
                s => (s, body.len()),
            };
            write!(
                socket,
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n{body}"
            )
            .unwrap();
        }
    });
    let (w, rx) = worker(&profile);
    assert_eq!(
        call(&w, &rx, "profile"),
        Ok(r#"{"name":"demo","uid":"7"}"#.into())
    );
    assert_eq!(session::load(&profile).unwrap().cookies.lines().count(), 1);
    assert_eq!(
        call(&w, &rx, "counts"),
        Ok(r#"{"at":2,"message":1,"reply":0}"#.into())
    );
    assert_eq!(session::load(&profile).unwrap().cookies.lines().count(), 0);
    assert_eq!(
        call(&w, &rx, "attendance"),
        Ok(r#"{"signed":false}"#.into())
    );
    assert_eq!(call(&w, &rx, "attendance"), Err(("limited", Some(1200000))));
    // 随机签到的 502 不应触发自动重发，下一次 POST 必须是明确选择的固定模式。
    assert_eq!(call(&w, &rx, "sign_random"), Err(("network", None)));
    assert_eq!(
        call(&w, &rx, "sign_fixed"),
        Ok(r#"{"coin":211,"gain":5,"signed":true}"#.into())
    );
    assert_eq!(call(&w, &rx, "sign_fixed"), Err(("network", None)));
    // 在收完响应但还未提交结果时撤销。下一请求和重载均不能继承该响应的 Cookie。
    assert!(w.request("at".into()));
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    {
        let mut state = w.state.lock().unwrap();
        resume.send(()).unwrap();
        waiting.recv_timeout(Duration::from_secs(6)).unwrap();
        state.cancel();
    }
    for kind in ["at", "reply", "message"] {
        assert_eq!(call(&w, &rx, kind), Ok(r#"{"items":[]}"#.into()));
        assert_eq!(w.authorization(), None);
    }
    assert_eq!(session::load(&profile).unwrap().cookies.lines().count(), 0);
    assert_eq!(call(&w, &rx, "at"), Err(("limited", Some(7000))));
    assert_eq!(call(&w, &rx, "at"), Err(("blocked", None)));
    w.stop();
    let (w, rx) = worker(&profile);
    assert_eq!(call(&w, &rx, "at"), Err(("blocked", None)));
    for expected in ["blocked", "expired", "blocked", "blocked"] {
        grant(u64::MAX).save(&profile).unwrap();
        assert_eq!(call(&w, &rx, "at"), Err((expected, None)));
        assert_eq!(session::load(&profile).err(), Some(expected));
    }
    grant(u64::MAX).save(&profile).unwrap();
    assert!(matches!(
        call(&w, &rx, "at"),
        Err(("network" | "invalid", None))
    ));
    assert_eq!(call(&w, &rx, "logout"), Ok("{}".into()));
    assert_eq!(call(&w, &rx, "at"), Err(("unauthorized", None)));
    grant(u64::MAX).save(&profile).unwrap();
    assert!(w.request("at".into()));
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    w.abort();
    resume.send(()).unwrap();
    assert!(w.request("at".into()));
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    w.stop();
    resume.send(()).unwrap();
    responder.join().unwrap();
    other.set_nonblocking(true).unwrap();
    assert_eq!(
        other.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(rx.try_recv().is_err());
    session::clear(&profile).unwrap();

    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: 句柄属于当前测试的私有 Job，计数完成后释放。
    unsafe {
        QueryInformationJobObject(
            Some(job),
            JobObjectBasicAccountingInformation,
            (&raw mut info).cast(),
            size_of_val(&info) as u32,
            None,
        )
        .unwrap();
        CloseHandle(job).unwrap();
    }
    assert_eq!(info.TotalProcesses, 1);
    let views = login::ENVIRONMENTS.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(views, 0);
    println!(
        "3 syncs, reload, HTTP 302/401/403/429, HTML/JSON challenges, disconnect, cancel, logout and unload; WebView2 environments = {views}, child processes = {}",
        info.TotalProcesses - 1
    );
}

#[test]
fn native_sync_and_cleanup_spawn_no_browser() {
    const TEST: &str = "ISLAND_NODESEEK_HTTP_TEST";
    if let Ok(id) = std::env::var(TEST) {
        assert!(session::valid(&format!("v2:{id}")));
        assert_eq!(
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap(),
            std::env::temp_dir().join(&id)
        );
        return run(&id);
    }
    let id = format!("{:?}", GUID::new().unwrap());
    let dir = std::env::temp_dir().join(&id);
    std::fs::create_dir(&dir).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
        .env(TEST, &id)
        .env("LOCALAPPDATA", &dir)
        .status()
        .unwrap();
    assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
    std::fs::remove_dir_all(dir).unwrap();
    assert!(status.success());
}
