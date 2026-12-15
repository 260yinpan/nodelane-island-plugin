#[path = "../common/files.rs"]
mod files;
pub use files::Files as Fixture;
use island_core::activity::HostCommand;
use island_script::PluginHost;
use std::{
    fs,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::Duration,
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
};

pub(super) struct Gate(OwnedHandle);

impl Gate {
    pub(super) fn new() -> Self {
        // SAFETY: CreateEventW returns a new owned, unnamed auto-reset event.
        Self(unsafe {
            OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None).unwrap().0)
        })
    }

    pub(super) fn raw(&self) -> usize {
        self.0.as_raw_handle() as usize
    }

    pub(super) fn open(&self) {
        // SAFETY: The fixture keeps this event alive until both sides are done.
        unsafe { SetEvent(HANDLE(self.0.as_raw_handle())) }.unwrap();
    }

    pub(super) fn wait(&self) {
        // SAFETY: This event remains owned by self for the entire bounded wait.
        let result = unsafe { WaitForSingleObject(HANDLE(self.0.as_raw_handle()), 5000) };
        assert_eq!(result, WAIT_OBJECT_0);
    }
}

impl Fixture {
    pub fn new() -> Self {
        // LuaJIT 的 dofile 和 io.open 使用窄字符路径，特殊路径由影子目录联测覆盖。
        Self::with_plugins("Island runtime")
    }

    pub fn install_with_http(&self, id: &str, mock: Option<&str>) {
        let mut entry = fs::read_to_string(format!("../../plugins/{id}.lua")).unwrap();
        if let Some(mock) = mock {
            // 保留入口首部的声明，首次 require 前替换宿主的 HTTP 加载器。
            let start = entry.find("]]").unwrap() + 2;
            let preload = format!("\npackage.preload['island.http'] = function()\n{mock}\nend\n");
            entry.insert_str(start, &preload);
        }
        fs::write(self.dir.join(format!("plugins/{id}.lua")), entry).unwrap();
    }

    pub fn start(&self) -> PluginHost {
        // SAFETY: The temporary directory contains only the test scripts and trusted SDK modules.
        unsafe { PluginHost::open(&self.dir) }.unwrap()
    }
}

pub fn next(host: &PluginHost) -> HostCommand {
    host.recv_timeout(Duration::from_secs(5))
        .expect("expected plugin output within five seconds")
}
