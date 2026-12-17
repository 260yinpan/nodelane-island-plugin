//! 移植自 ClearDesk v2.4.6（MIT，Copyright (c) 2026 visual-life）。
//! https://github.com/visual-life/ClearDesk/tree/v2.4.6/src
//! 对应 MusicAccessibility.cs、NetEaseMusic.cs 和 WindowPeek.PostClick。
use crate::media::Command;
use std::{
    ptr,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Gdi::{ClientToScreen, ScreenToClient},
        System::{
            Com::IDispatch,
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
            Variant::VARIANT,
        },
        UI::{
            Accessibility::{
                AccessibleChildren, AccessibleObjectFromWindow, IAccessible,
                ROLE_SYSTEM_BUTTONMENU, ROLE_SYSTEM_PUSHBUTTON, ROLE_SYSTEM_STATICTEXT,
                WindowFromAccessibleObject,
            },
            HiDpi::{
                DPI_AWARENESS_CONTEXT, GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::IsWindowEnabled,
            WindowsAndMessaging::{
                CWP_SKIPINVISIBLE, ChildWindowFromPointEx, EnumChildWindows, FindWindowExW,
                GetClientRect, GetWindowTextW, GetWindowThreadProcessId, IsChild, IsHungAppWindow,
                IsIconic, OBJID_CLIENT, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_LBUTTONDOWN,
                WM_LBUTTONUP, WM_MOUSEMOVE,
            },
        },
    },
    core::{BOOL, Interface, PWSTR, Type, w},
};

const SEEK_BAR: &str = "播放进度调节";

fn owns(window: HWND, pid: u32) -> bool {
    let mut owner = 0;
    // SAFETY: 不解引用窗口句柄，失效时系统返回 0。
    unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) != 0 && owner == pid }
}

fn document(window: HWND) -> Option<IAccessible> {
    let mut obj = ptr::null_mut();
    // SAFETY: 调用线程已初始化 COM。成功时接管指定 IID 的引用，不跨线程传递。
    unsafe {
        AccessibleObjectFromWindow(window, OBJID_CLIENT.0 as u32, &IAccessible::IID, &mut obj)
            .ok()?;
        IAccessible::from_abi(obj).ok()
    }
}

fn children(node: &IAccessible) -> Vec<IAccessible> {
    // SAFETY: 保留上游的子节点上限。只处理 CEF 返回的独立对象，VARIANT 析构释放枚举引用。
    unsafe {
        let count = node.accChildCount().unwrap_or(0).clamp(0, 250);
        if count == 0 {
            return Vec::new();
        }
        let mut raw = vec![VARIANT::default(); count as usize];
        let mut obtained = 0;
        if AccessibleChildren(node, 0, &mut raw, &mut obtained).is_err() {
            return Vec::new();
        }
        raw.iter()
            .take(obtained as usize)
            .filter_map(|v| IDispatch::try_from(v).ok()?.cast().ok())
            .collect()
    }
}

fn role(node: &IAccessible) -> Option<u32> {
    // SAFETY: CHILDID_SELF = 0，读取节点自身的角色。
    u32::try_from(&unsafe { node.get_accRole(&0.into()) }.ok()?).ok()
}

fn name(node: &IAccessible) -> String {
    // SAFETY: 仅查询目标进程控件自身的无障碍名称。
    unsafe { node.get_accName(&0.into()) }
        .unwrap_or_default()
        .to_string()
}

#[derive(Clone, Copy)]
struct Search {
    host: HWND,
    started: Instant,
    visited: usize,
}

impl Search {
    fn expired(&self) -> bool {
        self.visited > 1800 || self.started.elapsed() > Duration::from_millis(1100)
    }

