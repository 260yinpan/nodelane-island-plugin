//! 真实 VM 和 JSON / UTF-8 模块，合成选区、密钥与 HTTP 回执。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "只使用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::{
    activity::{ActivitySnapshot, ExpandedSize, HostCommand},
    arbiter::Owner,
    layout::{self, Identity, Layout, Monospace, NodeId, Paint},
    prefs::{PluginIcon, SettingType},
    stage::StageEvent,
    view::ViewKind,
};
use island_script::{PluginEvent, PluginHost, SettingsUpdate, UnloadResult};
use std::{fs, path::PathBuf, sync::LazyLock};
use support::{Fixture, next};

const GOOGLE: &str = r#"reply {"src":"en","sentences":[{"trans":"蓝色的"},{"trans":"风筝🚀"},{"src_translit":"kite"}]}"#;
const DEEPL: &str = r#"reply {"translations":[{"detected_source_language":"ZH","text":"A blue kite rises above the trees."}]}"#;

fn open(settings: &str) -> (Fixture, PluginHost) {
    static DLL: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&["json", "utf8"], false));
    let f = Fixture::new();
    let lib = f.dir.join("plugins/island");
    fs::create_dir(&lib).unwrap();
    for name in ["json", "utf8"] {
        fs::copy(
            DLL.join(format!("island_{name}.dll")),
            lib.join(format!("{name}.dll")),
        )
        .unwrap();
    }
    fs::write(
        lib.join("selection.lua"),
        include_bytes!("fixtures/translate.lua"),
    )
    .unwrap();
    fs::write(
        f.dir.join("plugins/translate.lua"),
        include_bytes!("../../../plugins/translate.lua"),
    )
    .unwrap();
    fs::write(
        f.dir.join("config.toml"),
        format!("[plugins.translate.settings]\n{settings}"),
    )
    .unwrap();
    let host = f.start();
    (f, host)
}

fn trace(f: &Fixture) -> String {
    fs::read_to_string(f.dir.join("plugins/events")).unwrap()
}

fn step(host: &PluginHost, input: &str) -> Vec<HostCommand> {
    assert!(host.send(
        "translate",
        PluginEvent::Custom {
            name: "step".into(),
            payload: Some(input.as_bytes().to_vec()),
        }
    ));
    let mut out = Vec::new();
    loop {
        match next(host) {
            HostCommand::Upsert(s) if s.id.id.as_ref() == "receipt" => return out,
            HostCommand::Alert(_) => panic!("插件或模拟回调出错"),
            command => out.push(command),
        }
    }
}

fn select(host: &PluginHost, token: &str) -> Box<ActivitySnapshot> {
    let mut commands = step(host, &format!("select {token}"));
    let Some(HostCommand::Transient(s)) = commands.pop() else {
        panic!("未显示划词入口")
    };
    assert!(commands.is_empty());
    s
}

fn request(host: &PluginHost) -> Box<ActivitySnapshot> {
    let s = select(host, "A");
    assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
    assert!(step(host, "read").is_empty());
    s
}

fn layout(s: &ActivitySnapshot) -> Layout {
    layout::expanded(&s.views, s.views.expanded.size, 1920., &Monospace)
}

fn updated(command: HostCommand) -> Box<ActivitySnapshot> {
    let HostCommand::UpdateTransient(s) = command else {
        panic!("未更新临时岛")
    };
    s
}

fn check(s: &ActivitySnapshot, expected: &str) {
    let view = layout(s);
    assert!(
        view.primitives
            .iter()
            .any(|p| { matches!(&p.paint, Paint::Text(t) if t.text.content.contains(expected)) }),
        "未找到 {expected}"
    );
    assert!(!view.primitives.iter().any(|p| {
        matches!(&p.paint, Paint::Text(t) if t.text.content.contains("private detail"))
    }));
}

fn reply(host: &PluginHost, input: &str) -> Box<ActivitySnapshot> {
    let mut commands = step(host, input);
    let s = updated(commands.pop().unwrap());
    assert!(commands.is_empty());
    s
}

