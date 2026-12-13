use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_DIR_NOT_EMPTY, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    WIN32_ERROR,
};

pub struct TempDir {
    pub dir: PathBuf,
}

impl TempDir {
    pub fn in_temp(prefix: &str) -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("{prefix} {}-{id}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(e) = transient(|| fs::remove_dir_all(&self.dir)) {
            // 测试失败时 VM 可能仍占用 DLL，保留首个断言错误。
            assert!(thread::panicking(), "清理 {} 失败：{e}", self.dir.display());
        }
    }
}

// 链接器或扫描程序释放文件句柄不一定产生目录事件，只对短暂占用限时重试。
pub fn transient<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + Duration::from_millis(500);
    let mut delay = Duration::from_millis(10);
    loop {
        let error = match operation() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        let locked = error.raw_os_error().is_some_and(|code| {
            matches!(
                WIN32_ERROR(code as u32),
                ERROR_LOCK_VIOLATION
                    | ERROR_SHARING_VIOLATION
                    | ERROR_ACCESS_DENIED
                    | ERROR_DIR_NOT_EMPTY
            )
        });
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || !(locked || error.kind() == io::ErrorKind::WouldBlock) {
            return Err(error);
        }
        thread::sleep(delay.min(left));
        delay = (delay * 2).min(Duration::from_millis(80));
    }
}
