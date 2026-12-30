//! Windows' side of the desktop integration, in the place of MPRIS, the tray, logind and the
//! settings portal: the system's media controls (media keys, the volume flyout, the lock
//! screen), the notification-area icon, sleep, and the light/dark and animation settings.
//! One hidden window on one thread of its own receives all of it, and sleeps in between.

use super::{SysCmd, SysTx};
use crate::core::model::Art;
use crate::playback::NowPlaying;
use parking_lot::Mutex;
use std::sync::OnceLock;
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls, SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsButtonPressedEventArgs, SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::System::WinRT::{ISystemMediaTransportControlsInterop, RO_INIT_MULTITHREADED, RoInitialize};
use windows::Win32::UI::Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, SetCurrentProcessExplicitAppUserModelID, Shell_NotifyIconW, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, w};

static TX: OnceLock<SysTx> = OnceLock::new();
/// The hidden window (its handle, for other threads to post to).
static WINDOW: OnceLock<isize> = OnceLock::new();
/// What the icon's tip and menu say: the song, and whether it plays.
static SHOWN: Mutex<(String, bool)> = Mutex::new((String::new(), false));

/// Liquify's window is the one in front, the taskbar aside. (A click on its icon puts the
/// taskbar in front first: none of Liquify's windows had the focus by then, and a click never
/// hid it.)
pub fn in_front() -> bool {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    unsafe {
        let mut next = GetTopWindow(None);
        while let Ok(h) = next {
            let (mut pid, mut cloaked) = (0, 0u32);
            GetWindowThreadProcessId(h, Some(&mut pid));
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
            let ours = pid == std::process::id();
            let style = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
            // (Others kept in front, the taskbar's among them, don't count; Liquify may be, itself.)
            let helper = style.contains(WS_EX_TOOLWINDOW) || style.contains(WS_EX_NOACTIVATE) || (style.contains(WS_EX_TOPMOST) && !ours);
            if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && cloaked == 0 && !helper {
                return ours;
            }
            next = GetWindow(h, GW_HWNDNEXT);
        }
        false
    }
}

const TRAY: u32 = WM_APP + 1;
const REFRESH: u32 = WM_APP + 2;
const MENU: [(&str, SysCmd); 5] = [("Play", SysCmd::Toggle), ("Previous", SysCmd::Prev), ("Next", SysCmd::Next), ("Show / Hide Liquify", SysCmd::ShowHide), ("Quit", SysCmd::Quit)];

fn send(cmd: SysCmd) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(cmd);
    }
}

/// Before any window: Windows groups Liquify's windows and media controls under this name.
pub fn init() {
    let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(w!("Liquify")) };
}

/// Opens an address, a file or a folder with what Windows opens it with; joined, whether
/// something did. (On a thread of its own, set up for COM, which what opens it may need.)
pub fn open(target: &str) -> std::thread::JoinHandle<bool> {
    let target = HSTRING::from(target);
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        // (Its answer is a number above 32 when it worked.)
        let r = ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL).0 as isize;
        if r <= 32 {
            log::warn!("Windows couldn't open it (code {r})");
        }
        r > 32
    })
}

/// `Windows 11 24H2 (build 26100)`, for problem reports.
pub fn version() -> String {
    let read = |name: PCWSTR| {
        let mut b = [0u16; 64];
        let mut size = size_of_val(&b) as u32;
        let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"), name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr().cast()), Some(&mut size)) };
        if r.is_err() { String::new() } else { String::from_utf16_lossy(&b).trim_end_matches('\0').to_string() }
    };
    let build = read(w!("CurrentBuild"));
    // (Windows 11 still calls itself 10 there.)
    let name = if build.parse::<u32>().is_ok_and(|b| b >= 22000) { "Windows 11" } else { "Windows 10" };
    format!("{name} {} (build {build})", read(w!("DisplayVersion")))
}

/// What web pages open in, by the name it gave Windows (`FirefoxURL-…`, `ChromeHTML`).
pub fn default_browser() -> Option<String> {
    let mut b = [0u16; 128];
    let mut size = size_of_val(&b) as u32;
    let key = w!("Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice");
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("ProgId"), RRF_RT_REG_SZ, None, Some(b.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
    Some(String::from_utf16_lossy(&b).trim_end_matches('\0').to_string())
}

/// Liquify couldn't start: why, in a message (there's no window of its own to say it in).
pub fn say_why(e: &anyhow::Error) {
    let why = format!("{e:#}");
    let text = if ["opengl", "gl context", "pixel format", "glutin", "wgl"].iter().any(|w| why.to_lowercase().contains(w)) {
        format!(
            "Liquify draws with OpenGL, and Windows has no graphics driver here that offers it.\n\nInstall the newest driver from the maker of your graphics card (Intel, AMD or NVIDIA), or \"OpenCL, OpenGL and Vulkan Compatibility Pack\" from the Microsoft Store. Then start Liquify again.\n\n({why})"
        )
    } else {
        format!("Liquify couldn't start.\n\n{why}\n\nMore about it is in {}.", crate::core::config::data_dir().join("liquify.log").display())
    };
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("Liquify"), MB_OK | MB_ICONERROR | MB_SETFOREGROUND) };
}