    // MusicAccessibility.Walk：倒序找同时包含上一首、播放、下一首的同一组，跳过歌单里的播放按钮。
    fn walk(&mut self, node: &IAccessible, depth: usize) -> Option<Controls> {
        self.visited += 1;
        if depth > 12 || self.expired() {
            return None;
        }
        let mut groups = Vec::new();
        let (mut pre, mut play, mut next) = (None, None, None);
        for child in children(node) {
            if self.expired() {
                return None;
            }
            // 上游把未知角色当作容器继续查找，不因单个控件失效跳过整组。
            match role(&child).unwrap_or_default() {
                // 网易云 3.1.45 把播放按钮从普通按钮改成了菜单按钮。
                ROLE_SYSTEM_PUSHBUTTON | ROLE_SYSTEM_BUTTONMENU => match name(&child).as_str() {
                    "pre" => pre = Some(child),
                    "play" | "pause" => play = Some(child),
                    "next" => next = Some(child),
                    _ => {}
                },
                ROLE_SYSTEM_STATICTEXT => {}
                _ => groups.push(child),
            }
        }
        if let (Some(pre), Some(play), Some(next)) = (pre, play, next) {
            return Some(Controls {
                pre,
                play,
                next,
                group: node.clone(),
                search: *self,
            });
        }
        groups
            .iter()
            .rev()
            .find_map(|child| self.walk(child, depth + 1))
    }

    fn find_playback(&mut self, pid: u32) -> Option<Controls> {
        let host = self.host;
        if let Some(group) = document(host).and_then(|root| self.walk(&root, 0)) {
            return Some(group);
        }
        // CEF 可能只向子窗口公开文档，按上游顺序最多检查同一进程的 32 个子窗口。
        unsafe extern "system" fn collect(window: HWND, data: LPARAM) -> BOOL {
            // SAFETY: EnumChildWindows 在本线程同步回调，data 指向下方仍存活的独占变量。
            let (pid, windows) = unsafe { &mut *(data.0 as *mut (u32, Vec<HWND>)) };
            if owns(window, *pid) {
                windows.push(window);
            }
            (windows.len() < 32).into()
        }
        let mut data = (pid, Vec::<HWND>::new());
        // SAFETY: 回调期间 data 地址固定，调用结束后不保留指针。
        unsafe {
            let _ = EnumChildWindows(Some(host), Some(collect), LPARAM(&raw mut data as isize));
        }
        for window in data.1 {
            if self.expired() {
                break;
            }
            if let Some(group) = document(window).and_then(|root| self.walk(&root, 0)) {
                return Some(group);
            }
        }
        None
    }

    fn seek_bar(&mut self, region: &IAccessible, depth: u32) -> Option<IAccessible> {
        for child in children(region) {
            self.visited += 1;
            if self.expired() {
                return None;
            }
            // 只接受网易云的具名进度条，避免上游通用 Slider 规则误选音量。
            if name(&child) == SEEK_BAR {
                return Some(child);
            }
            if depth > 0
                && let Some(found) = self.seek_bar(&child, depth - 1)
            {
                return Some(found);
            }
        }
        None
    }
}

pub(super) fn window() -> Option<HWND> {
    // SAFETY: 托盘中的网易云主窗也可以通过窗口类名找到。
    unsafe { FindWindowExW(None, None, w!("OrpheusBrowserHost"), None).ok() }
}

pub(super) fn caption(pid: u32) -> Option<(String, String)> {
    let host = host(pid)?;
    let mut buf = [0; 512];
    // SAFETY: GetWindowTextW 最多写入 buf 容量。按 NetEaseMusic.ParseTitle 从最后一个分隔符切分。
    let len = unsafe { GetWindowTextW(host, &mut buf) } as usize;
    let text = String::from_utf16(&buf[..len]).ok()?;
    let (title, artist) = text.rsplit_once(" - ")?;
    let (title, artist) = (title.trim(), artist.trim());
    (!title.is_empty() && !artist.is_empty()).then(|| (title.into(), artist.into()))
}

