//! Playlist files (M3U, M3U8), as every other player reads and writes them: a local playlist
//! saved as one, and one made into a local playlist.

use super::library::{Library, LocalTrack, is_audio, mtime, read_track, sanitize};
use super::model::{Art, Track, parse_spotify_link, share_link};
use super::{soundcloud, youtube};
use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// The playlist's text, for a file in `dir`: paths relative to it where they can be (the
/// folder can then move, or be on a drive that's somewhere else on another computer), and the
/// web address of a song that's no file (SoundCloud's have none to give: their own ID).
pub fn write(name: &str, tracks: &[Track], dir: &Path) -> String {
    let line = |s: &str| s.replace(['\n', '\r'], " ");
    let mut out = format!("#EXTM3U\n#PLAYLIST:{}\n", line(name));
    for t in tracks {
        let title = if t.artists.is_empty() { t.title.clone() } else { format!("{} - {}", t.artist_names(), t.title) };
        let path = if t.is_local() { relative(Path::new(&t.path), dir).to_string_lossy().into_owned() } else { share_link(&t.uri).unwrap_or_else(|| t.uri.clone()) };
        // (A name starting with # would read as a comment.)
        let path = if path.starts_with('#') { format!("./{path}") } else { path };
        out.push_str(&format!("#EXTINF:{},{}\n{path}\n", t.duration_ms.div_ceil(1000), line(&title)));
    }
    out
}

/// `path` seen from `dir`: through at most three folders up, else as it is.
fn relative(path: &Path, dir: &Path) -> PathBuf {
    let common = path.components().zip(dir.components()).take_while(|(a, b)| a == b).count();
    let up = dir.components().count() - common;
    if up > 3 || common < 2 {
        return path.into();
    }
    std::iter::repeat_n(Component::ParentDir, up).chain(path.components().skip(common)).collect()
}

/// Saves a local playlist as `<dir>/<its name>.m3u8`; another file of that name stays, and
/// this one gets a number. The file's path.
pub fn export(lib: &Mutex<Library>, id: i64, dir: &Path) -> Result<PathBuf> {
    let (name, tracks) = {
        let l = lib.lock();
        let name = l.playlists()?.into_iter().find(|p| p.id == id).context("The playlist is gone")?.name;
        (name, l.playlist(id)?)
    };
    if tracks.is_empty() {
        bail!("This playlist is empty");
    }
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let text = write(&name, &tracks, dir);
    let base = sanitize(&name);
    for n in 1.. {
        let file = dir.join(if n == 1 { format!("{base}.m3u8") } else { format!("{base} ({n}).m3u8") });
        match std::fs::read(&file) {
            Ok(old) if old == text.as_bytes() => return Ok(file),
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) if file.exists() => continue,
            // (A folder that can't be looked into: every number fails, it tried them forever.)
            Err(e) => return Err(e).with_context(|| format!("write {}", file.display())),
        }
        std::fs::write(&file, &text).inspect_err(|_| drop(std::fs::remove_file(&file))).with_context(|| format!("write {}", file.display()))?;
        return Ok(file);
    }
    unreachable!()
}

#[derive(Debug, PartialEq)]
struct Entry {
    path: String,
    /// "Artist - Title", when the file says.
    label: String,
    /// A song that's no file, by the address `write` gives it.
    song: Option<Track>,
}

