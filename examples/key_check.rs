//! Live check: does Spotify hand this account's librespot session the
//! decryption keys (normal Premium playback), per access point and format?
//! Uses Liquify's stored librespot login. Prints only OK/ERR counts.
//! LIQUIFY_AP=host:port pins the access point; TRACKS=uri,uri.
use librespot_core::{authentication::Credentials, cache::Cache, config::SessionConfig, session::Session, SpotifyId, SpotifyUri};
use librespot_metadata::{Metadata, Track};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let dir = dirs::data_dir().unwrap().join("liquify/librespot");
    let cache = Cache::new(Some(&dir), None, None, None).expect("cache");
    let creds: Credentials = cache.credentials().expect("stored librespot login");
    let session = Session::new(SessionConfig::default(), None);
    session.connect(creds, false).await.expect("connect");
    tokio::time::sleep(Duration::from_millis(800)).await;
    println!("AP={} product={:?} country={}", std::env::var("LIQUIFY_AP").unwrap_or_else(|_| "default".into()), session.get_user_attribute("type"), session.country());
    let tracks = std::env::var("TRACKS").unwrap_or_default();
    let (mut ok, mut err) = (0, 0);
    let mut by_fmt = std::collections::BTreeMap::new();
    for uri in tracks.split(',').filter(|s| !s.is_empty()) {
        let su = SpotifyUri::from_uri(uri).expect("uri");
        let id = SpotifyId::try_from(&su).expect("id");
        let t = match Track::get(&session, &su).await { Ok(t) => t, Err(e) => { println!("metadata error: {e}"); continue } };
        for (fmt, file) in t.files.0.iter() {
            let r = session.audio_key().request(id, *file).await;
            let e = by_fmt.entry(format!("{fmt:?}")).or_insert((0, 0));
            if r.is_ok() { ok += 1; e.0 += 1 } else { err += 1; e.1 += 1 }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }
    println!("keys ok={ok} err={err} by format (ok, err): {by_fmt:?}");
    session.shutdown();
}
