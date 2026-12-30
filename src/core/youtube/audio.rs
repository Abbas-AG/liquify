//! Getting a song's audio: its address, the download in parallel parts, and the cache.

use super::*;

impl YouTube {
    pub(super) async fn audio_of(&self, id: &str, dur: u64, from: Option<u64>) -> Result<PathBuf> {
        match from {
            Some(AS_NEXT) => self.audio_ahead(id).await,
            Some(ms) => self.audio_from(id, ms, dur).await,
            None => self.audio_file(id).await,
        }
    }

    /// `t`'s audio: as soon as it can play `from` there (ms; None: all of it), from
    /// YouTube Music, else from SoundCloud when the very recording is there. None: neither
    /// has the song in a way Liquify can play.
    pub async fn song_audio(&self, t: &Track, from: Option<u64>) -> Result<Option<PathBuf>> {
        let asked = std::time::Instant::now();
        // (Its search already goes before the other downloads.)
        let _first = matches!(from, Some(ms) if ms != AS_NEXT).then(|| {
            let id = id_of(t);
            leave_others(id.as_deref());
            PLACE.store(from.unwrap_or(0), Relaxed);
            *FIRST.lock() = Some(id.unwrap_or_else(|| t.uri.clone()));
            Wanted(t.clone())
        });
        let (me, song) = (self.clone(), t.clone());
        let mut tube = tokio::spawn(async move {
            let id = me.match_song(&song).await?;
            me.playing_video(&song, id, from).await
        });
        // Nothing of it for some seconds: SoundCloud is asked meanwhile. (Some networks keep
        // YouTube away, with or without a word.) The song after this one is in no hurry.
        let away = is_away();
        let wait = if away { Duration::from_millis(1500) } else { TUBE_WAIT };
        let r = match tokio::time::timeout(wait, &mut tube).await {
            Ok(r) => r?,
            Err(_) => {
                let coming = HEARD_AT.lock().is_some_and(|at| at > asked);
                if !coming && (away || from != Some(AS_NEXT)) && let Some(p) = self.from_soundcloud(t, from).await {
                    // (Late, it would put its own match in this one's place.)
                    tube.abort();
                    *AWAY_AT.lock() = Some(std::time::Instant::now());
                    return Ok(Some(p));
                }
                let nothing = || HEARD_AT.lock().is_none_or(|at| at < asked);
                // SoundCloud answers, without the song: the network is there, YouTube Music
                // isn't. A little longer, not all of its half a minute.
                if nothing() && WITHOUT.lock().contains(&t.uri) && (away || from != Some(AS_NEXT)) {
                    match tokio::time::timeout(Duration::from_secs(if away { 2 } else { 6 }), &mut tube).await {
                        Ok(r) => r?,
                        // (Asked now: it may have said so when there still was a network.)
                        Err(_) if nothing() && tokio::time::timeout(Duration::from_secs(4), soundcloud::find(&self.0.http, t)).await.is_ok_and(|r| r.is_ok()) => {
                            tube.abort();
                            *AWAY_AT.lock() = Some(std::time::Instant::now());
                            bail!("YouTube Music can't be reached from this network")
                        }
                        Err(_) => tube.await?,
                    }
                } else {
                    tube.await?
                }
            }
        };
        match r {
            Ok(Some(p)) => {
                *AWAY_AT.lock() = None;
                Ok(Some(p))
            }
            Err(e) if offline(&e) && !soundcloud::is_soundcloud(&t.uri) => {
                let known = WITHOUT.lock().contains(&t.uri);
                // (Without any network this fails at once.)
                match tokio::time::timeout(Duration::from_secs(4), self.from_soundcloud(t, from)).await {
                    Ok(Some(p)) => {
                        *AWAY_AT.lock() = Some(std::time::Instant::now());
                        Ok(Some(p))
                    }
                    // Asked for a second time, not on SoundCloud, and that one answers: the
                    // network is there, waiting for it won't help.
                    Ok(None) if known && soundcloud::find(&self.0.http, t).await.is_ok() => {
                        *AWAY_AT.lock() = Some(std::time::Instant::now());
                        bail!("YouTube Music can't be reached from this network")
                    }
                    _ => Err(e),
                }
            }
            Err(e) if offline(&e) || overtaken(&e) => Err(e),
            r => match self.from_soundcloud(t, from).await {
                Some(p) => Ok(Some(p)),
                None => r,
            },
        }
    }

