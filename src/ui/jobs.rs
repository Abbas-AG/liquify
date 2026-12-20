//! Downloads and MP3 saves, one list for both: worked through two at a time, with a pill above
//! the player bar (on every page) saying how far it got, and a stop button.

use super::slint_ui::State;
use super::{Ctx, Page, ss};
use crate::core::model::Track;
use crate::core::{mp3, youtube};
use slint::ComponentHandle;
use std::collections::VecDeque;

/// At a time: each download already fetches 8 parts at once, and Spotify songs first ask
/// YouTube Music for their match.
const PARALLEL: usize = 2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Job {
    Download,
    /// Download (if it isn't yet), then save as MP3.
    Mp3,
}

#[derive(Default)]
pub(crate) struct Jobs {
    todo: VecDeque<(Job, Track)>,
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
    c.jobs.todo.extend(new.into_iter().map(|t| (job, t)));
    pump(c);
}

/// Stop: what's waiting is dropped (the songs under way finish quietly).
pub(crate) fn stop(c: &mut Ctx) {
    let done = c.jobs.done;
    c.jobs = Jobs { batch: c.jobs.batch + 1, ..Default::default() };
    show(c);
    c.toast(format!("Stopped after {}", crate::core::model::songs(done)), false);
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
                    yt.download_song(&t).await?;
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
            j.first_error.get_or_insert(format!("{e:#}"));
        }
    }
    if j.running > 0 || !j.todo.is_empty() {
        return pump(c);
    }
    // All done: what happened, once.
    let (done, failed, mp3s, err) = (j.done, j.failed, j.mp3s, j.first_error.take());
    c.jobs = Jobs { batch: c.jobs.batch, ..Default::default() };
    show(c);
    if c.page == Page::Downloads {
        c.reload();
    }
    let mut msg = match (mp3s, done) {
        (0, 0) => String::new(),
        (0, n) => format!("Downloaded {}: they play offline now", crate::core::model::songs(n)),
        (n, _) => format!("Saved {} as MP3 in {}", crate::core::model::songs(n), mp3::export_dir().display()),
    };
    if failed > 0 {
        let why = if failed == 1 { err.unwrap_or_default() } else { format!("{failed} songs couldn't be (first: {})", err.unwrap_or_default()) };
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
    s.set_dl_text(ss(if j.total > 1 { format!("{verb} {at} of {} · {}", j.total, j.current.1) } else { format!("{verb} · {}", j.current.1) }));
    s.set_dl_progress((j.done + j.failed) as f32 / j.total.max(1) as f32);
}
