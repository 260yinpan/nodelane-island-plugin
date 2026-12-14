//! 紧凑态只取 GPU 引擎时间和物理盘总量，避免 PDH 为几个计数器加载全机的名称表。
use std::{collections::HashMap, mem::offset_of, sync::Mutex};
use windows::{
    Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS, HANDLE},
        System::{
            Performance::*,
            Registry::{HKEY_PERFORMANCE_DATA, RegCloseKey, RegQueryValueExW},
        },
    },
    core::{GUID, w},
};

// PerfLib 的变长块都用字节偏移。先核对本块长度再读字段，不对外部数据构造结构体引用。
fn word(bytes: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(*bytes.get(at..)?.first_chunk()?) as usize)
}

fn ticks(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(*bytes.get(at..)?.first_chunk()?))
}

fn block<'a>(input: &mut &'a [u8], size_at: usize) -> Option<&'a [u8]> {
    let len = word(input, size_at)?;
    if len < size_at + 4 {
        return None;
    }
    input.split_off(..len)
}

#[repr(C)]
struct Engines {
    counter: PERF_COUNTER_IDENTIFIER,
    wildcard: [u16; 4],
}

pub(super) struct Gpu {
    query: HANDLE,
    buffer: Vec<u64>,
    baseline: Baseline,
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: 仅持有 PerfOpenQueryHandle 成功返回的独占查询。
        unsafe {
            PerfCloseQueryHandle(self.query);
        }
    }
}

impl Gpu {
    pub fn open() -> Option<Self> {
        let mut handle = HANDLE::default();
        // SAFETY: 空机器名表示本机，输出句柄在成功后立即交给 Gpu 管理。
        if unsafe { PerfOpenQueryHandle(None, &mut handle) } != 0 {
            return None;
        }
        let gpu = Self {
            query: handle,
            buffer: vec![0; 8192],
            baseline: Baseline::default(),
        };
        let mut id = Engines {
            counter: PERF_COUNTER_IDENTIFIER {
                // Windows GPU Engine / Utilization Percentage，原始值是累计 100 ns 运行时间。
                CounterSetGuid: GUID::from_u128(0x978c167d_4764_4d9c_9824_14747351dc81),
                Size: size_of::<Engines>() as u32,
                CounterId: 2,
                InstanceId: u32::MAX,
                ..Default::default()
            },
            wildcard: [b'*' as u16, 0, 0, 0],
        };
        // SAFETY: 标识和紧随其后的 UTF-16 通配串构成一个 8 字节对齐长度的记录。
        let status =
            unsafe { PerfAddCounters(handle, &raw mut id.counter, size_of::<Engines>() as u32) };
        if status != 0 || id.counter.Status != 0 {
            return None;
        }
        Some(gpu)
    }

    // 外层 None 表示提供程序不可用；正常预热和一次短暂中断不触发 PDH。
    pub fn sample(&mut self) -> Option<Option<f64>> {
        let result = self.read();
        if result.is_none() {
            self.baseline.instances.clear();
            return (std::mem::take(&mut self.baseline.time) != 0).then_some(None);
        }
        result
    }

    fn read(&mut self) -> Option<Option<f64>> {
        let mut used = 0;
        loop {
            let bytes = size_of_val(self.buffer.as_slice()) as u32;
            // SAFETY: u64 数组满足 PERF_DATA_HEADER 对齐，传入实际字节容量，仅成功后读取。
            let status = unsafe {
                PerfQueryCounterData(
                    self.query,
                    Some(self.buffer.as_mut_ptr().cast()),
                    bytes,
                    &mut used,
                )
            };
            if status == 0 {
                break;
            }
            // PerfLib V2 与注册表不同，只在 ERROR_NOT_ENOUGH_MEMORY 时返回所需字节数。
            if status != ERROR_NOT_ENOUGH_MEMORY.0 || used <= bytes || used > 16 << 20 {
                return None;
            }
            self.buffer.resize((used as usize).div_ceil(8), 0);
        }
        if used as usize > size_of_val(self.buffer.as_slice()) {
            return None;
        }
        // SAFETY: 上面已核对返回长度。解析期间本线程不再写入或扩容。
        let bytes =
            unsafe { std::slice::from_raw_parts(self.buffer.as_ptr().cast(), used as usize) };
        self.baseline.update(bytes)
    }
}

