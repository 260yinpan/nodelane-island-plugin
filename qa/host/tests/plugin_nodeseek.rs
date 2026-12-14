//! 真实插件线程与模块。登录、网络及账号切换只回放隔离样例。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "使用通用夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{ActivityId, HostCommand},
    arbiter::Owner,
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint},
    prefs::{ActionId, PrefsNode},
    stage::StageEvent,
    view::{Key, ViewKind},
};
use island_script::{
    PluginEvent, PluginHost, PluginRouter, PrefsSession, PrefsUpdate, UnloadResult, discover,
};
use std::{fs, os::windows::io::AsRawHandle, path::PathBuf, sync::LazyLock};
use support::{Fixture, next};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::WaitForSingleObject,
};

const SIGNED: &str = "account = { slot = 'demo' }";
const PROFILE: &str = r#"profile {"uid":"1","name":"微光"}"#;
const EMPTY: &str = r#"{"items":[]}"#;
const AT: &str = r#"at {"items":[{"id":"22","uid":"2","actor":"星夜","kind":"at","title":"冬夜星图","unread":true,"post":"500","floor":"13","comment_id":"123"}]}"#;
const REPLY: &str = r#"reply {"items":[{"id":"33","uid":"2","actor":"星夜","kind":"reply","title":"冬夜星图","unread":true,"post":"500","floor":"13","comment_id":"123"}]}"#;
const MESSAGE: &str = r#"message {"items":[{"id":"99","actor":"来信","uid":"2","receiver":"1","title":"一起看星星吗？","unread":true,"kind":"message"}]}"#;
const POSTS: &str = r#"posts {"items":[{"id":"101","actor":"小云","kind":"posts","post":"101","title":"VPS [云] 小机","unread":true}]}"#;

fn files(settings: &str) -> Fixture {
    static DLL: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&["json"], false));
    let f = Fixture::new();
    let lib = f.dir.join("plugins/island");
    fs::create_dir(&lib).unwrap();
    fs::copy(DLL.join("island_json.dll"), lib.join("json.dll")).unwrap();
    fs::write(
        lib.join("nodeseek.lua"),
        include_bytes!("fixtures/nodeseek.lua"),
    )
    .unwrap();
    fs::write(
        f.dir.join("plugins/nodeseek.lua"),
        include_bytes!("../../../plugins/nodeseek.lua"),
    )
    .unwrap();
    fs::write(
        f.dir.join("config.toml"),
        format!("[plugins.nodeseek.settings]\n{settings}"),
    )
    .unwrap();
    f
}

fn step(host: &PluginHost, input: &str) -> Vec<HostCommand> {
    assert!(host.send(
        "nodeseek",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(input.as_bytes().to_vec())
        }
    ));
    let mut out = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id.id.as_ref() == "receipt" => return out,
            HostCommand::Alert(s) if s.id.plugin.as_ref() == "host" => panic!("回调失败：{input}"),
            command => out.push(command),
        }
    }
}

fn inbox(commands: &[HostCommand]) -> Layout {
    let v = commands
        .iter()
        .rev()
        .find_map(|cmd| match cmd {
            HostCommand::Upsert(s) => Some(&s.views),
            _ => None,
        })
        .expect("未显示账号");
    layout::expanded(v, v.expanded.size, 1280., &Monospace)
}

fn has(v: &Layout, text: &str) -> bool {
    v.primitives
        .iter()
        .any(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains(text)))
}

fn channels(commands: &[HostCommand]) -> Vec<&str> {
    commands
        .iter()
        .filter_map(|cmd| match cmd {
            HostCommand::Alert(s) => Some(s.channel.as_ref()),
            _ => None,
        })
        .collect()
}

fn click(host: &PluginHost, view: &Layout, key: &str) {
    let button = view
        .buttons()
        .find(|p| p.id == NodeId::Stable(Identity::Key(key.into())))
        .unwrap();
    assert!(host.route(StageEvent::Click {
        owner: Owner::Activity(ActivityId::new("nodeseek", "inbox")),
        node: button.id.clone(),
        path: button.path.clone(),
        toggle: None,
    }));
}

fn empty_round(host: &PluginHost) -> Vec<HostCommand> {
    step(host, PROFILE);
    step(host, &format!("at {EMPTY}"));
    step(host, &format!("reply {EMPTY}"));
    step(host, &format!("message {EMPTY}"))
}

