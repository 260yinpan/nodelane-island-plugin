#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    Stage,
    activity::{
        ActivityViews, AlertEndReason, AlertSnapshot, ChannelPolicy, HostCommand, InterruptionLevel,
    },
    arbiter::{Arbiter, Notice, Owner},
    geometry::{Point, Viewport},
    layout::{self, CompactKind, Layout, Monospace, Paint, Slot},
    prefs::{PluginIcon, PreviewRequest},
    stage::{Gesture, Input, StageEvent},
    view::{ImageFit, Rect},
};
use island_script::{PluginEvent, PluginHost};
use std::{fs, time::Duration};
use support::{Fixture, next};

const ICON: &[u8] = include_bytes!("../../../plugins/qq.store/icon.png");

// 在入口代码前隔离系统通知与 Shell；头像解码、布局和点击路由仍经过宿主。
const FIXTURE: &str = r#"
local ffi = require "ffi"
local attempts = 0
ffi.load = function(name)
  assert(name == "shell32")
  return { ShellExecuteA = function(hwnd, verb, file, args, dir, show)
    assert(hwnd == nil and verb == "open" and file == [[shell:AppsFolder\QQ]])
    assert(args == nil and dir == nil and show == 1)
    attempts = attempts + 1
    if attempts == 1 then return 2 end
    island.activity { id = "opened" }
    return 33
  end }
end

local function action(id, success)
  return function(...)
    assert(select('#', ...) == 0)
    island.activity { id = id }
    return success
  end
end

-- 1×1 不透明红色 PNG。更新时截断 IEND，验证坏图不会沿用旧头像或丢掉消息。
local png = string.char(137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,6,0,0,0,
  31,21,196,137,0,0,0,13,73,68,65,84,120,156,99,248,207,192,240,31,0,5,0,1,
  255,137,153,61,29,0,0,0,0,73,69,78,68,174,66,96,130)
island.notifications.watch = function(filter, callback)
  assert(filter.source == "QQ" and filter.default_enabled == true)
  assert(table.concat(filter.activation_keys, ",") == "subcmd,chatType")
  assert(table.concat(filter.activation_origins, ",") ==
    "ntqq-notification://ExternalCommand,guild-notification://ExternalCommand")
  callback { added = {
    {id="a", texts={"小林", "运营活动提醒：明天有优惠"}, avatar=png, activate=action("friend", true)},
    {id="b", texts={"[有人@我] 阿远", "[图片]", "车友群"}, tag="https://example.invalid/", activate=action("failed")},
    {id="c", texts={"骑行频道", "[有人@我] 出发"}, activation={subcmd="openGuildMsg"}, activate=action("old", true)},
    {id="d", texts={"小林", "路线图"}, activation={subcmd="openEmail"}, activate=action("mail", true)},
    {id="e", texts={"春日骑行打卡"}, has_inline_image=true, activate=action("campaign", true)},
  }, updated={}, removed={} }
  island.on("replace", function()
    callback { added={}, updated={
      {id="a", texts={"车友群", "小林：出发"}, activation={chattype="2"}, avatar=png:sub(1,-2)},
      {id="b", texts={"新邮件来自 小林", "你好"}, activation={chattype="1"}, activate=action("chat", true)},
      {id="c", texts={"摄影交流", "看图"}, activation={chattype="4"}, activate=action("new", true)},
      {id="d", texts={"新邮件来自 阿远", "集合地点"}, activate=action("outside", true)},
      {id="e", texts={"语音邀请"}, activation={subcmd="openGuildVoiceMic"}},
    }, removed={} }
  end)
  island.on("remove", function()
    callback { added={
      {id="f", texts={}}, {id="g", texts={"QQ","甲","乙","丙"}},
      {id="h", texts={"频道私信", "你好"}},
      {id="i", texts={"小林", "新邮件来自 阿远"}, has_inline_image=true},
      {id="j", texts={}, has_inline_image=true},
      {id="k", texts={"读书会", "轮到你发言啦，", "快回到房间开麦发言吧~"}},
    }, updated={}, removed={"a"} }
  end)
end
"#;

