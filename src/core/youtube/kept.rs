//! Downloads the listener keeps: the files, apart from the cache, and their list.

use super::*;

/// Downloaded songs: in the data folder, out of reach of the cache's pruning (and of the
/// system's, which empties caches when storage runs low).
pub(super) fn kept_dir() -> PathBuf {
    crate::core::config::data_dir().join("downloads")
}

/// The downloaded songs, in the order they came: (video ID, song). The song's video is kept with it,
/// so a Spotify song still finds its audio when the cache (and its matches) is gone.
pub(super) static KEPT: std::sync::LazyLock<Mutex<Vec<(String, Track)>>> =
    std::sync::LazyLock::new(|| Mutex::new(crate::core::config::read_json(&kept_dir().join("downloads.json"))));

pub(super) fn save_kept(kept: &[(String, Track)]) {
    let r = serde_json::to_vec(kept).map_err(Into::into).and_then(|b| crate::core::config::write_private(&kept_dir().join("downloads.json"), &b, 0o644));
    if let Err(e) = r {
        log::warn!("the list of downloads wasn't saved: {e:#}");
    }
}

/// The downloaded songs, in the order they came.
pub fn downloads() -> Vec<Track> {
    KEPT.lock().iter().map(|(_, t)| t.clone()).collect()
}

/// A song that can be downloaded: YouTube Music's, or Spotify's (through its match).
pub fn can_download(t: &Track) -> bool {
    video_id(&t.uri).is_some() || t.uri.starts_with("spotify:track:")
}

/// What the downloads take on disk (a file two songs share counted once).
pub fn downloads_bytes() -> u64 {
    let ids: std::collections::HashSet<String> = KEPT.lock().iter().map(|(id, _)| id.clone()).collect();
    ids.iter().filter_map(|id| kept_dir().join(format!("{id}.m4a")).metadata().ok()).map(|m| m.len()).sum()
}

pub fn is_downloaded(uri: &str) -> bool {
    KEPT.lock().iter().any(|(_, t)| t.uri == uri)
}

/// The downloads' URIs, for marking them in lists.
pub fn downloaded_uris() -> std::collections::HashSet<String> {
    KEPT.lock().iter().map(|(_, t)| t.uri.clone()).collect()
}

/// Every one of `tracks` is a download.
pub fn all_downloaded(tracks: &[Track]) -> bool {
    let kept = KEPT.lock();
    let uris: std::collections::HashSet<&str> = kept.iter().map(|(_, t)| t.uri.as_str()).collect();
    !tracks.is_empty() && tracks.iter().all(|t| uris.contains(t.uri.as_str()))
}

/// The matches in `json` (a matches.json), in this run only.
#[cfg(test)]
pub fn pretend_matched(json: &[u8]) {
    *MATCHES.lock() = serde_json::from_slice(json).unwrap();
}

/// `uri` looked for, and not found, in this run only.
#[cfg(test)]
pub fn pretend_not_there(uri: &str) {
    MATCHES.lock().insert(uri.to_string(), (String::new(), unix_now()));
}

