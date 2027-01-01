//! Internet radio: the stations of radio-browser.info (a free, open directory, no key), and
//! the stream of the one playing.
//!
//! A station is a song without an end (`radio:<its ID in the directory>`), so lists, hearts,
//! playlists and the queue know it already. Its stream fills a buffer the sound engine reads
//! ([`open`]); the names of songs the station sends along come out of it ([`titles`]).

use super::catalog::SearchResults;
use super::model::{Art, Track};
use super::youtube::Shelf;
use anyhow::{Context, Result, anyhow, bail};
use parking_lot::{Condvar, Mutex};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;

const PREFIX: &str = "radio:";
/// The directory's servers, each with all of it: the next one answers when one doesn't.
const SERVERS: [&str; 4] = ["https://de1.api.radio-browser.info", "https://fi1.api.radio-browser.info", "https://at1.api.radio-browser.info", "https://de2.api.radio-browser.info"];
/// Kept ahead of what's heard (~30 s at 128 kbit/s); more waits at the station.
const BUFFER: usize = 512 * 1024;
/// In before a station starts: the decoder's first look, and a moment's reserve.
const START: usize = 24 * 1024;
/// Nothing came for this long: the connection is gone.
const SILENT: Duration = Duration::from_secs(20);

static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| {
    crate::http_client_builder()
        .user_agent(concat!("Liquify/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(6))
        .read_timeout(SILENT)
        .build()
        .unwrap_or_default()
});

pub fn is_radio(uri: &str) -> bool {
    uri.starts_with(PREFIX)
}

// ------------------------------------------------------------------ The directory

/// `path` from the first server that answers.
async fn ask(path: &str, query: &[(&str, &str)]) -> Result<Value> {
    // (The one that answered last time first.)
    static GOOD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let first = GOOD.load(std::sync::atomic::Ordering::Relaxed);
    let mut why = anyhow!("The radio directory can't be reached right now");
    for i in (0..SERVERS.len()).map(|i| (first + i) % SERVERS.len()) {
        let got = async {
            let r = HTTP.get(format!("{}{path}", SERVERS[i])).query(query).timeout(Duration::from_secs(8)).send().await?.error_for_status()?;
            anyhow::Ok(r.json::<Value>().await?)
        };
        match got.await {
            Ok(v) => {
                GOOD.store(i, std::sync::atomic::Ordering::Relaxed);
                return Ok(v);
            }
            Err(e) => {
                log::info!("radio directory {}: {e:#}", SERVERS[i]);
                why = e.context("The radio directory can't be reached right now");
            }
        }
    }
    Err(why)
}

/// The stations in an answer, those Liquify can play, once each.
fn stations(v: &Value) -> Vec<Track> {
    let mut seen = HashSet::new();
    let all = v.as_array().into_iter().flatten();
    all.filter_map(station).filter(|t| seen.insert((t.title.to_lowercase(), t.quality.clone()))).collect()
}

fn station(v: &Value) -> Option<Track> {
    let s = |k: &str| v[k].as_str().unwrap_or_default().trim();
    // shortcut: no HLS (a tenth of the popular stations, its parts are MPEG-TS); add a
    // demuxer when stations people ask for are missing.
    if v["hls"].as_i64() == Some(1) || !["MP3", "AAC", "AAC+", "OGG", "FLAC"].contains(&s("codec")) {
        return None;
    }
    let (id, name) = (s("stationuuid"), s("name").trim_matches(|c: char| !c.is_alphanumeric() && !"()[]!?.".contains(c)));
    if name.is_empty() || !is_id(id) {
        return None;
    }
    let tags: Vec<&str> = s("tags").split(',').map(str::trim).filter(|t| !t.is_empty() && t.len() < 24).take(3).collect();
    let about: Vec<&str> = [short(s("country"))].into_iter().chain(tags).filter(|x| !x.is_empty()).collect();
    let picture = s("favicon");
    let drawn = picture.starts_with("http") && !["ico", "svg"].contains(&picture.rsplit(['.', '?']).next().unwrap_or_default().to_lowercase().as_str());
    let rate = v["bitrate"].as_i64().unwrap_or(0);
    Some(Track {
        id: id.into(),
        uri: format!("{PREFIX}{id}"),
        title: name.into(),
        artists: if about.is_empty() { vec![] } else { vec![(about.join(" · "), String::new())] },
        art: if drawn { Art::Url(picture.into()) } else { Art::default() },
        quality: if rate > 0 { format!("{} · {rate} kbps", s("codec")) } else { s("codec").into() },
        playable: true,
        ..Default::default()
    })
}

/// The list has the countries by their official names ("The Russian Federation").
fn short(country: &str) -> &str {
    match country.strip_prefix("The ").unwrap_or(country) {
        "United States Of America" => "United States",
        "United Kingdom Of Great Britain And Northern Ireland" => "United Kingdom",
        "Russian Federation" => "Russia",
        "Islamic Republic Of Iran" => "Iran",
        "Syrian Arab Republic" => "Syria",
        "Republic Of Korea" => "South Korea",
        c => c,
    }
}

/// (It goes into addresses.)
fn is_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

const BEST: [(&str, &str); 4] = [("order", "clickcount"), ("reverse", "true"), ("hidebroken", "true"), ("limit", "60")];

async fn search_by(what: &str, value: &str) -> Result<Vec<Track>> {
    let mut q = BEST.to_vec();
    q.push((what, value));
    ask("/json/stations/search", &q).await.map(|v| stations(&v))
}

/// Home's shelves: the listener's country, what the world listens to, and some genres.
pub async fn home(country: Option<String>) -> Result<Vec<Shelf>> {
    let shelf = |title: &str, r: Result<Vec<Track>>| r.map(|t| (title.to_string(), "rows".to_string(), vec![], t.into_iter().take(12).collect::<Vec<_>>()));
    let near = async {
        match &country {
            Some(c) => search_by("countrycode", c).await,
            None => Ok(vec![]),
        }
    };
    // (Exactly this tag: "pop" is in "popular science" too.)
    let genre = |tag: &'static str| async move {
        let mut q = BEST.to_vec();
        q.extend([("tag", tag), ("tagExact", "true")]);
        ask("/json/stations/search", &q).await.map(|v| stations(&v))
    };
    let (near, world, pop, jazz, classical, electronic, news) =
        tokio::join!(near, ask("/json/stations/search", &BEST), genre("pop"), genre("jazz"), genre("classical"), genre("electronic"), genre("news"));
    let world = world.map(|v| stations(&v));
    let all = [shelf("Popular near you", near), shelf("Popular everywhere", world), shelf("Pop", pop), shelf("Jazz", jazz), shelf("Classical", classical), shelf("Electronic", electronic), shelf("News and talk", news)];
    let mut out = vec![];
    let mut why = None;
    for s in all {
        match s {
            Ok(s) if s.3.is_empty() => {}
            Ok(s) => out.push(s),
            Err(e) => why = Some(e),
        }
    }
    match why {
        Some(e) if out.is_empty() => Err(e),
        _ => Ok(out),
    }
}

