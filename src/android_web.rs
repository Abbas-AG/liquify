//! Android: Spotify's web player in an Android WebView, hosted by
//! `packaging/android/java/io/github/abbas_ag/liquify/WebPlayerHost.java`, in place of the
//! desktop's `liquify-player` process. It speaks the same protocol, so
//! `playback/webplayer.rs` drives it exactly as it drives the process: a command is a JSON
//! line written to [`Writer`] (each line becomes a call to `WebPlayerHost.send`), and the
//! host's messages come back as JSON lines on a pipe (`WebPlayerHost.nativeEvent` writes
//! them), read where the process's stdout is read. The host going away (quit, the sign-in
//! cancelled) closes the pipe, as a process's exit closes its stdout.
//!
//! Every host gets a number (`id`) that each call between the two sides carries: a host
//! that's replaced can't talk into its successor's pipe.

use anyhow::{Result, anyhow, bail};
use jni::objects::{GlobalRef, JClass, JObject, JString, JValue};
use jni::sys::jlong;
use jni::{JNIEnv, JavaVM, NativeMethod};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};

/// The page's bridge, as the desktop's player builds it in (player/resources.qrc).
const BRIDGE: &str = concat!(include_str!("../player/louder.js"), "\n", include_str!("../player/bridge.js"));
/// YouTube Music's (songs Spotify keeps from this country; see player/ytm.js), and
/// SoundCloud's (songs it only hands out encrypted; player/sc.js).
const YTM_BRIDGE: &str = concat!(include_str!("../player/louder.js"), "\n", include_str!("../player/ytm.js"), "\n", include_str!("../player/sc.js"));
const CLASS_NAME: &str = "io.github.abbas_ag.liquify.WebPlayerHost";

static APP: Mutex<Option<slint::android::AndroidApp>> = Mutex::new(None);
static CLASS: OnceLock<GlobalRef> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Each live host's end of its pipe.
static SINKS: LazyLock<Mutex<HashMap<u64, Sink>>> = LazyLock::new(Default::default);

struct Sink {
    out: std::io::PipeWriter,
    closed: Arc<AtomicBool>,
}

/// The activity the host's windows belong to (set at every `android_main`).
pub fn set_app(app: &slint::android::AndroidApp) {
    *APP.lock() = Some(app.clone());
}

/// A host, as the web player holds it (where the desktop holds its child process).
pub struct Host {
    id: u64,
    closed: Arc<AtomicBool>,
}

impl Host {
    /// Gone (quit, closed, or it never started).
    pub fn exited(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Ask it to go (what a quit command does).
    pub fn kill(&self) {
        if !self.exited() {
            let _ = send(self.id, r#"{"cmd":"quit"}"#);
        }
    }
}

/// Commands to a host: complete lines go to `WebPlayerHost.send`.
pub struct Writer {
    id: u64,
    buf: Vec<u8>,
}

impl Write for Writer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        while let Some(nl) = self.buf.iter().position(|&c| c == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line[..nl]);
            let line = line.trim();
            if !line.is_empty() {
                send(self.id, line).map_err(std::io::Error::other)?;
            }
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Start a host (see `WebPlayerHost.start` for `config`): the host, the writer for its
/// commands, and the reader of its messages.
pub fn start(config: &serde_json::Value) -> Result<(Host, Writer, std::io::PipeReader)> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (reader, writer) = std::io::pipe()?;
    let closed = Arc::new(AtomicBool::new(false));
    SINKS.lock().insert(id, Sink { out: writer, closed: closed.clone() });
    let res = with_env(|env, activity| {
        let class = host_class(env, activity)?;
        let bridge = env.new_string(if config["mode"] == "ytmusic" { YTM_BRIDGE } else { BRIDGE })?;
        let config = env.new_string(config.to_string())?;
        env.call_static_method(
            <&JClass>::from(class.as_obj()),
            "start",
            "(Landroid/app/Activity;JLjava/lang/String;Ljava/lang/String;)V",
            &[JValue::Object(activity), JValue::Long(id as jlong), JValue::Object(&bridge), JValue::Object(&config)],
        )?;
        Ok(())
    });
    if let Err(e) = res {
        SINKS.lock().remove(&id);
        return Err(e);
    }
    Ok((Host { id, closed }, Writer { id, buf: Vec::new() }, reader))
}

/// Liquify's logout: the web player's cookies and site data go (`WebPlayerHost.forget`).
pub fn forget() {
    let res = with_env(|env, activity| {
        let class = host_class(env, activity)?;
        env.call_static_method(<&JClass>::from(class.as_obj()), "forget", "()V", &[])?;
        Ok(())
    });
    if let Err(e) = res {
        log::warn!("couldn't sign Spotify's player out: {e:#}");
    }
}

/// "Sign in with your computer": the computer's Spotify session (its player's cookies)
/// into the WebView's cookie store (`WebPlayerHost.importSession`). Not on the main thread.
pub fn import_session(cookies: &serde_json::Value) -> Result<()> {
    let json = cookies.to_string();
    let ok = with_env(|env, activity| {
        let class = host_class(env, activity)?;
        let s = env.new_string(&json)?;
        env.call_static_method(<&JClass>::from(class.as_obj()), "importSession", "(Ljava/lang/String;)Z", &[JValue::Object(&s)])?.z()
    })?;
    if !ok {
        return Err(anyhow!("couldn't hand the sign-in to Spotify's player"));
    }
    Ok(())
}

/// While it lives, Android doesn't put Liquify to sleep behind the browser it signs in with
/// (`SignInService`): the browser hands the answer to Liquify itself.
pub struct Awake;

impl Awake {
    pub fn new() -> Self {
        // (Android ended Liquify meanwhile: the next start says so, see `was_signing_in`.)
        let _ = std::fs::write(signing_in(), "");
        awake(true);
        Awake
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(signing_in());
        awake(false);
    }
}

fn signing_in() -> std::path::PathBuf {
    crate::core::config::cache_dir().join("signing-in")
}

/// Whether the last run ended in the middle of a sign-in in the browser, in the last half hour.
pub fn was_signing_in() -> bool {
    let recent = std::fs::metadata(signing_in()).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e.as_secs() < 1800));
    let _ = std::fs::remove_file(signing_in());
    recent
}