pub(super) fn host(pid: u32) -> Option<HWND> {
    let host = window().filter(|&w| owns(w, pid))?;
    // SAFETY: 与 ClearDesk 一样限定 cloudmusic 进程。没有系统会话时不能仅凭日志或窗口类名认领播控。
    let mut path = [0; 1024];
    let mut len = path.len() as u32;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
    }
    let name = path[..len as usize].rsplit(|&c| c == b'\\' as u16).next()?;
    String::from_utf16_lossy(name)
        .eq_ignore_ascii_case(super::APP)
        .then_some(host)
}

pub(super) fn can_locate_bar(host: HWND) -> bool {
    // SAFETY: 最小化时 CEF 没有可靠的坐标，按钮的无障碍动作仍可用。
    unsafe {
        !IsIconic(host).as_bool()
            && IsWindowEnabled(host).as_bool()
            && !IsHungAppWindow(host).as_bool()
    }
}

// MusicAccessibility.CanInvoke：不可用或没有默认动作的按钮不得对外宣称可用。
fn can_invoke(button: &IAccessible) -> bool {
    // SAFETY: 所有操作都针对当前线程持有的按钮自身，状态的最低位为 STATE_SYSTEM_UNAVAILABLE。
    unsafe {
        button
            .get_accState(&0.into())
            .and_then(|state| u32::try_from(&state))
            .is_ok_and(|s| s & 1 == 0)
            && button
                .get_accDefaultAction(&0.into())
                .is_ok_and(|action| !action.is_empty())
    }
}

pub(super) struct Controls {
    search: Search,
    group: IAccessible,
    pre: IAccessible,
    play: IAccessible,
    next: IAccessible,
}

impl Controls {
    pub(super) fn find(host: HWND, pid: u32) -> Option<Self> {
        // SAFETY: 窗口归属已核对，模态或挂起期间只保留日志状态。
        if unsafe { IsHungAppWindow(host).as_bool() || !IsWindowEnabled(host).as_bool() } {
            return None;
        }
        Search {
            host,
            started: Instant::now(),
            visited: 0,
        }
        .find_playback(pid)
    }

    pub(super) fn button(&self, command: Command) -> Option<&IAccessible> {
        let button = match command {
            Command::Toggle => &self.play,
            Command::Next => &self.next,
            Command::Previous => &self.pre,
            _ => return None,
        };
        can_invoke(button).then_some(button)
    }

    pub(super) fn invoke(&self, pid: u32, command: Command, playing: bool) -> bool {
        let Some(button) = self.button(command) else {
            return false;
        };
        // NetEaseMusic.CommandAsync：只执行同一播控组的默认动作，不发送全局媒体键。
        if command == Command::Toggle && name(button) != if playing { "pause" } else { "play" } {
            return false;
        }
        // SAFETY: 投递前再次检查窗口归属，失败不重复切歌或切换播放状态。
        owns(self.search.host, pid) && unsafe { button.accDoDefaultAction(&0.into()).is_ok() }
    }

    // 能力探测只取命中结果；实际跳转要等调用方复核曲目和会话后，才能执行一次。
    pub(super) fn prepare_seek(mut self, pid: u32, ratio: f64) -> Option<impl FnOnce() -> bool> {
        // 与按钮查找共用同一轮遍历上限和超时。
        let host = self.search.host;
        if !can_locate_bar(host) {
            return None;
        }
        // NetEaseMusic.Find：在播控组及其上三级祖先中分别向下查找三层。
        // SAFETY: 仅查询本次查找持有的无障碍对象；控件失效即放弃。
        let bar = std::iter::successors(Some(self.group), |node| unsafe {
            node.accParent().ok()?.cast().ok()
        })
        .take(4)
        .find_map(|region| self.search.seek_bar(&region, 3))?;
        // SAFETY: 换算和发送鼠标消息都必须处于播放器的 DPI 上下文。
        let previous = unsafe { SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(host)) };
        if previous.0.is_null() {
            return None;
        }
        let dpi = Dpi(previous);
        let point = Bounds::read(&bar)?.point(ratio)?;
        let mut view = HWND::default();
        // SAFETY: 从具名进度条取得所属 CEF 视图，命中时另行核对进程和子窗。
        unsafe { WindowFromAccessibleObject(&bar, Some(&mut view)).ok()? };
        let hit_test = move || locate(host, pid, view, point);
        // CEF 首次命中可能只给出整页容器。沿用 WindowPeek.Wait 的间隔补查一次，绝不重发点击。
        let hit = hit_test().or_else(|| {
            std::thread::sleep(Duration::from_millis(60));
            hit_test()
        })?;
        Some(move || {
            let _dpi = dpi;
            // 复核期间窗口可能移动或出现弹层，只向仍命中原位置的子窗投递。
            hit_test() == Some(hit) && post_click(pid, hit)
        })
    }
}

