//! Signing in to YouTube Music and SoundCloud. Neither has a sign-in for programs that aren't
//! registered with it, so Liquify uses the session of their web players:
//!
//! 1. The person's own browser (Linux, and Firefox on Windows): signed in there already, it
//!    takes one click. Else the service's page opens in it, and Liquify goes on once its store
//!    has the session ([`Look`], core/browsers.rs).
//! 2. Where that browser can't be read: the service's page in a window ([`in_window`]). That's
//!    Liquify's web component on Linux and Android, with a profile that's gone with it; where
//!    it isn't (Windows), a window of Edge or Chrome with a profile of its own, read through
//!    the browser's DevTools port.
//!
//! core/ytaccount.rs and core/scaccount.rs keep what comes out of it.

#[cfg(not(target_os = "android"))]
use crate::core::browsers::{Browser, Cookie, Reader};
use crate::core::scaccount;
use anyhow::{Result, anyhow};
#[cfg(not(target_os = "android"))]
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    YouTube,
    SoundCloud,
}

/// A session, as [`crate::core::youtube::YouTube::sign_in`] and [`scaccount::sign_in`] take it.
#[derive(Clone, PartialEq, Eq)]
pub struct Session {
    pub cookies: String,
    /// The person's browser goes on using it.
    pub shared: bool,
}

/// Google's page, then on to YouTube Music.
const GOOGLE: &str = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&uilel=3&passive=true&hl=en&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26hl%3Den%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F%26feature%3D__FEATURE__";
/// What a browser's YouTube Music session is: these three, and no other of Google's cookies.
#[cfg(not(target_os = "android"))]
const YOUTUBE_SESSION: [&str; 3] = ["__Secure-3PSID", "__Secure-3PAPISID", "__Secure-3PSIDTS"];

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Service::YouTube => "YouTube Music",
            Service::SoundCloud => "SoundCloud",
        }
    }
    /// Its sign-in, which goes straight on to the player when the browser is signed in.
    pub fn page(self) -> &'static str {
        match self {
            Service::YouTube => GOOGLE,
            Service::SoundCloud => "https://soundcloud.com/signin",
        }
    }
    #[cfg(not(target_os = "android"))]
    fn domain(self) -> &'static str {
        match self {
            Service::YouTube => "youtube.com",
            Service::SoundCloud => "soundcloud.com",
        }
    }
    /// The session in a browser's cookies of [`Service::domain`], when they are signed in.
    #[cfg(not(target_os = "android"))]
    fn session(self, cookies: &[Cookie]) -> Option<String> {
        let of = |n: &str| cookies.iter().rev().find(|c| c.name == n && !c.value.is_empty()).map(|c| c.value.as_str());
        match self {
            Service::YouTube => YOUTUBE_SESSION.iter().map(|n| Some(format!("{n}={}", of(n)?))).collect::<Option<Vec<_>>>().map(|v| v.join("; ")),
            // (Run out: SoundCloud's page renews it when it's opened. The one that renews it is
            // the browser's alone.)
            Service::SoundCloud => of("oauth_token").filter(|t| scaccount::is_fresh(t)).map(|t| format!("oauth_token={t}")),
        }
    }
}

/// Looks for a session in the person's own browser.
#[cfg(not(target_os = "android"))]
pub struct Look {
    service: Service,
    reader: Reader,
    seen: Vec<String>,
}

#[cfg(not(target_os = "android"))]
impl Look {
    /// None: the person's browser isn't one Liquify can read.
    pub fn new(service: Service) -> Option<Self> {
        Some(Self { service, reader: Reader::new(Browser::mine()?, service.domain()), seen: vec![] })
    }
    pub fn browser(&self) -> &'static str {
        self.reader.browser.name
    }
    /// Pages open in it (else there's nothing to wait for).
    pub fn is_default(&self) -> bool {
        self.reader.browser.default
    }
    /// The sessions there that weren't at the last look: (the browser's profile, session).
    pub async fn now(&mut self) -> Result<Vec<(String, Session)>> {
        let mut out = vec![];
        for (profile, cookies) in self.reader.look().await? {
            if let Some(cookies) = self.service.session(&cookies).filter(|s| !self.seen.contains(s)) {
                self.seen.push(cookies.clone());
                out.push((profile, Session { cookies, shared: true }));
            }
        }
        Ok(out)
    }
}

