#![allow(dead_code)]
//! Live probe of Spotify's recommendation services for the logged-in
//! account. Prints only counts, timings and response shapes (no names).
#[path = "../src/core/metastore.rs"]
mod metastore;
#[path = "../src/core/model.rs"]
#[allow(dead_code)]
mod model;
#[path = "../src/core/native.rs"]
mod native;
use serde_json::Value;
use std::time::Instant;

fn shape(v: &Value, depth: usize) -> String {
    match v {
        Value::Object(m) if depth < 3 => format!("{{{}}}", m.iter().map(|(k, x)| format!("{k}:{}", shape(x, depth + 1))).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!("{{{} keys}}", m.len()),
        Value::Array(a) => format!("[{}× {}]", a.len(), a.first().map(|x| shape(x, depth + 1)).unwrap_or_default()),
        Value::String(_) => "s".into(),
        Value::Number(_) => "n".into(),
        Value::Bool(_) => "b".into(),
        Value::Null => "null".into(),
    }
}

#[tokio::main]
async fn main() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let dir = dirs::data_dir().unwrap().join("liquify/librespot");
    let config = librespot_core::config::SessionConfig { metadata_only: true, ..Default::default() };
    let b = native::Browse::connect(&dir, None, None, config).await.expect("connect");
    let pl = std::env::var("PL").expect("PL=<playlist id>");
    let snap = b.playlist_snapshot(&pl).await.expect("snapshot");
    let tracks: Vec<&String> = snap.uris.iter().filter(|u| u.starts_with("spotify:track:")).collect();
    println!("playlist: {} songs", tracks.len());
    let seed = tracks.last().map(|s| s.to_string()).unwrap_or_default();
    let ids: Vec<String> = tracks.iter().rev().take(20).map(|u| u.rsplit(':').next().unwrap().to_string()).collect();
    let probes: Vec<(&str, String, Option<String>)> = vec![
        ("extendp", "/playlistextender/extendp/".into(), Some(serde_json::json!({"playlistURI": format!("spotify:playlist:{pl}"), "trackSkipIDs": [], "numResults": 20}).to_string())),
        ("apollo-tracks-playlist", format!("/radio-apollo/v3/tracks/spotify:playlist:{pl}?autoplay=true&count=20"), None),
        ("apollo-stations-playlist", format!("/radio-apollo/v3/stations/spotify:playlist:{pl}?autoplay=false&count=20"), None),
        ("apollo-tracks-track", format!("/radio-apollo/v3/tracks/{seed}?autoplay=true&count=20"), None),
        ("inspiredby", format!("/inspiredby-mix/v2/seed_to_playlist/{seed}?response-format=json"), None),
        ("extendp-seeds", "/playlistextender/extendp/".into(), Some(serde_json::json!({"trackIDs": ids, "trackSkipIDs": ids, "numResults": 20}).to_string())),
        ("extendp-skip", "/playlistextender/extendp/".into(), Some(serde_json::json!({"playlistURI": format!("spotify:playlist:{pl}"), "trackSkipIDs": ids, "numResults": 20}).to_string())),
        ("apollo-collection", format!("/radio-apollo/v3/tracks/spotify:user:{}:collection?autoplay=true&count=20", b.username()), None),
        ("apollo-prev", format!("/radio-apollo/v3/tracks/spotify:playlist:{pl}?autoplay=true&count=20&prev_tracks={}", ids.join(",")), None),
    ];
    for (name, ep, body) in probes {
        let t = Instant::now();
        let r = b.spclient_json(if body.is_some() { "POST" } else { "GET" }, &ep, body.as_deref()).await;
        match r {
            Ok(v) => {
                let s = shape(&v, 0);
                println!("{name}: ok {:?} {}", t.elapsed(), &s[..s.len().min(600)]);
            }
            Err(e) => println!("{name}: ERR {:?} {e:#}", t.elapsed()),
        }
    }
    b.shutdown();
}