/// The memory Liquify uses (bytes).
pub fn memory() -> Option<usize> {
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut m, size_of::<PROCESS_MEMORY_COUNTERS>() as u32) }.ok()?;
    Some(m.WorkingSetSize)
}

/// (dark, animations off), as set in Windows.
pub fn preferences() -> (bool, bool) {
    let mut light = 0u32;
    let mut size = 4u32;
    let read = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"), w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some((&raw mut light).cast()), Some(&mut size))
    };
    let mut animate = BOOL(1);
    let _ = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut animate).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    (read.is_err() || light == 0, !animate.as_bool())
}

/// Starts it all; `np` is what plays.
pub fn spawn(tx: SysTx, mut np: tokio::sync::watch::Receiver<NowPlaying>) {
    let _ = TX.set(tx);
    let (ready, started) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new().name("liquify-shell".into()).spawn(move || {
        // SAFETY: a window made, served and left on this thread.
        match unsafe { window() } {
            Ok((hwnd, controls)) => {
                let _ = WINDOW.set(hwnd.0 as isize);
                let _ = ready.send(controls);
                let mut m = MSG::default();
                while unsafe { GetMessageW(&mut m, None, 0, 0) }.as_bool() {
                    unsafe { DispatchMessageW(&m) };
                }
            }
            Err(e) => log::warn!("Windows integration: {e}"),
        }
    });
    if let Err(e) = thread {
        return log::warn!("Windows integration: {e}");
    }
    tokio::spawn(async move {
        let Ok(controls) = started.await else { return };
        let mut last = NowPlaying::default();
        loop {
            let now = np.borrow_and_update().clone();
            if let Some(c) = &controls
                && let Err(e) = show(c, &last, &now)
            {
                log::debug!("media controls: {e}");
            }
            if (now.title != last.title || now.playing != last.playing) && let Some(w) = WINDOW.get() {
                *SHOWN.lock() = (if now.active() { format!("{} — {}", now.title, now.artist) } else { String::new() }, now.playing);
                let _ = unsafe { PostMessageW(Some(HWND(*w as _)), REFRESH, WPARAM(0), LPARAM(0)) };
            }
            last = now;
            if np.changed().await.is_err() {
                return;
            }
        }
    });
}

/// The icon goes with Liquify (Windows leaves it there otherwise until the pointer meets it).
pub fn cleanup() {
    if let Some(w) = WINDOW.get() {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon(HWND(*w as _))) }.ok().ok();
    }
}

unsafe fn window() -> windows::core::Result<(HWND, Option<SystemMediaTransportControls>)> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
        let module = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: module.into(), lpszClassName: w!("LiquifyShell"), ..Default::default() };
        RegisterClassW(&class);
        // (A top-level window, never shown: one for messages only gets no sleep and no
        // settings broadcasts, and no media controls.)
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("LiquifyShell"), w!("Liquify"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(module.into()), None)?;
        Shell_NotifyIconW(NIM_ADD, &icon(hwnd)).ok().ok();
        // (Not there on Windows' N editions or an old Windows 10: the rest works.)
        let controls = media_controls(hwnd).inspect_err(|e| log::info!("media controls unavailable: {e}")).ok();
        Ok((hwnd, controls))
    }
}

fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    let (song, _) = SHOWN.lock().clone();
    let mut d = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP, uCallbackMessage: TRAY, ..Default::default() };
    unsafe {
        // The program's own icon (build.rs), else Windows' generic one.
        let own = GetModuleHandleW(None).and_then(|m| LoadIconW(Some(m.into()), PCWSTR(1 as _)));
        d.hIcon = own.or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default();
    }
    let tip = if song.is_empty() { "Liquify".to_string() } else { song };
    for (to, from) in d.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *to = from;
    }
    d
}

extern "system" fn on_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Explorer started again (it crashed, or was updated): it lost every icon.
    static EXPLORER: OnceLock<u32> = OnceLock::new();
    let explorer = *EXPLORER.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
    match msg {
        TRAY => match lp.0 as u32 {
            WM_LBUTTONUP => send(SysCmd::ShowHide),
            WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { menu(hwnd) },
            _ => {}
        },
        REFRESH => unsafe { Shell_NotifyIconW(NIM_MODIFY, &icon(hwnd)) }.ok().ok().unwrap_or_default(),
        WM_POWERBROADCAST => match wp.0 as u32 {
            PBT_APMSUSPEND => send(SysCmd::Sleep(true)),
            PBT_APMRESUMEAUTOMATIC => send(SysCmd::Sleep(false)),
            _ => {}
        },
        WM_SETTINGCHANGE => {
            let _ = slint::invoke_from_event_loop(crate::ui::follow_windows_preferences);
        }
        m if m == explorer => unsafe { Shell_NotifyIconW(NIM_ADD, &icon(hwnd)) }.ok().ok().unwrap_or_default(),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(if msg == WM_POWERBROADCAST { 1 } else { 0 })
}

