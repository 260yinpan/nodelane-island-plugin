//! 在宿主的独立 VM 中验证网络速度插件。实机数据只做断言，不打印快照和地址。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "只使用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{ActivityId, ActivitySnapshot, ChannelPolicy, HostCommand, Presentation},
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Slot},
    stage::StageEvent,
    view::{ContentTransition, SeriesKind, Size, SymbolId, TextStyle},
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult};
use std::{
    fs,
    net::IpAddr,
    time::{Duration, Instant},
};
use support::{Fixture, next};
use windows::{Win32::System::LibraryLoader::GetModuleHandleW, core::HSTRING};

fn plugin() -> Fixture {
    let f = Fixture::new();
    fs::create_dir(f.dir.join("plugins/island")).unwrap();
    fs::write(
        f.dir.join("plugins/network.lua"),
        include_bytes!("../../../plugins/network.lua"),
    )
    .unwrap();
    f
}

fn native() -> Fixture {
    let f = plugin();
    let dll = cdylib::build(&["network"], false).join("island_network.dll");
    fs::copy(dll, f.dir.join("plugins/island/network.dll")).unwrap();
    f
}

fn snapshot(host: &PluginHost) -> ActivitySnapshot {
    let HostCommand::Upsert(s) = next(host) else {
        panic!("未收到网络速度快照");
    };
    assert_eq!(s.id, ActivityId::new("network", "speed"));
    *s
}

fn expanded(s: &ActivitySnapshot) -> Layout {
    layout::expanded(&s.views, s.views.expanded.size, 1280., &Monospace)
}

fn has(view: &Layout, value: &str) -> bool {
    view.primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.as_ref() == value))
}

fn addresses(view: &Layout) -> usize {
    view.primitives
        .iter()
        .filter(|p| {
            let Paint::Text(t) = &p.paint else {
                return false;
            };
            t.text
                .content
                .parse::<IpAddr>()
                .is_ok_and(|ip| !ip.is_loopback() && !ip.is_unspecified())
        })
        .count()
}

fn present(host: &PluginHost, mode: Presentation) {
    assert!(host.send(
        "network",
        PluginEvent::Presentation("speed".into(), Some(mode))
    ));
}

fn refresh(host: &PluginHost, view: &Layout) {
    let button = view
        .buttons()
        .find(|p| p.id == NodeId::Stable(Identity::Key("refresh".into())))
        .unwrap();
    assert_eq!(button.page, Some(0));
    assert!(host.route(StageEvent::Click {
        owner: Owner::Activity(ActivityId::new("network", "speed")),
        node: button.id.clone(),
        path: button.path.clone(),
        toggle: None,
    }));
}

#[test]
fn resident_plugin_samples_windows_previews_and_releases_the_dll() {
    let f = native();
    let path = HSTRING::from(f.dir.join("plugins/island/network.dll").as_path());
    // SAFETY: 只查询模块，不增加加载计数。
    let loaded = || unsafe { GetModuleHandleW(&path) }.is_ok();
    let mut host = f.start();
    let spec = &host.plugins()[0];
    assert_eq!(spec.name, "网络速度");
    assert_eq!(spec.version, "0.1.0");
    assert_eq!(
        spec.policy.channels["speed"],
        ChannelPolicy::DEFAULT_ACTIVITY
    );
    assert_eq!(spec.settings["online_ip"].as_bool(), Some(true));
    let view = expanded(&snapshot(&host));
    assert!(loaded());
    preview::check(&host, "network", "speed", "203.0.113.42");
    if !has(&view, "未连接网络") {
        // 只读本地路由，不展开、不联网；确认下一秒仍有真实定时器驱动采样。
        assert_eq!(addresses(&view), 1);
        snapshot(&host);
    }
    assert_eq!(host.unload("network"), UnloadResult::Exited);
    assert!(!loaded());
}

