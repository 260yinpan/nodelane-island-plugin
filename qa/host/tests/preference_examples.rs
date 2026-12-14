#[allow(dead_code, reason = "共用临时插件目录夹具")]
#[path = "common/files.rs"]
mod files;

use island_core::prefs::{
    Action, ActionId, EntityItem, PrefsChartKind, PrefsNode, PrefsPage, PrefsTone,
    SettingValue as V,
};
use island_script::{
    PluginHost, PluginRouter, PreferenceDraft, PrefsSession, PrefsUpdate, SettingsUpdate,
    UnloadResult, discover,
};
use std::{
    fs,
    os::windows::io::AsRawHandle,
    sync::{Arc, mpsc},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::WaitForSingleObject,
};

fn example(
    name: &str,
    run: impl FnOnce(&PrefsSession, mpsc::Receiver<PreferenceDraft>, &mut PluginHost),
) {
    let files = files::Files::with_plugins("Island forms");
    fs::copy(
        format!("../../sdk/examples/{name}.lua"),
        files.dir.join("plugins/example.lua"),
    )
    .unwrap();
    let spec = discover(&files.dir).unwrap().plugins.pop().unwrap();
    let id = spec.id.clone();
    let (tx, rx) = mpsc::channel();
    let mut router = PluginRouter::default();
    // 各示例最多一个配置键。只接收提交意图，不写用户配置或系统凭据。
    router.set_draft_writer(move |draft| {
        let settings = draft.settings.clone();
        tx.send(draft).unwrap();
        Ok(settings)
    });
    let mut host = PluginHost::with_router(router).unwrap();
    // SAFETY: 临时目录只含仓库中的单文件示例，模块由宿主内置。
    unsafe { host.load(spec, None) }.unwrap();
    let s = host.router().open_preferences(&id).unwrap().unwrap();
    run(&s, rx, &mut host);
    drop(s);
    assert_eq!(host.unload(&id), UnloadResult::Exited);
}

#[track_caller]
fn page(s: &PrefsSession, expected: &str) -> Arc<PrefsPage> {
    // 中间的忙碌页可能被合并，按会话事件等待目标快照。
    loop {
        // SAFETY: 会话持有句柄，超时用于报告缺失的回执。
        let wake = unsafe { WaitForSingleObject(HANDLE(s.wake_handle().as_raw_handle()), 5000) };
        assert_eq!(wake, WAIT_OBJECT_0, "等待 {expected}");
        match s.try_take() {
            Some(PrefsUpdate::Page(p)) => {
                if expected.is_empty() || format!("{p:?}").contains(expected) {
                    return p;
                }
            }
            other => panic!("等待 {expected}，收到 {other:?}"),
        }
    }
}

fn press(s: &PrefsSession, name: &str, expected: &str) -> Arc<PrefsPage> {
    assert!(s.action(ActionId::Named(name.into()), None));
    page(s, expected)
}

fn change(s: &PrefsSession, p: &PrefsPage, index: usize, value: V) -> Arc<PrefsPage> {
    let node = p.subview.as_ref().unwrap().children[index].content();
    let action = match node {
        PrefsNode::Input { on_change, .. } | PrefsNode::SecretInput { on_change, .. } => on_change,
        _ => panic!("缺少输入项：{node:?}"),
    };
    assert!(s.action(action.clone(), Some(value)));
    page(s, "")
}

fn section(node: &PrefsNode) -> (&[Action], &[PrefsNode]) {
    let PrefsNode::Section {
        actions, children, ..
    } = node.content()
    else {
        panic!()
    };
    (actions, children)
}

fn collection(p: &PrefsPage) -> (&[EntityItem], Option<ActionId>) {
    let (_, rows) = section(p.tabs[0].children.last().unwrap());
    match rows.last().unwrap().content() {
        PrefsNode::Collection {
            items, on_reorder, ..
        } => (items, on_reorder.clone()),
        _ => panic!("缺少实体列表"),
    }
}

