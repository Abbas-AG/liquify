//! Windows: the frame around Liquify's window. winit keeps a normal window's styles on this
//! undecorated one (snapping, Windows' animations and resizing at the edges come from them) and
//! says in WM_NCCALCSIZE that all of the window is the program's own. A filter on the window
//! changes what has to differ:
//!
//! - Intel's old OpenGL drivers (HD Graphics 4000 to 5200) don't look at the program's area:
//!   they put the picture where the STYLE says a title bar and a border leave it. It sat a
//!   title bar too low when maximized, with every click beside what it was meant for (issue 3).
//!   There the window goes without those styles ([`style`]), and gets them back while it's
//!   moved or resized, which Windows only does with them.
//! - The mini player goes without Windows' own buttons (window_glass.rs).
//! - Maximized, it leaves a hidden taskbar's edge free: covered, the taskbar never came up.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromRect, MonitorFromWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_LWIN, VK_RWIN};
use windows::Win32::UI::Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA, DefSubclassProc, SHAppBarMessage, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

/// The picture goes where the style says (see the top of this file).
static BY_STYLE: AtomicBool = AtomicBool::new(false);
/// The mini player is up.
static MINI: AtomicBool = AtomicBool::new(false);
/// Being moved or resized, or about to be.
static MOVING: AtomicBool = AtomicBool::new(false);

/// Windows' window menu and its buttons.
const BUTTONS: u32 = WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;

/// What Liquify's window has of the style winit gives it.
fn style(wanted: u32, by_style: bool, mini: bool, moving: bool) -> u32 {
    let mut s = wanted;
    if mini {
        s &= !BUTTONS;
    }
    if by_style {
        s &= !WS_CAPTION.0;
        if !moving {
            s &= !WS_THICKFRAME.0;
        }
    }
    s
}

/// The driver is one that places by style: Intel's up to 20.19.15 (seen on 9.17, 10.18 and
/// 20.19; HD Graphics 620's, 21 and later, is fine). `version` is GL_VERSION, "4.3.0 - Build 20.19.15.4531".
fn places_by_style(vendor: &str, version: &str) -> bool {
    let build = version.split("Build ").nth(1).and_then(|b| b.split('.').next()?.parse::<u32>().ok());
    vendor.contains("Intel") && build.is_some_and(|b| b <= 20)
}

/// The same drivers by their file, should one leave its build out of GL_VERSION.
fn old_intel_loaded() -> bool {
    ["ig4icd64.dll", "ig7icd64.dll", "ig75icd64.dll", "ig8icd64.dll"].iter().any(|n| {
        let name: Vec<u16> = n.encode_utf16().chain([0]).collect();
        unsafe { GetModuleHandleW(PCWSTR(name.as_ptr())) }.is_ok()
    })
}

fn hwnd(window: &winit::window::Window) -> Option<HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as _)),
        _ => None,
    }
}

/// Before the window's first frame, with its OpenGL driver known.
pub fn install(window: &winit::window::Window, vendor: &str, version: &str) {
    let Some(hwnd) = hwnd(window) else { return };
    // LIQUIFY_PLAIN_FRAME=1 or 0: decided by hand (tests, or a driver not known here).
    let by_style = match std::env::var("LIQUIFY_PLAIN_FRAME").as_deref() {
        Ok("1") => true,
        Ok("0") => false,
        _ => places_by_style(vendor, version) || old_intel_loaded(),
    };
    BY_STYLE.store(by_style, Relaxed);
    let _ = unsafe { SetWindowSubclass(hwnd, Some(filter), 1, 0) };
    if by_style {
        log::info!("this OpenGL driver places the picture by the window's style: the window goes without a frame");
        restyle(hwnd);
    }
    log::info!("window: {}", facts(hwnd));
}

/// To or from the mini player.
pub fn mini(hwnd: HWND, on: bool) {
    MINI.store(on, Relaxed);
    if !on {
        // (winit's own copy of the style still has them.)
        unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, GetWindowLongPtrW(hwnd, GWL_STYLE) | BUTTONS as isize) };
    }
    restyle(hwnd);
}

