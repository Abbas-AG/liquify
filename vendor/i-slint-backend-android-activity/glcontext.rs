// Liquify patch: an OpenGL ES context on the Android native window for the femtovg
// renderer, so Liquify's Liquid Glass material (vendored femtovg glass pass) renders on
// Android too. Upstream Slint only offers Skia here. Modelled on Slint's winit
// femtovg backend (i-slint-backend-winit renderer/femtovg/glcontext.rs).

use crate::ndk::native_window::NativeWindow;
use glutin::config::{Api, Config, ConfigTemplateBuilder, GlConfig};
use glutin::context::{
    ContextApi, ContextAttributesBuilder, NotCurrentContext, PossiblyCurrentContext, Version,
};
use glutin::display::{Display, DisplayApiPreference, GetGlDisplay};
use glutin::prelude::*;
use glutin::surface::{Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use i_slint_core::graphics::{RequestedGraphicsAPI, RequestedOpenGLVersion};
use i_slint_core::platform::PlatformError;
use raw_window_handle::{AndroidDisplayHandle, HasWindowHandle, RawDisplayHandle};
use std::num::NonZeroU32;

/// Liquify patch: vote for `hz` frames per second on the window (0 withdraws the vote).
/// Returns the NDK's result (0 = accepted), or `None` when the call isn't available.
/// ANativeWindow_setFrameRateWithChangeStrategy is API 31: looked up at run time so the
/// library still loads on older Android.
pub fn vote_frame_rate(window: &NativeWindow, hz: f32) -> Option<i32> {
    type WithStrategy = unsafe extern "C" fn(*mut std::ffi::c_void, f32, i8, i8) -> i32;
    const COMPATIBILITY_DEFAULT: i8 = 0;
    const CHANGE_ONLY_IF_SEAMLESS: i8 = 0;
    unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        let f = libc::dlsym(lib, c"ANativeWindow_setFrameRateWithChangeStrategy".as_ptr());
        if f.is_null() {
            return None;
        }
        let f = std::mem::transmute::<*mut std::ffi::c_void, WithStrategy>(f);
        Some(f(window.ptr().as_ptr().cast(), hz, COMPATIBILITY_DEFAULT, CHANGE_ONLY_IF_SEAMLESS))
    }
}

pub struct EglContext {
    context: std::mem::ManuallyDrop<PossiblyCurrentContext>,
    config: Config,
    surface: Surface<WindowSurface>,
    // The EGL surface draws into this window: keep it alive for as long as the surface.
    _window: NativeWindow,
}

unsafe impl i_slint_renderer_femtovg::opengl::OpenGLInterface for EglContext {
    fn ensure_current(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if !self.context.is_current() {
            self.context.make_current(&self.surface).map_err(|e| -> PlatformError {
                format!("FemtoVG: Error making EGL context current: {e}").into()
            })?;
        }
        Ok(())
    }

    fn swap_buffers(&self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.surface.swap_buffers(&self.context).map_err(|e| -> PlatformError {
            format!("FemtoVG: Error swapping EGL buffers: {e}").into()
        })?;
        Ok(())
    }

    fn resize(
        &self,
        width: NonZeroU32,
        height: NonZeroU32,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        // An EGL window surface follows its ANativeWindow's size on Android; glutin's
        // resize is a no-op there, but keep the call for symmetry with the other backends.
        self.ensure_current()?;
        self.surface.resize(&self.context, width, height);
        Ok(())
    }

    fn get_proc_address(&self, name: &std::ffi::CStr) -> *const std::ffi::c_void {
        // The library's own functions straight from it, extensions (they end in capitals: EXT,
        // OES) from the driver. The loader asks for every function of desktop OpenGL too:
        // looking those up in the driver took 40 ms at every start.
        static GLES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        let lib = *GLES
            .get_or_init(|| unsafe { libc::dlopen(c"libGLESv3.so".as_ptr(), libc::RTLD_NOW) } as usize);
        if lib != 0 {
            let f = unsafe { libc::dlsym(lib as *mut _, name.as_ptr()) };
            if !f.is_null() || !name.to_bytes().last().is_some_and(u8::is_ascii_uppercase) {
                return f;
            }
        }
        self.context.display().get_proc_address(name)
    }
}