    /// `t`'s audio from SoundCloud, remembered as its match.
    pub(super) async fn from_soundcloud(&self, t: &Track, from: Option<u64>) -> Option<PathBuf> {
        if soundcloud::is_soundcloud(&t.uri) || WITHOUT.lock().contains(&t.uri) {
            return None;
        }
        let r = async {
            let Some(id) = soundcloud::find(&self.0.http, t).await? else { return Ok(None) };
            first_as(&[&t.uri, &id_of(t).unwrap_or_default()], &id);
            Ok(Some((self.audio_of(&id, t.duration_ms, from).await?, id)))
        };
        let r: Result<_> = r.await;
        match r {
            Ok(Some((p, id))) => {
                log::info!("“{}” comes from SoundCloud", t.title);
                remember_match(&t.uri, &id);
                Some(p)
            }
            Ok(None) => {
                WITHOUT.lock().insert(t.uri.clone());
                None
            }
            Err(e) => {
                log::info!("SoundCloud: {e:#}");
                None
            }
        }
    }

    /// The audio of `t`'s match `found`. A video YouTube Music doesn't play here gives way to
    /// the next upload of the same song, a few times over.
    pub(super) async fn playing_video(&self, t: &Track, mut found: Option<String>, from: Option<u64>) -> Result<Option<PathBuf>> {
        let mut gone: Vec<String> = vec![];
        while let Some(id) = found {
            first_as(&[&t.uri, gone.last().map_or("", |g| g)], &id);
            let r = self.audio_of(&id, t.duration_ms, from).await;
            match r {
                Err(e) if refused(&e) => {
                    log::info!("YouTube Music audio for {id}: {e:#}; looking for another video of “{}”", t.title);
                    gone.push(id);
                    if gone.len() > 4 {
                        return Ok(None);
                    }
                    found = match self.match_another(t, &gone).await {
                        // (SoundCloud's own player still can.)
                        Err(_) if soundcloud::is_soundcloud(&t.uri) => return Err(e),
                        r => r?,
                    };
                }
                r => return r.map(Some),
            }
        }
        Ok(None)
    }

    /// The song's audio as a file in the cache, all of it: downloaded when it isn't there
    /// yet (in parallel parts: googlevideo serves each connection at its own pace).
    pub async fn audio_file(&self, video_id: &str) -> Result<PathBuf> {
        let path = audio_path(video_id);
        if path.metadata().is_ok_and(|m| m.len() > 0) {
            touch(&path);
            return Ok(path);
        }
        WHOLE.lock().insert(video_id.to_string());
        let r = self.download_task(video_id).await;
        WHOLE.lock().remove(video_id);
        r.map_err(|e| anyhow!(e))
    }

    /// The song's audio for later, behind any wanted now: all of it, or of a long one as much
    /// as is fetched ahead.
    pub(super) async fn audio_ahead(&self, id: &str) -> Result<PathBuf> {
        *NEXT.lock() = Some(id.to_string());
        let path = audio_path(id);
        if path.metadata().is_ok_and(|m| m.len() > 0) {
            return self.audio_file(id).await;
        }
        let mut done = self.download_task(id);
        loop {
            tokio::select! {
                r = &mut done => return r.map_err(|e| anyhow!(e)),
                _ = tokio::time::sleep(Duration::from_millis(200)) => {
                    if PARTIALS.lock().get(&path).is_some_and(|p| p.len > AHEAD && p.available() >= AHEAD) {
                        return Ok(path);
                    }
                }
            }
        }
    }

    /// A file that has song `id` from `ms` on, or will have in a moment, from an earlier jump.
    pub(super) fn have_from(id: &str, ms: u64, dur: u64) -> Option<PathBuf> {
        let fits = |p: &std::path::Path| song_in(p) == Some(id) && p.extension().is_some_and(|x| x == "m4a") && begins_at(p) > 0 && begins_at(p) <= ms;
        let coming = PARTIALS.lock().iter().filter(|(p, d)| fits(p) && !d.dropped.load(Relaxed) && d.available() >= d.needed(ms - begins_at(p), dur.saturating_sub(begins_at(p)))).map(|(p, _)| p.clone()).next();
        coming.or_else(|| std::fs::read_dir(dir()).ok()?.flatten().map(|e| e.path()).find(|p| fits(p)))
    }

