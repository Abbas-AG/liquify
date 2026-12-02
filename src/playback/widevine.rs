//! Google Widevine CDM management for the built-in Spotify web player.
//!
//! Spotify's web player streams DRM-protected audio, so the browser engine
//! needs Google's Widevine module. Liquify obtains it the same way Firefox
//! does: it asks Mozilla's GMP update service which version is current, then
//! downloads Google's signed component package from Google's servers and
//! checks it against the SHA-512 hash from that update service. Nothing
//! about Widevine is bypassed or modified; the module is used as shipped.

// Android plays protected media through the system's Widevine (MediaDrm) in the WebView:
// nothing is downloaded there, and the downloader is unused.
#![cfg_attr(target_os = "android", allow(dead_code, unused_imports))]

use crate::core::config;
use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha512};
use std::path::{Path, PathBuf};
use std::time::Duration;

const UPDATE_URL: &str = "https://aus5.mozilla.org/update/3/GMP/140.0/20250101000000/Linux_x86_64-gcc3/en-US/release/default/default/default/update.xml";

pub fn root() -> PathBuf {
    config::data_dir().join("widevine")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub urls: Vec<String>,
    pub sha512: String,
    pub size: u64,
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(tag[start..end].replace("&amp;", "&"))
}

/// Parse the `gmp-widevinecdm` entry of Mozilla's GMP update XML.
pub fn parse_update(xml: &str) -> Option<Release> {
    let at = xml.find("id=\"gmp-widevinecdm\"")?;
    let tag_start = xml[..at].rfind('<')?;
    let tag_end = at + xml[at..].find('>')?;
    let tag = &xml[tag_start..=tag_end];
    let mut urls = vec![attr(tag, "URL")?];
    let block_end = xml[tag_end..].find("</addon>").map(|e| tag_end + e).unwrap_or(xml.len());
    let mut rest = &xml[tag_end..block_end];
    while let Some(m) = rest.find("<mirror") {
        let end = rest[m..].find('>').map(|e| m + e).unwrap_or(rest.len());
        if let Some(u) = attr(&rest[m..end], "URL") {
            urls.push(u);
        }
        rest = &rest[end..];
    }
    let hash_fn = attr(tag, "hashFunction")?;
    if hash_fn != "sha512" {
        return None;
    }
    Some(Release {
        version: attr(tag, "version")?,
        urls: urls.into_iter().filter(|u| u.starts_with("https://")).collect(),
        sha512: attr(tag, "hashValue")?.to_ascii_lowercase(),
        size: attr(tag, "size").and_then(|s| s.parse().ok()).unwrap_or(0),
    })
}

/// Strip the CRX3 header (magic "Cr24", version 3, header length) and return the ZIP payload.
pub fn crx3_payload(crx: &[u8]) -> Result<&[u8]> {
    if crx.len() < 12 || &crx[0..4] != b"Cr24" {
        bail!("not a CRX package");
    }
    let version = u32::from_le_bytes(crx[4..8].try_into().unwrap());
    if version != 3 {
        bail!("unsupported CRX version {version}");
    }
    let header_len = u32::from_le_bytes(crx[8..12].try_into().unwrap()) as usize;
    let start = 12 + header_len;
    if crx.len() < start + 4 || &crx[start..start + 4] != b"PK\x03\x04" {
        bail!("CRX payload is not a ZIP archive");
    }
    Ok(&crx[start..])
}

/// Installed module path (newest version), if any.
/// Android: the system's Widevine (MediaDrm), always there.
#[cfg(target_os = "android")]
pub fn installed() -> Option<(String, PathBuf)> {
    Some(("Android".into(), PathBuf::new()))
}

#[cfg(target_os = "android")]
pub async fn ensure(_http: &reqwest::Client) -> Result<PathBuf> {
    Ok(PathBuf::new())
}

#[cfg(not(target_os = "android"))]
pub fn installed() -> Option<(String, PathBuf)> {
    let mut versions: Vec<_> = std::fs::read_dir(root())
        .ok()?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let so = e.path().join("_platform_specific/linux_x64/libwidevinecdm.so");
            so.is_file().then(|| (e.file_name().to_string_lossy().into_owned(), so))
        })
        .collect();
    versions.sort_by_key(|a| version_key(&a.0));
    versions.pop()
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// Make sure a Widevine module is installed; download it if not.
#[cfg(not(target_os = "android"))]
pub async fn ensure(http: &reqwest::Client) -> Result<PathBuf> {
    if let Some((_, so)) = installed() {
        return Ok(so);
    }
    install(http).await
}

