//! 资源占用：每个 Lua 采样器独立维护总览查询和按需开启的详情查询。

mod binding;
mod details;
mod overview;
mod pdh;

use details::DetailQuery;
use overview::{Disk, Gpu};
use pdh::{Counter, Query};
use std::{
    collections::{BTreeMap, HashMap},
    ffi::CStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use windows::{
    Win32::{
        Foundation::FILETIME,
        System::{
            Power::{
                BATTERY_UNKNOWN_RATE, CallNtPowerInformation, SYSTEM_BATTERY_STATE,
                SystemBatteryState,
            },
            SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount, GetSystemTimes},
        },
    },
    core::w,
};

struct Options {
    cpu: bool,
    gpu: bool,
    memory: bool,
    disk: bool,
    defer_details: bool,
}

#[derive(Default)]
struct Core {
    id: String,
    usage: Option<f64>,
    frequency: Option<(&'static CStr, f64)>,
}

#[derive(Default)]
struct Snapshot {
    values: Vec<(&'static CStr, f64)>,
    cores: BTreeMap<(u16, u16), Core>,
    cpu_top: Vec<(String, f64)>,
    memory_top: Vec<(String, f64)>,
}

struct Sampler {
    options: Options,
    totals: Totals,
    extra: Option<Extra>,
    gpu: Option<Gpu>,
    disk: Option<Disk>,
    details: Option<DetailQuery>,
    processors: u32,
    previous: Option<CpuTime>,
}

#[derive(Default)]
struct Totals {
    query: Query,
    retry: u8,
    cpu: Counter,
    engines: Counter,
    idle: Counter,
    read: Counter,
    write: Counter,
}

struct Extra {
    query: Query,
    actual: Counter,
    requested: Counter,
    packages: Counter,
    dedicated: Counter,
    shared: Counter,
    meters: Counter,
}

impl Totals {
    fn prepare(&mut self, cpu: bool, gpu: bool, disk: bool) {
        // 提供程序重启时直读和 PDH 可能同时不可用。沿用采样节拍，每十次只补缺项。
        if self.retry > 0 {
            self.retry -= 1;
            return;
        }
        if !self.query.is_open() {
            self.query = Query::open();
        }
        let mut add = |enabled, counter: &mut Counter, path| {
            if enabled && counter.is_none() {
                *counter = self.query.add(true, path);
                if counter.is_none() {
                    self.retry = 9;
                }
            }
        };
        add(
            cpu,
            &mut self.cpu,
            w!(r"\Processor Information(_Total)\% Processor Time"),
        );
        add(
            gpu,
            &mut self.engines,
            w!(r"\GPU Engine(*)\Utilization Percentage"),
        );
        add(
            disk,
            &mut self.idle,
            w!(r"\PhysicalDisk(_Total)\% Idle Time"),
        );
        add(
            disk,
            &mut self.read,
            w!(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec"),
        );
        add(
            disk,
            &mut self.write,
            w!(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec"),
        );
    }
}

impl Extra {
    fn open(cpu: bool, gpu: bool) -> Self {
        let q = Query::open();
        Self {
            actual: q.add(cpu, w!(r"\Processor Information(_Total)\Actual Frequency")),
            requested: q.add(
                cpu,
                w!(r"\Processor Information(_Total)\Processor Frequency"),
            ),
            packages: q.add(cpu, w!(r"\Energy Meter(*)\Power")),
            dedicated: q.add(gpu, w!(r"\GPU Adapter Memory(*)\Dedicated Usage")),
            shared: q.add(gpu, w!(r"\GPU Adapter Memory(*)\Shared Usage")),
            meters: q.add(true, w!(r"\Power Meter(*)\Power")),
            query: q,
        }
    }
}

impl Sampler {
    fn open(options: Options) -> Self {
        // SAFETY: 查询全部处理器组；超过 64 个逻辑处理器时 GetSystemTimes 只覆盖调用方所在组。
        let processors = if options.cpu {
            unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) }
        } else {
            0
        };
        Self {
            gpu: options.gpu.then(Gpu::open).flatten(),
            disk: options.disk.then(Disk::open),
            totals: Totals::default(),
            options,
            processors,
            extra: None,
            previous: None,
            details: None,
        }
    }

