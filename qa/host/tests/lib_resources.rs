//! 用本机 PDH 验证 Lua 采样器的详情开关；断言不记录进程数据。
#[path = "common/cdylib.rs"]
mod cdylib;
#[path = "common/temp.rs"]
mod temp;

use island_script::trusted_vm;
use mlua::Table;
use std::{fs, thread, time::Duration};

#[test]
fn live_details_preserve_totals_and_switches() -> Result<(), Box<dyn std::error::Error>> {
    let files = temp::TempDir::in_temp("Island resources")?;
    fs::create_dir(files.dir.join("island"))?;
    fs::copy(
        cdylib::build(&["resources"], false).join("island_resources.dll"),
        files.dir.join("island/resources.dll"),
    )?;
    // SAFETY: 只加载本测试脚本和当前工作区编译的 DLL。
    let lua = unsafe { trusted_vm() };
    let package = lua.globals().get::<Table>("package")?;
    package.set("path", "")?;
    package.set("cpath", files.dir.join("?.dll"))?;
    lua.load(
        r#"
        local resources = require "island.resources"
        function compact(s)
            assert(s.cores == nil and s.cpu_top == nil and s.memory_top == nil)
        end
        function top(rows, key, max)
            assert(#rows > 0 and #rows <= 3)
            for _, row in ipairs(rows) do
                assert(row.name ~= "" and not row.name:match(":%d+$"))
                assert(row[key] >= 0 and row[key] <= max)
                max = row[key]
            end
        end
        both = resources.open { gpu = false, disk = false }
        cpu = resources.open { gpu = false, disk = false, memory = false }
        memory = resources.open { gpu = false, disk = false, cpu = false }
        assert(not pcall(resources.open, {defer_details = 1}))
        deferred = resources.open { defer_details = true }
        local cold = deferred:sample()
        assert(not cold.cpu and not cold.gpu and not cold.disk and cold.memory)
        assert(not pcall(both.sample, both, 1))
        compact(both:sample())
        assert(cpu:sample(true).cpu_top == nil)
        memory:sample(true)
    "#,
    )
    .exec()?;

    // 差分需要两个采样时刻，独立查询共用同一段等待。
    thread::sleep(Duration::from_secs(1));
    lua.load(
        r#"
        local first = both:sample(true)
        assert(first.cpu and first.cpu_top == nil)
        local warm = deferred:sample(true)
        assert(warm.cpu and warm.memory)
        local m = memory:sample(true)
        assert(m.memory and not m.cpu and not m.cores and not m.cpu_top)
        top(m.memory_top, "bytes", m.memory_total)
        local c = cpu:sample(true)
        assert(c.cpu and not c.memory and not c.memory_top)
        top(c.cpu_top, "usage", 1)
        local group, index, measured = -1, -1, 0
        for _, row in ipairs(c.cores) do
            local g, i = row.id:match("^(%d+),(%d+)$")
            g, i = tonumber(g), tonumber(i)
            assert(g > group or (g == group and i > index))
            group, index = g, i
            if row.usage then
                assert(row.usage >= 0 and row.usage <= 1)
                measured = measured + 1
            end
            if row.mhz then assert(row.mhz > 0 and not row.requested_mhz) end
            if row.requested_mhz then assert(row.requested_mhz > 0) end
        end
        assert(measured > 0 and #c.cores <= c.processors)
    "#,
    )
    .exec()?;

    thread::sleep(Duration::from_secs(1));
    lua.load(
        r#"
        local last = both:sample(true)
        top(last.cpu_top, "usage", 1)
        top(last.memory_top, "bytes", last.memory_total)
        local collapsed = cpu:sample(false)
        assert(collapsed.cpu)
        local light = deferred:sample()
        compact(light)
        assert(light.cpu and light.memory and not light.gpu_dedicated and not light.gpu_shared)
        assert(not light.cpu_mhz and not light.requested_mhz and not light.meter_watts and not light.battery_watts)
        if light.disk then assert(light.disk_read and light.disk_write) end
        deferred:close()
        compact(collapsed)
        compact(both:sample())
        compact(memory:sample(nil))
        for _, sampler in ipairs({both, cpu, memory}) do
            assert(sampler:sample(true).cpu_top == nil)
            sampler:close()
            sampler:close()
            assert(not pcall(sampler.sample, sampler, true))
        end
    "#,
    )
    .exec()?;
    Ok(())
}
