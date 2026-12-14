use windows::{
    Win32::{
        Foundation::HWND,
        Globalization::{
            U_ZERO_ERROR, UBRK_CHARACTER, UBRK_SENTENCE, UBRK_WORD, ubrk_close, ubrk_open,
            ubrk_preceding,
        },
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
                TextPatternRangeEndpoint_Start as START, TextUnit_Character,
                UIA_IsPasswordPropertyId, UIA_TextPatternId,
            },
            WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
        },
    },
    core::{BSTR, Result, s},
};

const CHUNK: usize = 4096;
pub const UNAVAILABLE: &str = "unavailable";
pub type Reply = std::result::Result<(String, Option<u64>), &'static str>;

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
    cursor: Option<(u64, IUIAutomationTextRange)>,
    next: Option<(u64, IUIAutomationTextRange)>,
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
                cursor: None,
                next: None,
            })
        }
    }

    pub fn same(&self, uia: &IUIAutomation2, now: &Self) -> bool {
        // SAFETY: 只比较同一 MTA 的控件和两端位置。不同代理对象也可能指向同一选区。
        unsafe {
            self.window == now.window
                && uia
                    .CompareElements(&self.element, &now.element)
                    .is_ok_and(|v| v.as_bool())
                && self.range.CompareEndpoints(START, &now.range, START) == Ok(0)
                && self.range.CompareEndpoints(END, &now.range, END) == Ok(0)
        }
    }

    fn matches(&self, uia: &IUIAutomation2) -> Option<IUIAutomationTextRange> {
        let now = Self::detect(uia, self.window)?;
        // SAFETY: 跨进程比较期间也可能切走前台。
        (self.same(uia, &now) && unsafe { GetForegroundWindow() } == self.window)
            .then_some(now.range)
    }

    pub fn read(
        &mut self,
        uia: &IUIAutomation2,
        id: u64,
        resume: Option<u64>,
        authorized: impl Fn() -> bool,
    ) -> Reply {
        let range = self.matches(uia).ok_or(UNAVAILABLE)?;
        // 未领取或超时的结果不能推进游标，下一次请求携带的游标才代表已确认的位置。
        if self
            .next
            .as_ref()
            .is_some_and(|(key, _)| Some(*key) == resume)
        {
            self.cursor = self.next.take();
        }
        let previous = match (resume, &self.cursor) {
            (None, _) => None,
            (Some(key), Some((current, range))) if key == *current => Some(range),
            _ => return Err(UNAVAILABLE),
        };
        let (text, cursor) = read_chunk(&range, previous, authorized).ok_or(UNAVAILABLE)?;
        self.matches(uia).ok_or(UNAVAILABLE)?;
        self.next = cursor.map(|range| (id, range));
        Ok((text, self.next.as_ref().map(|(key, _)| *key)))
    }
}

fn boundary(data: &[u16]) -> Option<usize> {
    if data.len() <= CHUNK {
        return Some(data.len());
    }
    // 优先选后半段的段落、句子和词边界，不为很短的开头单发一次请求。
    if let Some(end) = (CHUNK / 2..=CHUNK).rev().find(|&i| match data[i - 1] {
        0x0d => data[i] != 0x0a,
        0x0a | 0x2028 | 0x2029 => true,
        _ => false,
    }) {
        return Some(end);
    }
    for kind in [UBRK_SENTENCE, UBRK_WORD, UBRK_CHARACTER] {
        let mut status = U_ZERO_ERROR;
        // SAFETY: 系统 ICU 按 UTF-16 码元定位，迭代器在输入缓冲区释放前关闭。
        let end = unsafe {
            let it = ubrk_open(kind, s!(""), data.as_ptr(), data.len() as i32, &mut status);
            if it.is_null() {
                return None;
            }
            if status.0 > 0 {
                ubrk_close(it);
                return None;
            }
            let pos = ubrk_preceding(it, CHUNK as i32 + 1);
            ubrk_close(it);
            usize::try_from(pos).ok()?
        };
        if end >= CHUNK / 2 || (kind == UBRK_CHARACTER && end > 0) {
            return Some(end);
        }
    }
    // shortcut: 单个字素大于整块时仅保证标量完整，服务允许超大单次请求时再扩块。
    Some(CHUNK - usize::from((0xd800..=0xdbff).contains(&data[CHUNK - 1])))
}

fn read_chunk(
    range: &IUIAutomationTextRange,
    previous: Option<&IUIAutomationTextRange>,
    authorized: impl Fn() -> bool,
) -> Option<(String, Option<IUIAutomationTextRange>)> {
    // SAFETY: 只移动同一 MTA 上的范围副本，检查续读端点仍在原选区内部，不改变用户选区。
    unsafe {
        let rest = if let Some(prev) = previous {
            let rest = range.Clone().ok()?;
            if prev.CompareEndpoints(END, range, START).ok()? <= 0
                || prev.CompareEndpoints(END, range, END).ok()? >= 0
            {
                return None;
            }
            rest.MoveEndpointByRange(START, prev, END).ok()?;
            if rest.CompareEndpoints(START, prev, END).ok()? != 0
                || rest.CompareEndpoints(END, range, END).ok()? != 0
            {
                return None;
            }
            rest
        } else {
            // 首段只增加 COM 引用，不要求只读控件也支持 Clone。
            range.clone()
        };
        let data = checked_text(&rest, &authorized)?;
        verify_chunk(&rest, &data, authorized)
    }
}

