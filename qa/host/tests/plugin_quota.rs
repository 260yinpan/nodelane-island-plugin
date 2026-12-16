//! 在真实宿主中回放 CLI、余额接口、翻页和偏好操作，不访问本机账号。
#[path = "common/activity.rs"]
mod activity;
#[path = "common/appdata.rs"]
mod appdata;
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/prefs.rs"]
mod prefs;
#[path = "common/preview.rs"]
mod preview;
#[allow(dead_code, reason = "复用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use activity::{button, change, click, expanded, present, step, view_after};
use island_core::{
    activity::{ActivityId, HostCommand, Presentation},
    layout::{self, CompactKind, Identity, Layout, Monospace, NodeId, Paint, Slot, ViewPath},
    prefs::{PrefsNode, SettingValue},
    stage::{PageChange, StageEvent},
    view::ViewKind,
};
use island_script::UnloadResult;
use prefs::page;
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, LazyLock},
};
use support::{Fixture, next};

const HTTP: &str = r#"
local native = require "island.quota"
assert(native.start("unknown") == nil)
assert(native.tokens("unknown") == nil)
local jobs, polls, pending, timer, tick = {}, {}, {}
local time, now = os.time, 1800000000 - 3601
os.time = function(t) if t then return time(t) end return now end
native.codex_token = function() return nil, "missing" end
native.claude_token = function() return "login", "Max 5x" end
local function job(id, body)
    assert(not jobs[id])
    jobs[id] = true
    return { poll = function() jobs[id] = nil; return body end, cancel = function() jobs[id] = nil end }
