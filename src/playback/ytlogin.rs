//! Signing in to YouTube Music: Google's own sign-in page in a window, and the session it
//! leaves (the cookies of music.youtube.com) for core/ytaccount.rs. The window is
//! Liquify's web component on Linux and on Android, with a profile that's gone with it;
//! where that isn't (Windows), it's a window of the browser that's there already (Edge or
//! Chrome), with a profile of its own, read through the browser's DevTools port.

use anyhow::{Result, anyhow};

/// Where the sign-in starts: Google's page, then on to YouTube Music.
const GOOGLE: &str = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&uilel=3&passive=true&hl=en&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26hl%3Den%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F%26feature%3D__FEATURE__";

/// Opens the sign-in and waits for the person: the session as a `Cookie:` line.
pub async fn sign_in() -> Result<String> {
    #[cfg(not(any(windows, target_os = "android")))]
    let component = super::webplayer::player_binary().is_some();
    #[cfg(target_os = "android")]
    let component = true;
    #[cfg(not(windows))]
    if component {
        return in_component().await;
    }
    #[cfg(not(target_os = "android"))]
    return in_browser().await;
    #[cfg(target_os = "android")]
    unreachable!()
}

#[cfg(not(windows))]
async fn in_component() -> Result<String> {
    use super::webplayer::{Mode, WebPlayer, WebStatus};
    use crate::core::config;
    use std::sync::Arc;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<Option<String>>>();
    let gone = tx.clone();
    let w = WebPlayer::start(
        None,
        config::data_dir().join("ytmusic"),
        config::cache_dir().join("ytmusic"),
        Mode::SignIn { url: GOOGLE.into(), show: true, hidden: false },
        false,
        false,
        None,
        100,
        Arc::new(move |v| {
            if v["type"] == "yt_session" {
                // (No cookies: Google turned Liquify's window away.)
                let _ = tx.send(Some(v["cookie"].as_str().map(str::to_string)));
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
        Some(Some(cookies)) => Ok(cookies),
        #[cfg(not(target_os = "android"))]
        Some(None) => {
            log::info!("Google turned Liquify's sign-in window away; going on in the browser");
            in_browser().await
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
async fn in_browser() -> Result<String> {
    let browser = browser().ok_or_else(|| anyhow!("Signing in to YouTube Music needs Microsoft Edge or Google Chrome"))?;
    in_browser_at(&browser, GOOGLE, "https://music.youtube.com", &["SAPISID", "LOGIN_INFO"], &[]).await
}

/// `start` in a window of `browser` (a profile of its own, removed afterwards) until it
/// shows a page under `done` and has the cookies `need` for it: all of them there.
#[cfg(not(target_os = "android"))]
async fn in_browser_at(browser: &std::path::Path, start: &str, done: &str, need: &[&str], extra: &[&str]) -> Result<String> {
    let profile = crate::core::config::cache_dir().join(format!("google-sign-in-{}", std::process::id()));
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
    let r = tokio::select! {
        r = session_in(&profile, done, need) => r,
        // (Some start their window in another process and end: closed is when it doesn't
        // answer either, see `session_in`. None came up at all:)
        _ = async {
            let _ = child.wait().await;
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
async fn session_in(profile: &std::path::Path, done: &str, need: &[&str]) -> Result<String> {
    use serde_json::Value;
    let http = reqwest::Client::new();
    let mut gone = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // The port the browser chose, and its own address there.
        let Ok(port) = std::fs::read_to_string(profile.join("DevToolsActivePort")) else { continue };
        let mut lines = port.lines();
        let (Some(port), Some(path)) = (lines.next(), lines.next()) else { continue };
        // Only looked at from outside until the person is through: which pages are open.
        let Ok(r) = http.get(format!("http://127.0.0.1:{port}/json/list")).timeout(std::time::Duration::from_secs(3)).send().await else {
            // The window was closed: nobody answers at its port anymore (asked for 3 s).
            gone += 1;
            if gone > 6 {
                return Err(anyhow!(CLOSED));
            }
            continue;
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
            .filter(|c| c["domain"].as_str().is_some_and(|d| d == host || (d.starts_with('.') && host.ends_with(d))))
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
            let got = super::in_browser_at(&b, &format!("{at}/start"), &format!("{at}/music/"), &["SAPISID", "LOGIN_INFO"], &["--headless=new"]).await.unwrap();
            let mut got: Vec<&str> = got.split("; ").collect();
            got.sort();
            assert_eq!(got, ["LOGIN_INFO=x:y", "SAPISID=abc"]);
        }
    }
}
