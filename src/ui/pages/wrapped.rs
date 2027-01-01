//! Wrapped: what was listened to over a year.

use super::*;

/// Wrapped for `period` (None: the one shown last, at first the newest year with anything in it).
pub(crate) fn wrapped(c: &mut Ctx, period: Option<String>) {
    let Some(ui) = c.ui() else { return };
    let shown = ui.global::<State>().get_w_period().to_string();
    let period = period.or((!shown.is_empty()).then_some(shown));
    let (lib, sp) = (c.svc.library.clone(), c.svc.spotify.clone());
    c.spawn_page(
        async move {
            tokio::task::spawn_blocking(move || {
                let l = lib.lock();
                let periods = crate::core::wrapped::periods(&l);
                let of = |p: &str| crate::core::wrapped::of_period(&l, p, |uris| sp.meta.entities(uris)).unwrap_or_default();
                let (period, w) = match period.filter(|p| periods.iter().any(|x| x.0 == *p)) {
                    Some(p) => (p.clone(), of(&p)),
                    None => crate::core::wrapped::newest(&periods, of),
                };
                (periods, period, w)
            })
            .await
        },
        |c, r| {
            let Some(ui) = c.ui() else { return };
            let s = ui.global::<State>();
            s.set_loading(false);
            let Ok((periods, period, w)) = r else { return };
            let strings = |v: Vec<String>| ModelRc::new(VecModel::from(v.iter().map(ss).collect::<Vec<_>>()));
            s.set_w_period_labels(strings(periods.iter().map(|p| crate::core::lang::t(&p.1)).collect()));
            s.set_w_periods(strings(periods.into_iter().map(|p| p.0).collect()));
            s.set_w_period(ss(&period));
            s.set_w_empty(w.plays == 0);
            let minutes = w.ms / 60_000;
            s.set_w_minutes(ss(model::thousands(minutes)));
            use crate::core::lang::{count, with};
            let length = if minutes >= 120 { count(minutes / 60, "{n} hour", "{n} hours") + " · " } else { String::new() };
            let plays = |n: usize| count(n, "{n} play", "{n} plays");
            let what = with("{} of {} by {}", &[&plays(w.plays as usize), &model::songs(w.songs), &count(w.artists, "{n} artist", "{n} artists")]);
            s.set_w_summary(ss(length + &what));
            let mut facts = vec![];
            let mut fact = |label: &str, value: String, note: String| facts.push(crate::ui::slint_ui::WrappedFact { label: ts(label), value: ss(value), note: ts(note) });
            if let Some(a) = w.top_artists.first() {
                fact("Top artist", a.name.clone(), format!("{} · {}", plays(a.plays as usize), model::fmt_total(a.ms)));
            }
            if let Some(p) = &w.first {
                fact("It started with", p.title.clone(), p.artist.clone());
            }
            if w.streak > 1 {
                fact("Longest streak", count(w.streak as u64, "{n} day", "{n} days"), "with music every day".into());
            }
            if w.best_day.1 > 0 {
                fact("Biggest day", crate::ui::day_text(&w.best_day.0), count(w.best_day.1 as u64, "{n} minute", "{n} minutes"));
            }
            if facts.len() < 4
                && let Some((h, m)) = w.hours.iter().enumerate().max_by_key(|(_, m)| **m).filter(|(_, m)| **m > 0)
            {
                facts.push(crate::ui::slint_ui::WrappedFact { label: ts("You listen most at"), value: ss(format!("{h}:00")), note: ss(count(*m as u64, "{n} minute", "{n} minutes")) });
            }
            s.set_w_facts(ModelRc::new(VecModel::from(facts)));
            let year = period.parse::<i32>().is_ok();
            s.set_w_months(ModelRc::new(VecModel::from(if year { w.months.iter().map(|m| *m as f32).collect::<Vec<_>>() } else { vec![] })));
            s.set_w_months_max(w.months.iter().copied().max().unwrap_or(0) as f32);
            let songs: Vec<Track> = w.top_songs.iter().map(heard_track).collect();
            let m = c.set_rows("wrapped:songs", songs, None);
            // (How often, where other lists have the album.)
            for (i, t) in w.top_songs.iter().enumerate() {
                if let Some(mut r) = m.row_data(i) {
                    r.album = ss(plays(t.plays as usize));
                    if s.get_phone() {
                        r.subtitle = if r.subtitle.is_empty() { r.album.clone() } else { ss(format!("{} · {}", r.album, r.subtitle)) };
                    }
                    m.set_row_data(i, r);
                }
            }
            s.set_w_songs(m);
            c.load_liked_flags("wrapped:songs", None);
            let cards = |tops: &[crate::core::wrapped::Top], kind: CardKind| -> Vec<Card> {
                tops.iter()
                    .map(|t| {
                        let uri = if kind == CardKind::Artist { &t.play.artist_uri } else { &t.play.album_uri };
                        Card {
                            kind: if kind == CardKind::Album && t.play.source == "local" { CardKind::LocalAlbum } else { kind },
                            id: page_id(uri),
                            uri: uri.clone(),
                            title: t.name.clone(),
                            subtitle: format!("{} · {}", plays(t.plays as usize), model::fmt_total(t.ms)),
                            art: heard_art(&t.play),
                        }
                    })
                    .collect()
            };
            let (artists, albums) = (cards(&w.top_artists, CardKind::Artist), cards(&w.top_albums, CardKind::Album));
            let m = c.set_cards("wrapped:artists", artists);
            s.set_w_artists(m);
            let m = c.set_cards("wrapped:albums", albums);
            s.set_w_albums(m);
        },
    );
}

/// A page's ID from its URI in the history: Spotify's is the last part, YouTube Music's
/// and a local album's are the whole ("" when it has none).
pub(super) fn page_id(uri: &str) -> String {
    if uri.starts_with("spotify:") { uri.rsplit(':').next().unwrap_or("").to_string() } else { uri.to_string() }
}

pub(super) fn heard_art(p: &crate::core::library::Play) -> Art {
    match p.source.as_str() {
        "local" => Art::File(p.target.clone()),
        _ if p.art.is_empty() => Art::None,
        _ => Art::Url(p.art.clone()),
    }
}

/// A song of the history as a row that plays.
pub(super) fn heard_track(t: &crate::core::wrapped::Top) -> Track {
    let p = &t.play;
    let local = p.source == "local";
    Track {
        id: p.target.rsplit(':').next().unwrap_or("").to_string(),
        uri: if local { String::new() } else { p.target.clone() },
        path: if local { p.target.clone() } else { String::new() },
        title: p.title.clone(),
        artists: if p.main_artist.is_empty() || p.main_artist == p.artist { vec![(p.artist.clone(), page_id(&p.artist_uri))] } else {
            let rest = p.artist.strip_prefix(&p.main_artist).map(|r| r.trim_start_matches(", ")).unwrap_or(&p.artist);
            vec![(p.main_artist.clone(), page_id(&p.artist_uri)), (rest.to_string(), String::new())]
        },
        album: p.album.clone(),
        duration_ms: p.duration_ms,
        playable: true,
        art: heard_art(p),
        ..Default::default()
    }
}
