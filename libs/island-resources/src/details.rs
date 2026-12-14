use super::{Core, Counter, Query, Snapshot, fraction};
use std::{collections::HashMap, ffi::CStr};
use windows::core::w;

type Pids = HashMap<String, Vec<u32>>;

pub(super) struct DetailQuery {
    query: Query,
    usage: Counter,
    actual: Counter,
    requested: Counter,
    cpu: Counter,
    memory: Counter,
    pid: Counter,
    previous: Pids,
}

impl DetailQuery {
    pub fn open(cpu: bool, memory: bool) -> Self {
        let q = Query::open();
        let mut time = q.add(cpu, w!(r"\Process V2(*)\% Processor Time"));
        // 旧版 Process 的同名实例会重新编号，无法核对 PID 时不使用其差分。
        let pid = q.add(cpu && time.is_none(), w!(r"\Process(*)\ID Process"));
        if pid.is_some() {
            time = q.add(true, w!(r"\Process(*)\% Processor Time"));
        }
        Self {
            usage: q.add(cpu, w!(r"\Processor Information(*)\% Processor Time")),
            actual: q.add(cpu, w!(r"\Processor Information(*)\Actual Frequency")),
            requested: q.add(cpu, w!(r"\Processor Information(*)\Processor Frequency")),
            cpu: time,
            memory: q
                .add(memory, w!(r"\Process V2(*)\Working Set - Private"))
                .or_else(|| q.add(memory, w!(r"\Process(*)\Working Set - Private"))),
            pid,
            previous: Pids::new(),
            query: q,
        }
    }

    pub fn sample(&mut self, processors: u32, snapshot: &mut Snapshot) {
        let q = &mut self.query;
        let Some(interval) = q.collect() else {
            return;
        };
        // 旧版通配数组可能不带 #序号；同名 PID 顺序有变时整组跳过一帧，避免串用基线。
        let mut pids = Pids::new();
        for (name, pid) in q.instances(self.pid) {
            pids.entry(name).or_default().push(pid as u32);
        }
        if interval {
            for (id, percent) in q.instances(self.usage) {
                if let Some(core) = snapshot.core(id) {
                    core.usage = Some(fraction(percent));
                }
            }
            for (id, mhz) in q.instances(self.actual) {
                snapshot.frequency(id, c"mhz", mhz);
            }
            snapshot.cpu_top = cpu_top(
                q.instances(self.cpu),
                processors,
                self.pid.map(|_| (&self.previous, &pids)),
            );
        }
        self.previous = pids;
        for (id, mhz) in q.instances(self.requested) {
            snapshot.frequency(id, c"requested_mhz", mhz);
        }
        snapshot.memory_top = top(q.instances(self.memory));
    }
}

impl Snapshot {
    fn core(&mut self, id: String) -> Option<&mut Core> {
        // 三组数组顺序和缺项可能不同；只认数字组号与逻辑处理器号，排除各层 _Total。
        let (group, index) = id.split_once(',')?;
        let key = (group.parse().ok()?, index.parse().ok()?);
        Some(self.cores.entry(key).or_insert_with(|| Core {
            id,
            ..Default::default()
        }))
    }

    fn frequency(&mut self, id: String, key: &'static CStr, mhz: f64) {
        if mhz > 0.
            && let Some(core) = self.core(id)
        {
            // 先读实际频率，请求频率只补同一逻辑处理器的缺项。
            core.frequency.get_or_insert((key, mhz));
        }
    }
}

fn cpu_top(
    instances: impl Iterator<Item = (String, f64)>,
    processors: u32,
    legacy: Option<(&Pids, &Pids)>,
) -> Vec<(String, f64)> {
    top(instances.filter_map(|(name, percent)| {
        if let Some((before, after)) = legacy
            && before.get(&name)? != after.get(&name)?
        {
            return None;
        }
        Some((name, fraction(percent / f64::from(processors))))
    }))
}

fn top(instances: impl Iterator<Item = (String, f64)>) -> Vec<(String, f64)> {
    let mut rows = Vec::new();
    for (mut name, value) in instances {
        // Process V2 用 PID 0 标识空闲进程，不能误删恰好叫 Idle 的普通进程。
        if let Some((base, pid)) = name.rsplit_once(':')
            && let Ok(pid) = pid.parse::<u32>()
        {
            if pid == 0 || base.is_empty() {
                continue;
            }
            name.truncate(base.len());
        } else if name.is_empty()
            || name.eq_ignore_ascii_case("_Total")
            || name.eq_ignore_ascii_case("Idle")
        {
            continue;
        }
        let at = rows.partition_point(|(_, n)| *n >= value);
        if at < 3 {
            rows.insert(at, (name, value));
            rows.truncate(3);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cores_join_sparse_counters_by_numeric_group_and_index() {
        let mut s = Snapshot::default();
        for id in ["_Total", "0,_Total", "1,2,3", "x,1"] {
            assert!(s.core(id.into()).is_none());
        }
        s.core("2,10".into()).unwrap().usage = Some(0.5);
        s.frequency("10,0".into(), c"mhz", 3400.);
        s.frequency("2,10".into(), c"mhz", 0.);
        s.frequency("2,2".into(), c"requested_mhz", 2200.);
        s.frequency("2,10".into(), c"requested_mhz", 3000.);
        s.frequency("10,0".into(), c"requested_mhz", 4000.);
        let rows: Vec<_> = s.cores.into_values().collect();
        assert_eq!(
            rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["2,2", "2,10", "10,0"]
        );
        assert_eq!(rows[0].usage, None);
        assert_eq!(rows[1].usage, Some(0.5));
        assert_eq!(rows[1].frequency, Some((c"requested_mhz", 3000.)));
        assert_eq!(rows[2].frequency, Some((c"mhz", 3400.)));
    }

    #[test]
    fn top_ranks_instances_after_normalizing_multicore_time() {
        let rows = [
            ("iDle:0", 900.),
            ("_TOTAL", 800.),
            ("small:1", 4.),
            ("worker:2", 150.),
            ("large:3", 480.),
            ("worker:4", 250.),
            ("Idle", 500.),
        ];
        let rows = rows.into_iter().map(|(name, n)| (name.into(), n));
        assert_eq!(
            cpu_top(rows.clone(), 4, None),
            [
                ("large".into(), 1.),
                ("worker".into(), 0.625),
                ("worker".into(), 0.375)
            ]
        );
        assert_eq!(top(rows)[0], ("large".into(), 480.));
        assert_eq!(
            top([("Idle:42".into(), 1.)].into_iter()),
            [("Idle".into(), 1.)]
        );
    }

    #[test]
    fn legacy_cpu_skips_reassigned_and_unmatched_processes() {
        let before = Pids::from([("a".into(), vec![1, 2]), ("b".into(), vec![3])]);
        let after = Pids::from([("a".into(), vec![2, 1]), ("b".into(), vec![3])]);
        let rows = ["a", "b", "c"].into_iter().map(|name| (name.into(), 80.));
        assert_eq!(
            cpu_top(rows, 2, Some((&before, &after))),
            [("b".into(), 0.4)]
        );
    }
}
