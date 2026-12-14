use super::*;
use std::time::Instant;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::GUID;

fn bridge() -> Bridge {
    Bridge {
        state: Arc::default(),
        notify: Arc::new(|_| {}),
    }
}

#[test]
fn fixed_destinations_and_dismissed_commands() {
    assert!(valid_id(&format!("{:?}", GUID::new().unwrap())));
    for id in ["", ".", "../x", "12345678-1234-1234-1234-1234567890/1"] {
        assert!(!valid_id(id));
    }
    let profile = site::url("profile", None, None).unwrap();
    assert!(resource(&profile, "GET", Some(&profile)));
    for url in [
        "https://www.nodeseek.com.other.invalid/",
        "https://www.nodeseek.com@host.invalid/",
        "https://other.invalid/",
        "file:///local",
        "http://www.nodeseek.com/",
        "https://www.nodeseek.com:443/",
    ] {
        assert!(!navigation(url, None));
        assert!(!resource(url, "GET", Some(&profile)));
    }
    assert!(!resource(&profile, "POST", Some(&profile)));
    assert!(!resource(
        "https://www.nodeseek.com/other",
        "GET",
        Some(&profile)
    ));
    assert!(!navigation("https://challenges.cloudflare.com/", None));
    let bridge = bridge();
    bridge.state.lock().unwrap().showing = true;
    assert!(bridge.opening());
    bridge.state.lock().unwrap().serial = 7;
    bridge.finish(6, Ok("stale".into()));
    assert!(bridge.active(7));
    bridge.finish(7, Err("network"));
    bridge.finish(7, Ok("duplicate".into()));
    assert_eq!(bridge.state.lock().unwrap().reply, Some(Err("network")));
    bridge.state.lock().unwrap().stop = true;
    assert!(!bridge.opening());
}

fn marker(env: &ICoreWebView2Environment, web: &ICoreWebView2, write: bool) -> String {
    let (tx, rx) = mpsc::channel();
    let mut token = 0;
    // SAFETY: 本测试的全新隐藏控制器在本地返回合成站点，根本不访问官网。
    unsafe {
        let page = if write {
            "<script>localStorage.setItem('fixture','kept');document.title = 'saved'</script>"
        } else {
            "<script>document.title = localStorage.getItem('fixture') || 'empty'</script>"
        };
        let stream = windows::Win32::UI::Shell::SHCreateMemStream(Some(page.as_bytes())).unwrap();
        let reply = env
            .CreateWebResourceResponse(
                &stream,
                200,
                w!("OK"),
                w!("Content-Type: text/html\r\nCache-Control: no-store"),
            )
            .unwrap();
        let json = windows::Win32::UI::Shell::SHCreateMemStream(Some(
            br#"{"data":[],"private":"discard"}"#,
        ))
        .unwrap();
        let notifications = env
            .CreateWebResourceResponse(
                &json,
                200,
                w!("OK"),
                w!("Content-Type: application/json\r\nCache-Control: no-store"),
            )
            .unwrap();
        web.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
            .unwrap();
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                let args = args.ok_or(E_FAIL)?;
                let url = uri(&args.Request()?)?.0;
                args.SetResponse(if url == "https://fixture.invalid/notifications" {
                    &notifications
                } else {
                    &reply
                })
            })),
            &mut token,
        )
        .unwrap();
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, _| {
                let mut title = PWSTR::null();
                let result = sender
                    .ok_or(E_FAIL.into())
                    .and_then(|web| web.DocumentTitle(&mut title))
                    .map(|_| take_pwstr(title));
                let _ = tx.send(result);
                Ok(())
            })),
            &mut token,
        )
        .unwrap();
        web.Navigate(w!("https://fixture.invalid/")).unwrap();
    }
    wait_with_pump(rx).unwrap().unwrap()
}

