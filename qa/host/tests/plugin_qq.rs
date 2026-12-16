#[path = "common/inbox.rs"]
mod inbox;
#[allow(dead_code)]
#[path = "runtime/support.rs"]
mod support;

use inbox::{AVATAR, click, compact, expanded, step};
use island_core::{
    activity::{
        ActivityId, AlertEndReason::*, AlertSnapshot, ChannelPolicy, HostCommand, Residency,
    },
    layout::{Layout, Paint},
    stage::StageEvent,
    view::{Color, ImageFit},
};
use std::{fs, time::Duration};
use support::{Fixture, next};

const ICON: &[u8] = include_bytes!("../../../plugins/qq.store/icon.png");
const MAIL: &[u8] = include_bytes!("../../../plugins/qq.store/mail.png");

// 在入口代码前隔离系统通知与 Shell；头像解码、布局和点击路由仍经过宿主。
const FIXTURE: &str = r#"
local ffi = require "ffi"
local shell_ok = true
local time = "10:41"
os.date = function(fmt) assert(fmt == "%H:%M"); return time end
ffi.load = function(name)
  assert(name == "shell32")
  return { ShellExecuteA = function(hwnd, verb, file, args, dir, show)
    assert(hwnd == nil and verb == "open" and file == [[shell:AppsFolder\QQ]])
    assert(args == nil and dir == nil and show == 1)
    if not shell_ok then return 2 end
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

island.notifications.watch = function(filter, callback)
  assert(filter.source == "QQ" and filter.default_enabled == true)
  assert(table.concat(filter.activation_keys, ",") == "subcmd,chatType")
  assert(table.concat(filter.activation_origins, ",") ==
    "ntqq-notification://ExternalCommand,guild-notification://ExternalCommand")
  callback { added = {
    {id="a", texts={"小林", "运营活动提醒：明天有优惠"}, avatar=png},
    {id="b", texts={"[有人@我] 阿远", "[图片]", "车友群"}, tag="https://example.invalid/", activate=action("failed")},
    {id="c", texts={"骑行频道", "[有人@我] 出发"}, activation={subcmd="openGuildMsg"}, activate=action("old", true)},
    {id="d", texts={"小林", "路线图"}, activation={subcmd="openEmail"}, avatar=png, activate=action("old", true)},
    {id="e", texts={"春日骑行打卡"}, has_inline_image=true},
    {id="f", texts={"车友群", "小林：出发"}, activation={chattype="2"}, avatar=png:sub(1,-2)}, -- 损坏的头像
    {id="g", texts={"新邮件来自 小林", "你好"}, activation={chattype="1"}},
    {id="h", texts={"语音邀请"}, activation={subcmd="openGuildVoiceMic"}},
    {id="i", texts={"读书会", "轮到你发言啦，", "快回到房间开麦发言吧~"}},
    {id="j", texts={}, has_inline_image=true}, {id="k", texts={"频道私信", "你好"}},
    {id="l", texts={"小林", "新邮件来自 阿远"}, has_inline_image=true},
    {id="m", texts={}}, {id="n", texts={"QQ","甲","乙","丙"}},
  }, updated={}, removed={} }
  -- 同批撤回和替换列表里的消息与在途提醒。
  island.on("step", function(name)
    assert(name == "revise")
    shell_ok, time = false, "10:42"
    callback { added={}, removed={"a","f"}, updated={
      {id="c", texts={"摄影交流", "看图"}, activation={chattype="4"}, activate=action("new", true)},
      {id="d", texts={"新邮件来自 阿远", "集合地点"}, activate=action("mail", true)},
    } }
    island.activity {id="receipt"}
  end)
end
"#;

fn labels(view: &Layout) -> Vec<&str> {
    view.primitives
        .iter()
        .filter_map(|p| match &p.paint {
            Paint::Text(t) => Some(t.text.content.as_ref()),
            _ => None,
        })
        .collect()
}

#[test]
fn qq_notifications_follow_their_id_from_banner_to_inbox() {
    let files = Fixture::new();
    let dir = files.dir.join("plugins");
    fs::create_dir(dir.join("qq.store")).unwrap();
    fs::write(dir.join("qq.store/icon.png"), ICON).unwrap();
    fs::write(dir.join("qq.store/mail.png"), MAIL).unwrap();
    let script = include_str!("../../../plugins/qq.lua");
    let (header, body) = script.split_once("]]").unwrap();
    fs::write(
        dir.join("qq.lua"),
        format!("{header}]]{AVATAR}{FIXTURE}{body}"),
    )
    .unwrap();
    let mut host = files.start();
    let inbox = ActivityId::new("qq", "inbox");
    let channels = &host.plugins()[0].policy.channels;
    let on_demand = ChannelPolicy::Activity {
        resident: Residency::OnDemand,
    };
    assert_eq!(channels["inbox"], on_demand);
    let qq = island_script::decode_image(ICON, None).unwrap();
    let mail = island_script::decode_image(MAIL, None).unwrap();
    let check = |id: &str, channel: &str, title: &str, body: &str| {
        let HostCommand::Alert(a) = next(&host) else {
            panic!("缺少提醒 {id}")
        };
        assert_eq!((&*a.id.id, &*a.channel), (id, channel));
        assert_eq!(channels[channel], ChannelPolicy::DEFAULT_ALERT);
        assert!(a.clickable);
        let compact = compact(&a.views, None);
        let full = expanded(&a.views);
        assert_eq!(labels(&compact), [title]);
        assert_eq!(labels(&full), [title, body]);
        for frame in [compact, full] {
            let avatar = &frame.primitives[0];
            let Paint::Image(image, ImageFit::Cover) = &avatar.paint else {
                panic!("缺少图标")
            };
            match channel {
                "mail" => {
                    assert_eq!(image.source_hash, mail.source_hash);
                    assert_eq!(avatar.radius, avatar.rect.width / 4.);
                }
                _ if id == "a" => assert_eq!(image.bgra.as_ref(), [0, 0, 255, 255]),
                _ => assert_eq!(image.source_hash, qq.source_hash),
            }
        }
        *a
    };
    let finish = |a: &AlertSnapshot, reason| {
        assert!(host.route(StageEvent::AlertEnded(a.id.clone(), a.revision, reason)));
    };
    let activity = |id: &str| {
        let HostCommand::Upsert(s) = next(&host) else {
            panic!("未收到 {id}")
        };
        assert_eq!(s.id, ActivityId::new("qq", id));
        s
    };

    let friend = check("a", "message", "小林", "运营活动提醒：明天有优惠");
    let group = check("b", "group", "[有人@我] 阿远 · 车友群", "[图片]");
    let guild = check("c", "guild", "骑行频道", "[有人@我] 出发");
    check("d", "mail", "小林", "路线图");
    let campaign = check("e", "campaign", "运营活动提醒", "春日骑行打卡");
    check("f", "group", "车友群", "小林：出发");
    let chat = check("g", "message", "新邮件来自 小林", "你好");
    let invite = check("h", "guild", "语音邀请", "收到一条新消息");
    let invitation = "轮到你发言啦， 快回到房间开麦发言吧~";
    let voice = check("i", "guild", "读书会", invitation);
    check("j", "campaign", "运营活动提醒", "QQ 有新活动");
    check("k", "guild", "频道私信", "你好");
    check("l", "message", "小林", "新邮件来自 阿远");
    let empty = check("m", "message", "QQ", "收到一条新消息");
    let multi = check("n", "message", "QQ", "甲 乙 丙");

    // 手动关闭、被抑制的提醒和活动海报不入列；没有原动作时只尝试启动 QQ。
    finish(&chat, User);
    finish(&invite, Suppressed);
    finish(&campaign, Expired);
    finish(&voice, Activated);
    activity("opened");
    // 首条横幅最后结束，不能盖过后到的消息。
    assert_eq!(group.ttl, Duration::from_secs(1));
    for (a, reason) in [(&group, Expired), (&guild, Preempted)] {
        finish(a, reason);
        assert!(activity("inbox").active);
    }
    finish(&friend, Timeout);
    let views = activity("inbox").views;
    assert_eq!(views.minimal, views.compact_leading);
    let folded = compact(&views, None);
    let [icon, dot] = folded.primitives.as_slice() else {
        panic!("收起时只应有企鹅和红点")
    };
    assert!(matches!(&icon.paint, Paint::Image(i, _) if i.source_hash == qq.source_hash));
    assert!(
        matches!(dot.paint, Paint::Progress(p) if p.color == Some(Color::SEMANTIC_DESTRUCTIVE))
    );
    assert_eq!(dot.rect.right(), icon.rect.right());
    assert_eq!(dot.rect.bottom(), icon.rect.bottom());
    let list = expanded(&views);
    assert!(
        !compact(&views, Some(&list)).has_elements(),
        "展开后不重复显示角标"
    );
    let text = labels(&list);
    assert_eq!(
        &text[..3],
        ["QQ 通知", "3 条待处理 · 2 条提到我", "全部忽略"]
    );
    assert_eq!(&text[3..7], ["骑行频道", "@我", "出发", "10:41"]);

    // 撤回、同 ID 更新、打开失败都不能让旧动作串到其他行。
    let batch = step(&host, "revise");
    let [HostCommand::Dismiss(id), HostCommand::Alert(updated), ..] = batch.as_slice() else {
        panic!("未撤回和更新在途提醒")
    };
    assert_eq!(
        (&*id.id, &*updated.id.id, &*updated.channel),
        ("f", "d", "mail")
    );
    let list = expanded(&inbox::activity(&batch).views);
    let text = labels(&list);
    assert_eq!(text[1], "2 条待处理 · 1 条提到我");
    assert_eq!(&text[3..6], ["摄影交流", "看图", "10:42"]);
    assert_eq!(&text[6..], ["阿远 · 车友群", "@我", "[图片]", "10:41"]);
    finish(updated, Activated);
    activity("mail");
    click(&host, &list, "open:b");
    activity("failed");
    assert!(matches!(next(&host), HostCommand::Alert(a) if !a.clickable));
    click(&host, &list, "ignore:b");
    let single = expanded(&activity("inbox").views);
    assert_eq!(labels(&single)[1], "1 条待处理");
    assert_eq!(single.buttons().count(), 2);
    click(&host, &single, "open:c");
    activity("new");
    assert_eq!(next(&host), HostCommand::End(inbox.clone()));

    // 后续到期的横幅重新唤出积压；全部忽略直接结束，不能执行打开动作。
    finish(&empty, Timeout);
    activity("inbox");
    finish(&multi, Timeout);
    click(&host, &expanded(&activity("inbox").views), "clear");
    assert_eq!(next(&host), HostCommand::End(inbox));
    assert_eq!(host.unload("qq"), island_script::UnloadResult::Exited);
}
