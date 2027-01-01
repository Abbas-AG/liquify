//! The lists on screen: songs and cards put into the interface's models, found again, sorted,
//! searched in, and kept up to date (playing, liked, downloaded).

use super::*;
use crate::core::lang;

/// The lists "Find in this list" works on (one is on screen at a time).
pub(super) const FIND_LISTS: [&str; 3] = ["detail", "downloads", "grid-rows"];

impl Ctx {
    pub fn set_cards(&mut self, list: &str, cards: Vec<Card>) -> ModelRc<UiCard> {
        // The same cards again (a page visited again): the model already shown, so nothing is
        // built again and the artwork stays.
        if let Some(ListData::Cards { model, items }) = self.lists.get(list)
            && *items == cards
        {
            return ModelRc::from(model.clone());
        }
        let model = Rc::new(VecModel::from(cards.iter().enumerate().map(|(i, c)| self.ui_card(list, i, c)).collect::<Vec<_>>()));
        self.lists.insert(list.to_string(), ListData::Cards { model: model.clone(), items: cards });
        self.covered.remove(list);
        self.art_inflight.retain(|(l, _)| l != list);
        ModelRc::from(model)
    }

    pub fn set_rows(&mut self, list: &str, tracks: Vec<Track>, context: Option<String>) -> ModelRc<UiRow> {
        if list == "detail" || list == "search:tracks" {
            let _rt = self.svc.rt.enter();
            self.svc.player.look_up(&tracks);
        }
        if list == "detail" {
            crate::ui::actions::show_detail_mix(self, &tracks);
        }
        // The same songs again: the model already shown (see `set_cards`).
        if let Some(ListData::Rows { model, items, context: was }) = self.lists.get(list)
            && *items == tracks
            && *was == context
        {
            return self.found(list, model.clone());
        }
        let model = Rc::new(VecModel::from(tracks.iter().enumerate().map(|(i, t)| self.ui_row(list, i, t)).collect::<Vec<_>>()));
        self.lists.insert(list.to_string(), ListData::Rows { model: model.clone(), items: tracks, context });
        self.covered.remove(list);
        self.art_inflight.retain(|(l, _)| l != list);
        self.found(list, model)
    }

    /// A list's rows as shown: all, or those "Find in this list" matches. A live view of the
    /// same rows, each with its own place in the list, so playing one plays the list from it.
    pub(super) fn found(&self, list: &str, model: Rc<VecModel<UiRow>>) -> ModelRc<UiRow> {
        if !FIND_LISTS.contains(&list) || (self.find.is_empty() && self.sort == Default::default()) {
            return ModelRc::from(model);
        }
        let sorted: ModelRc<UiRow> = match self.rows(list).filter(|_| self.sort != Default::default()) {
            None => ModelRc::from(model),
            Some((items, _)) => {
                let mut place = vec![0usize; items.len()];
                sorting::order(items, self.sort).into_iter().enumerate().for_each(|(at, i)| place[i] = at);
                let at = move |r: &UiRow| place.get(r.index as usize).copied().unwrap_or(usize::MAX);
                ModelRc::new(slint::SortModel::new(model, move |a: &UiRow, b: &UiRow| at(a).cmp(&at(b))))
            }
        };
        if self.find.is_empty() {
            return sorted;
        }
        let find = self.find.clone();
        ModelRc::new(slint::FilterModel::new(sorted, move |r: &UiRow| interaction::finds(&find, &[&r.title, &r.subtitle, &r.album])))
    }

    /// The open page's songs shown, and played, in another order.
    pub fn set_sort(&mut self, by: sorting::By) {
        self.sort = by;
        if let Some(ui) = self.ui() {
            ui.global::<State>().set_sorted(by != Default::default());
        }
        self.show_lists();
    }

