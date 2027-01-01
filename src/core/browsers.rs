//! The session a person already has in their own browser, for one site: what "Sign in" takes
//! when they press it (playback/signin.rs), and after that only the newer key of the very
//! sign-in they took then (`signin::renewed`). Of the browser's cookie
//! store only the rows of that site are read, from a private copy that's gone right after,
//! and nothing of it is logged. No history, no passwords, no other site.
//!
//! Firefox keeps its cookies as they are. Chromium's browsers on Linux encrypt them with a
//! key from the desktop's keyring (KWallet, or the Secret Service of GNOME and others), which
//! asks the person first when it's locked. On Windows they lock theirs to the browser
//! itself: that's respected, and only Firefox is read there.

use anyhow::{Result, anyhow, bail};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug, PartialEq)]
pub struct Cookie {
    pub host: String,
    pub name: String,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Firefox,
    /// The name its key goes by in the keyring ("<name> Safe Storage").
    Chromium(&'static str),
}

/// A browser on this computer: its name, and where it keeps its profiles.
#[derive(Clone, Debug, PartialEq)]
pub struct Browser {
    pub name: &'static str,
    /// Web pages open in it: a sign-in started now ends up in its store.
    pub default: bool,
    kind: Kind,
    root: PathBuf,
}

/// (what its desktop file's name has in it, its name, its kind, its folders in the home
/// folder: installed, Flatpak, Snap.) The first that fits counts.
#[cfg(not(any(windows, target_os = "android")))]
const KNOWN: &[(&[&str], &str, Kind, &[&str])] = &[
    (&["librewolf"], "LibreWolf", Kind::Firefox, &[".config/librewolf/librewolf", ".librewolf", ".var/app/io.gitlab.librewolf-community/.librewolf"]),
    (&["waterfox"], "Waterfox", Kind::Firefox, &[".waterfox", ".var/app/net.waterfox.waterfox/.waterfox"]),
    (&["floorp"], "Floorp", Kind::Firefox, &[".floorp", ".var/app/one.ablaze.floorp/.floorp"]),
    (&["zen"], "Zen", Kind::Firefox, &[".config/zen", ".zen", ".var/app/app.zen_browser.zen/.zen"]),
    (
        &["firefox"],
        "Firefox",
        Kind::Firefox,
        &[".config/mozilla/firefox", ".mozilla/firefox", ".var/app/org.mozilla.firefox/.mozilla/firefox", ".var/app/org.mozilla.firefox/config/mozilla/firefox", "snap/firefox/common/.mozilla/firefox"],
    ),
    (&["brave-origin"], "Brave", Kind::Chromium("Brave"), &[".config/BraveSoftware/Brave-Origin"]),
    (
        &["brave"],
        "Brave",
        Kind::Chromium("Brave"),
        &[".config/BraveSoftware/Brave-Browser", ".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser", "snap/brave/current/.config/BraveSoftware/Brave-Browser"],
    ),
    (&["vivaldi"], "Vivaldi", Kind::Chromium("Chrome"), &[".config/vivaldi", ".var/app/com.vivaldi.Vivaldi/config/vivaldi"]),
    (&["opera"], "Opera", Kind::Chromium("Chromium"), &[".config/opera", ".var/app/com.opera.Opera/config/opera", "snap/opera/current/.config/opera"]),
    (&["edge"], "Edge", Kind::Chromium("Chromium"), &[".config/microsoft-edge", ".var/app/com.microsoft.Edge/config/microsoft-edge"]),
    (&["google-chrome", "google.chrome"], "Chrome", Kind::Chromium("Chrome"), &[".config/google-chrome", ".var/app/com.google.Chrome/config/google-chrome"]),
    (&["chromium"], "Chromium", Kind::Chromium("Chromium"), &[".config/chromium", ".var/app/org.chromium.Chromium/config/chromium", "snap/chromium/common/chromium"]),
];

impl Browser {
    /// The browser web pages open in, when its cookie store can be read here. (Not from
    /// inside a Flatpak: other programs' folders aren't there.)
    #[cfg(not(any(windows, target_os = "android")))]
    pub fn mine() -> Option<Self> {
        if crate::system::sandbox::in_flatpak() {
            return None;
        }
        let out = std::process::Command::new("xdg-settings").args(["get", "default-web-browser"]).stderr(std::process::Stdio::null()).output().ok()?;
        Self::by_desktop_file(String::from_utf8_lossy(&out.stdout).trim(), &dirs::home_dir()?)
    }

