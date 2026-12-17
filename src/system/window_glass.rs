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
    use wayland_protocols_plasma::blur::client::{org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager};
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

    /// The standard background effect (KWin 6.8 and others), else KWin's older blur.
    enum Manager {
        Ext(ExtBackgroundEffectManagerV1),
        Kwin(OrgKdeKwinBlurManager),
    }

    /// What's set up once, on winit's connection.
    struct Kwin {
        conn: Connection,
        compositor: WlCompositor,
        manager: Manager,
        /// The background effect of the window's surface (one per surface, for good).
        effect: Option<(wayland_backend::client::ObjectId, ExtBackgroundEffectSurfaceV1)>,
        qh: QueueHandle<S>,
        _queue: wayland_client::EventQueue<S>,
    }
    static KWIN: Mutex<Option<Kwin>> = Mutex::new(None);

    pub fn set(window: &winit::window::Window, shape: Option<Shape>) -> Result<bool> {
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
                Ok(m) => Manager::Ext(m),
                Err(_) => Manager::Kwin(globals.bind::<OrgKdeKwinBlurManager, _, _>(&qh, 1..=1, ()).map_err(|_| anyhow!("the compositor doesn't blur behind windows"))?),
            };
            let compositor = globals.bind::<WlCompositor, _, _>(&qh, 1..=4, ())?;
            *g = Some(Kwin { conn, compositor, manager, effect: None, qh, _queue: queue });
        }
        let k = g.as_mut().expect("set up above");
        // SAFETY: the window's own surface, alive while the window is.
        let id = unsafe { wayland_backend::client::ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast()) }?;
        let surface = WlSurface::from_id(&k.conn, id)?;
        let region = shape.map(|shape| {
            let region = k.compositor.create_region(&k.qh, ());
            for (x, y, w, h) in super::rows(shape) {
                region.add(x, y, w, h);
            }
            region
        });
        match &k.manager {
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
