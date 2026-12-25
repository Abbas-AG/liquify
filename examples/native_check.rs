#![allow(dead_code)]
//! Live check of the native browse layer against the logged-in account.
//! Prints only counts, timings and shapes (no names).
#[path = "../src/core/metastore.rs"]
mod metastore;
#[path = "../src/core/model.rs"]
#[allow(dead_code)]
mod model;
#[path = "../src/core/native.rs"]
mod native;
use serde_json::Value;
use std::time::Instant;

#[tokio::main]
async fn main() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let dir = dirs::data_dir().unwrap().join("liquify/librespot");
    let t = Instant::now();
    let config = librespot_core::config::SessionConfig { metadata_only: true, ..Default::default() };
    let b = native::Browse::connect(&dir, None, std::env::var("STORE").ok().map(|p| std::sync::Arc::new(metastore::Store::open(std::path::Path::new(&p)))), config).await.expect("connect");
    println!("connect {:?} product={:?}", t.elapsed(), b.product());
    // NEWEST=1: the three songs liked last (uri, when).
    if std::env::var("NEWEST").is_ok() {
        let mut c = b.raw_collection("collection").await.expect("collection");
        c.sort_by_key(|(_, at)| -at);
        for (u, at) in c.iter().filter(|(u, _)| u.starts_with("spotify:track:")).take(3) {
            println!("{u} added {at}");
        }
        b.shutdown();
        return;
    }
    // PLAYLIST_EDIT=1: the playlist protocol end to end on a playlist made for it (made,
    // renamed, a song in and out, then removed from the account's list again).
    if std::env::var("PLAYLIST_EDIT").is_ok() {
        let t = Instant::now();
        let uri = b.playlist_create("Liquify Frozen test").await.expect("create");
        let id = uri.rsplit(':').next().unwrap().to_string();
        async fn listed(b: &native::Browse, id: String) -> bool {
            b.get("/me/playlists?limit=50", None).await.unwrap().unwrap()["items"].as_array().unwrap().iter().any(|p| p["id"] == id.as_str())
        }
        println!("created in {:?}; in the account's list: {}", t.elapsed(), listed(&b, id.clone()).await);
        b.playlist_rename(&id, "Liquify Frozen test (renamed)").await.expect("rename");
        b.invalidate_playlist(&id);
        println!("renamed: {:?}", b.playlist_snapshot(&id).await.expect("snap").header["name"]);
        let song = b.raw_collection("collection").await.expect("col").into_iter().map(|(u, _)| u).find(|u| u.starts_with("spotify:track:")).unwrap();
        b.playlist_add(&id, &[song.clone()]).await.expect("add");
        println!("after add: {} song(s), right one: {}", b.playlist_snapshot(&id).await.unwrap().uris.len(), b.playlist_snapshot(&id).await.unwrap().uris.first() == Some(&song));
        b.playlist_remove(&id, &song).await.expect("remove");
        b.invalidate_playlist(&id);
        println!("after remove: {} song(s)", b.playlist_snapshot(&id).await.unwrap().uris.len());
        b.rootlist_remove(&uri).await.expect("unfollow");
        println!("removed from the account's list: {}", !listed(&b, id.clone()).await);
        b.shutdown();
        return;
    }
    // WRITE=1: a like and an unlike through Spotify's collection (Browse::collection_write)
    // of a song in one of the account's playlists that isn't liked (so nothing it had
    // changes: a song liked again would move to the top). Prints no names.
    if std::env::var("WRITE").is_ok() {
        let contains = |u: String| { let b = &b; async move { b.get(&format!("/me/library/contains?uris={u}"), None).await.unwrap().unwrap()[0].as_bool() } };
        let lists = b.get("/me/playlists?limit=50", None).await.unwrap().unwrap();
        let mut pick = None;
        'find: for l in lists["items"].as_array().into_iter().flatten() {
            let Some(id) = l["id"].as_str() else { continue };
            let snap = b.playlist_snapshot(id).await.expect("snapshot");
            for u in snap.uris.iter().filter(|u| u.starts_with("spotify:track:")).take(30) {
                if contains(u.clone()).await == Some(false) { pick = Some(u.clone()); break 'find; }
            }
        }
        let uri = pick.expect("no unliked song found");
        let t = Instant::now();
        b.collection_write(&uri, true).await.unwrap().expect("like");
        println!("like written in {:?}; liked now: {:?}", t.elapsed(), contains(uri.clone()).await);
        let t = Instant::now();
        b.collection_write(&uri, false).await.unwrap().expect("unlike");
        println!("unlike written in {:?}; liked now: {:?}", t.elapsed(), contains(uri.clone()).await);
        b.shutdown();
        return;
    }
    // TRACKS=<track uris>: per song, Spotify's availability rules for this account here
    // (country codes only as "included or not").
    if let Ok(uris) = std::env::var("TRACKS") {
        let m = b.market().expect("market");
        let uris: Vec<String> = uris.split(',').map(str::to_string).collect();
        for t in b.raw_tracks(&uris).await.expect("tracks") {
            let here = |r: &librespot_protocol::metadata::Restriction| if r.has_countries_allowed() { format!("allowed(incl={})", r.countries_allowed().as_bytes().chunks(2).any(|c| c == m.country.as_bytes())) } else if r.has_countries_forbidden() { format!("forbidden(incl={})", r.countries_forbidden().as_bytes().chunks(2).any(|c| c == m.country.as_bytes())) } else { "none".into() };
            let rs: Vec<String> = t.restriction.iter().map(|r| format!("{:?}/{:?}:{}", r.catalogue_str, r.catalogue.iter().map(|c| format!("{:?}", c.enum_value_or_default())).collect::<Vec<_>>(), here(r))).collect();
            let alts: Vec<String> = t.alternative.iter().map(|a| format!("{} restr={:?} files={}", native::gid_uri("track", a.gid()).unwrap_or_default(), a.restriction.iter().map(|r| here(r)).collect::<Vec<_>>(), a.file.len())).collect();
            let isrc: Vec<String> = t.external_id.iter().map(|e| format!("{}={}", e.type_(), e.id())).collect();
            println!("{} files={} restr={rs:?} alts={alts:?} ids={isrc:?} verdict={:?}", native::gid_uri("track", t.gid()).unwrap_or_default(), t.file.len(), native::unavailable(&t, &m));
        }
        b.shutdown();
        return;
    }
    // ARTIST=<id> TITLE=<words>: the artist's releases holding a song of that title, each
    // with its verdict here (looks for another version of an unavailable song).
    if let (Ok(artist), Ok(title)) = (std::env::var("ARTIST"), std::env::var("TITLE")) {
        let m = b.market().expect("market");
        let t0 = Instant::now();
        let mut albums = vec![];
        for kind in ["album,single,compilation,appears_on"] {
            let v = b.get(&format!("/artists/{artist}/albums?include_groups={kind}&limit=50"), None).await;
            println!("albums answer: {}", v.as_ref().map(|r| r.as_ref().map(|v| v["items"].as_array().map(|a| a.len()).unwrap_or(0).to_string()).unwrap_or_else(|e| format!("{e:#}"))).unwrap_or("not native".into()));
            if let Some(Ok(v)) = v { albums.extend(v["items"].as_array().cloned().unwrap_or_default()); }
        }
        let tl = title.to_lowercase();
        let mut found = 0;
        for a in &albums {
            let Some(id) = a["id"].as_str() else { continue };
            let Some(Ok(al)) = b.get(&format!("/albums/{id}"), None).await else { println!("  album {id}: no answer"); continue };
            if std::env::var("DEBUG").is_ok() { println!("  {:?} {:?}: {:?}", a["name"], a["album_type"], al["tracks"]["items"].as_array().map(|x| x.iter().map(|t| t["name"].as_str().unwrap_or("?").to_string()).take(3).collect::<Vec<_>>())); }
            let uris: Vec<String> = al["tracks"]["items"].as_array().into_iter().flatten().filter(|t| t["name"].as_str().is_some_and(|n| n.to_lowercase().contains(&tl))).filter_map(|t| t["uri"].as_str().map(str::to_string)).collect();
            if uris.is_empty() { continue }
            for t in b.raw_tracks(&uris).await.expect("tracks") {
                found += 1;
                println!("  {} on {:?} ({}) isrc={:?} verdict={:?}", native::gid_uri("track", t.gid()).unwrap_or_default(), a["name"], a["album_type"], t.external_id.iter().map(|e| e.id().to_string()).collect::<Vec<_>>(), native::unavailable(&t, &m));
            }
        }
        println!("{} releases, {found} matching songs, {:?}", albums.len(), t0.elapsed());
        b.shutdown();
        return;
    }
    // STANDIN=<playlist ids>: for each song Spotify keeps from this account here, whether
    // another release plays (Browse::stand_in), and how long finding out took.
    if let Ok(ids) = std::env::var("STANDIN") {
        let m = b.market().expect("market");
        for id in ids.split(',') {
            let snap = b.playlist_snapshot(id).await.expect("snapshot");
            let uris: Vec<String> = snap.uris.iter().filter(|u| u.starts_with("spotify:track:")).cloned().collect();
            for t in b.raw_tracks(&uris).await.expect("tracks").iter().filter(|t| native::unavailable(t, &m).is_some()) {
                let u = native::gid_uri("track", t.gid()).unwrap_or_default();
                let t0 = Instant::now();
                let r = b.stand_in(&u, &[]).await;
                println!("{u} {:?} -> {:?} in {:?}", t.name(), r.as_ref().map_err(|e| format!("{e:#}")), t0.elapsed());
            }
        }
        b.shutdown();
        return;
    }
    // AVAIL=<playlist ids>: how many songs Spotify's availability rules
    // keep from this account here (counts only).
    if let Ok(ids) = std::env::var("AVAIL") {
        let m = b.market().expect("market");
        println!("market: catalogue={} country known={}", m.catalogue, m.country.len() == 2);
        for id in ids.split(',') {
            let snap = b.playlist_snapshot(id).await.expect("snapshot");
            let uris: Vec<String> = snap.uris.iter().filter(|u| u.starts_with("spotify:track:")).cloned().collect();
            let ts = b.raw_tracks(&uris).await.expect("tracks");
            let (mut restr, mut ours, mut out, mut relinked, mut nofile, mut alts, mut avail) = (0, 0, 0, 0, 0, 0, 0);
            let mut cats = std::collections::BTreeMap::new();
            for t in &ts {
                if !t.restriction.is_empty() { restr += 1; }
                for r in &t.restriction { for c in &r.catalogue_str { *cats.entry(c.clone()).or_insert(0) += 1; } }
                if t.restriction.iter().any(|r| r.catalogue_str.iter().any(|c| *c == m.catalogue)) { ours += 1; }
                if !t.availability.is_empty() { avail += 1; }
                if !t.alternative.is_empty() { alts += 1; }
                if t.file.is_empty() { nofile += 1; }
                let own = native::unavailable(&pb_strip_alts(t), &m).is_some();
                let fin = native::unavailable(t, &m).is_some();
                if fin { out += 1; }
                if own && !fin { relinked += 1; }
            }
            let mut kinds = std::collections::BTreeMap::new();
            for t in &ts {
                for r in &t.restriction {
                    let cat: Vec<String> = r.catalogue.iter().map(|c| format!("{:?}", c.enum_value_or_default())).collect();
                    let here = if r.has_countries_allowed() { if r.countries_allowed().as_bytes().chunks(2).any(|c| c == m.country.as_bytes()) { "allowed-incl" } else { "allowed-excl" } }
                        else if r.has_countries_forbidden() { if r.countries_forbidden().as_bytes().chunks(2).any(|c| c == m.country.as_bytes()) { "forbidden-incl" } else { "forbidden-excl" } } else { "no-countries" };
                    *kinds.entry(format!("{}:{here}:files={}", cat.join("+"), !t.file.is_empty())).or_insert(0) += 1;
                }
                for a in &t.alternative {
                    let ok = a.restriction.iter().all(|r| if r.has_countries_allowed() { r.countries_allowed().as_bytes().chunks(2).any(|c| c == m.country.as_bytes()) } else if r.has_countries_forbidden() { !r.countries_forbidden().as_bytes().chunks(2).any(|c| c == m.country.as_bytes()) } else { true });
                    *kinds.entry(format!("alt:restr={}:here-ok={ok}:files={}", a.restriction.len(), !a.file.is_empty())).or_insert(0) += 1;
                }
            }
            println!("   kinds {kinds:?}");
            println!("{id}: {} songs ({} with metadata) | restrictions {restr} (for this catalogue {ours}) catalogues {:?} | availability dates {avail} | alternatives {alts} | no audio files {nofile} | unavailable here {out} | playable via relink {relinked}",
                uris.len(), ts.len(), cats);
        }
        b.shutdown();
        return;
    }
    if let Ok(ids) = std::env::var("TIMING") {
        let store = metastore::Store::open(std::path::Path::new(&std::env::var("STORE").expect("STORE")));
        for id in ids.split(',') {
            let t = Instant::now();
            let snap = b.playlist_snapshot(id).await.expect("snapshot");
            let t_snap = t.elapsed();
            let rows = b.playlist_rows(&snap, 0, snap.uris.len()).await.expect("rows");
            let t_all = t.elapsed();
            let order_ok = rows.iter().enumerate().all(|(i, r)| r["position"] == i && r["item"]["uri"] == snap.uris[i].as_str());
            // What the next visit (or the next launch) shows at once: disk only.
            let t = Instant::now();
            let s2 = store.playlist(id).expect("stored");
            let songs: Vec<String> = s2.uris.iter().filter(|u| u.starts_with("spotify:track:")).cloned().collect();
            let known = store.entities(&songs);
            let cached = native::rows_from(&s2.uris, 0, s2.uris.len(), |u| known.get(u));
            let t_cached = t.elapsed();
            println!("{id}: {} rows | cold: snapshot {:?}, all rows {:?} | from disk: {:?} ({} known) | order exact: {} | cached == fresh: {}",
                rows.len(), t_snap, t_all, t_cached, known.len(), order_ok, cached == rows);
        }
        b.shutdown();
        return;
    }
    if std::env::var("LIKED").is_ok() {
        if std::env::var("SORTED").is_ok() {
            let v = b.get("/me/tracks?offset=0&limit=200", None).await.unwrap().unwrap();
            let raw = b.raw_collection("collection").await.unwrap();
            let at: std::collections::HashMap<String, i64> = raw.into_iter().collect();
            let ts: Vec<i64> = v["items"].as_array().unwrap().iter().map(|e| at[e["track"]["uri"].as_str().unwrap()]).collect();
            println!("liked page: {} songs, total {}, newest first: {}, first added {} last {}", ts.len(), v["total"], ts.windows(2).all(|w| w[0] >= w[1]), ts[0], ts[ts.len() - 1]);
            b.shutdown();
            return;
        }
        let v = b.raw_collection("collection").await.expect("collection");
        let ts: Vec<i64> = v.iter().map(|(_, t)| *t).collect();
        let desc = ts.windows(2).filter(|w| w[0] >= w[1]).count();
        let asc = ts.windows(2).filter(|w| w[0] <= w[1]).count();
        let d: Vec<String> = ts.iter().take(24).map(|t| ((t - ts[0]) / 86400).to_string()).collect();
        println!("first 24 (days vs first): {}", d.join(" "));
        let mut sorted = ts.clone(); sorted.sort_unstable_by(|a, b| b.cmp(a));
        let runs = ts.windows(2).filter(|w| w[0] < w[1]).count();
        println!("ascending steps={runs}; sorted desc equals raw: {}", sorted == ts);
        println!("collection items={} first_added={} last_added={} pairs_desc={desc} pairs_asc={asc} zero_ts={}", v.len(), ts.first().unwrap_or(&0), ts.last().unwrap_or(&0), ts.iter().filter(|t| **t == 0).count());
        b.shutdown();
        return;
    }
    if let Ok(ids) = std::env::var("ORDER") {
        // Spotify's own item order, one URI per line, for comparison.
        for id in ids.split(',') {
            let v = b.raw_playlist_uris(id).await.expect("playlist");
            std::fs::write(format!("{}/order-{id}.txt", std::env::var("OUT").unwrap()), v.join("\n")).unwrap();
            println!("{id}: {} items", v.len());
        }
        b.shutdown();
        return;
    }
    let show = |name: &str, v: &Value, ms: u128| {
        let arr = |x: &Value| x.as_array().map(|a| a.len());
        let items = arr(&v["items"]).or(arr(&v["tracks"]["items"])).or(arr(&v["tracks"])).or(arr(&v["artists"]["items"])).or(arr(v));
        let first = v["items"].get(0).or(v["tracks"]["items"].get(0)).or(v["tracks"].get(0)).or(v["artists"]["items"].get(0)).cloned().unwrap_or(Value::Null);
        let inner = if first["track"].is_object() { &first["track"] } else if first["item"].is_object() { &first["item"] } else if first["album"].is_object() && first["name"].is_null() { &first["album"] } else { &first };
        let keys: Vec<&str> = inner.as_object().map(|o| o.keys().map(|k| k.as_str()).collect()).unwrap_or_default();
        let img = inner["images"].get(0).or(inner["album"]["images"].get(0)).and_then(|i| i["url"].as_str()).map(|u| u.split('/').take(3).collect::<Vec<_>>().join("/"));
        println!("{name:<28} {ms:>5} ms  items={items:?} total={} next={} title={:?} keys={keys:?} img={img:?}", v["total"], !v["next"].is_null(), v["liquify_title"].as_str());
    };
    let mut ids: Vec<(String, String)> = vec![];
    for path in ["/me", "/me/playlists?limit=50", "/me/player/recently-played?limit=30", "/me/top/tracks?limit=20", "/me/top/artists?limit=12",
                 "/me/albums?limit=50", "/me/following?type=artist&limit=50", "/me/tracks?limit=50&offset=0", "/me/tracks?limit=50&offset=50"] {
        let t = Instant::now();
        match b.get(path, None).await { Some(Ok(v)) => {
                show(path.split('?').next().unwrap(), &v, t.elapsed().as_millis());
                if path == "/me" { println!("   me: product={} country={} has_name={} images={}", v["product"], v["country"], v["display_name"].as_str().is_some_and(|s| !s.is_empty()), v["images"].as_array().map_or(0, |a| a.len())); }
                if path.starts_with("/me/playlists") { if let Some(p) = v["items"].as_array().and_then(|a| a.iter().find(|p| p["items"]["total"].as_i64().unwrap_or(0) > 60)) { ids.push(("playlist".into(), p["id"].as_str().unwrap().into())); }
                    let no_img = v["items"].as_array().map_or(0, |a| a.iter().filter(|p| p["images"].as_array().is_none_or(|i| i.is_empty())).count()); println!("   playlists without image: {no_img}"); }
                if path.starts_with("/me/tracks?limit=50&offset=0") { let t = &v["items"][0]["track"]; ids.push(("album".into(), t["album"]["id"].as_str().unwrap().into())); ids.push(("artist".into(), t["artists"][0]["id"].as_str().unwrap().into()));
                    ids.push(("contains".into(), format!("{},{},spotify:track:4uLU6hMCjMI75M1A2tKUQC", t["uri"].as_str().unwrap(), t["album"]["uri"].as_str().unwrap()))); }
            }
            Some(Err(e)) => println!("{path}: ERROR {e:#}"), None => println!("{path}: not native"),
        }
    }
    for (kind, id) in ids {
        let paths: Vec<String> = match kind.as_str() {
            "playlist" => vec![format!("/playlists/{id}?fields=x"), format!("/playlists/{id}/items?limit=50")],
            "album" => vec![format!("/albums/{id}")],
            "artist" => vec![format!("/artists/{id}"), format!("/artists/{id}/top-tracks?market=from_token"), format!("/artists/{id}/albums?limit=50")],
            _ => vec![format!("/me/library/contains?uris={id}")],
        };
        for p in paths { let t = Instant::now(); match b.get(&p, None).await {
            Some(Ok(v)) => { show(&p.split('?').next().unwrap().replace(&id, "<id>"), &v, t.elapsed().as_millis()); if kind == "contains" { println!("   contains → {v}"); } }
            Some(Err(e)) => println!("{p}: ERROR {e:#}"), None => println!("{p}: not native") } }
    }
    println!("search native? {}", b.get("/search?q=x", None).await.is_some());
    b.shutdown();
}

fn pb_strip_alts(t: &librespot_protocol::metadata::Track) -> librespot_protocol::metadata::Track {
    let mut c = t.clone();
    c.alternative.clear();
    c
}