    /// A list's songs in the order shown, with where row `idx` is in it. Another order than
    /// its own is no longer its playlist or album: it plays by itself.
    pub fn in_order(&self, list: &str, idx: usize) -> Option<(Vec<Track>, usize, Option<String>)> {
        let (items, ctx) = self.rows(list)?;
        if self.sort == Default::default() || !FIND_LISTS.contains(&list) {
            return Some((items.to_vec(), idx, ctx.cloned()));
        }
        let order = sorting::order(items, self.sort);
        Some((order.iter().map(|&i| items[i].clone()).collect(), order.iter().position(|&i| i == idx).unwrap_or(0), None))
    }

    pub fn set_find(&mut self, text: &str) {
        self.find = text.trim().to_lowercase();
        self.show_lists();
    }

    pub(super) fn show_lists(&mut self) {
        let Some(ui) = self.ui() else { return };
        let s = ui.global::<State>();
        for list in FIND_LISTS {
            let Some(ListData::Rows { model, .. }) = self.lists.get(list) else { continue };
            let m = self.found(list, model.clone());
            match list {
                "detail" => s.set_d_rows(m),
                "downloads" => s.set_dl_songs(m),
                _ => s.set_grid_rows(m),
            }
        }
    }

    /// A song was downloaded, or its download removed: its mark in every list.
    pub fn sync_downloads(&mut self) {
        self.downloaded = crate::core::youtube::downloaded_uris();
        self.refresh_rows();
    }