    #[cfg(not(any(windows, target_os = "android")))]
    pub(crate) fn by_desktop_file(file: &str, home: &Path) -> Option<Self> {
        let file = file.to_lowercase();
        let (_, name, kind, folders) = KNOWN.iter().find(|k| k.0.iter().any(|w| file.contains(w)))?;
        // (A Flatpak or a Snap of it goes by its own ID: that one's folder first.)
        let boxed = |f: &&str| f.starts_with(".var/app/") && file.contains(&f.split('/').nth(2).unwrap_or("?").to_lowercase());
        let (theirs, rest): (Vec<&str>, Vec<&str>) = folders.iter().partition(|f| boxed(f));
        let root = theirs.into_iter().chain(rest).map(|f| home.join(f)).find(|p| p.is_dir())?;
        Some(Self { name, default: true, kind: *kind, root })
    }

    /// Windows: Firefox (or a relative) as the default browser, or else a Firefox that's
    /// there. The others lock their cookies to themselves.
    #[cfg(windows)]
    pub fn mine() -> Option<Self> {
        let choice = crate::system::windows_shell::default_browser().unwrap_or_default().to_lowercase();
        let data = PathBuf::from(std::env::var_os("APPDATA")?);
        let known = [("firefox", "Firefox", "Mozilla/Firefox"), ("librewolf", "LibreWolf", "librewolf"), ("waterfox", "Waterfox", "Waterfox"), ("zen", "Zen", "zen")];
        let (_, name, dir) = known.into_iter().find(|b| choice.starts_with(b.0)).unwrap_or(known[0]);
        Some(Self { name, default: choice.starts_with(&name.to_lowercase()), kind: Kind::Firefox, root: data.join(dir) }).filter(|b| b.root.is_dir())
    }

    #[cfg(target_os = "android")]
    pub fn mine() -> Option<Self> {
        None
    }

    /// Its profiles, the default one first: (name, cookie store).
    fn profiles(&self) -> Vec<(String, PathBuf)> {
        let mut out: Vec<(String, PathBuf)> = match self.kind {
            Kind::Firefox => firefox_profiles(&std::fs::read_to_string(self.root.join("profiles.ini")).unwrap_or_default()).into_iter().map(|(n, p)| (n, self.root.join(p).join("cookies.sqlite"))).collect(),
            Kind::Chromium(_) => {
                let state: serde_json::Value = std::fs::read(self.root.join("Local State")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
                let mut dirs: Vec<(String, String)> =
                    state["profile"]["info_cache"].as_object().into_iter().flatten().map(|(dir, v)| (v["name"].as_str().unwrap_or(dir).to_string(), dir.clone())).collect();
                if !dirs.iter().any(|d| d.1 == "Default") {
                    dirs.push(("Default".into(), "Default".into()));
                }
                dirs.sort_by_key(|d| d.1 != "Default");
                // (Newer ones, and the profile that is the whole folder: Opera's.)
                let store = |dir: &str| ["Network/Cookies", "Cookies"].map(|f| self.root.join(dir).join(f)).into_iter().find(|p| p.is_file());
                dirs.into_iter().filter_map(|(n, d)| Some((n, store(&d).or_else(|| store(".").filter(|_| d == "Default"))?))).collect()
            }
        };
        out.retain(|(_, p)| p.is_file());
        out
    }
}

/// The profiles of a `profiles.ini`: (name, folder), the one Firefox starts with first.
fn firefox_profiles(ini: &str) -> Vec<(String, String)> {
    let (mut all, mut first) = (vec![], None);
    for section in ini.split("\n[").map(|s| s.trim_start_matches('[')) {
        let get = |k: &str| section.lines().find_map(|l| l.trim().strip_prefix(k)?.strip_prefix('=')).map(str::to_string);
        if section.starts_with("Install") {
            // (What this very installation starts with, over the older mark.)
            first = get("Default").or(first);
        } else if section.starts_with("Profile")
            && let Some(path) = get("Path")
        {
            if get("Default").as_deref() == Some("1") && first.is_none() {
                first = Some(path.clone());
            }
            all.push((get("Name").unwrap_or_else(|| path.clone()), path));
        }
    }
    all.sort_by_key(|p| Some(&p.1) != first.as_ref());
    all
}

/// `host` is `domain` itself or a part of it.
fn belongs(host: &str, domain: &str) -> bool {
    host.trim_start_matches('.') == domain || host.strip_suffix(domain).is_some_and(|h| h.ends_with('.'))
}

/// A private copy of a store, gone when it's dropped. (The browser holds the original.)
pub(super) struct Copy(PathBuf);

impl Copy {
    pub(super) fn file(&self) -> PathBuf {
        self.0.join("c")
    }