fn awake(on: bool) {
    let r = with_env(|env, activity| {
        let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        let name = env.new_string("io.github.abbas_ag.liquify.SignInService")?;
        let class = env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?.l()?;
        env.call_static_method(&JClass::from(class), "run", "(Landroid/app/Activity;Z)V", &[JValue::Object(activity), JValue::Bool(on as u8)])?;
        Ok(())
    });
    if let Err(e) = r {
        log::warn!("staying awake for the sign-in: {e:#}");
    }
}

/// The camera, to scan the computer's "Set up your phone" code (`ScanActivity`); what it
/// reads comes back through [`take_pair_link`] when Liquify is in front again.
pub fn scan_code() -> Result<()> {
    with_env(|env, activity| {
        let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        let name = env.new_string("io.github.abbas_ag.liquify.ScanActivity")?;
        let class = env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?.l()?;
        env.call_static_method(&JClass::from(class), "open", "(Landroid/app/Activity;)V", &[JValue::Object(activity)])?;
        Ok(())
    })
}

/// Update: the APK downloaded to cache/update/liquify.apk goes to Android's installer
/// (`UpdateProvider`), which asks before it installs.
pub fn install_apk() -> Result<()> {
    with_env(|env, activity| {
        let class = provider(env, activity)?;
        env.call_static_method(&class, "install", "(Landroid/app/Activity;)V", &[JValue::Object(activity)])?;
        Ok(())
    })
}

/// A problem report (system/logbuf.rs), by its file's name, to the app the person picks in
/// Android's sheet.
pub fn send_report(name: &str) -> Result<()> {
    with_env(|env, activity| {
        let class = provider(env, activity)?;
        let name = env.new_string(name)?;
        env.call_static_method(&class, "send", "(Landroid/app/Activity;Ljava/lang/String;)V", &[JValue::Object(activity), JValue::Object(&name)])?;
        Ok(())
    })
}

fn provider<'l>(env: &mut JNIEnv<'l>, activity: &JObject) -> jni::errors::Result<JClass<'l>> {
    let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let name = env.new_string("io.github.abbas_ag.liquify.UpdateProvider")?;
    Ok(JClass::from(env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?.l()?))
}

/// One of Liquify's own classes, by way of the activity (a native thread sees the system's only).
fn app_class<'a>(env: &mut JNIEnv<'a>, activity: &JObject, name: &str) -> jni::errors::Result<JClass<'a>> {
    let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let name = env.new_string(format!("io.github.abbas_ag.liquify.{name}"))?;
    Ok(JClass::from(env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?.l()?))
}

/// What `class` keeps for Liquify (its static `take()`), None while there's nothing.
fn taken(class: &str) -> Result<Option<String>> {
    with_env(|env, activity| {
        let class = app_class(env, activity, class)?;
        let text = env.call_static_method(&class, "take", "()Ljava/lang/String;", &[])?.l()?;
        if text.is_null() {
            return Ok(None);
        }
        Ok(Some(env.get_string(&JString::from(text))?.into()))
    })
}

/// The link `PairActivity` holds for Liquify (the computer's code opened it, or the widget or
/// the car asked for something), once.
pub fn take_pair_link() -> Option<String> {
    taken("PairActivity").unwrap_or_else(|e| {
        log::warn!("pairing link: {e:#}");
        None
    })
}