fn checked_text(range: &IUIAutomationTextRange, authorized: &impl Fn() -> bool) -> Option<BSTR> {
    // SAFETY: 端点比较可能跨进程，每次取词紧邻检查密码属性和本次授权。
    unsafe {
        if !cleartext(&range.GetEnclosingElement().ok()?) || !authorized() {
            return None;
        }
        range.GetText((CHUNK + 64) as i32).ok()
    }
}

fn verify_chunk(
    rest: &IUIAutomationTextRange,
    data: &[u16],
    authorized: impl Fn() -> bool,
) -> Option<(String, Option<IUIAutomationTextRange>)> {
    let end = boundary(data)?;
    let part = data.get(..end)?;
    if part.is_empty() || part.contains(&0) || !authorized() {
        return None;
    }
    let text = String::from_utf16(part).ok()?;
    // SAFETY: 查找结果可能位于同一段文字的另一次出现，先比较端点再使用。
    unsafe {
        let last = end == data.len();
        if let Ok(found) = rest.FindText(&BSTR::from_wide(part), false, false)
            && found.CompareEndpoints(START, rest, START) == Ok(0)
            && let Ok(order) = found.CompareEndpoints(END, rest, END)
        {
            if last && order == 0 {
                return Some((text, None));
            }
            if order < 0
                && found.CompareEndpoints(END, rest, START).ok()? > 0
                && &*checked_text(&found, &authorized)? == part
            {
                // 短返回却只覆盖真前缀，说明控件截断了 GetText。
                return (!last).then_some((text, Some(found)));
            }
        }
        if last {
            return covers_end(rest, part, authorized).then_some((text, None));
        }
        Some((text, Some(locate_prefix(rest, part, authorized)?)))
    }
}

fn locate_prefix(
    rest: &IUIAutomationTextRange,
    part: &[u16],
    authorized: impl Fn() -> bool,
) -> Option<IUIAutomationTextRange> {
    // 跨格式时 FindText 可能失配。Character 并非总是 UTF-16 码元，先试等长，再二分定位。
    let (mut low, mut high) = (1, part.len() as i32);
    let mut count = high;
    // SAFETY: 只移动副本，越过原终点的候选范围绝不取词。
    unsafe {
        let prefix = rest.Clone().ok()?;
        while low <= high && authorized() {
            prefix.MoveEndpointByRange(END, rest, START).ok()?;
            prefix
                .MoveEndpointByUnit(END, TextUnit_Character, count)
                .ok()?;
            if prefix.CompareEndpoints(START, rest, START).ok()? != 0
                || prefix.CompareEndpoints(END, rest, START).ok()? <= 0
            {
                return None;
            }
            if prefix.CompareEndpoints(END, rest, END).ok()? < 0 {
                let actual = checked_text(&prefix, &authorized)?;
                if &*actual == part {
                    return Some(prefix);
                }
                if actual.len() < part.len() {
                    low = count + 1;
                    count = (low + high) / 2;
                    continue;
                }
            }
            high = count - 1;
            count = (low + high) / 2;
        }
    }
    None
}