struct Bounds {
    origin: POINT,
    width: i32,
    height: i32,
}

impl Bounds {
    fn read(node: &IAccessible) -> Option<Self> {
        let (mut p, mut w, mut h) = (POINT::default(), 0, 0);
        // SAFETY: 仅查询节点自身，拒绝无布局的控件。
        unsafe { node.accLocation(&mut p.x, &mut p.y, &mut w, &mut h, &0.into()) }.ok()?;
        (w > 4 && h > 0 && p.x > -10000).then_some(Self {
            origin: p,
            width: w,
            height: h,
        })
    }

    fn point(&self, ratio: f64) -> Option<POINT> {
        // MSAA 与 CEF 取整可相差一像素，首尾取条内最近的像素。
        let offset = (ratio * f64::from(self.width - 1)).round_ties_even() as i32;
        Some(POINT {
            x: self.origin.x.checked_add(offset.clamp(1, self.width - 2))?,
            y: self.origin.y.checked_add(self.height / 2)?,
        })
    }

    fn screen(&self, point: POINT, origin: POINT, width: i32, height: i32) -> Option<POINT> {
        // 分数缩放下 CEF 和 Win32 对边界的取整可能不同。允许两像素误差，
        // 从文档原点量距离，换算后以实际客户区原点定位；仍拒绝错位或非等比重排。
        let x = point.x.checked_sub(self.origin.x)?;
        let y = point.y.checked_sub(self.origin.y)?;
        let scale = f64::from(width) / f64::from(self.width);
        if origin.x.abs_diff(self.origin.x) > 2
            || origin.y.abs_diff(self.origin.y) > 2
            || !(0..self.width).contains(&x)
            || !(0..self.height).contains(&y)
            || width <= 4
            || height <= 0
            || (scale * f64::from(self.height) - f64::from(height)).abs() > 2.
        {
            return None;
        }
        let scaled = |v| (f64::from(v) * scale).round() as i32;
        Some(POINT {
            x: origin.x.checked_add(scaled(x))?,
            y: origin.y.checked_add(scaled(y))?,
        })
    }
}

// 移植时收紧投递边界：弹层或重排可能覆盖刚刚定位的进度条，实际命中仍须属于它。
fn hits_bar(window: HWND, point: POINT) -> Option<bool> {
    // SAFETY: 命中结果必须是 CEF 控件本身或它的子节点，拒绝空值和整数子项。
    unsafe {
        let hit = document(window)?.accHitTest(point.x, point.y).ok()?;
        let node: IAccessible = IDispatch::try_from(&hit).ok()?.cast().ok()?;
        Some(name(&node) == SEEK_BAR || name(&node.accParent().ok()?.cast().ok()?) == SEEK_BAR)
    }
}

struct Dpi(DPI_AWARENESS_CONTEXT);

