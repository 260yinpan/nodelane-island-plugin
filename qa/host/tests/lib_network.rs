//! 用独立 DLL 和 VM 交错提交本代流量；所有测试增量只写入子进程的临时目录。
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/cdylib.rs"]
mod cdylib;
#[allow(dead_code, reason = "只使用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::activity::HostCommand;
use island_script::{PluginHost, UnloadResult};
use std::{env, fs, path::Path};
use support::{Fixture, next};

fn start(dll: &Path, script: &str) -> (Fixture, PluginHost) {
    let f = Fixture::new();
    fs::create_dir(f.dir.join("plugins/island")).unwrap();
    fs::copy(dll, f.dir.join("plugins/island/network.dll")).unwrap();
    f.plugin(
        "traffic",
        &format!(
            r#"
            local net = require "island.network"
            assert(type(net.sample) == "function" and net.lookup(nil))
            local traffic = net.traffic
            {script}
            island.activity {{id = "ready"}}
            "#
        ),
    );
    let host = f.start();
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.id.id.as_ref() == "ready"));
    (f, host)
}

#[test]
fn traffic_survives_late_unload_and_restart() {
    let f = Fixture::in_temp("Island network").unwrap();
    if !appdata::isolated(&f.dir).unwrap() {
        assert!(f.dir.join("Island/state/network-traffic.bin").is_file());
        return;
    }
    let root = std::path::PathBuf::from(env::var_os("LOCALAPPDATA").unwrap());
    let dll = cdylib::build(&["network"], false).join("island_network.dll");
    let (_old, mut old) = start(
        &dll,
        r#"
        assert(not pcall(traffic) and not pcall(traffic, 0, 0, 1))
        for _, n in ipairs({-1, 1.5, 0/0, math.huge, 2^64, false, "1", {}}) do
            assert(not pcall(traffic, n, 0) and not pcall(traffic, 0, n))
        end
        local before = os.time()
        local s = traffic(0, 0, true)
        assert(s.persistent and s.sent == 0 and s.received == 0)
        assert(s.since >= before and s.since <= os.time())
        island.on("unload", function()
            traffic(3, 5)
            traffic(0, 0, true)
        end)
        "#,
    );
    assert!(!root.join("Island/state/network-traffic.bin").exists());
    let (_new, mut new) = start(
        &dll,
        r#"
        traffic(0, 0)
        local s = traffic(7, 11, false)
        assert(s.sent == 7 and s.received == 11)
        island.on("unload", function() traffic(0, 0, true) end)
        "#,
    );
    assert_eq!(new.unload("traffic"), UnloadResult::Exited);
    assert_eq!(old.unload("traffic"), UnloadResult::Exited);
    let (_last, mut last) = start(
        &dll,
        r#"
        local s = traffic(0, 0)
        assert(s.persistent and s.sent == 10 and s.received == 16)
        assert(s.day_sent == s.sent and s.day_received == s.received)
        assert(#s.hours == 24)
        for i, hour in ipairs(s.hours) do
            assert(hour.sent == (i == 24 and 10 or 0))
            assert(hour.received == (i == 24 and 16 or 0))
        end
        "#,
    );
    assert_eq!(last.unload("traffic"), UnloadResult::Exited);
}