fn covers_end(rest: &IUIAutomationTextRange, data: &[u16], authorized: impl Fn() -> bool) -> bool {
    // SAFETY: 拆出最后一个 UIA 单元，要求两段精确拼回原文，防止组合字或跨行选区被截断。
    unsafe {
        let (Ok(prefix), Ok(tail)) = (rest.Clone(), rest.Clone()) else {
            return false;
        };
        prefix.MoveEndpointByUnit(END, TextUnit_Character, -1) == Ok(-1)
            && prefix.CompareEndpoints(START, rest, START) == Ok(0)
            && prefix
                .CompareEndpoints(END, rest, START)
                .is_ok_and(|v| v > 0)
            && prefix.CompareEndpoints(END, rest, END).is_ok_and(|v| v < 0)
            && tail.MoveEndpointByRange(START, &prefix, END).is_ok()
            && tail.CompareEndpoints(START, &prefix, END) == Ok(0)
            && tail.CompareEndpoints(END, rest, END) == Ok(0)
            && checked_text(&prefix, &authorized).is_some_and(|p| {
                !p.is_empty()
                    && p.len() < data.len()
                    && data.starts_with(&p)
                    && checked_text(&tail, &authorized).is_some_and(|s| *s == data[p.len()..])
            })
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
            core::{PCWSTR, w},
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
                let plain = edit((ES_MULTILINE | ES_AUTOHSCROLL | ES_AUTOVSCROLL) as u32);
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
            assert!(verify_chunk(&range, &range.GetText(2).unwrap(), || true).is_none());
            let snapshot = || Selection {
                window: plain,
                element: field.clone(),
                range: single_range(&field).unwrap(),
                cursor: None,
                next: None,
            };
            let original = snapshot();
            select(1, 4);
            assert!(original.same(&uia, &snapshot()));
            for (a, b) in [(1, 5), (2, 4), (3, 5)] {
                select(a, b);
                assert!(!original.same(&uia, &snapshot()));
            }
            // 模拟跨格式时查找失败，仍需拒绝截断和授权已撤销的正文。
            select(1, 4);
            let data = range.GetText(8).unwrap();
            assert!(covers_end(&range, &data, || true));
            assert!(!covers_end(&range, &data[..2], || true));
            assert!(!covers_end(&range, &data, || false));
            select(1, 2);
            let single = single_range(&field).unwrap();
            assert!(!covers_end(&single, &single.GetText(8).unwrap(), || true));
            assert_eq!(read_chunk(&single, None, || true).unwrap().0, "i");
            SetWindowTextW(plain, w!("Ae\u{301}")).unwrap();
            select(0, 3);
            let combined = single_range(&field).unwrap();
            let data = combined.GetText(8).unwrap();
            assert!(!covers_end(&combined, &data[..2], || true));
            assert!(covers_end(&combined, &data, || true));
            let oversized = "a".to_owned() + &"\u{301}".repeat(CHUNK + 32);
            for text in [
                "字".repeat(501),
                "🪐".repeat(501),
                "第一行\r\n第二行 👨‍👩‍👧‍👧".into(),
                "🪐e\u{301}".repeat(1700),
                "x".repeat(CHUNK - 1) + "🪐" + &"y".repeat(CHUNK * 2),
                "x".repeat(CHUNK - 1) + "e\u{301}" + &"z".repeat(CHUNK),
                "x".repeat(CHUNK - 1) + "👨‍👩‍👧‍👧" + &"z".repeat(CHUNK),
                "x".repeat(CHUNK - 1) + "\r\n" + &"下一行\r\n".repeat(1200),
                " ".repeat(CHUNK + 32) + "尾巴",
                oversized.clone(),
            ] {
                let framed: Vec<u16> = format!("前缀{text}后缀\0").encode_utf16().collect();
                SetWindowTextW(plain, PCWSTR(framed.as_ptr())).unwrap();
                select(2, (framed.len() - 3) as isize);
                let whole = single_range(&field).unwrap();
                assert!(read_chunk(&whole, None, || false).is_none());
                let data = whole.GetText((CHUNK + 64) as i32).unwrap();
                if data.len() > CHUNK && text != oversized {
                    let part = &data[..boundary(&data).unwrap()];
                    let prefix = locate_prefix(&whole, part, || true).unwrap();
                    assert_eq!(&*checked_text(&prefix, &|| true).unwrap(), part);
                }
                let mut cursor = None;
                let mut result = String::new();
                loop {
                    let (part, next) = read_chunk(&whole, cursor.as_ref(), || true).unwrap();
                    assert!(part.encode_utf16().count() <= CHUNK);
                    if cursor.is_some() {
                        let retry = read_chunk(&whole, cursor.as_ref(), || true).unwrap();
                        assert_eq!(part, retry.0);
                    }
                    if text != oversized {
                        assert!(!part.starts_with(['\u{301}', '\n']) && !part.ends_with('\r'));
                    }
                    result.push_str(&part);
                    assert!(text.starts_with(&result) && !part.is_empty());
                    if next.is_none() {
                        break;
                    }
                    cursor = next;
                }
                assert_eq!(result, text);
                assert!(
                    whole
                        .Compare(&single_range(&field).unwrap())
                        .unwrap()
                        .as_bool()
                );
            }
            PostMessageW(Some(plain), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        ui.join().unwrap();
    }

    #[test]
    fn chunk_boundary_prefers_paragraph_sentence_word_then_grapheme() {
        let cut = |text: String| boundary(&text.encode_utf16().collect::<Vec<_>>()).unwrap();
        let start = "x".repeat(3000);
        assert_eq!(cut(start.clone() + "\r\n" + &"句子。".repeat(500)), 3002);
        assert_eq!(cut(start.clone() + "。" + &"中文".repeat(700)), 3001);
        assert_eq!(cut(start.clone() + " " + &"a".repeat(1200)), 3001);
        for grapheme in ["e\u{301}", "🪐", "👨‍👩‍👧‍👧", "\r\n"] {
            assert_eq!(cut("x".repeat(CHUNK - 1) + grapheme + "b"), CHUNK - 1);
        }
        assert_eq!(cut("a".to_owned() + &"\u{301}".repeat(5000)), CHUNK);
        let long = "a".to_owned() + &"\u{301}".repeat(CHUNK - 2);
        assert_eq!(cut(long + "\u{1d165}\u{301}"), CHUNK - 1);
    }
}