/// Stations by name, then those of a country or a genre called that.
pub async fn search(q: &str) -> Result<SearchResults> {
    let q = q.trim().to_lowercase();
    let (name, country, tag) = tokio::join!(search_by("name", &q), search_by("country", &q), search_by("tag", &q));
    if let (Err(_), Err(_), Err(_)) = (&name, &country, &tag) {
        return name.map(|_| Default::default());
    }
    let mut seen = HashSet::new();
    let all = [country, name, tag].into_iter().filter_map(Result::ok).flatten();
    Ok(SearchResults { tracks: all.filter(|t| seen.insert(t.uri.clone())).take(60).collect(), ..Default::default() })
}

/// The country this device says it's in (two letters).
pub fn country() -> Option<String> {
    #[cfg(target_os = "android")]
    let found = crate::android::country();
    #[cfg(target_os = "linux")]
    let found = zone_country();
    #[cfg(not(any(target_os = "android", target_os = "linux")))]
    let found: Option<String> = None;
    found.or_else(|| sys_locale::get_locale()?.split(['-', '_']).find(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_uppercase())).map(str::to_string))
}

/// From the time zone: the language says less about it (English, set to the US, in Iraq).
#[cfg(target_os = "linux")]
fn zone_country() -> Option<String> {
    let zone = std::fs::canonicalize("/etc/localtime").ok()?;
    let zone = zone.to_str()?.split_once("/zoneinfo/")?.1.to_string();
    let table = std::fs::read_to_string("/usr/share/zoneinfo/zone.tab").ok()?;
    table.lines().filter(|l| !l.starts_with('#')).find_map(|l| {
        let mut f = l.split('\t');
        let code = f.next()?;
        (f.nth(1)? == zone).then(|| code.to_string())
    })
}

