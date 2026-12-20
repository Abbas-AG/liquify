//! The desktop seen through the mini player, softly blurred: the system's compositor blurs
//! what's behind the window, in the player's own shape. A Wayland compositor that offers
//! ext-background-effect (KWin 6.8) or KWin's older blur is given the rounded shape itself; Windows gives its acrylic (11) or blur (10) to the whole
//! window, which is then the player's own size and corners. Elsewhere the glass is tinted
//! more instead.

/// A rounded rectangle in the window, in logical pixels: x, y, width, height, radius.
pub type Shape = (f64, f64, f64, f64, f64);

/// The rows of `shape`, for compositors that take a blur region as rectangles: its middle,
/// and a stair of one-pixel rows along each rounded corner.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn rows((x, y, w, h, r): Shape) -> Vec<(i32, i32, i32, i32)> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut out = vec![(x as i32, (y + r) as i32, w as i32, (h - 2.0 * r).ceil() as i32)];
    for i in 0..r.ceil() as i32 {
        let dy = r - i as f64 - 0.5;
        let inset = (r - (r * r - dy * dy).max(0.0).sqrt()).round() as i32;
        let width = w as i32 - 2 * inset;
        out.push((x as i32 + inset, y as i32 + i, width, 1));
        out.push((x as i32 + inset, (y + h) as i32 - 1 - i, width, 1));
    }
    out
}

/// A window shadow cut into the eight tiles KWin's shadow protocol takes (corners, then a
/// pixel of each edge it stretches), drawn around a window with corners of `radius`: a wide
/// soft shadow that falls a little below it, and a tight one at its edge. Nothing under the
/// window itself (it would show through translucent parts).
#[cfg(any(target_os = "linux", test))]
pub struct ShadowTiles {
    pub width: u32,
    /// ARGB, premultiplied, row by row.
    pub pixels: Vec<u32>,
    /// x, y, width, height in `pixels`: top left, top, top right, right, bottom right,
    /// bottom, bottom left, left.
    pub tiles: [[u32; 4]; 8],
    /// How far the shadow reaches past the window's left, top, right and bottom edges.
    pub offsets: [u32; 4],
}

#[cfg(any(target_os = "linux", test))]
impl ShadowTiles {
    // (blur sigma, how far below, strength) of each layer, in logical pixels.
    const LAYERS: [(f32, f32, f32); 2] = [(15.0, 9.0, 0.42), (2.5, 1.0, 0.24)];

    // shortcut: drawn at scale 1 (every screen here is at 100 %); a HiDPI screen gets a softer
    // shadow, upgrade by drawing at the output's scale if Liquify runs on one.
    pub fn new(radius: u32) -> Self {
        let r = radius as f32;
        let reach = |dy: f32| Self::LAYERS.iter().map(|&(s, y, _)| (3.0 * s + y * dy).ceil() as u32).max().unwrap_or(0);
        let (side, top, bottom) = (reach(0.0), reach(-1.0), reach(1.0));
        // A window just big enough for two corners and a pixel of straight edge between.
        let core = 2 * radius + 3;
        let (width, height) = (side + core + side, top + core + bottom);
        let rounded = |px: f32, py: f32, dy: f32| {
            let (cx, cy) = (side as f32 + core as f32 / 2.0, top as f32 + core as f32 / 2.0 + dy);
            let (qx, qy) = ((px - cx).abs() - (core as f32 / 2.0 - r), (py - cy).abs() - (core as f32 / 2.0 - r));
            (qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0)) - r
        };
        let pixels = (0..height)
            .flat_map(|y| (0..width).map(move |x| (x as f32 + 0.5, y as f32 + 0.5)))
            .map(|(px, py)| {
                let shade: f32 = Self::LAYERS.iter().map(|&(s, dy, a)| a * 0.5 * erfc(rounded(px, py, dy) / (s * std::f32::consts::SQRT_2))).sum();
                let outside = (rounded(px, py, 0.0) + 0.5).clamp(0.0, 1.0);
                ((shade.min(1.0) * outside * 255.0).round() as u32) << 24
            })
            .collect();
        let (mx, my) = (side + radius + 1, top + radius + 1);
        let tiles = [
            [0, 0, mx, my],
            [mx, 0, 1, top],
            [mx + 1, 0, width - mx - 1, my],
            [width - side, my, side, 1],
            [mx + 1, my + 1, width - mx - 1, height - my - 1],
            [mx, height - bottom, 1, bottom],
            [0, my + 1, mx, height - my - 1],
            [0, my, side, 1],
        ];
        Self { width, pixels, tiles, offsets: [side, top, side, bottom] }
    }
}