// 两种呈现只允许一张图片和标题、正文，不应有额外的按钮或符号。
fn check_views(views: &ActivityViews, photo: bool) -> Vec<String> {
    let qq = island_script::decode_image(ICON, None).unwrap();
    let lines = |frame: Layout, size| {
        let (avatar, rest) = frame.primitives.split_first().unwrap();
        let Paint::Image(image, ImageFit::Cover) = &avatar.paint else {
            panic!("缺少头像或 QQ 图标")
        };
        assert_eq!((avatar.rect.width, avatar.radius * 2.), (size, size));
        if photo {
            assert_eq!(image.bgra.as_ref(), [0, 0, 255, 255]);
        } else {
            assert_eq!(image.source_hash, qq.source_hash);
        }
        rest.iter()
            .map(|p| match &p.paint {
                Paint::Text(t) => t.text.content.to_string(),
                _ => panic!("提醒中出现额外控件"),
            })
            .collect::<Vec<_>>()
    };
    let compact = layout::compact(views, 1920., CompactKind::Single, None, &Monospace);
    let expanded = layout::expanded(views, views.expanded.size, 1920., &Monospace);
    let text = lines(expanded, 48.);
    assert_eq!(text.len(), 2);
    assert_eq!(lines(compact, 22.), text[..1]);
    text
}