    pub(super) fn of(store: &Path, into: &Path) -> Result<Self> {
        let _ = std::fs::remove_dir_all(into); // (left by a Liquify that was killed)
        std::fs::create_dir_all(into)?;
        let me = Self(into.to_path_buf());
        #[cfg(unix)]
        std::fs::set_permissions(into, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        std::fs::copy(store, me.file())?;
        for end in ["-wal", "-journal"] {
            let beside = beside(store, end);
            if beside.is_file() {
                let _ = std::fs::copy(beside, me.0.join(format!("c{end}")));
            }
        }
        Ok(me)
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            log::warn!("a private copy couldn't be removed: {e}");
        }
    }
}

fn beside(store: &Path, end: &str) -> PathBuf {
    let mut s = store.as_os_str().to_owned();
    s.push(end);
    s.into()
}

/// When a store was last written to.
fn written(store: &Path) -> Option<SystemTime> {
    ["", "-wal"].iter().filter_map(|e| std::fs::metadata(beside(store, e)).ok()?.modified().ok()).max()
}

/// `domain`'s cookies in a copied store: (host, name, value, encrypted value), what was
/// written last at the end. Nothing else is read from it.
fn rows(copy: &Path, firefox: bool, domain: &str) -> Result<Vec<(Cookie, Vec<u8>)>> {
    let db = rusqlite::Connection::open(copy)?;
    // (Not a site's cookies inside another site, nor a Firefox container's.)
    let ask = if firefox {
        "SELECT host, name, value, x'' FROM moz_cookies WHERE originAttributes = '' AND (host = ?1 OR host LIKE '%.' || ?1) ORDER BY creationTime"
    } else {
        "SELECT host_key, name, value, encrypted_value FROM cookies WHERE top_frame_site_key = '' AND (host_key = ?1 OR host_key LIKE '%.' || ?1) ORDER BY creation_utc"
    };
    let mut q = db.prepare(ask).or_else(|_| db.prepare(&ask.replace("originAttributes = '' AND ", "").replace("top_frame_site_key = '' AND ", "")))?;
    let got = q.query_map([domain], |r| Ok((Cookie { host: r.get(0)?, name: r.get(1)?, value: r.get(2)? }, r.get(3)?)))?;
    Ok(got.filter_map(|r| r.ok()).filter(|(c, _)| belongs(&c.host, domain)).collect())
}

/// A Chromium cookie's value: `v10` with the key every Linux build shares, `v11` with the
/// keyring's (tried in turn). AES-128-CBC; newer stores put a hash of the host before it.
#[cfg(target_os = "linux")]
fn open_value(host: &str, sealed: &[u8], keys: &[[u8; 16]]) -> Option<String> {
    use aes::cipher::{BlockDecrypt, KeyInit};
    use sha2::Digest;
    let (version, body) = sealed.split_at_checked(3)?;
    let fixed = [key_of("peanuts")];
    let keys = match version {
        b"v10" => &fixed[..],
        b"v11" => keys,
        _ => return None,
    };
    if body.is_empty() || body.len() % 16 != 0 {
        return None;
    }
    keys.iter().find_map(|k| {
        let aes = aes::Aes128::new(k.into());
        let mut before = [b' '; 16];
        let mut out = Vec::with_capacity(body.len());
        for block in body.chunks_exact(16) {
            let mut b = *aes::Block::from_slice(block);
            aes.decrypt_block(&mut b);
            out.extend(b.iter().zip(before).map(|(a, b)| a ^ b));
            before.copy_from_slice(block);
        }
        let pad = *out.last()? as usize;
        if !(1..=16).contains(&pad) || !out[out.len() - pad..].iter().all(|b| *b as usize == pad) {
            return None; // (another key)
        }
        out.truncate(out.len() - pad);
        if out.starts_with(&sha2::Sha256::digest(host)) {
            out.drain(..32);
        }
        String::from_utf8(out).ok()
    })
}

#[cfg(target_os = "linux")]
fn key_of(password: &str) -> [u8; 16] {
    let mut k = [0; 16];
    pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password.as_bytes(), b"saltysalt", 1, &mut k);
    k
}

/// The browser's passwords for its cookies in the desktop's keyring.
#[cfg(target_os = "linux")]
async fn keyring(name: &str, quiet: bool) -> Vec<String> {
    let Ok(bus) = zbus::Connection::session().await else { return vec![] };
    let mut out = vec![];
    match kwallet(&bus, name, quiet).await {
        Ok(p) => out.extend(p),
        Err(e) => log::info!("KWallet: {e:#}"),
    }
    match secret_service(&bus, name).await {
        Ok(p) => out.extend(p),
        Err(e) => log::info!("the keyring: {e:#}"),
    }
    out
}

#[cfg(target_os = "linux")]
async fn kwallet(bus: &zbus::Connection, name: &str, quiet: bool) -> Result<Option<String>> {
    let (folder, key) = (format!("{name} Keys"), format!("{name} Safe Storage"));
    let dbus = zbus::fdo::DBusProxy::new(bus).await?;
    for n in ["6", "5"] {
        let (service, path) = (format!("org.kde.kwalletd{n}"), format!("/modules/kwalletd{n}"));
        if !dbus.name_has_owner(service.as_str().try_into()?).await? {
            continue;
        }
        let p = zbus::Proxy::new(bus, service, path, "org.kde.KWallet").await?;
        let wallet: String = p.call("networkWallet", &()).await?;
        if p.call::<_, _, bool>("keyDoesNotExist", &(&wallet, &folder, &key)).await? {
            continue;
        }
        if quiet && !p.call::<_, _, bool>("isOpen", &(&wallet,)).await? {
            bail!("it is locked");
        }
        // (Locked, KWallet asks the person for its password here.)
        let h: i32 = p.call("open", &(&wallet, 0i64, "Liquify")).await?;
        if h < 0 {
            bail!("it stayed locked");
        }
        let pass: String = p.call("readPassword", &(h, &folder, &key, "Liquify")).await?;
        return Ok(Some(pass).filter(|p| !p.is_empty()));
    }
    Ok(None)
}

#[cfg(target_os = "linux")]
async fn secret_service(bus: &zbus::Connection, name: &str) -> Result<Option<String>> {
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
    const AT: &str = "org.freedesktop.secrets";
    let p = zbus::Proxy::new(bus, AT, "/org/freedesktop/secrets", "org.freedesktop.Secret.Service").await?;
    let (_, session): (OwnedValue, OwnedObjectPath) = p.call("OpenSession", &("plain", Value::from(""))).await?;
    let wanted = HashMap::from([("xdg:schema", "chrome_libsecret_os_crypt_password_v2")]);
    // shortcut: a locked keyring counts as "no session there" (it opens with the login on
    // nearly every desktop); asking to unlock it needs its prompt followed.
    let (open, _locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = p.call("SearchItems", &(wanted,)).await?;
    for item in open {
        let i = zbus::Proxy::new(bus, AT, item, "org.freedesktop.Secret.Item").await?;
        if i.get_property::<String>("Label").await? == format!("{name} Safe Storage") {
            let (_, _, pass, _): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) = i.call::<_, _, ((OwnedObjectPath, Vec<u8>, Vec<u8>, String),)>("GetSecret", &(session,)).await?.0;
            return Ok(Some(String::from_utf8(pass)?));
        }
    }
    Ok(None)
}

/// Reads one site's cookies from one browser, again and again while someone signs in there.
pub struct Reader {
    pub browser: Browser,
    domain: &'static str,
    scratch: PathBuf,
    keys: Option<Vec<[u8; 16]>>,
    seen: HashMap<PathBuf, SystemTime>,
    /// Nobody pressed anything: a locked keyring isn't asked for its password.
    quiet: bool,
}

impl Reader {
    pub fn new(browser: Browser, domain: &'static str) -> Self {
        Self { browser, domain, scratch: super::config::cache_dir().join(format!("browser-{domain}")), keys: None, seen: HashMap::new(), quiet: false }
    }

