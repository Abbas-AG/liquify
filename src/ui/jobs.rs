//! Downloads and MP3 saves, one list for both: worked through two at a time, with a pill above
//! the player bar (on every page) saying how far it got, and a stop button.

use super::slint_ui::State;
use super::{Ctx, Page, ts};
use crate::core::model::Track;
use crate::core::{config, mp3, youtube};
use slint::ComponentHandle;
use std::collections::VecDeque;
use std::time::Duration;

/// At a time: each download already fetches 8 parts at once, and Spotify songs first ask
/// YouTube Music for their match.
const PARALLEL: usize = 2;

#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum Job {
    Download,
    /// Download (if it isn't yet), then save as MP3.
    Mp3,
}

#[derive(Default)]
pub(crate) struct Jobs {
    todo: VecDeque<(Job, Track)>,
    /// All of this batch, as it is on disk (see [`resume`]).
    asked: Vec<(Job, Track)>,
    running: usize,
    /// Of this batch (from the first job until the list is empty).
    total: usize,
    done: usize,
    failed: usize,
    /// What the pill names: the song started last.
    current: (Option<Job>, String),
    mp3s: usize,
    first_error: Option<String>,
    /// Bumped by Stop: songs still under way then don't count in the next batch.
    batch: u64,
}

/// `tracks` added to the list (those it can't download and, for downloads, those already
/// downloaded or waiting are left out).
pub(crate) fn add(c: &mut Ctx, job: Job, tracks: Vec<Track>) {
    let mut seen = std::collections::HashSet::new();
    let new: Vec<Track> = tracks
        .into_iter()
        .filter(|t| youtube::can_download(t) && seen.insert(t.uri.clone()))
        .filter(|t| job == Job::Mp3 || !youtube::is_downloaded(&t.uri))
        .filter(|t| !c.jobs.todo.iter().any(|(j, q)| *j == job && q.uri == t.uri))
        .collect();
    if new.is_empty() {
        c.toast(if job == Job::Download { "Already downloaded" } else { "Nothing here can be saved as MP3" }, false);
        return;
    }
    c.jobs.total += new.len();
    c.jobs.asked.extend(new.iter().map(|t| (job, t.clone())));
    c.jobs.todo.extend(new.into_iter().map(|t| (job, t)));
    keep(c);
    pump(c);
}

/// The batch on disk, until it's done or stopped.
fn waiting() -> std::path::PathBuf {
    config::data_dir().join("downloads-waiting.json")
}

fn keep(c: &Ctx) {
    let r = match &c.jobs.asked[..] {
        [] => std::fs::remove_file(waiting()).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(Into::into),
        all => serde_json::to_vec(all).map_err(Into::into).and_then(|b| config::write_private(&waiting(), &b, 0o600)),
    };
    if let Err(e) = r {
        log::warn!("the downloads waiting couldn't be noted: {e:#}");
    }
}

/// Liquify was closed (or a phone ended it) in the middle of a batch: what's left of it.
fn left(file: &std::path::Path, done: impl Fn(&Track) -> bool) -> Vec<(Job, Track)> {
    let all: Vec<(Job, Track)> = std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    all.into_iter().filter(|(job, t)| *job == Job::Mp3 || !done(t)).collect()
}

/// ... goes on at the next start. (An MP3 that's there already is passed over.)
pub(crate) fn resume(c: &mut Ctx) {
    let (songs, mp3s): (Vec<_>, Vec<_>) = left(&waiting(), |t| youtube::is_downloaded(&t.uri)).into_iter().partition(|(job, _)| *job == Job::Download);
    for (job, some) in [(Job::Download, songs), (Job::Mp3, mp3s)] {
        if !some.is_empty() {
            log::info!("{} to go on with: {job:?}", some.len());
            add(c, job, some.into_iter().map(|(_, t)| t).collect());
        }
    }
    keep(c); // (Nothing left of it: the file goes.)
}

/// Stop: what's waiting is dropped (the songs under way finish quietly).
pub(crate) fn stop(c: &mut Ctx) {
    let done = c.jobs.done;
    c.jobs = Jobs { batch: c.jobs.batch + 1, ..Default::default() };
    keep(c);
    show(c);
    c.toast(format!("Stopped after {}", crate::core::model::songs(done)), false);
}

/// Without a connection a song is tried again this much later,
const RETRY: Duration = Duration::from_secs(10);
/// so many times (~10 min and the tries themselves).
const RETRIES: u32 = 60;

/// `get`, again while the network is away: a list doesn't fail song by song in a tunnel.
async fn when_online<F: Future<Output = anyhow::Result<()>>>(get: impl Fn() -> F, wait: Duration) -> anyhow::Result<()> {
    for _ in 0..RETRIES {
        match get().await {
            Err(e) if youtube::offline(&e) => log::info!("download: {e:#}; again when the connection is back"),
            r => return r,
        }
        tokio::time::sleep(wait).await;
    }
    get().await
}

