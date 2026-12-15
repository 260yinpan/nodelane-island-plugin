#[path = "../common/modules.rs"]
mod modules;
use super::support::{Fixture, next};
use island_core::{activity::HostCommand, view::ViewKind};
use island_script::UnloadResult;

#[test]
fn bundled_modules_run_in_the_plugin_vm() {
    let f = Fixture::new();
    modules::install_stdlib(&f.dir.join("plugins/island")).unwrap();
    f.plugin(
        "libraries",
        r#"
        local u = require "island.utf8"
        local json = require "island.json"
        local p = require "island.process"
        assert(u.len("灵动岛") == 3)
        assert(json.decode([["a\u0000b"]]) == "a\0b")
        local process = assert(p.run {"cmd.exe", "/d", "/c", "exit 13"})
        assert(process.code == 13 and not process.ok)
        island.activity {view=function() return {minimal=island.ui.text("done")} end}
    "#,
    );
    let mut host = f.start();
    let output = next(&host);
    assert!(
        matches!(&output, HostCommand::Upsert(a) if matches!(
            &a.views.minimal.as_ref().unwrap().kind, ViewKind::Text(t) if &*t.content == "done"
        )),
        "{output:?}"
    );
    assert_eq!(host.unload("libraries"), UnloadResult::Exited);
}
