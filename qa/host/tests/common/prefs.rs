use island_core::prefs::PrefsPage;
use island_script::{PrefsSession, PrefsUpdate};
use std::{os::windows::io::AsRawHandle, sync::Arc};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::WaitForSingleObject,
};

#[track_caller]
pub fn page(session: &PrefsSession) -> Arc<PrefsPage> {
    // SAFETY: 借用的会话在有界等待期间持有唤醒事件。
    let wake = unsafe { WaitForSingleObject(HANDLE(session.wake_handle().as_raw_handle()), 5000) };
    assert_eq!(wake, WAIT_OBJECT_0, "等待偏好页面超时");
    match session.try_take() {
        Some(PrefsUpdate::Page(page)) => page,
        other => panic!("等待偏好页面，收到 {other:?}"),
    }
}
