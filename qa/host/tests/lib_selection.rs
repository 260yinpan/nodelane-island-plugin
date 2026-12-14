//! 真实 DLL 只验证启动、取消和卸载，取词时序使用隔离的选区，绝不读桌面原文。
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
fn watch_cancels_and_restarts_before_unload() {
    let fixture = Fixture::new();
    let module = fixture.dir.join("plugins/island");
    fs::create_dir(&module).unwrap();
    fs::copy(
        cdylib::build(&["selection"], false).join("island_selection.dll"),
        module.join("selection.dll"),
    )
    .unwrap();
    fixture.plugin(
        "selection",
        r#"
        local s = require "island.selection"
        local sink = function() end
        assert(not pcall(s.watch, 1) and not pcall(s.read, "stale", false))
        assert(not s.read("stale", sink))
        local first = assert(s.watch(sink))
        assert(not s.watch(sink))
        first()
        first()
        assert(s.watch(sink))
        first()
        assert(not s.watch(sink))
        island.activity {id = "ready"}
    "#,
    );
    let mut host = fixture.start();
    assert!(matches!(next(&host), HostCommand::Upsert(s) if s.id.id.as_ref() == "ready"));
    assert_eq!(host.unload("selection"), UnloadResult::Exited);
}

#[test]
fn no_read_before_click_or_after_selection_change() {
    let lua = mlua::Lua::new();
    let selection = lua
        .load(include_str!(
            "../../../libs/island-selection/src/selection.lua"
        ))
        .into_function()
        .unwrap();
    lua.load(
        r#"
        local callbacks, timer = {}
        island = {
          on = function(event, fn) callbacks[event] = fn end,
          after = function(_, fn)
            timer = function() timer = nil; fn() end
            return {cancel = function() timer = nil end}
          end,
        }
        local token, text, err, reads, stopped, dropped = "a", nil, nil, 0, 0, 0
        local s = (...)({
          start = function() return {} end,
          cancel = function() stopped = stopped + 1 end,
          abort = function() dropped = dropped + 1 end,
          request = function(_, id) assert(id == token); reads = reads + 1; return true end,
          poll = function() return token, text, err end,
        }, "changed")
        local current, delivered
        local cancel = assert(s.watch(function(id) current = id end))
        local function receive(value, failure) delivered = value or failure end
        callbacks.changed()
        assert(current == "a" and reads == 0 and not timer)
        assert(s.read(current, receive) and not s.read(current, receive))
        token, text = "b", "stale"
        callbacks.changed()
        assert(current == "b" and not delivered and not timer and not s.read("a", receive))
        text, err = nil, "too_long"
        assert(s.read(current, receive))
        callbacks.changed()
        assert(delivered == "too_long" and not timer)
        text, err = "fixture", nil
        local stop = assert(s.read(current, receive))
        stop()
        callbacks.changed()
        assert(delivered == "too_long" and dropped == 1 and not timer)
        assert(s.read(current, receive))
        stop()
        assert(dropped == 1)
        timer()
        assert(delivered == "unavailable" and not timer and dropped == 2)
        assert(s.read(current, receive))
        callbacks.changed()
        assert(delivered == "fixture" and not timer)
        assert(s.read(current, function(t) error(t) end))
        local ok, message = pcall(callbacks.changed)
        assert(not ok and not message:find("fixture", 1, true))
        assert(s.read(current, receive))
        token = nil
        callbacks.changed()
        assert(not current and not timer and not s.read("b", receive))
        callbacks.unload()
        callbacks.changed()
        cancel()
        assert(stopped == 1 and not s.watch(receive))
    "#,
    )
    .call::<()>(selection)
    .unwrap();
}