    /// For a look nobody waits for.
    pub fn quiet(browser: Browser, domain: &'static str) -> Self {
        Self { scratch: super::config::cache_dir().join(format!("browser-{domain}-again")), quiet: true, ..Self::new(browser, domain) }
    }

    /// The site's cookies in each profile whose store changed since the last look.
    pub async fn look(&mut self) -> Result<Vec<(String, Vec<Cookie>)>> {
        let mut out = vec![];
        for (name, store) in self.browser.profiles() {
            let at = written(&store);
            if at.is_none() || self.seen.get(&store) == at.as_ref() {
                continue;
            }
            let (scratch, firefox, domain) = (self.scratch.clone(), self.browser.kind == Kind::Firefox, self.domain);
            let from = store.clone();
            let got = tokio::task::spawn_blocking(move || {
                let copy = Copy::of(&from, &scratch)?;
                rows(&copy.file(), firefox, domain)
            })
            .await?;
            match got {
                Ok(got) => {
                    self.seen.insert(store, at.unwrap());
                    out.push((name, self.open(got).await?));
                }
                // (Copied in the middle of a write: next time.)
                Err(e) => log::info!("the browser's cookie store couldn't be read just now: {e:#}"),
            }
        }
        Ok(out)
    }

    #[cfg_attr(not(target_os = "linux"), allow(clippy::unused_async))]
    async fn open(&mut self, got: Vec<(Cookie, Vec<u8>)>) -> Result<Vec<Cookie>> {
        #[cfg(target_os = "linux")]
        if self.keys.is_none()
            && let Kind::Chromium(name) = self.browser.kind
            && got.iter().any(|(_, sealed)| sealed.starts_with(b"v11"))
        {
            let mut passwords = keyring(name, self.quiet).await;
            if self.quiet && passwords.is_empty() {
                bail!("the keyring is locked"); // (asked again next time)
            }
            passwords.push(String::new()); // (what Chromium uses when its keyring failed)
            self.keys = Some(passwords.iter().map(|p| key_of(p)).collect());
        }
        let sealed = got.iter().filter(|(c, s)| c.value.is_empty() && !s.is_empty()).count();
        let mut out = vec![];
        for (c, _s) in got {
            #[cfg(target_os = "linux")]
            let c = if c.value.is_empty() && !_s.is_empty() {
                match open_value(&c.host, &_s, self.keys.as_deref().unwrap_or_default()) {
                    Some(value) => Cookie { value, ..c },
                    None => continue,
                }
            } else {
                c
            };
            out.push(c);
        }
        if sealed > 0 && out.is_empty() {
            return Err(anyhow!("{} keeps its sign-ins locked", self.browser.name));
        }
        Ok(out)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use aes::cipher::{BlockEncrypt, KeyInit};
    use sha2::Digest;

    fn seal(version: &[u8], key: [u8; 16], host: Option<&str>, value: &str) -> Vec<u8> {
        let mut plain = host.map(|h| sha2::Sha256::digest(h).to_vec()).unwrap_or_default();
        plain.extend(value.as_bytes());
        let pad = 16 - plain.len() % 16;
        plain.extend(std::iter::repeat_n(pad as u8, pad));
        let (aes, mut before, mut out) = (aes::Aes128::new(&key.into()), [b' '; 16], version.to_vec());
        for block in plain.chunks_exact(16) {
            let mut b: [u8; 16] = std::array::from_fn(|i| block[i] ^ before[i]);
            aes.encrypt_block((&mut b).into());
            before = b;
            out.extend(b);
        }
        out
    }

    /// A made-up Chromium folder with two profiles.
    fn chromium(root: &Path) {
        std::fs::create_dir_all(root.join("Default")).unwrap();
        std::fs::create_dir_all(root.join("Profile 1/Network")).unwrap();
        std::fs::write(root.join("Local State"), r#"{"profile":{"info_cache":{"Profile 1":{"name":"Work"},"Default":{"name":"Me"},"Profile 9":{"name":"Never used"}}}}"#).unwrap();
        for (store, version, host_first) in [("Default/Cookies", &b"v10"[..], true), ("Profile 1/Network/Cookies", &b"v11"[..], false)] {
            let db = rusqlite::Connection::open(root.join(store)).unwrap();
            db.execute_batch("CREATE TABLE cookies(creation_utc INTEGER, host_key TEXT, top_frame_site_key TEXT, name TEXT, value TEXT, encrypted_value BLOB)").unwrap();
            let key = key_of(if version == b"v10" { "peanuts" } else { "from the keyring" });
            for (i, (host, inside, name, value)) in [
                (".youtube.com", "", "SAPISID", "old"),
                (".youtube.com", "", "SAPISID", "abc/def"),
                ("music.youtube.com", "", "X", "a longer value, over one block"),
                (".youtube.com", "https://shop.example", "SAPISID", "inside another site"),
                (".notyoutube.com", "", "SAPISID", "someone else's"),
                (".bank.example", "", "session", "secret"),
            ]
            .into_iter()
            .enumerate()
            {
                db.execute("INSERT INTO cookies VALUES(?1, ?2, ?3, ?4, '', ?5)", rusqlite::params![i as i64, host, inside, name, seal(version, key, host_first.then_some(host), value)]).unwrap();
            }
        }
    }

    fn named(got: &[Cookie]) -> Vec<(&str, &str)> {
        got.iter().map(|c| (c.name.as_str(), c.value.as_str())).collect()
    }

    #[tokio::test]
    async fn one_sites_cookies_out_of_a_chromium_store() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".config/chromium");
        chromium(&root);
        let b = Browser::by_desktop_file("chromium.desktop", dir.path()).unwrap();
        assert_eq!((b.name, &b.root), ("Chromium", &root));
        let mut r = Reader { scratch: dir.path().join("copy"), keys: Some(vec![key_of("wrong"), key_of("from the keyring")]), ..Reader::new(b, "youtube.com") };
        let got = r.look().await.unwrap();
        assert_eq!(got.iter().map(|g| g.0.as_str()).collect::<Vec<_>>(), ["Me", "Work"], "the default profile first");
        for (_, c) in &got {
            assert_eq!(named(c), [("SAPISID", "old"), ("SAPISID", "abc/def"), ("X", "a longer value, over one block")], "nobody else's");
        }
        assert!(!dir.path().join("copy").exists(), "the copy is gone");
        assert!(r.look().await.unwrap().is_empty(), "nothing new");
        // Without the key: said, not guessed.
        r.keys = Some(vec![key_of("wrong")]);
        r.seen.clear();
        std::fs::remove_file(root.join("Default/Cookies")).unwrap();
        assert!(r.look().await.is_err());
    }