/// The style the window has now, put through the filter again.
fn restyle(hwnd: HWND) {
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_STYLE, GetWindowLongPtrW(hwnd, GWL_STYLE));
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// `hwnd`'s scale, style, place and program area, and its screen's: for the log.
fn facts(hwnd: HWND) -> String {
    let r = |r: RECT| format!("{},{} {}x{}", r.left, r.top, r.right - r.left, r.bottom - r.top);
    unsafe {
        let (mut window, mut client, mut at) = (RECT::default(), RECT::default(), POINT::default());
        let _ = (GetWindowRect(hwnd, &mut window), GetClientRect(hwnd, &mut client), ClientToScreen(hwnd, &mut at));
        client = RECT { left: at.x, top: at.y, right: at.x + client.right, bottom: at.y + client.bottom };
        let m = monitor(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST));
        let scale = GetDpiForWindow(hwnd) * 100 / 96;
        format!("{scale} %, window {}, inside {}, screen {}, without the taskbar {}, style {:x}", r(window), r(client), r(m.rcMonitor), r(m.rcWork), GetWindowLongPtrW(hwnd, GWL_STYLE))
    }
}

fn monitor(m: HMONITOR) -> MONITORINFO {
    let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(m, &mut i) };
    i
}

/// What a maximized window has of screen `m`: all but the taskbar, and all but a line at each
/// edge a hidden taskbar waits behind.
fn work_area(m: HMONITOR) -> RECT {
    let m = monitor(m);
    let mut area = m.rcWork;
    for edge in [ABE_LEFT, ABE_TOP, ABE_RIGHT, ABE_BOTTOM] {
        let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, uEdge: edge, rc: m.rcMonitor, ..Default::default() };
        if unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut d) } == 0 {
            continue;
        }
        match edge {
            ABE_LEFT => area.left += 1,
            ABE_TOP => area.top += 1,
            ABE_RIGHT => area.right -= 1,
            _ => area.bottom -= 1,
        }
    }
    area
}

/// The border back, for as long as MOVING lets it ([`style`]).
fn border(hwnd: HWND) {
    unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, GetWindowLongPtrW(hwnd, GWL_STYLE) | WS_THICKFRAME.0 as isize) };
}

unsafe extern "system" fn filter(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let by_style = BY_STYLE.load(Relaxed);
    let pass = || unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    match msg {
        WM_STYLECHANGING if wp.0 as i32 == GWL_STYLE.0 => {
            let change = unsafe { &mut *(lp.0 as *mut STYLESTRUCT) };
            change.styleNew = style(change.styleNew, by_style, MINI.load(Relaxed), MOVING.load(Relaxed));
            pass()
        }
        // (All of the screen the taskbar leaves, as winit has it, but for a hidden one's edge.)
        WM_NCCALCSIZE if wp.0 != 0 && unsafe { IsZoomed(hwnd) }.as_bool() => {
            let r = pass();
            unsafe { (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0] = work_area(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) };
            r
        }
        // Without a title bar Windows maximizes over the taskbar, and by more than the screen.
        WM_WINDOWPOSCHANGING if by_style && unsafe { IsZoomed(hwnd) }.as_bool() => {
            let to = unsafe { &mut *(lp.0 as *mut WINDOWPOS) };
            if !to.flags.contains(SWP_NOSIZE) {
                let r = RECT { left: to.x, top: to.y, right: to.x + to.cx, bottom: to.y + to.cy };
                let a = work_area(unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) });
                (to.x, to.y, to.cx, to.cy) = (a.left, a.top, a.right - a.left, a.bottom - a.top);
            }
            pass()
        }
        // Win+Left and Win+Right too are only for windows with a border: there while the key is
        // down (Windows may take the keyboard away before it's up).
        WM_KEYDOWN if by_style && matches!(VIRTUAL_KEY(wp.0 as u16), VK_LWIN | VK_RWIN) && !MOVING.swap(true, Relaxed) => {
            border(hwnd);
            pass()
        }
        WM_KEYUP | WM_KILLFOCUS if by_style && (msg == WM_KILLFOCUS || matches!(VIRTUAL_KEY(wp.0 as u16), VK_LWIN | VK_RWIN)) && MOVING.swap(false, Relaxed) => {
            restyle(hwnd);
            pass()
        }
        // A drag by the title bar or an edge, or the same from the window's menu: Windows moves
        // it inside this call, until the button is let go.
        WM_NCLBUTTONDOWN | WM_SYSCOMMAND if by_style && (msg == WM_NCLBUTTONDOWN || matches!((wp.0 & 0xfff0) as u32, SC_SIZE | SC_MOVE)) && !MOVING.swap(true, Relaxed) => {
            border(hwnd);
            let r = pass();
            MOVING.store(false, Relaxed);
            restyle(hwnd);
            r
        }
        // Another scale (a screen plugged in, a move to another one). A maximized window has the
        // same pixels after it, so nobody told Slint that they're another size in its own units:
        // it asked for the old one back, and the window wasn't maximized any more.
        WM_DPICHANGED if unsafe { IsZoomed(hwnd) }.as_bool() => {
            let r = pass();
            let mut has = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut has) };
            unsafe { SendMessageW(hwnd, WM_SIZE, Some(WPARAM(SIZE_MAXIMIZED as usize)), Some(LPARAM((has.bottom << 16 | has.right & 0xffff) as isize))) };
            r
        }
        // The taskbar changed. (Windows fits maximized windows to it, but not every time one
        // without a title bar.)
        WM_SETTINGCHANGE if by_style && wp.0 as u32 == SPI_SETWORKAREA.0 && unsafe { IsZoomed(hwnd) }.as_bool() => {
            let r = pass();
            let a = work_area(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) });
            let _ = unsafe { SetWindowPos(hwnd, None, a.left, a.top, a.right - a.left, a.bottom - a.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            r
        }
        WM_SIZE if wp.0 as u32 == SIZE_MAXIMIZED => {
            static ONCE: std::sync::Once = std::sync::Once::new();
            let r = pass();
            ONCE.call_once(|| log::info!("maximized: {}", facts(hwnd)));
            r
        }
        _ => pass(),
    }
}

