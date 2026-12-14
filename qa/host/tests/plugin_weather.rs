//! 真实 LuaJIT、JSON 模块和偏好会话，网络与十五分钟刷新时钟由夹具控制。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "共用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{ActivityId, ActivitySnapshot, HostCommand, Presentation},
    arbiter::Owner,
    layout::{self, CompactKind, Layout, Monospace, Paint},
    prefs::{PrefsNode, SettingValue},
    stage::StageEvent,
    view::Size,
};
use island_script::{
    PluginEvent, PluginHost, PluginRouter, PrefsSession, PrefsUpdate, SettingsUpdate, UnloadResult,
    discover,
};
use std::{fs, os::windows::io::AsRawHandle, sync::mpsc, time::Duration};
use support::{Fixture, next};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::WaitForSingleObject,
};

const CITY: &str = r#"
[plugins.weather.settings.city]
name = "杭州"
latitude = 30.29365
longitude = 120.16142
"#;

const REPORT: &str = r#"{
    "current":{"temperature_2m":17.5,"time":"2026-09-13T21:45","weather_code":80,"is_day":0,"wind_speed_10m":3.6,"wind_direction_10m":359},
    "hourly":{"time":["2026-09-13T21:00","2026-09-13T22:00","2026-09-13T23:00","2026-09-14T00:00","2026-09-14T01:00","2026-09-14T02:00","2026-09-14T03:00"],
        "precipitation_probability":[98,85,null,75,30,0,9],"rain":[44,2.1,1.3,null,0.4,0,0.1],"showers":[0,0.3,0.2,0,0,0,0.1]}
}"#;

const HTTP: &str = r#"
local pending, late, urls, now = {}, {}, {}, 1700000000
local function schedule(id, fn)
    assert(not pending[id], id)
    pending[id] = fn
    return function() late[id], pending[id] = fn, nil end
end
os.time = function() return now end
island.after = function(ms, fn)
    assert(ms == 900000)
    return { cancel = schedule("timer", fn) }
end
island.on("step", function(input)
    local id, data = input:match("^(%S+)%s*(.*)$")
    if id == "idle" then assert(not next(pending))
    elseif id == "url" then assert(urls[#urls]:find(data, 1, true))
    elseif id == "count" then assert(#urls == tonumber(data))
    else
        local tasks = id:sub(1,1) == "!" and late or pending
        id = id:gsub("^!", "")
        local fn = assert(tasks[id], id)
        tasks[id] = nil
        if id == "timer" then now = now + 900; fn()
        elseif data == "timeout" then fn(nil, "timeout")
        else fn({status = data == "denied" and 403 or 200, body = data}) end
    end
    island.activity {id = "receipt"}
end)
return { request_async = function(opts, callback)
    assert(opts.timeout_ms <= 10000 and not opts.body and not opts.headers)
    local url = opts.url
    urls[#urls + 1] = url
    local id = url:match("^https://geocoding%-api%.open%-meteo%.com/v1/(search)%?")
        or url:match("^https://api%.open%-meteo%.com/v1/(forecast)%?")
    assert(id)
    if id == "forecast" then
        assert(url:find("forecast_hours=7", 1, true) and url:find("wind_speed_unit=ms", 1, true))
        assert(not url:find("name=", 1, true))
    end
    return schedule(id, callback)
end }
"#;

fn files(config: &str, live: bool) -> Fixture {
    let f = Fixture::new();
    let dir = f.dir.join("plugins/island");
    fs::create_dir(&dir).unwrap();
    fs::write(f.dir.join("config.toml"), config).unwrap();
    fs::copy(
        "../../plugins/weather.lua",
        f.dir.join("plugins/weather.lua"),
    )
    .unwrap();
    let dll = cdylib::build(if live { &["json", "http"] } else { &["json"] }, false);
    fs::copy(dll.join("island_json.dll"), dir.join("json.dll")).unwrap();
    if live {
        fs::copy(dll.join("island_http.dll"), dir.join("http.dll")).unwrap();
    } else {
        fs::write(dir.join("http.lua"), HTTP).unwrap();
    }
    f
}

fn present(host: &PluginHost, mode: Option<Presentation>) {
    assert!(host.send(
        "weather",
        PluginEvent::Presentation("forecast".into(), mode)
    ));
}

fn step(host: &PluginHost, input: &str) -> Vec<ActivitySnapshot> {
    assert!(host.send(
        "weather",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(input.as_bytes().to_vec()),
        }
    ));
    let mut out = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id.id.as_ref() == "receipt" => return out,
            HostCommand::Upsert(s) => {
                assert_eq!(s.id, ActivityId::new("weather", "forecast"));
                out.push(*s);
            }
            _ => panic!("天气插件回调失败"),
        }
    }
}

fn expanded(s: &ActivitySnapshot) -> Layout {
    layout::expanded(&s.views, s.views.expanded.size, 1280., &Monospace)
}

fn has(view: &Layout, value: &str) -> bool {
    view.primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.as_ref() == value))
}