impl Drop for Dpi {
    fn drop(&mut self) {
        // SAFETY: 不跨线程，无论命中失败、曲目变化还是发送完成，都恢复原来的 DPI。
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

// WindowPeek.PostClick：沿播放器自身的子窗逐级命中，不依赖桌面前台窗口或移动系统鼠标。
fn locate(host: HWND, pid: u32, view: HWND, point: POINT) -> Option<(HWND, LPARAM)> {
    let mut target = host;
    // SAFETY: 每层重新验证窗口归属和客户区，窗口销毁、换布局或遮挡到其他进程时拒绝投递。
    unsafe {
        if !can_locate_bar(host) || !owns(view, pid) || !IsChild(host, view).as_bool() {
            return None;
        }
        // 渲染子窗也可能保留旧尺寸。只对齐铺满主窗的 CEF 文档，MSAA 命中仍用原坐标。
        let doc = Bounds::read(&document(view)?)?;
        let mut origin = POINT::default();
        if !ClientToScreen(host, &mut origin).as_bool() {
            return None;
        }
        let mut rect = RECT::default();
        GetClientRect(host, &mut rect).ok()?;
        let screen = doc.screen(point, origin, rect.right, rect.bottom)?;
        for _ in 0..8 {
            let mut pt = screen;
            if !owns(target, pid) || !ScreenToClient(target, &mut pt).as_bool() {
                return None;
            }
            // 超出客户区时返回 NULL；返回自身才表示已命中最深子窗。
            let child = ChildWindowFromPointEx(target, pt, CWP_SKIPINVISIBLE);
            if child == target {
                if target == host
                    || !(0..=32767).contains(&pt.x)
                    || !(0..=32767).contains(&pt.y)
                    || hits_bar(target, point) != Some(true)
                {
                    return None;
                }
                let at = LPARAM(((pt.y << 16) | pt.x) as isize);
                return Some((target, at));
            }
            target = child;
        }
    }
    None
}

fn post_click(pid: u32, (target, at): (HWND, LPARAM)) -> bool {
    // SAFETY: 发送前逐次确认目标子窗仍属于同一进程。
    let send = |msg, keys| {
        if !owns(target, pid) {
            return false;
        }
        unsafe { SendMessageTimeoutW(target, msg, keys, at, SMTO_ABORTIFHUNG, 500, None).0 != 0 }
    };
    if !send(WM_MOUSEMOVE, WPARAM(0)) {
        return false;
    }
    // 即使按下超时也尝试在原窗口释放，避免留下拖动状态。
    let down = send(WM_LBUTTONDOWN, WPARAM(1));
    send(WM_LBUTTONUP, WPARAM(0)) && down
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_points_stay_in_the_bar_on_a_negative_origin_monitor() {
        let bar = Bounds {
            origin: POINT { x: -1500, y: -101 },
            width: 1001,
            height: 5,
        };
        for (ratio, x) in [(0., -1499), (0.2, -1300), (0.7, -800), (1., -501)] {
            assert_eq!(bar.point(ratio), Some(POINT { x, y: -99 }));
        }
    }

    #[test]
    fn cef_maps_the_accessible_viewport_to_window_pixels_after_a_scale_change() {
        let doc = Bounds {
            origin: POINT { x: 501, y: 102 },
            width: 705,
            height: 502,
        };
        let point = POINT { x: 853, y: 522 };
        assert_eq!(
            doc.screen(point, doc.origin, 1057, 752),
            Some(POINT { x: 1029, y: 732 })
        );
        assert_eq!(doc.screen(point, doc.origin, 705, 502), Some(point));
        assert_eq!(
            doc.screen(point, doc.origin, 1057, 502),
            None,
            "重排中不能错点"
        );
        assert_eq!(
            doc.screen(POINT { x: 500, y: 522 }, doc.origin, 705, 502),
            None
        );
    }

    #[test]
    fn fractional_dpi_rounding_keeps_the_seek_bar_aligned_to_the_client() {
        let doc = Bounds {
            origin: POINT { x: 733, y: 183 },
            width: 1587,
            height: 1128,
        };
        let point = POINT { x: 1526, y: 1188 };
        let origin = POINT { x: 734, y: 183 };
        assert_eq!(
            doc.screen(point, origin, 1586, 1128),
            Some(POINT { x: 1527, y: 1187 })
        );
        assert_eq!(
            doc.screen(point, POINT { x: 734, y: 190 }, 1586, 1128),
            None
        );
    }
}