#[test]
#[ignore = "手动验证 Cloudflare HTTPS、原生事件及刷新时卸载；不输出地址"]
fn live_lookup_and_unload_during_refresh() {
    let f = native();
    let mut host = f.start();
    assert!(!has(&expanded(&snapshot(&host)), "未连接网络"));
    present(&host, Presentation::Expanded);
    let start = Instant::now();
    loop {
        let view = expanded(&snapshot(&host));
        assert!(start.elapsed() < Duration::from_secs(6) && !has(&view, "查询失败"));
        if addresses(&view) == 2 {
            refresh(&host, &view);
            break;
        }
    }
    assert!(has(&expanded(&snapshot(&host)), "查询中…"));
    assert_eq!(host.unload("network"), UnloadResult::Exited);
}

// 只替换读数和联网边界。用事件触发原定时器回调，模拟延迟采样和乱序回执。
fn simulated() -> Fixture {
    let f = plugin();
    fs::write(
        f.dir.join("plugins/island/network.lua"),
        r#"
        local value = "0 A 192.0.2.8 4000000 9000000"
        local active
        local function record(line)
            local file = assert(io.open(island.native("events"), "ab"))
            assert(file:write(line, "\n"))
            assert(file:close())
        end
        island.every = function(ms, sample)
            assert(ms == 1000)
            return island.on("sample", function(data) value = data; sample() end)
        end
        return {
            sample = function()
                if value == "offline" then return nil end
                local at, id, ip, tx, rx = value:match("^(%d+) (%S+) (%S+) (%d+) (%d+)$")
                return { at = tonumber(at), id = id, name = "网卡 " .. id, ip = ip,
                         sent = tonumber(tx), received = tonumber(rx), link = 1000000000 }
            end,
            lookup = function(event)
                assert((event == nil) == (active ~= nil))
                active = event
                record(event or "cancel")
                return true
            end,
        }
    "#,
    )
    .unwrap();
    f
}

fn send(host: &PluginHost, name: &str, message: &str) {
    assert!(host.send(
        "network",
        PluginEvent::Custom {
            name: name.into(),
            payload: Some(message.as_bytes().to_vec()),
        }
    ));
}

fn check(s: &ActivitySnapshot, rates: [&str; 4], totals: [&str; 2]) -> Layout {
    let compact = layout::compact(&s.views, 1280., CompactKind::Single, None, &Monospace);
    for (slot, icon, value) in [
        (Slot::CompactLeading, "Upload", &rates[..2]),
        (Slot::CompactTrailing, "Download", &rates[2..]),
    ] {
        let mut text = Vec::new();
        for p in compact.primitives.iter().filter(|p| p.path.slot == slot) {
            assert!(matches!(p.id, NodeId::Stable(_)));
            match &p.paint {
                Paint::Text(t) => {
                    if t.text.style == TextStyle::Metric {
                        assert_eq!(t.text.transition, Some(ContentTransition::Numeric));
                    }
                    text.push(t.text.content.as_ref());
                }
                Paint::Symbol(s) => assert_eq!(Some(s.id), SymbolId::parse(icon)),
                _ => panic!("意外的紧凑态控件"),
            }
        }
        assert_eq!(text, value);
    }
    let large = expanded(s);
    assert_eq!(large.size, Size::new(480., 260.));
    assert!(
        !layout::compact(
            &s.views,
            1280.,
            CompactKind::Single,
            Some(&large),
            &Monospace
        )
        .has_elements()
    );
    assert!(
        large
            .primitives
            .iter()
            .any(|p| matches!(p.paint, Paint::PageIndicator { count: 2, .. }))
    );
    let mut kpis = Vec::new();
    let mut charts = 0;
    for p in large.primitives.iter().filter(|p| p.page.is_some()) {
        assert!(p.rect.y >= 100. && p.rect.bottom() <= 240.);
        match &p.paint {
            Paint::Text(t) if t.text.style == TextStyle::Kpi => {
                assert_eq!(p.page, Some(1));
                kpis.push(t.text.content.as_ref());
            }
            Paint::Series(series) => {
                assert_eq!(series.kind, SeriesKind::Sparkline);
                assert_eq!(series.samples.len(), 30);
                assert_eq!(p.rect.width, (432. - 10.) / 2.);
                charts += 1;
            }
            _ => {}
        }
    }
    assert_eq!(kpis, totals);
    assert_eq!(charts, 2);
    large
}

