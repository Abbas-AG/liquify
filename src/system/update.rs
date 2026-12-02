//! Updates. Liquify asks GitHub for its latest release, quietly (45 s after
//! starting, then about once a day; switch it off in Settings → About), and
//! offers a newer one. In the Flatpak, Update downloads the new bundle, has
//! the system's flatpak install it over this one and restarts Liquify; other
//! installs (the Arch package, a build from source) get the release page.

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
    /// The Flatpak bundle (`*.flatpak` asset).
    pub bundle: Option<String>,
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
    if v["draft"] == true || v["prerelease"] == true {
        return None;
    }
    let tag = v["tag_name"].as_str()?.strip_prefix(TAG_PREFIX)?;
    let bundle = v["assets"].as_array().into_iter().flatten().find_map(|a| {
        let name = a["name"].as_str()?;
        name.ends_with(".flatpak").then(|| a["browser_download_url"].as_str()).flatten().map(str::to_string)
    });
    let summary = v["body"].as_str().unwrap_or("").lines().map(|l| l.trim().trim_start_matches(['#', '*', '-', ' '])).find(|l| !l.is_empty()).unwrap_or("").chars().take(140).collect();
    Some(Release {
        version: tag.to_string(),
        summary,
        page: v["html_url"].as_str().map(str::to_string).unwrap_or_else(|| format!("https://github.com/{REPO}/releases")),
        bundle,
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

/// Inside the Flatpak, and able to install over it.
pub fn can_install() -> bool {
    super::sandbox::in_flatpak()
}

/// Whether this Flatpak is a per-user installation (else system-wide).
fn user_install() -> bool {
    let info = std::fs::read_to_string("/.flatpak-info").unwrap_or_default();
    let home = std::env::var("HOME").unwrap_or_default();
    info.lines().find_map(|l| l.strip_prefix("app-path=")).is_some_and(|p| !home.is_empty() && p.starts_with(&home))
}

/// Downloads the new bundle and installs it over this Flatpak (the host's
/// flatpak, which keeps Liquify's data). `progress` gets 0..=100.
pub async fn install(http: &reqwest::Client, rel: &Release, progress: impl Fn(u8)) -> Result<()> {
    let id = super::sandbox::flatpak_id().ok_or_else(|| anyhow!("not running as a Flatpak"))?;
    let url = rel.bundle.as_deref().ok_or_else(|| anyhow!("this release has no Flatpak bundle"))?;
    // Liquify's cache directory has the same path on the host.
    let dir = crate::core::config::cache_dir().join("update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("liquify-{}.flatpak", rel.version));
    let mut resp = http.get(url).timeout(Duration::from_secs(900)).send().await.context("couldn't download the update")?;
    if !resp.status().is_success() {
        bail!("the update download failed: HTTP {}", resp.status());
    }
    let total = resp.content_length().unwrap_or(0);
    let mut got: u64 = 0;
    let mut out = Vec::with_capacity(total as usize);
    while let Some(chunk) = resp.chunk().await? {
        got += chunk.len() as u64;
        out.extend_from_slice(&chunk);
        if total > 0 {
            progress((got * 100 / total).min(100) as u8);
        }
    }
    std::fs::write(&file, &out)?;
    let scope = if user_install() { "--user" } else { "--system" };
    let path = file.to_string_lossy().into_owned();
    let status = tokio::task::spawn_blocking(move || {
        std::process::Command::new("flatpak-spawn").args(["--host", "flatpak", "install", scope, "--noninteractive", "--reinstall", "-y", &path]).status()
    })
    .await??;
    let _ = std::fs::remove_dir_all(&dir);
    if !status.success() {
        bail!("flatpak couldn't install the update (exit {})", status.code().unwrap_or(-1));
    }
    log::info!("installed Liquify {} over {id}", rel.version);
    Ok(())
}

/// Starts the freshly installed Liquify a moment after this one has quit.
pub fn relaunch() {
    if let Some(id) = super::sandbox::flatpak_id() {
        let _ = std::process::Command::new("flatpak-spawn").args(["--host", "sh", "-c", &format!("sleep 1.5; exec flatpak run {id}")]).spawn();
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
    #[test]
    fn release_json_is_read() {
        // A classic-line release isn't Frozen's.
        assert!(release_of(&serde_json::json!({"tag_name": "v6.2.0"})).is_none());
        let v = serde_json::json!({"tag_name": "frozen-v5.7.0", "html_url": "https://github.com/x/y/releases/tag/frozen-v5.7.0", "body": "## Smoother sliders\nmore",
            "assets": [{"name": "liquify.flatpak", "browser_download_url": "https://example/liquify.flatpak"}, {"name": "x.zst", "browser_download_url": "z"}]});
        let r = release_of(&v).unwrap();
        assert_eq!((r.version.as_str(), r.summary.as_str(), r.bundle.as_deref()), ("5.7.0", "Smoother sliders", Some("https://example/liquify.flatpak")));
        assert!(release_of(&serde_json::json!({"tag_name": "frozen-v9", "draft": true})).is_none());
    }
}