/// YouTube Music's session goes on in the browser it was taken from, and Google changes its key
/// there every while: Liquify's copy ended after an hour or so. `kept` with the key of now, when
/// the browser still has that very sign-in.
#[cfg(not(target_os = "android"))]
pub async fn renewed(kept: &crate::core::ytaccount::Account) -> Option<crate::core::ytaccount::Account> {
    // (One reader, which remembers the keyring's answer.)
    static LOOK: tokio::sync::Mutex<Option<Reader>> = tokio::sync::Mutex::const_new(None);
    let mut look = LOOK.lock().await;
    if look.is_none() {
        let browser = tokio::task::spawn_blocking(Browser::mine).await.ok().flatten()?;
        *look = Some(Reader::quiet(browser, Service::YouTube.domain()));
    }
    renewed_in(look.as_mut()?, kept).await
}

#[cfg(not(target_os = "android"))]
async fn renewed_in(reader: &mut Reader, kept: &crate::core::ytaccount::Account) -> Option<crate::core::ytaccount::Account> {
    let found = reader.look().await.inspect_err(|e| log::info!("{}: {e:#}", reader.browser.name)).ok()?;
    found.iter().filter_map(|(_, cookies)| Service::YouTube.session(cookies)).find_map(|s| kept.goes_on_with(&s))
}

