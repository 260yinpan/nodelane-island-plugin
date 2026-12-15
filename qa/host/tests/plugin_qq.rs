#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::HostCommand,
    layout::{self, Monospace, Paint},
};
use std::fs;
use support::{Fixture, next};

#[test]
fn qq_alerts_follow_the_system_notification_id() {
    let files = Fixture::new();
    let dir = files.dir.join("plugins");
    fs::create_dir(dir.join("qq.store")).unwrap();
    fs::copy(
        "../../plugins/qq.store/icon.png",
        dir.join("qq.store/icon.png"),
    )
    .unwrap();
    // 只替换通知输入。使用宿主的真实 Lua VM、Alert 注册表和布局，不访问本机 QQ。
    let script = include_str!("../../../plugins/qq.lua").replace(
        "island.notifications.watch(",
        r#"
        local function watch(filter, callback)
          assert(filter.source == "QQ")
          callback { added = {{id="a", texts={"小林", "时间：08:00"}}, {id="b", texts={"阿远", "[图片]", "有人@我群"}}},
                     updated={}, removed={} }
          island.on("replace", function()
            callback { added={}, updated={{id="a", texts={"[有人@我] 小林", "出发", "车友群"}}}, removed={} }
          end)
          island.on("remove", function()
            callback { added = {{id="c", texts={}}, {id="d", texts={"QQ","甲","乙","丙"}}}, updated={}, removed={"a"} }
          end)
        end
        watch("#,
    );
    fs::write(dir.join("qq.lua"), script).unwrap();
    let mut host = files.start();
    let check = |id: &str, channel: &str, title: &str, body: &str| {
        let HostCommand::Alert(a) = next(&host) else {
            panic!("缺少提醒")
        };
        assert_eq!((&*a.id.id, &*a.channel), (id, channel));
        let frame = layout::expanded(&a.views, a.views.expanded.size, 1920., &Monospace);
        let text: Vec<_> = frame
            .primitives
            .iter()
            .filter_map(|p| match &p.paint {
                Paint::Text(t) => Some(t.text.content.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(text, [title, body]);
    };
    // 每次取完再发下一批，避免宿主把同 ID 尚未消费的快照合并。
    let send = |name: &str| {
        assert!(host.send(
            "qq",
            island_script::PluginEvent::Custom {
                name: name.into(),
                payload: None,
            }
        ))
    };
    check("a", "message", "小林", "时间：08:00");
    check("b", "group", "阿远 · 有人@我群", "[图片]");
    send("replace");
    check("a", "mention", "[有人@我] 小林 · 车友群", "出发");
    send("remove");
    assert!(matches!(next(&host), HostCommand::Dismiss(id) if &*id.id == "a"));
    check("c", "message", "QQ", "收到一条新消息");
    check("d", "message", "QQ", "甲 乙 丙");
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}
