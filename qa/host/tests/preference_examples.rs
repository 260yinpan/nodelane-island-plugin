#[allow(dead_code, reason = "共用临时插件目录夹具")]
#[path = "common/files.rs"]
mod files;

use island_core::prefs::{
    ActionId, EntityItem, PrefsChartKind, PrefsInput, PrefsNode, PrefsPage, PrefsTone, SelectValue,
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
fn wait_for(s: &PrefsSession, ready: impl Fn(&PrefsPage) -> bool) -> Arc<PrefsPage> {
    // 中间的忙碌页可能被合并，按会话事件等待目标快照。
    loop {
        // SAFETY: 会话持有句柄，超时用于报告缺失的回执。
        let wake = unsafe { WaitForSingleObject(HANDLE(s.wake_handle().as_raw_handle()), 5000) };
        assert_eq!(wake, WAIT_OBJECT_0, "等待示例页面超时");
        match s.try_take() {
            Some(PrefsUpdate::Page(p)) if ready(&p) => return p,
            Some(PrefsUpdate::Page(_)) => {}
            other => panic!("等待示例页面，收到 {other:?}"),
        }
    }
}

#[track_caller]
fn page(s: &PrefsSession) -> Arc<PrefsPage> {
    wait_for(s, |_| true)
}

fn rows(p: &PrefsPage) -> &[PrefsNode] {
    p.subview
        .as_ref()
        .map_or(&p.tabs[0].children, |v| &v.children)
}

// 只回放当前页面实际提供的动作。SDK 生成的动作名、草稿序号和请求号都不是插件契约。
#[track_caller]
fn press(s: &PrefsSession, p: &PrefsPage, label: &str) {
    let buttons = rows(p).iter().flat_map(|node| match node.content() {
        PrefsNode::Section { actions, .. } => actions.as_slice(),
        PrefsNode::Action(a) => std::slice::from_ref(a),
        _ => &[],
    });
    let footer = p.subview.iter().flat_map(|v| &v.footer_actions);
    let action = buttons
        .chain(footer)
        .find(|a| a.label == label)
        .unwrap_or_else(|| panic!("缺少按钮：{label}"));
    assert!(!action.disabled && !action.loading);
    assert!(s.action(action.on_click.clone(), None));
}

fn input<'a>(nodes: &'a [PrefsNode], name: &str) -> Option<(&'a PrefsNode, &'a ActionId)> {
    nodes.iter().find_map(|node| match node.content() {
        PrefsNode::Input {
            label: Some(label),
            on_change,
            ..
        }
        | PrefsNode::SecretInput {
            label, on_change, ..
        } if label == name => Some((node, on_change)),
        _ => None,
    })
}

fn card<'a>(nodes: &'a [PrefsNode], id: &str) -> Option<&'a [PrefsNode]> {
    nodes.iter().find_map(|node| match node.content() {
        PrefsNode::Card { children, .. } if node.id() == Some(id) => Some(children.as_slice()),
        PrefsNode::Stack { children, .. } | PrefsNode::Tree { children, .. } => card(children, id),
        _ => None,
    })
}

#[track_caller]
fn change(s: &PrefsSession, nodes: &[PrefsNode], label: &str, value: V) -> Arc<PrefsPage> {
    let (node, action) = input(nodes, label).unwrap_or_else(|| panic!("缺少输入项：{label}"));
    assert!(!node.disabled(), "输入项已禁用：{label}");
    assert!(s.action(action.clone(), Some(value)));
    page(s)
}

fn notice(nodes: &[PrefsNode], text: &str) -> bool {
    nodes
        .iter()
        .any(|n| matches!(n.content(), PrefsNode::Callout { title, .. } if title.contains(text)))
}

fn section(p: &PrefsPage) -> &[PrefsNode] {
    rows(p)
        .iter()
        .find_map(|node| match node.content() {
            PrefsNode::Section { children, .. } => Some(children.as_slice()),
            _ => None,
        })
        .expect("缺少分节")
}

fn collection(p: &PrefsPage) -> (&[EntityItem], Option<ActionId>) {
    match section(p).last().unwrap().content() {
        PrefsNode::Collection {
            items, on_reorder, ..
        } => (items, on_reorder.clone()),
        _ => panic!("缺少实体列表"),
    }
}

#[test]
fn quota_draft_cancel_test_save_delete_and_restore() {
    example("account", |s, writes, host| {
        press(s, &page(s), "添加服务");
        let edit = change(s, rows(&page(s)), "名称", V::String("草稿".into()));
        let edit = change(s, rows(&edit), "模拟密钥", V::String("discard-me".into()));
        press(s, &edit, "测试连接");
        let mask = page(s);
        assert!(notice(rows(&mask), "连接失败"));
        assert!(!format!("{mask:?}").contains("discard-me"));
        assert!(s.action(mask.subview.as_ref().unwrap().on_close.clone(), None));
        let list = page(s);
        assert!(collection(&list).0.is_empty());
        assert!(writes.try_recv().is_err());

        press(s, &list, "添加服务");
        let edit = change(s, rows(&page(s)), "名称", V::String("写作".into()));
        let edit = change(s, rows(&edit), "模拟密钥", V::String("demo".into()));
        let edit = change(s, rows(&edit), "低额度阈值", V::Integer(40));
        press(s, &edit, "测试连接");
        let tested = page(s);
        assert!(notice(rows(&tested), "连接成功"));
        press(s, &tested, "保存");
        let saved = page(s);
        let draft = writes.try_recv().unwrap();
        let service = &draft.settings["services"][0];
        let slot = service["key"].as_str().unwrap();
        assert_eq!(draft.secrets[slot].as_deref(), Some(b"demo".as_slice()));
        assert!(!draft.settings.to_string().contains("demo"));
        let service = &collection(&saved).0[0];
        assert_eq!(service.enabled, Some(true));
        let meter = service.meter.as_ref().unwrap();
        assert!(meter.text.as_deref().unwrap().contains("模拟剩余"));
        assert_eq!(meter.markers, [40.]);
        assert_eq!(meter.tone, PrefsTone::Warning);
        assert!(s.action(service.on_delete.clone().unwrap(), None));
        assert!(collection(&page(s)).0.is_empty());
        let deletion = writes.try_recv().unwrap();
        assert_eq!(deletion.remove.unwrap().slots, [slot]);
        // SAFETY: 用删除前的设置模拟宿主撤销回推，仍是本测试独占的脚本。
        let status =
            unsafe { host.update_settings(&deletion.plugin, deletion.base, None) }.unwrap();
        assert_eq!(status, SettingsUpdate::Applied);
        assert_eq!(collection(&page(s)).0[0].title, "写作");
    });
}

