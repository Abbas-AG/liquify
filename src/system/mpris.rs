//! MPRIS2 server (`org.mpris.MediaPlayer2.liquify`): KDE's media controls,
//! media keys, lock screen and KDE Connect all drive Liquify through this.

use super::{SysCmd, SysTx};
use crate::core::model::Art;
use crate::playback::{NowPlaying, Repeat};
use mpris_server::zbus::fdo;
use mpris_server::{LoopStatus, Metadata, PlaybackRate, PlaybackStatus, PlayerInterface, Property, RootInterface, Server, Signal, Time, TrackId, Volume};
use std::path::PathBuf;
use tokio::sync::watch;

pub struct Mpris {
    tx: SysTx,
    np: watch::Receiver<NowPlaying>,
    art_file: PathBuf,
}

fn track_id(np: &NowPlaying) -> TrackId {
    if np.target.is_empty() {
        return TrackId::NO_TRACK;
    }
    let mut h: u64 = 0xcbf29ce484222325;
    for b in np.target.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    TrackId::try_from(format!("/org/liquify/track/t{h:016x}")).unwrap_or(TrackId::NO_TRACK)
}

fn status(np: &NowPlaying) -> PlaybackStatus {
    if !np.active() {
        PlaybackStatus::Stopped
    } else if np.playing {
        PlaybackStatus::Playing
    } else {
        PlaybackStatus::Paused
    }
}

fn loop_status(r: Repeat) -> LoopStatus {
    match r {
        Repeat::Off => LoopStatus::None,
        Repeat::All => LoopStatus::Playlist,
        Repeat::One => LoopStatus::Track,
    }
}

impl Mpris {
    fn metadata(&self, np: &NowPlaying) -> Metadata {
        if !np.active() {
            return Metadata::builder().trackid(TrackId::NO_TRACK).build();
        }
        let art = match &np.art {
            Art::Url(u) => Some(u.clone()),
            Art::File(_) if self.art_file.exists() => Some(format!("file://{}", self.art_file.display())),
            _ => None,
        };
        let mut b = Metadata::builder()
            .trackid(track_id(np))
            .title(np.title.clone())
            .artist(np.artist.split(", ").map(str::to_string).collect::<Vec<_>>())
            .album(np.album.clone())
            .length(Time::from_millis(np.duration_ms as i64));
        if let Some(a) = art {
            b = b.art_url(a);
        }
        if np.target.starts_with("spotify:track:") {
            b = b.url(format!("https://open.spotify.com/track/{}", np.target.trim_start_matches("spotify:track:")));
        } else if let Some(id) = crate::core::youtube::video_id(&np.target).filter(|_| crate::core::youtube::is_youtube(&np.target)) {
            b = b.url(format!("https://music.youtube.com/watch?v={id}"));
        }
        b.build()
    }
    fn send(&self, c: SysCmd) -> fdo::Result<()> {
        self.tx.send(c).map_err(|_| fdo::Error::Failed("Liquify is shutting down".into()))
    }
}

impl RootInterface for Mpris {
    async fn raise(&self) -> fdo::Result<()> {
        self.send(SysCmd::Raise)
    }
    async fn quit(&self) -> fdo::Result<()> {
        self.send(SysCmd::Quit)
    }
    async fn can_quit(&self) -> fdo::Result<bool> {
        Ok(true)
    }
    async fn fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn set_fullscreen(&self, _f: bool) -> mpris_server::zbus::Result<()> {
        Ok(())
    }
    async fn can_set_fullscreen(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn can_raise(&self) -> fdo::Result<bool> {
        Ok(true)
    }
    async fn has_track_list(&self) -> fdo::Result<bool> {
        Ok(false)
    }
    async fn identity(&self) -> fdo::Result<String> {
        Ok("Liquify".into())
    }
    async fn desktop_entry(&self) -> fdo::Result<String> {
        Ok(super::sandbox::app_id().into())
    }
    async fn supported_uri_schemes(&self) -> fdo::Result<Vec<String>> {
        Ok(vec![])
    }
    async fn supported_mime_types(&self) -> fdo::Result<Vec<String>> {
        Ok(vec![])
    }
}

impl PlayerInterface for Mpris {
    async fn next(&self) -> fdo::Result<()> {
        self.send(SysCmd::Next)
    }
    async fn previous(&self) -> fdo::Result<()> {
        self.send(SysCmd::Prev)
    }
    async fn pause(&self) -> fdo::Result<()> {
        self.send(SysCmd::Pause)
    }
    async fn play_pause(&self) -> fdo::Result<()> {
        self.send(SysCmd::Toggle)
    }
    async fn stop(&self) -> fdo::Result<()> {
        self.send(SysCmd::Stop)
    }
    async fn play(&self) -> fdo::Result<()> {
        self.send(SysCmd::Play)
    }
    async fn seek(&self, offset: Time) -> fdo::Result<()> {
        self.send(SysCmd::SeekBy(offset.as_millis()))
    }
    async fn set_position(&self, track: TrackId, position: Time) -> fdo::Result<()> {
        let np = self.np.borrow().clone();
        if track != track_id(&np) || position.is_negative() || position.as_millis() as u64 > np.duration_ms {
            return Ok(()); // spec: ignore stale/out-of-range requests
        }
        self.send(SysCmd::SeekTo(position.as_millis() as u64))
    }
    async fn open_uri(&self, _uri: String) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("OpenUri is not supported".into()))
    }
    async fn playback_status(&self) -> fdo::Result<PlaybackStatus> {
        Ok(status(&self.np.borrow()))
    }
    async fn loop_status(&self) -> fdo::Result<LoopStatus> {
        Ok(loop_status(self.np.borrow().repeat))
    }
    async fn set_loop_status(&self, l: LoopStatus) -> mpris_server::zbus::Result<()> {
        let r = match l {
            LoopStatus::None => Repeat::Off,
            LoopStatus::Playlist => Repeat::All,
            LoopStatus::Track => Repeat::One,
        };
        let _ = self.tx.send(SysCmd::Loop(r));
        Ok(())
    }
    async fn rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn set_rate(&self, _r: PlaybackRate) -> mpris_server::zbus::Result<()> {
        Ok(())
    }
    async fn shuffle(&self) -> fdo::Result<bool> {
        Ok(self.np.borrow().shuffle)
    }
    async fn set_shuffle(&self, s: bool) -> mpris_server::zbus::Result<()> {
        let _ = self.tx.send(SysCmd::Shuffle(s));
        Ok(())
    }
    async fn metadata(&self) -> fdo::Result<Metadata> {
        let np = self.np.borrow().clone();
        Ok(self.metadata(&np))
    }
    async fn volume(&self) -> fdo::Result<Volume> {
        Ok(self.np.borrow().volume as f64 / 100.0)
    }
    async fn set_volume(&self, v: Volume) -> mpris_server::zbus::Result<()> {
        let _ = self.tx.send(SysCmd::Volume((v.clamp(0.0, 2.0) * 100.0).round() as u8));
        Ok(())
    }
    async fn position(&self) -> fdo::Result<Time> {
        Ok(Time::from_millis(self.np.borrow().position_now() as i64))
    }
    async fn minimum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn maximum_rate(&self) -> fdo::Result<PlaybackRate> {
        Ok(1.0)
    }
    async fn can_go_next(&self) -> fdo::Result<bool> {
        Ok(self.np.borrow().active())
    }
    async fn can_go_previous(&self) -> fdo::Result<bool> {
        Ok(self.np.borrow().active())
    }
    async fn can_play(&self) -> fdo::Result<bool> {
        Ok(self.np.borrow().active())
    }
    async fn can_pause(&self) -> fdo::Result<bool> {
        Ok(self.np.borrow().active())
    }
    async fn can_seek(&self) -> fdo::Result<bool> {
        Ok(self.np.borrow().active())
    }
    async fn can_control(&self) -> fdo::Result<bool> {
        Ok(true)
    }
}