fn refresh(host: &PluginHost, view: &Layout) {
    let button = view.buttons().find(|p| {
        matches!(&p.paint, Paint::Button(b) if b.accessible_name.as_deref() == Some("刷新天气"))
    }).unwrap();
    assert!(host.route(StageEvent::Click {
        owner: Owner::Activity(ActivityId::new("weather", "forecast")),
        node: button.id.clone(),
        path: button.path.clone(),
        toggle: None,
    }));
}

#[test]
#[ignore = "使用公开的杭州中心坐标验证 Open-Meteo 和实际异步 HTTP 模块"]
fn live_forecast_and_unload_during_refresh() {
    let f = files(CITY, true);
    let mut host = f.start();
    present(&host, Some(Presentation::Expanded));
    loop {
        let Some(HostCommand::Upsert(s)) = host.recv_timeout(Duration::from_secs(13)) else {
            panic!("天气服务未返回可用结果");
        };
        let view = expanded(&s);
        assert!(!has(&view, "暂时无法获取天气，请重试"));
        if has(&view, "Open-Meteo") {
            assert!(has(&view, "杭州") && has(&view, "降水概率"));
            refresh(&host, &view);
            let HostCommand::Upsert(loading) = next(&host) else {
                panic!("刷新失败")
            };
            assert!(
                expanded(&loading)
                    .primitives
                    .iter()
                    .any(|p| matches!(&p.paint, Paint::Button(b) if b.loading))
            );
            break;
        }
    }
    assert_eq!(host.unload("weather"), UnloadResult::Exited);
}

