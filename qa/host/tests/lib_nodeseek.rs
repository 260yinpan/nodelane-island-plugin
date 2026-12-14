//! 仅使用本地 RSS、无效目标和合成的浏览器回执，不打开真实网页。
#[path = "common/cdylib.rs"]
mod cdylib;
#[allow(dead_code, reason = "只使用插件夹具和有界接收")]
#[path = "runtime/support.rs"]
mod support;

use island_core::activity::HostCommand;
use island_script::UnloadResult;
use std::fs;
use support::{Fixture, next};

#[test]
fn dll_validates_targets_and_releases_the_worker_on_close_and_unload() {
    let fixture = Fixture::new();
    let module = fixture.dir.join("plugins/island");
    fs::create_dir(&module).unwrap();
    fs::copy(
        cdylib::build(&["nodeseek"], false).join("island_nodeseek.dll"),
        module.join("nodeseek.dll"),
    )
    .unwrap();
    fixture.plugin("nscheck",r#"
        local ns = require "island.nodeseek"
        local id = "00000000-0000-0000-0000-000000000001"
        assert(not ns.is_open())
        assert(not ns.open("../", "login"))
        assert(not ns.request(id, "posts", function() end))
        assert(not ns.open(id, "https://other.invalid/"))
        assert(not ns.open(id, "message", "42/redirect"))
        assert(not ns.open(id, "post", 3, -1))
        assert(not ns.is_open())
        ns.close()
        ns.close()
        assert(not ns.posts("<invalid/>"))
        local json = assert(ns.posts("<rss><channel><item><title>test</title><link>https://www.nodeseek.com/post-3-1</link></item></channel></rss>"))
        assert(json:find("test", 1, true))
        assert(not ns.request(id, "not-a-source", function() end))
        island.activity {id = "ready"}
    "#);
    let mut host = fixture.start();
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.id.id.as_ref() == "ready"));
    assert_eq!(host.unload("nscheck"), UnloadResult::Exited);
}

#[test]
fn cancellation_recovery_and_logout_have_separate_results() {
    let lua = mlua::Lua::new();
    let module = lua
        .load(include_str!(
            "../../../libs/island-nodeseek/src/nodeseek.lua"
        ))
        .into_function()
        .unwrap();
    lua.load(
        r#"
        local events, timer, reply, aborted, closed, page = {}, nil, nil, 0, 0, false
        island = {
          on = function(name, fn) events[name] = fn end,
          after = function(_, fn)
            timer = fn
            return {cancel = function() timer = nil end}
          end,
        }
        local ns = (... )({
          start = function() return {} end,
          open = function() page = true; return 1 end,
          is_open = function() if page then return 1 end end,
          request = function(_, kind) if kind == "logout" then page = false end; return 1 end,
          poll = function() return reply end,
          abort = function() aborted = aborted+1 end,
          close = function() closed = closed+1 end,
        }, "ready")
        local value
        local function receive(body, err) value = body or err end
        assert(ns.open("a") and ns.is_open())
        assert(not ns.request("a", "profile", receive))
        local cancel = assert(ns.request("a","logout",receive))
        reply = "{}"
        events.ready()
        assert(value == "{}" and not ns.is_open() and not timer)
        value, reply = nil, nil
        local stop = assert(ns.request("a", "profile", receive))
        assert(not ns.request("a", "message", receive))
        stop()
        events.ready()
        assert(not value and aborted == 1)
        assert(ns.request("a","at",receive))
        stop()
        cancel()
        timer()
        assert(value == "timeout" and aborted == 2)
        assert(ns.request("a","reply",receive))
        reply = "fresh"
        timer()
        assert(value == "fresh")
        assert(ns.request("a", "message", function(body) error(body) end))
        reply = "sensitive content"
        local ok, err = pcall(events.ready)
        assert(not ok and not err:find(reply, 1, true))
        assert(ns.request("a", "at", receive))
        events.unload()
        events.ready()
        assert(closed == 1 and not timer and value == "fresh" and not ns.open("b"))
    "#,
    )
    .call::<()>(module)
    .unwrap();
}
