// Liquify's bridge to YouTube Music's own web player (music.youtube.com), for a song
// Spotify keeps from the listener's country (and Liquify found no other Spotify release of,
// and no copy of the listener's). Liquify loads YouTube Music's own search for the song, with
// what it wants in the address's #lqy= part. This finds that song among the results (the
// same title, an artist in common, nearly the same length; never a remix, a sped-up or a
// live take the Spotify song isn't), plays it with YouTube Music's own player (its ads as
// they come) and reports how it plays. Messages go out as console lines "LIQUIFY:{…}", as
// Spotify's bridge sends them.
(() => {
  if (window.__lqy || location.host !== "music.youtube.com") return;
  const R = (window.__lqy = {});
  const send = (o) => console.log("LIQUIFY:" + JSON.stringify(o));
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

  // Liquify plays this page as a tab in front would play: YouTube pauses an ad (and may hold
  // a song) on a page it thinks hidden, and Liquify's page is never on screen.
  try {
    Object.defineProperty(Document.prototype, "hidden", { get: () => false, configurable: true });
    Object.defineProperty(Document.prototype, "visibilityState", { get: () => "visible", configurable: true });
    document.addEventListener("visibilitychange", (e) => e.stopImmediatePropagation(), true);
  } catch (e) {}

  // No service worker (as in bridge.js): it copies and compiles the whole app for offline use.
  try {
    navigator.serviceWorker.getRegistrations().then((all) => all.forEach((r) => r.unregister()), () => {});
    delete Navigator.prototype.serviceWorker;
  } catch (e) {}

  // ---------------------------------------------------------------- the ad blocker
  // Liquify's ad blocker (Settings → Playback; against YouTube's terms, the listener's
  // choice): the ad slots are taken out of YouTube's answer about a song before its player
  // reads them (as uBlock Origin does), and an ad that comes anyway is muted and run to its
  // end. Off, ads play as they come and Skip is pressed once YouTube offers it.
  const ADBLOCK = window.__liquifyAdblock === true;
  const AD_KEYS = ["adPlacements", "playerAds", "adSlots", "adBreakHeartbeatParams", "adBreakParams"];
  const prune = (o) => {
    if (!o || typeof o !== "object") return o;
    for (const k of AD_KEYS) if (k in o) delete o[k];
    if (o.playerResponse) prune(o.playerResponse);
    return o;
  };
  const isPlayerAnswer = (o) => o && typeof o === "object" && (o.playabilityStatus || o.playerResponse || o.adPlacements);
  if (ADBLOCK) {
    try {
      const parse = JSON.parse;
      JSON.parse = function (...a) {
        const r = parse.apply(this, a);
        try { if (isPlayerAnswer(r)) prune(r); } catch (e) {}
        return r;
      };
      const json = Response.prototype.json;
      Response.prototype.json = async function () {
        const r = await json.call(this);
        try { if (isPlayerAnswer(r)) prune(r); } catch (e) {}
        return r;
      };
      let first;
      Object.defineProperty(window, "ytInitialPlayerResponse", { configurable: true, get: () => first, set: (v) => { first = prune(v); } });
    } catch (e) {}
  }

  // What Liquify wants: {n: request number, title, artists: [names], dur: seconds}.
  // Kept for the tab's life, so a redirect within YouTube Music (a check, a cookie
  // notice) doesn't lose it; done once answered.
  let want = null;
  try {
    const m = location.hash.match(/^#lqy=(.+)$/);
    if (m) {
      want = JSON.parse(decodeURIComponent(m[1]));
      sessionStorage.setItem("liquify.want", JSON.stringify(want));
      history.replaceState(history.state, "", location.pathname + location.search);
    } else if (location.pathname === "/search" || location.pathname === "/watch") {
      want = JSON.parse(sessionStorage.getItem("liquify.want") || "null");
    }
  } catch (e) {
    send({ type: "ytm_none", n: 0, why: "bad request" });
  }
  const answered = () => { try { sessionStorage.removeItem("liquify.want"); } catch (e) {} };

  // ---------------------------------------------------------------- matching

  const norm = (s) => (s || "").toLowerCase().normalize("NFKD").replace(/[̀-ͯ]/g, "").replace(/[^\p{L}\p{N}]+/gu, "");
  // Notes about a release or an upload, not about the recording (as Liquify's core_title).
  const NOTES = ["feat", "ft.", "with ", "remaster", "version", "mono", "stereo", "explicit", "clean", "single", "album", "bonus", "deluxe",
    "edition", "original mix", "radio edit", "official", "audio", "video", "visuali", "lyric", "hd", "hq", "4k", "prod"];
  // Words that make another recording of a song.
  const OTHER = ["remix", "sped up", "speed up", "slowed", "reverb", "nightcore", "cover", "karaoke", "instrumental", "live", "acoustic",
    "loop", "8d", "bass boosted", "mashup", "edit", "extended", "tiktok", "1 hour", "piano", "lofi", "lo-fi", "phonk"].map(
    (w) => new RegExp(`(^|[^\\p{L}\\p{N}])${w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}($|[^\\p{L}\\p{N}])`, "iu"));
  const has = (s, re) => re.test(s || "");
  const aboutRelease = (note) => {
    const l = note.toLowerCase();
    return NOTES.some((w) => l.includes(w)) && !OTHER.some((re) => has(l, re));
  };
  const BRACKETS = /[([﹙﹝【〔][^)\]﹚﹞】〕]*[)\]﹚﹞】〕]/g;
  /** Title parts that could be the song's name: the title without release notes, split at dashes. */
  const titleParts = (t) => {
    const clean = (t || "").replace(BRACKETS, (n) => (aboutRelease(n) ? " " : n));
    const parts = clean.split(/\s+[-–—|]\s+/);
    return [clean, ...parts].map(norm).filter(Boolean);
  };
  const wantTitle = () => norm((want.title || "").replace(BRACKETS, (n) => (aboutRelease(n) ? " " : n)).split(/\s+[-–—]\s+/)[0]);
  const otherRecording = (t) => OTHER.some((re) => has(t, re) && !has(want.title, re));
  const secs = (s) => {
    const m = (s || "").match(/(?:^|\s)(\d{1,2}):(\d{2})(?::(\d{2}))?(?=\s|$)/g);
    if (!m) return null;
    const p = m[m.length - 1].trim().split(":").map(Number);
    return p.length === 3 ? p[0] * 3600 + p[1] * 60 + p[2] : p[0] * 60 + p[1];
  };
  const count = (s) => {
    const m = (s || "").match(/([\d.,]+)\s*([KMB]?)\s+(plays|views)/i);
    if (!m) return 0;
    return parseFloat(m[1].replace(/,/g, "")) * ({ K: 1e3, M: 1e6, B: 1e9 }[m[2].toUpperCase()] || 1);
  };

  /** One result: its title, the rest of its text, its kind, its link and play button. */
  const read = (el) => {
    const titleEl = el.querySelector(".title-column .title, .title, yt-formatted-string.title");
    const title = (titleEl && titleEl.innerText) || (el.innerText || "").split("\n")[0];
    const lines = (el.innerText || "").split("\n").map((l) => l.trim());
    const text = lines.join(" ");
    const link = el.querySelector('a[href*="watch?v="]');
    const id = link ? new URL(link.href, location.href).searchParams.get("v") : null;
    // "All" results name their kind on a line of its own.
    const kind = lines.includes("Video") ? "video" : lines.includes("Song") ? "song" : null;
    return { el, title, text, id, kind, dur: secs(text), plays: count(text), button: el.querySelector("ytmusic-play-button-renderer") };
  };

  /** How well a result is the wanted song (0: it isn't). */
  const score = (c, chip) => {
    if (!c.id) return 0;
    const t = wantTitle();
    if (!t || !titleParts(c.title).includes(t) || otherRecording(c.title)) return 0;
    const artists = (want.artists || []).map(norm).filter(Boolean);
    const hay = norm(c.text);
    if (artists.length && !artists.some((a) => hay.includes(a))) return 0;
    const kind = c.kind || chip;
    const d = c.dur;
    if (want.dur && d != null) {
      const off = Math.abs(d - want.dur);
      if (off > (kind === "song" ? 4 : 7)) return 0;
    } else if (kind !== "song") {
      return 0; // a video of unknown length could be anything
    }
    let s = kind === "song" ? 30 : 10;
    // A censored edit when the song isn't one: only if nothing else matches.
    if (/(^|[^\p{L}])clean([^\p{L}]|$)/iu.test(c.title) && !/(^|[^\p{L}])clean([^\p{L}]|$)/iu.test(want.title || "")) s -= 12;
    if (d != null && want.dur) s += 10 - Math.min(10, Math.abs(d - want.dur) * 2);
    s += Math.min(8, Math.log10(1 + c.plays));
    return s;
  };

  const results = () => [...document.querySelectorAll("ytmusic-card-shelf-renderer, ytmusic-responsive-list-item-renderer")];
  const best = (chip) => {
    let top = null;
    for (const el of results()) {
      const c = read(el);
      const s = score(c, chip);
      if (s > 0 && (!top || s > top.s)) top = { ...c, kind: c.kind || chip, s };
    }
    return top;
  };
  /** Results shown (YouTube Music renders them over a moment): until their number holds. */
  const settled = async (limit) => {
    let last = -1, same = 0;
    const until = Date.now() + limit;
    while (Date.now() < until) {
      const n = results().length;
      if (n > 0 && n === last && ++same >= 3) return true;
      if (n !== last) same = 0;
      last = n;
      await sleep(250);
    }
    return results().length > 0;
  };
  const chip = async (name) => {
    const c = [...document.querySelectorAll("ytmusic-chip-cloud-chip-renderer")].find((x) => x.innerText.trim() === name);
    if (!c) return false;
    const before = results()[0];
    (c.querySelector("a, button, yt-formatted-string") || c).click();
    const until = Date.now() + 6000;
    while (Date.now() < until && results()[0] === before) await sleep(150);
    await settled(5000);
    return true;
  };

  // ---------------------------------------------------------------- playing

  let chosen = null; // the video Liquify asked for
  let done = false; // it's over (or stopped): nothing else plays on its own
  let lastSent = "";
  let lastAt = 0;
  // The song standing still though nobody paused it: YouTube cuts a player it doesn't trust
  // off after about a minute (its video empties, or claims to play on at the same second).
  const STALL = 12000;
  let paused = false; // by Liquify
  let movedAt = Date.now();
  let movedTo = -1;
  let looked = 0;
  const video = () => document.querySelector("video");
  const playingId = () => new URL(location.href).searchParams.get("v");
  const isAd = () => !!document.querySelector("#movie_player.ad-showing, .ytp-ad-player-overlay, .ytp-ad-player-overlay-layout");

  // An ad YouTube lets the viewer skip is skipped with its own Skip button once it shows,
  // as a person would (nothing is blocked, and an ad that can't be skipped plays out).
  const skipButton = () =>
    [...document.querySelectorAll(".ytp-skip-ad-button, .ytp-ad-skip-button-modern, .ytp-ad-skip-button, button[id^='skip-button']")].find(
      (b) => b.offsetParent !== null && !b.disabled);
  let songSeen = false; // the song itself (not an ad) has played since it was picked
  let lowQuality = false;
  const report = (force) => {
    const v = video();
    if (!chosen || !v) return;
    const id = playingId();
    const ad = isAd();
    if (ad && !done) {
      const b = skipButton();
      if (b) b.click();
      else if (ADBLOCK && isFinite(v.duration) && v.duration > 0) {
        v.muted = true;
        v.playbackRate = 16;
        if (v.currentTime < v.duration - 0.2) v.currentTime = v.duration - 0.1;
      }
    }
    if (!ad && v.muted && ADBLOCK) v.muted = false;
    if (!ad && v.playbackRate !== 1) v.playbackRate = 1;
    // "Are you still listening?": yes.
    const there = document.querySelector("ytmusic-you-there-renderer button, ytmusic-you-there-renderer #button");
    if (there && there.offsetParent !== null) there.click();
    // Nobody sees this video: YouTube's lowest picture (the sound is a stream of its own,
    // unchanged), so the phone decodes as little as it can.
    if (!ad && !lowQuality) {
      const mp = document.querySelector("#movie_player");
      try {
        if (mp && mp.setPlaybackQualityRange) {
          mp.setPlaybackQualityRange("tiny", "tiny");
          if (mp.setPlaybackQuality) mp.setPlaybackQuality("tiny");
          lowQuality = true;
        }
      } catch (e) { lowQuality = true; }
    }
    const near = (a, b) => isFinite(a) && b && Math.abs(a - b) < 12;
    if (!ad && !v.paused && v.currentTime > 0.5 && near(v.duration, (want && want.dur) || v.duration)) songSeen = true;
    // YouTube Music plays on into its own "up next" after the song: that's not Liquify's.
    if (!ad && id && id !== chosen && !done) {
      done = true;
      send({ type: "ytm_state", n: want && want.n, playing: false, t: 0, d: 0, ended: true, ad: false });
    }
    if (done) {
      if (!v.paused) v.pause();
      return;
    }
    // (A page that was frozen itself for a while starts counting anew.)
    if (paused || v.currentTime !== movedTo || Date.now() - looked > 5000) {
      movedTo = v.currentTime;
      movedAt = Date.now();
    } else if (Date.now() - movedAt > STALL) {
      done = true;
      v.pause();
      send({ type: "ytm_state", n: want && want.n, playing: false, t: 0, d: 0, ended: true, stalled: true, ad: false });
      return;
    }
    looked = Date.now();
    // Over: the song itself ran to its end (an ad's end, or a skip past one, isn't).
    const over = songSeen && !ad && (v.ended || (v.paused && v.duration > 0 && v.currentTime >= v.duration - 0.5));
    const st = { type: "ytm_state", n: want && want.n, playing: !v.paused && !v.ended, t: Math.round(v.currentTime * 10) / 10, d: Math.round((v.duration || 0) * 10) / 10, ended: over, ad };
    const key = `${st.playing}|${st.ended}|${st.ad}|${Math.round(st.d)}`;
    if (force || key !== lastSent || Date.now() - lastAt > 2000) {
      lastSent = key;
      lastAt = Date.now();
      send(st);
    }
    if (st.ended) {
      done = true;
      v.pause();
    }
  };
  setInterval(() => report(false), 500);
  document.addEventListener("ended", () => report(true), true);
  document.addEventListener("pause", () => report(true), true);
  document.addEventListener("playing", () => report(true), true);

  R.act = (op, t) => {
    if (op === "go") {
      R.go();
      return;
    }
    const v = video();
    if (op === "stop") {
      done = true;
      if (v) v.pause();
      return;
    }
    if (!v || !chosen) return;
    if (op === "play") {
      done = false;
      paused = false;
      movedAt = Date.now();
      v.play().catch(() => {});
    } else if (op === "pause") {
      paused = true;
      v.pause();
    }
    else if (op === "seek" && typeof t === "number" && isFinite(t) && !isAd()) v.currentTime = Math.max(0, t);
    report(true);
  };

  // ---------------------------------------------------------------- the search

  /** Plays result `id`: its row's play button when it's on screen, else its own page. */
  const start = (id) => {
    const link = [...document.querySelectorAll('a[href*="watch?v="]')].find((a) => new URL(a.href, location.href).searchParams.get("v") === id);
    const row = link && link.closest("ytmusic-card-shelf-renderer, ytmusic-responsive-list-item-renderer");
    const button = row && row.querySelector("ytmusic-play-button-renderer");
    if (button || link) {
      (button || link).click();
      return true;
    }
    // Seen on another tab of the results: its page (ytm.js carries on there, see below).
    location.assign("/watch?v=" + encodeURIComponent(id) + "#lqy=" + encodeURIComponent(JSON.stringify({ ...want, play: id })));
    return false;
  };

  /** Until the player has `chosen`: its id in the address and the video moving (or an ad first). */
  const confirm = async (n, pick) => {
    const until = Date.now() + 6000;
    while (Date.now() < until) {
      const v = video();
      if (v && (isAd() || (playingId() === chosen && v.currentTime > 0))) {
        send({ type: "ytm_found", n, id: chosen, title: pick.title, dur: pick.dur, kind: pick.kind, ad: isAd() });
        report(true);
        return;
      }
      await sleep(200);
    }
    send({ type: "ytm_none", n, why: "it didn't start" });
  };

  const find = async () => {
    if (!want) return;
    const n = want.n;
    // Its own page (the best match was on another tab of the results).
    if (want.play && location.pathname === "/watch") {
      answered();
      chosen = want.play;
      done = false;
      movedAt = Date.now();
      songSeen = false;
      // Its own page may not start by itself: play is pressed until it does.
      const kick = setInterval(() => {
        const v = video();
        if (v && v.paused && !done && playingId() === chosen) v.play().catch(() => {});
      }, 700);
      await confirm(n, { title: document.title.replace(/ - YouTube Music$/, ""), dur: want.dur, kind: "video" });
      clearInterval(kick);
      return;
    }
    if (!(await settled(7000))) {
      answered();
      send({ type: "ytm_none", n, why: document.querySelector("ytmusic-message-renderer") ? "no results" : "the page didn't load" });
      return;
    }
    // The best match across the overview, its songs and its videos (a song that is
    // clearly the one ends the search early).
    let pick = best(null);
    for (const [tab, kind] of [["Songs", "song"], ["Videos", "video"]]) {
      // A song, or a video of the right length that many have played: no need to look further.
      if (pick && pick.s >= 26) break;
      if (!(await chip(tab))) continue;
      const b = best(kind);
      if (b && (!pick || b.s > pick.s)) pick = b;
    }
    answered();
    if (!pick) {
      send({ type: "ytm_none", n, why: "not among the results" });
      return;
    }
    // Looked for while Liquify still looks on Spotify: found, held until it says go.
    if (want.hold) {
      R.held = { n, pick };
      send({ type: "ytm_held", n, id: pick.id, title: pick.title, dur: pick.dur });
      return;
    }
    go(n, pick);
  };

  const go = async (n, pick) => {
    chosen = pick.id;
    done = false;
    movedAt = Date.now();
    songSeen = false;
    if (start(pick.id)) await confirm(n, pick);
  };
  R.go = () => {
    const h = R.held;
    R.held = null;
    if (h) go(h.n, h.pick);
    else send({ type: "ytm_none", n: want && want.n, why: "nothing held" });
  };
  if (want) {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", () => find());
    else find();
  }
})();