#[test]
fn forecast_keeps_midnight_and_missing_samples_aligned_and_recovers_after_failure() {
    let f = files(CITY, false);
    let mut host = f.start();
    assert!(has(&expanded(&step(&host, "idle")[0]), "杭州"));
    present(&host, Some(Presentation::Expanded));
    step(&host, "url latitude=30.29365&longitude=120.16142");
    let report = format!("forecast {REPORT}");
    let data = step(&host, &report).pop().unwrap();
    let compact = layout::compact(&data.views, 1280., CompactKind::Single, None, &Monospace);
    assert!(has(&compact, "18°") && data.views.minimal.is_some());
    let full = expanded(&data);
    assert_eq!(full.size, Size::new(480., 260.));
    let movement = |layout: &Layout| {
        layout.primitives.iter().find_map(|p| match &p.paint {
            Paint::Canvas(c) => c.scroll,
            _ => None,
        })
    };
    assert_eq!(movement(&compact), None);
    let rain = movement(&full).unwrap();
    assert!(rain.vertical);
    let y = |value: &str| {
        full.primitives
            .iter()
            .find_map(|p| match &p.paint {
                Paint::Text(t) if t.text.content.as_ref() == value => Some(p.rect.center().1),
                _ => None,
            })
            .unwrap()
    };
    for (name, value) in [
        ("当地时间", "22:00"),
        ("降水概率", "85%"),
        ("雨量 mm", "2.4"),
    ] {
        assert_eq!(y(name), y(value));
    }
    for value in [
        "阵雨",
        "北风",
        "3.6 m/s",
        "Open-Meteo",
        "22:00",
        "00:00",
        "03:00",
        "85%",
        "—",
        "0%",
        "9%",
        "2.4",
        "0.0",
        "0.2",
    ] {
        assert!(has(&full, value), "缺少 {value}");
    }
    assert!(!has(&full, "98%") && !has(&full, "44.0"));
    present(&host, Some(Presentation::Compact));
    assert!(
        step(&host, "count 1")
            .pop()
            .unwrap()
            .views
            .expanded
            .bottom
            .is_none()
    );
    present(&host, Some(Presentation::Expanded));
    assert!(has(
        &expanded(&step(&host, "count 1").pop().unwrap()),
        "阵雨"
    ));
    step(&host, "timer");
    let stale = step(&host, "forecast timeout").pop().unwrap();
    let failed = expanded(&stale);
    assert!(has(&failed, "更新失败") && has(&failed, "18°"));
    assert!(
        !layout::compact(
            &stale.views,
            1280.,
            CompactKind::Single,
            Some(&failed),
            &Monospace
        )
        .has_elements()
    );
    refresh(&host, &failed);
    let snow = report.replace("80,", "73,").replace("17.5", "-4.2");
    let back = expanded(&step(&host, &snow).pop().unwrap());
    assert!(has(&back, "中雪") && has(&back, "-4°") && !has(&back, "更新失败"));
    assert!(movement(&back).unwrap().period_ms > rain.period_ms);
    refresh(&host, &back);
    let clear = report
        .replace("80,", "0,")
        .replace("\"is_day\":0", "\"is_day\":1");
    let sun = expanded(&step(&host, &clear).pop().unwrap());
    assert!(has(&sun, "晴") && !movement(&sun).unwrap().vertical);
    present(&host, None);
    step(&host, "idle");
    assert_eq!(host.unload("weather"), UnloadResult::Exited);
}

#[test]
fn changing_city_cancels_requests_and_rejects_late_results() {
    let f = files(CITY, false);
    let mut host = f.start();
    step(&host, "idle");
    present(&host, Some(Presentation::Expanded));
    step(&host, "count 1");
    fn change(host: &mut PluginHost, settings: &str) {
        // SAFETY: 本次更新只重用隔离目录中的受信任脚本和 DLL。
        assert_eq!(
            unsafe { host.update_settings("weather", settings.parse().unwrap(), None) }.unwrap(),
            SettingsUpdate::Applied
        );
    }
    change(
        &mut host,
        "city = { name = '宁波', latitude = 29.88, longitude = 121.55 }",
    );
    step(&host, "url latitude=29.88000&longitude=121.55000");
    assert!(step(&host, &format!("!forecast {REPORT}")).is_empty());
    let failed = expanded(&step(&host, "forecast invalid").pop().unwrap());
    assert!(
        has(&failed, "宁波") && has(&failed, "暂时无法获取天气，请重试") && !has(&failed, "18°")
    );
    refresh(&host, &failed);
    let active = expanded(&step(&host, &format!("forecast {REPORT}")).pop().unwrap());
    assert!(has(&active, "宁波") && has(&active, "18°"));
    refresh(&host, &active);
    step(&host, "count 4");
    present(&host, None);
    step(&host, "idle");
    assert!(step(&host, &format!("!forecast {REPORT}")).is_empty());
    change(
        &mut host,
        "city = { name = '无效坐标', latitude = 95, longitude = 121.55 }",
    );
    present(&host, Some(Presentation::Compact));
    assert!(has(&expanded(&step(&host, "idle").pop().unwrap()), "天气"));
    assert_eq!(host.unload("weather"), UnloadResult::Exited);
}

