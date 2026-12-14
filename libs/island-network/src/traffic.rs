use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

const MINUTES: usize = 24 * 60;
const VERSION: u64 = 1;
// 小端 u64：版本、起始秒、末桶的 Unix 分钟、回拨序号、累计收发、从早到晚的分钟收发。
const SIZE: usize = (6 + 2 * MINUTES) * 8;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Bytes {
    pub sent: u64,
    pub received: u64,
}

impl Bytes {
    fn plus(self, other: Self) -> Self {
        Self {
            sent: self.sent.saturating_add(other.sent),
            received: self.received.saturating_add(other.received),
        }
    }
}

pub(super) struct Snapshot {
    pub since: u64,
    pub total: Bytes,
    pub day: Bytes,
    pub hours: [Bytes; 24],
    pub persistent: bool,
}

#[derive(Clone)]
struct Ledger {
    since: u64,
    minute: u64,
    total: Bytes,
    epoch: u64,
    buckets: Vec<Bytes>,
}

impl Ledger {
    fn new(now: u64) -> Self {
        Self {
            since: now,
            minute: now / 60,
            total: Bytes::default(),
            epoch: 0,
            buckets: vec![Bytes::default(); MINUTES],
        }
    }

    fn advance(&mut self, now: u64) {
        let minute = now / 60;
        self.since = self.since.min(now);
        // 离线、休眠也按墙钟移窗；回拨时剔除未来桶，两个方向都保留累计。
        let n = self.minute.abs_diff(minute).min(MINUTES as u64) as usize;
        if minute > self.minute {
            self.buckets.rotate_left(n);
            self.buckets[MINUTES - n..].fill(Bytes::default());
        } else if minute < self.minute {
            self.buckets.rotate_right(n);
            self.buckets[..n].fill(Bytes::default());
        }
        self.minute = minute;
    }

