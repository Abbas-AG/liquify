//! Liquify in the car (Android Auto): the lists to choose from, written down for
//! `CarService.java`, which shows them whether Liquify runs or not, and what was chosen there.

use super::*;
use crate::core::lang::t;

/// So many songs of a list: a driver scrolls no further, and Android limits an answer's size.
const MOST: usize = 150;

type List = (String, String, Vec<Track>);

async fn lists(liked: impl Future<Output = Vec<Track>>, lib: std::sync::Arc<parking_lot::Mutex<Library>>) -> Vec<List> {
    let mut out = vec![("liked".to_string(), t("Liked Songs"), liked.await)];
    out.extend(tokio::task::spawn_blocking(move || {
        let l = lib.lock();
        let mut out = vec![("downloads".to_string(), t("Downloads"), crate::core::youtube::downloads())];
        let smart = crate::core::smart::LISTS.iter().map(|(id, name, _)| (*id, t(name)));
        let own = l.playlists().unwrap_or_default().into_iter().map(|p| (p.id, p.name));
        out.extend(smart.chain(own).map(|(id, name)| (format!("list{id}"), name, l.playlist(id).unwrap_or_default())));
        out
    })
    .await
    .unwrap_or_default());
    out.retain_mut(|(_, _, songs)| {
        songs.truncate(MOST);
        !songs.is_empty()
    });
    out
}

/// Writes the lists down as they are now.
pub(crate) fn write(c: &Ctx) {
    let all = lists(liked::tracks(c), c.svc.library.clone());
    c.svc.rt.spawn(async move {
        let json = written(&all.await);
        let to = crate::android::files_dir().join("car.json");
        if let Err(e) = crate::core::config::write_private(&to, json.to_string().as_bytes(), 0o600) {
            log::warn!("the car's lists: {e}");
        }
    });
}

fn written(all: &[List]) -> serde_json::Value {
    all.iter()
        .map(|(id, name, songs)| {
            let songs: Vec<_> = songs.iter().map(|t| serde_json::json!({ "id": format!("{id}#{}", t.target()), "title": t.title, "subtitle": t.artist_names() })).collect();
            serde_json::json!({ "id": id, "title": name, "subtitle": model::songs(songs.len()), "songs": songs })
        })
        .collect()
}

/// A song chosen in the car ("liked#spotify:track:…"): it plays, and its list after it.
pub(crate) fn play(c: &mut Ctx, id: &str) {
    let Some((list, song)) = id.split_once('#').map(|(l, s)| (l.to_string(), s.to_string())) else { return };
    let (all, p) = (lists(liked::tracks(c), c.svc.library.clone()), c.svc.player.clone());
    c.spawn(
        async move {
            let songs = all.await.into_iter().find(|(l, ..)| *l == list).map(|(_, _, s)| s).unwrap_or_default();
            let at = songs.iter().position(|t| t.target() == song).unwrap_or(0);
            p.play_list(songs, at, None).await
        },
        |c, r| {
            if let Err(e) = r {
                c.player_error(e);
            }
        },
    );
}

/// "Play … on Liquify": what the source chosen finds first. Nothing named: on with the music.
pub(crate) fn find(c: &mut Ctx, what: String) {
    let p = c.svc.player.clone();
    if what.trim().is_empty() {
        return sys_command(c, crate::system::SysCmd::Play);
    }
    let radio = pages::radio_source(c);
    c.spawn(
        async move {
            let found = if radio { crate::core::radio::search(&what).await? } else { p.youtube.search(&what).await? };
            p.play_list(found.tracks.into_iter().take(1).collect(), 0, None).await
        },
        |c, r| {
            if let Err(e) = r {
                c.player_error(e);
            }
        },
    );
}