    /// Song `id` fetched from `ms` on: its file, once it can play. (Its start is up to 10 s
    /// before the place wanted.)
    pub(crate) async fn audio_past(&self, id: &str, ms: u64) -> Result<PathBuf> {
        // (What comes in of its start already leaves it the network.)
        stay_first(&format!("{id}@"));
        let (at, place) = if soundcloud::number(id).is_some() {
            let audio = soundcloud::audio_kept(&self.0.http, id).await?;
            let i = audio.starts.partition_point(|s| *s <= ms).saturating_sub(1);
            (audio.starts[i], Place::Cloud(audio, i))
        } else {
            let known = self.0.urls.lock().get(id).filter(|(at, _, _)| at.elapsed() < URL_FRESH).map(|(_, url, len)| (url.clone(), *len));
            let (mut url, mut len) = match known {
                Some(k) => k,
                None => self.audio_url_now(id).await?,
            };
            let ask = |url: &str, last: u32| net::send(self.0.http.get(url).header("user-agent", VISIONOS.ua).header("range", format!("bytes=0-{last}")).timeout(Duration::from_secs(10)));
            let mut index = None;
            // (The index of an hour is 5 KB, one of ten hours 45.)
            for last in [16 * 1024 - 1, 256 * 1024 - 1] {
                let mut r = ask(&url, last).await.map_err(unreachable)?;
                if r.status().as_u16() == 403 {
                    (url, len) = self.audio_url_now(id).await?;
                    r = ask(&url, last).await.map_err(unreachable)?;
                }
                if r.status().as_u16() != 206 {
                    bail!("googlevideo answered {}", r.status());
                }
                let b = r.bytes().await.map_err(unreachable)?;
                *HEARD_AT.lock() = Some(std::time::Instant::now());
                index = index_of(&b).map(|(end, list, whole)| (b[..end].to_vec(), list, whole));
                if index.is_some() {
                    break;
                }
            }
            let (mut head, list, whole) = index.ok_or_else(|| anyhow!("no index"))?;
            let (at, byte) = list[list.partition_point(|(t, _)| *t <= ms).saturating_sub(1)];
            soundcloud::set_length(&mut head, whole);
            (at, Place::Tube(url, len, head, byte))
        };
        if at == 0 {
            bail!("that's its start");
        }
        let name = format!("{id}@{at}");
        let path = dir().join(format!("{name}.m4a"));
        stay_first(&name);
        // (Jumping about in a long song: the earlier ones are over.)
        PARTIALS.lock().iter().filter(|(p, _)| begins_at(p) > 0).for_each(|(p, d)| d.dropped.store(*p != path, Relaxed));
        self.0.places.lock().insert(name.clone(), place);
        let mut done = self.download_task(&name);
        loop {
            tokio::select! {
                r = &mut done => return r.map_err(|e| anyhow!(e)),
                _ = tokio::time::sleep(Duration::from_millis(5)) => {
                    if PARTIALS.lock().get(&path).is_some_and(|p| p.available() >= ((ms - at) * 20 + START_BYTES).min(p.len)) {
                        return Ok(path);
                    }
                }
            }
        }
    }

    /// The song's audio as soon as it can start playing: the file once its first part is in
    /// (the rest keeps coming, and plays as it does: see [`growing`]), or at once from the
    /// cache.
    pub async fn audio_start(&self, video_id: &str) -> Result<PathBuf> {
        self.audio_from(video_id, 0, 0).await
    }