fn rows(session: &PrefsSession) -> Vec<PrefsNode> {
    // SAFETY: 会话持有唤醒事件，直到本次有界等待结束。
    let wake = unsafe { WaitForSingleObject(HANDLE(session.wake_handle().as_raw_handle()), 5000) };
    assert_eq!(wake, WAIT_OBJECT_0);
    let Some(PrefsUpdate::Page(page)) = session.try_take() else {
        panic!("天气偏好加载失败")
    };
    let PrefsNode::Section { children, .. } = page.tabs[0].children[0].content() else {
        panic!("缺少选城区")
    };
    children.clone()
}

fn choose(session: &PrefsSession, row: &PrefsNode) {
    let PrefsNode::Row {
        trailing: Some(action),
        ..
    } = row.content()
    else {
        panic!("缺少选城动作")
    };
    let PrefsNode::Action(action) = action.content() else {
        panic!("缺少按钮")
    };
    assert!(session.action(action.on_click.clone(), None));
}

#[test]
fn location_is_opt_in_and_search_replies_are_scoped_to_the_preferences_session() {
    let f = files("", false);
    let spec = discover(&f.dir).unwrap().plugins.remove(0);
    let (tx, rx) = mpsc::channel();
    let mut router = PluginRouter::default();
    router.set_config_writer(move |_, key, value| {
        assert_eq!(key, "city");
        tx.send(value.clone()).unwrap();
        Ok(value.unwrap_or_else(|| toml::Table::new().into()))
    });
    let mut host = PluginHost::with_router(router).unwrap();
    // SAFETY: 临时插件目录只含本仓库脚本和测试模块。
    unsafe { host.load(spec, None) }.unwrap();
    preview::check(&host, "weather", "forecast", "杭州");
    present(&host, Some(Presentation::Compact));
    assert!(has(
        &expanded(&step(&host, "idle")[0]),
        "请在插件偏好中选择城市"
    ));
    let search = || {
        let session = host.router().open_preferences("weather").unwrap().unwrap();
        let input = rows(&session);
        let PrefsNode::Input { on_change, .. } = input[1].content() else {
            panic!("缺少输入框")
        };
        assert!(session.action(
            on_change.clone(),
            Some(SettingValue::String(" 杭州& ".into()))
        ));
        let page = rows(&session);
        step(&host, "idle");
        let PrefsNode::Action(button) = page[2].content() else {
            panic!("缺少搜索按钮")
        };
        assert!(session.action(button.on_click.clone(), None));
        rows(&session);
        step(
            &host,
            "url /search?language=zh&count=5&name=%E6%9D%AD%E5%B7%9E%26",
        );
        session
    };
    let response = r#"search {"results":[{"name":"杭州","admin1":"四川","latitude":30.06517,"longitude":102.19527},{"name":"杭州","admin1":"浙江","latitude":30.29365,"longitude":120.16142},{"name":"非法","latitude":999,"longitude":0}]}"#;
    drop(search());
    let s = search();
    step(&host, &format!("!{response}"));
    step(&host, response);
    let results = rows(&s);
    assert_eq!(results.len(), 5);
    assert!(
        matches!(results[4].content(), PrefsNode::Row { description: Some(text), .. } if text == "浙江")
    );
    assert!(rx.try_recv().is_err());
    choose(&s, &results[4]);
    let selected = rows(&s);
    let saved = rx.try_recv().unwrap().unwrap();
    assert_eq!(saved["name"].as_str(), Some("杭州"));
    assert_eq!(saved["longitude"].as_float(), Some(120.16142));
    step(&host, "url latitude=30.29365&longitude=120.16142");
    choose(&s, &selected[0]);
    rows(&s);
    assert!(rx.try_recv().unwrap().is_none());
    step(&host, "idle");
    assert_eq!(host.unload("weather"), UnloadResult::Exited);
}