/// The complementary error function (Abramowitz & Stegun 7.1.26, within 1.5e-7).
#[cfg(any(target_os = "linux", test))]
fn erfc(x: f32) -> f32 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = t * (0.254_829_6 + t * (-0.284_496_74 + t * (1.421_413_7 + t * (-1.453_152_1 + t * 1.061_405_4))));
    let e = poly * (-z * z).exp();
    if x >= 0.0 { e } else { 2.0 - e }
}

/// KWin's shadow around the window (Some: its corner radius), or none. Elsewhere nothing:
/// Windows draws its own.
#[cfg(target_os = "linux")]
pub fn shadow(window: &winit::window::Window, radius: Option<f64>) {
    if let Err(e) = kwin::shadow(window, radius) {
        log::info!("no window shadow: {e}");
    }
}

/// Blur behind `shape` (Some), or no more (None). True when the system blurs.
#[cfg(target_os = "linux")]
pub fn set(window: &winit::window::Window, shape: Option<Shape>) -> bool {
    match kwin::set(window, shape) {
        Ok(on) => on,
        Err(e) => {
            log::info!("no blur behind the mini player: {e}");
            false
        }
    }
}

#[cfg(target_os = "linux")]
mod kwin {
    use super::Shape;
    use anyhow::{Result, anyhow};
    use std::sync::Mutex;
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_compositor::WlCompositor, wl_region::WlRegion, wl_registry::WlRegistry, wl_surface::WlSurface};
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::ext::background_effect::v1::client::{ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1};
    use wayland_client::protocol::{wl_buffer::WlBuffer, wl_shm::WlShm, wl_shm_pool::WlShmPool};
    use wayland_protocols_plasma::blur::client::{org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager};
    use wayland_protocols_plasma::shadow::client::{org_kde_kwin_shadow::OrgKdeKwinShadow, org_kde_kwin_shadow_manager::OrgKdeKwinShadowManager};
    use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

    struct S;
    impl Dispatch<WlRegistry, GlobalListContents> for S {
        fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
    }
    delegate_noop!(S: ignore WlCompositor);
    delegate_noop!(S: ignore WlRegion);
    delegate_noop!(S: ignore WlSurface);
    delegate_noop!(S: ignore OrgKdeKwinBlurManager);
    delegate_noop!(S: ignore OrgKdeKwinBlur);
    delegate_noop!(S: ignore ExtBackgroundEffectManagerV1);
    delegate_noop!(S: ignore ExtBackgroundEffectSurfaceV1);
    delegate_noop!(S: ignore WlShm);
    delegate_noop!(S: ignore WlShmPool);
    delegate_noop!(S: ignore WlBuffer);
    delegate_noop!(S: ignore OrgKdeKwinShadowManager);
    delegate_noop!(S: ignore OrgKdeKwinShadow);

    /// The standard background effect (KWin 6.8 and others), else KWin's older blur.
    enum Manager {
        Ext(ExtBackgroundEffectManagerV1),
        Kwin(OrgKdeKwinBlurManager),
    }

    /// What's set up once, on winit's connection.
    struct Kwin {
        conn: Connection,
        compositor: WlCompositor,
        manager: Option<Manager>,
        /// KWin's window shadows, and what draws one into memory it reads.
        shadows: Option<(OrgKdeKwinShadowManager, WlShm)>,
        /// The shadow set last, kept until the next replaces it (KWin reads its buffers).
        shadow: Option<(OrgKdeKwinShadow, WlShmPool, Vec<WlBuffer>)>,
        /// The background effect of the window's surface (one per surface, for good).
        effect: Option<(wayland_backend::client::ObjectId, ExtBackgroundEffectSurfaceV1)>,
        qh: QueueHandle<S>,
        _queue: wayland_client::EventQueue<S>,
    }
    static KWIN: Mutex<Option<Kwin>> = Mutex::new(None);

    /// Liquify's connection to the compositor (made once, on winit's), and the window's surface.
    fn surface(window: &winit::window::Window) -> Result<(std::sync::MutexGuard<'static, Option<Kwin>>, WlSurface)> {
        let (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(w)) = (window.display_handle()?.as_raw(), window.window_handle()?.as_raw()) else {
            return Err(anyhow!("not on Wayland"));
        };
        let mut g = KWIN.lock().map_err(|_| anyhow!("blur state"))?;
        if g.is_none() {
            // SAFETY: winit's own display, which outlives every window of Liquify's.
            let backend = unsafe { wayland_backend::client::Backend::from_foreign_display(d.display.as_ptr().cast()) };
            let conn = Connection::from_backend(backend);
            let (globals, queue) = registry_queue_init::<S>(&conn)?;
            let qh = queue.handle();
            let manager = match globals.bind::<ExtBackgroundEffectManagerV1, _, _>(&qh, 1..=1, ()) {
                Ok(m) => Some(Manager::Ext(m)),
                Err(_) => globals.bind::<OrgKdeKwinBlurManager, _, _>(&qh, 1..=1, ()).ok().map(Manager::Kwin),
            };
            let shadows = globals.bind::<OrgKdeKwinShadowManager, _, _>(&qh, 1..=2, ()).ok().zip(globals.bind::<WlShm, _, _>(&qh, 1..=1, ()).ok());
            let compositor = globals.bind::<WlCompositor, _, _>(&qh, 1..=4, ())?;
            *g = Some(Kwin { conn, compositor, manager, shadows, shadow: None, effect: None, qh, _queue: queue });
        }
        let k = g.as_mut().expect("set up above");
        // SAFETY: the window's own surface, alive while the window is.
        let id = unsafe { wayland_backend::client::ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast()) }?;
        let surface = WlSurface::from_id(&k.conn, id)?;
        Ok((g, surface))
    }

    pub fn set(window: &winit::window::Window, shape: Option<Shape>) -> Result<bool> {
        let (mut g, surface) = surface(window)?;
        let k = g.as_mut().expect("set up");
        let Some(manager) = &k.manager else { return Err(anyhow!("the compositor doesn't blur behind windows")) };
        let region = shape.map(|shape| {
            let region = k.compositor.create_region(&k.qh, ());
            for (x, y, w, h) in super::rows(shape) {
                region.add(x, y, w, h);
            }
            region
        });
        match manager {
            Manager::Ext(m) => {
                if k.effect.as_ref().is_none_or(|(id, _)| *id != surface.id()) {
                    k.effect = Some((surface.id(), m.get_background_effect(&surface, &k.qh, ())));
                }
                if let Some((_, effect)) = &k.effect {
                    effect.set_blur_region(region.as_ref());
                }
            }
            Manager::Kwin(m) => match &region {
                Some(region) => {
                    let blur = m.create(&surface, &k.qh, ());
                    blur.set_region(Some(region));
                    blur.commit();
                    blur.release();
                }
                None => m.unset(&surface),
            },
        }
        if let Some(region) = region {
            region.destroy();
        }
        k.conn.flush()?;
        // (It takes effect with the window's next frame.)
        window.request_redraw();
        Ok(shape.is_some())
    }
    /// KWin's shadow around the window, for its rounded corners (`radius`), or none.
    pub fn shadow(window: &winit::window::Window, radius: Option<f64>) -> Result<()> {
        let (mut g, surface) = surface(window)?;
        let k = g.as_mut().expect("set up");
        let Some((manager, shm)) = &k.shadows else { return Err(anyhow!("the compositor draws no window shadows")) };
        if let Some((old, pool, buffers)) = k.shadow.take() {
            old.destroy();
            buffers.into_iter().for_each(|b| b.destroy());
            pool.destroy();
        }
        let Some(radius) = radius else {
            manager.unset(&surface);
            k.conn.flush()?;
            window.request_redraw();
            return Ok(());
        };
        let t = super::ShadowTiles::new(radius.round() as u32);
        let mut bytes: Vec<u8> = t.pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        // A tile right of x = 0 ends `stride` bytes past its last pixel row's start: the pool
        // takes a spare row so the bottom-right ones fit (the compositor checks it).
        bytes.extend(std::iter::repeat_n(0, 4 * t.width as usize));
        // SAFETY: a fresh anonymous file, ours alone.
        let fd = unsafe { libc::memfd_create(c"liquify-shadow".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(anyhow!("memfd: {}", std::io::Error::last_os_error()));
        }
        // SAFETY: just made above, and owned here from now on.
        let file: std::fs::File = unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) };
        std::io::Write::write_all(&mut &file, &bytes)?;
        use std::os::fd::AsFd;
        let pool = shm.create_pool(file.as_fd(), bytes.len() as i32, &k.qh, ());
        let shadow = manager.create(&surface, &k.qh, ());
        let mut buffers = Vec::new();
        for (i, [x, y, w, h]) in t.tiles.into_iter().enumerate() {
            let stride = 4 * t.width as i32;
            let buffer = pool.create_buffer(y as i32 * stride + 4 * x as i32, w as i32, h as i32, stride, wayland_client::protocol::wl_shm::Format::Argb8888, &k.qh, ());
            match i {
                0 => shadow.attach_top_left(&buffer),
                1 => shadow.attach_top(&buffer),
                2 => shadow.attach_top_right(&buffer),
                3 => shadow.attach_right(&buffer),
                4 => shadow.attach_bottom_right(&buffer),
                5 => shadow.attach_bottom(&buffer),
                6 => shadow.attach_bottom_left(&buffer),
                _ => shadow.attach_left(&buffer),
            }
            buffers.push(buffer);
        }
        let [left, top, right, bottom] = t.offsets;
        shadow.set_left_offset(left as f64);
        shadow.set_top_offset(top as f64);
        shadow.set_right_offset(right as f64);
        shadow.set_bottom_offset(bottom as f64);
        shadow.commit();
        k.shadow = Some((shadow, pool, buffers));
        k.conn.flush()?;
        // (It takes effect with the window's next frame.)
        window.request_redraw();
        Ok(())
    }
}