#[derive(Default)]
struct Baseline {
    time: u64,
    // 实例的完整名称含 PID、适配器和物理引擎；实例编号在进程退出时可能复用。
    instances: HashMap<Vec<u8>, (u64, u64)>,
}

impl Baseline {
    fn update(&mut self, data: &[u8]) -> Option<Option<f64>> {
        let now = ticks(data, offset_of!(PERF_DATA_HEADER, PerfTime100NSec))?;
        let mut counters = data.get(size_of::<PERF_DATA_HEADER>()..)?;
        let header = block(&mut counters, offset_of!(PERF_COUNTER_HEADER, dwSize))?;
        if word(header, 0)? != 0 || word(header, 4)? != PERF_MULTIPLE_INSTANCES.0 as usize {
            return None;
        }
        let mut records = header.get(size_of::<PERF_COUNTER_HEADER>()..)?;
        let count = word(records, offset_of!(PERF_MULTI_INSTANCES, dwInstances))?;
        records = records.get(size_of::<PERF_MULTI_INSTANCES>()..)?;
        let mut engines = HashMap::<&[u8], u64>::new();
        let mut measured = false;
        for _ in 0..count {
            let padded = block(&mut records, 0)?.get(size_of::<PERF_INSTANCE_HEADER>()..)?;
            // 名称后是未定义的对齐填充，不能参与跨次匹配。
            let end = padded
                .as_chunks::<2>()
                .0
                .iter()
                .position(|u| *u == [0, 0])?;
            let name = &padded[..end * 2];
            let value = block(&mut records, offset_of!(PERF_COUNTER_DATA, dwSize))?;
            if word(value, 0)? != 8 {
                return None;
            }
            if !name.starts_with(b"p\0i\0d\0_\0") {
                continue;
            }
            let running = ticks(value, size_of::<PERF_COUNTER_DATA>())?;
            let Some(last) = self.instances.get_mut(name) else {
                self.instances.insert(name.to_owned(), (now, running));
                continue;
            };
            let (time, before) = std::mem::replace(last, (now, running));
            if time != self.time || running < before {
                continue;
            }
            measured = true;
            if running == before {
                continue;
            }
            // 跳过 pid_N_，按 luid、phys、eng 分组；同一物理引擎累加进程时间，并行引擎取峰值。
            let start = name.windows(12).position(|p| p == b"_\0l\0u\0i\0d\0_\0")?;
            let end = name
                .windows(18)
                .position(|p| p == b"_\0e\0n\0g\0t\0y\0p\0e\0_\0")?;
            let engine = name.get(start..end)?;
            let total = engines.entry(engine).or_default();
            *total = total.checked_add(running - before)?;
        }
        self.instances.retain(|_, (time, _)| *time == now);
        let previous = std::mem::replace(&mut self.time, now);
        let busiest = engines.into_values().max().unwrap_or(0);
        Some(
            (measured && now > previous)
                .then(|| (busiest as f64 / (now - previous) as f64).min(1.)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_deltas_group_processes_and_ignore_stale_instances() {
        fn sample(time: u64, entries: &[(u8, u8, u64)]) -> Vec<u8> {
            let mut bytes = vec![0; 72];
            bytes[16..24].copy_from_slice(&time.to_le_bytes());
            bytes[52] = 4;
            bytes[68] = entries.len() as u8;
            for (pid, engine, ticks) in entries {
                let name = format!("pid_{pid}_luid_0x0_0x1_phys_0_eng_{engine}_engtype_3D\0");
                let length = (8 + name.len() * 2).next_multiple_of(8);
                let end = bytes.len() + length;
                bytes.extend((length as u32).to_le_bytes());
                bytes.extend(0u32.to_le_bytes());
                bytes.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
                bytes.resize(end, time as u8);
                bytes.extend(8u32.to_le_bytes());
                bytes.extend(16u32.to_le_bytes());
                bytes.extend(ticks.to_le_bytes());
            }
            let size = (bytes.len() - 48) as u32;
            bytes[56..60].copy_from_slice(&size.to_le_bytes());
            bytes
        }
        let mut b = Baseline::default();
        let first = sample(100, &[(1, 0, 10), (2, 0, 50), (3, 1, 100), (4, 1, 90)]);
        assert_eq!(b.update(&first), Some(None));
        let next = sample(200, &[(3, 1, 150), (1, 0, 50), (2, 0, 70), (5, 0, 999)]);
        assert_eq!(b.update(&next), Some(Some(0.6)));
        assert_eq!(
            b.update(&sample(300, &[(4, 1, 200), (3, 1, 1)])),
            Some(None)
        );
        assert_eq!(b.update(&first[..first.len() - 1]), None);
    }

    #[test]
    fn disk_rates_require_the_same_disks_and_forward_time() {
        let a = DiskTime {
            idle_base: 100,
            time: 5,
            frequency: 1000,
            idle: 5,
            read: 50,
            write: 10,
            disks: 2,
        };
        let b = DiskTime {
            idle_base: 40_000_100,
            time: 2005,
            frequency: 1000,
            idle: 30_000_005,
            read: 150,
            write: 90,
            disks: 2,
        };
        assert_eq!(b.rates(a), Some((0.25, 50., 40.)));
        assert_eq!(a.rates(b), None);
        assert_eq!(b.rates(DiskTime { time: b.time, ..a }), None);
        assert_eq!(b.rates(DiskTime { frequency: 0, ..a }), None);
        assert_eq!(
            b.rates(DiskTime {
                idle_base: b.idle_base,
                ..a
            }),
            None
        );
        assert_eq!(b.rates(DiskTime { disks: 1, ..a }), None);
        assert_eq!(b.rates(DiskTime { write: 100, ..a }), None);

        let mut disk = Disk::open();
        assert_eq!(disk.update(Some(a)), Some(None));
        assert_eq!(disk.update(None), Some(None));
        assert_eq!(disk.update(Some(a)), Some(None));
        assert_eq!(disk.update(Some(b)), Some(Some((0.25, 50., 40.))));
        assert_eq!(disk.update(None), Some(None));
        assert_eq!(disk.update(None), None);
    }

    #[test]
    #[ignore = "需要本机 GPU Engine 与 PhysicalDisk 提供程序"]
    fn live_perflib_counters() {
        let mut gpu = Gpu::open().unwrap();
        let mut disk = Disk::open();
        let other = Disk::open();
        assert_eq!(gpu.sample(), Some(None));
        assert_eq!(disk.sample(), Some(None));
        drop(other);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let usage = gpu.sample().unwrap().unwrap();
        let (busy, read, write) = disk.sample().unwrap().unwrap();
        eprintln!("GPU={usage:.3} disk={busy:.3} read={read:.0} write={write:.0}");
        assert!((0. ..=1.).contains(&usage) && (0. ..=1.).contains(&busy));
    }
}

// 同一模块可能有多个 Lua 采样器。只在最后一个释放时清理性能 DLL 和缓存，
// 与新建配对互斥；不在 DLL_PROCESS_DETACH 中调用 RegCloseKey。
static DISK_USERS: Mutex<usize> = Mutex::new(0);

pub(super) struct Disk {
    buffer: Vec<u8>,
    previous: Option<DiskTime>,
}

impl Drop for Disk {
    fn drop(&mut self) {
        let mut users = DISK_USERS.lock().expect("disk sampler count");
        *users -= 1;
        if *users == 0 {
            // SAFETY: 本模块没有在途的性能键读取；预定义键下次查询时由系统重新打开。
            unsafe {
                let _ = RegCloseKey(HKEY_PERFORMANCE_DATA);
            }
        }
    }
}

impl Disk {
    pub fn open() -> Self {
        *DISK_USERS.lock().expect("disk sampler count") += 1;
        Self {
            buffer: vec![0; 8192],
            previous: None,
        }
    }

    pub fn sample(&mut self) -> Option<Option<(f64, f64, f64)>> {
        let now = self.read();
        self.update(now)
    }

    fn update(&mut self, now: Option<DiskTime>) -> Option<Option<(f64, f64, f64)>> {
        let previous = std::mem::replace(&mut self.previous, now);
        // 与 GPU 一样，首读失败或连续两次失败才回退；热插拔仅重建差分。
        match (now, previous) {
            (None, None) => None,
            (Some(t), Some(last)) => Some(t.rates(last)),
            _ => Some(None),
        }
    }

    fn read(&mut self) -> Option<DiskTime> {
        // Windows 内置 PhysicalDisk 对象的固定索引为 234；ERROR_MORE_DATA 时系统不保证返回所需大小。
        loop {
            let mut len = self.buffer.len() as u32;
            // SAFETY: 查询本机性能数据，缓冲区在调用期间不变。
            let status = unsafe {
                RegQueryValueExW(
                    HKEY_PERFORMANCE_DATA,
                    w!("234"),
                    None,
                    None,
                    Some(self.buffer.as_mut_ptr()),
                    Some(&mut len),
                )
            };
            match status {
                ERROR_SUCCESS => return DiskTime::parse(self.buffer.get(..len as usize)?),
                ERROR_MORE_DATA if self.buffer.len() < 1 << 20 => {
                    self.buffer.resize(self.buffer.len() * 2, 0)
                }
                _ => return None,
            }
        }
    }
}

#[derive(Clone, Copy)]
struct DiskTime {
    time: u64,
    frequency: u64,
    idle_base: u64,
    idle: u64,
    read: u64,
    write: u64,
    disks: usize,
}

impl DiskTime {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let mut objects = bytes.get(word(bytes, offset_of!(PERF_DATA_BLOCK, HeaderLength))?..)?;
        while !objects.is_empty() {
            let object = block(&mut objects, 0)?;
            if word(object, offset_of!(PERF_OBJECT_TYPE, ObjectNameTitleIndex))? != 234 {
                continue;
            }
            let definition = word(object, offset_of!(PERF_OBJECT_TYPE, DefinitionLength))?;
            let mut counters = object
                .get(word(object, offset_of!(PERF_OBJECT_TYPE, HeaderLength))?..definition)?;
            let mut offsets = [None; 4];
            while !counters.is_empty() {
                let counter = block(&mut counters, 0)?;
                if word(counter, offset_of!(PERF_COUNTER_DEFINITION, CounterSize))? != 8 {
                    continue;
                }
                // 1482 的两个定义分别是平均空闲时间与其时间基准；220/222 是累计读写字节。
                let index = match word(
                    counter,
                    offset_of!(PERF_COUNTER_DEFINITION, CounterNameTitleIndex),
                )? {
                    1482 if offsets[0].is_none() => 0,
                    1482 => 1,
                    220 => 2,
                    222 => 3,
                    _ => continue,
                };
                offsets[index] = Some(word(
                    counter,
                    offset_of!(PERF_COUNTER_DEFINITION, CounterOffset),
                )?);
            }
            let count = word(object, offset_of!(PERF_OBJECT_TYPE, NumInstances))?;
            let mut instances = object.get(definition..)?;
            for _ in 0..count {
                let item = block(&mut instances, 0)?;
                let data = block(&mut instances, 0)?;
                let name =
                    item.get(word(item, offset_of!(PERF_INSTANCE_DEFINITION, NameOffset))?..)?;
                if name.starts_with(b"_\0T\0o\0t\0a\0l\0\0\0") {
                    return Some(Self {
                        time: ticks(bytes, offset_of!(PERF_DATA_BLOCK, PerfTime))?,
                        frequency: ticks(bytes, offset_of!(PERF_DATA_BLOCK, PerfFreq))?,
                        idle: ticks(data, offsets[0]?)?,
                        idle_base: ticks(data, offsets[1]?)?,
                        read: ticks(data, offsets[2]?)?,
                        write: ticks(data, offsets[3]?)?,
                        disks: count - 1,
                    });
                }
            }
        }
        None
    }

    fn rates(self, before: Self) -> Option<(f64, f64, f64)> {
        // 热插拔会改变总量和平均值分母，下一次有效差分前不显示旧读数。
        if self.disks == 0
            || self.disks != before.disks
            || self.time <= before.time
            || self.frequency == 0
            || self.frequency != before.frequency
            || self.idle_base <= before.idle_base
        {
            return None;
        }
        // 空闲占比用该计数器的精确时间基准；累计字节按性能时钟的实际间隔换算为每秒。
        let idle =
            self.idle.checked_sub(before.idle)? as f64 / (self.idle_base - before.idle_base) as f64;
        let per_second = self.frequency as f64 / (self.time - before.time) as f64;
        Some((
            1. - idle.min(1.),
            self.read.checked_sub(before.read)? as f64 * per_second,
            self.write.checked_sub(before.write)? as f64 * per_second,
        ))
    }
}
