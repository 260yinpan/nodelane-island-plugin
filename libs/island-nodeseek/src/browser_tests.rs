use super::*;
use std::{
    io::{BufRead, BufReader, Write},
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
    assert!(session::Grant::new("session", &[13], 0).is_err());
    assert!(session::Grant::new("unrelated", &[65], 0).is_err());
    assert!(matches!(
        session::Grant::new("session", &[65], 1),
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

    let (w, rx) = worker(id);
    assert_eq!(call(&w, &rx, "profile"), Err(("unauthorized", None)));
    assert_eq!(call(&w, &rx, "logout"), Ok("{}".into()));
    w.stop();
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
            assert!(
                lines
                    .iter()
                    .any(|line| line.eq_ignore_ascii_case("Cookie: session=synthetic-only"))
            );
            if status == "wait" {
                started.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(5)).unwrap();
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
    for _ in 0..3 {
        assert_eq!(call(&w, &rx, "at"), Ok(r#"{"items":[]}"#.into()));
        assert_eq!(w.authorization(), None);
    }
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
        assert!(session::valid(&id));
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
    assert!(session::valid(&id) && dir.parent() == Some(std::env::temp_dir().as_path()));
    std::fs::remove_dir_all(dir).unwrap();
    assert!(status.success());
}