#[cfg(windows)]
pub fn set(window: &winit::window::Window, shape: Option<Shape>) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows::Win32::UI::Controls::MARGINS;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = window.window_handle() else { return false };
    let RawWindowHandle::Win32(h) = handle.as_raw() else { return false };
    let hwnd = HWND(h.hwnd.get() as _);
    let on = shape.is_some();
    // With the frame extended over the whole window (the glass, below), Windows draws its own
    // minimize, maximize and close over it, as a title bar's: the mini player has its own, so
    // the window menu goes while it's there (and its buttons with it), and comes back after.
    // winit writes the whole style again on any change of its own (staying in front, right
    // after this, is one), so a filter on the window keeps them out until the mini player goes.
    unsafe {
        use windows::Win32::UI::Shell::SetWindowSubclass;
        use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos};
        NO_CAPTION_BUTTONS.store(on, std::sync::atomic::Ordering::Relaxed);
        let _ = SetWindowSubclass(hwnd, Some(caption_buttons_filter), 1, 0);
        let menu = CAPTION_BUTTONS as isize;
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let want = if on { style & !menu } else { style | menu };
        if want != style {
            SetWindowLongPtrW(hwnd, GWL_STYLE, want);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    let build: u32 = super::windows_shell::version().rsplit("build ").next().and_then(|b| b.trim_end_matches(')').parse().ok()).unwrap_or(0);
    unsafe {
        let m = if on { -1 } else { 0 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m });
        if build >= 22621 {
            // Windows 11's acrylic, dark or light as Windows is.
            let dark: i32 = super::windows_shell::preferences().0.into();
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
            let kind = if on { DWMSBT_TRANSIENTWINDOW } else { DWMSBT_NONE };
            return DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, (&raw const kind).cast(), 4).is_ok() && on;
        }
        // Windows 10: its blur behind (SetWindowCompositionAttribute, which Windows' own taskbar uses).
        win10_blur(hwnd, on) && on
    }
}

