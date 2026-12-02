//! "Set up your phone": Liquify on the computer hands its signed-in Spotify session to
//! Liquify on the person's phone through a QR code, so the phone never needs a sign-in of
//! its own (Google sign-in can't work in the phone's in-app page).
//!
//! The code itself carries the session: Spotify's two sign-in cookies (`sp_dc`, `sp_key`),
//! compactly encoded. Nothing travels between the devices over the network, so firewalls,
//! VPNs and different Wi-Fi networks don't matter (seen Dec 2026: the computer's firewall
//! dropped the phone's connection, and the phone's VPN routed the home network away).
//! The phone's camera opens [`PAGE`]`#<session>`: a static page that turns it into
//! `liquify://pair?s=<session>` for Liquify. The part after `#` never leaves the phone (a
//! browser doesn't send it to any server), and the page takes it out of the browser's
//! history at once. Anyone who scans the code signs in as the person: the computer says so,
//! and hides it again after [`SHOWN_FOR`].

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use std::time::Duration;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// The static page the code opens (docs/pair/index.html, published with GitHub Pages).
pub const PAGE: &str = "https://abbas-ag.github.io/liquify/pair/";

/// How long the computer shows a code.
pub const SHOWN_FOR: Duration = Duration::from_secs(120);

/// The cookies that are the sign-in (the rest Spotify's pages make again).
const KEEP: [&str; 2] = ["sp_dc", "sp_key"];

/// The session (cookies as the player's profile has them) as the code's `#…` part:
/// `[[name, value, expires], …]`, base64url.
pub fn encode(cookies: &Value) -> Result<String> {
    let kept: Vec<Value> = cookies
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["name"].as_str().is_some_and(|n| KEEP.contains(&n)) && c["domain"].as_str().is_some_and(|d| d == ".spotify.com" || d == "spotify.com"))
        .map(|c| json!([c["name"], c["value"], c["expires"].as_i64().unwrap_or(0)]))
        .collect();
    if !kept.iter().any(|c| c[0] == "sp_dc") {
        bail!("Spotify's player on this computer isn't signed in");
    }
    Ok(B64.encode(serde_json::to_vec(&kept)?))
}

/// The text of the QR code for a session.
pub fn code_text(cookies: &Value) -> Result<String> {
    Ok(format!("{PAGE}#{}", encode(cookies)?))
}

/// Phone side: the session from `liquify://pair?s=…`, as cookies for Spotify's player
/// (name, value, domain, path, secure, http_only, expires).
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn decode_link(link: &str) -> Result<Value> {
    let url = reqwest::Url::parse(link).map_err(|_| anyhow!("not a Liquify pairing link"))?;
    let s = url.query_pairs().find(|(k, _)| k == "s").map(|(_, v)| v.into_owned()).ok_or_else(|| anyhow!("the pairing link carries no sign-in"))?;
    let raw = B64.decode(s.trim()).map_err(|_| anyhow!("the code didn't come through whole: scan it again"))?;
    let kept: Vec<Value> = serde_json::from_slice(&raw).map_err(|_| anyhow!("the code didn't come through whole: scan it again"))?;
    let cookies: Vec<Value> = kept
        .iter()
        .filter_map(|c| {
            let name = c[0].as_str().filter(|n| KEEP.contains(n))?;
            let value = c[1].as_str().filter(|v| !v.is_empty() && v.len() < 4096)?;
            Some(json!({"name": name, "value": value, "domain": ".spotify.com", "path": "/", "secure": true, "http_only": name == "sp_dc", "expires": c[2].as_i64().unwrap_or(0)}))
        })
        .collect();
    if !cookies.iter().any(|c| c["name"] == "sp_dc") {
        bail!("the code carries no Spotify sign-in");
    }
    Ok(Value::Array(cookies))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_goes_through_the_code_and_back() {
        let cookies = json!([
            {"name": "sp_dc", "value": "AQA-secret", "domain": ".spotify.com", "path": "/", "secure": true, "http_only": true, "expires": 1_900_000_000},
            {"name": "sp_key", "value": "k-1", "domain": ".spotify.com", "path": "/", "secure": true, "http_only": false, "expires": 0},
            {"name": "sp_t", "value": "tracking", "domain": ".spotify.com", "path": "/", "secure": true, "http_only": false, "expires": 0},
            {"name": "sp_dc", "value": "elsewhere", "domain": "evil.example", "path": "/", "secure": true, "http_only": true, "expires": 0},
        ]);
        let text = code_text(&cookies).unwrap();
        assert!(text.starts_with(PAGE));
        let link = format!("liquify://pair?s={}", text.split_once('#').unwrap().1);
        let back = decode_link(&link).unwrap();
        let names: Vec<&str> = back.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["sp_dc", "sp_key"]);
        assert_eq!(back[0]["value"], "AQA-secret");
        assert_eq!(back[0]["expires"], 1_900_000_000);
        assert_eq!(back[0]["domain"], ".spotify.com");
        // Short enough for a QR code a phone reads off a screen.
        assert!(text.len() < 700);
    }

    #[test]
    fn no_sign_in_no_code() {
        assert!(code_text(&json!([{"name": "sp_t", "value": "x", "domain": ".spotify.com"}])).is_err());
        assert!(decode_link("liquify://pair?s=bm90LWpzb24").is_err());
        assert!(decode_link("liquify://pair").is_err());
    }
}
