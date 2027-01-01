//! Updates. Liquify asks GitHub for its latest release, quietly (45 s after
//! starting, then about once a day; switch it off in Settings → About), and
//! offers a newer one. Update downloads the release's own file for this install and
//! installs it, then Liquify restarts into it:
//!
//! - the Flatpak: the bundle, installed over this one by the system's flatpak;
//! - the Arch package: the package, installed by pacman (the system asks for the password);
//! - Windows: liquify.exe, put in place of the running one (Windows lets a running program
//!   be renamed, not replaced: the old one is renamed aside and removed at the next start);
//! - Android: the APK, handed to the system's installer (which asks first).
//!
//! A build from source gets the release page, and so does the portable Windows copy (what
//! installed it updates it, so it doesn't look for updates by itself).

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::time::Duration;

/// Where releases are published.
pub const REPO: &str = "Abbas-AG/liquify";

/// Liquify Frozen is a release line of its own, which started again at 0.1.0: its releases
/// are tagged `frozen-v<version>`. The classic line's `v6.x` tags are never offered to it
/// (they would look newer and take Frozen back).
const TAG_PREFIX: &str = "frozen-v";

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    /// The first line of the release notes.
    pub summary: String,
    pub page: String,
    /// The file this install updates from (see [`Install`]), if the release has one.
    pub bundle: Option<String>,
    /// GitHub's SHA-256 of that file (hex), checked before it's installed.
    pub sha256: Option<String>,
}

/// How this Liquify updates itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    Flatpak,
    Arch,
    Windows,
    Android,
    /// A build from source, or the portable Windows copy: the release page.
    Page,
}

impl Install {
    /// The release asset it takes.
    fn asset(self, name: &str) -> bool {
        match self {
            Self::Flatpak => name.ends_with(".flatpak"),
            Self::Arch => name.ends_with(".pkg.tar.zst"),
            Self::Windows => name.ends_with(".exe"),
            Self::Android => name.ends_with(".apk"),
            Self::Page => false,
        }
    }
}

/// This Liquify's kind of install.
pub fn how() -> Install {
    if cfg!(target_os = "android") {
        Install::Android
    } else if cfg!(windows) {
        if portable() { Install::Page } else { Install::Windows }
    } else if super::sandbox::in_flatpak() {
        Install::Flatpak
    } else if std::env::current_exe().ok().and_then(|e| std::fs::canonicalize(e).ok()).is_some_and(|e| e == std::path::Path::new("/usr/bin/liquify"))
        && std::fs::read_dir("/var/lib/pacman/local").is_ok_and(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("liquify-1:")))
    {
        Install::Arch
    } else {
        Install::Page
    }
}

/// Windows: this liquify.exe stays where it is, without setting itself up or updating itself:
/// a file named `liquify.portable` is beside it (package managers' zip), or LIQUIFY_NO_INSTALL is set.
pub fn portable() -> bool {
    std::env::var_os("LIQUIFY_NO_INSTALL").is_some() || std::env::current_exe().is_ok_and(|e| marked_portable(&e))
}

fn marked_portable(exe: &std::path::Path) -> bool {
    exe.with_file_name("liquify.portable").exists()
}

fn parts(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches(['v', 'V']).split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect()
}

/// `latest` is a newer version than `current` (x.y.z, a leading v allowed).
pub fn newer(latest: &str, current: &str) -> bool {
    let (mut a, mut b) = (parts(latest), parts(current));
    a.resize(3, 0);
    b.resize(3, 0);
    a > b
}

pub fn release_of(v: &Value) -> Option<Release> {
    release_for(v, how())
}

fn release_for(v: &Value, install: Install) -> Option<Release> {
    if v["draft"] == true || v["prerelease"] == true {
        return None;
    }
    let tag = v["tag_name"].as_str()?.strip_prefix(TAG_PREFIX)?;
    let asset = v["assets"].as_array().into_iter().flatten().find(|a| a["name"].as_str().is_some_and(|n| install.asset(n)));
    let field = |k: &str| asset.and_then(|a| a[k].as_str());
    let bundle = field("browser_download_url").map(str::to_string);
    let sha256 = field("digest").and_then(|d| d.strip_prefix("sha256:")).map(str::to_string);
    let summary = v["body"].as_str().unwrap_or("").lines().map(|l| l.trim().trim_start_matches(['#', '*', '-', ' '])).find(|l| !l.is_empty()).unwrap_or("").replace("**", "").chars().take(140).collect();
    Some(Release {
        version: tag.to_string(),
        summary,
        page: v["html_url"].as_str().map(str::to_string).unwrap_or_else(|| format!("https://github.com/{REPO}/releases")),
        bundle,
        sha256,
    })
}