fn pump(c: &mut Ctx) {
    while c.jobs.running < PARALLEL {
        let Some((job, t)) = c.jobs.todo.pop_front() else { break };
        c.jobs.running += 1;
        c.jobs.current = (Some(job), t.title.clone());
        let (yt, art, batch) = (c.svc.player.youtube.clone(), c.svc.art.clone(), c.jobs.batch);
        c.spawn(
            async move {
                if !youtube::is_downloaded(&t.uri) {
                    when_online(|| yt.download_song(&t), RETRY).await?;
                }
                if job == Job::Mp3 {
                    let id = youtube::id_of(&t).ok_or_else(|| anyhow::anyhow!("“{}” has no download", t.title))?;
                    let out = mp3::export_dir().join(mp3::file_name(&t));
                    if !out.exists() {
                        let cover = art.bytes(&t.art).await.ok();
                        let src = youtube::audio_path(&id);
                        tokio::task::spawn_blocking(move || mp3::export(&src, &out, &t, cover)).await??;
                    }
                }
                anyhow::Ok(())
            },
            move |c, r| finished(c, batch, job, r),
        );
    }
    show(c);
}

fn finished(c: &mut Ctx, batch: u64, job: Job, r: anyhow::Result<()>) {
    if r.is_ok() {
        c.sync_downloads();
    }
    if batch != c.jobs.batch {
        return;
    }
    let j = &mut c.jobs;
    j.running -= 1;
    match r {
        Ok(()) => {
            j.done += 1;
            j.mp3s += (job == Job::Mp3) as usize;
        }
        Err(e) => {
            log::warn!("{job:?}: {e:#}");
            j.failed += 1;
            // (The others won't fit either.)
            if youtube::full(&e) {
                j.failed += std::mem::take(&mut j.todo).len();
            }
            j.first_error.get_or_insert(format!("{e:#}"));
        }
    }
    if j.running > 0 || !j.todo.is_empty() {
        return pump(c);
    }
    // All done: what happened, once.
    let (done, failed, mp3s, err) = (j.done, j.failed, j.mp3s, j.first_error.take());
    c.jobs = Jobs { batch: c.jobs.batch, ..Default::default() };
    keep(c);
    show(c);
    if c.page == Page::Downloads {
        c.reload();
    }
    let mut msg = match (mp3s, done) {
        (0, 0) => String::new(),
        (0, n) => format!("Downloaded {}: ready to play offline", crate::core::model::songs(n)),
        (n, _) => {
            // (A phone calls its storage by another name than its path.)
            let dir = mp3::export_dir();
            format!("Saved {} as MP3 in {}", crate::core::model::songs(n), dir.strip_prefix("/storage/emulated/0").unwrap_or(&dir).display())
        }
    };
    msg = crate::core::lang::t(&msg);
    if failed > 0 {
        let why = crate::core::lang::t(&if failed == 1 { err.unwrap_or_default() } else { format!("{failed} songs couldn't be (first: {})", err.unwrap_or_default()) });
        msg = if msg.is_empty() { why } else { format!("{msg} · {why}") };
    }
    #[cfg(not(target_os = "android"))]
    if mp3s > 0 {
        c.toast_link(msg, "Show", mp3::export_dir().to_string_lossy().into_owned());
        return;
    }
    c.toast(msg, failed > 0 && done == 0);
}

/// The pill: on while anything is waiting or under way.
fn show(c: &mut Ctx) {
    let Some(ui) = c.ui() else { return };
    let s = ui.global::<State>();
    let j = &c.jobs;
    let on = j.running > 0 || !j.todo.is_empty();
    s.set_dl_visible(on);
    if !on {
        return;
    }
    let verb = if j.current.0 == Some(Job::Mp3) { "Saving as MP3" } else { "Downloading" };
    let at = (j.done + j.failed + 1).min(j.total);
    s.set_dl_text(ts(if j.total > 1 { format!("{verb} {at} of {} · {}", j.total, j.current.1) } else { format!("{verb} · {}", j.current.1) }));
    s.set_dl_progress((j.done + j.failed) as f32 / j.total.max(1) as f32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_batch_cut_off_goes_on_with_what_is_left() {
        let song = |n: &str| Track { uri: format!("ytmusic:track:{n}"), ..Default::default() };
        let file = std::env::temp_dir().join(format!("liquify-waiting-{}.json", std::process::id()));
        std::fs::write(&file, serde_json::to_vec(&[(Job::Download, song("a")), (Job::Download, song("b")), (Job::Mp3, song("a"))]).unwrap()).unwrap();
        assert_eq!(left(&file, |t| t.uri.ends_with('a')), [(Job::Download, song("b")), (Job::Mp3, song("a"))]);
        std::fs::write(&file, b"{half").unwrap();
        assert!(left(&file, |_| false).is_empty());
        std::fs::remove_file(&file).unwrap();
        assert!(left(&file, |_| false).is_empty());
    }

    #[tokio::test]
    async fn a_download_waits_for_the_connection_only() {
        let tries = Cell::new(0);
        let get = |fails: u32, why: &'static str| {
            tries.set(tries.get() + 1);
            let ok = tries.get() > fails;
            async move { if ok { Ok(()) } else { Err(anyhow::anyhow!(why)) } }
        };
        when_online(|| get(3, "Couldn't reach YouTube Music (test)"), Duration::ZERO).await.unwrap();
        assert_eq!(tries.replace(0), 4);
        assert!(when_online(|| get(3, "isn't on YouTube Music"), Duration::ZERO).await.is_err());
        assert_eq!(tries.get(), 1, "a song that isn't there isn't asked for again");
    }
}
