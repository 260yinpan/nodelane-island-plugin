//! 用本机计数器和原始入口验证采样、宿主布局、翻页与释放。
#[path = "common/cdylib.rs"]
mod cdylib;
#[allow(dead_code, reason = "各插件只使用共享夹具中的部分操作")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    Stage,
    activity::{ActivityId, ActivitySnapshot, ActivityViews, ChannelPolicy, HostCommand},
    geometry::Viewport,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Primitive, Slot},
    prefs::PreviewRequest,
    stage::{Gesture, Input},
    view::{Color, ContentTransition, Rect, Size},
};
use island_script::{PluginHost, SettingsUpdate, UnloadResult};
use std::{fs, time::Duration};
use windows::{Win32::System::LibraryLoader::GetModuleHandleW, core::HSTRING};

const IDS: [&str; 4] = ["cpu", "gpu", "memory", "disk"];

fn snapshot(host: &PluginHost) -> ActivitySnapshot {
    let command = support::next(host);
    let HostCommand::Upsert(s) = command else {
        panic!("expected usage, got {command:?}");
    };
    assert_eq!(s.id, ActivityId::new("resources", "usage"));
    assert_eq!(&*s.channel, "usage");
    *s
}

fn preview(host: &PluginHost) -> ActivityViews {
    host.router()
        .request_preview(
            "resources",
            PreviewRequest::Activity {
                channel: "usage".into(),
            },
        )
        .unwrap()
        .wait()
        .unwrap()
        .views
}

fn configure(host: &mut PluginHost, enabled: &[&str]) {
    let mut settings = toml::Table::from_iter([("style".into(), "percent".into())]);
    for id in IDS {
        settings.insert(id.into(), enabled.contains(&id).into());
    }
    // SAFETY: 入口与原生模块均为刚复制的受信任文件。
    let update = unsafe { host.update_settings("resources", settings, None) }.unwrap();
    assert_eq!(update, SettingsUpdate::Applied);
}

fn compact(views: &ActivityViews) -> Layout {
    layout::compact(views, 1280., CompactKind::Single, None, &Monospace)
}

fn expanded(views: &ActivityViews) -> Layout {
    layout::expanded(views, views.expanded.size, 1280., &Monospace)
}

fn primitive<'a>(layout: &'a Layout, key: &str) -> &'a Primitive {
    let id = NodeId::Stable(Identity::Key(key.into()));
    layout
        .primitives
        .iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn text(layout: &Layout) -> Vec<&str> {
    layout
        .primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Text(t) => Some(t.text.content.as_ref()),
            _ => None,
        })
        .collect()
}

fn check_preview(views: &ActivityViews) {
    let small = compact(views);
    let large = expanded(views);
    let minimal = layout::minimal(views, None, &Monospace);
    assert_eq!(small.size, Size::new(168., 34.));
    assert_eq!(text(&small), ["C", "G", "M", "D"]);
    // 相邻插件加入后，宿主会缩小两个 Slot 的间隔，四环仍要等距。
    let segment = layout::compact(
        views,
        1280.,
        CompactKind::Segment {
            first: true,
            last: false,
        },
        None,
        &Monospace,
    );
    for compact in [&small, &segment] {
        let x = IDS.map(|id| primitive(compact, id).rect.x);
        assert_eq!(x[1] - x[0], x[2] - x[1]);
        assert_eq!(x[2] - x[1], x[3] - x[2]);
    }
    assert_eq!(minimal.size, Size::new(26., 26.));
    assert_eq!(text(&minimal), ["G"]);
    assert_eq!(large.size, Size::new(480., 260.));
    assert!(
        layout::compact(views, 1280., CompactKind::Single, Some(&large), &Monospace)
            .primitives
            .is_empty()
    );
    for (id, value, tint) in [
        ("cpu", 0.32, Color::SEMANTIC_POSITIVE),
        ("gpu", 0.86, Color::SEMANTIC_DESTRUCTIVE),
        ("memory", 0.625, Color::SEMANTIC_WARNING),
        ("disk", 0.08, Color::SEMANTIC_POSITIVE),
    ] {
        for layout in [&small, &large] {
            let p = primitive(layout, id);
            assert!(matches!(p.paint, Paint::Ring(r) if r.value == value && r.color == Some(tint)));
            assert_eq!((p.rect.width, p.rect.height), (22., 22.));
            assert!(layout.primitives.iter().any(|child| {
                matches!(&child.paint, Paint::Text(_)) && child.rect.center() == p.rect.center()
            }));
        }
    }
    assert!(matches!(
        primitive(&large, "pages").paint,
        Paint::PageIndicator { count: 2, .. }
    ));
    for value in [
        "4.20 GHz",
        "56.8 W",
        "3.5 GiB",
        "20.0 GiB",
        "24.0 MiB/s",
        "112.4 W",
        "2026-08-12 09:16",
    ] {
        assert!(text(&large).contains(&value), "{value}: {:?}", text(&large));
    }
    for p in large.primitives.iter().filter(|p| p.page.is_some()) {
        assert!(
            p.rect.x >= 24.
                && p.rect.right() <= 456.
                && p.rect.y >= 100.
                && p.rect.bottom() <= 240.,
            "{p:?}"
        );
    }
}