/// The newest Frozen release, when it's newer than this Liquify. (Not `releases/latest`:
/// that is the newest of either line.)
pub async fn check(http: &reqwest::Client) -> Result<Option<Release>> {
    let resp = http
        .get(format!("https://api.github.com/repos/{REPO}/releases?per_page=30"))
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("couldn't reach GitHub")?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None); // nothing released yet
    }
    if !resp.status().is_success() {
        bail!("GitHub answered {}", resp.status());
    }
    let v: Value = resp.json().await?;
    let newest = v.as_array().into_iter().flatten().filter_map(release_of).fold(None::<Release>, |best, r| match best {
        Some(b) if !newer(&r.version, &b.version) => Some(b),
        _ => Some(r),
    });
    Ok(newest.filter(|r| newer(&r.version, env!("CARGO_PKG_VERSION"))))
}

/// Able to install an update by itself (else the release page opens).
pub fn can_install() -> bool {
    how() != Install::Page
}

/// Whether this Flatpak is a per-user installation (else system-wide).
fn user_install() -> bool {
    let info = std::fs::read_to_string("/.flatpak-info").unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    info.lines().find_map(|l| l.strip_prefix("app-path=")).is_some_and(|p| !home.is_empty() && p.starts_with(&home))
}

/// `url` into `file` (straight to the disk: up to ~115 MB), and whether it's the file GitHub
/// has (`sha256`): a damaged one is never installed.
async fn download(http: &reqwest::Client, url: &str, sha256: Option<&str>, file: &std::path::Path, progress: impl Fn(u8)) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let mut resp = http.get(url).timeout(Duration::from_secs(900)).send().await.context("couldn't download the update")?;
    if !resp.status().is_success() {
        bail!("the update download failed: HTTP {}", resp.status());
    }
    let total = resp.content_length().unwrap_or(0);
    let mut got: u64 = 0;
    let mut out = std::fs::File::create(file)?;
    let mut hash = Sha256::new();
    while let Some(chunk) = resp.chunk().await? {
        got += chunk.len() as u64;
        hash.update(&chunk);
        out.write_all(&chunk)?;
        if total > 0 {
            progress((got * 100 / total).min(100) as u8);
        }
    }
    if total > 0 && got != total {
        bail!("the update download was cut short");
    }
    if sha256.is_some_and(|want| !want.eq_ignore_ascii_case(&format!("{:x}", hash.finalize()))) {
        bail!("the update arrived damaged; try again");
    }
    Ok(())
}