pub async fn install(http: &reqwest::Client) -> Result<PathBuf> {
    let xml = http
        .get(UPDATE_URL)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("Can't reach the Widevine update service. Check your internet connection")?
        .text()
        .await?;
    let rel = parse_update(&xml).ok_or_else(|| anyhow!("The Widevine update service didn't list a Linux module"))?;
    let mut last_err = anyhow!("no download URL");
    for url in &rel.urls {
        match download_verified(http, url, &rel).await {
            Ok(bytes) => return unpack(&bytes, &rel.version),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

async fn download_verified(http: &reqwest::Client, url: &str, rel: &Release) -> Result<Vec<u8>> {
    let resp = http.get(url).timeout(Duration::from_secs(300)).send().await?;
    if !resp.status().is_success() {
        bail!("Widevine download failed: HTTP {}", resp.status());
    }
    let bytes = resp.bytes().await?.to_vec();
    let got = hex(&Sha512::digest(&bytes));
    if got != rel.sha512 {
        bail!("Widevine download failed its integrity check (SHA-512 mismatch)");
    }
    Ok(bytes)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unpack(crx: &[u8], version: &str) -> Result<PathBuf> {
    if !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
        bail!("unexpected Widevine version string");
    }
    let zip = crx3_payload(crx)?;
    let dest = root().join(version);
    let staging = root().join(format!(".staging-{version}"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    unzip(zip, &staging).context("couldn't unpack Widevine")?;
    if !staging.join("_platform_specific/linux_x64/libwidevinecdm.so").is_file() {
        bail!("Widevine package didn't contain the Linux module");
    }
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&staging, &dest)?;
    // Keep only the version we just installed.
    if let Ok(rd) = std::fs::read_dir(root()) {
        for e in rd.flatten() {
            if e.path() != dest {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(dest.join("_platform_specific/linux_x64/libwidevinecdm.so"))
}

pub fn version_of(path: &Path) -> Option<String> {
    path.ancestors().nth(3).and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?><updates><addons>
      <addon id="gmp-gmpopenh264" URL="https://x/openh264.zip" hashFunction="sha512" hashValue="aa" size="1" version="2"/>
      <addon id="gmp-widevinecdm" URL="https://edgedl.me.gvt1.com/edgedl/release2/chrome_component/x/oimom_4.10.3050.0_linux.crx3" hashFunction="sha512" hashValue="E578ABC" size="21685984" version="4.10.3050.0">
        <mirror URL="https://www.google.com/dl/release2/chrome_component/x/oimom_4.10.3050.0_linux.crx3"/>
        <mirror URL="http://insecure.example/cdm.crx3"/>
      </addon></addons></updates>"#;

    #[test]
    fn parses_mozilla_gmp_update() {
        let r = parse_update(XML).unwrap();
        assert_eq!(r.version, "4.10.3050.0");
        assert_eq!(r.sha512, "e578abc");
        assert_eq!(r.size, 21685984);
        assert_eq!(r.urls.len(), 2, "plain-http mirror is dropped");
        assert!(r.urls[0].contains("edgedl.me.gvt1.com"));
        assert!(parse_update("<updates/>").is_none());
    }

    #[test]
    fn crx3_header() {
        let mut crx = b"Cr24".to_vec();
        crx.extend(3u32.to_le_bytes());
        crx.extend(5u32.to_le_bytes());
        crx.extend(b"HEADR");
        crx.extend(b"PK\x03\x04rest");
        assert_eq!(crx3_payload(&crx).unwrap(), b"PK\x03\x04rest");
        assert!(crx3_payload(b"PK\x03\x04").is_err());
        let mut v2 = crx.clone();
        v2[4] = 2;
        assert!(crx3_payload(&v2).is_err());
    }

    #[test]
    fn version_from_path() {
        let p = Path::new("/d/widevine/4.10.3050.0/_platform_specific/linux_x64/libwidevinecdm.so");
        assert_eq!(version_of(p).as_deref(), Some("4.10.3050.0"));
        assert!(version_key("4.10.3050.0") > version_key("4.9.9999.0"));
    }
}

#[cfg(test)]
mod live {
    /// Real download + hash check + unpack (network). Run with:
    ///   LIQUIFY_WV_TEST_DIR=/tmp/x cargo test -- --ignored downloads_and_verifies_real_widevine
    #[tokio::test]
    #[ignore]
    async fn downloads_and_verifies_real_widevine() {
        let dir = std::env::var("LIQUIFY_WV_TEST_DIR").expect("set LIQUIFY_WV_TEST_DIR");
        // SAFETY: test-only, before other threads use XDG paths.
        unsafe { std::env::set_var("XDG_DATA_HOME", &dir) };
        crate::install_crypto_provider();
        let http = crate::http_client_builder().build().unwrap_or_default();
        let so = super::install(&http).await.expect("install");
        assert!(so.is_file(), "{}", so.display());
        assert!(so.starts_with(&dir));
        let (v, p) = super::installed().unwrap();
        assert_eq!(p, so);
        println!("INSTALLED {v} {}", so.display());
    }
}

/// Unpacks a zip archive into `dest` (stored and deflated entries, which is
/// what the Widevine package uses). Built in, so nothing like bsdtar has to
/// be installed. Entry names that would leave `dest` are refused, and the
/// total size is capped.
fn unzip(zip: &[u8], dest: &std::path::Path) -> Result<()> {
    use std::io::Read;
    let u16_at = |o: usize| -> Result<u16> { zip.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(|| anyhow::anyhow!("truncated zip")) };
    let u32_at = |o: usize| -> Result<u32> { zip.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| anyhow::anyhow!("truncated zip")) };
    // End of central directory: the last record, within 64 KiB of the end.
    let lo = zip.len().saturating_sub(65_557);
    let eocd = (lo..zip.len().saturating_sub(21)).rev().find(|&i| zip[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06])).ok_or_else(|| anyhow::anyhow!("not a zip archive"))?;
    let entries = u16_at(eocd + 10)? as usize;
    let mut at = u32_at(eocd + 16)? as usize;
    let mut total: u64 = 0;
    for _ in 0..entries {
        if u32_at(at)? != 0x0201_4b50 {
            bail!("bad zip directory");
        }
        let method = u16_at(at + 10)?;
        let csize = u32_at(at + 20)? as usize;
        let usize_ = u32_at(at + 24)? as u64;
        let (nlen, elen, clen) = (u16_at(at + 28)? as usize, u16_at(at + 30)? as usize, u16_at(at + 32)? as usize);
        let local = u32_at(at + 42)? as usize;
        let name = std::str::from_utf8(zip.get(at + 46..at + 46 + nlen).ok_or_else(|| anyhow::anyhow!("truncated zip"))?)?.to_string();
        at += 46 + nlen + elen + clen;
        if name.starts_with('/') || name.contains('\\') || name.split('/').any(|c| c == "..") {
            bail!("unsafe path in zip: {name}");
        }
        let path = dest.join(&name);
        if name.ends_with('/') {
            std::fs::create_dir_all(&path)?;
            continue;
        }
        total += usize_;
        if total > 256 * 1024 * 1024 {
            bail!("zip too large");
        }
        if u32_at(local)? != 0x0403_4b50 {
            bail!("bad zip entry");
        }
        let data_at = local + 30 + u16_at(local + 26)? as usize + u16_at(local + 28)? as usize;
        let raw = zip.get(data_at..data_at + csize).ok_or_else(|| anyhow::anyhow!("truncated zip"))?;
        let bytes = match method {
            0 => raw.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(usize_ as usize);
                flate2::read::DeflateDecoder::new(raw).take(usize_ + 1).read_to_end(&mut out)?;
                out
            }
            m => bail!("unsupported zip compression {m}"),
        };
        if bytes.len() as u64 != usize_ {
            bail!("zip entry {name} has the wrong size");
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod unzip_tests {
    #[test]
    fn unpacks_stored_and_deflated_entries_and_refuses_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("_platform_specific/linux_x64")).unwrap();
        std::fs::write(src.join("manifest.json"), b"{\"version\":\"1\"}").unwrap();
        std::fs::write(src.join("_platform_specific/linux_x64/libwidevinecdm.so"), vec![7u8; 100_000]).unwrap();
        let zip = dir.path().join("a.zip");
        // python's zipfile (stdlib) builds the fixture: deflated + stored entries.
        let ok = std::process::Command::new("python3")
            .args(["-I", "-c", "import sys,zipfile,os; z=zipfile.ZipFile(sys.argv[1],'w'); os.chdir(sys.argv[2]); z.write('manifest.json', compress_type=zipfile.ZIP_STORED); z.write('_platform_specific/linux_x64/libwidevinecdm.so', compress_type=zipfile.ZIP_DEFLATED); z.close()"])
            .arg(&zip)
            .arg(&src)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return; // no python3 here
        }
        let out = dir.path().join("out");
        super::unzip(&std::fs::read(&zip).unwrap(), &out).unwrap();
        assert_eq!(std::fs::read(out.join("_platform_specific/linux_x64/libwidevinecdm.so")).unwrap(), vec![7u8; 100_000]);
        assert_eq!(std::fs::read(out.join("manifest.json")).unwrap(), b"{\"version\":\"1\"}");
        let evil = dir.path().join("evil.zip");
        let _ = std::process::Command::new("python3").args(["-I", "-c", "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1],'w'); z.writestr('../x', b'no'); z.close()"]).arg(&evil).status();
        assert!(super::unzip(&std::fs::read(&evil).unwrap(), &dir.path().join("o2")).is_err());
    }
}
