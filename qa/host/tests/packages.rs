//! 从仓库中的签名包初装，覆盖与开发源码加载不同的影子目录和 DLL 路径。
#[path = "common/temp.rs"]
mod temp;

use island_core::{
    activity::ChannelPolicy,
    prefs::{PluginHealth, PreviewRequest},
};
use island_script::{PluginRouter, RuntimePaths, Supervisor, managed, package};
use std::{
    fs, io,
    os::windows::io::AsRawHandle,
    path::Path,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::WaitForSingleObject,
};

#[test]
fn signed_packages_start_in_an_empty_installation() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = temp::TempDir::in_temp("Island packages")?;
    let paths = RuntimePaths {
        config_dir: tmp.dir.join("config"),
        development: None,
        state_dir: tmp.dir.join("state"),
        shadow_root: tmp.dir.join("shadow"),
    };
    let root = paths.packages_dir();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    let ids = [
        "battery",
        "devices",
        "media",
        "network",
        "privacy",
        "resources",
        "timer",
    ];
    for file in fs::read_dir(source.join("packages"))? {
        let file = file?;
        let bytes = package::read_file(&file.path())?;
        let verified = package::verify_package(&bytes)?;
        let r = &verified.release;
        assert!(ids.contains(&r.id.as_str()));
        assert_eq!(
            file.file_name().to_str().unwrap(),
            format!("{}-{}.island", r.id, r.version)
        );
        assert_eq!(package::incompatibility(r.api, r.min_host.as_deref()), None);
        let release = managed::Release {
            id: r.id.clone(),
            version: r.version.clone(),
            sha256: r.sha256.clone(),
            key: verified.key.clone(),
            manifest: verified.token.clone(),
            source: "local".into(),
        };
        assert!(managed::install(
            &root,
            release,
            managed::Mode::Initial,
            |dest| {
                fs::create_dir(dest)?;
                package::extract(&bytes, &verified, dest).map_err(io::Error::other)?;
                assert_eq!(
                    fs::read(dest.join("init.lua"))?,
                    fs::read(source.join(format!("{}.lua", r.id)))?
                );
                Ok(())
            }
        )?);
    }
    let routes = PluginRouter::default();
    // SAFETY: 临时目录只包含本仓库受信任的发行包，未配置开发目录。
    let host = unsafe { Supervisor::start(paths, routes.clone(), |_| true) }?;
    let changes = routes.subscribe_diagnostics()?;
    let end = Instant::now() + Duration::from_secs(15);
    let next_scan = || loop {
        let left = end.saturating_duration_since(Instant::now()).as_millis() as u32;
        assert!(left > 0, "插件未在时限内完成加载或卸载");
        let handle = HANDLE(changes.wake_handle().as_raw_handle());
        // SAFETY: 订阅持有事件，只有扫描结束时才可以判断是否缺失插件。
        assert_eq!(unsafe { WaitForSingleObject(handle, left) }, WAIT_OBJECT_0);
        let view = changes.try_take(None).unwrap();
        if !view.scanning {
            assert!(
                view.rejected.is_empty() && view.config_error.is_none(),
                "{view:?}"
            );
            break view;
        }
    };
    // 扫描结束时 VM 可能仍在执行顶层代码。通过预览回执确认每一代都能处理事件。
    let plugins = loop {
        let view = next_scan();
        let mut ready = true;
        for id in ids {
            let plugin = view.plugin(id).unwrap();
            assert_eq!(plugin.health, PluginHealth::Running, "{id}");
            ready &= plugin.capabilities.preview;
            // 离线或缺少硬件计数器时也应有常驻单元，不能只验证预览。
            if matches!(id, "network" | "resources") {
                ready &= !plugin.activities.is_empty();
                for a in &plugin.activities {
                    assert_eq!(
                        plugin.spec.policy.channels[&a.channel],
                        ChannelPolicy::DEFAULT_ACTIVITY
                    );
                }
            }
        }
        if ready {
            break view.plugins;
        }
    };
    for plugin in &plugins {
        let spec = &plugin.spec;
        let (name, policy) = spec.policy.channels.first_key_value().unwrap();
        let channel = name.to_string();
        let request = match policy {
            ChannelPolicy::Activity { .. } => PreviewRequest::Activity { channel },
            ChannelPolicy::Alert { level, .. } => PreviewRequest::Alert {
                channel,
                level: *level,
            },
        };
        routes.request_preview(&spec.id, request)?.wait().unwrap();
    }
    for id in ids {
        assert!(managed::uninstall(&root, id)?);
    }
    host.refresh_preferences();
    // 卸载后须等本轮扫描和退役清理结束，防止旧快照误报。
    while !next_scan().plugins.is_empty() {}
    for plugin in plugins {
        assert!(routes.generation(&plugin.spec.id).is_none());
        assert!(!plugin.spec.source.try_exists()?);
    }
    host.shutdown()?;
    Ok(())
}