/// No border of Windows' own along the window's rectangle (Windows 11 draws one): the window
/// has round corners of its own (ui/app.slint `framed`).
#[cfg(windows)]
pub fn no_border(window: &winit::window::Window) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DwmSetWindowAttribute};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = window.window_handle() else { return };
    let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
    let none = DWMWA_COLOR_NONE;
    // (Windows 10 has no such attribute: the call just fails there.)
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(h.hwnd.get() as _), DWMWA_BORDER_COLOR, (&raw const none).cast(), 4);
    }
}

/// Windows' window menu and its buttons, which the mini player goes without.
#[cfg(windows)]
const CAPTION_BUTTONS: u32 = {
    use windows::Win32::UI::WindowsAndMessaging::{WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU};
    WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0
};
/// While the mini player is up.
#[cfg(windows)]
static NO_CAPTION_BUTTONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Takes Windows' buttons out of any new style the window gets while the mini player is up.
#[cfg(windows)]
unsafe extern "system" fn caption_buttons_filter(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, STYLESTRUCT, WM_STYLECHANGING};
    if msg == WM_STYLECHANGING && wparam.0 as i32 == GWL_STYLE.0 && NO_CAPTION_BUTTONS.load(std::sync::atomic::Ordering::Relaxed) {
        let change = unsafe { &mut *(lparam.0 as *mut STYLESTRUCT) };
        if change.styleNew & CAPTION_BUTTONS != 0 {
            log::debug!("kept Windows' buttons off the mini player");
            change.styleNew &= !CAPTION_BUTTONS;
        }
    }
    unsafe { windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wparam, lparam) }
}