fn wizard_options(p: &PrefsPage) -> Vec<(&str, &str)> {
    for node in rows(p) {
        if let PrefsNode::Input {
            field:
                PrefsInput::SearchSelect { options, .. } | PrefsInput::MultiSelect { options, .. },
            ..
        } = node.content()
        {
            return options
                .iter()
                .map(|o| {
                    let SelectValue::String(id) = &o.value else {
                        panic!("示例选项应为字符串 ID")
                    };
                    (o.label.as_str(), id.as_str())
                })
                .collect();
        }
    }
    panic!("向导缺少选项")
}

#[test]
fn scan_expires_then_wizard_saves_only_selected_ids() {
    example("bilibili", |s, writes, _| {
        let mut p = page(s);
        for (button, result) in [("开始授权", "授权失败或已过期"), ("重新授权", "授权成功")]
        {
            press(s, &p, button);
            wait_for(s, |p| {
                section(p)
                    .iter()
                    .any(|n| matches!(n.content(), PrefsNode::QrCode(_)))
            });
            p = wait_for(s, |p| notice(section(p), result));
        }
        press(s, &p, "设置动态订阅");
        let edit = wait_for(s, |p| input(rows(p), "账号").is_some());
        assert_eq!(
            wizard_options(&edit),
            [("日常号", "main"), ("学习号", "study")]
        );
        let edit = change(s, rows(&edit), "账号", V::String("study".into()));
        press(s, &edit, "下一步");
        let groups = wait_for(s, |p| input(rows(p), "动态分组").is_some());
        assert_eq!(
            wizard_options(&groups),
            [("数学", "math"), ("编程", "code")]
        );
        let selected = change(
            s,
            rows(&groups),
            "动态分组",
            V::Array(vec![V::String("math".into()), V::String("code".into())]),
        );
        press(s, &selected, "保存");
        assert!(page(s).subview.is_none());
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
    let decision = |p: &PrefsPage, expected: &str| {
        assert!(
            matches!(rows(p)[0].content(), PrefsNode::Row { description: Some(value), .. } if value == expected)
        );
    };
    example("nodeseek", |s, _, _| {
        let p = page(s);
        decision(&p, "判定：包含");
        let (items, _) = collection(&p);
        assert!(s.action(items[0].on_edit.clone().unwrap(), None));
        press(s, &page(s), "测试规则");
        let hit = page(s);
        assert!(notice(rows(&hit), "样本命中"));
        let term = card(rows(&hit), "sale").unwrap();
        let edit = change(s, term, "匹配值", V::String("求购".into()));
        press(s, &edit, "测试规则");
        let miss = page(s);
        assert!(notice(rows(&miss), "样本未命中"));
        assert!(s.action(miss.subview.as_ref().unwrap().on_close.clone(), None));
        let p = page(s);
        decision(&p, "判定：包含");
        let (items, on_reorder) = collection(&p);
        let order = items
            .iter()
            .rev()
            .map(|r| V::String(r.id.clone()))
            .collect();
        assert!(s.action(on_reorder.unwrap(), Some(V::Array(order))));
        let p = page(s);
        decision(&p, "判定：排除");
        press(s, &p, "停用筛选结果（2）");
        decision(&page(s), "判定：未命中");
    });
}

#[test]
fn lamp_power_changes_controls_and_history() {
    example("mijia", |s, _, _| {
        let mut p = page(s);
        let plug = card(rows(&p), "plug").unwrap();
        assert!(
            plug.iter()
                .any(|n| matches!(n.content(), PrefsNode::Badge(b) if b.text == "离线"))
        );
        let stats = &p.tabs[1].children;
        assert!(matches!(&stats[0], PrefsNode::Chart(c) if c.kind == PrefsChartKind::Line));
        assert!(matches!(&stats[1], PrefsNode::Chart(c) if c.kind == PrefsChartKind::Bar));
        for (on, brightness) in [(false, 0.), (true, 60.)] {
            let lamp = card(rows(&p), "lamp").unwrap();
            p = change(s, lamp, "电源", V::Bool(on));
            let nodes = rows(&p);
            // 关灯后亮度应隐藏，而不是保留一个禁用的滑块。
            let level = input(card(nodes, "lamp").unwrap(), "亮度");
            assert_eq!(level.is_some(), on);
            if let Some((node, _)) = level {
                assert!(!node.disabled());
            }
            let PrefsNode::Chart(c) = &nodes[1] else {
                panic!()
            };
            assert_eq!(c.kind, PrefsChartKind::Sparkline);
            assert_eq!(c.values.last(), Some(&brightness));
        }
    });
}