fn run_sample(id: &str, expected: &str) {
    let start = Instant::now();
    let mut browser = Browser::new(id).expect("isolated WebView2 environment");
    let view = View::create(&browser.env, browser.frame.window).unwrap();
    // SAFETY: 隐藏控制器只显示本地虚构域，以非敏感存储标识验证专属用户目录持久性。
    let web = unsafe { view.0.CoreWebView2().unwrap() };
    assert_eq!(marker(&browser.env, &web, expected == "saved"), expected);
    let (tx, rx) = mpsc::channel();
    let mut state = bridge();
    state.notify = Arc::new(move |_| {
        let _ = tx.send(());
    });
    let events = read(
        &browser.env,
        &web,
        "at".into(),
        "https://fixture.invalid/notifications".into(),
        0,
        state.clone(),
    )
    .unwrap();
    wait_with_pump(rx).unwrap();
    assert_eq!(
        state.state.lock().unwrap().reply.take(),
        Some(Ok(r#"{"items":[]}"#.into()))
    );
    let target = Rc::new(RefCell::new(String::new()));
    restrict(&browser.env, &web, Some(target.clone())).unwrap();
    browser.reader = Some(Reader {
        _view: view,
        web,
        target,
        events: Some(events),
    });
    if expected == "kept" {
        let (tx, rx) = mpsc::channel();
        state.notify = Arc::new(move |_| {
            let _ = tx.send(());
        });
        state.state.lock().unwrap().serial = 1;
        browser.request("logout".into(), 1, state.clone()).unwrap();
        wait_with_pump(rx).unwrap();
        assert_eq!(state.state.lock().unwrap().reply, Some(Ok("{}".into())));
    }
    let created = start.elapsed();
    let mut processes = Vec::new();
    // SAFETY: 只检查该测试专属环境枚举出的进程统计数据。
    unsafe {
        let infos = browser
            .env
            .cast::<ICoreWebView2Environment8>()
            .unwrap()
            .GetProcessInfos()
            .unwrap();
        let mut count = 0;
        infos.Count(&mut count).unwrap();
        for i in 0..count {
            let mut id = 0;
            infos
                .GetValueAtIndex(i)
                .unwrap()
                .ProcessId(&mut id)
                .unwrap();
            let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, id as u32) else {
                continue;
            };
            processes.push(handle);
        }
        println!(
            "NodeSeek standalone synthetic test. START {created:?} PID_COUNT {}",
            processes.len()
        );
    }
    let now = Instant::now();
    drop(browser);
    let release = now.elapsed();
    for handle in processes {
        // SAFETY: 只等待本次测试从专有 WebView2 进程组取得的进程句柄，不操作系统其他浏览器。
        unsafe {
            assert_eq!(WaitForSingleObject(handle, 10000), WAIT_OBJECT_0);
            CloseHandle(handle).unwrap();
        }
    }
    println!(
        "STA close {release:?}; processes exited after {:?}",
        now.elapsed()
    );
}

#[test]
fn isolated_browser_profile_retains_state_then_clears_and_stops() {
    const TEST: &str = "ISLAND_WEBVIEW_TEST";
    if let Ok(id) = std::env::var(TEST) {
        assert!(valid_id(&id));
        assert_eq!(
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap(),
            std::env::temp_dir().join(&id)
        );
        unsafe extern "system" fn timeout(_: HWND, _: u32, _: usize, _: u32) {
            // SAFETY: 只中断测试子进程当前线程上失去回执的消息泵。
            unsafe { PostQuitMessage(1) }
        }
        // SAFETY: 隔离测试子进程里的单一 STA，全部对象先于 COM 反初始化而释放。
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            assert_ne!(SetTimer(None, 0, 30000, Some(timeout)), 0);
        }
        run_sample(&id, "saved");
        run_sample(&id, "kept");
        run_sample(&id, "empty");
        // SAFETY: 与本测试线程成功的初始化配对。
        unsafe { CoUninitialize() }
        return;
    }
    let id = format!("{:?}", GUID::new().unwrap());
    let dir = std::env::temp_dir().join(&id);
    std::fs::create_dir(&dir).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", thread::current().name().unwrap(), "--nocapture"])
        .env(TEST, &id)
        .env("LOCALAPPDATA", &dir)
        .env_remove("WEBVIEW2_USER_DATA_FOLDER")
        .env_remove("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS")
        .env_remove("WEBVIEW2_BROWSER_EXECUTABLE_FOLDER")
        .status()
        .unwrap();
    assert!(status.success());
    assert!(valid_id(&id) && dir.parent() == Some(std::env::temp_dir().as_path()));
    std::fs::remove_dir_all(dir).unwrap();
}