#[test]
fn quota_draft_cancel_test_save_delete_and_restore() {
    example("account", |s, writes, host| {
        page(s, "添加服务");
        let edit = press(s, "entities:services:add", "模拟密钥");
        let edit = change(s, &edit, 0, V::String("草稿".into()));
        change(s, &edit, 1, V::String("discard-me".into()));
        let mask = press(s, "draft:1:test", "连接失败");
        assert!(!format!("{mask:?}").contains("discard-me"));
        assert!(s.action(mask.subview.as_ref().unwrap().on_close.clone(), None));
        page(s, "添加服务");
        assert!(writes.try_recv().is_err());

        let edit = press(s, "entities:services:add", "模拟密钥");
        let edit = change(s, &edit, 0, V::String("写作".into()));
        let edit = change(s, &edit, 1, V::String("demo".into()));
        change(s, &edit, 2, V::Integer(40));
        press(s, "draft:2:test", "连接成功");
        let saved = press(s, "draft:2:save", "模拟剩余");
        let draft = writes.try_recv().unwrap();
        let service = &draft.settings["services"][0];
        let slot = service["key"].as_str().unwrap();
        assert_eq!(draft.secrets[slot].as_deref(), Some(b"demo".as_slice()));
        assert!(!draft.settings.to_string().contains("demo"));
        let service = &collection(&saved).0[0];
        assert_eq!(service.enabled, Some(true));
        let meter = service.meter.as_ref().unwrap();
        assert_eq!(meter.markers, [40.]);
        assert_eq!(meter.tone, PrefsTone::Warning);
        assert!(s.action(service.on_delete.clone().unwrap(), None));
        page(s, "暂无项目");
        let deletion = writes.try_recv().unwrap();
        assert_eq!(deletion.remove.unwrap().slots, [slot]);
        // SAFETY: 用删除前的设置模拟宿主撤销回推，仍是本测试独占的脚本。
        let status =
            unsafe { host.update_settings(&deletion.plugin, deletion.base, None) }.unwrap();
        assert_eq!(status, SettingsUpdate::Applied);
        page(s, "写作");
    });
}

#[test]
fn scan_expires_then_wizard_saves_only_selected_ids() {
    example("bilibili", |s, writes, _| {
        let mut p = page(s, "开始授权");
        for result in ["授权失败或已过期", "授权成功"] {
            let (actions, _) = section(&p.tabs[0].children[0]);
            assert!(s.action(actions[0].on_click.clone(), None));
            page(s, "QrCode");
            p = page(s, result);
        }
        let edit = press(s, "edit:feed", "日常号");
        let edit = change(s, &edit, 1, V::String("study".into()));
        let next = &edit.subview.as_ref().unwrap().footer_actions[0];
        assert!(s.action(next.on_click.clone(), None));
        let groups = page(s, "编程");
        assert!(!format!("{groups:?}").contains("音乐"));
        change(
            s,
            &groups,
            1,
            V::Array(vec![V::String("math".into()), V::String("code".into())]),
        );
        press(s, "draft:1:save", "设置动态订阅");
        let draft = writes.try_recv().unwrap();
        assert!(draft.secrets.is_empty());
        assert_eq!(
            draft.settings,
            toml::toml! { feed = { account = "study", groups = ["math", "code"] } }
        );
    });
}

#[test]
fn rule_sample_priority_and_batch_disable() {
    example("nodeseek", |s, _, _| {
        let p = page(s, "判定：包含");
        let (items, _) = collection(&p);
        assert!(s.action(items[0].on_edit.clone().unwrap(), None));
        page(s, "测试规则");
        press(s, "draft:1:test", "样本命中");
        let prefix = ActionId::Named("draft:1:term:sale:value".into());
        assert!(s.action(prefix, Some(V::String("求购".into()))));
        page(s, "求购");
        press(s, "draft:1:test", "样本未命中");
        let p = press(s, "draft:1:cancel", "判定：包含");
        let (items, on_reorder) = collection(&p);
        let order = items
            .iter()
            .rev()
            .map(|r| V::String(r.id.clone()))
            .collect();
        assert!(s.action(on_reorder.unwrap(), Some(V::Array(order))));
        let p = page(s, "判定：排除");
        let (actions, _) = section(&p.tabs[0].children[1]);
        assert!(s.action(actions[2].on_click.clone(), None));
        page(s, "判定：未命中");
    });
}

#[test]
fn lamp_power_changes_controls_and_history() {
    example("mijia", |s, _, _| {
        let p = page(s, "离线");
        let stats = &p.tabs[1].children;
        assert!(matches!(&stats[0], PrefsNode::Chart(c) if c.kind == PrefsChartKind::Line));
        assert!(matches!(&stats[1], PrefsNode::Chart(c) if c.kind == PrefsChartKind::Bar));
        for (on, brightness) in [(false, 0.), (true, 60.)] {
            let power = ActionId::Named("tree:home:lamp:toggle:power".into());
            assert!(s.action(power, Some(V::Bool(on))));
            let p = page(s, "台灯");
            let nodes = &p.tabs[0].children;
            assert_eq!(format!("{:?}", nodes[0]).contains("亮度"), on);
            let PrefsNode::Chart(c) = &nodes[1] else {
                panic!()
            };
            assert_eq!(c.kind, PrefsChartKind::Sparkline);
            assert_eq!(c.values.last(), Some(&brightness));
        }
    });
}