thread_local! {
    /// The context while there's no window (the renderer has emptied it by then), for the next
    /// one: Mali's driver keeps something of every context ever made (ten threads each, one
    /// context for every time the screen went off and on).
    static KEPT: std::cell::RefCell<Option<(NotCurrentContext, Config)>> = const { std::cell::RefCell::new(None) };
}

/// The context kept is of no use any more.
pub fn forget() {
    KEPT.with(|k| k.borrow_mut().take());
}

impl Drop for EglContext {
    fn drop(&mut self) {
        let context = unsafe { std::mem::ManuallyDrop::take(&mut self.context) };
        if let Ok(context) = context.make_not_current() {
            KEPT.with(|k| *k.borrow_mut() = Some((context, self.config.clone())));
        }
    }
}

/// Loads the graphics driver (50 ms) on a thread of its own, while the interface is built.
pub fn warm_up() {
    std::thread::spawn(|| {
        let _ = unsafe {
            Display::new(
                RawDisplayHandle::Android(AndroidDisplayHandle::new()),
                DisplayApiPreference::Egl,
            )
        };
    });
}

impl EglContext {
    pub fn new(
        window: NativeWindow,
        requested: Option<&RequestedGraphicsAPI>,
    ) -> Result<Self, PlatformError> {
        let raw_window = window
            .window_handle()
            .map_err(|e| format!("Android: no window handle for EGL: {e}"))?
            .as_raw();

        // (Should it be of no use any more, there's a new one.)
        if let Some((context, config)) = KEPT.with(|k| k.borrow_mut().take())
            && let Ok(c) = Self::on(context, config, window.clone(), raw_window)
        {
            return Ok(c);
        }

        let display = unsafe {
            Display::new(
                RawDisplayHandle::Android(AndroidDisplayHandle::new()),
                DisplayApiPreference::Egl,
            )
        }
        .map_err(|e| format!("Android: cannot open the EGL display: {e}"))?;

        // femtovg fills paths with the stencil buffer, so it must have one.
        let template = ConfigTemplateBuilder::new()
            .with_api(Api::GLES2 | Api::GLES3)
            .with_stencil_size(8)
            .compatible_with_native_window(raw_window)
            .build();
        let config = unsafe { display.find_configs(template) }
            .map_err(|e| format!("Android: no EGL configuration: {e}"))?
            // No MSAA needed (femtovg antialiases itself): prefer the fewest samples.
            .reduce(|best, c| if c.num_samples() < best.num_samples() { c } else { best })
            .ok_or("Android: no EGL configuration with a stencil buffer")?;

        let preferred = match requested {
            Some(RequestedGraphicsAPI::OpenGL(RequestedOpenGLVersion::OpenGLES(Some((
                major,
                minor,
            ))))) => Version::new(*major, *minor),
            _ => Version::new(3, 0),
        };
        let attrs = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(Some(preferred)))
            .build(Some(raw_window));
        let fallback = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(None))
            .build(Some(raw_window));
        let not_current = unsafe {
            display
                .create_context(&config, &attrs)
                .or_else(|_| display.create_context(&config, &fallback))
        }
        .map_err(|e| format!("Android: cannot create an OpenGL ES context: {e}"))?;

        Self::on(not_current, config, window, raw_window)
    }

    /// The context drawing into this window.
    fn on(
        not_current: NotCurrentContext,
        config: Config,
        window: NativeWindow,
        raw_window: raw_window_handle::RawWindowHandle,
    ) -> Result<Self, PlatformError> {
        let display = config.display();
        let one = NonZeroU32::new(1).unwrap();
        let width = NonZeroU32::new(window.width() as u32).unwrap_or(one);
        let height = NonZeroU32::new(window.height() as u32).unwrap_or(one);
        let surface_attrs =
            SurfaceAttributesBuilder::<WindowSurface>::new().build(raw_window, width, height);
        let surface = unsafe { display.create_window_surface(&config, &surface_attrs) }
            .map_err(|e| format!("Android: cannot create the EGL window surface: {e}"))?;

        let context = not_current
            .make_current(&surface)
            .map_err(|e| format!("Android: cannot make the EGL context current: {e}"))?;

        // vsync; ignore drivers that refuse.
        surface.set_swap_interval(&context, SwapInterval::Wait(one)).ok();

        Ok(Self { context: std::mem::ManuallyDrop::new(context), config, surface, _window: window })
    }
}
