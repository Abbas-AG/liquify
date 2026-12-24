//! Library and playlist edits that survive rate limits and restarts.
//!
//! Edits go to Spotify's Web API, the supported interface for them. Its
//! quota for setup-free logins is shared and often exhausted, so an edit
//! can't simply be sent and forgotten: the UI applies it at once
//! (optimistically), and this queue delivers it.
//!
//! * Edits are stored (metadata store, `writes` table) until Spotify accepts
//!   them, so quitting Liquify doesn't lose them.
//! * One worker sends them in order. `Retry-After`, network loss and server
//!   errors wait and retry (exponential backoff with jitter, ≤ 5 min).
//! * When Spotify ends the sign-in, they wait for that account to sign in again.
//! * A definitive rejection (4xx other than 429) drops the edit and is
//!   reported, so the UI can undo it and say why.
//! * Liking then unliking the same thing before it's sent cancels out.

use super::metastore::Store;
use super::spotify_api::{Spotify, WriteFail};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op")]
pub enum Edit {
    /// Save (like) or remove a track/album/playlist/artist in the library.
    Library { uri: String, saved: bool },
    PlaylistAdd { playlist: String, uris: Vec<String> },
    /// Removes the song from the playlist. The Web API removes every copy,
    /// so the UI only queues this for songs that appear once.
    PlaylistRemove { playlist: String, uri: String, snapshot: String },
}

/// A Web API call: (method, path, query, body).
pub type Request = (&'static str, String, Option<Vec<(String, String)>>, Option<serde_json::Value>);

impl Edit {
    /// The Web API call for this edit.
    pub fn request(&self) -> Request {
        match self {
            Edit::Library { uri, saved } => (if *saved { "PUT" } else { "DELETE" }, "/me/library".into(), Some(vec![("uris".into(), uri.clone())]), None),
            Edit::PlaylistAdd { playlist, uris } => ("POST", format!("/playlists/{playlist}/items"), None, Some(json!({"uris": uris.iter().take(100).collect::<Vec<_>>()}))),
            Edit::PlaylistRemove { playlist, uri, snapshot } => {
                let mut body = json!({"items": [{"uri": uri}]});
                if !snapshot.is_empty() {
                    body["snapshot_id"] = json!(snapshot);
                }
                ("DELETE", format!("/playlists/{playlist}/items"), None, Some(body))
            }
        }
    }

    fn playlist(&self) -> Option<&str> {
        match self {
            Edit::PlaylistAdd { playlist, .. } | Edit::PlaylistRemove { playlist, .. } => Some(playlist),
            Edit::Library { .. } => None,
        }
    }
}

/// What happened to a queued edit (for the UI).
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done(Edit),
    Rejected(Edit, String),
}

/// Merge `new` into the pending list. A library edit replaces a pending
/// edit for the same URI; if that one is still unsent and the two cancel
/// out (like → unlike), both disappear. Returns the ids to delete and
/// whether `new` must be stored.
pub fn coalesce(pending: &[(i64, Edit)], new: &Edit) -> (Vec<i64>, bool) {
    if let Edit::Library { uri, saved } = new {
        let same: Vec<&(i64, Edit)> = pending.iter().filter(|(_, e)| matches!(e, Edit::Library { uri: u, .. } if u == uri)).collect();
        if let Some((_, Edit::Library { saved: prev, .. })) = same.last() {
            let ids = same.iter().map(|(id, _)| *id).collect();
            // like then unlike (or the reverse): nothing reaches Spotify
            return (ids, prev == saved);
        }
    }
    (vec![], true)
}

fn queued(store: &Store) -> Vec<(i64, Edit)> {
    store.pending_edits()
}

pub fn backoff(attempt: u32) -> Duration {
    let base = Duration::from_secs((5u64 << attempt.min(6)).min(300));
    base + Duration::from_millis(rand::rng().random_range(0..2000))
}

pub struct Writes {
    store: Arc<Store>,
    wake: tokio::sync::Notify,
    events: tokio::sync::broadcast::Sender<Outcome>,
    pending: tokio::sync::watch::Sender<usize>,
    /// The edit on its way to Spotify now: too late to cancel, so its opposite is sent too.
    sending: parking_lot::Mutex<Option<i64>>,
}

impl Writes {
    pub fn new(store: Arc<Store>) -> Arc<Self> {
        let n = queued(&store).len();
        Arc::new(Self { store, wake: tokio::sync::Notify::new(), events: tokio::sync::broadcast::channel(64).0, pending: tokio::sync::watch::channel(n).0, sending: Default::default() })
    }

    /// Queue an edit; the worker sends it as soon as Spotify allows.
    pub fn enqueue(&self, edit: Edit) {
        let sending = self.sending.lock();
        let mut pending = queued(&self.store);
        pending.retain(|(id, _)| Some(*id) != *sending);
        let (drop_ids, keep) = coalesce(&pending, &edit);
        for id in drop_ids {
            self.store.remove_edit(id);
        }
        if keep {
            self.store.push_edit(&edit);
        }
        drop(sending);
        self.publish();
        self.wake.notify_one();
    }

    /// The library state a pending edit will set for `uri`, if any.
    pub fn pending_saved(&self, uri: &str) -> Option<bool> {
        queued(&self.store).into_iter().rev().find_map(|(_, e)| match e {
            Edit::Library { uri: u, saved } if u == uri => Some(saved),
            _ => None,
        })
    }