/// The song at such an address.
fn song_at(link: &str, label: &str, secs: u64) -> Option<Track> {
    let uri = match link.strip_prefix("https://music.youtube.com/watch?v=") {
        Some(id) => format!("ytmusic:track:{}", id.split('&').next().unwrap_or(id)),
        None if soundcloud::is_soundcloud(link) => link.into(),
        None => parse_spotify_link(link).filter(|u| u.starts_with("spotify:track:"))?,
    };
    let (artist, title) = label.split_once(" - ").unwrap_or(("", label));
    let id = uri.rsplit(':').next().unwrap_or_default().to_string();
    let art = if youtube::is_youtube(&uri) { Art::Url(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")) } else { Art::None };
    let artists = artist.split(", ").filter(|a| !a.is_empty()).map(|a| (a.to_string(), String::new())).collect();
    (!title.is_empty()).then(|| Track { id, uri, title: title.into(), artists, duration_ms: secs * 1000, playable: true, art, ..Default::default() })
}

/// The playlist's name (if it says one) and its entries. Web addresses are left out, and counted.
fn parse(bytes: &[u8]) -> (Option<String>, Vec<Entry>, usize) {
    // (An .m3u without UTF-8 is Latin-1, as Winamp wrote it.)
    let text = match std::str::from_utf8(bytes) {
        Ok(t) => t.trim_start_matches('\u{feff}').to_string(),
        Err(_) => bytes.iter().map(|b| *b as char).collect(),
    };
    let (mut name, mut label, mut secs, mut out, mut web) = (None, String::new(), 0, vec![], 0);
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(n) = l.strip_prefix("#PLAYLIST:") {
            name = Some(n.trim().to_string()).filter(|n| !n.is_empty());
        } else if let Some(i) = l.strip_prefix("#EXTINF:") {
            let (s, t) = i.split_once(',').unwrap_or_default();
            (label, secs) = (t.trim().to_string(), s.trim().parse().unwrap_or(0));
        } else if !l.starts_with('#') {
            let label = std::mem::take(&mut label);
            if let Some(song) = song_at(l, &label, std::mem::take(&mut secs)) {
                out.push(Entry { path: String::new(), label, song: Some(song) });
                continue;
            }
            let path = match url::Url::parse(l) {
                Ok(u) if u.scheme() == "file" => u.to_file_path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
                // (C:\… reads as an address with the scheme "c".)
                Ok(u) if u.scheme().len() > 1 && l.contains("://") => {
                    web += 1;
                    continue;
                }
                _ => l.to_string(),
            };
            out.push(Entry { path, label, song: None });
        }
    }
    (name, out, web)
}

/// A path without its "." and ".." (the folders needn't exist here).
fn plain(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            c => out.push(c),
        }
    }
    out
}

#[derive(Debug, Default, PartialEq)]
pub struct Imported {
    pub id: i64,
    pub name: String,
    pub songs: usize,
    pub missing: usize,
}