#[cfg(windows)]
unsafe fn win10_blur(hwnd: windows::Win32::Foundation::HWND, on: bool) -> bool {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    #[repr(C)]
    struct Accent {
        state: u32,
        flags: u32,
        color: u32,
        animation: u32,
    }
    #[repr(C)]
    struct Data {
        attribute: u32,
        data: *mut std::ffi::c_void,
        size: usize,
    }
    unsafe {
        let Ok(user32) = GetModuleHandleW(windows::core::w!("user32.dll")) else { return false };
        let Some(f) = GetProcAddress(user32, windows::core::s!("SetWindowCompositionAttribute")) else { return false };
        let f: unsafe extern "system" fn(windows::Win32::Foundation::HWND, *mut Data) -> i32 = std::mem::transmute(f);
        // 3 = ACCENT_ENABLE_BLURBEHIND; 19 = WCA_ACCENT_POLICY.
        let mut accent = Accent { state: if on { 3 } else { 0 }, flags: 0, color: 0, animation: 0 };
        let mut data = Data { attribute: 19, data: (&raw mut accent).cast(), size: size_of::<Accent>() };
        f(hwnd, &mut data) != 0
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn set<W>(_window: &W, _shape: Option<Shape>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_shadow_falls_around_the_window_and_never_under_it() {
        let t = super::ShadowTiles::new(36);
        let [side, top, _, bottom] = t.offsets;
        assert!(bottom > top, "it falls a little below");
        let at = |x: u32, y: u32| t.pixels[(y * t.width + x) as usize] >> 24;
        // Under the window (a corner tile reaches in past the rounded corner): nothing.
        assert_eq!(at(side + 30, top + 30), 0);
        // Just outside the top edge: shadow; fading out with distance.
        let (mx, _) = (side + 37, top + 37);
        assert!(at(mx, top - 1) > at(mx, top - 10) && at(mx, top - 10) > at(mx, 1));
        // Just outside the bottom edge: darker than at the top (it falls below).
        let h = t.pixels.len() as u32 / t.width;
        assert!(at(mx, h - bottom) > at(mx, top - 1));
        // Every tile is inside the image, and the corners reach in past the radius.
        for [x, y, w, h2] in t.tiles {
            assert!(x + w <= t.width && y + h2 <= h && w > 0 && h2 > 0);
        }
        assert_eq!(t.tiles[0][2] - side, 37);
        assert!((super::erfc(0.0) - 1.0).abs() < 1e-6 && super::erfc(3.0) < 1e-4 && (super::erfc(-3.0) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn a_rounded_shape_is_its_middle_and_a_stair_of_rows() {
        let rows = super::rows((10.0, 10.0, 100.0, 60.0, 20.0));
        assert_eq!(rows[0], (10, 30, 100, 20), "the middle");
        assert_eq!(rows.len(), 1 + 2 * 20);
        // The top row is the narrowest, the one at the middle's edge nearly full.
        let top = rows.iter().find(|r| r.1 == 10).unwrap();
        let near = rows.iter().find(|r| r.1 == 29).unwrap();
        assert!(top.2 < near.2 && near.2 >= 98 && top.0 > 10);
        assert!(rows.iter().all(|r| r.0 >= 10 && r.0 + r.2 <= 110 && r.1 >= 10 && r.1 + r.3 <= 70));
    }
}