#[test]
fn counters_use_elapsed_time_and_rebase_across_resets_switches_and_outages() {
    let f = simulated();
    let mut host = f.start();
    let idle = ["0", "B/s", "0", "B/s"];
    check(&snapshot(&host), idle, ["0", "0"]);
    send(&host, "sample", "2 A 192.0.2.8 4003000 51000000");
    let view = check(
        &snapshot(&host),
        ["1.5", "KB/s", "21", "MB/s"],
        ["3.0", "42"],
    );
    assert!(has(&view, "KB") && has(&view, "MB"));
    for row in [
        "3 A 192.0.2.8 0 0",
        "4 B 192.0.2.8 8000000 8000000",
        "5 B 192.0.2.9 9000000 9000000",
        "offline",
        "7 B 192.0.2.9 10000000 10000000",
    ] {
        send(&host, "sample", row);
        let view = check(&snapshot(&host), idle, ["3.0", "42"]);
        if row == "offline" {
            assert!(has(&view, "未连接网络") && !has(&view, "192.0.2.9"));
            assert!(view.buttons().next().is_none());
        }
    }
    send(&host, "sample", "8 B 192.0.2.9 10001000 1010000000");
    check(
        &snapshot(&host),
        ["1.0", "KB/s", "1.0", "GB/s"],
        ["4.0", "1.0"],
    );
    assert_eq!(host.unload("network"), UnloadResult::Exited);
    assert!(!f.dir.join("plugins/events").exists());
}

#[test]
fn expanded_only_lookup_handles_failure_manual_refresh_cache_settings_and_late_replies() {
    let f = simulated();
    let mut host = f.start();
    snapshot(&host);
    let next = || expanded(&snapshot(&host));
    present(&host, Presentation::Expanded);
    assert!(has(&next(), "查询中…"));
    send(&host, "island.network.1", "");
    let failed = next();
    assert!(has(&failed, "查询失败") && has(&failed, "192.0.2.8"));
    send(&host, "sample", "1 A 192.0.2.8 4003000 9000000");
    let backoff = next();
    assert!(has(&backoff, "查询失败") && has(&backoff, "3.0"));
    refresh(&host, &backoff);
    assert!(has(&next(), "查询中…"));
    send(&host, "island.network.2", "203.0.113.9\n加拿大");
    let ready = next();
    assert!(has(&ready, "203.0.113.9") && has(&ready, "加拿大"));
    present(&host, Presentation::Compact);
    present(&host, Presentation::Expanded);
    send(&host, "sample", "299 A 192.0.2.8 4003000 9000000");
    assert!(has(&next(), "加拿大"));
    send(&host, "sample", "302 A 192.0.2.8 4003000 9000000");
    assert!(has(&next(), "查询中…"));
    present(&host, Presentation::Compact);
    next();
    present(&host, Presentation::Expanded);
    assert!(has(&next(), "查询中…"));
    send(&host, "island.network.3", "203.0.113.7\n旧地址");
    send(&host, "sample", "303 B 192.0.2.1 0 0");
    let changed = next();
    assert!(has(&changed, "查询中…") && has(&changed, "192.0.2.1"));
    send(&host, "sample", "309 B 192.0.2.1 3000 6000");
    let lost = next();
    assert!(has(&lost, "查询失败"));
    refresh(&host, &lost);
    assert!(has(&next(), "查询中…"));

    for enabled in [false, true] {
        let settings = toml::Table::from_iter([("online_ip".into(), enabled.into())]);
        // SAFETY: 热应用时仍只加载本仓库插件和测试夹具。
        assert_eq!(
            unsafe { host.update_settings("network", settings, None) }.unwrap(),
            SettingsUpdate::Applied
        );
        let view = expanded(&snapshot(&host));
        assert!(view.buttons().next().is_none());
        assert!(has(
            &view,
            if enabled {
                "查询中…"
            } else {
                "联网查询已关闭"
            }
        ));
    }
    assert_eq!(host.unload("network"), UnloadResult::Exited);
    let trace = fs::read_to_string(f.dir.join("plugins/events")).unwrap();
    assert_eq!(trace.matches("island.network.").count(), 7);
    assert!(trace.ends_with("island.network.7\ncancel\n"));
}