    fn sample(&mut self, details: bool) -> Snapshot {
        let mut values = Vec::with_capacity(18);
        let mut put = |key: &'static CStr, value: Option<f64>| {
            if let Some(n) = value {
                values.push((key, n));
            }
        };
        // SAFETY: GetTickCount64 包含睡眠时间；用同一次的毫秒数回推本次系统启动时刻。
        let uptime = Duration::from_millis(unsafe { GetTickCount64() });
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok();
        put(c"uptime", Some(uptime.as_secs() as f64));
        put(
            c"boot_time",
            now.and_then(|t| t.checked_sub(uptime))
                .map(|t| t.as_secs() as f64),
        );
        let options = &self.options;
        let full = details || !options.defer_details;
        if full {
            put(c"battery_watts", battery_watts());
        }
        if options.memory {
            let mut m = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            // SAFETY: 结构长度已初始化，只读成功返回的物理内存字段。
            if unsafe { GlobalMemoryStatusEx(&mut m) }.is_ok()
                && m.ullTotalPhys > 0
                && m.ullAvailPhys <= m.ullTotalPhys
            {
                let total = m.ullTotalPhys as f64;
                let used = (m.ullTotalPhys - m.ullAvailPhys) as f64;
                put(c"memory", Some(used / total));
                put(c"memory_used", Some(used));
                put(c"memory_total", Some(total));
            }
        }
        if self.processors > 0 {
            put(c"processors", Some(self.processors.into()));
            if self.processors <= 64 {
                let current = CpuTime::read();
                put(c"cpu", current.and_then(|t| t.usage(self.previous?)));
                self.previous = current;
            }
        }
        if let Some(gpu) = &mut self.gpu {
            if let Some(value) = gpu.sample() {
                put(c"gpu", value);
            } else {
                self.gpu = None;
            }
        }
        if let Some(disk) = &mut self.disk {
            match disk.sample() {
                Some(Some((usage, read, write))) => {
                    put(c"disk", Some(usage));
                    put(c"disk_read", Some(read));
                    put(c"disk_write", Some(write));
                }
                Some(None) => {}
                None => self.disk = None,
            }
        }
        let gpu = options.gpu && self.gpu.is_none();
        let disk = options.disk && self.disk.is_none();
        if self.processors > 64 || gpu || disk {
            let t = &mut self.totals;
            t.prepare(self.processors > 64, gpu, disk);
            let q = &mut t.query;
            if q.collect() == Some(true) {
                put(c"cpu", q.value(t.cpu).map(fraction));
                put(c"gpu", gpu_usage(q.instances(t.engines)));
                put(c"disk", q.value(t.idle).map(|idle| 1. - fraction(idle)));
                put(c"disk_read", q.value(t.read));
                put(c"disk_write", q.value(t.write));
            }
        }
        if full {
            self.extra
                .get_or_insert_with(|| Extra::open(options.cpu, options.gpu))
                .collect(&mut put);
        } else {
            self.extra = None;
        }
        let mut snapshot = Snapshot {
            values,
            ..Default::default()
        };
        // 详情单独预热；收起时释放通配查询，不影响总占用的差分基线。
        if details && (self.processors > 0 || options.memory) {
            self.details
                .get_or_insert_with(|| DetailQuery::open(self.processors > 0, options.memory))
                .sample(self.processors, &mut snapshot);
        } else {
            self.details = None;
        }
        snapshot
    }
}

impl Extra {
    fn collect(&mut self, put: &mut impl FnMut(&'static CStr, Option<f64>)) {
        let q = &mut self.query;
        if q.collect() == Some(true) {
            let actual = q.value(self.actual).filter(|v| *v > 0.);
            if actual.is_some() {
                put(c"cpu_mhz", actual);
            } else {
                put(
                    c"requested_mhz",
                    q.value(self.requested).filter(|v| *v > 0.),
                );
            }
            // 两类 Power 都以毫瓦计。只累加 RAPL 封装，避免把内含的核心功耗重复算入。
            let watts = q
                .instances(self.packages)
                .filter_map(|(name, mw)| {
                    let name = name.to_ascii_lowercase();
                    name.strip_prefix("rapl_package")?
                        .strip_suffix("_pkg")?
                        .parse::<u32>()
                        .ok()?;
                    (mw > 0.).then_some(mw / 1000.)
                })
                .reduce(|a, b| a + b);
            put(c"cpu_watts", watts);
            // 多台功率计可能覆盖相同设备，保留最高单表读数。
            let meter = q
                .instances(self.meters)
                .filter(|(name, mw)| !name.eq_ignore_ascii_case("_total") && *mw > 0.)
                .map(|(_, mw)| mw / 1000.)
                .reduce(f64::max);
            put(c"meter_watts", meter);
            for (key, counter) in [
                (c"gpu_dedicated", self.dedicated),
                (c"gpu_shared", self.shared),
            ] {
                put(
                    key,
                    q.instances(counter)
                        .filter(|(name, _)| name.starts_with("luid_"))
                        .map(|(_, bytes)| bytes)
                        .reduce(|a, b| a + b),
                );
            }
        }
    }
}

fn fraction(percent: f64) -> f64 {
    (percent / 100.).min(1.)
}

fn gpu_usage(instances: impl Iterator<Item = (String, f64)>) -> Option<f64> {
    // 同一物理引擎的进程时间相加，可并行的引擎和多张卡只取最忙的一条。
    let mut engines = HashMap::new();
    for (mut name, percent) in instances {
        if let Some((_, id)) = name.split_once("_luid_")
            && let Some((engine, _)) = id.split_once("_engtype_")
        {
            let start = name.len() - id.len();
            name.truncate(start + engine.len());
            name.drain(..start);
            *engines.entry(name).or_insert(0.) += percent;
        }
    }
    engines.into_values().reduce(f64::max).map(fraction)
}

#[derive(Clone, Copy)]
struct CpuTime {
    idle: u64,
    kernel: u64,
    user: u64,
}

impl CpuTime {
    fn read() -> Option<Self> {
        let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
        // SAFETY: 三个互不重叠的输出指针只在调用期间有效。
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);
        Some(Self {
            idle: ticks(idle),
            kernel: ticks(kernel),
            user: ticks(user),
        })
    }