fn check_paging(host: &PluginHost, first: ActivitySnapshot, next: ActivitySnapshot) {
    let screen = Rect::new(0., 0., 1920., 1080.);
    let mut stage = Stage::new(
        Viewport {
            monitor: screen,
            work: screen,
        },
        true,
        Monospace,
    );
    let mut now = Duration::ZERO;
    let mut send = |stage: &mut Stage<Monospace>, input| {
        stage.handle(input, now);
        for _ in 0..20 {
            now += Duration::from_millis(50);
            stage.advance(0.05, now);
        }
    };
    let visible = |stage: &Stage<Monospace>, label: &str| {
        let mut seen = false;
        stage.draw_commands(|cmd| {
            seen |= matches!(cmd.paint, Paint::Text(t) if t.text.content.as_ref() == label && cmd.opacity > 0.);
        });
        seen
    };
    send(
        &mut stage,
        Input::Configure("resources".into(), host.plugins()[0].policy.clone()),
    );
    send(
        &mut stage,
        Input::Command(HostCommand::Upsert(Box::new(first))),
    );
    let dock = stage.frame().blobs[0].contour.center;
    send(&mut stage, Input::Down(dock, Gesture::Left));
    send(&mut stage, Input::Up(dock));
    assert!(visible(&stage, "读取") && !visible(&stage, "开机时间"));
    let point = stage.frame().blobs.last().unwrap().contour.center;
    send(&mut stage, Input::Wheel { point, delta: -120 });
    assert!(visible(&stage, "开机时间") && !visible(&stage, "读取"));
    send(
        &mut stage,
        Input::Command(HostCommand::Upsert(Box::new(next))),
    );
    assert!(visible(&stage, "开机时间"));
}

#[test]
fn live_resources_sample_page_apply_settings_and_unload() {
    let files = support::Fixture::new();
    let entry = files.dir.join("plugins/resources");
    fs::create_dir_all(entry.join("island")).unwrap();
    fs::write(
        entry.join("init.lua"),
        include_bytes!("../../../plugins/resources.lua"),
    )
    .unwrap();
    let dll = entry.join("island/resources.dll");
    fs::copy(
        cdylib::build(&["resources"], false).join("island_resources.dll"),
        &dll,
    )
    .unwrap();
    let dll = HSTRING::from(dll.as_path());
    // SAFETY: 按绝对路径查询，不增加或释放加载器引用。
    let loaded = || unsafe { GetModuleHandleW(&dll) }.is_ok();
    let mut host = files.start();
    let first = snapshot(&host);
    assert!(loaded());
    let spec = &host.plugins()[0];
    assert_eq!(
        (spec.name.as_str(), spec.version.as_str()),
        ("资源占用", "0.1.0")
    );
    assert_eq!(
        spec.policy.channels["usage"],
        ChannelPolicy::DEFAULT_ACTIVITY
    );
    assert_eq!(text(&compact(&first.views)), ["C", "G", "M", "D"]);
    let warmup = expanded(&first.views);
    assert!(
        matches!(&primitive(&warmup, "cpu:pct").paint, Paint::Text(t) if t.text.content.as_ref() == "—")
    );
    check_preview(&preview(&host));

    let second = snapshot(&host);
    let live = expanded(&second.views);
    assert!(
        matches!(primitive(&live, "memory").paint, Paint::Ring(r) if r.value > 0. && r.value <= 1.)
    );
    assert!(
        matches!(&primitive(&live, "cpu:pct").paint, Paint::Text(t) if t.text.content.ends_with('%'))
    );
    check_paging(&host, first, second);

    configure(&mut host, &IDS);
    let changed = compact(&snapshot(&host).views);
    assert_eq!(text(&changed).len(), 8);
    assert!(text(&changed)[1].ends_with('%'), "切换样式不应清空基线");
    let values = compact(&preview(&host));
    assert_eq!(
        text(&values),
        ["C", "32%", "G", "86%", "M", "63%", "D", "8%"]
    );
    for (i, id) in IDS.iter().enumerate() {
        let ring = primitive(&values, id);
        let pct = primitive(&values, &format!("{id}:pct"));
        assert_eq!(
            ring.path.slot,
            if i < 2 {
                Slot::CompactLeading
            } else {
                Slot::CompactTrailing
            }
        );
        assert!(pct.rect.x >= ring.rect.right() && pct.rect.right() <= values.size.width);
        assert!(
            matches!(&pct.paint, Paint::Text(t) if t.text.transition == Some(ContentTransition::Numeric))
        );
    }
    for id in IDS {
        configure(&mut host, &[id]);
        let single = snapshot(&host);
        let small = compact(&single.views);
        assert_eq!(text(&small).len(), 2);
        assert!(matches!(primitive(&small, id).paint, Paint::Ring(_)));
        assert_eq!(
            text(&layout::minimal(&single.views, None, &Monospace)).len(),
            1
        );
    }
    configure(&mut host, &[]);
    assert_eq!(
        support::next(&host),
        HostCommand::End(ActivityId::new("resources", "usage"))
    );
    assert!(host.recv_timeout(Duration::from_millis(1200)).is_none());
    assert_eq!(text(&compact(&preview(&host))).len(), 8);
    configure(&mut host, &["cpu"]);
    assert_eq!(text(&compact(&snapshot(&host).views)), ["C", "—"]);
    assert!(text(&compact(&snapshot(&host).views))[1].ends_with('%'));
    assert_eq!(host.unload("resources"), UnloadResult::Exited);
    assert!(!loaded());
}