// ------------------------------------------------------------------ The stream

#[derive(Default)]
struct Flow {
    data: VecDeque<u8>,
    /// The station hung up (or something else plays): no more comes.
    over: bool,
}

/// The station on the air.
struct Live {
    path: PathBuf,
    /// What kind of file it reads like ("mp3", "aac", "ogg", "flac").
    kind: &'static str,
    flow: Mutex<Flow>,
    came: Condvar,
    room: tokio::sync::Notify,
}
impl Live {
    /// Enough is in for now.
    fn full(&self) -> bool {
        let g = self.flow.lock();
        !g.over && g.data.len() >= BUFFER
    }
    /// What came goes in; the song's name that was in it. None: nobody listens anymore.
    fn take_in(&self, b: &[u8], names: &mut Names) -> Option<Option<String>> {
        let mut g = self.flow.lock();
        (!g.over).then(|| names.sift(b, &mut g.data))
    }
    fn end(&self) {
        self.flow.lock().over = true;
        self.came.notify_all();
        self.room.notify_one();
    }
}

static LIVE: Mutex<Option<Arc<Live>>> = Mutex::new(None);
static TITLE: LazyLock<watch::Sender<(PathBuf, String)>> = LazyLock::new(|| watch::channel(Default::default()).0);

/// What the station on `path` says is on ("Artist - Song"), each time it says so.
pub fn titles() -> watch::Receiver<(PathBuf, String)> {
    TITLE.subscribe()
}

/// The name the sound engine knows a station by (no file is ever there).
pub fn path_of(uri: &str) -> PathBuf {
    PathBuf::from(uri)
}
pub fn is_path(p: &Path) -> bool {
    p.to_str().is_some_and(is_radio)
}

/// The station pauses: its connection closes.
pub fn leave() {
    if let Some(l) = LIVE.lock().take() {
        l.end();
    }
}

/// Connects to a station; its sound is there to read once this returns.
pub async fn tune(uri: &str) -> Result<PathBuf> {
    let id = uri.strip_prefix(PREFIX).filter(|id| is_id(id)).context("This station isn't in the directory anymore")?;
    // (This also counts the listener for the directory's "popular", as it asks apps to.)
    let v = ask(&format!("/json/url/{id}"), &[]).await?;
    let url = v["url"].as_str().filter(|u| !u.is_empty()).context("This station isn't in the directory anymore")?;
    connect(uri, url).await
}

async fn connect(uri: &str, url: &str) -> Result<PathBuf> {
    let mut url = url.to_string();
    for _ in 0..4 {
        if !url.starts_with("http://") && !url.starts_with("https://") {
            bail!("This station's address isn't one Liquify can play");
        }
        let r = HTTP.get(&url).header("Icy-MetaData", "1").send().await.context("The station doesn't answer right now")?;
        if !r.status().is_success() {
            bail!("The station answers {} right now", r.status().as_u16());
        }
        let kind = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
        let list = ["mpegurl", "scpls", "xspf", "x-ms-asf", "text/"].iter().any(|k| kind.contains(k));
        if !list {
            return air(uri, r, &kind).await;
        }
        let text = head(r, 64 * 1024).await?;
        url = first_address(&text).context("Liquify can't play this station's kind of stream yet")?;
    }
    bail!("This station's address leads nowhere")
}