/// A window of `size` (logical) in the middle of `work` at `scale`, no larger than it:
/// its size, and its top left corner (pixels).
fn fit(size: (f32, f32), work: RECT, scale: f32) -> ((f32, f32), (i32, i32)) {
    let (w, h) = ((work.right - work.left) as f32, (work.bottom - work.top) as f32);
    let size = (size.0.min((w / scale - 32.0).floor()), size.1.min((h / scale - 32.0).floor()));
    (size, (work.left + ((w - size.0 * scale) / 2.0) as i32, work.top + ((h - size.1 * scale) / 2.0) as i32))
}

/// Where a new window goes, all of it on the screen the pointer is on: Windows puts one
/// anywhere, and 1280 x 820 is more than a 1080p screen at 150 % has.
pub fn first_place(w: f32, h: f32) -> ((f32, f32), (i32, i32)) {
    unsafe {
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let m = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        fit((w, h), monitor(m).rcWork, x as f32 / 96.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intels_old_drivers_are_told_from_the_rest() {
        for (vendor, version, old) in [
            ("Intel", "4.3.0 - Build 20.19.15.4835", true),
            ("Intel", "OpenGL ES 3.0 - Build 10.18.10.4252", true),
            ("Intel", "3.1.0 - Build 9.17.10.4459", true),
            ("Intel", "4.6.0 - Build 27.20.100.9466", false),
            ("Intel", "4.6.0 - Build 31.0.101.5186", false),
            ("NVIDIA Corporation", "4.6.0 NVIDIA 560.94", false),
            ("ATI Technologies Inc.", "4.6.0 Compatibility Profile Context 20.10.27", false),
        ] {
            assert_eq!(places_by_style(vendor, version), old, "{vendor} {version}");
        }
    }

    #[test]
    fn the_style_is_the_windows_own_except_where_it_must_not_be() {
        let full = 0x16cf0000;
        assert_eq!(style(full, false, false, false), full);
        assert_eq!(style(full, false, true, false), full & !BUTTONS);
        // No title bar, no border: nothing for the driver to go by.
        assert_eq!(style(full, true, false, false) & (WS_CAPTION.0 | WS_THICKFRAME.0), 0);
        assert_eq!(style(full, true, false, true) & (WS_CAPTION.0 | WS_THICKFRAME.0), WS_THICKFRAME.0);
    }

    #[test]
    fn a_first_window_fits_its_screen() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1034 };
        let ((w, h), (x, y)) = fit((1280.0, 820.0), work, 1.5);
        assert!(x > 0 && y > 0 && x as f32 + w * 1.5 <= 1920.0 && y as f32 + h * 1.5 <= 1034.0, "{w}x{h} at {x},{y}");
        // Room enough: its own size, on a screen to the left too.
        let left = RECT { left: -2560, top: 0, right: 0, bottom: 1400 };
        assert_eq!(fit((1280.0, 820.0), left, 1.0), ((1280.0, 820.0), (-1920, 290)));
    }
}
