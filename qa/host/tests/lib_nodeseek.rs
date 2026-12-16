//! 仅使用本地 RSS、无效目标和合成回执，不打开真实网页。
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
        assert(not ns.open(id, "login") and not ns.open(id, "verify"))
        assert(not ns.request(id, "profile", function() end))
        id = "v2:" .. id
        assert(not ns.authorization())
        assert(ns.retry_after("123") == 123000 and not ns.retry_after("a\nb"))
        assert(not ns.request(id, "posts", function() end))
        assert(not ns.request(id, "sign_random&other=1", function() end))
        assert(not ns.open(id, "sign_fixed"))
        assert(not ns.open(id, "https://other.invalid/"))
        assert(not ns.open(id, "message", "42/redirect"))
        assert(not ns.open(id, "post", 3, -1))
        assert(not ns.is_open())
        ns.close()
        ns.close()
        assert(not ns.posts("<invalid/>"))
        assert(not ns.post_uid("<html/>", "3", "作者"))
        local json = assert(ns.posts("<rss><channel><item><title>test</title><link>https://www.nodeseek.com/post-3-1</link></item></channel></rss>"))
        assert(json:find("test", 1, true) and json:find('"category":null', 1, true))
        assert(json:find('"actor":"未知作者"', 1, true))
        assert(not ns.request(id, "not-a-source", function() end))
        local kinds = {"counts", "attendance", "sign_fixed", "sign_random"}
        local function check(i)
            if not kinds[i] then island.activity {id = "ready"}; return end
            assert(ns.request(id, kinds[i], function(body, err)
                assert(not body and err == "unauthorized" and not ns.is_open())
                check(i + 1)
            end))
        end
        check(1)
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
        local events, timer, reply, aborted, closed, page, external = {}, nil, nil, 0, 0
        local id = "v2:00000000-0000-0000-0000-000000000001"
        island = {
          on = function(name, fn) events[name] = fn end,
          after = function(_, fn)
            timer = fn
            return {cancel = function() timer = nil end}
          end,
        }
        local ns = (... )({
          start = function() return {} end,
          open = function(worker, target)
            if worker then page = "pending" else external = target end
            return 1
          end,
          authorization = function() return page end,
          request = function(_, kind) if kind == "logout" then page = nil end; return 1 end,
          poll = function()
            if reply == "limited" then return nil, "limited", 30000 end
            return reply
          end,
          abort = function() aborted = aborted+1 end,
          close = function() closed = closed+1 end,
        }, "ready")
        local value, delay
        local function receive(body, err, ms) value, delay = body or err, ms end
        assert(ns.open(id) and ns.is_open())
        assert(not ns.request(id, "profile", receive))
        local cancel = assert(ns.request(id,"logout",receive))
        reply = "{}"
        events.ready()
        assert(value == "{}" and not ns.is_open() and not timer)
        value, reply = nil, nil
        local stop = assert(ns.request(id, "profile", receive))
        assert(ns.open(id, "message", 5) and external == "message" and not ns.is_open())
        assert(not ns.request(id, "message", receive))
        stop()
        events.ready()
        assert(not value and aborted == 1)
        assert(ns.request(id,"at",receive))
        stop()
        cancel()
        timer()
        assert(value == "timeout" and aborted == 2)
        assert(ns.request(id,"at",receive))
        reply = "limited"
        events.ready()
        assert(value == "limited" and delay == 30000)
        assert(ns.request(id,"reply",receive))
        reply = "fresh"
        timer()
        assert(value == "fresh")
        assert(ns.request(id, "message", function(body) error(body) end))
        reply = "sensitive content"
        local ok, err = pcall(events.ready)
        assert(not ok and not err:find(reply, 1, true))
        assert(ns.request(id, "at", receive))
        events.unload()
        events.ready()
        assert(closed == 1 and not timer and value == "fresh" and not ns.open("b"))
    "#,
    )
    .call::<()>(module)
    .unwrap();
}
