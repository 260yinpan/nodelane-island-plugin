use windows::{
    Win32::System::Performance::*,
    core::{Owned, PCWSTR},
};

#[derive(Default)]
pub struct Query {
    handle: Owned<PDH_HQUERY>,
    primed: bool,
    buffer: Vec<PDH_FMT_COUNTERVALUE_ITEM_W>,
}

pub type Counter = Option<PDH_HCOUNTER>;

impl Query {
    pub fn open() -> Self {
        let mut handle = PDH_HQUERY::default();
        let mut query = Self::default();
        // SAFETY: 只打开本机实时查询；Owned 关闭查询时一并释放所有计数器。
        unsafe {
            if PdhOpenQueryW(None, 0, &mut handle) == 0 {
                query.handle = Owned::new(handle);
            }
        }
        query
    }

    pub fn add(&self, enabled: bool, path: PCWSTR) -> Counter {
        if !enabled || self.handle.is_invalid() {
            return None;
        }
        let mut counter = PDH_HCOUNTER::default();
        // SAFETY: 所有路径都是以 NUL 结尾的英文常量，交给 PDH 本地化。
        (unsafe { PdhAddEnglishCounterW(*self.handle, path, 0, &mut counter) } == 0)
            .then_some(counter)
    }

    pub fn collect(&mut self) -> bool {
        // SAFETY: 每次只采一帧。首帧或采集失败后先重建基线，绝不等待下一帧。
        let ok = !self.handle.is_invalid() && unsafe { PdhCollectQueryData(*self.handle) } == 0;
        std::mem::replace(&mut self.primed, ok) && ok
    }

    pub fn value(&self, counter: Counter) -> Option<f64> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: 计数器随查询存活；重置或消失的实例可能返回错误或无效 CStatus。
        if unsafe { PdhGetFormattedCounterValue(counter?, PDH_FMT_DOUBLE, None, &mut value) } != 0 {
            return None;
        }
        valid(value)
    }

    pub fn instances(&mut self, counter: Counter) -> impl Iterator<Item = (String, f64)> + '_ {
        let count = counter.map_or(0, |c| self.read_array(c));
        self.buffer[..count].iter().filter_map(|item| {
            let value = valid(item.FmtValue)?;
            // SAFETY: 成功返回的实例名指向同一缓冲区，下一次查询前复制。
            let name = unsafe { item.szName.to_string() }.ok()?;
            Some((name, value))
        })
    }

    fn read_array(&mut self, counter: PDH_HCOUNTER) -> usize {
        // 进程数变化时，非空缓冲区不足所返回的大小不可靠，必须从零询长。
        let mut count = 0;
        // SAFETY: 首次传空指针询长，第二次传入按条目对齐且包含名称空间的缓冲区。
        let mut read = |bytes: &mut u32, data| unsafe {
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, bytes, &mut count, data)
        };
        let mut bytes = 0;
        if read(&mut bytes, None) != PDH_MORE_DATA || bytes == 0 {
            return 0;
        }
        let len = (bytes as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
        if len > self.buffer.len() {
            self.buffer
                .resize(len, PDH_FMT_COUNTERVALUE_ITEM_W::default());
        }
        if read(&mut bytes, Some(self.buffer.as_mut_ptr())) != 0 {
            return 0;
        }
        (count as usize).min(len)
    }
}

fn valid(value: PDH_FMT_COUNTERVALUE) -> Option<f64> {
    if !matches!(value.CStatus, PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA) {
        return None;
    }
    // SAFETY: 两种读取均请求 PDH_FMT_DOUBLE。
    let n = unsafe { value.Anonymous.doubleValue };
    (n.is_finite() && n >= 0.).then_some(n)
}