    /// [`YouTube::audio_start`] for a song of `dur` ms that goes on from `ms`.
    pub(super) async fn audio_from(&self, video_id: &str, ms: u64, dur: u64) -> Result<PathBuf> {
        let path = audio_path(video_id);
        if path.metadata().is_ok_and(|m| m.len() > 0) {
            return self.audio_file(video_id).await;
        }
        if let Some(p) = Self::have_from(video_id, ms, dur) {
            touch(&p);
            return Ok(p);
        }
        // From the middle: the rest is fetched from there at once, unless it's close. Then the
        // song up to there mostly comes in quickly, and only when it doesn't.
        let far = (ms * 16).saturating_sub(PARTIALS.lock().get(&path).map_or(0, |p| p.available())) > 512 * 1024;
        let mut jumped = ms < 20_000;
        if far && !jumped {
            jumped = true;
            match self.audio_past(video_id, ms).await {
                Err(e) if !offline(&e) && !overtaken(&e) => log::info!("{video_id} from {} s: {e:#}; its start comes first", ms / 1000),
                r => return r,
            }
        }
        stay_first(video_id);
        let patience = tokio::time::sleep(Duration::from_millis(1500));
        tokio::pin!(patience);
        let mut done = self.download_task(video_id);
        loop {
            tokio::select! {
                _ = &mut patience, if !jumped && PLACE.load(Relaxed) == ms => {
                    jumped = true;
                    match self.audio_past(video_id, ms).await {
                        Ok(p) => return Ok(p),
                        Err(e) if overtaken(&e) => return Err(e),
                        // (The network was away: once more in a moment, it's still the short way.)
                        Err(e) if offline(&e) => {
                            jumped = false;
                            patience.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(1500));
                        }
                        Err(e) => log::info!("{video_id} from {} s: {e:#}; its start comes first", ms / 1000),
                    }
                    stay_first(video_id);
                }
                r = &mut done => return r.map_err(|e| anyhow!(e)),
                _ = tokio::time::sleep(Duration::from_millis(5)) => {
                    if ms > 0 && PLACE.load(Relaxed) != ms {
                        bail!(OVERTAKEN);
                    }
                    if PARTIALS.lock().get(&path).is_some_and(|p| p.available() >= p.needed(ms, dur)) {
                        return Ok(path);
                    }
                }
            }
        }
    }

    /// The download of a song (one per song at a time; it goes on whoever waits for it).
    pub(super) fn download_task(&self, video_id: &str) -> Download {
        let mut g = self.0.downloads.lock();
        g.entry(video_id.to_string())
            .or_insert_with(|| {
                let (me, id) = (self.clone(), video_id.to_string());
                let task = tokio::spawn(async move {
                    let mut r = me.download(&id).await.map_err(out_of_room);
                    // (Songs kept from before make room for it, once. One from its middle has its
                    // place no more: it's asked for from its start.)
                    if r.as_ref().is_err_and(full) && tokio::task::spawn_blocking(make_room).await.is_ok_and(|freed| freed > 0) && split_name(&id).1 == 0 {
                        r = me.download(&id).await.map_err(out_of_room);
                    }
                    let r = r.map_err(|e| format!("{e:#}"));
                    me.0.downloads.lock().remove(&id);
                    let mut first = FIRST.lock();
                    if first.as_deref() == Some(id.as_str()) {
                        *first = None;
                    }
                    r
                });
                async move { task.await.unwrap_or_else(|e| Err(e.to_string())) }.boxed().shared()
            })
            .clone()
    }

    pub(super) async fn download(&self, video_id: &str) -> Result<PathBuf> {
        let t0 = std::time::Instant::now();
        let place = self.0.places.lock().remove(video_id);
        match place {
            Some(Place::Cloud(audio, first)) => {
                let r = self.fetch_pieces(video_id, audio, first).await;
                return self.downloaded(video_id, t0, r);
            }
            Some(Place::Tube(url, len, head, from)) => {
                let r = self.fetch_audio(video_id, &url, len, head, from).await;
                return self.downloaded(video_id, t0, r);
            }
            None if soundcloud::number(video_id).is_some() => {
                let audio = soundcloud::audio_kept(&self.0.http, video_id).await?;
                let r = self.fetch_pieces(video_id, audio, 0).await;
                return self.downloaded(video_id, t0, r);
            }
            None => {}
        }
        let ahead = self.0.urls.lock().remove(video_id).filter(|(at, _, _)| at.elapsed() < URL_FRESH);
        let (url, len) = match ahead {
            Some((_, url, len)) => (url, len),
            None => self.audio_url_now(video_id).await?,
        };
        let r = match self.fetch_audio(video_id, &url, len, vec![], 0).await {
            // An address belongs to the network it was found on (googlevideo ties it to the
            // address asking), and lasts some hours: on another network (Wi-Fi to mobile, a
            // VPN), or too late, it's refused, and a new one is asked for.
            Err(e) if format!("{e:#}").contains("403") => {
                log::info!("YouTube Music: the audio address was refused; asking again");
                let (url, len) = self.audio_url_now(video_id).await?;
                let used = self.visitor().await.0;
                match self.fetch_audio(video_id, &url, len, vec![], 0).await {
                    // Refused again: the anonymous session is what's stale, once more with a
                    // new one. (Else the song goes to the web player, ~600 MB.)
                    Err(e) if format!("{e:#}").contains("403") => {
                        self.new_session(&used).await;
                        let (url, len) = self.audio_url_now(video_id).await?;
                        self.fetch_audio(video_id, &url, len, vec![], 0).await
                    }
                    r => r,
                }
            }
            r => r,
        };
        self.downloaded(video_id, t0, r)
    }

    pub(super) fn downloaded(&self, video_id: &str, t0: std::time::Instant, r: Result<PathBuf>) -> Result<PathBuf> {
        if let Ok(p) = &r {
            log::info!("{video_id} downloaded ({} KB) in {} ms", p.metadata().map(|m| m.len() / 1024).unwrap_or(0), t0.elapsed().as_millis());
            // A download's file fetched again (it wouldn't play): it's the download again.
            let again = KEPT.lock().iter().any(|(id, _)| id == video_id).then(|| video_id.to_string());
            let whole = (split_name(video_id).1 == 0).then(|| video_id.to_string());
            tokio::task::spawn_blocking(move || {
                // (All of it is here: what its jumps fetched isn't needed beside it.)
                if let Some(id) = whole {
                    std::fs::read_dir(dir()).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| begins_at(p) > 0 && song_in(p) == Some(&id) && !downloading(p)).for_each(|p| drop(std::fs::remove_file(p)));
                }
                if let Some(id) = again {
                    let _ = keep(&id, None);
                }
                prune()
            });
        }
        r
    }

    /// A SoundCloud song's pieces from the one numbered `first` on into its file (`name`), one
    /// after the other: the first as it comes, then a few at once.
    pub(super) async fn fetch_pieces(&self, name: &str, mut audio: soundcloud::Audio, first: usize) -> Result<PathBuf> {
        let http = &self.0.http;
        let id = split_name(name).0;
        // (The first piece is asked for with it: a round trip less.)
        let early = tokio::spawn({
            let (http, url) = (http.clone(), audio.pieces[first].clone());
            async move { soundcloud::piece(&http, &url).await }
        });
        let mut early = Some(early);
        let head = match soundcloud::piece(http, &audio.init).await {
            // (Its addresses were kept too long.)
            Err(e) if format!("{e:#}").contains("403") => {
                audio = soundcloud::audio(http, id).await?;
                if first >= audio.pieces.len() {
                    return Err(e);
                }
                soundcloud::piece(http, &audio.init).await?
            }
            r => r?,
        };
        let mut head = head.bytes().await.map_err(unreachable)?.to_vec();
        soundcloud::set_length(&mut head, audio.duration_ms);
        std::fs::create_dir_all(dir())?;
        let path = audio_path(name);
        let part_path = path.with_extension("part");
        let file = std::fs::File::create(&part_path)?;
        write_at(&file, &head, 0)?;
        // (How long it gets isn't known until it's all in: see `prefix`.)
        let partial = Arc::new(Partial { len: u64::MAX, starts: vec![0], state: std::sync::Mutex::new((vec![head.len() as u64], None)), part: part_path.clone(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
        PARTIALS.lock().insert(path.clone(), partial.clone());
        let n = audio.pieces.len();
        let addresses = tokio::sync::Mutex::new(audio.pieces);
        // Piece `i` whole, however often it takes; what came of the first goes in at once.
        let mut get = |i: usize| {
            let mut early = if i == first { early.take() } else { None };
            let (addresses, partial, file) = (&addresses, &partial, &file);
            async move {
                partial.its_turn(name, partial.available()).await?;
                let (mut got, mut last) = (vec![], anyhow!("no answer"));
                let (mut tries, mut news) = (0, std::time::Instant::now());
                while let Some(wait) = part_wait(tries, news.elapsed(), partial.available() >= START_BYTES) {
                    tokio::time::sleep(wait).await;
                    if others_first(name) {
                        after_the_wanted(name, &partial).await;
                        news = std::time::Instant::now();
                    }
                    if partial.dropped.load(Relaxed) {
                        bail!(OVERTAKEN);
                    }
                    tries += 1;
                    let url = addresses.lock().await[i].clone();
                    let ask = async {
                        match early.take() {
                            Some(e) => e.await?,
                            None => soundcloud::piece(http, &url).await,
                        }
                    };
                    let r = match tokio::time::timeout(Duration::from_secs(6), ask).await {
                        Ok(r) => r,
                        Err(_) => Err(anyhow!("Couldn't reach SoundCloud (no answer)")),
                    };
                    let mut r = match r {
                        Ok(r) => r,
                        // Its address is too old (or another network's): new ones.
                        Err(e) => {
                            if format!("{e:#}").contains("403") {
                                match soundcloud::audio(http, id).await {
                                    Ok(a) if a.pieces.len() == n => *addresses.lock().await = a.pieces,
                                    Err(e) if offline(&e) => {}
                                    r => return Err(r.err().unwrap_or(e)),
                                }
                            }
                            last = e;
                            continue;
                        }
                    };
                    // (Again from its start: only what's new of it counts.)
                    let mut at = 0;
                    loop {
                        match tokio::time::timeout(Duration::from_secs(6), r.chunk()).await {
                            Ok(Ok(Some(b))) => {
                                let new = b.len().min((at + b.len()).saturating_sub(got.len()));
                                let fresh = &b[b.len() - new..];
                                got.extend_from_slice(fresh);
                                if new > 0 {
                                    (tries, news) = (0, std::time::Instant::now());
                                    net::heard();
                                }
                                at += b.len();
                                if i == first && new > 0 {
                                    write_at(file, fresh, partial.done(0))?;
                                    partial.add(0, new as u64);
                                }
                                #[cfg(test)]
                                slow_network(b.len() as u64).await;
                                if others_first(name) || partial.dropped.load(Relaxed) {
                                    break;
                                }
                            }
                            Ok(Ok(None)) => return Ok(got),
                            Ok(Err(e)) => {
                                last = unreachable(e);
                                break;
                            }
                            Err(_) => {
                                last = anyhow!("Couldn't reach SoundCloud (the download stalled)");
                                break;
                            }
                        }
                    }
                }
                Err::<Vec<u8>, _>(last)
            }
        };
        let r = async {
            get(first).await?;
            use futures_util::StreamExt;
            let mut rest = futures_util::stream::iter((first + 1..n).map(get)).buffered(3);
            while let Some(b) = rest.next().await {
                let b = b?;
                write_at(&file, &b, partial.done(0))?;
                partial.add(0, b.len() as u64);
            }
            Ok(std::fs::rename(&part_path, &path)?)
        };
        let r: Result<()> = r.await;
        partial.finish(r.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
        PARTIALS.lock().remove(&path);
        if r.is_err() {
            let _ = std::fs::remove_file(&part_path);
        }
        r.map(|_| path)
    }

    /// `url`'s audio (`whole` bytes) into the song's file (`name`), in parallel parts: all of
    /// it, or `head` and what's from byte `from` on.
    pub(super) async fn fetch_audio(&self, name: &str, url: &str, whole: u64, head: Vec<u8>, from: u64) -> Result<PathBuf> {
        let (video_id, skipped) = (split_name(name).0, from - head.len() as u64);
        let len = whole - skipped;
        // (And how often it was renewed.)
        let address = Arc::new(tokio::sync::Mutex::new((url.to_string(), 0)));
        std::fs::create_dir_all(dir())?;
        let path = audio_path(name);
        let part_path = path.with_extension("part");
        let file = std::fs::File::create(&part_path)?;
        file.set_len(len)?;
        write_at(&file, &head, 0)?;
        let file = Arc::new(file);
        let starts = part_starts(len);
        let parts = starts.len() as u64;
        let partial = Arc::new(Partial { len, state: std::sync::Mutex::new((std::iter::once(head.len() as u64).chain(vec![0; starts.len() - 1]).collect(), None)), starts, part: part_path.clone(), cv: std::sync::Condvar::new(), left: Default::default(), heard: Default::default(), dropped: Default::default() });
        PARTIALS.lock().insert(path.clone(), partial.clone());
        let fetch = |i: u64| {
            let (address, file, partial) = (address.clone(), file.clone(), partial.clone());
            async move {
                let (a, b) = (partial.starts[i as usize], partial.end(i as usize) - 1);
                partial.its_turn(name, a).await?;
                let mut last = anyhow!("no answer");
                // A part cut off goes on from where it stopped.
                let (mut tries, mut news) = (0, std::time::Instant::now());
                while let Some(wait) = part_wait(tries, news.elapsed(), partial.available() >= START_BYTES) {
                    let from = a + partial.done(i);
                    if from > b {
                        return Ok(());
                    }
                    tokio::time::sleep(wait).await;
                    if others_first(name) {
                        after_the_wanted(name, &partial).await;
                        news = std::time::Instant::now();
                    }
                    if partial.dropped.load(Relaxed) {
                        bail!(OVERTAKEN);
                    }
                    tries += 1;
                    let (url, renewed) = address.lock().await.clone();
                    // (Tests: the network changed after the first part.)
                    #[cfg(test)]
                    let url = if i > 0 && renewed == 0 && std::env::var("LIQUIFY_TEST_MOVED").is_ok() { url.replace("sig=", "sig=x") } else { url };
                    let (client, http) = net::client();
                    let r = http.get(&url).header("user-agent", VISIONOS.ua).header("range", format!("bytes={}-{}", from + skipped, b + skipped)).timeout(Duration::from_secs(300)).send();
                    // (A connection that died without a word is given up after 6 s, sooner while
                    // someone waits for the song's first byte.)
                    let quiet = Duration::from_secs(if partial.available() == 0 && tries == 1 { 3 } else { 6 });
                    let Ok(r) = tokio::time::timeout(quiet, r).await else {
                        last = anyhow!("Couldn't reach YouTube Music (no answer)");
                        net::renew(client);
                        continue;
                    };
                    match r {
                        Ok(mut r) if r.status().as_u16() == 206 => loop {
                            match tokio::time::timeout(quiet, r.chunk()).await {
                                Ok(Ok(Some(bytes))) => {
                                    let at = a + partial.done(i);
                                    let n = (bytes.len() as u64).min(b + 1 - at) as usize;
                                    write_at(&file, &bytes[..n], at)?;
                                    partial.add(i, n as u64);
                                    (tries, news) = (0, std::time::Instant::now());
                                    *HEARD_AT.lock() = Some(news);
                                    net::heard();
                                    #[cfg(test)]
                                    slow_network(n as u64).await;
                                    if others_first(name) || partial.dropped.load(Relaxed) {
                                        break;
                                    }
                                }
                                Ok(Ok(None)) => break,
                                Ok(Err(e)) => {
                                    last = unreachable(e);
                                    break;
                                }
                                Err(_) => {
                                    last = anyhow!("Couldn't reach YouTube Music (the download stalled)");
                                    break;
                                }
                            }
                        },
                        // Refused for good: not asked again with the same address. With some of
                        // the song in, the network changed under it (Wi-Fi to mobile): a new
                        // address of the same audio goes on from there.
                        Ok(r) if r.status().as_u16() == 403 => {
                            last = anyhow!("googlevideo answered {}", r.status());
                            let mut now = address.lock().await;
                            if now.1 != renewed {
                                continue;
                            }
                            if partial.available() == 0 || renewed >= 5 {
                                return Err(last);
                            }
                            match self.audio_url_now(video_id).await {
                                Ok((url, l)) if l == whole => *now = (url, renewed + 1),
                                Err(e) if offline(&e) => {}
                                _ => return Err(last),
                            }
                        }
                        Ok(r) => last = anyhow!("googlevideo answered {}", r.status()),
                        Err(e) => last = unreachable(e),
                    }
                }
                if a + partial.done(i) > b { Ok(()) } else { Err(last) }
            }
        };
        // The first part alone: it's what the song starts with, and how long it takes says how
        // many of the others the network carries at once. (All at once on a slow one, each got
        // too little, and the song ran dry though the network was fast enough for it.)
        let t0 = std::time::Instant::now();
        let r = match fetch(0).await {
            Ok(()) => {
                let at_once = match t0.elapsed().as_millis() {
                    0..1000 => 8,
                    1000..2500 => 3,
                    _ => 1,
                };
                use futures_util::{StreamExt, TryStreamExt};
                futures_util::stream::iter((1..parts).map(fetch)).buffered(at_once).try_collect::<()>().await
            }
            e => e,
        };
        let r = r.and_then(|_| Ok(std::fs::rename(&part_path, &path)?));
        partial.finish(r.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")));
        PARTIALS.lock().remove(&path);
        match r {
            Ok(()) => Ok(path),
            Err(e) => {
                let _ = std::fs::remove_file(&part_path);
                Err(e)
            }
        }
    }

    /// The song most likely played next (the first of a search, of an album opened): its
    /// audio address is looked up now, so a click on it starts ~0.5 s sooner.
    pub fn warm(&self, video_id: &str) {
        let id = video_id.to_string();
        if audio_path(&id).exists() || self.0.urls.lock().get(&id).is_some_and(|(at, _, _)| at.elapsed() < URL_FRESH) {
            return;
        }
        let me = self.clone();
        if soundcloud::number(&id).is_some() {
            tokio::spawn(async move { soundcloud::audio_kept(&me.0.http, &id).await });
            return;
        }
        tokio::spawn(async move {
            match me.audio_url_now(&id).await {
                Ok((url, len)) => {
                    let mut urls = me.0.urls.lock();
                    urls.retain(|_, (at, _, _)| at.elapsed() < URL_FRESH);
                    urls.insert(id, (std::time::Instant::now(), url, len));
                }
                Err(e) => log::debug!("YouTube Music: no audio address ahead for {id} ({e:#})"),
            }
        });
    }

    /// Forgets the anonymous session that was refused: the next request starts a new one.
    pub(super) async fn new_session(&self, refused: &str) {
        let mut g = self.0.visitor.lock().await;
        // (Several songs were refused with it at once: the first has got another already.)
        if g.as_ref().is_some_and(|(v, _)| v != refused) {
            return;
        }
        log::info!("YouTube Music: a new anonymous session");
        let _ = std::fs::remove_file(dir().join("visitor"));
        *g = None;
    }

    /// The direct URL of the song's AAC audio and its length.
    pub(super) async fn audio_url_now(&self, video_id: &str) -> Result<(String, u64)> {
        // Testing: as if YouTube handed out no direct audio (the web player's turn).
        if std::env::var_os("LIQUIFY_TEST_NO_YT_AUDIO").is_some() {
            bail!("no direct audio (test)");
        }
        // About 3 in 10 new anonymous sessions are refused for good ("Precondition check
        // failed", 2026-12-30), and a stale one is too: once more with another. It's the same for
        // "Sign in to confirm you're not a bot" and "the page needs to be reloaded".
        let mut tries = 0;
        let v = loop {
            let used = self.visitor().await.0;
            let r = self.call(&VISIONOS, "player", json!({"videoId": video_id, "contentCheckOk": true, "racyCheckOk": true})).await;
            tries += 1;
            let again = match &r {
                Err(e) if e.to_string().contains(" 400") => tries < 4,
                Err(e) => !offline(e) && tries < 2,
                Ok(v) => tries < 3 && v["playabilityStatus"]["status"] == "UNPLAYABLE" && v["playabilityStatus"]["reason"].as_str().is_some_and(|r| r.contains("bot") || r.contains("reload")),
            };
            if !again {
                break r?;
            }
            if let Err(e) = &r {
                log::info!("YouTube Music: {e:#}");
            }
            self.new_session(&used).await;
        };
        let st = &v["playabilityStatus"];
        if st["status"] != "OK" {
            bail!("YouTube Music won't play this here ({})", st["reason"].as_str().unwrap_or(st["status"].as_str().unwrap_or("no answer")));
        }
        // (Relative to -14 LUFS, the level it plays them at.)
        if let Some(db) = v["playerConfig"]["audioConfig"]["loudnessDb"].as_f64() {
            SAID.lock().insert(video_id.to_string(), -14.0 + db as f32);
        }
        pick_audio(&v["streamingData"]["adaptiveFormats"]).ok_or_else(|| anyhow!("YouTube Music sent no audio it can be played from"))
    }
}

/// Tests: the network as slow as LIQUIFY_TEST_KBPS (kilobytes a second, all parts together).
#[cfg(test)]
pub(super) async fn slow_network(bytes: u64) {
    if let Some(k) = std::env::var("LIQUIFY_TEST_KBPS").ok().and_then(|k| k.parse::<u64>().ok()) {
        static LINE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one = LINE.lock().await;
        tokio::time::sleep(Duration::from_millis(bytes / k.max(1))).await;
    }
}

/// AAC (Symphonia decodes it; Opus it doesn't): itag 140, else the best other AAC.
pub(super) fn pick_audio(formats: &Value) -> Option<(String, u64)> {
    let ok: Vec<&Value> = formats.as_array()?.iter().filter(|f| f["url"].is_string() && f["mimeType"].as_str().is_some_and(|m| m.starts_with("audio/mp4"))).collect();
    let f = ok.iter().find(|f| f["itag"] == 140).or_else(|| ok.iter().max_by_key(|f| f["bitrate"].as_u64().unwrap_or(0)))?;
    let len = f["contentLength"].as_str()?.parse().ok().filter(|n| *n > 0)?;
    Some((f["url"].as_str()?.to_string(), len))
}

/// Keeps the downloaded songs under [`CACHE_BYTES`], the least recently played going first.
pub(super) fn prune() {
    trim(&dir(), |_| CACHE_BYTES);
}

/// The storage is full: the songs played longest ago go (their bytes), enough for some 15 new ones.
fn make_room() -> u64 {
    let freed = trim(&dir(), |all| all.saturating_sub(64 * 1024 * 1024));
    log::warn!("the storage is full: {} MB of songs kept from before removed", freed >> 20);
    freed
}

/// Removes the songs in `dir` played longest ago until what's left is as `most` says of all
/// their bytes; how many went.
pub(super) fn trim(dir: &std::path::Path, most: impl FnOnce(u64) -> u64) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "m4a" || x == "part"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    // A download cut off (Liquify quit meanwhile): its part file goes (one under way is
    // written to all the time).
    files.retain(|(at, _, p)| {
        let stale = p.extension().is_some_and(|x| x == "part") && !PARTIALS.lock().values().any(|d| d.part == *p) && at.elapsed().is_ok_and(|age| age > Duration::from_secs(15 * 60));
        !(stale && std::fs::remove_file(p).is_ok())
    });
    let all: u64 = files.iter().map(|f| f.1).sum();
    let (most, mut total) = (most(all), all);
    files.sort();
    for (_, len, p) in files {
        if total <= most {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
    all - total
}

/// A song fetched from its middle on (a jump far into a long one) is a file of its own: its
/// header and the rest from there, named `<id>@<ms>`. That name's two halves.
pub(super) fn split_name(name: &str) -> (&str, u64) {
    name.split_once('@').map_or((name, 0), |(id, ms)| (id, ms.parse().unwrap_or(0)))
}

/// The song (its ID) a file of ours holds.
pub fn song_in(path: &std::path::Path) -> Option<&str> {
    path.file_stem().and_then(|s| s.to_str()).map(|s| split_name(s).0)
}

/// Where in its song the file `path` begins (ms).
pub fn begins_at(path: &std::path::Path) -> u64 {
    if !is_audio_file(path) {
        return 0;
    }
    path.file_stem().and_then(|s| s.to_str()).map_or(0, |s| split_name(s).1)
}

/// Where a song is fetched from its middle on (see [`split_name`]).
pub(super) enum Place {
    /// The address, the file's length, its header and the byte the rest starts at.
    Tube(String, u64, Vec<u8>, u64),
    /// The audio and the first piece wanted of it.
    Cloud(soundcloud::Audio, usize),
}

/// A YouTube song's fragments, from the start of its file: where the header ends, and each
/// one's start (ms, byte). And how long it is (ms).
pub(super) fn index_of(b: &[u8]) -> Option<(usize, Vec<(u64, u64)>, u64)> {
    let u32_at = |i: usize| Some(u32::from_be_bytes(b.get(i..i + 4)?.try_into().ok()?) as u64);
    let mut at = 0;
    while b.get(at + 4..at + 8)? != b"sidx" {
        let size = u32_at(at)? as usize;
        if size < 8 {
            return None;
        }
        at += size;
    }
    let scale = u32_at(at + 16)?.max(1);
    // (Version 1 has 64-bit times and offsets.)
    let (first, mut i) = if b[at + 8] == 0 { (u32_at(at + 24)?, at + 28) } else { (u32_at(at + 32)?, at + 36) };
    let (mut byte, mut time) = (at as u64 + u32_at(at)? + first, 0);
    let n = u32_at(i)? & 0xffff;
    let mut out = vec![];
    for _ in 0..n {
        i += 4;
        out.push((time * 1000 / scale, byte));
        byte += u32_at(i)? & 0x7fff_ffff;
        time += u32_at(i + 4)?;
        i += 8;
    }
    (!out.is_empty()).then_some((at, out, time * 1000 / scale))
}