#[test]
fn google_waits_for_expansion_and_sends_only_the_selection_in_a_post_body() {
    let (f, mut host) = open("");
    let s = select(&host, "A");
    let spec = &host.plugins()[0];
    assert_eq!(spec.icon, PluginIcon::parse("Globe"));
    let provider = spec.schema.get("provider").unwrap();
    let SettingType::Select { options, .. } = &provider.kind else {
        panic!("缺少翻译服务选择")
    };
    assert_eq!(options[0].label, "Google · 免密钥");
    assert!(provider.description.as_ref().unwrap().contains("非官方"));
    preview::check(&host, "translate", "default", "蓝色的风筝");
    let ViewKind::Text(mark) = &s.views.compact_leading.as_ref().unwrap().kind else {
        panic!("缺少文字入口")
    };
    assert_eq!(mark.content.as_ref(), "译");
    assert!(s.views.compact_trailing.is_none());
    assert!(!f.dir.join("plugins/events").exists());
    assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
    assert!(step(&host, "read").is_empty());
    check(&s, "正在翻译");
    let result = reply(&host, GOOGLE);
    assert_eq!(result.id, s.id);
    check(&result, "蓝色的风筝🚀");
    check(&result, "EN → 简体中文");
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(trace(&f), "read\nrequest\nstop\n");
}

#[test]
fn deepl_uses_only_its_credential_slot_and_the_matching_endpoint() {
    for (key, target, slot) in [("free:fx", "en", ""), ("pro", "zh", "custom")] {
        let (f, mut host) = open(&format!(
            "provider='deepl'\ntarget='{target}'\ndeepl_key='{slot}'"
        ));
        assert!(step(&host, &format!("key {key}")).is_empty());
        request(&host);
        let translated = reply(&host, DEEPL);
        check(&translated, "A blue kite");
        assert_eq!(translated.views.expanded.size, ExpandedSize::M);
        assert_eq!(host.unload("translate"), UnloadResult::Exited);
        assert_eq!(trace(&f), "secret\nread\nrequest\nstop\n");
    }
    for mode in ["missing", "invalid", "error"] {
        let (f, mut host) = open("provider='deepl'");
        if mode != "missing" {
            step(&host, &format!("key {mode}"));
        }
        let s = select(&host, "A");
        assert!(host.route(StageEvent::TransientExpanded(s.id)));
        check(&updated(next(&host)), "配置密钥");
        assert_eq!(host.unload("translate"), UnloadResult::Exited);
        assert_eq!(trace(&f), "secret\nstop\n");
    }
}

#[test]
fn dismissal_selection_change_settings_and_unload_invalidate_late_callbacks() {
    let (f, mut host) = open("");
    let first = request(&host);
    assert!(host.route(StageEvent::TransientEnded(first.id)));
    let second = request(&host);
    assert!(step(&host, &GOOGLE.replace("reply", "late")).is_empty());
    let switched = step(&host, "select B");
    let [HostCommand::End(old), HostCommand::Transient(third)] = &switched[..] else {
        panic!("换选区未撤回旧入口并发布新入口")
    };
    assert_eq!(*old, second.id);
    assert_ne!(third.id, second.id);
    assert!(host.route(StageEvent::TransientExpanded(third.id.clone())));
    assert!(step(&host, "key pro").is_empty());
    // SAFETY: 只热更新当前测试加载的插件与合成模块。
    let changed = unsafe {
        host.update_settings(
            "translate",
            toml::toml! { provider = "deepl"
                target = "en"
                deepl_key = ""
            },
            None,
        )
    };
    assert_eq!(changed.unwrap(), SettingsUpdate::Applied);
    assert_eq!(next(&host), HostCommand::End(third.id.clone()));
    assert!(step(&host, "late_read").is_empty());
    request(&host);
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(
        trace(&f),
        "read\nrequest\ncancel\nread\nrequest\ncancel\nread\ncancel_read\nsecret\nread\nrequest\nstop\ncancel\n"
    );
}

#[test]
fn closing_during_read_prevents_even_a_late_result_from_starting_http() {
    let (f, mut host) = open("provider='deepl'");
    step(&host, "key free:fx");
    let s = select(&host, "A");
    assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
    assert!(step(&host, "select A").is_empty());
    assert_eq!(trace(&f), "secret\nread\n");
    assert!(host.route(StageEvent::TransientEnded(s.id)));
    assert!(step(&host, "late_read").is_empty());
    assert_eq!(trace(&f), "secret\nread\ncancel_read\n");
    let next_selection = select(&host, "B");
    assert!(host.route(StageEvent::TransientExpanded(next_selection.id.clone())));
    assert!(step(&host, "read").is_empty());
    check(&reply(&host, "status 403"), "检查偏好中的密钥");
    assert!(host.route(StageEvent::TransientEnded(next_selection.id)));
    request(&host);
    check(&reply(&host, "status 456"), "翻译额度");
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
}