    fn usage(self, prev: Self) -> Option<f64> {
        // 内核时间已包含空闲时间。计数回退或时间尚未推进时不能报告 0%。
        let idle = self.idle.checked_sub(prev.idle)?;
        let total = self
            .kernel
            .checked_sub(prev.kernel)?
            .checked_add(self.user.checked_sub(prev.user)?)?;
        let busy = total.checked_sub(idle)?;
        (total > 0).then(|| busy as f64 / total as f64)
    }
}

fn battery_watts() -> Option<f64> {
    let mut s = SYSTEM_BATTERY_STATE::default();
    // SAFETY: SystemBatteryState 无输入，输出为定长结构。
    let status = unsafe {
        CallNtPowerInformation(
            SystemBatteryState,
            None,
            0,
            Some((&raw mut s).cast()),
            size_of_val(&s) as u32,
        )
    };
    if status.is_err() || !s.BatteryPresent || !s.Discharging {
        return None;
    }
    discharge_watts(s.Rate)
}

fn discharge_watts(raw: u32) -> Option<f64> {
    // Rate 名义上是 DWORD，实际按有符号毫瓦解释；正值为充电，最小负数表示未知。
    let rate = raw as i32;
    (raw != BATTERY_UNKNOWN_RATE && rate < 0).then(|| -f64::from(rate) / 1000.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "需要本机 PDH 的 GPU Engine 与 PhysicalDisk 提供程序"]
    fn unavailable_fallback_reopens_and_warms_up_without_restarting_the_sampler() {
        let mut s = Sampler::open(Options {
            cpu: false,
            memory: false,
            gpu: true,
            disk: true,
            defer_details: true,
        });
        // 模拟直读已失效且打开 PDH 也失败，剩最后一个退避节拍。
        s.gpu = None;
        s.disk = None;
        s.totals.retry = 1;
        s.sample(false);
        assert!(!s.totals.query.is_open());
        let cold = s.sample(false);
        assert!(s.totals.engines.is_some() && s.totals.idle.is_some());
        assert!(!cold.values.iter().any(|(k, _)| *k == c"disk"));
        std::thread::sleep(Duration::from_millis(200));
        let warm = s.sample(false);
        for key in [c"gpu", c"disk", c"disk_read", c"disk_write"] {
            assert!(
                warm.values.iter().any(|(k, v)| *k == key && *v >= 0.),
                "{key:?}"
            );
        }
    }

    #[test]
    fn battery_uses_only_known_negative_rates() {
        assert_eq!(discharge_watts((-12_500i32) as u32), Some(12.5));
        for rate in [0, 12_500, BATTERY_UNKNOWN_RATE] {
            assert_eq!(discharge_watts(rate), None);
        }
    }

    #[test]
    fn cpu_requires_a_forward_interval_including_idle_kernel_time() {
        let before = CpuTime {
            idle: 2,
            kernel: 4,
            user: 3,
        };
        let after = CpuTime {
            idle: 8,
            kernel: 11,
            user: 4,
        };
        assert_eq!(after.usage(before), Some(0.25));
        assert_eq!(before.usage(before), None);
        assert_eq!(before.usage(after), None);
        assert_eq!(CpuTime { user: 2, ..after }.usage(before), None);
    }

    #[test]
    fn gpu_groups_processes_but_not_adapters_or_parallel_engines() {
        let entries = [
            ("pid_1_luid_0x1_phys_0_eng_0_engtype_3D", 43.),
            ("pid_2_luid_0x1_phys_0_eng_0_engtype_3D", 17.),
            ("pid_1_luid_0x1_phys_0_eng_1_engtype_3D", 30.),
            ("pid_1_luid_0x2_phys_0_eng_0_engtype_3D", 52.),
            ("_Total", 100.),
        ];
        assert_eq!(
            gpu_usage(entries.into_iter().map(|(k, n)| (k.into(), n))),
            Some(0.6)
        );
        assert_eq!(gpu_usage(std::iter::empty()), None);
    }
}