    /// Put `tracks` at rows `offset..` of a row list. Rows that already show
    /// the same song stay untouched (no flicker, artwork kept, scroll
    /// position kept); different rows are replaced in place; with `last`,
    /// rows after the final page are removed. Order always follows
    /// `tracks`. Returns false if the list doesn't exist.
    pub fn patch_rows(&mut self, list: &str, offset: usize, tracks: Vec<Track>, last: bool) -> bool {
        let Some(ListData::Rows { items, .. }) = self.lists.get(list) else { return false };
        let len = items.len();
        let start = offset.min(len);
        let changed: Vec<(usize, UiRow)> = tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| items.get(start + i) != Some(*t))
            .map(|(i, t)| (start + i, t))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|(i, t)| (i, self.ui_row(list, i, t)))
            .collect();
        let end = start + tracks.len();
        if let Some(ListData::Rows { model, items, .. }) = self.lists.get_mut(list) {
            for (i, row) in changed {
                if i < items.len() {
                    items[i] = tracks[i - start].clone();
                    model.set_row_data(i, row);
                } else {
                    items.push(tracks[i - start].clone());
                    model.push(row);
                }
            }
            if last {
                while items.len() > end {
                    items.pop();
                    model.remove(items.len());
                }
            }
        }
        self.art_inflight.retain(|(l, i)| l != list || *i < start);
        // (Songs came in: their places among the rest are worked out again.)
        if self.sort != Default::default() && FIND_LISTS.contains(&list) {
            self.show_lists();
        }
        true
    }

    /// A song shown in any list, by URI.
    pub fn track_by_key(&self, key: &str) -> Option<Track> {
        self.lists.values().find_map(|d| match d {
            ListData::Rows { items, .. } => items.iter().find(|t| t.target() == key).cloned(),
            _ => None,
        })
    }

    pub fn rows(&self, list: &str) -> Option<(&[Track], Option<&String>)> {
        match self.lists.get(list)? {
            ListData::Rows { items, context, .. } => Some((items, context.as_ref())),
            _ => None,
        }
    }

    pub fn card(&self, list: &str, idx: usize) -> Option<&Card> {
        match self.lists.get(list)? {
            ListData::Cards { items, .. } => items.get(idx),
            _ => None,
        }
    }

    pub(super) fn ui_card(&mut self, list: &str, i: usize, c: &Card) -> UiCard {
        let size = self.card_px.get(list).copied().unwrap_or_else(|| self.art_px(176.0));
        let cached = self.images.get(&(c.art.key(), size));
        let liked = c.kind == CardKind::Liked || (c.uri == crate::core::youtube::LIKED_MUSIC && c.art.is_none());
        let img = cached.or_else(|| liked.then(liked_cover));
        UiCard {
            list: ss(list),
            index: i as i32,
            kind: ss(c.kind.as_str()),
            id: ss(&c.id),
            uri: ss(&c.uri),
            // (Liked Songs and the smart playlists: Liquify's own names.)
            title: if c.kind == CardKind::Liked || c.id.starts_with('-') { ts(&c.title) } else { ss(&c.title) },
            subtitle: ts(&c.subtitle),
            has_image: img.is_some(),
            image: img.unwrap_or_default(),
            round: c.kind == CardKind::Artist,
        }
    }

    pub(super) fn ui_row(&mut self, list: &str, i: usize, t: &Track) -> UiRow {
        let size = self.art_px(ROW_ART);
        let img = self.images.get(&(t.art.key(), size));
        let active = self.np.active() && t.plays_as(&self.np.target);
        let artists = if t.is_local() && t.artists.is_empty() { "Unknown artist".to_string() } else { t.artist_names() };
        // Spotify won't play it here (dimmed, like Spotify's own apps); a download plays, and
        // so does any of its songs when everything plays from YouTube Music.
        let downloaded = self.downloaded.contains(&t.uri);
        let elsewhere = !t.playable && self.svc.player.plays_elsewhere(t);
        let unavailable = !t.playable && !downloaded && !elsewhere && !t.is_local() && !t.uri.starts_with("spotify:local:");
        // A liked file that was moved or deleted (Library::device_likes).
        let missing = !t.playable && t.is_local() && list == "detail";
        let (liked, places, waiting) = self.heart_of(list, t.target(), hearts::signed(self));
        UiRow {
            list: ss(list),
            index: i as i32,
            title: ss(&t.title),
            subtitle: ss(match (unavailable, artists.is_empty()) {
                (true, true) => lang::t("Not available"),
                (true, false) => format!("{} · {artists}", lang::t("Not available here")),
                _ if missing => format!("{} · {artists}", lang::t("File not found")),
                _ if let Some(from) = self.queue_from.get(t.target()).filter(|_| list == "queue") => format!("{} · {artists}", lang::t(from)),
                _ => artists,
            }),
            album: ss(&t.album),
            duration: ss(if t.duration_ms > 0 { model::fmt_duration(t.duration_ms) } else { String::new() }),
            number: ss(match t.number {
                Some(n) if list == "detail" && self.detail.album_numbers => n.to_string(),
                _ => (i + 1).to_string(),
            }),
            has_image: img.is_some(),
            image: img.unwrap_or_default(),
            explicit: t.explicit,
            playable: t.playable || downloaded || elsewhere || (t.is_local() && !missing),
            downloaded,
            active,
            liked,
            places,
            waiting,
            local: t.is_local(),
            youtube: crate::core::youtube::is_streamed(&t.uri),
        }
    }

    /// Now Playing's heart (the player bar, the full player, the mini player and, on
    /// Android, the media notification) from the like cache: every change of the cache
    /// passes through here (via `refresh_rows`), so they never disagree with the rows.
    pub fn sync_np_liked(&mut self) {
        // (Any song: one whose account isn't signed in is liked on this device.)
        let t = &self.np.target;
        let can = self.np.active() && !self.np.ad && (t.starts_with("spotify:track:") || crate::core::youtube::is_streamed(t) || crate::core::radio::is_radio(t) || t.starts_with('/') || std::path::Path::new(t).is_absolute());
        let (liked, places, waiting) = if can { self.heart_of("", t, hearts::signed(self)) } else { (false, 0, false) };
        if let Some(ui) = self.ui() {
            let s = ui.global::<State>();
            s.set_np_can_like(can);
            s.set_np_liked(liked);
            s.set_np_places(places);
            s.set_np_like_waiting(waiting);
        }
        #[cfg(target_os = "android")]
        crate::android::media_like(can, liked);
    }

    /// Refresh the "playing" highlight and like flags in every row list.
    pub fn refresh_rows(&mut self) {
        self.sync_np_liked();
        let target = if self.np.active() { self.np.target.clone() } else { String::new() };
        // Downloaded (or no longer): its words change too, not only a flag.
        let mut stale: Vec<(String, usize, Track)> = vec![];
        let signed = hearts::signed(self);
        for (list, data) in &self.lists {
            if let ListData::Rows { model, items, .. } = data {
                for (i, t) in items.iter().enumerate() {
                    let Some(mut r) = model.row_data(i) else { continue };
                    if r.downloaded != self.downloaded.contains(&t.uri) {
                        stale.push((list.clone(), i, t.clone()));
                        continue;
                    }
                    let active = t.plays_as(&target);
                    let (liked, places, waiting) = self.heart_of(list, t.target(), signed);
                    if r.active != active || (r.liked, r.places, r.waiting) != (liked, places, waiting) {
                        r.active = active;
                        (r.liked, r.places, r.waiting) = (liked, places, waiting);
                        model.set_row_data(i, r);
                    }
                }
            }
        }
        for (list, i, t) in stale {
            let row = self.ui_row(&list, i, &t);
            if let Some(ListData::Rows { model, .. }) = self.lists.get(&list) {
                model.set_row_data(i, row);
            }
        }
        hearts::show_card(self);
    }

    /// "Saved in library" flags for a list's first rows (and optionally the
    /// page's album/playlist itself) in ONE request — the Web API accepts up
    /// to 40 mixed URIs. Rows further down keep their cached flag.
    pub fn load_liked_flags(&mut self, list: &str, header: Option<String>) {
        let Some((tracks, _)) = self.rows(list) else { return };
        let mut uris: Vec<String> = header.iter().cloned().collect();
        uris.extend(tracks.iter().filter(|t| t.uri.starts_with("spotify:track:") && !self.likes.known(&t.uri)).map(|t| t.uri.clone()).take(5000));
        if uris.is_empty() || !self.svc.spotify.has_refresh_token() {
            self.refresh_rows();
            return;
        }
        let sp = self.svc.spotify.clone();
        self.spawn_page(
            async move {
                let flags = catalog::library_contains(&sp, &uris).await;
                (uris, flags)
            },
            move |c, (uris, flags)| match flags {
                Ok(flags) => {
                    for (u, f) in uris.iter().zip(flags) {
                        if header.as_deref() == Some(u.as_str()) {
                            if let Some(ui) = c.ui() {
                                ui.global::<State>().set_d_saved(f);
                            }
                        } else {
                            c.likes.heard(u, f);
                        }
                    }
                    c.refresh_rows();
                }
                Err(e) => log::info!("liked flags: {e}"),
            },
        );
    }
}