/// Spotify's sign-in (its two cookies) in the person's browser, where they signed in a moment
/// ago: a browser writes that down within half a minute. For Spotify's own player.
#[cfg(not(target_os = "android"))]
pub async fn spotify_session() -> Option<serde_json::Value> {
    let browser = tokio::task::spawn_blocking(Browser::mine).await.ok().flatten().filter(|b| b.default)?;
    let mut reader = Reader::new(browser, "spotify.com");
    for _ in 0..20 {
        let found = reader.look().await.ok()?.into_iter().map(|(_, c)| c).filter(|c| c.iter().any(|c| c.name == "sp_dc")).collect::<Vec<_>>();
        if found.len() > 1 {
            // shortcut: which of the browser's profiles it was isn't known, and the wrong
            // account must not play. The player asks for its own sign-in when it's needed.
            return None;
        }
        if let Some(cookies) = found.into_iter().next() {
            // (A year, as Spotify's own; the player's page renews it.)
            let expires = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() + 365 * 86400;
            let kept = cookies.into_iter().filter(|c| ["sp_dc", "sp_key"].contains(&c.name.as_str()));
            return Some(kept.map(|c| serde_json::json!({"name": c.name, "value": c.value, "domain": ".spotify.com", "http_only": c.name == "sp_dc", "expires": expires})).collect());
        }
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    None
}

/// Opens `service`'s sign-in in a window of its own and waits for the person.
pub async fn in_window(service: Service, http: &reqwest::Client) -> Result<Session> {
    Ok(Session { cookies: window(service, http).await?, shared: false })
}

async fn window(service: Service, http: &reqwest::Client) -> Result<String> {
    #[cfg(not(any(windows, target_os = "android")))]
    let component = super::webplayer::player_binary().is_some();
    #[cfg(target_os = "android")]
    let component = true;
    #[cfg(not(windows))]
    if component {
        return in_component(service, http).await;
    }
    #[cfg(not(target_os = "android"))]
    return in_browser(service).await;
    #[cfg(target_os = "android")]
    unreachable!()
}

#[cfg(not(windows))]
async fn in_component(service: Service, http: &reqwest::Client) -> Result<String> {
    use super::webplayer::{Mode, WebPlayer, WebStatus};
    use crate::core::config;
    use std::sync::Arc;
    // SoundCloud's page answers a question of Liquify's; of Google's, the cookies are taken.
    let ask = if service == Service::SoundCloud { Some(scaccount::Ask::in_window(http).await?) } else { None };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<Option<String>>>();
    let gone = tx.clone();
    let w = WebPlayer::start(
        None,
        config::data_dir().join("ytmusic"),
        config::cache_dir().join("ytmusic"),
        Mode::SignIn { url: ask.as_ref().map_or(GOOGLE.into(), |a| a.page()), show: true, hidden: false },
        false,
        false,
        None,
        100,
        Arc::new(move |v| {
            if v["type"] == "yt_session" {
                // (No cookies: Google turned Liquify's window away.)
                let _ = tx.send(Some(v["cookie"].as_str().map(str::to_string)));
            } else if v["type"] == "sc_answer" {
                let _ = tx.send(Some(v["answer"].as_str().map(str::to_string)));
            } else if v["type"] == "signin" && v["state"] == "closed" {
                let _ = tx.send(None);
            }
        }),
        Arc::new(move |s: WebStatus| {
            if !s.running {
                let _ = gone.send(None);
            }
        }),
    )?;
    let got = rx.recv().await.flatten();
    w.stop_and_wait().await;
    match got {
        Some(Some(got)) => match ask {
            Some(ask) => ask.answered(http, &got).await,
            None => Ok(got),
        },
        #[cfg(not(target_os = "android"))]
        Some(None) => {
            log::info!("Google turned Liquify's sign-in window away; going on in the browser");
            in_browser(service).await
        }
        #[cfg(target_os = "android")]
        Some(None) => Err(anyhow!("Google didn't let Liquify's sign-in page through")),
        None => Err(anyhow!(CLOSED)),
    }
}

/// The window was closed before the sign-in was done (nothing to tell the person).
pub const CLOSED: &str = "The sign-in window was closed";

/// The browsers that can show the page, the system's own first.
#[cfg(not(target_os = "android"))]
fn browser() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    let found = ["ProgramFiles(x86)", "ProgramFiles", "LocalAppData"].iter().filter_map(std::env::var_os).flat_map(|d| {
        ["Microsoft/Edge/Application/msedge.exe", "Google/Chrome/Application/chrome.exe", "BraveSoftware/Brave-Browser/Application/brave.exe"].map(|p| std::path::Path::new(&d).join(p))
    });
    #[cfg(not(windows))]
    let found = std::env::var_os("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).flat_map(|d| ["chromium", "google-chrome-stable", "google-chrome", "brave", "microsoft-edge-stable"].map(|b| d.join(b)));
    found.into_iter().find(|p| p.is_file())
}

#[cfg(not(target_os = "android"))]
async fn in_browser(service: Service) -> Result<String> {
    let browser = browser().ok_or_else(|| anyhow!("Signing in to {} needs Microsoft Edge or Google Chrome", service.name()))?;
    let (done, need): (_, &[&str]) = match service {
        Service::YouTube => ("https://music.youtube.com", &["SAPISID", "LOGIN_INFO"]),
        Service::SoundCloud => ("https://soundcloud.com", &["oauth_token"]),
    };
    in_browser_at(&browser, service.page(), done, need, &[]).await
}

/// `start` in a window of `browser` (a profile of its own, removed afterwards) until it
/// shows a page under `done` and has the cookies `need` for it: all of them there.
#[cfg(not(target_os = "android"))]
async fn in_browser_at(browser: &std::path::Path, start: &str, done: &str, need: &[&str], extra: &[&str]) -> Result<String> {
    // One for each window: YouTube Music's and SoundCloud's may be open at once.
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let cache = crate::core::config::cache_dir();
    let mine = format!("sign-in-{}-", std::process::id());
    // (Left by a Liquify that was quit before the sign-in was done.)
    for e in std::fs::read_dir(&cache).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("sign-in-") && !name.starts_with(&mine) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    let profile = cache.join(format!("{mine}{}", COUNT.fetch_add(1, Relaxed)));
    let _ = std::fs::remove_dir_all(&profile);
    std::fs::create_dir_all(&profile)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&profile, std::fs::Permissions::from_mode(0o700))?;
    }
    let mut child = tokio::process::Command::new(browser)
        .arg(format!("--user-data-dir={}", profile.display()))
        .args(["--remote-debugging-port=0", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--window-size=520,760"])
        .args(extra)
        .arg(format!("--app={start}"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let ended = AtomicBool::new(false);
    let r = tokio::select! {
        r = session_in(&profile, done, need, &ended) => r,
        // (Some start their window in another process and end: closed is when it doesn't
        // answer either, see `session_in`. None came up at all:)
        _ = async {
            let _ = child.wait().await;
            ended.store(true, Relaxed);
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            if profile.join("DevToolsActivePort").exists() {
                std::future::pending::<()>().await;
            }
        } => Err(anyhow!(CLOSED)),
        _ = tokio::time::sleep(std::time::Duration::from_secs(15 * 60)) => Err(anyhow!(CLOSED)),
    };
    let _ = child.kill().await;
    // (Its other processes let go of the files a moment later, on Windows.)
    for _ in 0..20 {
        if std::fs::remove_dir_all(&profile).is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    r
}

#[cfg(not(target_os = "android"))]
async fn session_in(profile: &std::path::Path, done: &str, need: &[&str], ended: &AtomicBool) -> Result<String> {
    use serde_json::Value;
    // (A proxy can't reach a port of this computer's: the window counted as closed.)
    let http = reqwest::Client::builder().no_proxy().build()?;
    let mut gone = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // The port the browser chose, and its own address there.
        let Ok(port) = std::fs::read_to_string(profile.join("DevToolsActivePort")) else { continue };
        let mut lines = port.lines();
        let (Some(port), Some(path)) = (lines.next(), lines.next()) else { continue };
        // Only looked at from outside until the person is through: which pages are open.
        let r = match http.get(format!("http://127.0.0.1:{port}/json/list")).timeout(std::time::Duration::from_secs(3)).send().await {
            Ok(r) => r,
            Err(e) => {
                // The window was closed: nobody answers at its port anymore. (Windows takes 2 s to
                // say so: asked again only while the browser itself still runs, or is just slow.)
                gone += 1;
                if gone > 6 || (ended.load(Relaxed) && !e.is_timeout()) {
                    return Err(anyhow!(CLOSED));
                }
                continue;
            }
        };
        gone = 0;
        let Ok(pages) = r.json::<Value>().await else { continue };
        if !pages.as_array().is_some_and(|p| p.iter().any(|p| p["url"].as_str().is_some_and(|u| u.starts_with(done)))) {
            continue;
        }
        let cookies = cookies_of(&format!("ws://127.0.0.1:{port}{path}")).await?;
        let host = done.split("//").nth(1).unwrap_or("").split([':', '/']).next().unwrap_or("");
        let line: Vec<(String, String)> = cookies
            .iter()
            .filter(|c| c["domain"].as_str().is_some_and(|d| d.trim_start_matches('.') == host || (d.starts_with('.') && host.ends_with(d))))
            .filter_map(|c| Some((c["name"].as_str()?.to_string(), c["value"].as_str()?.to_string())))
            .collect();
        if need.iter().all(|n| line.iter().any(|(c, _)| c == n)) {
            close(&format!("ws://127.0.0.1:{port}{path}")).await;
            return Ok(line.into_iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; "));
        }
    }
}

/// Closes the browser's window, as its own button does.
#[cfg(not(target_os = "android"))]
async fn close(ws: &str) {
    use futures_util::SinkExt;
    if let Ok((mut s, _)) = tokio_tungstenite::connect_async(ws).await {
        let _ = s.send(tokio_tungstenite::tungstenite::Message::text(r#"{"id":2,"method":"Browser.close"}"#)).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}

/// The browser's cookies, through its DevTools socket (`Storage.getCookies`).
#[cfg(not(target_os = "android"))]
async fn cookies_of(ws: &str) -> Result<Vec<serde_json::Value>> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let (mut s, _) = tokio_tungstenite::connect_async(ws).await?;
    s.send(Message::text(r#"{"id":1,"method":"Storage.getCookies"}"#)).await?;
    let answer = async {
        while let Some(m) = s.next().await {
            if let Message::Text(t) = m? {
                let v: serde_json::Value = serde_json::from_str(&t)?;
                if v["id"] == 1 {
                    return Ok(v["result"]["cookies"].as_array().cloned().unwrap_or_default());
                }
            }
        }
        anyhow::bail!("the browser didn't answer")
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), answer).await?
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_only_what_signs_in() {
        let c = |name: &str, value: &str| Cookie { host: ".youtube.com".into(), name: name.into(), value: value.into() };
        let mut all = vec![c("__Secure-3PSID", "old"), c("PREF", "x"), c("SID", "s"), c("__Secure-3PSID", "a"), c("__Secure-3PAPISID", "b")];
        assert_eq!(Service::YouTube.session(&all), None, "half a session is none");
        all.push(c("__Secure-3PSIDTS", "c"));
        assert_eq!(Service::YouTube.session(&all).unwrap(), "__Secure-3PSID=a; __Secure-3PAPISID=b; __Secure-3PSIDTS=c");
        // SoundCloud's token says when it ran out; what renews it stays the browser's.
        let token = |exp: u64| {
            use base64::Engine;
            format!("h.{}.s", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{{\"exp\":{exp}}}")))
        };
        let sc = |t: &str| Service::SoundCloud.session(&[c("oauth_token", t), c("oauth_refresh_token", "theirs")]);
        assert_eq!(sc(&token(1_700_000_000)), None);
        assert_eq!(sc(&token(4_000_000_000)).unwrap(), format!("oauth_token={}", token(4_000_000_000)));
        assert_eq!(sc(""), None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_session_goes_on_with_the_browsers_newer_key() {
        use crate::core::ytaccount::Account;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".mozilla/firefox/me.default");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.parent().unwrap().join("profiles.ini"), "[Profile0]\nName=me\nIsRelative=1\nPath=me.default\nDefault=1\n").unwrap();
        let db = rusqlite::Connection::open(root.join("cookies.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE moz_cookies(name TEXT, value TEXT, host TEXT, originAttributes TEXT, creationTime INTEGER)").unwrap();
        for (name, value) in [("__Secure-3PSID", "s"), ("__Secure-3PAPISID", "me"), ("__Secure-3PSIDTS", "new")] {
            db.execute("INSERT INTO moz_cookies VALUES(?1, ?2, '.youtube.com', '', 1)", [name, value]).unwrap();
        }
        let look = || Reader::quiet(Browser::by_desktop_file("firefox.desktop", dir.path()).unwrap(), "youtube.com");
        let kept = |who: &str| Account::from_cookies(&format!("__Secure-3PSID=s; __Secure-3PAPISID={who}; __Secure-3PSIDTS=old")).unwrap();
        let on = renewed_in(&mut look(), &kept("me")).await.unwrap();
        assert!(on.cookie_header().contains("3PSIDTS=new"));
        assert!(renewed_in(&mut look(), &on).await.is_none(), "that's the newest");
        assert!(renewed_in(&mut look(), &kept("someone-else")).await.is_none());
    }

    /// `cargo test -- --ignored --exact …the_browsers_session_opens_the_library`: with the
    /// session bus and a config folder of its own, on a computer whose browser is signed in to
    /// YouTube Music. Reads, changes nothing, and says counts only.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn the_browsers_session_opens_the_library() {
        let mut look = Look::new(Service::YouTube).expect("a browser Liquify can read");
        let found = look.now().await.unwrap();
        println!("{}: {} profiles signed in", look.browser(), found.len());
        let yt = crate::core::youtube::YouTube::new();
        let name = yt.sign_in(&found[0].1.cookies).await.unwrap();
        println!("signed in, has a name: {}", !name.is_empty());
        for tab in ["playlists", "albums", "artists"] {
            println!("library {tab}: {}", yt.library(tab).await.map_or_else(|e| format!("{e:#}"), |v| v.len().to_string()));
        }
        yt.sign_out();
    }

    /// `LIQUIFY_TEST_BROWSER=<chromium> cargo test -- --ignored a_browser_hands_over`: the
    /// way through a browser's window, against a page of the test's own that sets cookies.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore]
    async fn a_browser_hands_over_its_session() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let browser = std::env::var("LIQUIFY_TEST_BROWSER").expect("LIQUIFY_TEST_BROWSER");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&b[..n]).to_string();
                let r = if req.starts_with("GET /start") {
                    "HTTP/1.1 302 Found\r\nLocation: /music/\r\nSet-Cookie: SAPISID=abc; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nSet-Cookie: LOGIN_INFO=x:y; Path=/\r\nContent-Type: text/html\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi"
                };
                let _ = s.write_all(r.as_bytes()).await;
            }
        });
        // The browser itself, and one that starts its window in another process and ends (as
        // Edge can): that isn't the window being closed.
        let dir = tempfile::tempdir().unwrap();
        let launcher = dir.path().join("launcher");
        std::fs::write(&launcher, format!("#!/bin/sh\nsetsid {browser} \"$@\" >/dev/null 2>&1 &\n")).unwrap();
        std::fs::set_permissions(&launcher, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        for b in [std::path::PathBuf::from(&browser), launcher] {
            let got = in_browser_at(&b, &format!("{at}/start"), &format!("{at}/music/"), &["SAPISID", "LOGIN_INFO"], &["--headless=new"]).await.unwrap();
            let mut got: Vec<&str> = got.split("; ").collect();
            got.sort();
            assert_eq!(got, ["LOGIN_INFO=x:y", "SAPISID=abc"]);
        }
        // Closed before that: known within a moment.
        let closed = dir.path().join("closed");
        std::fs::write(&closed, format!("#!/bin/sh\nexec timeout 4 {browser} \"$@\"\n")).unwrap();
        std::fs::set_permissions(&closed, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let from = std::time::Instant::now();
        let got = in_browser_at(&closed, &format!("{at}/start"), &format!("{at}/never/"), &["SAPISID"], &["--headless=new"]).await;
        assert_eq!(got.unwrap_err().to_string(), CLOSED);
        assert!(from.elapsed().as_secs() < 8, "{:?}", from.elapsed());
    }
}