    #[tokio::test]
    async fn one_sites_cookies_out_of_firefox_while_it_runs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(".mozilla/firefox");
        std::fs::create_dir_all(root.join("ab.default-release")).unwrap();
        std::fs::write(root.join("profiles.ini"), "[Profile0]\nName=default\nIsRelative=1\nPath=old.default\nDefault=1\n\n[Install4F]\nDefault=ab.default-release\n\n[Profile1]\nName=default-release\nPath=ab.default-release\n").unwrap();
        // (Open, with what was just written only in its log, as while Firefox runs.)
        let db = rusqlite::Connection::open(root.join("ab.default-release/cookies.sqlite")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE moz_cookies(name TEXT, value TEXT, host TEXT, originAttributes TEXT, creationTime INTEGER); PRAGMA wal_checkpoint;").unwrap();
        db.execute_batch(
            "INSERT INTO moz_cookies VALUES('oauth_token', 'mine', 'soundcloud.com', '', 1), ('oauth_token', 'a container''s', 'soundcloud.com', '^userContextId=2', 2), ('session', 's', 'api-auth.soundcloud.com', '', 3), ('x', 'y', 'example.com', '', 4)",
        )
        .unwrap();
        let b = Browser::by_desktop_file("org.mozilla.firefox.desktop", dir.path()).unwrap();
        let mut r = Reader { scratch: dir.path().join("copy"), ..Reader::new(b, "soundcloud.com") };
        let got = r.look().await.unwrap();
        assert_eq!((got.len(), got[0].0.as_str()), (1, "default-release"));
        assert_eq!(named(&got[0].1), [("oauth_token", "mine"), ("session", "s")]);
    }