enum Tap {
    Part(Slot),
    Text(&'static str),
    Space,
    Outside,
}

// 按实际绘制位置点击。整条提醒只产生一个带版本的结束回执。
fn click(host: &PluginHost, alert: Box<AlertSnapshot>, tap: Tap) {
    let screen = Rect::new(0., 0., 1920., 1080.);
    let viewport = Viewport {
        monitor: screen,
        work: screen,
    };
    let mut stage = Stage::new(viewport, true, Monospace);
    let mut policy = host.plugins()[0].policy.clone();
    if matches!(tap, Tap::Part(Slot::CompactLeading | Slot::CompactTrailing)) {
        let overrides = policy.overrides.entry(alert.channel.clone()).or_default();
        overrides.level = Some(InterruptionLevel::Peek);
    }
    let (id, revision) = (alert.id.clone(), alert.revision);
    stage.handle(Input::Configure("qq".into(), policy), Duration::ZERO);
    stage.handle(Input::Command(HostCommand::Alert(alert)), Duration::ZERO);
    let mut now = Duration::ZERO;
    for _ in 0..16 {
        now += Duration::from_millis(50);
        stage.advance(0.05, now);
    }
    let reason = if matches!(tap, Tap::Outside) {
        stage.handle(Input::OutsideDown, now);
        AlertEndReason::User
    } else {
        let mut point = None;
        stage.draw_commands(|cmd| {
            if !cmd.interactive {
                return;
            }
            let center = cmd.rect.midpoint();
            match tap {
                Tap::Part(slot) if cmd.path.slot == slot => point = Some(center),
                Tap::Text(s) if matches!(cmd.paint, Paint::Text(t) if &*t.text.content == s) => {
                    point = Some(center)
                }
                // 头像左边的内边距属于提醒，不属于任何绘制元素。
                Tap::Space if cmd.path.slot == Slot::Leading => {
                    point = Some(Point::new(cmd.rect.x - 4., center.y))
                }
                _ => {}
            }
        });
        let point = point.expect("找不到提醒点击位置");
        stage.handle(Input::Down(point, Gesture::Left), now);
        stage.handle(Input::Up(point), now);
        AlertEndReason::Activated
    };
    let ended = StageEvent::AlertEnded(id, revision, reason);
    assert!(stage.drain_events().eq([ended.clone()]));
    assert!(host.route(ended));
}

fn installation() -> Fixture {
    let files = Fixture::new();
    let dir = files.dir.join("plugins");
    fs::create_dir(dir.join("qq.store")).unwrap();
    fs::write(dir.join("qq.store/icon.png"), ICON).unwrap();
    let script = include_str!("../../../plugins/qq.lua");
    let (header, body) = script.split_once("]]").unwrap();
    fs::write(dir.join("qq.lua"), format!("{header}]]{FIXTURE}{body}")).unwrap();
    files
}

#[test]
fn qq_channels_default_on_and_switch_independently() {
    let files = installation();
    let mut host = files.start();
    let base = &host.plugins()[0].policy;
    assert_eq!(base.channels.len(), 5);
    let alerts = [
        ("message", "好友消息"),
        ("group", "群消息"),
        ("guild", "频道消息"),
        ("mail", "新邮件提醒"),
        ("campaign", "运营活动提醒"),
    ]
    .map(|(channel, label)| {
        assert_eq!(base.channel_meta[channel].label.as_deref(), Some(label));
        assert_eq!(base.channels[channel], ChannelPolicy::DEFAULT_ALERT);
        let request = PreviewRequest::Alert {
            channel: channel.into(),
            level: InterruptionLevel::Banner,
        };
        let preview = host.router().request_preview("qq", request).unwrap();
        check_views(&preview.wait().unwrap().views, false);
        let HostCommand::Alert(a) = next(&host) else {
            panic!("缺少提醒")
        };
        assert_eq!(&*a.channel, channel);
        a
    });
    // 每轮从同一批真实 Lua 快照出发，第一条正在显示，其他四条在排队。
    let now = Duration::ZERO;
    let first = Owner::Alert(alerts[0].id.clone());
    for target in &alerts {
        let mut arbiter = Arbiter::default();
        arbiter.configure("qq".into(), base.clone(), now);
        for a in &alerts {
            arbiter.command(HostCommand::Alert(a.clone()), now);
        }
        assert_eq!(arbiter.decision().expanded.as_ref(), Some(&first));
        let mut disabled = base.clone();
        let channel = target.channel.clone();
        disabled.overrides.entry(channel).or_default().enabled = Some(false);
        arbiter.configure("qq".into(), disabled, now);
        let reason = AlertEndReason::Suppressed;
        let suppressed = Notice::AlertEnded(target.id.clone(), target.revision, reason);
        assert!(arbiter.drain_notices().eq([suppressed.clone()]));
        arbiter.command(HostCommand::Alert(target.clone()), now);
        assert!(arbiter.drain_notices().eq([suppressed]));
        for a in &alerts {
            assert_eq!(arbiter.alert(&a.id).is_some(), a.id != target.id);
        }
        arbiter.configure("qq".into(), base.clone(), now);
        assert!(arbiter.alert(&target.id).is_none());
        arbiter.command(HostCommand::Alert(target.clone()), now);
        assert!(arbiter.alert(&target.id).is_some());
    }
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}

#[test]
fn qq_alerts_follow_the_system_notification_id() {
    use Tap::*;
    let files = installation();
    let mut host = files.start();
    assert_eq!(
        host.plugins()[0].icon,
        PluginIcon::parse("qq.store/icon.png")
    );
    let check = |id: &str, channel: &str, title: &str, body: &str| {
        let HostCommand::Alert(a) = next(&host) else {
            panic!("缺少提醒")
        };
        assert_eq!((&*a.id.id, &*a.channel), (id, channel));
        assert!(a.clickable);
        let photo = (id, channel) == ("a", "message");
        assert_eq!(check_views(&a.views, photo), [title, body]);
        a
    };
    let open = |alert, tap, expected: &str| {
        click(&host, alert, tap);
        assert!(matches!(next(&host), HostCommand::Upsert(s) if &*s.id.id == expected));
    };
    // 每次取完再发下一批，避免宿主把同 ID 尚未消费的快照合并。
    let send = |name: &str| {
        let event = PluginEvent::Custom {
            name: name.into(),
            payload: None,
        };
        assert!(host.send("qq", event));
    };
    let friend = check("a", "message", "小林", "运营活动提醒：明天有优惠");
    let failed = check("b", "group", "[有人@我] 阿远 · 车友群", "[图片]");
    check("c", "guild", "骑行频道", "[有人@我] 出发");
    let email = check("d", "mail", "小林", "路线图");
    let poster = check("e", "campaign", "运营活动提醒", "春日骑行打卡");
    open(friend, Part(Slot::Leading), "friend");
    open(email, Text("小林"), "mail");
    open(poster, Part(Slot::CompactLeading), "campaign");
    open(failed, Text("[图片]"), "failed");
    let HostCommand::Alert(error) = next(&host) else {
        panic!("打开失败时应给出提示")
    };
    assert!(!error.clickable);
    assert_eq!(check_views(&error.views, false)[0], "无法打开 QQ");
    send("replace");
    check("a", "group", "车友群", "小林：出发");
    let chat = check("b", "message", "新邮件来自 小林", "你好");
    let updated = check("c", "guild", "摄影交流", "看图");
    let outside = check("d", "mail", "新邮件来自 阿远", "集合地点");
    check("e", "guild", "语音邀请", "收到一条新消息");
    open(chat, Part(Slot::CompactTrailing), "chat");
    open(updated, Space, "new");
    click(&host, outside, Outside);
    // 外部点击只结束提醒，下一条输出必须是撤回，不能有任何打开动作。
    send("remove");
    assert!(matches!(next(&host), HostCommand::Dismiss(id) if &*id.id == "a"));
    check("f", "message", "QQ", "收到一条新消息");
    check("g", "message", "QQ", "甲 乙 丙");
    check("h", "guild", "频道私信", "你好");
    check("i", "message", "小林", "新邮件来自 阿远");
    check("j", "campaign", "运营活动提醒", "QQ 有新活动");
    let voice = check(
        "k",
        "guild",
        "读书会",
        "轮到你发言啦， 快回到房间开麦发言吧~",
    );
    open(voice, Text("读书会"), "opened");
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}