#[test]
fn old_unread_has_no_alert_and_new_comments_are_combined() {
    let f = files(SIGNED);
    let mut host = f.start();
    step(&host, PROFILE);
    step(&host, &format!("at {EMPTY}"));
    step(&host, &format!("reply {EMPTY}"));
    let cmds = step(&host, MESSAGE);
    assert!(channels(&cmds).is_empty());
    assert!(has(&inbox(&cmds), "1 条未读"));
    let HostCommand::Upsert(activity) = &cmds[0] else {
        panic!("没有社区消息")
    };
    let ViewKind::Pager { open_from, .. } = &activity.views.expanded.bottom.as_ref().unwrap().kind
    else {
        panic!("没有最近消息")
    };
    let compact = layout::compact(
        &activity.views,
        1280.,
        CompactKind::Single,
        None,
        &Monospace,
    );
    let badge = Key::from("counter");
    assert!(
        compact
            .primitives
            .iter()
            .any(|p| p.id == NodeId::Stable(Identity::Key(badge.clone())))
    );
    assert_eq!(open_from.get(&badge), Some(&Key::from("recent")));
    assert!(
        inbox(&step(&host, "face1 png"))
            .primitives
            .iter()
            .any(|p| matches!(p.paint, Paint::Image(..)))
    );
    step(&host, "face2 invalid");
    step(&host, "absent posts");
    step(&host, "timer 60000");
    step(&host, PROFILE);
    step(&host, AT);
    step(&host, REPLY);
    let cmds = step(&host, MESSAGE);
    assert_eq!(channels(&cmds), ["at"]);
    assert!(has(&inbox(&cmds), "2 条未读"));
    click(&host, &inbox(&cmds), "at");
    let rows = inbox(&step(&host, "absent posts"));
    assert!(has(&rows, "冬夜星图"));
    click(&host, &rows, "comment:123");
    assert!(has(&inbox(&step(&host, "opened post:500:13")), "专属网页"));
    assert!(host.send(
        "nodeseek",
        PluginEvent::Custom {
            name: "island.nodeseek.closed".into(),
            payload: None
        }
    ));
    step(&host, PROFILE);
    step(&host, AT);
    step(&host, REPLY);
    let repeat = step(&host, MESSAGE);
    assert!(channels(&repeat).is_empty());
    let page = inbox(&repeat);
    assert!(has(&page, "1 条未读"));
    click(&host, &page, "read");
    let read = inbox(&step(&host, "absent posts"));
    assert!(has(&read, "暂无未读消息"));
    click(&host, &read, "back");
    assert!(has(&inbox(&step(&host, "absent posts")), "1 条未读"));
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn keyword_posts_are_newer_than_baseline_and_use_literal_titles() {
    let f = files(&format!("{SIGNED}\nkeywords = ['vps [云]']"));
    let mut host = f.start();
    empty_round(&host);
    assert!(channels(&step(&host, POSTS)).is_empty());
    for (id, title, expected) in [
        ("102", "vps 云", false),
        ("103", "VPS [云] 笔记", true),
        ("103", "VPS [云] 新标题", false),
        ("100", "VPS [云] 旧帖", false),
    ] {
        step(&host, "timer 60000");
        empty_round(&host);
        let cmds = step(
            &host,
            &POSTS.replace("101", id).replace("VPS [云] 小机", title),
        );
        assert_eq!(
            channels(&cmds),
            if expected { vec!["posts"] } else { vec![] }
        );
    }
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn private_messages_respect_recipient_and_recover_after_failure() {
    let f = files(SIGNED);
    let mut host = f.start();
    empty_round(&host);
    step(&host, "timer 60000");
    let bad = step(&host, "profile network");
    assert!(has(&inbox(&bad), "同步失败"));
    step(&host, "timer 120000");
    step(&host, PROFILE);
    step(&host, AT);
    step(&host, REPLY);
    let cmds = step(
        &host,
        r#"message {"items":[
        {"id":"1","actor":"小林","uid":"2","receiver":"3","title":"他人","unread":true,"kind":"message"},
        {"id":"2","actor":"自己","uid":"1","receiver":"1","title":"自己","unread":true,"kind":"message"},
        {"id":"3","actor":"已读","uid":"2","receiver":"1","title":"已读","unread":false,"kind":"message"},
        {"id":"4","actor":"丢失","uid":"2","title":"未知","unread":true,"kind":"message"},
        {"id":"5","actor":"小鸟","uid":"3","receiver":"1","title":"记得带伞","unread":true,"kind":"message"},
        {"id":"6","actor":"系统通知","uid":"4","receiver":"1","title":"社区活动","unread":true,"kind":"system"}
    ]}"#,
    );
    assert_eq!(channels(&cmds), ["at", "message", "system"]);
    let message = cmds
        .iter()
        .find_map(|c| match c {
            HostCommand::Alert(s) if &*s.channel == "message" => Some(s),
            _ => None,
        })
        .unwrap();
    let v = layout::expanded(
        &message.views,
        message.views.expanded.size,
        1280.,
        &Monospace,
    );
    assert!(has(&v, "小鸟") && has(&v, "记得带伞"));
    assert!(has(&inbox(&cmds), "3 条未读"));
    let open = v.buttons().next().unwrap();
    assert!(host.route(StageEvent::Click {
        owner: Owner::Alert(message.id.clone()),
        node: open.id.clone(),
        path: open.path.clone(),
        toggle: None,
    }));
    assert!(has(&inbox(&step(&host, "opened message:3")), "专属网页"));
    step(&host, "timer 60000");
    let swap = step(&host, r#"profile {"uid":"4","name":"晚霞"}"#);
    assert!(swap.iter().any(|c| matches!(c, HostCommand::End(_))));
    step(&host, AT);
    step(&host, REPLY);
    let fresh = step(&host, MESSAGE);
    assert!(channels(&fresh).is_empty());
    assert!(has(&inbox(&fresh), "晚霞") && has(&inbox(&fresh), "1 条未读"));
    step(&host, "timer 60000");
    assert!(
        step(&host, "profile expired")
            .iter()
            .any(|c| matches!(c, HostCommand::End(_)))
    );
    step(&host, "idle");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn switching_channels_cancels_partial_batches_and_resets_only_their_baseline() {
    let f = files(SIGNED);
    let mut host = f.start();
    empty_round(&host);
    step(&host, "timer 60000");
    step(&host, PROFILE);
    step(&host, AT);
    step(&host, "pending reply");
    let mut cfg = host.plugins()[0].settings.clone();
    cfg.insert("message".into(), false.into());
    // SAFETY: 只用当前隔离夹具的生效设置切换渠道。
    unsafe { host.update_settings("nodeseek", cfg.clone(), None) }.unwrap();
    step(&host, &format!("!{REPLY}"));
    step(&host, PROFILE);
    step(&host, AT);
    step(&host, REPLY);
    let batch = step(&host, MESSAGE);
    assert_eq!(channels(&batch), ["at"]);
    assert!(has(&inbox(&batch), "1 条未读"));
    cfg.insert("message".into(), true.into());
    // SAFETY: 同代启用私信，仍只读取本地合成回执。
    unsafe { host.update_settings("nodeseek", cfg.clone(), None) }.unwrap();
    step(&host, PROFILE);
    step(&host, AT);
    step(&host, REPLY);
    let first = step(&host, MESSAGE);
    assert!(channels(&first).is_empty());
    assert!(has(&inbox(&first), "2 条未读"));
    for key in ["message", "system", "at", "reply"] {
        cfg.insert(key.into(), false.into());
    }
    // SAFETY: 同一夹具停用全部通知，确认不再轮询。
    unsafe { host.update_settings("nodeseek", cfg, None) }.unwrap();
    step(&host, PROFILE);
    step(&host, "absent timer");
    step(&host, "absent at");
    step(&host, "absent reply");
    step(&host, "absent message");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

fn account(session: &PrefsSession, text: &str, i: usize) -> ActionId {
    loop {
        // SAFETY: 句柄由借用的偏好会话拥有，等待期间保持有效。
        let wake =
            unsafe { WaitForSingleObject(HANDLE(session.wake_handle().as_raw_handle()), 5000) };
        assert_eq!(wake, WAIT_OBJECT_0);
        let Some(PrefsUpdate::Page(page)) = session.try_take() else {
            panic!("偏好页加载失败")
        };
        let PrefsNode::Section {
            actions,
            description,
            ..
        } = page.tabs[0].children[0].content()
        else {
            panic!("缺少账号区")
        };
        if description.as_ref().is_some_and(|d| d.contains(text)) {
            return actions[i].on_click.clone();
        }
    }
}

#[test]
fn previews_use_no_credentials_and_logout_ignores_late_callbacks() {
    let f = files("");
    let spec = discover(&f.dir).unwrap().plugins.remove(0);
    let defaults = spec.settings.clone();
    let mut router = PluginRouter::default();
    router.set_draft_writer(move |draft| {
        let mut settings = defaults.clone();
        settings.extend(draft.settings.clone());
        assert_eq!(draft.secrets.len(), 1);
        assert!(!draft.settings.to_string().contains("private"));
        Ok(settings)
    });
    let mut host = PluginHost::with_router(router).unwrap();
    // SAFETY: 仅加载本地临时目录中的已知夹具。
    unsafe { host.load(spec, None) }.unwrap();
    step(&host, "idle");
    for (c, t) in [
        ("inbox", "未读"),
        ("at", "@我的"),
        ("reply", "回复"),
        ("message", "私信"),
        ("system", "系统"),
        ("posts", "新帖"),
    ] {
        preview::check(&host, "nodeseek", c, t);
    }
    step(&host, "idle");
    let s = host.router().open_preferences("nodeseek").unwrap().unwrap();
    assert!(s.action(account(&s, "独立浏览器", 0), None));
    account(&s, "完成登录", 1);
    step(&host, "opened login");
    assert!(host.send(
        "nodeseek",
        PluginEvent::Custom {
            name: "island.nodeseek.closed".into(),
            payload: None
        }
    ));
    empty_round(&host);
    let clear = account(&s, "已登录", 1);
    step(&host, "timer 60000");
    assert!(s.action(clear, None));
    account(&s, "正在清除", 1);
    let late = step(&host, &format!("!{PROFILE}"));
    assert!(matches!(late.as_slice(), [HostCommand::End(_)]));
    step(&host, "logout network");
    assert!(host.send(
        "nodeseek",
        PluginEvent::Custom {
            name: "island.nodeseek.closed".into(),
            payload: None
        }
    ));
    step(&host, "idle");
    assert!(s.action(account(&s, "请重试", 1), None));
    account(&s, "正在清除", 1);
    drop(s);
    assert!(channels(&step(&host, "logout {}")).is_empty());
    step(&host, "idle");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn failed_logout_survives_reload_and_never_starts_a_read() {
    for settings in [
        "account = {slot = 'retry'}",
        "account = {slot = 'demo', clear = true}",
    ] {
        let f = files(settings);
        let mut host = f.start();
        step(&host, "idle");
        let s = host.router().open_preferences("nodeseek").unwrap().unwrap();
        assert!(s.action(account(&s, "请重试", 1), None));
        step(&host, "pending logout");
        step(&host, "logout {}");
        step(&host, "idle");
        drop(s);
        assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
    }
}

#[test]
fn cleanup_and_both_storage_failures_warn_and_allow_a_retry() {
    let f = files("account = {slot = 'fail'}");
    let mut host = f.start();
    empty_round(&host);
    let s = host.router().open_preferences("nodeseek").unwrap().unwrap();
    assert!(s.action(account(&s, "已登录", 1), None));
    step(&host, "pending logout");
    step(&host, "logout network");
    let retry = account(&s, "可能恢复原会话", 1);
    step(&host, "idle");
    assert!(s.action(retry, None));
    step(&host, "logout {}");
    step(&host, "idle");
    drop(s);
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn disabling_messages_hides_a_private_preview_even_for_a_system_nickname() {
    let f = files(&format!("{SIGNED}\nmessage = false"));
    let mut host = f.start();
    empty_round(&host);
    step(&host, "timer 60000");
    step(&host, PROFILE);
    step(&host, &format!("at {EMPTY}"));
    step(&host, &format!("reply {EMPTY}"));
    let cmds = step(
        &host,
        r#"message {"items":[
        {"id":"700","actor":"系统通知","uid":"4","receiver":"1","title":"不会显示的私信","unread":true,"kind":"system"},
        {"id":"701","actor":"伙伴","uid":"2","receiver":"1","title":"不会显示的私信","unread":true,"kind":"message"}
    ]}"#,
    );
    assert_eq!(channels(&cmds), ["system"]);
    let HostCommand::Alert(a) = &cmds[0] else {
        panic!()
    };
    let layout = layout::expanded(&a.views, a.views.expanded.size, 1280., &Monospace);
    assert!(has(&layout, "打开 NodeSeek 查看系统消息"));
    assert!(!has(&layout, "不会显示的私信"));
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}

#[test]
fn native_modules_load_and_reload_without_a_login_or_connection() {
    let f = Fixture::new();
    let lib = f.dir.join("plugins/island");
    fs::create_dir(&lib).unwrap();
    let names = ["json", "http", "nodeseek"];
    let dll = cdylib::build(&names, false);
    for name in names {
        fs::copy(
            dll.join(format!("island_{name}.dll")),
            lib.join(format!("{name}.dll")),
        )
        .unwrap();
    }
    fs::write(
        f.dir.join("plugins/nodeseek.lua"),
        include_bytes!("../../../plugins/nodeseek.lua"),
    )
    .unwrap();
    let mut host = f.start();
    let wait_until_ready = |host: &PluginHost| {
        // 首次加载三个 DLL 不计入宿主的 300 ms 预览预算。
        let page = host.router().open_preferences("nodeseek").unwrap().unwrap();
        account(&page, "独立浏览器", 0);
    };
    wait_until_ready(&host);
    preview::check(&host, "nodeseek", "inbox", "未读");
    let spec = discover(&f.dir).unwrap().plugins.remove(0);
    // SAFETY: 仅重载当前测试自行构建的可信 DLL 和未配置账号的实际插件。
    assert_eq!(
        unsafe { host.reload(spec, None) }.unwrap(),
        UnloadResult::Exited
    );
    wait_until_ready(&host);
    preview::check(&host, "nodeseek", "message", "私信");
    assert_eq!(host.unload("nodeseek"), UnloadResult::Exited);
}