    /// Every song, album or artist whose library change Spotify hasn't confirmed, and what it
    /// asks for.
    pub fn waiting(&self) -> Vec<(String, bool)> {
        queued(&self.store).into_iter().filter_map(|(_, e)| match e {
            Edit::Library { uri, saved } => Some((uri, saved)),
            _ => None,
        }).collect()
    }

    pub fn pending(&self) -> tokio::sync::watch::Receiver<usize> {
        self.pending.subscribe()
    }

    pub fn outcomes(&self) -> tokio::sync::broadcast::Receiver<Outcome> {
        self.events.subscribe()
    }

    fn publish(&self) {
        let n = queued(&self.store).len();
        self.pending.send_if_modified(|v| std::mem::replace(v, n) != n);
    }

    /// Deliver queued edits in order, forever.
    pub async fn run(self: Arc<Self>, sp: Spotify) {
        let mut attempt = 0u32;
        loop {
            let first = {
                let mut sending = self.sending.lock();
                let first = queued(&self.store).into_iter().next();
                *sending = first.as_ref().map(|(id, _)| *id);
                first
            };
            let Some((id, edit)) = first else {
                attempt = 0;
                self.wake.notified().await;
                continue;
            };
            // (Whose they are is settled first: another account's sign-in empties the queue.)
            if !sp.owner_known() && sp.check_owner().await.is_ok() {
                *self.sending.lock() = None;
                self.publish();
                continue;
            }
            // Both the way Spotify's own apps send them (the Web API only as a fallback).
            let sent = match &edit {
                _ if !sp.owner_known() => Err(WriteFail::Retry(None)),
                Edit::Library { uri, saved } => sp.library_write(uri, *saved).await,
                _ => sp.playlist_write(&edit).await,
            };
            {
                let mut sending = self.sending.lock();
                if !matches!(sent, Err(WriteFail::Retry(_))) {
                    self.store.remove_edit(id);
                }
                *sending = None;
            }
            match sent {
                Ok(()) => {
                    attempt = 0;
                    sp.edited(edit.playlist(), matches!(edit, Edit::Library { .. })).await;
                    let _ = self.events.send(Outcome::Done(edit));
                }
                Err(WriteFail::Definitive(msg)) => {
                    attempt = 0;
                    log::warn!("edit rejected by Spotify: {msg}");
                    let _ = self.events.send(Outcome::Rejected(edit, msg));
                }
                Err(WriteFail::Retry(after)) => {
                    let wait = after.unwrap_or_else(|| backoff(attempt));
                    attempt += 1;
                    log::info!("edit waiting {wait:?} before trying again");
                    // A new edit doesn't skip the wait; it only re-reads the queue after it.
                    tokio::time::sleep(wait).await;
                }
            }
            self.publish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn like(uri: &str, saved: bool) -> Edit {
        Edit::Library { uri: uri.into(), saved }
    }

    #[test]
    fn like_then_unlike_cancels_and_repeats_collapse() {
        let pending = vec![(1, like("a", true)), (2, Edit::PlaylistAdd { playlist: "p".into(), uris: vec!["a".into()] })];
        assert_eq!(coalesce(&pending, &like("a", false)), (vec![1], false));
        assert_eq!(coalesce(&pending, &like("a", true)), (vec![1], true));
        assert_eq!(coalesce(&pending, &like("b", true)), (vec![], true));
        assert_eq!(coalesce(&[], &Edit::PlaylistAdd { playlist: "p".into(), uris: vec![] }), (vec![], true));
    }

    #[test]
    fn queue_survives_restart_and_requests_are_right() {
        let store = Arc::new(Store::in_memory());
        let q = Writes::new(store.clone());
        q.enqueue(like("spotify:track:a", true));
        q.enqueue(Edit::PlaylistRemove { playlist: "p".into(), uri: "spotify:track:b".into(), snapshot: "s".into() });
        q.enqueue(like("spotify:track:c", true));
        q.enqueue(like("spotify:track:c", false)); // cancels
        let again = Writes::new(store.clone()); // "restart"
        assert_eq!(*again.pending().borrow(), 2);
        assert_eq!(again.pending_saved("spotify:track:a"), Some(true));
        assert_eq!(again.pending_saved("spotify:track:c"), None);
        let edits: Vec<Edit> = queued(&store).into_iter().map(|(_, e)| e).collect();
        assert_eq!(edits[0].request().0, "PUT");
        let (m, path, _, body) = edits[1].request();
        assert_eq!((m, path.as_str()), ("DELETE", "/playlists/p/items"));
        assert_eq!(body.unwrap(), json!({"items": [{"uri": "spotify:track:b"}], "snapshot_id": "s"}));
    }

    #[test]
    fn unliking_while_the_like_is_on_its_way_is_sent_too() {
        let store = Arc::new(Store::in_memory());
        let q = Writes::new(store.clone());
        q.enqueue(like("spotify:track:a", true));
        *q.sending.lock() = Some(queued(&store)[0].0);
        q.enqueue(like("spotify:track:a", false));
        assert_eq!(q.pending_saved("spotify:track:a"), Some(false));
        assert_eq!(q.waiting().last(), Some(&("spotify:track:a".to_string(), false)));
        assert_eq!(queued(&store).len(), 2);
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert!(backoff(0) >= Duration::from_secs(5) && backoff(0) < Duration::from_secs(8));
        assert!(backoff(10) >= Duration::from_secs(300) && backoff(10) < Duration::from_secs(303));
    }
}