end
native.start = function(id)
    if not island.settings.codex then
        -- 只剩其他模型的额度时，旧 Gemini 卡不能继续占位。
        local gemini = now < 1800000000 and [[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.7,"reset_time":"2027-01-15T08:00:00Z"},]] or ""
        return job(id, [[{"status":"SUCCESS","groups":[{"buckets":[]] .. gemini .. [[{"id":"3p-5h","window":"5h","remaining_fraction":0.3}]}]}]])
    end
    if not island.settings.claude then
        if id == "agy" then return job(id, [[{"status":"ERROR"}]]) end
        return job(id, [[{"rateLimits":{"planType":"free","primary":{"usedPercent":70,"windowDurationMins":10080,"resetsAt":1800000000}}}]])
    end
    return job(id, id == "codex" and [[{"subscriptionExpiresAt":"2027-02-15T16:00:00Z","rateLimitsByLimitId":{"codex":{"planType":"plus","primary":{"usedPercent":9,"windowDurationMins":300,"resetsAt":1800000000},"secondary":{"usedPercent":70,"windowDurationMins":10080,"resetsAt":1800200000}}}}]]
        or [[{"status":"SUCCESS","command":{"data":{"groups":[
            {"buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0.25},{"id":"3p-5h","window":"5h","remaining_fraction":0.64}]},
            {"buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.93,"reset_time":"2027-01-15T08:00:00Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":1}]}
        ]}}}]])
end
native.tokens = function(id)
    return job("tokens:" .. id, [[{"total":1245300,"input":1200000,"output":45300}]])
end
island.every = function(ms, fn)
    if ms == 1000 then
        assert(not tick)
        tick = fn
        return {cancel = function() tick = nil end}
    end
    assert(ms == 200)
    polls[fn] = true
    return {cancel = function() polls[fn] = nil end}
end
island.after = function(ms, fn)
    assert(not timer and ms > 0 and ms <= 300000)
    timer = fn
    return {cancel = function() timer = nil end}
end
os.getenv = function(k) if k == "MIMO_API_KEY" then return "mimo" end end
island.secrets.has = function() return true end
island.secrets.get = function(slot) return slot:match("^forms%.") and "deepseek" or slot end
local expected = {
    ["https://chatgpt.com/backend-api/wham/usage"] = "desktop",
    ["https://api.anthropic.com/api/oauth/usage"] = "login",
    ["https://api.deepseek.com/user/balance"] = "deepseek",
    ["https://api.moonshot.cn/v1/users/me/balance"] = "kimi",
    ["https://api.stepfun.com/v1/accounts"] = "stepfun",
    ["https://api.xiaomimimo.com/v1/platform/balance"] = "mimo",
}
island.on("step", function(mode)
    if mode == "idle" then
        assert(not next(jobs) and not next(polls) and not next(pending) and not timer and not tick)
    elseif mode == "signin" then
        native.codex_token = function() return "desktop", "current", "plus", "2027-02-15T16:00:00Z" end
    elseif pending.desktop and mode ~= "sync" then
        assert(not jobs.codex)
        local reply = pending.desktop
        local retry = mode == "other" or mode == "expired"
        pending.login({status=200, body=[[{"five_hour":{"utilization":20,"resets_at":"2027-02-30T08:00:00Z"}}]]})
        if mode == "offline" then
            local start = native.start
            native.start = function() return nil, "missing" end
            reply(nil, "timeout")
            native.start = start
        elseif mode == "limited" then
            reply({status=429})
        elseif mode == "direct" then
            reply({status=200, body=[[{"account_id":"current","plan_type":"plus","rate_limit":{"primary_window":{"used_percent":12,"limit_window_seconds":604800,"reset_at":1800000000},"secondary_window":null}}]]})
        else
            assert(retry)
            reply({status=mode == "expired" and 401 or 200, body=[[{"account_id":"other","plan_type":"plus","rate_limit":{"primary_window":{"used_percent":1,"limit_window_seconds":18000}}}]]})
        end
        assert((jobs.codex ~= nil) == retry)
    elseif mode == "tick" or mode == "reset" then
        now = mode == "tick" and now + 1 or 1800000000
        tick()
    elseif mode == "solo" or mode == "tokens" then
        if mode == "tokens" then assert(jobs["tokens:agy"]) else assert(jobs.codex or jobs.agy) end
        for fn in pairs(polls) do fn() end
        assert(timer and not next(jobs) and not next(pending))
    elseif mode == "single" then
        pending.deepseek({status=200,body=[[{"balance_infos":[{"currency":"CNY","total_balance":"8.00","topped_up_balance":"7","granted_balance":"1"}]}]]})
        assert(not next(jobs) and not next(pending))
    elseif mode == "bad" or mode == "ok" or mode == "plans" then
        assert(not jobs["tokens:agy"] and not jobs["tokens:codex"])
        for fn in pairs(polls) do fn() end
        pending.login({status=200,body=[[{"five_hour":{"utilization":0},"seven_day":{"utilization":65,"resets_at":"2027-01-15T10:00:00.000+02:00"}}]]})
        if mode ~= "plans" then
            pending.kimi({status=200,body=[[{"code":0,"status":true,"data":{"available_balance":92,"cash_balance":80,"voucher_balance":12}}]]})
            pending.stepfun({status=200,body=[[{"balance":0,"total_cash_balance":888}]]})
            pending.mimo({status=200,body=[[{"balance_infos":[{"currency":"CNY","cash_balance":25,"total_available":"36.00","frozen_balance":"2.50"}]}]]})
            pending.deepseek({status=mode == "bad" and 401 or 200,body=[[{"balance_infos":[{"currency":"CNY","total_balance":"18.60"},{"currency":"USD","total_balance":2}]}]]})
        end
        assert(timer and not next(pending))
    else
        assert(mode == "sync")
    end
    island.activity { id = "receipt" }
end)
return { request_async = function(opts, callback)
    local id = assert(expected[opts.url])
    assert(not opts.follow_redirects and opts.headers.Authorization == "Bearer " .. id)
    if id == "desktop" then assert(opts.headers["ChatGPT-Account-Id"] == "current") end
    if id == "login" then assert(opts.headers["anthropic-beta"] == "oauth-2025-04-20") end
    assert(not pending[id])
    pending[id] = function(...) pending[id] = nil; callback(...) end
    return function() pending[id] = nil end
end }
"#;

fn fixture(settings: &str) -> Fixture {
    const LIBS: [&str; 2] = ["json", "quota"];
    static DLL: LazyLock<PathBuf> = LazyLock::new(|| cdylib::build(&LIBS, false));
    let f = Fixture::new();
    f.install_with_http("quota", Some(HTTP));
    fs::write(
        f.dir.join("config.toml"),
        format!("[plugins.quota.settings]\n{settings}"),
    )
    .unwrap();
    let root = f.dir.join("plugins");
    fs::create_dir_all(root.join("quota.store/logos")).unwrap();
    for name in [
        "codex", "claude", "agy", "deepseek", "kimi", "stepfun", "mimo",
    ] {
        let file = format!("quota.store/logos/{name}.png");
        fs::copy(format!("../../plugins/{file}"), root.join(file)).unwrap();
    }
    fs::copy(
        "../../plugins/quota.store/icon.png",
        root.join("quota.store/icon.png"),
    )
    .unwrap();
    f.install_modules(&DLL, &LIBS);
    f
}

fn activity_id() -> ActivityId {
    ActivityId::new("quota", "usage")
}

fn labels(view: &Layout) -> impl Iterator<Item = (Option<u8>, &str)> {
    view.primitives.iter().filter_map(|p| match &p.paint {
        Paint::Text(t) => Some((p.page, t.text.content.as_ref())),
        _ => None,
    })
}

fn has(view: &Layout, label: &str) -> bool {
    labels(view).any(|(_, text)| text.contains(label))
}

fn on_page(view: &Layout, page: u8, label: &str) -> bool {
    labels(view).any(|item| item == (Some(page), label))
}

fn rings(view: &Layout, page: Option<u8>) -> usize {
    view.primitives
        .iter()
        .filter(|p| p.page == page && matches!(p.paint, Paint::Ring(_)))
        .count()
}

#[test]
fn subscriptions_wallets_remember_page_and_cancel() {
    let f = fixture(
        r#"
    wallets = [{ id="a", platform="deepseek", key="deepseek" }, { id="b", platform="kimi", key="kimi" }, { id="c", platform="stepfun", key="stepfun" }]
    "#,
    );
    if !appdata::isolated(&f.dir).unwrap() {
        return;
    }
    let mut host = f.start();
    // 预览从入队起只有 300 ms，先等插件加载 DLL 并发布首次状态。
    assert!(matches!(next(&host), HostCommand::Upsert(_)));
    preview::check(&host, "quota", "usage", "Codex");
    step(&host, "idle");
    present(&host, Some(Presentation::Expanded));
    let first = step(&host, "ok").unwrap();
    let view = expanded(&first);
    for (page, expected) in [
        (0, &["Plus", "Max 5x", "91%", "30%", "100%", "35%"][..]),
        (
            1,
            &[
                "Antigravity",
                "5 小时 · Gemini",
                "周限额 · Gemini",
                "100%",
                "无需重置",
                "93%",
            ],
        ),
        (2, &["¥18.60", "$2.00", "¥92.00", "¥0.00", "¥33.50"]),
    ] {
        for value in expected {
            assert!(on_page(&view, page, value), "第 {page} 页缺少 {value}");
        }
    }
    // 首屏只放两个订阅，第三个使用独立宽卡，钱包没有额度环。
    assert_eq!([0, 1, 2].map(|i| rings(&view, Some(i))), [4, 2, 0]);
    assert!(has(&view, "到期 2027-02-"));
    assert!(!has(&view, "AI 额度") && !has(&view, "未提供"));
    assert!(!has(&view, "重置时间未知"));
    assert!(!on_page(&view, 1, "25%") && !on_page(&view, 1, "64%"));
    let compact = layout::compact(&first.views, 1280., CompactKind::Single, None, &Monospace);
    assert!(compact.primitives.iter().any(|p| {
        p.id == NodeId::Stable(Identity::Key("compact:agy".into()))
            && matches!(p.paint, Paint::Ring(r) if r.value == 0.93)
    }));
    // Unix 秒和两种时区的 ISO 时间都指向同一秒，倒计时变化无需重查。
    for (v, label) in [
        (&view, "1:00:01 后重置"),
        (&view_after(&host, "tick"), "1:00:00 后重置"),
    ] {
        assert_eq!(labels(v).filter(|(_, text)| *text == label).count(), 3);
    }
    let pager = first.views.expanded.bottom.as_ref().unwrap();
    let ViewKind::Pager {
        pages,
        open_from,
        generation,
        ..
    } = &pager.kind
    else {
        panic!()
    };
    assert_eq!(pages.len(), 3);
    assert_eq!(open_from[&"compact:agy".into()].0.as_ref(), "agy");
    assert_eq!(open_from[&"compact:claude".into()].0.as_ref(), "overview");
    assert_eq!(open_from[&"amount".into()].0.as_ref(), "wallets");
    assert!(host.route(StageEvent::PageChanged(PageChange {
        id: activity_id(),
        node: NodeId::Stable(Identity::Key(pager.common.key.clone().unwrap())),
        path: ViewPath {
            slot: Slot::Bottom,
            children: Arc::from([]),
            generation: *generation
        },
        index: 2,
        key: pages[2].common.key.clone(),
    })));
    present(&host, Some(Presentation::Compact));
    assert!(on_page(&view_after(&host, "sync"), 0, "¥18.60"));
    present(&host, Some(Presentation::Expanded));
    click(&host, &view_after(&host, "sync"), "查看 Antigravity 详情");
    let v = view_after(&host, "tokens");
    for expected in [
        "Antigravity",
        "Gemini · 周限额",
        "Claude/GPT · 5 小时",
        "64%",
        "25%",
        "93%",
        "无需重置",
        "重置时间未知",
        "1.25M",
        "输入 1.2M  ·  输出 45.3K",
    ] {
        assert!(has(&v, expected), "详情缺少 {expected}");
    }
    assert!(!has(&v, "¥18.60") && !has(&v, "到期") && !has(&v, "套餐"));
    let back = button(&v, "返回订阅");
    let tokens = v
        .primitives
        .iter()
        .find(|p| matches!(&p.paint, Paint::Text(t) if t.text.content.contains("本机累计 Token")))
        .unwrap();
    assert_eq!(back.rect.x, tokens.rect.x);
    click(&host, &v, "返回订阅");
    let back = step(&host, "sync").unwrap();
    let ViewKind::Pager { pages, .. } = &back.views.expanded.bottom.as_ref().unwrap().kind else {
        panic!()
    };
    assert_eq!(pages[0].common.key.as_ref().unwrap().0.as_ref(), "agy");
    click(&host, &expanded(&back), "刷新额度与余额");
    let failed = view_after(&host, "bad");
    assert!(on_page(&failed, 2, "DeepSeek · 密钥无效") && on_page(&failed, 2, "¥18.60"));
    click(&host, &failed, "刷新额度与余额");
    let recovered = view_after(&host, "ok");
    assert!(!has(&recovered, "密钥无效"));
    click(&host, &recovered, "刷新额度与余额");
    present(&host, None);
    step(&host, "idle");
    assert_eq!(host.unload("quota"), UnloadResult::Exited);
    let mut host = f.start();
    // 重启后在首批数据返回前就展开，也能恢复钱包页。
    present(&host, Some(Presentation::Expanded));
    let initial = view_after(&host, "ok");
    assert!(on_page(&initial, 0, "¥18.60"));
    click(&host, &initial, "刷新额度与余额");
    // 切换设置应取消尚未完成的旧批次。
    change(
        &mut host,
        toml::toml! { wallets = [] environment = false agy = false },
    );
    let only_plans = step(&host, "plans").unwrap();
    assert!(!matches!(
        only_plans.views.expanded.bottom.as_ref().unwrap().kind,
        ViewKind::Pager { .. }
    ));
    assert!(only_plans.views.compact_trailing.is_none());
    click(&host, &expanded(&only_plans), "刷新额度与余额");
    step(&host, "sync");
    assert_eq!(host.unload("quota"), UnloadResult::Exited);
}

#[test]
fn one_weekly_subscription_resets_and_hiding_cancels_details() {
    let f = fixture("claude=false\nenvironment=false");
    let mut host = f.start();
    present(&host, Some(Presentation::Expanded));
    let view = view_after(&host, "solo");
    assert!(view.primitives.iter().all(|p| p.page.is_none()));
    assert!(has(&view, "Free") && has(&view, "周限额"));
    assert!(!has(&view, "5 小时") && !has(&view, "Antigravity"));
    assert_eq!(rings(&view, None), 1);
    // 越过重置点只触发一次刷新，服务端还没更新时不能伪造 100% 或不断重试。
    step(&host, "reset");
    let reset = view_after(&host, "solo");
    assert!(has(&reset, "等待重置") && has(&reset, "30%"));
    click(&host, &reset, "查看 Codex 详情");
    assert!(has(&view_after(&host, "sync"), "统计中"));
    present(&host, None);
    assert!(!has(&view_after(&host, "idle"), "Token"));
    assert_eq!(host.unload("quota"), UnloadResult::Exited);
}

#[test]
fn antigravity_never_fills_missing_gemini_windows_from_other_models() {
    let f = fixture("codex=false\nclaude=false\nenvironment=false");
    let mut host = f.start();
    present(&host, Some(Presentation::Expanded));
    let view = view_after(&host, "solo");
    assert!(has(&view, "周限额 · Gemini") && has(&view, "70%"));
    assert!(!has(&view, "5 小时") && !has(&view, "到期"));
    step(&host, "reset");
    let empty = view_after(&host, "solo");
    assert!(has(&empty, "尚未检测到订阅"));
    assert!(!has(&empty, "Antigravity"));
    assert_eq!(host.unload("quota"), UnloadResult::Exited);
}

#[test]
fn codex_desktop_login_survives_a_failed_first_lookup_and_recovers() {
    let f = fixture("agy=false\nenvironment=false");
    let mut host = f.start();
    step(&host, "signin");
    // 未显示胶囊时，直接打开设置也会触发识别。
    let session = host.router().open_preferences("quota").unwrap().unwrap();
    let main = page(&session);
    let PrefsNode::Section { description, .. } = main.tabs[0].children[0].content() else {
        panic!()
    };
    assert!(description.as_ref().unwrap().contains("Codex 正在识别"));
    let failed = view_after(&host, "offline");
    assert!(has(&failed, "Codex") && has(&failed, "查询超时") && has(&failed, "Claude"));
    assert!(has(&failed, "重置时间未知"));
    assert_eq!(rings(&failed, None), 1);
    drop(session);
    present(&host, Some(Presentation::Expanded));
    click(&host, &view_after(&host, "sync"), "刷新额度与余额");
    let v = view_after(&host, "direct");
    for label in ["Plus", "周限额", "88%", "1:00:01 后重置", "到期 2027-02-"] {
        assert!(has(&v, label), "缺少 {label}");
    }
    assert!(!has(&v, "查询超时"));
    // 限流时保留读数，不能再启动 CLI 重试。
    click(&host, &v, "刷新额度与余额");
    let limited = view_after(&host, "limited");
    assert!(has(&limited, "请求过于频繁") && has(&limited, "88%"));
    // 其他账号的读数不能覆盖当前账号；CLI 接管后，隐藏仍须回收子进程。
    click(&host, &limited, "刷新额度与余额");
    step(&host, "other");
    let rpc = view_after(&host, "solo");
    assert!(has(&rpc, "91%") && !has(&rpc, "99%"));
    click(&host, &rpc, "刷新额度与余额");
    step(&host, "expired");
    present(&host, None);
    step(&host, "idle");
    assert_eq!(host.unload("quota"), UnloadResult::Exited);
}

#[test]
fn add_and_replace_deepseek_with_only_a_secret() {
    let f = fixture("codex=false\nclaude=false\nagy=false\nenvironment=false");
    let (mut host, rx) = f.start_with_drafts();
    let session = host.router().open_preferences("quota").unwrap().unwrap();
    let main = page(&session);
    let PrefsNode::Section { actions, .. } = main.tabs[0].children[1].content() else {
        panic!()
    };
    assert!(session.action(actions[0].on_click.clone(), None));
    let save = |key: &str, replacing| {
        let edit = page(&session);
        let fields = &edit.subview.as_ref().unwrap().children;
        assert_eq!(fields[0].disabled(), replacing);
        let PrefsNode::SecretInput { on_change, .. } = fields[1].content() else {
            panic!()
        };
        assert!(session.action(on_change.clone(), Some(SettingValue::String(key.into()))));
        let entered = page(&session);
        assert!(!format!("{entered:?}").contains(key));
        let save = entered
            .subview
            .as_ref()
            .unwrap()
            .footer_actions
            .last()
            .unwrap();
        assert!(session.action(save.on_click.clone(), None));
    };
    save("mock-secret", false);
    assert!(page(&session).subview.is_none());
    let draft = rx.try_recv().unwrap();
    let v = &draft.settings["wallets"][0];
    assert_eq!(v["platform"].as_str(), Some("deepseek"));
    assert!(!draft.settings.to_string().contains("mock-secret"));
    assert_eq!(
        draft.secrets[v["key"].as_str().unwrap()].as_deref(),
        Some(b"mock-secret".as_slice())
    );
    // 新增实体会收到设置回推；替换密钥只更新凭据库，两次都应主动查询。
    change(&mut host, draft.settings.clone());
    let single = step(&host, "single").unwrap();
    let body = single.views.expanded.bottom.as_ref().unwrap();
    assert!(!matches!(body.kind, ViewKind::Pager { .. }));
    assert!(has(&expanded(&single), "现金 ¥7.00   赠金 ¥1.00"));
    let list = page(&session);
    let PrefsNode::Section { children, .. } = list.tabs[0].children[1].content() else {
        panic!()
    };
    let PrefsNode::Collection { items, .. } = children.last().unwrap().content() else {
        panic!()
    };
    assert!(session.action(items[0].on_edit.clone().unwrap(), None));
    save("replacement-secret", true);
    step(&host, "single").unwrap();
    assert_eq!(draft.settings, rx.try_recv().unwrap().settings);
    drop(session);
    assert_eq!(host.unload("quota"), UnloadResult::Exited);
}