/// Lyrics mostly written right to left (their lines' first letters are Arabic or Hebrew).
pub(crate) fn lyrics_rtl(lines: &[crate::core::lyrics::Line]) -> bool {
    let rtl = |t: &str| t.chars().find(|c| c.is_alphabetic()).is_some_and(|c| matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF));
    let (r, all) = lines.iter().filter(|l| l.text.chars().any(char::is_alphabetic)).fold((0, 0), |(r, n), l| (r + rtl(&l.text) as usize, n + 1));
    all > 0 && r * 2 > all
}

/// `known`: what the lines mean in the language chosen for them.
pub(crate) fn lyric_lines(lines: &[crate::core::lyrics::Line], known: &std::collections::HashMap<String, String>) -> ModelRc<LyricLine> {
    ModelRc::new(VecModel::from(lines.iter().map(|l| LyricLine { text: ss(&l.text), ms: l.ms.min(i32::MAX as u64) as i32, also: known.get(&l.text).map(ss).unwrap_or_default() }).collect::<Vec<_>>()))
}

pub(crate) fn sections(v: Vec<UiSection>) -> ModelRc<UiSection> {
    ModelRc::new(VecModel::from(v))
}

#[cfg(test)]
mod lyrics_tests {
    #[test]
    fn right_to_left_lyrics_are_told_apart() {
        use crate::core::lyrics::Line;
        let l = |t: &str| Line { ms: 0, text: t.into() };
        assert!(super::lyrics_rtl(&[l("بتذكر آخر مرة"), l(""), l("Yeah"), l("كيفك إنت")]));
        assert!(!super::lyrics_rtl(&[l("Yeah"), l("I've been tryna call"), l("שלום")]));
        assert!(!super::lyrics_rtl(&[]));
    }
}