/// A playlist file made into a local playlist. Its songs are found at their paths; else, for a
/// file from another computer or folder, in the library: by the end of the path, then by
/// "Artist - Title". (A song outside the music folders joins the library.)
pub fn import(lib: &Mutex<Library>, file: &Path) -> Result<Imported> {
    let size = std::fs::metadata(file).with_context(|| format!("open {}", file.display()))?.len();
    let bad = || format!("{} isn't a playlist Liquify can read (M3U or M3U8)", file.file_name().unwrap_or_default().to_string_lossy());
    if size > 20 << 20 || !file.extension().is_some_and(|e| e.eq_ignore_ascii_case("m3u") || e.eq_ignore_ascii_case("m3u8")) {
        bail!(bad());
    }
    let (name, entries, web) = parse(&std::fs::read(file)?);
    if entries.is_empty() {
        bail!(if web > 0 { "This playlist only has web addresses, no songs on a drive".to_string() } else { bad() });
    }
    let dir = file.parent().unwrap_or(Path::new("/"));
    let known = lib.lock().tracks(None)?;
    let by_path: HashMap<&str, i64> = known.iter().map(|t| (t.path.as_str(), t.id)).collect();
    let mut by_file: HashMap<String, Vec<&LocalTrack>> = HashMap::new();
    let mut by_label: HashMap<String, i64> = HashMap::new();
    for t in &known {
        by_file.entry(ending(&t.path, 1)).or_default().push(t);
        by_label.entry(format!("{} - {}", t.artist, t.title).to_lowercase()).or_insert(t.id);
    }
    let mut found = vec![];
    let mut missing = web;
    for e in &entries {
        if let Some(t) = &e.song {
            found.push(Err(t));
            continue;
        }
        let there = |p: &str| {
            let p = plain(&dir.join(p));
            if let Some(id) = by_path.get(p.to_string_lossy().as_ref()) {
                return Some(*id);
            }
            if !is_audio(&p) || !p.is_file() {
                return None;
            }
            let t = read_track(&p).inspect_err(|e| log::info!("{e:#}")).ok()?;
            lib.lock().upsert(&t, mtime(&p)).ok()
        };
        // The one whose folders match furthest up, with at least its own folder's name the same.
        let elsewhere = || {
            let same = |t: &LocalTrack| (2..=4).take_while(|n| ending(&t.path, *n) == ending(&e.path, *n)).count();
            let c = by_file.get(&ending(&e.path, 1))?;
            let best = c.iter().map(|t| same(t)).max().filter(|n| *n > 0)?;
            let mut best = c.iter().filter(|t| same(t) == best);
            let first = best.next()?;
            best.next().is_none().then_some(first.id)
        };
        let labelled = || by_label.get(&e.label.to_lowercase()).copied();
        let id = there(&e.path).or_else(|| there(&e.path.replace('\\', "/"))).or_else(elsewhere).or_else(labelled);
        match id {
            Some(id) => found.push(Ok(id)),
            None => missing += 1,
        }
    }
    if found.is_empty() {
        bail!("None of the {} in this playlist are on this device", super::model::songs(entries.len() as i64));
    }
    let name = name.unwrap_or_else(|| file.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    let l = lib.lock();
    let id = l.create_playlist(&name)?;
    for f in &found {
        match f {
            Ok(file) => l.playlist_add(id, &[*file])?,
            Err(song) => l.playlist_add_song(id, song)?,
        }
    }
    Ok(Imported { id, name, songs: found.len(), missing })
}

/// The last `n` parts of a path from any system, without regard to case.
fn ending(path: &str, n: usize) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    parts[parts.len().saturating_sub(n)..].join("/").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(path: &str, artist: &str, title: &str) -> LocalTrack {
        LocalTrack { path: path.into(), artist: artist.into(), title: title.into(), duration_ms: 61_200, ..Default::default() }
    }

    #[test]
    fn a_saved_playlist_comes_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let lib = Mutex::new(Library::open_in_memory().unwrap());
        let songs = [song(&format!("{root}/A/#1.mp3"), "A", "#1"), song(&format!("{root}/B/ä, ö.flac"), "B", "Two\nlines"), song("/elsewhere/c.ogg", "", "C")];
        let id = {
            let l = lib.lock();
            let ids: Vec<i64> = songs.iter().map(|t| l.upsert(t, 0).unwrap()).collect();
            let id = l.create_playlist("Road: trip").unwrap();
            l.playlist_add(id, &[ids[2], ids[0], ids[1], ids[0]]).unwrap();
            id
        };
        let out = dir.path().join("Playlists");
        let file = export(&lib, id, &out).unwrap();
        assert_eq!(file, out.join("Road_ trip.m3u8"));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("#EXTM3U\n#PLAYLIST:Road: trip\n#EXTINF:62,C\n/elsewhere/c.ogg\n#EXTINF:62,A - #1\n../A/#1.mp3\n"), "{text}");
        // Saved again it's the same file; a different one of that name stays.
        assert_eq!(export(&lib, id, &out).unwrap(), file);
        std::fs::write(&file, "mine").unwrap();
        assert_eq!(export(&lib, id, &out).unwrap(), out.join("Road_ trip (2).m3u8"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let closed = dir.path().join("closed");
            std::fs::create_dir(&closed).unwrap();
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o600)).unwrap();
            assert!(export(&lib, id, &closed).is_err(), "and it doesn't look for a name forever");
        }
        let r = import(&lib, &out.join("Road_ trip (2).m3u8")).unwrap();
        assert_eq!((r.name.as_str(), r.songs, r.missing), ("Road: trip", 4, 0));
        let l = lib.lock();
        assert_eq!(l.playlist(r.id).unwrap(), l.playlist(id).unwrap());
    }

    #[test]
    fn songs_that_are_no_files_come_back_from_a_playlist_file() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Mutex::new(Library::open_in_memory().unwrap());
        let song = |uri: &str, title: &str, artists: &[&str]| Track { uri: uri.into(), title: title.into(), artists: artists.iter().map(|a| (a.to_string(), "x".into())).collect(), duration_ms: 61_000, ..Default::default() };
        let songs = [song("ytmusic:track:dQw4w9WgXcQ", "Up - Down", &["A", "B"]), song("spotify:track:4uLU6hMCjMI75M1A2tKUQC", "Two", &["C"]), song("soundcloud:track:sc.12", "Three", &["D"])];
        let id = {
            let l = lib.lock();
            let file = l.upsert(&super::tests::song("/m/z.mp3", "Z", "Four"), 0).unwrap();
            let id = l.create_playlist("Mixed").unwrap();
            songs.iter().for_each(|t| l.playlist_add_song(id, t).unwrap());
            l.playlist_add(id, &[file]).unwrap();
            id
        };
        let file = export(&lib, id, dir.path()).unwrap();
        let r = import(&lib, &file).unwrap();
        assert_eq!((r.songs, r.missing), (4, 0));
        let l = lib.lock();
        let told = |id| l.playlist(id).unwrap().iter().map(|t| (t.target().to_string(), t.title.clone(), t.artist_names(), t.duration_ms)).collect::<Vec<_>>();
        assert_eq!(told(r.id), told(id));
        assert!(l.playlist(r.id).unwrap()[0].playable);
    }

    #[test]
    fn a_playlist_from_another_computer_finds_its_songs() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Mutex::new(Library::open_in_memory().unwrap());
        for t in [song("/m/Blur/13/01 - Tender.mp3", "Blur", "Tender"), song("/m/X/One/01 - Intro.mp3", "X", "Intro"), song("/m/Y/Two/01 - Intro.mp3", "Y", "Intro"), song("/m/Z/z.mp3", "Zed", "Song")] {
            lib.lock().upsert(&t, 0).unwrap();
        }
        let file = dir.path().join("Mix.m3u");
        // Latin-1, Windows' line ends and paths.
        let text = "#EXTM3U\r\n#EXTINF:1,Blur - Tender\r\nC:\\Music\\Blur\\13\\01 - Tender.mp3\r\nD:\\Y\\Two\\01 - Intro.mp3\r\nD:\\q\\01 - Intro.mp3\r\n#EXTINF:9,zed - song\r\nq/other name.mp3\r\nhttp://radio.example/live.mp3\r\nD:\\Caf\u{e9}.mp3\r\n";
        std::fs::write(&file, text.chars().map(|c| c as u8).collect::<Vec<_>>()).unwrap();
        let r = import(&lib, &file).unwrap();
        assert_eq!((r.name.as_str(), r.songs, r.missing), ("Mix", 3, 3), "the Intro of nowhere, the radio and the café aren't here");
        let l = lib.lock();
        let paths: Vec<String> = l.playlist(r.id).unwrap().into_iter().map(|t| t.path).collect();
        assert_eq!(paths, ["/m/Blur/13/01 - Tender.mp3", "/m/Y/Two/01 - Intro.mp3", "/m/Z/z.mp3"]);
        drop(l);
        // Nothing of it here, or not a playlist: said, and no empty playlist is left.
        let before = lib.lock().playlists().unwrap().len();
        std::fs::write(&file, "nowhere.mp3\n").unwrap();
        assert!(import(&lib, &file).is_err());
        assert!(import(&lib, &dir.path().join("x.pdf")).is_err());
        assert_eq!(lib.lock().playlists().unwrap().len(), before);
    }
}