/// The start of a small text (a station that sends sound as one doesn't end).
async fn head(mut r: reqwest::Response, most: usize) -> Result<String> {
    let mut out = vec![];
    while let Some(b) = r.chunk().await? {
        out.extend_from_slice(&b);
        if out.len() >= most {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The stream's address in a playlist file (M3U or PLS). None: HLS, or nothing there.
fn first_address(text: &str) -> Option<String> {
    if text.contains("#EXT-X-") {
        return None;
    }
    text.lines().map(str::trim).find_map(|l| {
        let l = if l.to_lowercase().starts_with("file") { l.split_once('=')?.1.trim() } else { l };
        l.starts_with("http").then(|| l.to_string())
    })
}

/// Takes the songs' names out of the sound: after every `every` bytes of it comes a length
/// (in 16s) and that much text.
struct Names {
    every: usize,
    left: usize,
    text: Vec<u8>,
    want: Option<usize>,
}
impl Names {
    fn new(every: usize) -> Self {
        Self { every, left: every, text: vec![], want: None }
    }
    /// The sound in `b` goes to `out`; the last name that was in it.
    fn sift(&mut self, mut b: &[u8], out: &mut VecDeque<u8>) -> Option<String> {
        if self.every == 0 {
            out.extend(b);
            return None;
        }
        let mut name = None;
        while !b.is_empty() {
            if self.left > 0 {
                let n = self.left.min(b.len());
                out.extend(&b[..n]);
                self.left -= n;
                b = &b[n..];
                continue;
            }
            let want = match self.want {
                Some(w) => w,
                None => {
                    let w = b[0] as usize * 16;
                    b = &b[1..];
                    self.want = Some(w);
                    w
                }
            };
            let n = (want - self.text.len()).min(b.len());
            self.text.extend_from_slice(&b[..n]);
            b = &b[n..];
            if self.text.len() == want {
                if want > 0 {
                    name = title(&self.text).or(name);
                }
                self.text.clear();
                self.want = None;
                self.left = self.every;
            }
        }
        name
    }
}

/// `StreamTitle='Artist - Song';StreamUrl='…';` → `Artist - Song` (UTF-8, or as old servers
/// write it).
fn title(raw: &[u8]) -> Option<String> {
    let text = match std::str::from_utf8(raw) {
        Ok(t) => t.to_string(),
        Err(_) => raw.iter().map(|b| *b as char).collect(),
    };
    let from = text.split_once("StreamTitle='")?.1;
    let t = from.split_once("';").map_or_else(|| from.trim_end_matches(['\0', ';', '\'']), |(t, _)| t).trim();
    Some(t.trim_matches(['-', ' ']).chars().take(200).collect())
}

async fn air(uri: &str, mut r: reqwest::Response, kind: &str) -> Result<PathBuf> {
    let every = r.headers().get("icy-metaint").and_then(|v| v.to_str().ok()?.trim().parse().ok()).unwrap_or(0);
    let kind = if kind.contains("aac") || kind.contains("mp4a") { "aac" } else if kind.contains("ogg") || kind.contains("opus") { "ogg" } else if kind.contains("flac") { "flac" } else { "mp3" };
    let live = Arc::new(Live { path: path_of(uri), kind, flow: Mutex::default(), came: Condvar::new(), room: tokio::sync::Notify::new() });
    if let Some(before) = LIVE.lock().replace(live.clone()) {
        before.end();
    }
    TITLE.send_replace((live.path.clone(), String::new()));
    let l = live.clone();
    tokio::spawn(async move {
        let mut names = Names::new(every);
        while let Ok(Some(b)) = r.chunk().await {
            let Some(name) = l.take_in(&b, &mut names) else { return };
            l.came.notify_all();
            if let Some(n) = name {
                TITLE.send_if_modified(|t| {
                    let new = t.0 != l.path || t.1 != n;
                    *t = (l.path.clone(), n);
                    new
                });
            }
            while l.full() {
                l.room.notified().await;
            }
        }
        l.end();
    });
    let at = Instant::now();
    while at.elapsed() < Duration::from_secs(12) {
        {
            let g = live.flow.lock();
            if g.data.len() >= START {
                return Ok(live.path.clone());
            }
            if g.over {
                bail!("The station sends nothing right now");
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    live.end();
    bail!("The station sends nothing right now")
}

/// The station's sound, for the decoder, and what kind it is.
pub fn open(path: &Path) -> Option<(impl Read + Seek + Send + Sync + use<>, &'static str)> {
    let live = LIVE.lock().clone().filter(|l| l.path == path)?;
    let kind = live.kind;
    Some((Listener { live, at: 0 }, kind))
}

struct Listener {
    live: Arc<Live>,
    at: u64,
}
impl Read for Listener {
    /// Waits for the station; nothing for [`SILENT`], and it's over.
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut g = self.live.flow.lock();
        while g.data.is_empty() {
            if g.over || self.live.came.wait_for(&mut g, SILENT).timed_out() {
                return Ok(0);
            }
        }
        let n = g.data.read(out)?;
        drop(g);
        self.live.room.notify_one();
        self.at += n as u64;
        Ok(n)
    }
}
/// The engine is done with it: so is the connection.
impl Drop for Listener {
    fn drop(&mut self) {
        self.live.end();
        LIVE.lock().take_if(|l| Arc::ptr_eq(l, &self.live));
    }
}
impl Seek for Listener {
    /// (Only "where am I": what's on the air can't be gone back to.)
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        match to {
            SeekFrom::Current(0) => Ok(self.at),
            SeekFrom::Start(n) if n == self.at => Ok(n),
            _ => Err(std::io::ErrorKind::Unsupported.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn stations_liquify_cannot_play_are_left_out() {
        let of = |name: &str, codec: &str, hls: i64| json!({"stationuuid": format!("b6fa9d93-97bf-48b0-8624-{:0>12x}", name.len() * 31 + codec.len()), "name": name, "codec": codec, "hls": hls, "bitrate": 128, "country": "Iraq", "tags": "pop,hits", "favicon": "https://x/y.ico"});
        let v = json!([of("One", "MP3", 0), of("one", "MP3", 0), of("Two", "AAC+", 1), of("Three", "UNKNOWN", 0), of("  ", "MP3", 0), {"stationuuid": "../../x", "name": "Bad", "codec": "MP3"}, of("Four", "AAC", 0)]);
        let all = stations(&v);
        assert_eq!(all.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["One", "Four"]);
        assert_eq!(all[0].artist_names(), "Iraq · pop · hits");
        assert_eq!(all[0].art, Art::default(), "no icon files as pictures");
        assert_eq!([short("The Russian Federation"), short("The Netherlands"), short("Iraq")], ["Russia", "Netherlands", "Iraq"]);
    }

    #[test]
    fn names_come_out_of_the_sound_however_it_is_cut() {
        let text = |t: &str| {
            let mut s = format!("StreamTitle='{t}';").into_bytes();
            s.resize(s.len().div_ceil(16) * 16, 0);
            [vec![(s.len() / 16) as u8], s].concat()
        };
        let sound: Vec<u8> = (0..40).collect();
        let sent = [&sound[..10], &text("A - It's B"), &sound[10..20], &[0], &sound[20..30], &text(""), &sound[30..]].concat();
        for cut in [1, 3, 7, sent.len()] {
            let (mut n, mut out, mut names) = (Names::new(10), VecDeque::new(), vec![]);
            sent.chunks(cut).for_each(|b| names.extend(n.sift(b, &mut out)));
            assert_eq!(Vec::from(out), sound, "cut {cut}");
            if cut < 7 {
                assert_eq!(names, ["A - It's B", ""], "cut {cut}");
            }
        }
        assert_eq!(title(b"StreamTitle='Caf\xe9").as_deref(), Some("Café"));
        assert_eq!(title(b"StreamUrl='x';"), None);
    }

    #[test]
    fn a_playlist_file_gives_its_first_address() {
        assert_eq!(first_address("[playlist]\nNumberOfEntries=1\nFile1=http://a/b\n").as_deref(), Some("http://a/b"));
        assert_eq!(first_address("#EXTM3U\n#EXTINF:-1,X\nhttps://a/c\n").as_deref(), Some("https://a/c"));
        assert_eq!(first_address("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nhttps://a/c.m3u8"), None, "HLS");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_station_plays_from_what_comes_and_ends_when_it_hangs_up() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let sound: Vec<u8> = (0..60_000u32).map(|i| i as u8).collect();
        let send = sound.clone();
        std::thread::spawn(move || {
            for (i, s) in l.incoming().take(2).enumerate() {
                let mut s = s.unwrap();
                let _ = s.read(&mut [0; 2048]);
                let _ = if i == 0 {
                    write!(s, "HTTP/1.0 200 OK\r\nContent-Type: audio/x-scpls\r\n\r\nFile1=http://{at}/live")
                } else {
                    write!(s, "HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\n\r\n").and_then(|_| s.write_all(&send))
                };
            }
        });
        let p = connect("radio:test", &format!("http://{at}/list")).await.unwrap();
        let (mut r, kind) = open(&p).unwrap();
        assert_eq!(kind, "mp3");
        assert!(open(Path::new("radio:other")).is_none());
        let got = tokio::task::spawn_blocking(move || {
            let mut v = vec![];
            r.read_to_end(&mut v).unwrap();
            v
        });
        assert_eq!(got.await.unwrap(), sound);
        assert!(open(&p).is_none(), "heard out: the connection is gone");
    }
}
