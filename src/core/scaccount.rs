//! The listener's own SoundCloud account: the tokens SoundCloud's web app works with, kept in
//! a private file beside Liquify's other secrets. Never logged.
//!
//! SoundCloud has no sign-in for programs that aren't registered with it (that needs an
//! Artist Pro plan), so the sign-in is its web app's own (playback/signin.rs). Its token is
//! good for a day and renewed with a second one that works once. The browser needs that one
//! itself, so Liquify never uses it: it asks for tokens of its own, the way SoundCloud's sites
//! sign each other in, and the browser stays signed in whatever Liquify does.

use super::config;
use anyhow::{Result, anyhow, bail};
use base64::Engine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;
use std::sync::LazyLock;
use std::time::Duration;

/// Said (and matched on) when SoundCloud no longer takes the sign-in.
pub const SESSION_ENDED: &str = "Your SoundCloud sign-in has ended. Sign in again in Settings → Account.";
const REDIRECT: &str = "https://soundcloud.com/signin/callback";

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    access: String,
    /// Renews `access`, once (empty: only the browser's day is left).
    refresh: String,
    /// The web app's ID the tokens belong to.
    client: String,
    pub id: u64,
    pub name: String,
    /// SoundCloud took the tokens no more: signed in again, it goes on where it was.
    pub ended: bool,
}

static ACCOUNT: LazyLock<Mutex<Option<Account>>> = LazyLock::new(|| Mutex::new(std::fs::read(file()).ok().and_then(|b| serde_json::from_slice(&b).ok())));
/// One renewal at a time: the token that renews works once.
static RENEWING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn file() -> std::path::PathBuf {
    config::config_dir().join("soundcloud-account.json")
}

/// The account signed in.
pub fn current() -> Option<Account> {
    ACCOUNT.lock().clone()
}

fn keep(a: Option<Account>) -> Result<()> {
    let r = match &a {
        Some(a) => config::write_private(&file(), &serde_json::to_vec(a)?, 0o600),
        None => std::fs::remove_file(file()).or(Ok(())),
    };
    *ACCOUNT.lock() = a;
    r
}

/// Liquify's own copy goes; the browser stays signed in.
pub fn sign_out() {
    let _ = keep(None);
}

/// What a token says of itself (its middle part, read, not checked).
fn claims(token: &str) -> Option<Value> {
    let part = token.split('.').nth(1)?;
    serde_json::from_slice(&base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(part).ok()?).ok()
}