#[test]
fn errors_do_not_retry_forward_or_disclose_raw_responses() {
    let (f, mut host) = open("");
    let failures = [
        ("status 429", "请求受限"),
        ("status 302", "服务不可用"),
        ("error timeout", "请求超时"),
        ("error private detail", "连接失败"),
        ("reply private detail", "译文无效"),
        (r#"reply {"sentences":[{"trans":42}]}"#, "译文无效"),
        (
            r#"reply {"sentences":[{"trans":"part"},null,{"trans":"missing"}]}"#,
            "译文无效",
        ),
        ("large 16385", "译文过长"),
        ("large 65537", "译文过长"),
    ];
    for (input, message) in failures {
        let s = request(&host);
        check(&reply(&host, input), message);
        assert!(host.route(StageEvent::TransientEnded(s.id)));
    }
    for (failure, message) in [("start", "请求失败"), ("throw", "请求失败")] {
        step(&host, &format!("fail {failure}"));
        let s = select(&host, "B");
        assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
        check(&reply(&host, "read"), message);
        assert!(host.route(StageEvent::TransientEnded(s.id)));
    }
    step(&host, "fail none");
    let s = select(&host, "C");
    assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
    check(&reply(&host, "read too_long"), "最多 500");
    assert!(host.route(StageEvent::TransientEnded(s.id)));
    step(&host, "fail read");
    let s = select(&host, "D");
    assert!(host.route(StageEvent::TransientExpanded(s.id.clone())));
    check(&updated(next(&host)), "选区失效");
    assert!(host.route(StageEvent::TransientEnded(s.id)));
    step(&host, "fail none");
    request(&host);
    check(&reply(&host, GOOGLE), "蓝色的风筝");
    assert_eq!(host.unload("translate"), UnloadResult::Exited);
    assert_eq!(trace(&f).matches("request").count(), failures.len() + 3);
    assert!(!trace(&f).contains("secret"));
}

#[test]
fn long_translations_remain_readable_past_eight_pages() {
    let (_f, host) = open("target='en'");
    request(&host);
    let first = "春".repeat(84) + "。";
    let text = first.clone()
        + &"蓝".repeat(119)
        + "天。"
        + &"The blue kite floats above an electroencephalograph. ".repeat(24)
        + "🌤️";
    let mut s = reply(
        &host,
        &format!(r#"reply {{"src":"zh","sentences":[{{"trans":"{text}"}}]}}"#),
    );
    let mut joined = String::new();
    let mut pages = 0;
    loop {
        assert_eq!(s.views.expanded.size, ExpandedSize::Xl);
        let view = layout::expanded(&s.views, s.views.expanded.size, 384., &Monospace);
        let keyed = |key: &str| {
            view.primitives
                .iter()
                .find(|p| p.id == NodeId::Stable(Identity::Key(key.into())))
                .unwrap()
        };
        let paragraph = keyed("translation");
        let Paint::Text(run) = &paragraph.paint else {
            panic!()
        };
        let metrics = run.text.style.metrics();
        let columns = (paragraph.rect.width / metrics.size).floor() as usize;
        let rows = (paragraph.rect.height / metrics.line_height).floor() as usize;
        assert!(run.text.content.chars().count() <= rows * columns);
        assert!(!run.text.content.starts_with('。'));
        if pages == 0 {
            assert_eq!(run.text.content.as_ref(), first);
        }
        if pages > 2 {
            assert!(joined.ends_with(". "));
        }
        joined.push_str(&run.text.content);
        pages += 1;
        let button = keyed("ChevronRight");
        if matches!(&button.paint, Paint::Button(state) if state.disabled) {
            break;
        }
        assert!(joined.len() < text.len());
        assert!(host.route(StageEvent::Click {
            owner: Owner::Activity(s.id.clone()),
            node: button.id.clone(),
            path: button.path.clone(),
            toggle: None,
        }));
        s = updated(next(&host));
    }
    assert!(pages > 8);
    assert_eq!(joined, text);
}