    fn read(path: &Path) -> io::Result<Self> {
        let mut data = Vec::with_capacity(SIZE + 1);
        File::open(path)?
            .take((SIZE + 1) as u64)
            .read_to_end(&mut data)?;
        // 先看版本再校验长度，避免旧代把尺寸不同的新格式当成损坏的旧记录重建。
        if data.len() >= 8 && data[..8] != VERSION.to_le_bytes() {
            return Err(ErrorKind::Unsupported.into());
        }
        if data.len() != SIZE {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut words = data[8..]
            .as_chunks::<8>()
            .0
            .iter()
            .copied()
            .map(u64::from_le_bytes);
        let mut word = || words.next().expect("已校验定长记录");
        let since = word();
        let minute = word();
        if minute > u64::MAX / 60 {
            return Err(ErrorKind::InvalidData.into());
        }
        let epoch = word();
        let mut pair = || Bytes {
            sent: word(),
            received: word(),
        };
        let total = pair();
        let mut day = Bytes::default();
        let mut buckets = Vec::with_capacity(MINUTES);
        let age = minute
            .checked_sub(since / 60)
            .ok_or(ErrorKind::InvalidData)?;
        for i in 0..MINUTES {
            let bytes = pair();
            if (MINUTES - 1 - i) as u64 > age && bytes != Bytes::default() {
                return Err(ErrorKind::InvalidData.into());
            }
            day = day.plus(bytes);
            buckets.push(bytes);
        }
        if day.sent > total.sent || day.received > total.received {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Self {
            since,
            minute,
            total,
            epoch,
            buckets,
        })
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        let mut data = Vec::with_capacity(SIZE);
        for n in [VERSION, self.since, self.minute, self.epoch] {
            data.extend(n.to_le_bytes());
        }
        for bytes in std::iter::once(&self.total).chain(&self.buckets) {
            data.extend(bytes.sent.to_le_bytes());
            data.extend(bytes.received.to_le_bytes());
        }
        // 持锁清理上次异常退出的临时文件，完整落盘后才在同目录替换旧记录。
        let tmp = path.with_extension("tmp");
        let _ = fs::remove_file(&tmp);
        let mut file = File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

pub(super) struct Traffic {
    path: Option<PathBuf>,
    saved: Ledger,
    pending: Ledger,
    rewind: Option<u64>,
    persistent: bool,
}

impl Traffic {
    pub fn open(now: u64) -> Self {
        let path = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("Island/state/network-traffic.bin"));
        Self::load(path, now)
    }

    fn load(path: Option<PathBuf>, now: u64) -> Self {
        let mut state = Self {
            path,
            saved: Ledger::new(now),
            pending: Ledger::new(now),
            rewind: None,
            persistent: false,
        };
        state.reload();
        state
    }

    fn reload(&mut self) {
        self.persistent = match self.path.as_deref().map(Ledger::read) {
            Some(Ok(saved)) => {
                self.saved = saved;
                true
            }
            Some(Err(e)) => e.kind() == ErrorKind::NotFound,
            None => false,
        };
    }

    pub fn update(&mut self, now: u64, delta: Bytes, flush: bool) -> Snapshot {
        let changed = now / 60 != self.pending.minute;
        // 先和本代上次采样比较，不能把另一代刚写入的下一分钟误判成系统回拨。
        let backwards = self.saved.minute > now / 60;
        // 首次观察到回拨时记录当前序号，后续重试不刷新它。离线跨分钟也要读回旧代补写。
        if changed && self.rewind.is_none() && (backwards || self.pending.total == Bytes::default())
        {
            self.reload();
        }
        if backwards && self.saved.total != Bytes::default() {
            self.rewind = Some(self.rewind.unwrap_or(now).min(now));
        }
        self.saved.advance(now);
        self.pending.advance(now);
        self.pending.total = self.pending.total.plus(delta);
        let current = &mut self.pending.buckets[MINUTES - 1];
        *current = current.plus(delta);
        // 纯读取不创建文件；失败的增量留在内存，下个分钟或卸载时重试。
        if (changed || flush || backwards)
            && (self.pending.total != Bytes::default() || self.rewind.is_some())
        {
            self.persistent = self.save(now, flush).is_ok();
        }
        let mut hours = [Bytes::default(); 24];
        for (i, (&saved, &pending)) in self
            .saved
            .buckets
            .iter()
            .zip(&self.pending.buckets)
            .enumerate()
        {
            hours[i / 60] = hours[i / 60].plus(saved).plus(pending);
        }
        Snapshot {
            since: self.saved.since,
            total: self.saved.total.plus(self.pending.total),
            day: hours.iter().copied().fold(Bytes::default(), Bytes::plus),
            hours,
            persistent: self.persistent,
        }
    }

    fn save(&mut self, now: u64, flush: bool) -> io::Result<()> {
        let path = self.path.as_deref().ok_or(ErrorKind::NotFound)?;
        fs::create_dir_all(path.parent().expect("统计文件位于 state 目录"))?;
        // 热重载的 DLL 可能各有一份内存。用独立文件锁覆盖重读、合并和替换，
        // 只追加本代未提交的增量，不能把上一份完整快照写回去。
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        // 常规采样不等待。卸载后没有下次采样，仅遇到锁竞争时短暂重试，避免无限等旧代。
        let mut retries = if flush { 4 } else { 0 };
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if retries > 0 => {
                    retries -= 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => return Err(e.into()),
            }
        }
        let mut next = match Ledger::read(path) {
            Ok(ledger) => ledger,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => {
                self.saved.clone()
            }
            Err(e) => return Err(e),
        };
        // 普通补写也会改变累计量，只有回拨序号变化才能证明另一代已清理未来桶。
        if let Some(at) = self.rewind
            && next.epoch == self.saved.epoch
        {
            next.advance(at);
            next.epoch = next.epoch.wrapping_add(1);
        }
        // 等锁跨分钟时，保留磁盘上的新桶，按原采样分钟合并本代增量。
        let lag = next.minute.saturating_sub(self.pending.minute) as usize;
        if lag == 0 {
            next.advance(now);
        }
        next.since = next.since.min(self.saved.since);
        next.total = next.total.plus(self.pending.total);
        for (bucket, &pending) in next
            .buckets
            .iter_mut()
            .zip(self.pending.buckets.iter().skip(lag))
        {
            *bucket = bucket.plus(pending);
        }
        next.write(path)?;
        // 返回的快照仍以调用方的采样时刻为准。
        next.advance(now);
        self.saved = next;
        self.rewind = None;
        self.pending.total = Bytes::default();
        self.pending.buckets.fill(Bytes::default());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_800_000_000;
    const ZERO: Bytes = Bytes {
        sent: 0,
        received: 0,
    };
    const A: Bytes = Bytes {
        sent: 3,
        received: 5,
    };
    const B: Bytes = Bytes {
        sent: 7,
        received: 11,
    };

    #[test]
    fn offline_minutes_move_between_hours_and_expire_at_24h() {
        let mut traffic = Traffic::load(None, START);
        traffic.update(START + 59, A, false);
        traffic.update(START + 60, B, false);
        let hour = traffic.update(START + 3600, ZERO, false);
        assert_eq!(&hour.hours[22..], &[A, B]);
        let end = traffic.update(START + 86_399, ZERO, false);
        assert_eq!(end.hours[0], A.plus(B));
        assert_eq!(end.day, A.plus(B));
        let edge = traffic.update(START + 86_400, ZERO, false);
        assert_eq!(edge.hours[0], B);
        assert_eq!(edge.day, B);
        let later = traffic.update(START + 10 * 86_400, ZERO, false);
        assert_eq!(later.day, ZERO);
        assert_eq!(later.total, A.plus(B));
    }

    #[test]
    fn rollback_drops_future_buckets_without_wrapping_or_resetting_totals() {
        let mut traffic = Traffic::load(None, START);
        let large = Bytes {
            sent: u64::MAX,
            received: 1,
        };
        traffic.update(START, large, false);
        traffic.update(START + 120, B, false);
        let back = traffic.update(START + 60, A, false);
        assert_eq!(
            back.day,
            Bytes {
                sent: u64::MAX,
                received: 6
            }
        );
        assert_eq!(
            back.total,
            Bytes {
                sent: u64::MAX,
                received: 17
            }
        );
        let earlier = traffic.update(START - 1, ZERO, false);
        assert_eq!(earlier.since, START - 1);
        assert_eq!(earlier.day, ZERO);
        assert_eq!(earlier.total, back.total);
    }

    #[test]
    fn idle_reload_and_rollback_survive_a_busy_writer() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("Island traffic lock {}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("traffic.bin");
        let open = |now| Traffic::load(Some(path.clone()), now);
        let mut idle = open(START);
        let mut old = open(START);
        old.update(START, A, true);
        old.update(START + 120, B, true);
        assert_eq!(idle.update(START + 180, ZERO, false).day, A.plus(B));

        let lock = File::options()
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()?;
        let back = idle.update(START + 60, ZERO, false);
        assert!(!back.persistent);
        assert_eq!(back.day, A);
        drop(lock);
        assert!(idle.update(START + 180, ZERO, false).persistent);
        let restored = open(START + 180).update(START + 180, ZERO, false);
        assert_eq!(restored.day, A);
        assert_eq!(restored.total, A.plus(B));

        // 两代同时回拨，旧代先完成清理又记入一笔。迟到的重试必须保留这笔。
        let lock = File::options()
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()?;
        assert!(!idle.update(START + 60, ZERO, false).persistent);
        drop(lock);
        old.update(START + 60, ZERO, false);
        old.update(START + 120, B, true);
        assert_eq!(idle.update(START + 180, ZERO, false).day, A.plus(B));

        // 另一代只补写了回拨前的读数，并没有清理未来桶；重试仍须清理。
        let lock = File::options()
            .write(true)
            .open(path.with_extension("lock"))?;
        lock.try_lock()?;
        assert!(!idle.update(START + 60, ZERO, false).persistent);
        drop(lock);
        old.update(START + 120, B, true);
        let restored = idle.update(START + 180, ZERO, false);
        assert_eq!(restored.day, A);
        assert_eq!(restored.total, A.plus(B).plus(B).plus(B));
        fs::remove_dir_all(dir)
    }

    #[test]
    fn late_flush_preserves_the_newer_minute_and_the_original_sample_time() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("Island traffic late {}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("traffic.bin");
        let open = |now| Traffic::load(Some(path.clone()), now);
        let mut old = open(START);
        old.update(START, A, false);
        open(START + 60).update(START + 60, B, true);
        assert!(old.update(START + 59, ZERO, true).persistent);
        let mut resumed = open(START + 60);
        assert_eq!(resumed.update(START + 60, ZERO, false).day, A.plus(B));
        // 24 小时后只应过期前一分钟的 A。
        assert_eq!(resumed.update(START + 86_400, ZERO, false).day, B);
        fs::remove_dir_all(dir)
    }

    #[test]
    fn dirty_minutes_and_unload_survive_restart_and_failed_replacement() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("Island traffic {}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.join("traffic.bin");
        let open = |now| Traffic::load(Some(path.clone()), now);
        let mut traffic = open(START);
        traffic.update(START, ZERO, true);
        assert!(dir.read_dir()?.next().is_none());
        traffic.update(START + 1, A, false);
        traffic.update(START + 59, B, false);
        assert!(!path.exists());
        assert!(traffic.update(START + 60, ZERO, false).persistent);
        let saved = fs::read(&path)?;
        let restored = open(START + 61).update(START + 61, ZERO, false);
        assert_eq!(restored.since, START);
        assert_eq!(restored.total, A.plus(B));
        assert_eq!(restored.day, restored.total);

        // 临时文件受阻，旧记录仍可读；新流量与失败的增量在下一分钟只合并一次。
        let tmp = path.with_extension("tmp");
        fs::create_dir(&tmp)?;
        let failed = traffic.update(START + 62, A, true);
        assert!(!failed.persistent);
        assert_eq!(failed.total, restored.total.plus(A));
        assert_eq!(fs::read(&path)?, saved);
        fs::remove_dir(tmp)?;
        assert!(!traffic.update(START + 63, B, false).persistent);
        assert!(traffic.update(START + 120, ZERO, false).persistent);
        traffic.update(START + 121, B, false);
        assert!(traffic.update(START + 121, ZERO, true).persistent);
        let now = START + 86_460;
        let after = open(now).update(now, ZERO, false);
        assert_eq!(
            after.total,
            Bytes {
                sent: 27,
                received: 43
            }
        );
        assert_eq!(after.day, B);
        assert_eq!(after.hours[0], B);

        // 未知版本不得按旧格式覆盖。文件恢复可读后，离线采样也能取回原累计。
        let future = (VERSION + 1).to_le_bytes();
        fs::write(&path, future)?;
        let mut offline = open(now);
        assert!(!offline.update(now, ZERO, false).persistent);
        assert!(!open(now).update(now, A, true).persistent);
        assert_eq!(fs::read(&path)?, future);
        fs::write(&path, &saved)?;
        let reloaded = offline.update(now + 60, ZERO, false);
        assert!(reloaded.persistent);
        assert_eq!(reloaded.total, restored.total);

        // 累计小于分钟桶之和的记录无效。零增量不修写，收到有效增量后再重建。
        let mut corrupt = saved;
        corrupt[32..40].fill(0);
        fs::write(&path, &corrupt)?;
        let mut recovered = open(now);
        assert!(!recovered.update(now, ZERO, true).persistent);
        assert_eq!(fs::read(&path)?, corrupt);
        assert!(recovered.update(now, A, true).persistent);
        assert_eq!(open(now).update(now, ZERO, false).total, A);
        fs::remove_dir_all(dir)
    }
}