    #[test]
    fn whose_cookie_and_whose_browser() {
        assert!(belongs(".youtube.com", "youtube.com") && belongs("music.youtube.com", "youtube.com") && belongs("youtube.com", "youtube.com"));
        assert!(!belongs("notyoutube.com", "youtube.com") && !belongs("youtube.com.evil.example", "youtube.com"));
        let dir = tempfile::tempdir().unwrap();
        for d in [".config/BraveSoftware/Brave-Browser", ".config/BraveSoftware/Brave-Origin", ".mozilla/firefox", ".var/app/org.mozilla.firefox/.mozilla/firefox"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        let root = |f: &str| Browser::by_desktop_file(f, dir.path()).map(|b| b.root.strip_prefix(dir.path()).unwrap().display().to_string());
        assert_eq!(root("brave-origin.desktop").unwrap(), ".config/BraveSoftware/Brave-Origin");
        assert_eq!(root("brave-browser.desktop").unwrap(), ".config/BraveSoftware/Brave-Browser");
        assert_eq!(root("firefox.desktop").unwrap(), ".mozilla/firefox");
        assert_eq!(root("org.mozilla.firefox.desktop").unwrap(), ".var/app/org.mozilla.firefox/.mozilla/firefox");
        assert_eq!(root("falkon.desktop"), None);
        assert_eq!(root("vivaldi-stable.desktop"), None, "not here");
    }
}