/// Start the server and keep its properties in sync with `np`.
/// `art_bytes` writes a local track's cover to a file MPRIS clients can show.
pub fn spawn(tx: SysTx, mut np: watch::Receiver<NowPlaying>, local_art: impl Fn(&str) -> Option<Vec<u8>> + Send + Sync + 'static) {
    let local_art = std::sync::Arc::new(local_art);
    tokio::spawn(async move {
        let art_file = crate::core::config::cache_dir().join("mpris-cover");
        let server = match Server::new("liquify", Mpris { tx, np: np.clone(), art_file: art_file.clone() }).await {
            Ok(s) => s,
            Err(e) => {
                log::warn!("MPRIS unavailable: {e}");
                return;
            }
        };
        let mut last = np.borrow().clone();
        while np.changed().await.is_ok() {
            let cur = np.borrow_and_update().clone();
            let mut props = Vec::new();
            if cur.target != last.target || cur.title != last.title || cur.art != last.art || cur.duration_ms != last.duration_ms {
                if let Art::File(p) = &cur.art {
                    let path = p.clone();
                    // Not block_in_place: that retires this runtime thread
                    // into the blocking pool, which ends it once idle.
                    let art = local_art.clone();
                    let bytes = tokio::task::spawn_blocking(move || art(&path)).await.ok().flatten();
                    match bytes {
                        Some(b) => {
                            let _ = tokio::fs::write(&art_file, b).await;
                        }
                        None => {
                            let _ = tokio::fs::remove_file(&art_file).await;
                        }
                    }
                }
                props.push(Property::Metadata(server.imp().metadata(&cur)));
                let active = cur.active();
                props.extend([Property::CanPlay(active), Property::CanPause(active), Property::CanSeek(active), Property::CanGoNext(active), Property::CanGoPrevious(active)]);
            }
            if status(&cur) != status(&last) {
                props.push(Property::PlaybackStatus(status(&cur)));
            }
            if cur.volume != last.volume {
                props.push(Property::Volume(cur.volume as f64 / 100.0));
            }
            if cur.shuffle != last.shuffle {
                props.push(Property::Shuffle(cur.shuffle));
            }
            if cur.repeat != last.repeat {
                props.push(Property::LoopStatus(loop_status(cur.repeat)));
            }
            if !props.is_empty() {
                let _ = server.properties_changed(props).await;
            }
            // A jump that doesn't match the expected progression = seek.
            let expected = last.position_now();
            let actual = cur.position_now();
            if cur.target == last.target && cur.active() && expected.abs_diff(actual) > 1500 {
                let _ = server.emit(Signal::Seeked { position: Time::from_millis(actual as i64) }).await;
            }
            last = cur;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_status() {
        let mut np = NowPlaying::default();
        assert_eq!(track_id(&np), TrackId::NO_TRACK);
        assert_eq!(status(&np), PlaybackStatus::Stopped);
        np.target = "/home/x/My Song.flac".into();
        np.title = "x".into();
        np.source = crate::playback::Source::Local;
        let id = track_id(&np);
        assert!(id.as_str().starts_with("/org/liquify/track/t"));
        assert_eq!(id, track_id(&np), "stable");
        assert_eq!(status(&np), PlaybackStatus::Paused);
        assert_eq!(loop_status(Repeat::One), LoopStatus::Track);
    }
}