/// Whether `token` is still good for a minute at least (one that doesn't say is).
pub fn is_fresh(token: &str) -> bool {
    !token.is_empty() && claims(token).and_then(|c| c["exp"].as_u64()).is_none_or(|t| t > now() + 60)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// SoundCloud's addresses: its own, or a test's stand-in.
pub fn base(part: &str) -> String {
    static TEST: LazyLock<Option<String>> = LazyLock::new(|| super::spotify_api::loopback_override("LIQUIFY_SOUNDCLOUD"));
    match &*TEST {
        Some(t) => format!("{t}/{part}"),
        None if part == "www" => "https://soundcloud.com".into(),
        None => format!("https://{part}.soundcloud.com"),
    }
}

async fn post(http: &reqwest::Client, url: String, ask: impl FnOnce(reqwest::RequestBuilder) -> reqwest::RequestBuilder) -> Result<reqwest::Response> {
    let r = http.post(url).header("user-agent", super::soundcloud::UA).header("origin", "https://soundcloud.com").header("referer", "https://soundcloud.com/").timeout(Duration::from_secs(12));
    ask(r).send().await.map_err(super::soundcloud::away)
}

/// Tokens out of an answer: (access, refresh).
async fn tokens(r: reqwest::Response) -> Result<(String, String)> {
    if !r.status().is_success() {
        bail!("SoundCloud answered {}", r.status());
    }
    let v: Value = r.json().await.map_err(super::soundcloud::away)?;
    let get = |k: &str| v[k].as_str().unwrap_or("").to_string();
    if get("access_token").is_empty() {
        bail!("SoundCloud sent no sign-in");
    }
    Ok((get("access_token"), get("refresh_token")))
}

/// One question for tokens (OAuth's PKCE), and what its answer needs.
pub struct Ask {
    client: String,
    verifier: String,
    state: String,
}

impl Ask {
    fn new(client: &str) -> Self {
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let nonce = b64.encode(rand::random::<[u8; 16]>());
        let state = base64::engine::general_purpose::STANDARD.encode(json!({"client_id": client, "nonce": nonce}).to_string());
        Self { client: client.into(), verifier: b64.encode(rand::random::<[u8; 48]>()), state }
    }

    /// ... for a sign-in in a window of Liquify's own.
    pub async fn in_window(http: &reqwest::Client) -> Result<Self> {
        Ok(Self::new(&super::soundcloud::client_id(http, None).await?))
    }

    fn query(&self) -> [(&'static str, String); 6] {
        [
            ("client_id", self.client.clone()),
            ("redirect_uri", REDIRECT.into()),
            ("response_type", "code".into()),
            ("code_challenge", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(&self.verifier))),
            ("code_challenge_method", "S256".into()),
            ("state", self.state.clone()),
        ]
    }

    /// SoundCloud's sign-in page alone. It ends on [`REDIRECT`] with the answer.
    pub fn page(&self) -> String {
        let more = [("origin", "https://soundcloud.com"), ("theme", "dark"), ("ui_evo", "true"), ("app_id", "65097"), ("provider_redirect", "true"), ("stand_alone", "true")];
        let mut u = url::Url::parse(&format!("{}/web-auth", base("secure"))).unwrap();
        u.query_pairs_mut().extend_pairs(self.query()).extend_pairs(more);
        u.into()
    }

    /// The answer (an address's query) for tokens, as a session [`sign_in`] takes.
    pub async fn answered(self, http: &reqwest::Client, answer: &str) -> Result<String> {
        let (access, refresh) = self.redeem(http, answer).await?;
        Ok(format!("oauth_token={access}; oauth_refresh_token={refresh}; client={}", self.client))
    }

    async fn redeem(&self, http: &reqwest::Client, answer: &str) -> Result<(String, String)> {
        let of = |k: &str| url::form_urlencoded::parse(answer.as_bytes()).find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
        let code = of("code").filter(|_| of("state").as_ref() == Some(&self.state)).ok_or_else(|| anyhow!("SoundCloud didn't let Liquify in"))?;
        let form = [("grant_type", "authorization_code"), ("code", &code), ("code_verifier", &self.verifier), ("redirect_uri", REDIRECT), ("client_id", &self.client)];
        tokens(post(http, format!("{}/oauth/token", base("secure")), |r| r.form(&form)).await?).await
    }
}

/// Tokens of Liquify's own from a live `access` token, as SoundCloud's sites sign each other
/// in: a session for the token, then the question asked in it.
async fn grant(http: &reqwest::Client, access: &str, client: &str) -> Result<(String, String)> {
    let r = post(http, format!("{}/connect/session?client_id={client}", base("api-auth")), |r| r.json(&json!({"session": {"access_token": access}}))).await?;
    let session: Vec<String> = r.headers().get_all("set-cookie").iter().filter_map(|h| Some(h.to_str().ok()?.split(';').next()?.to_string())).collect();
    if !r.status().is_success() || session.is_empty() {
        bail!("no session ({})", r.status());
    }
    let ask = Ask::new(client);
    let body: serde_json::Map<String, Value> = ask.query().into_iter().map(|(k, v)| (k.to_string(), v.into())).collect();
    let r = post(http, format!("{}/oauth/authorize?client_id={client}", base("api-auth")), |r| r.header("cookie", session.join("; ")).json(&body)).await?;
    let v: Value = r.json().await.map_err(super::soundcloud::away)?;
    ask.redeem(http, v["redirect_uri"].as_str().and_then(|u| u.split_once('?')).map_or("", |u| u.1)).await
}

async fn renew(http: &reqwest::Client, refresh: &str, client: &str) -> Result<(String, String)> {
    let r = post(http, format!("{}/oauth/token", base("secure")), |r| r.form(&[("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", client)])).await?;
    if matches!(r.status().as_u16(), 400 | 401) {
        bail!(SESSION_ENDED);
    }
    let (access, next) = tokens(r).await?;
    Ok((access, if next.is_empty() { refresh.to_string() } else { next }))
}

/// Signs in with a session (a `Cookie:` line of soundcloud.com): the account's name.
/// `theirs`: the browser's own, which Liquify leaves alone and makes its own from. Else it's
/// Liquify's alone already (its sign-in window's, or one a computer made for this phone).
pub async fn sign_in(http: &reqwest::Client, session: &str, theirs: bool) -> Result<String> {
    let of = |k: &str| session.split(';').find_map(|c| c.trim().strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
    let (mut access, mut refresh) = (of("oauth_token"), if theirs { String::new() } else { of("oauth_refresh_token") });
    let own = claims(&access).and_then(|c| c["client_id"].as_str().map(str::to_string));
    let client = match own.or_else(|| Some(of("client")).filter(|c| !c.is_empty())) {
        Some(c) => c,
        None => super::soundcloud::client_id(http, None).await?,
    };
    if theirs {
        match grant(http, &access, &client).await {
            Ok(t) => (access, refresh) = t,
            Err(e) => log::info!("SoundCloud gave Liquify no sign-in of its own ({e:#}); this one lasts a day at most"),
        }
    } else if !is_fresh(&access) {
        (access, refresh) = renew(http, &refresh, &client).await?;
    }
    let mut a = Account { access, refresh, client, ..Default::default() };
    let me = super::soundcloud::me(http, &a.access).await?;
    a.id = me["id"].as_u64().ok_or_else(|| anyhow!("SoundCloud didn't take the sign-in"))?;
    a.name = me["username"].as_str().unwrap_or("").to_string();
    let name = a.name.clone();
    keep(Some(a))?;
    log::info!("signed in to SoundCloud");
    Ok(name)
}

/// The token to ask with, renewed when it has run out (`refused`: SoundCloud just turned that
/// one away). None: nobody is signed in.
pub async fn token(http: &reqwest::Client, refused: Option<&str>) -> Result<Option<String>> {
    let good = |a: &Account| is_fresh(&a.access) && refused != Some(a.access.as_str());
    let Some(a) = current() else { return Ok(None) };
    if good(&a) {
        return Ok(Some(a.access));
    }
    let _one = RENEWING.lock().await;
    let Some(a) = current() else { return Ok(None) };
    if good(&a) {
        return Ok(Some(a.access)); // (renewed while this one waited)
    }
    let r = if a.ended || a.refresh.is_empty() { Err(anyhow!(SESSION_ENDED)) } else { renew(http, &a.refresh, &a.client).await };
    // (Signed out, or in as someone else, meanwhile.)
    if current().is_none_or(|b| b.refresh != a.refresh || b.id != a.id) {
        return Ok(current().map(|b| b.access));
    }
    match r {
        Ok((access, refresh)) => {
            keep(Some(Account { access: access.clone(), refresh, ..a }))?;
            Ok(Some(access))
        }
        Err(e) => {
            if e.to_string() == SESSION_ENDED && !a.ended {
                log::info!("SoundCloud ended Liquify's sign-in");
                keep(Some(Account { ended: true, ..a }))?;
            }
            Err(e)
        }
    }
}

/// A sign-in of its own for the person's phone, as a session line [`sign_in`] takes: two
/// Liquifys on one would end each other's.
pub async fn for_phone(http: &reqwest::Client) -> Result<Option<String>> {
    let Some(access) = token(http, None).await? else { return Ok(None) };
    let client = current().map(|a| a.client).unwrap_or_default();
    let (_, refresh) = grant(http, &access, &client).await?;
    Ok(Some(format!("oauth_refresh_token={refresh}; client={client}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn jwt(exp: u64, id: &str) -> String {
        format!("h.{}.s", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!({"exp": exp, "jti": id, "client_id": "web"}).to_string()))
    }

    /// A stand-in for SoundCloud: (method and path, headers, body) of what it was asked.
    async fn stand_in(asked: std::sync::Arc<Mutex<Vec<String>>>) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let base = at.clone();
        tokio::spawn(async move {
            let mut refresh = 0;
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let mut b = vec![];
                let body = loop {
                    s.read_buf(&mut b).await.unwrap();
                    let t = String::from_utf8_lossy(&b).to_string();
                    let Some((head, body)) = t.split_once("\r\n\r\n") else { continue };
                    let long = head.to_lowercase().split_once("content-length: ").map_or(0, |x| x.1.lines().next().unwrap().parse().unwrap());
                    if body.len() >= long {
                        break body.to_string();
                    }
                };
                let t = String::from_utf8_lossy(&b).to_string();
                let (line, head) = (t.lines().next().unwrap().to_string(), t.to_lowercase());
                let path = line.split(['?', ' ']).nth(1).unwrap();
                asked.lock().push(line.rsplit_once(" HTTP").unwrap().0.to_string());
                let song = |n: u64| json!({"created_at": "2021-11-08T20:09:16Z", "track": {"id": n, "title": format!("Song {n}"), "duration": 1000, "user": {"id": 1, "username": "A"}, "media": {}, "track_authorization": "theirs"}});
                let mine = head.contains(&format!("authorization: oauth {}", jwt(4_000_000_000, &format!("r{refresh}")).to_lowercase()));
                let (code, more, answer) = match path {
                    "/www/" => (200, "", json!(format!(r#""hydratable":"apiClient","data":{{"id":"{}""#, "a".repeat(32)))),
                    "/api-auth/connect/session" if body.contains(&jwt(4_000_000_000, "browser")) => (200, "Set-Cookie: _soundcloud_session=ours; Path=/\r\n", json!({})),
                    "/api-auth/oauth/authorize" if head.contains("cookie: _soundcloud_session=ours") => {
                        let v: Value = serde_json::from_str(&body).unwrap();
                        let u = url::Url::parse_with_params(REDIRECT, [("code", "c1"), ("state", v["state"].as_str().unwrap())]).unwrap();
                        (200, "", json!({"redirect_uri": u.as_str()}))
                    }
                    "/secure/oauth/token" if body.contains("code=c1") => (200, "", json!({"access_token": jwt(4_000_000_000, "r0"), "refresh_token": "r0"})),
                    "/secure/oauth/token" if body.contains(&format!("refresh_token=r{refresh}")) && refresh < 1 => {
                        refresh += 1;
                        (200, "", json!({"access_token": jwt(4_000_000_000, &format!("r{refresh}")), "refresh_token": format!("r{refresh}")}))
                    }
                    "/secure/oauth/token" => (400, "", json!({"error": "invalid_grant"})),
                    _ if !mine => (401, "", json!({})),
                    "/api-v2/me" => (200, "", json!({"id": 7, "username": "Tester"})),
                    "/api-v2/users/7/track_likes" if line.contains("page=2") => (200, "", json!({"collection": [song(2), song(3)], "next_href": "https://elsewhere.example/api-v2/users/7/track_likes"})),
                    "/api-v2/users/7/track_likes" => (200, "", json!({"collection": [song(1), song(2)], "next_href": format!("{base}/api-v2/users/7/track_likes?page=2&limit=200")})),
                    "/api-v2/users/7/track_likes/5" => (200, "", json!({})),
                    "/api-v2/users/7/track_likes/6" => (403, "", json!({"url": "https://geo.captcha-delivery.com/interstitial/"})),
                    _ => (404, "", json!({})),
                };
                let answer = answer.as_str().map_or_else(|| answer.to_string(), str::to_string);
                let _ = s.write_all(format!("HTTP/1.1 {code} X\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).await;
            }
        });
        at
    }

    /// From the browser's token to the last word: a sign-in of Liquify's own, renewed once
    /// however many ask, its likes, and its end.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_account_of_its_own_from_the_browsers_token() {
        let asked = std::sync::Arc::new(Mutex::new(vec![]));
        let at = stand_in(asked.clone()).await;
        // SAFETY: only `base` reads it, and nothing else in these tests asks for that.
        unsafe { std::env::set_var("LIQUIFY_SOUNDCLOUD", &at) };
        let http = reqwest::Client::new();
        let count = |what: &str| asked.lock().iter().filter(|a| a.contains(what)).count();
        let session = format!("oauth_token={}; oauth_refresh_token=theirs", jwt(4_000_000_000, "browser"));
        assert_eq!(sign_in(&http, &session, true).await.unwrap(), "Tester");
        let a = current().unwrap();
        assert_eq!((a.id, a.client.as_str(), a.refresh.as_str(), a.ended), (7, "web", "r0", false), "not the browser's");
        // SoundCloud stops taking the token: several ask at once, one renews.
        let old = a.access.clone();
        keep(Some(Account { access: jwt(1_700_000_000, "old"), ..a })).unwrap();
        let (x, y) = tokio::join!(token(&http, None), token(&http, None));
        assert_eq!(x.unwrap(), y.unwrap());
        assert_eq!(count("/secure/oauth/token"), 2, "the first, and one renewal");
        assert_ne!(current().unwrap().access, old);
        let liked = super::super::soundcloud::liked(&http).await.unwrap();
        assert_eq!(liked.iter().map(|(t, at)| (t.title.as_str(), *at)).collect::<Vec<_>>(), [("Song 1", 1_636_402_156), ("Song 2", 1_636_402_156), ("Song 3", 1_636_402_156)]);
        super::super::soundcloud::like(&http, "sc.5", true).await.unwrap();
        super::super::soundcloud::like(&http, "sc.5", false).await.unwrap();
        assert_eq!((count("PUT /api-v2/users/7/track_likes/5"), count("DELETE /api-v2/users/7/track_likes/5")), (1, 1));
        // Wants a browser for it: known from any other no.
        assert_eq!(super::super::soundcloud::like(&http, "sc.6", true).await.unwrap_err().to_string(), super::super::soundcloud::BROWSER_ONLY);
        // Turned away for good: said, kept as ended, and not asked again.
        let now = current().unwrap().access;
        assert_eq!(token(&http, Some(&now)).await.unwrap_err().to_string(), SESSION_ENDED);
        let n = asked.lock().len();
        assert_eq!(token(&http, Some(&now)).await.unwrap_err().to_string(), SESSION_ENDED);
        assert!(current().unwrap().ended && asked.lock().len() == n);
        sign_out();
        assert!(current().is_none() && token(&http, None).await.unwrap().is_none());
    }
}
