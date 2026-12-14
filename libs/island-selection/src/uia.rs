use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            Threading::GetCurrentProcessId,
            Variant::VT_BOOL,
        },
        UI::{
            Accessibility::{
                CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
                IUIAutomationTextRange, TextPatternRangeEndpoint_End as END,
                TextPatternRangeEndpoint_Start as START, UIA_IsPasswordPropertyId,
                UIA_TextPatternId,
            },
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    },
    core::Result,
};

const LIMIT: usize = 500;
pub const UNAVAILABLE: &str = "unavailable";
pub type Reply = std::result::Result<String, &'static str>;

pub struct Apartment;

impl Apartment {
    pub fn new() -> Result<Self> {
        // SAFETY: 仅在模块新建且不拥有窗口的工作线程上进入 MTA。
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 同一线程成功初始化过一次，所有 UIA 引用均已释放。
        unsafe { CoUninitialize() }
    }
}

pub fn automation() -> Result<IUIAutomation2> {
    // SAFETY: 本线程已初始化 COM。限制单次跨进程调用，避免目标窗口挂起时拖住卸载。
    unsafe {
        let uia: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        uia.SetConnectionTimeout(300)?;
        uia.SetTransactionTimeout(300)?;
        Ok(uia)
    }
}

fn cleartext(element: &IUIAutomationElement) -> bool {
    // SAFETY: 在绑定的 MTA 查询真实属性，禁止用默认 false 代替缺失的密码状态。
    let password = unsafe { element.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) };
    password.is_ok_and(|v| v.vt() == VT_BOOL && bool::try_from(&v) == Ok(false))
}

fn single_range(element: &IUIAutomationElement) -> Option<IUIAutomationTextRange> {
    if !cleartext(element) {
        return None;
    }
    // SAFETY: COM 代理均由当前 MTA 持有。先校验数组长度，再取唯一范围，检测时不读文本。
    unsafe {
        let pattern: IUIAutomationTextPattern =
            element.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;
        if range.CompareEndpoints(START, &range, END).ok()? >= 0
            || !cleartext(&range.GetEnclosingElement().ok()?)
        {
            return None;
        }
        Some(range)
    }
}

pub struct Selection {
    pub window: HWND,
    element: IUIAutomationElement,
    range: IUIAutomationTextRange,
}

impl Selection {
    pub fn detect(uia: &IUIAutomation2, window: HWND) -> Option<Self> {
        let mut pid = 0;
        // SAFETY: 只查询前台窗口标识和焦点，不解引用 HWND。系统写入本地进程号。
        unsafe {
            if window.is_invalid()
                || GetForegroundWindow() != window
                || GetWindowThreadProcessId(window, Some(&mut pid)) == 0
                || pid == GetCurrentProcessId()
            {
                return None;
            }
            let element = uia.GetFocusedElement().ok()?;
            if element.CurrentProcessId().ok()? as u32 != pid
                || !element.CurrentHasKeyboardFocus().ok()?.as_bool()
            {
                return None;
            }
            let range = single_range(&element)?;
            (GetForegroundWindow() == window).then_some(Self {
                window,
                element,
                range,
            })
        }
    }

    fn matches(&self, uia: &IUIAutomation2) -> Option<IUIAutomationTextRange> {
        let now = Self::detect(uia, self.window)?;
        // SAFETY: 两次检测使用同一 MTA 和 UIA 实例。控件或任一端点变化均拒绝读取。
        unsafe {
            if uia
                .CompareElements(&self.element, &now.element)
                .ok()?
                .as_bool()
                && self.range.Compare(&now.range).ok()?.as_bool()
                && GetForegroundWindow() == self.window
            {
                return Some(now.range);
            }
        }
        None
    }

    pub fn read(&self, uia: &IUIAutomation2, authorized: impl FnOnce() -> bool) -> Reply {
        let range = self.matches(uia).ok_or(UNAVAILABLE)?;
        if !authorized() {
            return Err(UNAVAILABLE);
        }
        // SAFETY: 已复核原选区，按每个 Unicode 标量最多两个 UTF-16 码元多取一位来检查超限。
        let data = unsafe { range.GetText((2 * LIMIT + 1) as i32) }.map_err(|_| UNAVAILABLE)?;
        self.matches(uia).ok_or(UNAVAILABLE)?;
        validate(&data)
    }
}

fn validate(data: &[u16]) -> Reply {
    if data.len() > 2 * LIMIT {
        return Err("too_long");
    }
    let text = String::from_utf16(data).map_err(|_| UNAVAILABLE)?;
    if text.chars().count() > LIMIT {
        Err("too_long")
    } else if text.trim().is_empty() || text.contains('\0') {
        Err(UNAVAILABLE)
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_control_rejects_password_and_degenerate_selection() {
        use std::{sync::mpsc, thread};
        use windows::{
            Win32::{
                Foundation::{LPARAM, WPARAM},
                UI::{Controls::EM_SETSEL, WindowsAndMessaging::*},
            },
            core::w,
        };
        let (send, receive) = mpsc::channel();
        let ui = thread::spawn(move || {
            // SAFETY: 仅创建并驱动本线程不可见的测试控件，不改动前台或剪贴板。
            unsafe {
                let edit = |style| {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("EDIT"),
                        w!("fixture"),
                        WS_POPUP | WINDOW_STYLE(style),
                        0,
                        0,
                        240,
                        30,
                        None,
                        None,
                        None,
                        None,
                    )
                    .unwrap()
                };
                let plain = edit(0);
                let masked = edit(ES_PASSWORD as u32);
                send.send((plain.0 as usize, masked.0 as usize)).unwrap();
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    if msg.message == WM_CLOSE {
                        break;
                    }
                    DispatchMessageW(&msg);
                }
                DestroyWindow(masked).unwrap();
                DestroyWindow(plain).unwrap();
            }
        });
        let (plain, masked) = receive.recv().unwrap();
        let plain = HWND(plain as _);
        let _apartment = Apartment::new().unwrap();
        let uia = automation().unwrap();
        // SAFETY: 只向测试线程持有的两个隐藏窗口发消息，界面线程在测试结束后才释放它们。
        unsafe {
            let field = uia.ElementFromHandle(plain).unwrap();
            assert!(cleartext(&field));
            assert!(!cleartext(
                &uia.ElementFromHandle(HWND(masked as _)).unwrap()
            ));
            let select = |first, last| {
                SendMessageW(plain, EM_SETSEL, Some(WPARAM(first)), Some(LPARAM(last)))
            };
            select(0, 0);
            assert!(single_range(&field).is_none());
            select(1, 4);
            let range = single_range(&field).unwrap();
            assert_eq!(range.GetText(8).unwrap().to_string(), "ixt");
            select(3, 5);
            assert!(
                !range
                    .Compare(&single_range(&field).unwrap())
                    .unwrap()
                    .as_bool()
            );
            PostMessageW(Some(plain), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        ui.join().unwrap();
    }

    #[test]
    fn validates_complete_unicode_without_truncating() {
        for input in ["", " \r\n", "first\0last"] {
            assert_eq!(
                validate(&input.encode_utf16().collect::<Vec<_>>()),
                Err(UNAVAILABLE)
            );
        }
        assert_eq!(validate(&[0xD800]), Err(UNAVAILABLE));
        for scalar in ["字", "🪐"] {
            let allowed = scalar.repeat(LIMIT);
            let mut units: Vec<_> = allowed.encode_utf16().collect();
            assert_eq!(validate(&units), Ok(allowed));
            units.push(b'x' as u16);
            assert_eq!(validate(&units), Err("too_long"));
        }
    }
}