/// The file `path`, all there, read as one still downloading (`on` false: as itself again).
#[cfg(test)]
pub fn pretend_growing(path: &std::path::Path, on: bool) {
    let mut g = PARTIALS.lock();
    g.remove(path);
    if on {
        let len = path.metadata().unwrap().len();
        g.insert(path.to_path_buf(), Arc::new(Partial { len, starts: vec![0], state: std::sync::Mutex::new((vec![len], Some(Ok(())))), part: path.to_path_buf(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() }));
    }
}

/// `t` listed as a download (with no file), in this run only.
#[cfg(test)]
pub fn pretend_downloaded(t: &Track) {
    KEPT.lock().push((format!("test-{}", t.id), t.clone()));
}

/// The cached file of `video_id` made a download (a second name for the same file where the
/// system allows it, else a copy); `t` listed with it.
pub(super) fn keep(video_id: &str, t: Option<&Track>) -> Result<()> {
    keep_file(&dir(), &kept_dir(), video_id)?;
    if let Some(t) = t {
        let mut kept = KEPT.lock();
        kept.retain(|(_, k)| k.uri != t.uri);
        kept.push((video_id.to_string(), t.clone()));
        save_kept(&kept);
    }
    Ok(())
}

pub(super) fn keep_file(cache: &std::path::Path, kept: &std::path::Path, video_id: &str) -> Result<()> {
    std::fs::create_dir_all(kept)?;
    let (from, to) = (cache.join(format!("{video_id}.m4a")), kept.join(format!("{video_id}.m4a")));
    // (A copy cut off half-way, the app closed or the storage full, is made again: it played
    // as a song that ends early, for good. Android allows no second name, so it copies.)
    let len = |p: &std::path::Path| p.metadata().ok().map(|m| m.len());
    if !to.exists() || len(&to) < len(&from) {
        let tmp = kept.join(format!("{video_id}.tmp"));
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = std::fs::hard_link(&from, &tmp).or_else(|_| std::fs::copy(&from, &tmp).map(|_| ())).and_then(|_| std::fs::rename(&tmp, &to)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    Ok(())
}

/// `uri`'s download removed. Its file goes back to the cache (played again soon, it's still
/// there; else the cache's pruning takes it).
pub fn remove_download(uri: &str) {
    let mut kept = KEPT.lock();
    if unkeep(&dir(), &kept_dir(), &mut kept, uri) {
        save_kept(&kept);
    }
}

pub(super) fn unkeep(cache: &std::path::Path, kept_dir: &std::path::Path, kept: &mut Vec<(String, Track)>, uri: &str) -> bool {
    let Some(i) = kept.iter().position(|(_, t)| t.uri == uri) else { return false };
    let (id, _) = kept.remove(i);
    // (Another downloaded song can have the same video: a Spotify song and YouTube's own.)
    if !kept.iter().any(|(k, _)| *k == id) {
        let file = kept_dir.join(format!("{id}.m4a"));
        let _ = std::fs::rename(&file, cache.join(format!("{id}.m4a")));
        // (Two names of one file, when the cache still has its own: the rename leaves both.)
        let _ = std::fs::remove_file(&file);
    }
    true
}

/// `t`'s song was played just now: the cache keeps it longest (the oldest played go first).
pub fn touch(path: &std::path::Path) {
    if !is_audio_file(path) {
        return; // the listener's own files keep their dates
    }
    let _ = std::fs::File::options().append(true).open(path).and_then(|f| f.set_modified(std::time::SystemTime::now()));
}

impl YouTube {
    /// `t` downloaded to play offline: a Spotify song through its match on YouTube Music.
    pub async fn download_song(&self, t: &Track) -> Result<()> {
        if self.song_audio(t, None).await?.is_none() {
            bail!("“{}” isn't on YouTube Music or SoundCloud in a way that can be downloaded", t.title)
        }
        let id = id_of(t).ok_or_else(|| anyhow!("no audio"))?;
        let t = t.clone();
        tokio::task::spawn_blocking(move || keep(&id, Some(&t))).await?.map_err(out_of_room)
    }
}

#[cfg(test)]
mod downloads_tests {
    use super::*;

    #[test]
    fn the_songs_played_longest_ago_make_room() {
        let dir = std::env::temp_dir().join(format!("liquify-room-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, name) in ["new.m4a", "old.m4a", "older.m4a", "matches.json"].into_iter().enumerate() {
            std::fs::write(dir.join(name), [0; 100]).unwrap();
            let at = std::time::SystemTime::now() - Duration::from_secs(60 * i as u64);
            std::fs::File::options().append(true).open(dir.join(name)).unwrap().set_modified(at).unwrap();
        }
        assert_eq!(audio::trim(&dir, |all| all - 150), 200);
        assert!(dir.join("new.m4a").exists() && dir.join("matches.json").exists());
        assert_eq!(audio::trim(&dir, |_| 100), 0);
        let _ = std::fs::remove_dir_all(&dir);
        let e = out_of_room(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
        assert!(full(&e) && !offline(&e) && !full(&out_of_room(anyhow!("anything else"))));
    }

    #[test]
    fn a_download_outlives_the_cache_and_goes_back_to_it_when_removed() {
        let base = std::env::temp_dir().join(format!("liquify-downloads-{}", std::process::id()));
        let (cache, kept) = (base.join("cache"), base.join("kept"));
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("vid1.m4a"), b"audio").unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::write(kept.join("vid1.m4a"), b"au").unwrap(); // a copy cut off half-way
        keep_file(&cache, &kept, "vid1").unwrap();
        // The cache's pruning deletes its copy: the download stays.
        std::fs::remove_file(cache.join("vid1.m4a")).unwrap();
        assert_eq!(std::fs::read(kept.join("vid1.m4a")).unwrap(), b"audio");
        assert!(keep_file(&cache, &kept, "vid1").is_ok(), "kept already: nothing to copy");
        assert!(keep_file(&cache, &kept, "missing").is_err());
        assert_eq!(std::fs::read_dir(&kept).unwrap().count(), 1, "nothing left over");

        // A Spotify song and YouTube's own on the same video: the file stays while one is kept.
        let song = |uri: &str| Track { uri: uri.into(), ..Default::default() };
        let mut list = vec![("vid1".to_string(), song("spotify:track:a")), ("vid1".to_string(), song("ytmusic:track:vid1"))];
        assert!(unkeep(&cache, &kept, &mut list, "spotify:track:a"));
        assert!(kept.join("vid1.m4a").exists());
        assert!(!unkeep(&cache, &kept, &mut list, "spotify:track:a"), "already gone");
        assert!(unkeep(&cache, &kept, &mut list, "ytmusic:track:vid1"));
        assert!(list.is_empty() && !kept.join("vid1.m4a").exists() && cache.join("vid1.m4a").exists());

        // The cache still has it, as the same file under a second name: the download goes all the same.
        std::fs::hard_link(cache.join("vid1.m4a"), kept.join("vid1.m4a")).unwrap();
        let mut list = vec![("vid1".to_string(), song("spotify:track:a"))];
        assert!(unkeep(&cache, &kept, &mut list, "spotify:track:a"));
        assert!(!kept.join("vid1.m4a").exists() && cache.join("vid1.m4a").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