/// The icon's menu, at the pointer.
unsafe fn menu(hwnd: HWND) {
    let playing = SHOWN.lock().1;
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, (label, _)) in MENU.iter().enumerate() {
            if i >= 3 {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            }
            let label = if i == 0 && playing { "Pause" } else { label };
            let _ = AppendMenuW(menu, MF_STRING, i + 1, &HSTRING::from(label));
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // (In front, or the menu stays open when clicked away from.)
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
        if let Some((_, cmd)) = (picked.0 as usize).checked_sub(1).and_then(|i| MENU.get(i)) {
            send(cmd.clone());
        }
    }
}

fn media_controls(hwnd: HWND) -> windows::core::Result<SystemMediaTransportControls> {
    let interop: ISystemMediaTransportControlsInterop = windows::core::factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
    let c: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }?;
    c.SetIsEnabled(true)?;
    c.SetIsPlayEnabled(true)?;
    c.SetIsPauseEnabled(true)?;
    c.SetIsNextEnabled(true)?;
    c.SetIsPreviousEnabled(true)?;
    c.SetIsStopEnabled(true)?;
    c.ButtonPressed(&TypedEventHandler::new(|_, e: windows::core::Ref<'_, SystemMediaTransportControlsButtonPressedEventArgs>| {
        let Some(e) = e.as_ref() else { return Ok(()) };
        match e.Button()? {
            Button::Play => send(SysCmd::Play),
            Button::Pause => send(SysCmd::Pause),
            Button::Stop => send(SysCmd::Stop),
            Button::Next => send(SysCmd::Next),
            Button::Previous => send(SysCmd::Prev),
            _ => {}
        }
        Ok(())
    }))?;
    c.PlaybackPositionChangeRequested(&TypedEventHandler::new(|_, e: windows::core::Ref<'_, PlaybackPositionChangeRequestedEventArgs>| {
        if let Some(e) = e.as_ref() {
            send(SysCmd::SeekTo((e.RequestedPlaybackPosition()?.Duration / 10_000).max(0) as u64));
        }
        Ok(())
    }))?;
    Ok(c)
}

/// What plays, on the media controls: only what changed since `last`.
/// The cover of a song file, as Windows takes one.
fn cover(song: &str) -> Option<RandomAccessStreamReference> {
    let bytes = crate::core::library::artwork_for_path(std::path::Path::new(song))?;
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let to = DataWriter::CreateDataWriter(&stream).ok()?;
    to.WriteBytes(&bytes).and_then(|_| to.StoreAsync()).and_then(|o| o.join()).and_then(|_| to.DetachStream()).ok()?;
    RandomAccessStreamReference::CreateFromStream(&stream).ok()
}

fn show(c: &SystemMediaTransportControls, last: &NowPlaying, now: &NowPlaying) -> windows::core::Result<()> {
    if now.playing != last.playing || now.active() != last.active() {
        c.SetPlaybackStatus(if !now.active() { MediaPlaybackStatus::Closed } else if now.playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused })?;
    }
    if now.active() && (&now.title, &now.artist, &now.art) != (&last.title, &last.artist, &last.art) {
        let d = c.DisplayUpdater()?;
        d.SetType(MediaPlaybackType::Music)?;
        let m = d.MusicProperties()?;
        m.SetTitle(&HSTRING::from(&now.title))?;
        m.SetArtist(&HSTRING::from(&now.artist))?;
        m.SetAlbumTitle(&HSTRING::from(&now.album))?;
        let art = match &now.art {
            Art::Url(u) => Uri::CreateUri(&HSTRING::from(u)).and_then(|u| RandomAccessStreamReference::CreateFromUri(&u)).ok(),
            Art::File(f) => cover(f),
            Art::None => None,
        };
        d.SetThumbnail(art.as_ref())?; // (None: not the last song's)
        d.Update()?;
    }
    // (Windows moves the bar itself while it plays: told at a jump, a pause, a new song.)
    let (at, was) = (now.position_now() as i64, last.position_now() as i64);
    if now.duration_ms > 0 && (now.duration_ms != last.duration_ms || now.playing != last.playing || now.title != last.title || (at - was).abs() > 1500) {
        let t = SystemMediaTransportControlsTimelineProperties::new()?;
        let span = |ms: i64| TimeSpan { Duration: ms * 10_000 };
        t.SetStartTime(span(0))?;
        t.SetMinSeekTime(span(0))?;
        t.SetEndTime(span(now.duration_ms as i64))?;
        t.SetMaxSeekTime(span(now.duration_ms as i64))?;
        t.SetPosition(span(at))?;
        c.UpdateTimelineProperties(&t)?;
    }
    Ok(())
}