/// Downloads this install's file of `rel` and installs it (see the top of this file).
/// `progress` gets 0..=100.
pub async fn install(http: &reqwest::Client, rel: &Release, progress: impl Fn(u8)) -> Result<()> {
    let how = how();
    let url = rel.bundle.as_deref().ok_or_else(|| anyhow!("this release has nothing for this install"))?;
    // (Liquify's cache directory has the same path on the host, for the Flatpak.)
    let dir = crate::core::config::cache_dir().join("update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let name = url.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("liquify-update");
    // (Android's installer reads it through UpdateProvider.java, by this name.)
    let file = dir.join(if how == Install::Android { "liquify.apk" } else { name });
    if let Err(e) = download(http, url, rel.sha256.as_deref(), &file, progress).await {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    let path = file.to_string_lossy().into_owned();
    match how {
        Install::Flatpak => {
            let id = super::sandbox::flatpak_id().ok_or_else(|| anyhow!("not running as a Flatpak"))?;
            let scope = if user_install() { "--user" } else { "--system" };
            let status = tokio::task::spawn_blocking(move || {
                std::process::Command::new("flatpak-spawn").args(["--host", "flatpak", "install", scope, "--noninteractive", "--reinstall", "-y", &path]).status()
            })
            .await??;
            let _ = std::fs::remove_dir_all(&dir);
            if !status.success() {
                bail!("flatpak couldn't install the update (exit {})", status.code().unwrap_or(-1));
            }
            log::info!("installed Liquify {} over {id}", rel.version);
        }
        Install::Arch => {
            // pkexec: the system's own password prompt (polkit).
            let status = tokio::task::spawn_blocking(move || std::process::Command::new("pkexec").args(["pacman", "-U", "--noconfirm", &path]).status()).await??;
            let _ = std::fs::remove_dir_all(&dir);
            match status.code() {
                Some(0) => log::info!("installed Liquify {} with pacman", rel.version),
                Some(126 | 127) => bail!("the system didn't allow it (the password was cancelled)"),
                c => bail!("pacman couldn't install the update (exit {})", c.unwrap_or(-1)),
            }
        }
        #[cfg(windows)]
        Install::Windows => {
            let exe = super::windows_install::put_update(&file)?;
            log::info!("Liquify {} is in place at {}", rel.version, exe.display());
        }
        #[cfg(target_os = "android")]
        Install::Android => crate::android_web::install_apk()?,
        _ => bail!("this install updates from the release page"),
    }
    Ok(())
}

/// Starts the freshly installed Liquify a moment after this one has quit (it asks this one
/// to go first, see instance.rs `--after-update`). Android's installer offers to open it.
pub fn relaunch() {
    match how() {
        Install::Flatpak => {
            if let Some(id) = super::sandbox::flatpak_id() {
                let _ = std::process::Command::new("flatpak-spawn").args(["--host", "sh", "-c", &format!("sleep 1.5; exec flatpak run {id}")]).spawn();
            }
        }
        Install::Arch => {
            let _ = std::process::Command::new("/usr/bin/liquify").arg("--after-update").spawn();
        }
        #[cfg(windows)]
        Install::Windows => {
            let _ = std::process::Command::new(super::windows_install::installed_exe()).arg("--after-update").spawn();
        }
        #[cfg(target_os = "android")]
        _ => crate::android_web::start_again(),
        #[cfg(not(target_os = "android"))]
        _ => {
            let _ = std::env::current_exe().and_then(|me| std::process::Command::new(me).arg("--after-update").spawn());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_compare_numerically() {
        assert!(newer("v5.10.0", "5.9.3"));
        assert!(newer("5.6.1", "5.6.0"));
        assert!(!newer("5.6.0", "5.6.0"));
        assert!(!newer("v5.5.9", "5.6.0"));
        assert!(newer("6", "5.6.0"));
    }
    #[tokio::test]
    async fn a_damaged_update_is_refused() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/liquify.exe", l.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let _ = s.read(&mut [0; 2048]).await;
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nhello").await;
            }
        });
        crate::install_crypto_provider();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        let right = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        download(&http, &url, Some(right), &file, |_| {}).await.unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"hello");
        download(&http, &url, None, &file, |_| {}).await.unwrap();
        assert!(download(&http, &url, Some(&right.replace('2', "3")), &file, |_| {}).await.is_err());
    }
    #[test]
    fn a_file_beside_the_program_makes_it_portable() {
        let dir = std::env::temp_dir().join(format!("liquify-portable-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("liquify.exe");
        assert!(!marked_portable(&exe));
        std::fs::write(dir.join("liquify.portable"), "").unwrap();
        assert!(marked_portable(&exe));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn release_json_is_read() {
        // A classic-line release isn't Frozen's.
        assert!(release_of(&serde_json::json!({"tag_name": "v6.2.0"})).is_none());
        let v = serde_json::json!({"tag_name": "frozen-v5.7.0", "html_url": "https://github.com/x/y/releases/tag/frozen-v5.7.0", "body": "- **Smoother** sliders\nmore",
            "assets": [{"name": "liquify.flatpak", "browser_download_url": "https://example/liquify.flatpak", "digest": "sha256:ab12"}, {"name": "x.zst", "browser_download_url": "z"}]});
        let r = release_for(&v, Install::Flatpak).unwrap();
        assert_eq!((r.version.as_str(), r.summary.as_str(), r.bundle.as_deref()), ("5.7.0", "Smoother sliders", Some("https://example/liquify.flatpak")));
        assert_eq!(r.sha256.as_deref(), Some("ab12"));
        // Each install takes its own file.
        let all = serde_json::json!({"tag_name": "frozen-v1.0.0", "assets": [
            {"name": "liquify.flatpak", "browser_download_url": "f"}, {"name": "liquify-frozen-1.0.0_beta-1-x86_64.pkg.tar.zst", "browser_download_url": "a"},
            {"name": "liquify.exe", "browser_download_url": "w"}, {"name": "liquify.apk", "browser_download_url": "p"}, {"name": "SHA256SUMS", "browser_download_url": "s"}]});
        for (how, want) in [(Install::Flatpak, Some("f")), (Install::Arch, Some("a")), (Install::Windows, Some("w")), (Install::Android, Some("p")), (Install::Page, None)] {
            assert_eq!(release_for(&all, how).unwrap().bundle.as_deref(), want, "{how:?}");
        }
        assert!(release_of(&serde_json::json!({"tag_name": "frozen-v9", "draft": true})).is_none());
    }
}