/// Android's file chooser: the path of a copy of the file picked, None when none was.
pub async fn pick_file() -> Result<Option<String>> {
    with_env(|env, activity| {
        let class = app_class(env, activity, "PickActivity")?;
        env.call_static_method(&class, "start", "(Landroid/app/Activity;)V", &[JValue::Object(activity)])?;
        Ok(())
    })?;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        match taken("PickActivity")? {
            None => {}
            Some(p) if p.is_empty() => return Ok(None),
            Some(p) => match p.strip_prefix('!') {
                Some(why) => bail!("{why}"),
                None => return Ok(Some(p)),
            },
        }
    }
}

/// Liquify starts anew once this one has quit.
pub fn start_again() {
    let r = with_env(|env, activity| {
        let class = app_class(env, activity, "AgainActivity")?;
        env.call_static_method(&class, "start", "(Landroid/app/Activity;)V", &[JValue::Object(activity)])?;
        Ok(())
    });
    if let Err(e) = r {
        log::warn!("starting again: {e:#}");
    }
}

/// The home screen widget's song and button.
pub fn widget(title: &str, artist: &str, art: &str, playing: bool, active: bool) {
    let r = with_env(|env, activity| {
        let class = app_class(env, activity, "MusicWidget")?;
        let (title, artist, art) = (env.new_string(title)?, env.new_string(artist)?, env.new_string(art)?);
        let args = [JValue::Object(activity), JValue::Object(&title), JValue::Object(&artist), JValue::Object(&art), JValue::Bool(playing as u8), JValue::Bool(active as u8)];
        env.call_static_method(&class, "show", "(Landroid/content/Context;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZ)V", &args)?;
        Ok(())
    });
    if let Err(e) = r {
        log::warn!("widget: {e:#}");
    }
}

/// Whether the WebView has a cookie store (it has been used, so a Spotify session may be
/// saved there), as the desktop checks its profile's.
pub fn has_cookies() -> bool {
    let files = crate::android::files_dir();
    files.parent().is_some_and(|data| data.join("app_webview/Default/Cookies").is_file())
}

fn send(id: u64, line: &str) -> Result<()> {
    with_env(|env, activity| {
        let class = host_class(env, activity)?;
        let line = env.new_string(line)?;
        env.call_static_method(<&JClass>::from(class.as_obj()), "send", "(JLjava/lang/String;)V", &[JValue::Long(id as jlong), JValue::Object(&line)])?;
        Ok(())
    })
}

/// Run `f` with this thread's JNI environment and the activity.
fn with_env<T>(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>) -> Result<T> {
    let app = APP.lock().clone().ok_or_else(|| anyhow!("Android's activity isn't there"))?;
    // SAFETY: the pointers are the process's JavaVM and the activity's global reference,
    // from android-activity, valid while the app runs.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut env = vm.attach_current_thread_permanently()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    // (A frame of its own: these threads stay attached, and what a call makes in Java would
    // otherwise be kept for as long as Liquify runs.)
    let res = env.with_local_frame(16, |env| f(env, &activity));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    res.map_err(|e| anyhow!("Spotify's player host: {e}"))
}

/// The host's class, from the app's own class loader (a native thread's FindClass only
/// sees the system's), with its native methods registered: once.
fn host_class(env: &mut JNIEnv, activity: &JObject) -> jni::errors::Result<&'static GlobalRef> {
    if let Some(c) = CLASS.get() {
        return Ok(c);
    }
    let loader = env.call_method(activity, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
    let name = env.new_string(CLASS_NAME)?;
    let class = env.call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?.l()?;
    let class = JClass::from(class);
    env.register_native_methods(
        &class,
        &[
            NativeMethod { name: "nativeEvent".into(), sig: "(JLjava/lang/String;)V".into(), fn_ptr: native_event as *mut std::ffi::c_void },
            NativeMethod { name: "nativeClosed".into(), sig: "(J)V".into(), fn_ptr: native_closed as *mut std::ffi::c_void },
        ],
    )?;
    let global = env.new_global_ref(class)?;
    Ok(CLASS.get_or_init(|| global))
}

/// `WebPlayerHost.nativeEvent`: a message, onto the host's pipe.
extern "system" fn native_event(mut env: JNIEnv, _class: JClass, id: jlong, line: JString) {
    let Ok(line) = env.get_string(&line) else { return };
    let line: String = line.into();
    if let Some(s) = SINKS.lock().get_mut(&(id as u64)) {
        let _ = writeln!(s.out, "{line}");
    }
}

/// `WebPlayerHost.nativeClosed`: the host is gone; its pipe closes (the reader ends).
extern "system" fn native_closed(_env: JNIEnv, _class: JClass, id: jlong) {
    if let Some(s) = SINKS.lock().remove(&(id as u64)) {
        s.closed.store(true, Ordering::Release);
    }
}
