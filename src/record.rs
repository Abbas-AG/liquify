//! LIQUIFY_TEST_RECORD=<out.mp4>: records the window, frame by frame as it's
//! drawn, into a video (for demos). Each rendered frame is read back from the
//! GPU after drawing; a writer feeds ffmpeg a steady 60 fps stream, repeating
//! the last frame while nothing changes (Liquify draws nothing when idle).
//! LIQUIFY_TEST_RECORD_FROM=<ms> starts it later (skips startup).

use std::io::Write;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

type ReadPixels = unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut std::ffi::c_void);

struct Shared {
    frame: Mutex<Option<(u32, u32, Arc<Vec<u8>>)>>,
    stop: Mutex<bool>,
    done: (Mutex<bool>, Condvar),
}

/// When the scripted test timeline (LIQUIFY_TEST_UI) started: the recording's
/// clock starts from it, so video time = timeline time − LIQUIFY_TEST_RECORD_FROM.
static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
pub fn set_epoch() {
    let _ = EPOCH.set(Instant::now());
}

pub struct Recorder {
    read: Option<ReadPixels>,
    from_ms: u64,
    shared: Arc<Shared>,
    started: bool,
    out: String,
}

static ACTIVE: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

impl Recorder {
    pub fn from_env() -> Option<Self> {
        let out = std::env::var("LIQUIFY_TEST_RECORD").ok().filter(|s| !s.is_empty())?;
        let from = std::env::var("LIQUIFY_TEST_RECORD_FROM").ok().and_then(|v| v.parse().ok()).unwrap_or(0u64);
        let shared = Arc::new(Shared { frame: Mutex::new(None), stop: Mutex::new(false), done: (Mutex::new(false), Condvar::new()) });
        *ACTIVE.lock().unwrap() = Some(shared.clone());
        Some(Self { read: None, from_ms: from, shared, started: false, out })
    }

    /// After a frame is drawn (the GL context is current, the frame not yet shown).
    pub fn after_rendering(&mut self, api: &slint::GraphicsAPI<'_>, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        if self.read.is_none()
            && let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api
        {
            let p = get_proc_address(c"glReadPixels");
            if !p.is_null() {
                self.read = Some(unsafe { std::mem::transmute::<*const std::ffi::c_void, ReadPixels>(p) });
            }
        }
        let Some(read) = self.read else { return };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        // GL_RGBA, GL_UNSIGNED_BYTE; rows come bottom-up (flipped by ffmpeg).
        unsafe { read(0, 0, w as i32, h as i32, 0x1908, 0x1401, buf.as_mut_ptr().cast()) };
        *self.shared.frame.lock().unwrap() = Some((w, h, Arc::new(buf)));
        // The writer starts at the timeline's mark, whatever was drawn last
        // by then (an idle window draws nothing, so waiting for a new frame
        // would start the video late).
        if !self.started {
            self.started = true;
            let shared = self.shared.clone();
            let out = self.out.clone();
            let start = *EPOCH.get().unwrap_or(&Instant::now()) + Duration::from_millis(self.from_ms);
            std::thread::spawn(move || writer(shared, out, start));
        }
    }
}

fn writer(shared: Arc<Shared>, out: String, start: Instant) {
    let now = Instant::now();
    if start > now {
        std::thread::sleep(start - now);
    }
    // The size the window has at the start mark (it may have been resized).
    let Some((w, h, first)) = shared.frame.lock().unwrap().clone() else { return };
    let child = std::process::Command::new("ffmpeg")
        .args(["-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-r", "60", "-i", "-"])
        .args(["-vf", "vflip", "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-pix_fmt", "yuv444p", &out])
        .stdin(std::process::Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        log::warn!("recording: couldn't start ffmpeg");
        return;
    };
    let mut stdin = child.stdin.take().unwrap();
    let tick = Duration::from_nanos(1_000_000_000 / 60);
    let mut n: u32 = 0;
    let mut last = first;
    loop {
        if *shared.stop.lock().unwrap() {
            break;
        }
        let due = start + tick * n;
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
        // Every tick writes a frame (the newest of the right size), so the
        // video's clock never drifts from the timeline's.
        if let Some((fw, fh, px)) = shared.frame.lock().unwrap().clone()
            && fw == w
            && fh == h
        {
            last = px;
        }
        if stdin.write_all(&last).is_err() {
            break;
        }
        n += 1;
    }
    drop(stdin);
    let _ = child.wait();
    log::info!("recording: {n} frames ({:.1} s) written to {out}", n as f64 / 60.0);
    let (lock, cv) = &shared.done;
    *lock.lock().unwrap() = true;
    cv.notify_all();
}

/// Ends the recording and waits for the video to be written (on quit).
pub fn finish() {
    let Some(shared) = ACTIVE.lock().unwrap().take() else { return };
    *shared.stop.lock().unwrap() = true;
    let (lock, cv) = &shared.done;
    let mut done = lock.lock().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !*done && Instant::now() < deadline {
        done = cv.wait_timeout(done, Duration::from_millis(200)).unwrap().0;
    }
}
