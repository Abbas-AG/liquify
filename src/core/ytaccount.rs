//! The listener's own YouTube Music account: the session cookies of Google's sign-in (made in
//! a window of Google's own page, see playback/signin.rs), kept in a private file beside
//! Liquify's other secrets, and what they sign. Only what is the listener's own is asked
//! for with them (their library, their Home, their likes: see `YouTube::call_as`); songs
//! are searched for and streamed without, so nothing of that lands in their history.
//! Never logged.

use super::config;
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    cookies: BTreeMap<String, String>,
    pub name: String,
    pub photo: String,
}

fn file() -> std::path::PathBuf {
    config::config_dir().join("youtube-account.json")
}

impl Account {
    /// The saved account, when there is one.
    pub fn load() -> Option<Self> {
        let a: Self = serde_json::from_slice(&std::fs::read(file()).ok()?).ok()?;
        a.sapisid().is_some().then_some(a)
    }

    /// From a `Cookie:` line (`name=value; …`) of music.youtube.com.
    pub fn from_cookies(line: &str) -> Result<Self> {
        let cookies: BTreeMap<String, String> = line.split(';').filter_map(|c| c.trim().split_once('=')).filter(|(n, v)| clean(n) && clean(v)).map(|(n, v)| (n.to_string(), v.to_string())).collect();
        let a = Self { cookies, ..Default::default() };
        if a.sapisid().is_none() {
            bail!("Google's sign-in didn't finish");
        }
        Ok(a)
    }

    pub fn save(&self) -> Result<()> {
        config::write_private(&file(), &serde_json::to_vec(self)?, 0o600)
    }

    pub fn forget() {
        let _ = std::fs::remove_file(file());
    }

    fn sapisid(&self) -> Option<&str> {
        ["SAPISID", "__Secure-3PAPISID"].iter().find_map(|n| self.cookies.get(*n)).map(String::as_str)
    }

    /// The cookies that sign in, alone: all a sign-in elsewhere needs.
    pub fn session(&self) -> String {
        let main = |n: &str| n.starts_with("__Secure-3P") && n != "__Secure-3PSIDCC";
        let kept: Vec<_> = self.cookies.iter().filter(|(n, _)| main(n)).map(|(n, v)| format!("{n}={v}")).collect();
        if kept.is_empty() { self.cookie_header() } else { kept.join("; ") }
    }

    /// This same sign-in with the newer key among `cookies`. None: that's another sign-in, or
    /// nothing in it is new.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub fn goes_on_with(&self, cookies: &str) -> Option<Self> {
        let new = Self::from_cookies(cookies).ok()?;
        let same = new.sapisid().is_some() && ["SAPISID", "__Secure-3PAPISID"].iter().any(|n| self.cookies.get(*n).is_some_and(|v| Some(v.as_str()) == new.sapisid()));
        (same && new.cookies != self.cookies).then(|| Self { cookies: new.cookies, ..self.clone() })
    }

    pub fn cookie_header(&self) -> String {
        self.cookies.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; ")
    }

    /// `SAPISIDHASH <now>_<sha1(now SAPISID origin)>`: what YouTube's own pages sign their
    /// requests with.
    pub fn authorization(&self, origin: &str, now: u64) -> Result<String> {
        let id = self.sapisid().ok_or_else(|| anyhow!("Not signed in to YouTube Music"))?;
        let hash = Sha1::digest(format!("{now} {id} {origin}"));
        Ok(format!("SAPISIDHASH {now}_{}", hash.iter().map(|b| format!("{b:02x}")).collect::<String>()))
    }

    /// Google renews some of the cookies as it answers (`Set-Cookie`): kept, or the session
    /// ends with the old ones. True when one changed that has to be saved.
    pub fn renew(&mut self, set_cookie: &str) -> bool {
        let Some((n, v)) = set_cookie.split(';').next().and_then(|c| c.trim().split_once('=')) else { return false };
        if v.is_empty() || v == "EXPIRED" || !clean(n) || !clean(v) || self.cookies.get(n).map(String::as_str) == Some(v) || !self.cookies.contains_key(n) {
            return false;
        }
        self.cookies.insert(n.to_string(), v.to_string());
        // (The *SIDCC ones change with every answer, and an old one does.)
        !n.ends_with("SIDCC")
    }
}

/// Nothing that could end the header line it goes into.
fn clean(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| (0x21..0x7f).contains(&b) && b != b';')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_signs_requests_and_renews() {
        assert!(Account::from_cookies("YSC=x; PREF=tz=UTC").is_err(), "not signed in");
        let mut a = Account::from_cookies("SAPISID=abc/def; __Secure-3PSIDTS=old; PREF=tz=UTC; SIDCC=1; bad=a\r\nb").unwrap();
        assert_eq!(a.cookie_header(), "PREF=tz=UTC; SAPISID=abc/def; SIDCC=1; __Secure-3PSIDTS=old");
        // sha1("1700000000 abc/def https://music.youtube.com")
        let auth = a.authorization("https://music.youtube.com", 1_700_000_000).unwrap();
        assert!(auth.starts_with("SAPISIDHASH 1700000000_") && auth.len() == "SAPISIDHASH 1700000000_".len() + 40);
        assert!(a.renew("__Secure-3PSIDTS=new; Domain=.youtube.com; Path=/; Secure"));
        assert!(!a.renew("__Secure-3PSIDTS=new; Path=/"), "the same again");
        assert!(!a.renew("SIDCC=2; Path=/") && a.cookie_header().contains("SIDCC=2"), "kept, not worth a write");
        assert!(!a.renew("SAPISID=; Max-Age=0") && !a.renew("SAPISID=EXPIRED") && !a.renew("other=1"));
        assert!(a.cookie_header().contains("SAPISID=abc/def"));
    }

    #[test]
    fn only_the_same_sign_in_goes_on_with_a_newer_key() {
        let of = |id: &str, key: &str| format!("__Secure-3PSID=s; __Secure-3PAPISID={id}; __Secure-3PSIDTS={key}");
        let mine = Account { name: "Me".into(), ..Account::from_cookies(&of("me", "old")).unwrap() };
        let on = mine.goes_on_with(&of("me", "new")).unwrap();
        assert!(on.name == "Me" && on.cookie_header().contains("PSIDTS=new"));
        assert!(mine.goes_on_with(&of("me", "old")).is_none(), "nothing new");
        assert!(mine.goes_on_with(&of("someone-else", "new")).is_none());
        assert!(mine.goes_on_with("PREF=x").is_none());
    }
}
