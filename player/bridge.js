// Liquify bridge, injected into Spotify's web player (open.spotify.com).
//
// It observes the player (the standard Media Session API that the web
// player publishes for OS media keys, and the player's own controls) and
// operates it the way a person would: media-key handlers, a click on the
// play button of a row or list, the player's own shuffle and repeat
// controls. It never changes skip limits or entitlements; when Spotify
// disables a control (during an ad, for example) Liquify's matching control
// is disabled too. Ads are left alone unless the listener switched on the
// ad blocker (see "ad blocker" below).
(() => {
  if (window.__liquify || location.protocol === "chrome-error:") return;
  const R = (window.__liquify = { handlers: {}, pos: null, adblock: !!window.__liquifyAdblock, media: new Set() });
  // No service worker: it copies the whole web app for offline use and compiles all of it
  // ~10 s after the page loads (~100 MB the page never gives back, 2 s of a core; measured
  // Dec 2026). Nobody uses this page offline; the browser's own cache keeps its files.
  try {
    navigator.serviceWorker.getRegistrations().then((all) => all.forEach((r) => r.unregister()), () => {});
    delete Navigator.prototype.serviceWorker;
  } catch (e) {}
  // Spotify names a few servers for its player, the nearest first by its own reckoning. That can
  // be far off: one 420 ms away came before one at 180, and a start
  // asks a dozen times in a row. So the page times the ones Spotify named, once a day, and from
  // then on one that's clearly quicker goes first.
  let near = {};
  try { near = JSON.parse(localStorage.getItem("liquify.near") || "{}"); } catch (e) {}
  let named = [];
  const nearFirst = (o) => {
    const first = !named.length && !!o && Array.isArray(o.spclient);
    if (first) named = o.spclient.slice();
    for (const list of Object.values(o || {})) if (near.at && Array.isArray(list)) list.sort((a, b) => b.startsWith(near.at + "-") - a.startsWith(near.at + "-"));
    // (The page needs it a second later: connected by then.)
    if (first && o.spclient[0]) try { document.head.append(Object.assign(document.createElement("link"), { rel: "preconnect", crossOrigin: "", href: "https://" + o.spclient[0] })); } catch (e) {}
    return o;
  };
  const timeServers = async () => {
    const took = [];
    for (const host of named) {
      let best = Infinity;
      // (The first one opens the connection.)
      for (let i = 0; i < 4; i++) {
        const t = performance.now();
        try { await plainFetch("https://" + host.replace(/:443$/, "") + "/", { mode: "no-cors", cache: "no-store", credentials: "omit" }); } catch (e) { break; }
        if (i) best = Math.min(best, performance.now() - t);
      }
      took.push(best);
    }
    const i = took.indexOf(Math.min(...took));
    near = { at: took[0] - took[i] > 100 ? named[i].split("-")[0] : "", day: Date.now() };
    localStorage.setItem("liquify.near", JSON.stringify(near));
    send({ type: "near", at: near.at, took: took.map(Math.round) });
  };
  const plainFetch = window.fetch.bind(window);
  const asksServers = (u) => /^https:\/\/apresolve\.spotify\.com\//.test(u);
  window.fetch = function (u, ...rest) {
    const r = plainFetch(u, ...rest);
    if (!asksServers(String((u && u.url) || u))) return r;
    return r.then((a) => a.clone().json().then((o) => new Response(JSON.stringify(nearFirst(o)), { status: a.status, headers: a.headers })).catch(() => a));
  };
  const xhrOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (m, u, ...rest) {
    if (asksServers(String(u))) {
      for (const k of ["response", "responseText"]) {
        const get = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, k).get;
        Object.defineProperty(this, k, { get() {
          const v = get.call(this);
          try { return typeof v === "string" ? JSON.stringify(nearFirst(JSON.parse(v))) : nearFirst(v); } catch (e) { return v; }
        } });
      }
    }
    return xhrOpen.call(this, m, u, ...rest);
  };
  // (Once the page and a first song are through.)
  setTimeout(() => { if (named.length > 1 && !(Date.now() - near.day < 864e5)) timeServers().catch(() => {}); }, 20000);
  // The player's media elements (not in the document): playing ones are
  // remembered so an ad that gets through the ad blocker can be muted and
  // ended. Nothing is changed unless the listener turned the blocker on.
  // The most recent few are kept (Spotify may use a new element per track);
  // one the blocker muted is unmuted before it's let go.
  // An audio ad is swapped for silence before it loads (the way uBlock
  // Origin handles Spotify's web player). Seen live (Nov 2026): Spotify's
  // player plays an ad as a plain MP3 in a media element of its own
  // (src = https://adstudio-assets.scdn.co/mp3/<id>.mp3), while songs
  // always arrive as encrypted chunks through a Media Source (blob: URL).
  // With the blocker on, that ad source becomes a half-second silent clip:
  // the ad ends at once and Spotify's player moves on by itself. Other ad
  // hosts uBlock Origin has seen are matched too; a song is never an MP3
  // set as a media element's source, so this can't touch music.
  const AD_MEDIA = /^https?:\/\/(?:adstudio-assets\.(?:scdn\.co|spotifycdn\.com)\/|[^/?#]*\.(?:scdn\.co|spotifycdn\.com)\/(?:mp3|mp3-ad)\/)/i;
  let silent = null;
  const silentUrl = () => {
    if (silent) return silent;
    // 0.5 s of 8 kHz 8-bit mono PCM silence (WAV), made here: no file.
    const rate = 8000, n = rate / 2, b = new ArrayBuffer(44 + n), v = new DataView(b);
    const s = (o, t) => { for (let i = 0; i < t.length; i++) v.setUint8(o + i, t.charCodeAt(i)); };
    s(0, "RIFF"); v.setUint32(4, 36 + n, true); s(8, "WAVE"); s(12, "fmt ");
    v.setUint32(16, 16, true); v.setUint16(20, 1, true); v.setUint16(22, 1, true);
    v.setUint32(24, rate, true); v.setUint32(28, rate, true); v.setUint16(32, 1, true); v.setUint16(34, 8, true);
    s(36, "data"); v.setUint32(40, n, true); new Uint8Array(b, 44).fill(128);
    silent = URL.createObjectURL(new Blob([b], { type: "audio/wav" }));
    return silent;
  };
  R.swaps = 0;
  const swapAd = (el, url) => {
    if (!R.adblock || typeof url !== "string" || !AD_MEDIA.test(url)) { if (el) el.__liquifyAdSrc = null; return url; }
    if (el) {
      el.__liquifyAdSrc = url;
      // When its silence ended (the ad guard replays only the current ad's).
      if (!el.__liquifyEndWatch) { el.__liquifyEndWatch = true; el.addEventListener("ended", () => { el.__liquifyEndedAt = Date.now(); }); }
    }
    R.swaps++;
    R.swappedAt = Date.now();
    send({ type: "ad_swapped", host: (url.match(/^https?:\/\/([^/]+)/) || [])[1] || "" });
    return silentUrl();
  };
  try {
    const d = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "src");
    Object.defineProperty(HTMLMediaElement.prototype, "src", {
      configurable: true, enumerable: d.enumerable,
      // The page reads back what it set (it may compare before setting again).
      get() { const v = d.get.call(this); return this.__liquifyAdSrc && v === silent ? this.__liquifyAdSrc : v; },
      set(v) { R.srcAt = Date.now(); d.set.call(this, swapAd(this, v)); },
    });
    const setAttr = Element.prototype.setAttribute;
    Element.prototype.setAttribute = function (name, value) {
      if (this instanceof HTMLMediaElement && String(name).toLowerCase() === "src") value = swapAd(this, String(value));
      return setAttr.call(this, name, value);
    };
    const A = window.Audio;
    if (A) {
      window.Audio = function (src) { const a = arguments.length ? new A(swapAd(null, src)) : new A(); return a; };
      window.Audio.prototype = A.prototype;
    }
  } catch (e) {}
  // Muted by a start until its song is in (see "starts"), never what the page mutes itself.
  const hush = (el) => { if (!el.muted) { el.__liquifyHush = true; el.muted = true; } };
  try {
    const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function () {
      R.media.delete(this);
      R.media.add(this);
      if (!this.__liquifyAlone) { this.__liquifyAlone = true; this.addEventListener("timeupdate", () => R.endAlone && R.endAlone(this)); }
      for (const el of R.media) {
        if (R.media.size <= 4) break;
        if (el === this || !(el.paused || el.ended)) continue;
        if (el.__liquifyMuted || el.__liquifyHush) { el.muted = false; el.__liquifyMuted = el.__liquifyHush = false; }
        R.media.delete(el);
      }
      if (R.hushed) hush(this);
      try { if (R.fxAttach) R.fxAttach(this); } catch (e) {}
      return play.apply(this, arguments);
    };
  } catch (e) {}
  // Android's WebView has no Media Session API, and without one Spotify's
  // player publishes neither its controls nor the song (seen live: every
  // play, next and seek failed and nothing showed as playing). A stand-in
  // keeps what Spotify gives it, for the bridge; nothing reaches the system
  // (Liquify has its own media session). Only where the browser has none.
  if (!("mediaSession" in navigator)) {
    try {
      const session = { metadata: null, playbackState: "none", setActionHandler() {}, setPositionState() {}, setCameraActive() {}, setMicrophoneActive() {} };
      Object.defineProperty(Navigator.prototype, "mediaSession", { configurable: true, enumerable: true, get: () => session });
      if (!window.MediaMetadata) {
        window.MediaMetadata = class MediaMetadata {
          constructor(init) {
            const o = init || {};
            this.title = o.title || "";
            this.artist = o.artist || "";
            this.album = o.album || "";
            this.artwork = Array.isArray(o.artwork) ? o.artwork : [];
          }
        };
      }
      R.mediaSessionStandIn = true;
    } catch (e) {}
  }
  const ms = navigator.mediaSession;
  if (ms) {
    const setAction = ms.setActionHandler.bind(ms);
    ms.setActionHandler = (action, handler) => {
      R.handlers[action] = handler;
      try { return setAction(action, handler); } catch (e) { /* unsupported action */ }
    };
    if (ms.setPositionState) {
      const setPos = ms.setPositionState.bind(ms);
      ms.setPositionState = (s) => {
        R.pos = s ? { duration: s.duration, position: s.position, rate: s.playbackRate ?? 1, at: Date.now() } : null;
        try { return setPos(s); } catch (e) { /* invalid state */ }
      };
    }
  }
  const send = (o) => console.log("LIQUIFY:" + JSON.stringify(o));

  // ------------------------------------------------------------- sound graph
  // Liquify's own sound inside the page, through Web Audio: the equaliser,
  // bass boost and stereo width on Android (where PipeWire isn't), and the
  // bass meter the visualizer follows (everywhere). Built only once one of
  // them is asked for. A playing element joins it, and only while the audio
  // context runs (joining a suspended one would silence the song). Seen live
  // on Android (Nov 2026): Spotify's decrypted audio reaches Web Audio, and
  // the bass of a kick drum stands out clearly.
  const BANDS = [60, 150, 400, 1000, 2500, 6000, 14000];
  const LOUDER = window.__liquifyLouder;
  const FX = { ctx: null, want: null, viz: false, n: null, joined: new WeakSet(), timer: 0, failed: false };
  // Only what does something is in the chain: the filters that boost or cut
  // (a preset uses a few of the nine), the width stage only when the width
  // isn't as recorded, the analyser only while the visualizer wants it.
  // Every node costs the page's audio thread at each 128-sample block.
  const fxApply = () => {
    const n = FX.n, s = FX.want;
    if (!n) return;
    const t = FX.ctx.currentTime, set = (p, v) => p.setTargetAtTime(Number.isFinite(v) ? v : 0, t, 0.03);
    set(n.input.gain, s ? Math.pow(10, (s.pre || 0) / 20) : 1);
    const stages = [];
    const bass = s ? s.bass || 0 : 0;
    set(n.bass.gain, bass);
    if (Math.abs(bass) > 0.05) stages.push(n.bass);
    n.eq.forEach((b, i) => {
      const g = s && Array.isArray(s.eq) ? s.eq[i] || 0 : 0;
      set(b.gain, g);
      if (Math.abs(g) > 0.05) stages.push(b);
    });
    const w = s && Number.isFinite(s.width) ? s.width : 1;
    const wide = Math.abs(w - 1) > 0.01;
    set(n.ll.gain, (1 + w) / 2); set(n.rr.gain, (1 + w) / 2); set(n.lr.gain, (1 - w) / 2); set(n.rl.gain, (1 - w) / 2);
    const key = stages.map((x) => x.__lq).join(",") + (wide ? "|w" : "") + (FX.viz ? "|a" : "");
    if (key === FX.key) return;
    FX.key = key;
    for (const x of [n.input, n.bass, ...n.eq, n.merge, n.out]) { try { x.disconnect(); } catch (e) {} }
    let last = n.input;
    for (const st of stages) { last.connect(st); last = st; }
    if (wide) { last.connect(n.split); last = n.merge; }
    last.connect(n.out);
    n.out.connect(LOUDER ? LOUDER.out(FX.ctx) : FX.ctx.destination);
    if (FX.viz) n.out.connect(n.an);
  };
  const fxBuild = () => {
    if (FX.ctx || FX.failed) return FX.ctx;
    try {
      const ctx = new AudioContext({ latencyHint: "playback" });
      const g = () => ctx.createGain();
      const n = { input: g(), out: g(), bass: ctx.createBiquadFilter(), eq: [], split: ctx.createChannelSplitter(2), merge: ctx.createChannelMerger(2), ll: g(), lr: g(), rl: g(), rr: g(), an: ctx.createAnalyser() };
      // Mono comes out on both sides.
      n.input.channelCount = 2; n.input.channelCountMode = "explicit"; n.input.channelInterpretation = "speakers";
      n.bass.type = "lowshelf"; n.bass.frequency.value = 90; n.bass.__lq = "b";
      BANDS.forEach((f, i) => {
        const b = ctx.createBiquadFilter();
        b.type = i === 0 ? "lowshelf" : i === BANDS.length - 1 ? "highshelf" : "peaking";
        b.frequency.value = f; b.Q.value = 1; b.__lq = String(i);
        n.eq.push(b);
      });
      // Width as mid/side: L' = a·L + b·R, R' = a·R + b·L (wired in when used).
      n.split.connect(n.ll, 0); n.split.connect(n.lr, 1); n.split.connect(n.rr, 1); n.split.connect(n.rl, 0);
      n.ll.connect(n.merge, 0, 0); n.lr.connect(n.merge, 0, 0); n.rr.connect(n.merge, 0, 1); n.rl.connect(n.merge, 0, 1);
      n.an.fftSize = 2048; n.an.smoothingTimeConstant = 0;
      FX.ctx = ctx; FX.n = n; FX.key = null;
      fxApply();
      ctx.onstatechange = () => { if (ctx.state === "suspended") ctx.resume().catch(() => {}); };
      ctx.resume().catch(() => {});
      return ctx;
    } catch (e) {
      FX.failed = true;
      send({ type: "fx_failed", why: String(e) });
      return null;
    }
  };
  // An element joins once (Web Audio takes its sound for good), through a
  // gain of its own that follows `muted`: the ad blocker mutes an ad that
  // got through that way, and not every browser carries muted into Web Audio.
  R.fxAttach = (el) => {
    if ((!FX.want && !FX.viz && !(LOUDER && LOUDER.gain > 1)) || FX.joined.has(el)) return;
    const ctx = fxBuild();
    if (!ctx) return;
    const join = () => {
      if (FX.joined.has(el) || ctx.state !== "running") return;
      FX.joined.add(el);
      try {
        const src = ctx.createMediaElementSource(el), gain = ctx.createGain();
        const sync = () => { gain.gain.value = el.muted ? 0 : 1; };
        sync();
        el.addEventListener("volumechange", sync);
        src.connect(gain); gain.connect(FX.n.input);
        send({ type: "fx_graph", why: FX.want ? "effects" : FX.viz ? "visualizer" : "louder than 100 %" });
      } catch (e) { send({ type: "fx_failed", why: String(e) }); }
    };
    if (ctx.state === "running") join(); else ctx.resume().then(join, () => {});
  };
  const fxJoinPlaying = () => { for (const el of R.media) if (!el.paused) R.fxAttach(el); };
  if (LOUDER) LOUDER.join = () => { if (fxBuild()) fxJoinPlaying(); };
  // The bass meter: the energy under 150 Hz, about 30 times a second while
  // something plays (Liquify turns it into the visualizer's pulse).
  const fxMeter = () => {
    if (FX.timer || !FX.n) return;
    const bins = new Float32Array(FX.n.an.frequencyBinCount);
    FX.timer = setInterval(() => {
      if (!FX.viz || !FX.n) { clearInterval(FX.timer); FX.timer = 0; return; }
      if (![...R.media].some((el) => !el.paused && FX.joined.has(el))) return;
      FX.n.an.getFloatFrequencyData(bins);
      const hz = FX.ctx.sampleRate / FX.n.an.fftSize;
      let e = 0;
      for (let i = 1; i * hz <= 150 && i < bins.length; i++) { const a = Math.pow(10, bins[i] / 20); e += a * a; }
      send({ type: "bass", v: Math.round(Math.sqrt(e) * 1e5) / 1e5 });
    }, 33);
  };
  R.setFx = (s) => {
    FX.want = s && typeof s === "object" ? s : null;
    if (FX.want && fxBuild()) fxJoinPlaying();
    fxApply();
  };
  R.setViz = (on) => {
    FX.viz = !!on;
    if (FX.n) fxApply();
    if (FX.viz && fxBuild()) { fxJoinPlaying(); fxMeter(); }
  };
  const $ = (sel, root) => (root || document).querySelector(sel);
  const idOf = (href, kind) => {
    const m = (href || "").match(new RegExp("/" + kind + "/([A-Za-z0-9]{22})"));
    return m ? "spotify:" + kind + ":" + m[1] : null;
  };

  // ---------------------------------------------------------------- state
  // The player's own play/pause button is the ground truth: Spotify plays
  // through a media element that isn't in the document, and doesn't keep
  // mediaSession.playbackState current. (Liquify loads the page in English.)
  const playButton = () => $('[data-testid="control-button-playpause"]');
  const playback = () => {
    const b = playButton();
    if (!b) return ms ? ms.playbackState || "none" : "none";
    return /^pause/i.test(b.getAttribute("aria-label") || "") ? "playing" : "paused";
  };
  const enabled = (testid) => {
    const b = $('[data-testid="' + testid + '"]');
    return !!b && !b.disabled && b.getAttribute("aria-disabled") !== "true";
  };
  const nowPlaying = () => {
    const w = $('[data-testid="now-playing-widget-v2"]') || $('[data-testid="now-playing-widget"]');
    if (!w) return null;
    const label = w.getAttribute("aria-label") || "";
    const album = idOf(($('[data-testid="context-item-link"]', w) || {}).getAttribute?.("href"), "album");
    const artists = [...w.querySelectorAll('a[href*="/artist/"]')].map((a) => idOf(a.getAttribute("href"), "artist")).filter(Boolean);
    // An ad: Spotify's own ad title/subtitle or countdown, or a widget
    // labelled "Advertisement" (Spotify's word for an ad without an
    // advertiser name) that has no album/artist links of its own. A song
    // that is still loading has no links for a moment either, and a title
    // may say "Ad" or "Sponsored": seen live, a new song briefly counted as
    // an ad and was muted.
    const podcast = !!w.querySelector('a[href*="/show/"], a[href*="/episode/"]');
    const bare = !album && artists.length === 0 && !podcast && !!label;
    // Seen live (Nov 2026): an ad's widget holds "ad-link" and
    // "context-item-info-ad-subtitle", and the bar "button-like-ad".
    const marked = !!$('[data-testid="context-item-info-ad-title"], [data-testid="context-item-info-ad-subtitle"], [data-testid="ad-countdown-timer"], [data-testid="ad-link"], [data-testid="button-like-ad"], [data-testid="button-dislike-ad"], a[data-context-item-type="ad"]');
    const ad = marked || (bare && /\badvertisement\b/i.test(label));
    return { label, album, artists, ad, bare };
  };
  // An unlabelled one counts once it has had no links, with Spotify's skip
  // disabled, for 1.5 s (no song looks like that for so long).
  let bareSince = 0;
  const adNow = (np) => {
    if (!np) { bareSince = 0; return false; }
    if (np.ad) return true;
    if (!np.bare || enabled("control-button-skip-forward")) { bareSince = 0; return false; }
    if (!bareSince) bareSince = Date.now();
    return Date.now() - bareSince >= 1500;
  };
  // The track playing, when the page shows it in a track list (its row's
  // button reads "Pause").
  const playingRowUri = () => {
    for (const row of trackRows()) {
      const b = row.querySelector('[aria-colindex="1"] button');
      if (b && /^pause/i.test(b.getAttribute("aria-label") || "")) {
        return idOf(($('[data-testid="internal-track-link"]', row) || {}).getAttribute?.("href"), "track");
      }
    }
    return null;
  };

  // The track playing, by its ID: as the player's own interface says (it can have another title
  // there than in the list it was picked from), else as the page's list shows it. Only while
  // both speak of the same song: one can be a moment ahead of the other.
  const trackUri = () => {
    const i = (apiState() || {}).item;
    if (i && /^spotify:track:[A-Za-z0-9]{22}$/.test(i.uri) && ms && ms.metadata && i.name === ms.metadata.title) return i.uri;
    return playingRowUri();
  };

  const clock = (t) => {
    const parts = (t || "").trim().split(":").map(Number);
    if (parts.length < 2 || parts.some(isNaN)) return null;
    return parts.reduce((a, b) => a * 60 + b, 0);
  };
  // Position = the elapsed-time label refined to sub-second by noting when
  // it last ticked; duration = the progress slider's max (ms), else the label.
  let tick = { label: null, at: 0 };
  const barPosition = () => {
    const label = clock(($('[data-testid="playback-position"]') || {}).textContent);
    if (label == null) return null;
    const now = Date.now();
    if (label !== tick.label) tick = { label, at: now };
    const frac = playback() === "playing" ? Math.min(0.99, (now - tick.at) / 1000) : 0;
    const bar = $('[data-testid="playback-progressbar"] input[type="range"]');
    const max = bar ? Number(bar.max) : 0;
    const dur = max > 1000 ? max / 1000 : clock(($('[data-testid="playback-duration"]') || {}).textContent);
    return dur ? { position: label + frac, duration: dur } : null;
  };

  // ---------------------------------------------------------------- actions
  // Seek with the player's own accessible slider (value in ms), the same
  // control a user drags, when the page offers no "seekto" handler.
  R.seekViaSlider = (sec) => {
    const bar = $('[data-testid="playback-progressbar"] input[type="range"]');
    if (!bar || !(Number(bar.max) > 0)) return false;
    const v = Math.max(0, Math.min(Number(bar.max), Math.round(sec * (Number(bar.max) > 1000 ? 1000 : 1))));
    const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
    setValue.call(bar, String(v));
    bar.dispatchEvent(new Event("input", { bubbles: true }));
    bar.dispatchEvent(new Event("change", { bubbles: true }));
    return true;
  };

  // A start that hasn't happened yet (openAndPlay waiting for its page or
  // row). Returns whether there was one.
  const cancelPending = () => {
    let had = !!(R.pending && R.pending.play) || !!R.fastPending;
    if (R.fastPending) endStart();
    R.fastPending = null;
    try {
      const s = JSON.parse(sessionStorage.getItem("liquify.pending") || "null");
      had = had || !!(s && s.play);
      sessionStorage.removeItem("liquify.pending");
    } catch (e) {}
    R.pending = null;
    return had;
  };

  // ------------------------------------------------------- another device
  // An account plays on one device at a time. While another one plays
  // (Spotify's app, another Liquify, a browser), this page is only a remote
  // for it: its player bar says "Playing on <device>", and a play or a row
  // pressed here plays over there. Seen live (Dec 2026): the phone's Liquify
  // showed a song as playing while the PC's Liquify played it. Liquify is
  // the player on its own device, so a play or a start asked for here first
  // brings the playback here, the way a listener picks "This web browser"
  // in Spotify's device list. Pause, skip and seek still go wherever it
  // plays (that is what Liquify shows), and getting ready ahead of play
  // (`resume` with `prime`) leaves another device's playback alone.
  const remoteDevice = () => {
    for (const b of document.querySelectorAll('[data-testid="now-playing-bar"] button')) {
      const m = (b.textContent || "").trim().match(/^Playing on (.+)$/);
      if (m) return m[1];
    }
    return null;
  };
  const hereButton = () => {
    const row = [...document.querySelectorAll('[data-testid^="device-picker-row"]')].find((r) => /this web browser/i.test(r.textContent || ""));
    return row ? row.querySelector('[role="button"], button') : null;
  };
  let takingOver = null;
  R.takeOverFailedAt = 0;
  // After a failed attempt, starts go ahead (over there) for 20 s rather
  // than wait for a device list that isn't coming.
  const takeOverGaveUp = () => Date.now() - R.takeOverFailedAt < 20000;
  // Resolves true once the playback is here (or already was).
  const takeOver = () => {
    const from = remoteDevice();
    if (!from) return Promise.resolve(true);
    if (takingOver) return takingOver;
    takingOver = (async () => {
      const t0 = Date.now();
      // Asked directly (1.1 s, against 2-3.7 s through its device list).
      const h = (findPlayerApi() || {})._harmony;
      if (h && h.transfer) {
        const asked = await Promise.race([h.transfer("@local", { paused: false }).then(() => true, () => false), sleep(5000)]);
        if (asked && await waitFor(() => !remoteDevice(), 3000)) { send({ type: "took_over", from, ms: Date.now() - t0 }); return true; }
      }
      let b = hereButton();
      if (!b) {
        const open = $('button[aria-label="Connect to a device"]');
        if (open) open.click();
        b = await waitFor(hereButton, 3000);
      }
      if (!b) {
        R.takeOverFailedAt = Date.now();
        send({ type: "take_over_failed", from, why: "Spotify's device list didn't show this player" });
        return false;
      }
      b.click();
      const ok = !!(await waitFor(() => !remoteDevice(), 8000));
      if (!ok) R.takeOverFailedAt = Date.now();
      send(ok ? { type: "took_over", from, ms: Date.now() - t0 } : { type: "take_over_failed", from, why: "still playing over there after 8 s" });
      return ok;
    })().finally(() => { takingOver = null; });
    return takingOver;
  };
  R.remoteDevice = remoteDevice;

  R.act = (action, extra, here) => {
    // A start on its way: what's pressed is about the song shown, which isn't in yet.
    // (Paused before the page could even take it: it's off, below.)
    if (coming()) {
      if (action === "play") { asked.then = asked.then.filter((x) => x[0] !== "pause"); R.userPaused = false; return true; }
      if (action !== "pause" || !R.fastPending) asked.then.push([action, extra]);
      if (action !== "pause") return true;
    }
    if (sent && action !== "pause") sent.fresh = false;
    // Play brings the playback here first when another device has it.
    if (action === "play" && !here && remoteDevice() && !takeOverGaveUp()) {
      R.userPaused = false;
      R.pausedAt = 0;
      R.waitingPlay = null;
      takeOver().then(() => R.act("play", extra, true));
      return true;
    }
    if (action === "seekto" && !R.handlers.seekto && extra && typeof extra.seekTime === "number") {
      if (R.seekViaSlider(extra.seekTime)) return true;
    }
    // (Played before its pause was through, as when a slow phone gets both at once, Spotify's
    // player sounds on and calls itself paused from then on.)
    const pausedAt = R.pausedAt;
    if (action === "play" && Date.now() - (pausedAt || 0) < 100) {
      setTimeout(() => { if (R.userPaused && R.pausedAt === pausedAt) R.act("play", extra); }, 100);
      return true;
    }
    // Pause also cancels a start still on its way (the listener chose
    // something else before Spotify got to it), and with nothing playing
    // there is nothing to pause: not an error.
    if (action === "pause") {
      cancelPending();
      R.verify = null;   // a pause asked for is never undone
      R.resuming = null; R.seekOnStart = null;   // nor a resume on its way
      R.waitingPlay = null;   // nor a play waiting for Spotify's player
      R.userPaused = true;   // nor resumed by the ad blocker's recovery
      R.pausedAt = Date.now();
      if (!R.handlers.pause) return true;
    }
    if (action === "play" || action === "nexttrack" || action === "previoustrack") { R.userPaused = false; R.pausedAt = 0; }
    if (action === "nexttrack" || action === "previoustrack") R.seekOnStart = null;
    R.waitingPlay = null;   // any newer press replaces a play still waiting
    if ((action === "nexttrack" || action === "previoustrack") && step(action === "nexttrack")) return true;
    const h = R.handlers[action];
    // Spotify's player sets up its controls a few seconds after the page
    // loads (right after sign-in, or a start of the web player): a play
    // pressed before that waits for it instead of failing.
    if (!h && action === "play") return playWhenReady();
    if (!h) { send({ type: "error", message: `Spotify doesn't allow "${action}" right now.` }); return false; }
    // Spotify can ignore a play that comes just as its page finishes loading (seen
    // live on Android): if nothing plays 1.5 s later and no pause came meanwhile, once more.
    if (action === "play") {
      const asked = Date.now();
      setTimeout(() => {
        if (R.userPaused || (R.pausedAt || 0) > asked || playback() === "playing" || !R.handlers.play) return;
        try { R.handlers.play({ action: "play" }); send({ type: "play_again" }); } catch (e) {}
      }, 1500);
    }
    try { h(Object.assign({ action }, extra || {})); return true; }
    catch (e) { send({ type: "error", message: `${action} failed: ${e}` }); return false; }
  };

  // On to the next song, or back to the one before (never just to this one's start: Liquify
  // seeks for that). False: not through the interface.
  // (Spotify loses a press while the one before is still on its way: they're counted, and the
  // rest is made in one go.)
  let steps = 0, stepping = false;
  // (Its queue follows up to 2 s after the song: a skip before that goes on from the list that
  // played before.)
  const inQueue = () => { const s = apiState(), c = playerApi.getQueue().current; return !!c && !!s && !!s.item && c.uri === s.item.uri; };
  const walk = async () => {
    stepping = true;
    const moved = (was) => { const s = apiState(); return !!s && !!s.item && s.playbackId !== was; };
    const start = asked, mine = () => !asked || asked === start;   // (a song picked meanwhile ends it)
    for (let lost = 0; steps && lost < 2 && mine();) {
      R.hushed = true;   // (songs only passed on the way aren't heard)
      R.media.forEach(hush);
      await waitFor(inQueue, 4000);
      if (!steps || !mine()) break;
      const n = steps > 0 ? steps : -1, was = (apiState() || {}).playbackId;
      try {
        const q = n > 1 ? playerApi.getQueue() : null, to = q && q.queued.concat(q.nextUp)[n - 1];
        await (n < 0 ? playerApi._harmony.previousTrack(null) : playerApi.skipToNext(to ? { uri: to.uri, uid: to.uid } : undefined));
        if (await waitFor(() => moved(was), 2500)) { steps -= to ? n : Math.sign(n); lost = 0; if (!steps && mine()) heard(); } else lost++;
      } catch (e) {
        lost = 2;
        send({ type: "step_failed", on: n > 0, why: String((e && e.message) || e) });
      }
    }
    steps = 0;
    stepping = false;
    if (mine()) heard();
  };
  const step = (on) => {
    const s = apiState(), can = s && s.item && s.restrictions;
    if (can && playerApi._harmony && (stepping || !inQueue() || (on ? can.canSkipNext : can.canSkipPrevious) !== false)) {
      steps += on ? 1 : -1;
      if (!stepping) walk();
      return true;
    }
    // Its own Previous starts a song past its first seconds over: pressed twice then.
    if (!on && R.handlers.previoustrack && position() > 3) {
      try { R.handlers.previoustrack({ action: "previoustrack" }); } catch (e) {}
      setTimeout(() => { try { R.handlers.previoustrack({ action: "previoustrack" }); } catch (e) {} }, 250);
      return true;
    }
    return false;
  };

  // Spotify's own queue: `uri` at its end, or (`uid`: one that's in what comes next) on to it now.
  R.queue = async (uri, uid) => {
    const a = findPlayerApi();
    try {
      if (!a) throw new Error("not ready");
      await (uid ? a.skipToNext({ uri, uid }) : a.addToQueue([{ uri }]));
    } catch (e) {
      send({ type: "step_failed", why: String((e && e.message) || e) });
      send({ type: "notice", message: uid ? "Spotify didn't go on to that song. Try again in a moment." : "Spotify didn't add that song to its queue. Try again in a moment." });
    }
  };

  // Play once Spotify's player can (its media handler, or its own Play
  // button once that's enabled), for up to 15 s. A pause, another start
  // or another press meanwhile replaces it. After that it is an error that
  // says why: Spotify's protected-content notice, or nothing to play on.
  const playWhenReady = () => {
    const w = {};
    R.waitingPlay = w;
    const t0 = Date.now();
    send({ type: "play_waiting" });
    const tick = setInterval(() => {
      if (R.waitingPlay !== w) { clearInterval(tick); return; }
      if (playback() === "playing") { clearInterval(tick); R.waitingPlay = null; return; }
      const b = playButton();
      const button = !!b && !b.disabled && b.getAttribute("aria-disabled") !== "true" && /^play/i.test(b.getAttribute("aria-label") || "");
      if (R.handlers.play || (button && Date.now() - t0 > 1500)) {
        clearInterval(tick);
        R.waitingPlay = null;
        try { if (R.handlers.play) R.handlers.play({ action: "play" }); else b.click(); }
        catch (e) { send({ type: "error", message: `play failed: ${e}` }); return; }
        send({ type: "play_ready", waited_ms: Date.now() - t0, via: R.handlers.play ? "handler" : "button" });
        return;
      }
      if (Date.now() - t0 < 15000) return;
      clearInterval(tick);
      R.waitingPlay = null;
      const text = document.body ? document.body.innerText.slice(0, 4000) : "";
      const message = /protected content is not enabled|enable the Widevine/i.test(text)
        ? "Spotify's player can't play protected songs here: the Widevine module didn't load. Restart Liquify; if it stays, send a problem report."
        : "Spotify's player has nothing to play on yet. Pick a song or a list to start it.";
      send({ type: "error", message, code: "play_not_ready", button: !!b, label: b ? b.getAttribute("aria-label") : null });
    }, 100);
    return true;
  };

  // A song played alone is paused right before its end: Spotify would go on with a song of its
  // own choice, and its first notes were heard before Liquify's next one.
  let aloneTimer = null;
  R.endAlone = (el) => {
    const left = () => el.duration - el.currentTime;
    if (!R.alone || aloneTimer || el.paused || el.muted || !(el.duration > 10) || left() > 0.7 || !R.alone.includes(trackUri() || R.alone[0])) return;
    aloneTimer = setTimeout(() => {
      aloneTimer = null;
      if (!R.alone || el.paused || left() > 0.4) return;   // sought back, or another start
      R.act("pause");
      report();
    }, Math.max(0, left() * 1000 - 150));
  };

  // Open a page inside the single-page app (no reload; playback continues),
  // then start it: at row `index` (0-based) when given, else with the
  // page's play button. Survives a full reload via sessionStorage.
  // ---------------------------------------------------------------- the player's own interface
  // Spotify's page hands its player's interface (`playerAPI`) to its components through a
  // React provider. Asked directly, a list starts at its row in ~1.6 s (measured, Dec 2026):
  // no page to open, no row to wait for, scroll to and press (1.5-2.8 s, and the step that
  // failed now and then). Found once; null until the page has it (the old way then).
  let playerApi = null, lookedAt = -1e9;
  const findPlayerApi = () => {
    if (playerApi) return playerApi;
    // (A look goes through the whole page: often while it starts, then now and then.)
    if (performance.now() - lookedAt < (performance.now() < 30000 ? 200 : 5000)) return null;
    lookedAt = performance.now();
    try {
      const main = document.getElementById("main");
      if (!main) return null;
      const host = [main, ...main.children].find((n) => Object.keys(n).some((k) => k.startsWith("__reactContainer$")))
        || [...main.querySelectorAll("*")].find((n) => Object.keys(n).some((k) => k.startsWith("__reactContainer$") || k.startsWith("__reactFiber$")));
      if (!host) return null;
      const key = Object.keys(host).find((k) => k.startsWith("__reactContainer$") || k.startsWith("__reactFiber$"));
      const stack = [host[key]];
      for (let n = 0; stack.length && n < 40000; n++) {
        const f = stack.pop();
        if (!f) continue;
        const a = f.memoizedProps && f.memoizedProps.playerAPI;
        if (a && typeof a.play === "function" && typeof a.getState === "function") {
          try { a.getEvents().addListener("update", () => R.onUpdate && R.onUpdate()); } catch (e) {}
          return (playerApi = a);
        }
        if (f.child) stack.push(f.child);
        if (f.sibling) stack.push(f.sibling);
      }
    } catch (e) {}
    return null;
  };
  R.findPlayerApi = findPlayerApi;
  // What it says: {item, context, playbackId, shuffle, smartShuffle, repeat, restrictions, …}.
  const apiState = () => { try { return findPlayerApi().getState() || null; } catch (e) { return null; } };
  const contextOf = (path, a) => {
    const m = /^\/(playlist|album|artist|track)\/([A-Za-z0-9]{22})$/.exec(path);
    if (m) return "spotify:" + m[1] + ":" + m[2];
    if (path === "/collection/tracks") return a._likedSongsUri || null;
    return null;
  };
  // Lists the interface can start (a show or an episode goes the old way, and Liked Songs
  // too when the page doesn't say what it calls them).
  const startable = (path) => {
    const a = findPlayerApi();
    return a ? !!contextOf(path, a) : /^\/(playlist|album|artist|track)\/[A-Za-z0-9]{22}$/.test(path) || path === "/collection/tracks";
  };

  // ---------------------------------------------------------------- starts
  // One at a time. Spotify plays every start it's asked for, one after the other: with quick
  // picks the songs in between were heard, on a slow phone for seconds. So the newest pick waits
  // until the one before is in, and from a pick on nothing is heard until its song is.
  let asked = null, sent = null, startTimer = 0;
  const coming = () => !!asked && (!asked.landed || asked.then.length > 0);
  const heard = () => {
    R.hushed = false;
    for (const el of R.media) if (el.__liquifyHush) { el.__liquifyHush = false; el.muted = false; }
  };
  const endStart = () => { clearInterval(startTimer); startTimer = 0; asked = sent = null; heard(); };
  // It never came in: what played before isn't heard again in its place.
  const giveUp = (message) => {
    if (R.handlers.pause) try { R.handlers.pause({ action: "pause" }); } catch (e) {}
    endStart();
    send(message);
  };
  const sendStart = (s) => {
    const a = findPlayerApi(), h = a._harmony || {}, { playURI, playPages } = h, st = apiState();
    sent = s;
    const old = st && st.item && st.item.uri;
    Object.assign(s, { at: Date.now(), before: st && st.playbackId, old, fresh: !old || performance.now() < 30000, answer: undefined, landed: 0, offAt: 0 });
    const opts = s.skip ? { skipTo: s.skip } : {};
    if (s.seek > 0) opts.seekTo = Math.round(s.seek * 1000);
    const shuffle = s.shuffle || ("shuffle" in want ? (want.shuffle === "smart" ? "smart" : want.shuffle ? "on" : "off") : null);
    if (shuffle) {
      opts.shuffle = shuffle !== "off";
      opts.modes = { context_enhancement: shuffle === "smart" ? "RECOMMENDATION" : "NONE" };
      delete want.shuffle;
    }
    // The page asks without naming a device, so a start plays wherever the account last did, and
    // throws away what Spotify answers. Here it's always this player: brought over first, the
    // other device's song played here until the picked one came (seen live, 0.6 s to seconds).
    let answer;
    const here = (f) => function (what, device, o) { return (answer = f.call(this, what, device || "@local", o)); };
    if (playURI) { h.playURI = here(playURI); h.playPages = here(playPages); }
    try { a.play(s.list ? { uri: s.ctx, pages: [{ items: s.list.map((uri) => ({ type: "track", uri })) }] } : { uri: s.ctx }, {}, opts).catch(() => {}); }
    catch (e) { answer = Promise.reject(e); }
    finally { if (playURI) { delete h.playURI; delete h.playPages; if (h.playURI !== playURI) Object.assign(h, { playURI, playPages }); } }
    Promise.resolve(answer).then((v) => { s.answer = v !== false; }, (e) => { s.answer = false; s.why = String((e && e.message) || e); });
    if (!startTimer) startTimer = setInterval(followStart, 40);
  };
  // Whether Spotify can be reached at all.
  const reachable = () => fetch("/robots.txt", { method: "HEAD", cache: "no-store", signal: AbortSignal.timeout(4000) }).then(() => true, () => false);
  const followStart = () => {
    const s = sent, st = apiState(), item = st && st.item, t = Date.now();
    const isIn = !!item && st.playbackId !== s.before;
    // (An ad before it is Spotify's start too: it plays as Spotify has it.)
    const isIt = !!item && (item.type === "ad" || /^spotify:ad:/.test(item.uri) || !s.uris.length || s.uris.includes(item.uri) || s.uris.includes((item.metadata || {}).requested_uri));
    if (!s.landed) {
      const over = t - s.at > 12000;   // (Spotify's own "no answer" comes after 8 s.)
      if (asked !== s) { if (isIn || s.answer !== undefined || over) sendStart(asked); return; }
      if (s.answer === false) return refused(s);
      // (Said early: Liquify would start this player afresh after 11 s.)
      if (t - s.at > 3000 && !s.asking) {
        s.asking = true;
        reachable().then((there) => { if (!there && sent === s && !s.landed) send({ type: "waiting" }); });
      }
      if (!(isIn && (isIt || s.answer))) { if (over) giveUp({ type: "start_lost" }); return; }   // (Liquify's own watch goes on from there)
      // (A page that has just loaded shows its last song first.)
      if (!isIt && s.fresh && t - (s.offAt = s.offAt || t) < 1500) return;
      // Another song in that row (the list changed since): the song itself then.
      if (!isIt && s.skip && s.skip.index !== undefined) {
        s.skip = { uri: s.uris[0] };
        send({ type: "other_song", index: s.index });
        return sendStart(s);
      }
      s.landed = t;
      s.offAt = 0;
      s.hearAt = t;
      send({ type: "started", index: s.index, fast: true, ms: t - s.first });
    }
    // What was pressed meanwhile (pause, next, a seek), once it can only mean this song.
    if (s.then.length && ((inQueue() && (isIt || !s.fresh)) || t - s.landed > 4000)) {
      const then = s.then;
      s.then = [];
      s.hearAt = t + 400;
      for (const [action, extra] of then) R.act(action, extra);
    }
    // (Paused meanwhile: Spotify can still play a moment of it first.)
    if (R.hushed && !s.then.length && !stepping && t >= s.hearAt && !(R.userPaused && t - s.landed < 12000)) heard();
    // A page that has just loaded can put its last song back over it. (For a moment it always
    // does, on its way.)
    s.offAt = s.fresh && !isIt && !s.again && (!s.old || (item && item.uri === s.old)) ? s.offAt || t : 0;
    if (s.offAt && t - s.offAt > 500) {
      s.again = true;
      send({ type: "put_back" });
      R.hushed = true;
      R.media.forEach(hush);
      return sendStart(s);
    }
    if (!R.hushed && t - s.landed > (s.fresh ? 8000 : 0)) endStart();
  };
  // Spotify said no: that row by its song, then the song on its own, then all of it once more.
  const refused = async (s) => {
    send({ type: "refused", why: s.why || null, path: s.path, skip: s.skip || null });
    const uri = s.uris[0];
    s.answer = undefined;
    // Without a connection it says no as well: it's asked again once that's back.
    for (let away = false; ; await sleep(2000)) {
      s.at = Date.now();
      const there = await reachable();
      if (sent !== s) return;
      if (asked !== s && (there || away)) return sendStart(asked);
      if (there && !away) break;
      if (there) return sendStart(s);
      if (Date.now() - s.first > 90000) return giveUp({ type: "error", message: "Spotify can't be reached. Check the connection and try again." });
      if (!away) send({ type: "waiting" });
      away = true;
    }
    if (s.why && !s.waited) { s.waited = true; await sleep(1000); if (sent === s) sendStart(asked); return; }
    if (uri && s.skip && s.skip.index !== undefined) s.skip = { uri };
    else if (uri && s.ctx !== uri) { s.ctx = uri; s.skip = s.list = null; }
    else return giveUp(uri ? { type: "unavailable", uri } : { type: "error", message: "Spotify didn't start that. Try again in a moment." });
    sendStart(s);
  };
  // The start goes now, once the one before is in, or once the page is ready for one.
  const begin = (s) => {
    asked = s;
    R.hushed = true;
    R.media.forEach(hush);
    const a = findPlayerApi();
    // (Its own connection holds a start back until it's up; without that, the page's session
    // has to be in first.)
    if (!a || !(a._harmony || settled())) { R.fastPending = s; kick(); return; }
    R.fastPending = null;
    s.ctx = s.list ? "spotify:internal:harmony-play-tracks" : contextOf(s.path, a);   // (the name its own page gives such a list)
    // A row by its place (the same song twice stays apart); Liked Songs by the song (its order
    // is Spotify's to keep), and one gone back to (Liquify counts only the songs that play here).
    // (With another device playing nothing of this page's can be heard before the song asked for,
    // and its state here lags a second behind: heard at once, so by the song too.)
    const away = !!remoteDevice() && !sent && !!s.uris[0];
    const byRow = !away && !s.seek && (s.list || !/^\/track\//.test(s.path)) && s.path !== "/collection/tracks" && s.index !== null;
    if (away) heard();
    s.skip = byRow ? { index: s.index } : s.uris[0] && s.ctx !== s.uris[0] ? { uri: s.uris[0] } : null;
    R.pending = null;
    try { sessionStorage.removeItem("liquify.pending"); } catch (e) {}
    R.fastLast = { key: s.key, t: Date.now() };
    if (sent && !sent.landed) return;
    watchStart(now());
    R.verify.uris = s.uris;
    sendStart(s);
  };

  // `alone`: Liquify plays what comes after this song, not Spotify (see `endAlone`); left out,
  // it's the same start once more.
  // `shuffle`: "on", "off", "smart", or none (as Spotify last had it for that list). `seek`: where
  // in the song (s). `list`: the songs around it, for a list Spotify has no name for (`index`: its
  // place there); without the interface only the song itself plays.
  R.openAndPlay = (path, play, index, uri, linked, alone, shuffle, seek, list) => {
    if (play && alone !== undefined) R.alone = alone ? [uri || "spotify:track:" + path.slice("/track/".length)].concat(linked || []) : null;
    // A page opened ahead of time (Liquify shows that list, so a click in
    // it starts at once) never replaces a start or a search under way.
    if (!play && ((R.pending && R.pending.play) || R.searching)) return;
    // Starts go to the player's interface: a page opened ahead is no use then.
    if (!play && findPlayerApi()) return;
    const key = path + "#" + index + "#" + uri;
    // (Asked again while it's still on its way: Spotify is slow, that's all.)
    if (play && coming() && asked.key === key && !asked.then.length) return;
    // The same start asked again within seconds: the quick way didn't take, so the old one.
    const last = R.fastLast;
    const again = !!last && last.key === key && Date.now() - last.t > 1500 && Date.now() - last.t < 15000;
    if (play && !again && !R.slowStart && startable(path) && (findPlayerApi() || location.hostname === "open.spotify.com") && (!remoteDevice() || !findPlayerApi() || findPlayerApi()._harmony)) {
      R.userPaused = false;
      R.pausedAt = 0;
      R.waitingPlay = null;
      R.resuming = null;
      R.seekOnStart = null;
      const song = uri || (/^\/track\//.test(path) ? "spotify:track:" + path.slice("/track/".length) : null);
      begin({ key, path, index: Number.isInteger(index) ? index : null, uris: song ? [song].concat(linked || []) : [], shuffle: shuffle || null, seek: seek || 0, then: [], first: Date.now(), linked, uri, list: list || null });
      return;
    }
    if (play && asked) endStart();
    if (play && shuffle) { want.shuffle = shuffle === "smart" ? "smart" : shuffle === "on"; setTimeout(applyControls); }
    if (play && seek > 3) R.seekOnStart = { title: null, uri: uri || null, pos: seek, t: Date.now() };
    if (play) {
      R.userPaused = false;
      R.pausedAt = 0;
      R.waitingPlay = null;   // a start replaces a play still waiting
      R.resuming = null;
      if (R.seekOnStart && R.seekOnStart.uri !== (uri || null)) R.seekOnStart = null;
    }
    // What the page shows now, to tell the new page from the old one: the
    // router changes the address at once, the page a moment later.
    // `linked`: the IDs Spotify shows the song under where it's relinked
    // (not available here, another version is): the same song.
    const pending = { path, play, index: Number.isInteger(index) && !list ? index : null, uri: uri || null, linked: Array.isArray(linked) ? linked : [], t: Date.now(), snap: location.pathname === path ? null : pageSnap() };
    try { sessionStorage.setItem("liquify.pending", JSON.stringify(pending)); } catch (e) {}
    R.pending = pending;
    go(path);
    kick();
  };
  // Only the newest navigation may fall back to a full page load: a stale
  // fallback (e.g. the rest after a start, overtaken by the next start)
  // reloaded Spotify's whole player onto the old path, cutting playback.
  let navSeq = 0;
  const go = (path) => {
    if (location.pathname === path) return;
    const seq = ++navSeq;
    history.pushState({}, "", path);
    window.dispatchEvent(new PopStateEvent("popstate", { state: {} }));
    setTimeout(() => {   // router didn't pick it up: do a normal navigation
      if (seq === navSeq && location.pathname !== path) location.assign("https://open.spotify.com" + path);
    }, 2500);
  };

  // While music plays nothing needs to be on the (hidden) page: leave the
  // album/playlist view for a page without artwork or long lists, so
  // Chromium can release that memory. Playback is unaffected.
  R.rest = () => { if (!R.pending && !R.searching && !R.resuming) go("/preferences"); };

  // While a start waits for its page or row, look every 60 ms rather than
  // at the next 500 ms report: the click lands as soon as the row exists,
  // and a far row is scrolled to in a few frames instead of seconds.
  let fast = null;
  const kick = () => {
    if (fast) return;
    fast = setInterval(() => {
      tryPending();
      let stored = null;
      try { stored = sessionStorage.getItem("liquify.pending"); } catch (e) {}
      if (!R.pending && !stored && !R.fastPending) { clearInterval(fast); fast = null; }
    }, 60);
  };

  // Bring row `index` into the virtual list (it renders ~a screenful of
  // rows around the scroll position) and press its play button.
  // The page's own track list: not the sidebar's library list (a grid
  // too), and not the "Recommended based on what's in this playlist" list
  // under a playlist (a grid of track rows numbered from 1 again).
  const listGrid = () => $('main [data-testid="playlist-tracklist"]')
    || [...document.querySelectorAll('main [role="grid"]')].find((g) => !/^recommended/i.test(g.getAttribute("aria-label") || "")) || null;
  const trackRows = () => { const g = listGrid(); return g ? [...g.querySelectorAll('[data-testid="tracklist-row"]')] : []; };
  const rowIndex = (row) => Number((row.closest("[aria-rowindex]") || {}).getAttribute?.("aria-rowindex"));
  const rowFor = (index) => trackRows().find((r) => rowIndex(r) === index + 2) || null;
  const rowUri = (row) => idOf(($('[data-testid="internal-track-link"]', row) || {}).getAttribute?.("href"), "track");
  const scroller = (el) => {
    for (let e = el; e; e = e.parentElement) {
      if (e.scrollHeight > e.clientHeight + 50 && /auto|scroll/.test(getComputedStyle(e).overflowY)) return e;
    }
    return null;
  };
  // The list page's own play button (never one on a card further down).
  const headerPlay = () => {
    const bar = $('main [data-testid="action-bar-row"]');
    const b = bar && bar.querySelector('[data-testid="play-button"]');
    return b || [...document.querySelectorAll('main [data-testid="play-button"]')].find((x) => !x.closest('[data-encore-id="card"]')) || null;
  };
  // What identifies the page shown: its title and its list's name. The
  // address changes at once, the page a few frames later: until then the
  // old page's rows and play button are still there (seen live: a click
  // in that moment started or paused the previous list).
  const pageSnap = () => ({
    title: ((($('main [data-testid="entityTitle"]') || $("main h1")) || {}).textContent || "").trim(),
    grid: ((listGrid() || { getAttribute: () => "" }).getAttribute("aria-label") || "").trim(),
  });
  const pageFresh = (p) => {
    if (!p.snap || performance.timeOrigin > p.t) return true;   // no old page, or loaded since
    const n = pageSnap();
    if ((n.title || n.grid) && (n.title !== p.snap.title || n.grid !== p.snap.grid)) return true;
    // Nothing named on either page, or two lists of the same name: after a
    // moment (long enough for a slow page to have replaced a named one).
    return Date.now() - p.t > (p.snap.title || p.snap.grid ? 5000 : 600);
  };
  const playRow = (p) => {
    const row = rowFor(p.index);
    if (row) {
      const at = rowUri(row);
      const same = (u) => u === p.uri || (p.linked || []).includes(u);
      if (p.uri && at && !same(at)) {
        // Spotify's list differs from Liquify's copy (changed in another
        // app, say): the clicked song where it is now, else after a
        // moment the song at that position, said once.
        const match = trackRows().find((r) => same(rowUri(r)));
        if (!match && Date.now() - (p.mismatchAt || (p.mismatchAt = Date.now())) < 3000) return false;
        const r = clickPlay(match || row);
        if (r) send({ type: "notice", message: match ? "The playlist changed in Spotify; playing that song where it is now." : "The playlist changed in Spotify; playing the song at that position." });
        return r;
      }
      return clickPlay(row);
    }
    // Not rendered yet: scroll the list towards it (Spotify renders the
    // rows around the scroll position and loads more as it scrolls).
    const rows = trackRows();
    if (!rows.length) return false;
    const sc = scroller(rows[0]);
    if (!sc) return false;
    const first = Math.min(...rows.map(rowIndex).filter((n) => n >= 2));
    // The fast loop runs faster than the list renders: one scroll per
    // render (or 250 ms), else each look would add the same distance again.
    if (p.scrolled && p.scrolled.first === first && Date.now() - p.scrolled.at < 250) return false;
    const h = rows[0].getBoundingClientRect().height || 56;
    sc.scrollTop = Math.max(0, sc.scrollTop + (p.index + 2 - first) * h - sc.clientHeight / 3);
    p.scrolled = { first, at: Date.now() };
    return false;
  };
  // true = pressed; "already" = that row is the one playing (a press
  // would pause it); false = no button yet.
  const clickPlay = (row) => {
    const b = row.querySelector('[aria-colindex="1"] button');
    if (!b) return false;
    if (/^pause/i.test(b.getAttribute("aria-label") || "")) return "already";
    R.clickedTitle = (($('[data-testid="internal-track-link"]', row) || {}).textContent || "").trim();
    b.click();
    return true;
  };

  // A page that has just loaded restores Spotify's last session (that song,
  // where it was) a moment after its controls appear. A start pressed
  // before that was undone by it (seen live: a row started 5.6 s after
  // launch, the restore 2 s later put the previous song back and played
  // that). So starts wait until the restored song is in: the player's own
  // interface says so (a start right after is kept, 8 of 8 tries), else the
  // page's media session does (then 0.6 s more). Or the controls have been
  // up 4 s without one: nothing to restore. (On a slow network that song
  // can take past 8 s, and a start just before it was lost.)
  let handlersAt = 0, restoredAt = 0, isSettled = false;
  const settled = () => {
    if (isSettled) return true;
    if (R.handlers.play && !handlersAt) handlersAt = Date.now();
    if (ms && ms.metadata && ms.metadata.title && !restoredAt) restoredAt = Date.now();
    let item = null;
    try { item = findPlayerApi().getState().item; } catch (e) {}
    isSettled = !!item || (restoredAt && Date.now() - restoredAt > 600) || (handlersAt ? Date.now() - handlersAt > 4000 : performance.now() > 8000);
    return isSettled;
  };
  R.settled = settled;

  const tryPending = () => {
    const f = R.fastPending;
    if (f) {
      if (findPlayerApi() && startable(f.path)) return begin(f);
      if (Date.now() - f.first < 8000 && startable(f.path)) return;
      // Past 8 s without the interface: the old way.
      R.fastPending = null;
      endStart();
      R.slowStart = true;
      try { R.openAndPlay(f.path, true, f.index, f.uri, f.linked, undefined, f.shuffle, f.seek, f.list); } finally { R.slowStart = false; }
      return;
    }
    let p = R.pending;
    if (!p) {
      // A start that survived a full page load (kept, so its scroll state lasts).
      try { p = JSON.parse(sessionStorage.getItem("liquify.pending") || "null"); } catch (e) {}
      if (p) R.pending = p;
    }
    if (!p) return;
    const done = () => { R.pending = null; try { sessionStorage.removeItem("liquify.pending"); } catch (e) {} };
    if (Date.now() - p.t > 12000) {
      done();
      if (p.play) send({ type: "error", message: "Spotify didn't start that in time. Try again." });
      return;
    }
    if (location.pathname !== p.path) return;
    if (!p.play) { done(); return; }
    if (!pageFresh(p)) return;
    if (!settled()) return;
    // Another device has the playback: it comes here first (a click now
    // would start the song over there).
    if (remoteDevice() && !takeOverGaveUp()) { takeOver(); return; }
    // What was loaded before the click (a click can change it at once).
    const before = now();
    if (p.index != null) {
      const r = playRow(p);
      if (r) {
        done();
        if (r === true) watchStart(before, { p, title: R.clickedTitle });
        send({ type: "started", index: p.index, already: r === "already" });
      }
      return;
    }
    // A song's own page: Spotify loads that song by itself ~1 s after the page opens
    // (paused). Play pressed before that started the song (or the one loaded before)
    // and then Spotify's own load put it back to 0:00 (seen on the phone, Dec 2026: a
    // jump half a second in, every time). So the press waits for that load (2.5 s at most: seen at up to 2.25 s; Spotify then mostly starts the song itself).
    if (/^\/track\//.test(p.path) && !(R.srcAt > p.t) && Date.now() - p.t < 2500) return;
    const btn = headerPlay();
    if (!btn || btn.disabled) return;
    done();
    // This list is the one playing: its button would pause it.
    if (/^pause/i.test(btn.getAttribute("aria-label") || "")) { send({ type: "started", already: true }); return; }
    btn.click();
    watchStart(before);
    send({ type: "started" });
  };

  // Spotify's player can undo a start while it settles it with Spotify's
  // servers: seen live after a track page's play button, playing at 0:00,
  // then paused at 0:00 half a second later (sometimes it then restarts,
  // sometimes it stays paused). Within 6 s of a start, once the *new*
  // track is in (another title, or the position back near 0:00), a pause
  // of it in its first seconds that Liquify didn't ask for (R.act("pause")
  // clears the watch) gets one press of the player's own play handler,
  // which only ever plays the loaded song. Before the new track shows,
  // nothing is pressed: a slow start would otherwise resume the old song.
  const position = () => { const b = barPosition(); return b ? b.position : R.pos ? R.pos.position : null; };
  const now = () => ({ title: ms && ms.metadata ? ms.metadata.title : null, pos: position() });
  const watchStart = (before, again) => { R.verify = { at: Date.now(), before, started: null, startedAt: 0, rewound: false, retried: false, again: again || null, pressedAgain: false }; };
  const norm = (t) => (t || "").toLowerCase().replace(/\s+/g, " ").trim();
  const checkStart = (pb) => {
    const v = R.verify;
    if (!v) return;
    if (Date.now() - v.at > 6000) { R.verify = null; return; }
    const n = now();
    if (!v.started) {
      // Not in the click's own report: the page hasn't acted on it yet.
      if (Date.now() - v.at < 400) return;
      // The new song is in (playing or not): another title, or the
      // position back near 0:00. From then on, play can only mean it;
      // what it does next is judged from the following report.
      const fresh = n.title !== v.before.title || (v.before.pos != null && v.before.pos > 2 && n.pos != null && n.pos < 2);
      if (n.title && fresh) { v.started = n.title; v.startedAt = Date.now(); return; }
      // The song asked for was the one Spotify had loaded (restored where it was left):
      // pressing it plays on from there. A song picked starts at its beginning.
      const asked = v.again && v.again.title ? v.again.title : (/^\/track\//.test(location.pathname) ? pageSnap().title : "");
      if (n.title && asked && norm(n.title) === norm(asked) && pb === "playing" && n.pos != null && n.pos > 3 && Date.now() - v.at > 800 && !v.rewound) {
        v.rewound = true;
        v.started = n.title;
        v.startedAt = Date.now();
        R.act("seekto", { seekTime: 0 });
        send({ type: "rewound" });
        return;
      }
      // Nothing happened at all: Spotify ignored the press (seen live now
      // and then, just after it restored its last session). One more press
      // of that row after 4.5 s, and only when the song asked for isn't the
      // one loaded: a loaded song resumes slowly then (4-5 s), and a second
      // press of its row could pause it.
      const a = v.again;
      if (a && !v.pressedAgain && Date.now() - v.at > 4500 && pb !== "playing" && a.title && n.title && norm(n.title) !== norm(a.title)) {
        v.pressedAgain = true;
        send({ type: "pressed_again", index: a.p.index });   // (liquify-player shows the page meanwhile)
        R.openAndPlay(a.p.path, true, a.p.index, a.p.uri, a.p.linked);
      }
      return;
    }
    // (Its last song, put back over the start: that isn't to be played.)
    const st = apiState();
    if (v.uris && v.uris.length && st && st.item && !v.uris.includes(st.item.uri) && !v.uris.includes((st.item.metadata || {}).requested_uri)) return;
    if (pb !== "paused" || v.retried || n.title !== v.started || (n.pos != null && n.pos >= 3)) return;
    v.retried = true;
    if (R.handlers.play) { try { R.handlers.play({ action: "play" }); } catch (e) {} }
    else {
      const b = playButton();
      if (b && !/^pause/i.test(b.getAttribute("aria-label") || "")) b.click();
    }
    send({ type: "resumed" });
  };

  // ---------------------------------------------------------------- resume
  // Liquify stops this player after a while without playback (its memory
  // goes back to the system) and starts it again when play is pressed. `w`
  // is the song Liquify shows: {title, pos (s), path, index, uri, linked}.
  // Spotify's page restores its last session by itself a moment after it
  // loads (that song, paused where it was): when it's the song, it is
  // sought to where Liquify was and played with the player's own play
  // handler; otherwise the song starts in its list as a click would, and
  // is sought once it plays.
  // `prime` (someone is at Liquify, nothing pressed yet): only get ready.
  // The restored song is sought to where Liquify was while paused, which
  // has Spotify load its audio, so play then starts at once (measured
  // live: 0.3 s, against ~4 s for a song that wasn't loaded). Reports
  // `primed` with whether Spotify restored that song.
  R.resume = (w, prime) => {
    if (!prime) R.userPaused = false;
    if (!prime) R.waitingPlay = null;
    R.resuming = w;
    const t0 = Date.now();
    let readyAt = 0;
    const tick = setInterval(() => {
      if (R.resuming !== w) { clearInterval(tick); return; }   // paused, or another start
      const b = playButton();
      const ready = !!(R.handlers.play && b && !b.disabled);
      if (ready && !readyAt) readyAt = Date.now();
      // Another device plays: getting ready never seeks its song; a play
      // brings the playback here first.
      const remote = remoteDevice();
      if (remote && prime) {
        clearInterval(tick);
        R.resuming = null;
        send({ type: "primed", same: null, title: null, remote });
        return;
      }
      const seek = w.pos > 1 ? w.pos : 0;
      const start = () => R.openAndPlay(w.path, true, Number.isInteger(w.index) ? w.index : null, w.uri || null, w.linked || [], undefined, w.shuffle || null, seek, w.list);
      const title = ms && ms.metadata ? ms.metadata.title : null;
      const same = !!title && norm(title) === norm(w.title);
      // Asked for directly, whatever the account plays elsewhere, and without waiting for the
      // song Spotify restores (about a second sooner), unless that's in already.
      if (!prime && w.path && (remote || !same) && startable(w.path) && findPlayerApi()) { clearInterval(tick); R.resuming = null; start(); return; }
      if (remote && !takeOverGaveUp()) { takeOver(); return; }
      // The device bar comes with the player's controls, not always in the
      // same report: getting ready waits a moment more for it.
      if (prime && ready && Date.now() - readyAt < 1500) return;
      // The player (up to 15 s), then the song it restores (up to 4 s more).
      if (!ready && Date.now() - t0 < 15000) return;
      if (ready && !same && !title && Date.now() - readyAt < 4000) return;
      clearInterval(tick);
      R.resuming = null;
      if (prime) {
        // (Always a seek, also to where it already is: that's what loads it.)
        if (same) R.act("seekto", { seekTime: Math.max(0, w.pos || 0) });
        send({ type: "primed", same: ready ? same : null, title: title || null });
        return;
      }
      if (ready && (same || !w.path)) {
        if (playback() === "playing") { send({ type: "started", resumed: true, already: true }); return; }
        const p = position();
        if (same && w.pos > 1 && (p == null || Math.abs(p - w.pos) > 2)) R.act("seekto", { seekTime: w.pos });
        R.act("play");
        send({ type: "started", resumed: true });
        return;
      }
      if (!w.path) { send({ type: "error", message: "Spotify's player didn't come back in time. Try again." }); return; }
      start();
    }, 100);
  };
  // A pause pressed while Spotify was still getting a song ready (its first
  // play after loading takes seconds): the play it had been asked for
  // arrived after it (seen live: paused at 3.4 s, playing at 7 s), so the
  // song started anyway. Within 12 s of the pause, that play is paused
  // again (a press of Spotify's own pause, at most once a second).
  const latePlay = (pb) => {
    if (pb !== "playing" || !R.userPaused || !R.pausedAt) return;
    if (Date.now() - R.pausedAt > 12000) { R.pausedAt = 0; return; }
    if (Date.now() - (R.latePausedAt || 0) < 1000 || !R.handlers.pause) return;
    R.latePausedAt = Date.now();
    try { R.handlers.pause({ action: "pause" }); } catch (e) {}
    send({ type: "late_play_paused" });
  };
  // The song a resume started in its list: once it plays, on to where it was.
  const seekOnStart = (pb) => {
    const k = R.seekOnStart;
    if (!k) return;
    if (Date.now() - k.t > 30000) { R.seekOnStart = null; return; }
    const t = ms && ms.metadata ? ms.metadata.title : null;
    if (pb !== "playing" || !t || (k.title && norm(t) !== norm(k.title))) return;
    R.seekOnStart = null;
    R.act("seekto", { seekTime: k.pos });
  };

  // ------------------------------------------------------- shuffle, repeat
  // Read and set through the player's interface: 0.5 to 0.9 s, at any time. Its buttons are gone
  // or still loading for a moment at every start, which Liquify showed as "Spotify doesn't allow
  // shuffle right now". They're for a page without the interface.
  // Spotify's cookie notice (OneTrust) lies over the player's buttons and
  // swallows their presses, scripted ones included (seen live on the phone,
  // Dec 2026: shuffle presses did nothing until it was gone). Nobody sees
  // this page: the notice is hidden, as if closed (nothing is accepted).
  const hideNotice = () => {
    if (document.getElementById("liquify-notice")) return;
    const st = document.createElement("style");
    st.id = "liquify-notice";
    st.textContent = "#onetrust-consent-sdk{display:none!important}";
    (document.head || document.documentElement).appendChild(st);
  };
  if (document.documentElement) hideNotice(); else document.addEventListener("DOMContentLoaded", hideNotice);
  const REPEATS = ["off", "all", "one"];
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const control = (id) => $('[data-testid="' + id + '"]');
  // Logged in, the shuffle button has no test id and names the list
  // ("Enable Shuffle for Liked Songs"). Its label says what the next press
  // does (live, Dec 2026): "Enable Shuffle" = off; "Enable Smart Shuffle" =
  // shuffle on, where the list offers Smart Shuffle; "Disable Smart Shuffle"
  // = Smart Shuffle on; "Disable Shuffle" = shuffle on where it doesn't (also
  // for a moment while a list loads).
  const shuffleButton = () => control("control-button-shuffle")
    || [...document.querySelectorAll('[data-testid="player-controls"] button, footer button')].find((b) => /shuffle/i.test(b.getAttribute("aria-label") || ""));
  const shuffleState = () => {
    const s = apiState();
    if (s && s.item && typeof s.shuffle === "boolean") return s.shuffle ? (s.smartShuffle ? "smart" : "on") : "off";
    const b = shuffleButton();
    if (!b) return null;
    const l = (b.getAttribute("aria-label") || "").toLowerCase();
    if (/^enable smart shuffle/.test(l)) return "on";
    if (/^disable/.test(l)) return /smart/.test(l) ? "smart" : "on";
    if (/^enable shuffle/.test(l)) return "off";
    return b.getAttribute("aria-checked") === "true" ? "on" : "off";
  };
  // Whether the list playing allows Smart Shuffle: known while shuffle is
  // on (the button then offers it, or offers to turn shuffle off).
  const smartOk = () => {
    const b = shuffleButton();
    const l = ((b && b.getAttribute("aria-label")) || "").toLowerCase();
    if (/smart shuffle/.test(l)) return true;
    if (/^disable shuffle/.test(l)) return false;
    return null;
  };
  const repeatState = () => {
    const s = apiState();
    if (s && s.item && s.repeat in REPEATS) return REPEATS[s.repeat];
    if (findPlayerApi()) return null;   // (nothing loaded: the button says "one" then)
    const b = control("control-button-repeat");
    if (!b) return null;
    const l = (b.getAttribute("aria-label") || "").toLowerCase();
    const c = b.getAttribute("aria-checked");
    if (/^disable repeat/.test(l) || c === "mixed") return "one";
    if (/repeat one/.test(l) || c === "true") return "all";
    return "off";
  };
  // What was asked for and isn't confirmed yet: {shuffle: false | true | "smart", repeat}.
  const want = {};
  let applying = false;
  // Shuffle by its keyboard shortcut (Alt+S in the web player): it goes
  // straight between off and shuffle, and from Smart Shuffle to off. The
  // button instead cycles through Smart Shuffle.
  const shortcut = (key, code, keyCode) => () => {
    const a = document.activeElement;
    if (a && a !== document.body && a.blur) a.blur();   // shortcuts don't work while typing
    for (const t of ["keydown", "keyup"]) {
      document.body.dispatchEvent(new KeyboardEvent(t, { key, code, keyCode, which: keyCode, altKey: true, bubbles: true, cancelable: true, composed: true }));
    }
  };
  const CONTROLS = {
    shuffle: { key: shortcut("s", "KeyS", 83), find: () => shuffleButton(), read: () => shuffleState(), done: (st, w) => (w === "smart" ? st === "smart" : w ? st === "on" : st === "off"), allowed: (r) => r.canToggleShuffle },
    repeat: { find: () => control("control-button-repeat"), read: () => repeatState(), done: (st, w) => st === w, allowed: (r) => r.canToggleRepeatContext || r.canToggleRepeatTrack },
  };
  // Through the interface: true when Spotify was asked.
  const setThere = async (what, w) => {
    const a = findPlayerApi(), s = apiState(), h = a && a._harmony;
    if (!s || !s.item) return false;
    if (what === "repeat") await a.setRepeat(REPEATS.indexOf(w));
    else if (h && h.setShuffleMode) await h.setShuffleMode(w === "smart" ? 2 : w ? 1 : 0, null, { contextURI: s.context.uri });
    else return false;
    return true;
  };
  // One press of the button, or its shortcut, until its label has changed and held still for a
  // second. (The label flips at once and Spotify's player follows ~0.7 s later: a second press in
  // between went one mode too far.)
  const press1 = async (what, w) => {
    const c = CONTROLS[what], b = c.find();
    if (!b || b.disabled || b.getAttribute("aria-disabled") === "true") return;
    const label = () => { const x = c.find(); return x ? (x.getAttribute("aria-label") || "") + "|" + (x.getAttribute("aria-checked") || "") : ""; };
    const before = label();
    let moved = false;
    // (The shortcut only turns plain shuffle on and off: on to Smart Shuffle takes the button.)
    if (c.key && !c.keyFailed && !(w === "smart" && c.read() === "on")) {
      c.key();
      moved = !!(await waitFor(() => label() !== before, 1500));
      if (!moved) c.keyFailed = true;   // the button from now on
    }
    if (!moved) { b.click(); await waitFor(() => label() !== before, 2500); }
    let seen = label(), since = Date.now();
    await waitFor(() => { const l = label(); if (l !== seen) { seen = l; since = Date.now(); } return Date.now() - since >= 1000; }, 4000);
  };
  const isLoaded = () => { const s = apiState(); return s ? !!s.item : !!(ms && ms.metadata && ms.metadata.title); };
  // The latest wish for each is applied until it holds: a refusal of the moment is tried again
  // quietly. With nothing loaded it waits for the next start, which takes it along.
  const applyControls = async () => {
    if (applying) return;
    applying = true;
    try {
      // Spotify keeps shuffle per list, so a list on its way has to be in first.
      await waitFor(() => !coming() && !R.pending && !(R.verify && !R.verify.started), 10000);
      for (const what of ["shuffle", "repeat"]) {
        const c = CONTROLS[what];
        for (let go = 0; what in want && isLoaded(); go++) {
          const w = want[what], from = c.read();
          if (c.done(from, w)) {
            // (Spotify can take a change back a moment later.)
            if (go && await waitFor(() => want[what] !== w || !c.done(c.read(), w), 1200)) continue;
            if (want[what] === w) delete want[what];
            continue;
          }
          const r = (apiState() || {}).restrictions, never = !!r && c.allowed(r) === false;
          let radio = false;
          if (never) try { radio = findPlayerApi().getQueue().current.provider === "autoplay"; } catch (e) {}
          if (go >= (radio ? 0 : never ? 1 : 6)) {
            delete want[what];
            send({ type: "notice", message: radio && what === "shuffle" ? "Spotify picks the songs now, so there's nothing to shuffle." : never ? `Spotify doesn't allow ${what} for what's playing.` : `Spotify didn't change ${what}. Try again in a moment.` });
            break;
          }
          let there = false, why = null;
          if (go < 4) try { there = await setThere(what, w); } catch (e) { there = true; why = String((e && e.message) || e); }
          if (!there) await press1(what, w);
          const ok = !!(await waitFor(() => want[what] !== w || c.done(c.read(), w), there && !why ? 2500 : 300));   // (a press has been waited for)
          send({ type: "control", what, from, want: w, now: c.read(), go, why });
          // Smart Shuffle isn't there for every list: plain shuffle then.
          if (!ok && w === "smart" && go > 0 && c.read() === "on") {
            want.shuffle = true;
            send({ type: "notice", message: "Smart Shuffle isn't available for this list, so it's shuffled instead." });
          } else if (!ok) await sleep(400 * (go + 1));
        }
      }
    } finally {
      applying = false;
      last = "";   // report the result at once
    }
  };
  R.setShuffle = (on, smart) => { want.shuffle = smart ? "smart" : !!on; applyControls(); };
  R.setRepeat = (mode) => { want.repeat = mode; applyControls(); };

  // ------------------------------------------------------------ ad blocker
  // On only when the listener switched it on in Liquify. Spotify puts audio
  // ads into the play queue on its servers, and an ad has to end before
  // the next song comes: blocking what the player needs for it (Spotify's
  // /ads/ and /ad-logic/ services) froze playback on the ad for good (seen
  // live, the 5.2 blocker). So the ad is let through, and its audio is
  // swapped for half a second of silence as it loads (top of this file).
  // An ad that still plays (another host, say) is muted and run to its end
  // once all of it has arrived (a seek past what's downloaded would leave
  // the player waiting). Play reporting is never touched.
  // An ad whose silence ended but the player didn't move on (seen live,
  // Nov 2026: the clip ended, the player stayed "playing" on the ad until
  // the listener pressed play) gets its silence played again 1.5 s later,
  // so the player hears an end; still there 4 s after the end, a press of
  // pause and play, as the listener would (twice at most).
  // Safety net: an ad that doesn't move on for 6 s is left alone (muted, at
  // normal speed); one the player leaves paused, which the listener didn't
  // pause, gets a press of the player's play button; an ad still stuck
  // after 30 s reloads the page, which then plays on.
  R.setAdblock = (on) => { R.adblock = !!on; if (!on) unmuteAll(); };
  const unmuteAll = () => {
    for (const el of R.media) if (el.__liquifyMuted) { el.muted = false; el.__liquifyMuted = false; }
  };
  const round = (x) => (isFinite(x) ? Math.round(x * 10) / 10 : null);
  const bufferedEnd = (el) => { try { const b = el.buffered; return b.length ? b.end(b.length - 1) : 0; } catch (e) { return 0; } };
  // For Liquify's log: what the player's media elements are doing.
  const mediaInfo = () => [...R.media].map((el) => ({
    tag: el.tagName.toLowerCase(), paused: el.paused, ended: el.ended, muted: el.muted,
    t: round(el.currentTime), d: round(el.duration), buf: round(bufferedEnd(el)), rs: el.readyState, err: el.error ? el.error.code : null,
  }));
  const AD = (R.adState = { on: false });
  // Pause and play (or just play, if paused) with the player's own
  // controls: its media-session handlers when it has them, else its button.
  const press = (what) => {
    const h = R.handlers[what];
    if (h) { try { h({ action: what }); return; } catch (e) {} }
    const b = playButton();
    if (b && !b.disabled) b.click();
  };
  const kickAd = (pb) => {
    if (pb === "playing") { press("pause"); setTimeout(() => { if (!R.userPaused) press("play"); }, 400); }
    else press("play");
  };
  const adGuard = (isAd, pb, np) => {
    const t = Date.now();
    if (!isAd) {
      if (AD.on) {
        AD.on = false;
        unmuteAll();
        send({ type: "ad_end", secs: Math.round((t - AD.since) / 1000), ads: AD.items, swapped: R.swaps - AD.swaps0, skipped: AD.skips, presses: AD.presses, replays: AD.replays, kicks: AD.kicks });
      }
      return;
    }
    const label = (np && np.label) || "";
    const pos = position();
    // Moving: the progress bar, or a media element's own clock (the bar
    // may not show an ad's position).
    const clocks = [...R.media].filter((el) => !el.paused).map((el) => el.currentTime).join(",");
    if (!AD.on) {
      // (Swaps just before the ad shows belong to it.)
      const swaps0 = R.swappedAt && t - R.swappedAt < 3000 ? R.swaps - 1 : R.swaps;
      Object.assign(AD, { on: true, since: t, label, item: t, items: 1, skips: 0, swaps0, noSkip: false, lastPos: pos, clocks, movedAt: t, stuck: false, presses: 0, pressedAt: 0, reloaded: false, endedAt: 0, replays: 0, kicks: 0, kickedAt: 0 });
      send({ type: "ad_start", label: label.slice(0, 80), blocker: R.adblock, playback: pb, media: mediaInfo() });
    } else if (label !== AD.label) {
      Object.assign(AD, { label, item: t, items: AD.items + 1, lastPos: pos, movedAt: t });
    }
    if (pos != null && (AD.lastPos == null || Math.abs(pos - AD.lastPos) > 0.2)) { AD.lastPos = pos; AD.movedAt = t; }
    if (clocks && clocks !== AD.clocks) AD.movedAt = t;
    AD.clocks = clocks;
    if (!R.adblock) return;   // the listener hears ads as Spotify plays them
    // Its silence over, the player still on the ad (above).
    const done = [...R.media].reverse().find((el) => el.__liquifyAdSrc && el.ended && (el.__liquifyEndedAt || 0) >= AD.since - 2000);
    if (!done || R.userPaused) AD.endedAt = 0;
    else if (!AD.endedAt) AD.endedAt = t;
    else if (t - AD.endedAt > 1500 && AD.replays < 1) {
      AD.replays++;
      try { done.currentTime = 0; const p = done.play(); if (p && p.catch) p.catch(() => {}); } catch (e) {}
      send({ type: "ad_replay", playback: pb });
    } else if (t - AD.endedAt > 4000 && AD.kicks < 2 && t - AD.kickedAt > 4000) {
      AD.kicks++;
      AD.kickedAt = t;
      kickAd(pb);
      send({ type: "ad_kick", playback: pb });
    }
    for (const el of R.media) {
      if (el.paused || el.ended) continue;
      if (!el.muted) { el.muted = true; el.__liquifyMuted = true; }
      // Run to its end: one seek per ad, once it has really started and
      // all of it is downloaded.
      const d = el.duration;
      if (el.__liquifyAdSrc || AD.noSkip || !(isFinite(d) && d > 1 && d <= 65)) continue;
      const key = AD.item + ":" + Math.round(d * 10);
      if (el.__liquifySkipped === key || el.readyState < 3 || el.currentTime < 0.5 || el.currentTime >= d - 1 || bufferedEnd(el) < d - 0.3) continue;
      el.__liquifySkipped = key;
      try { el.currentTime = Math.min(d, bufferedEnd(el)) - 0.25; AD.skips++; } catch (e) {}
    }
    // Safety net (above). Paused by the listener is not stuck.
    if (R.userPaused) AD.movedAt = t;
    const still = t - AD.movedAt;
    if (still < 6000) return;
    if (!AD.stuck) {
      AD.stuck = true;
      AD.noSkip = true;
      send({ type: "ad_stuck", label: label.slice(0, 80), playback: pb, pos: round(pos), skipped: AD.skips, media: mediaInfo() });
    }
    if (pb === "paused" && !R.userPaused && AD.presses < 3 && t - AD.pressedAt > 5000) {
      AD.presses++;
      AD.pressedAt = t;
      const b = playButton();
      if (R.handlers.play) { try { R.handlers.play({ action: "play" }); } catch (e) {} }
      else if (b && !b.disabled) b.click();
      send({ type: "ad_press_play", playback: pb });
    }
    // At most one reload in 5 minutes (it survives the reload itself).
    let lastReload = 0;
    try { lastReload = Number(sessionStorage.getItem("liquify.adReloadAt") || 0); } catch (e) {}
    if (still > 30000 && !AD.reloaded && !R.pending && !R.searching && t - lastReload > 300000) {
      AD.reloaded = true;
      send({ type: "ad_reload", playback: pb, media: mediaInfo() });
      try { sessionStorage.setItem("liquify.adReloadAt", String(t)); sessionStorage.setItem("liquify.resume", String(t)); } catch (e) {}
      location.reload();
    }
  };

  // ---------------------------------------------------------- stall guard
  // A song that stops moving while it should be playing (seen with web
  // players after a network hiccup: the element plays, its clock stands
  // still): after 12 s it is nudged (a seek to where it is, which makes the
  // player fetch again); still stuck at 30 s, the page reloads and plays
  // on (at most once in 5 minutes). Never while paused, seeking, starting
  // something, in an ad (the ad guard has its own) or offline.
  const SG = { el: null, t: 0, since: 0, nudged: false };
  const stallGuard = (pb, isAd) => {
    const t = Date.now();
    // (Not the page's own silent clip, which stands still at its end.)
    const el = [...R.media].reverse().find((e) => !e.paused && !e.ended && !e.muted);
    if (pb !== "playing" || isAd || R.userPaused || R.pending || R.searching || !el || el.seeking || !navigator.onLine) { SG.el = null; return; }
    if (el !== SG.el || Math.abs(el.currentTime - SG.t) > 0.05) { Object.assign(SG, { el, t: el.currentTime, since: t, nudged: false }); return; }
    const still = t - SG.since;
    if (still > 12000 && !SG.nudged) {
      SG.nudged = true;
      send({ type: "stall", secs: Math.round(still / 1000), media: mediaInfo() });
      try { el.currentTime = el.currentTime; } catch (e) {}
    }
    let lastReload = 0;
    try { lastReload = Number(sessionStorage.getItem("liquify.adReloadAt") || 0); } catch (e) {}
    if (still > 30000 && t - lastReload > 300000) {
      SG.el = null;
      send({ type: "stall_reload", media: mediaInfo() });
      try { sessionStorage.setItem("liquify.adReloadAt", String(t)); sessionStorage.setItem("liquify.resume", String(t)); } catch (e) {}
      location.reload();
    }
  };

  // ---------------------------------------------------------------- search
  // Spotify's own search page, read the way it's shown: the top result,
  // songs and the artist, album and playlist shelves, then the full songs
  // tab. A newer search makes an older one stop.
  const waitFor = async (test, ms) => {
    const end = Date.now() + ms;
    while (Date.now() < end) { try { const v = test(); if (v) return v; } catch (e) {} await sleep(60); }
    return null;
  };
  const text = (el) => (el ? (el.getAttribute("title") || el.textContent || "").trim() : "");
  const leafTimes = (root) => [...root.querySelectorAll("div, span")].filter((e) => e.childElementCount === 0).map((e) => e.textContent.trim()).find((t) => /^\d{1,2}:\d{2}(:\d{2})?$/.test(t));
  const rowsOf = (root) => !root ? [] : [...root.querySelectorAll('[data-testid="tracklist-row"]')].map((r) => {
    const tl = r.querySelector('a[href*="/track/"]');
    const uri = idOf(tl && tl.getAttribute("href"), "track");
    if (!uri) return null;
    const al = r.querySelector('a[href*="/album/"]');
    const img = r.querySelector("img");
    return {
      uri,
      title: text(tl),
      artists: [...r.querySelectorAll('a[href*="/artist/"]')].map((a) => ({ uri: idOf(a.getAttribute("href"), "artist"), name: a.textContent.trim() })).filter((a) => a.uri),
      album: al ? { uri: idOf(al.getAttribute("href"), "album"), name: al.textContent.trim() } : null,
      image: img ? img.getAttribute("src") : null,
      duration: clock(leafTimes(r)),
      explicit: !!r.querySelector('[aria-label="Explicit"], [title="Explicit"]'),
    };
  }).filter(Boolean);
  const cardsOf = (shelf, kind) => {
    const s = $('[data-testid="' + shelf + '"]');
    if (!s) return [];
    return [...s.querySelectorAll('[data-encore-id="card"]')].map((c) => {
      const a = c.querySelector('a[href*="/' + kind + '/"]');
      const uri = idOf(a && a.getAttribute("href"), kind);
      if (!uri) return null;
      const img = c.querySelector('img[data-testid="card-image"]');
      return { uri, title: text(c.querySelector('[data-encore-id="cardTitle"]')), subtitle: (c.querySelector('[data-encore-id="cardSubtitle"]') || {}).textContent?.trim() || "", image: img ? img.getAttribute("src") : null };
    }).filter(Boolean);
  };
  const topResult = () => {
    const c = $('[data-testid="top-result-card"]');
    if (!c) return null;
    const a = c.querySelector('a[href^="/"]');
    const href = a ? a.getAttribute("href") : "";
    const m = href.match(/^\/(track|album|artist|playlist|show|episode)\/([A-Za-z0-9]{22})/);
    if (!m) return null;
    const img = c.querySelector('img[data-testid="card-image"]');
    return { uri: "spotify:" + m[1] + ":" + m[2], kind: m[1], title: text(a), image: img ? img.getAttribute("src") : null };
  };
  // Logged in, the overview is one list of rows, Spotify's order: the top
  // result first, then songs, artists, albums and playlists mixed.
  const listRows = () => [...document.querySelectorAll('main [data-encore-id="listRow"]')];
  const fromListRows = () => {
    const out = { top: null, tracks: [], artists: [], albums: [], playlists: [] };
    for (const r of listRows()) {
      // The title link names the item (only the top row's aria-labelledby
      // carries its URI; the rest carry React ids).
      const link = r.querySelector('[data-testid="title"] a[href]');
      const m = ((link && link.getAttribute("href")) || "").match(/^\/(track|album|artist|playlist|show|episode)\/([A-Za-z0-9]{22})/)
        || (r.getAttribute("aria-labelledby") || "").match(/spotify:(track|album|artist|playlist|show|episode):([A-Za-z0-9]{22})/);
      if (!m) continue;
      const uri = "spotify:" + m[1] + ":" + m[2];
      const title = link ? (link.getAttribute("aria-label") || link.textContent || "").trim() : "";
      const img = r.querySelector('img[data-testid="entity-image"]') || r.querySelector("img");
      const image = img ? img.getAttribute("src") : null;
      const artists = [...r.querySelectorAll('[data-testid="subtitle"] a[href*="/artist/"]')].map((a) => ({ uri: idOf(a.getAttribute("href"), "artist"), name: a.textContent.trim() })).filter((a) => a.uri);
      const owner = (r.querySelector('[data-testid="subtitle"] a[href*="/user/"]') || {}).textContent;
      if (!out.top) out.top = { uri, kind: m[1], title, image };
      if (m[1] === "track") {
        out.tracks.push({ uri, title, artists, album: null, image, duration: clock(leafTimes(r)), explicit: !!r.querySelector('[aria-label="Explicit"], [title="Explicit"]') });
      } else if (m[1] === "artist") {
        out.artists.push({ uri, title, subtitle: "Artist", image });
      } else if (m[1] === "album") {
        out.albums.push({ uri, title, subtitle: artists.map((a) => a.name).join(", ") || "Album", image });
      } else if (m[1] === "playlist") {
        out.playlists.push({ uri, title, subtitle: owner ? "By " + owner.trim() : "Playlist", image });
      }
    }
    return out;
  };
  const noResults = () => { const m = $("main"); return !!m && /no results found/i.test(m.textContent || ""); };
  const onPath = (p) => { try { return decodeURIComponent(location.pathname) === p; } catch (e) { return false; } };
  // What the page shows right now: the previous search's results stay on
  // screen until the new ones replace them, so "changed" is the signal.
  const resultSig = () => [...document.querySelectorAll('main [data-encore-id="listRow"] [data-testid="title"] a[href], main [data-testid="top-result-card"] a[href], main [data-testid="search-tracks-result"] a[href*="/track/"], main [data-encore-id="card"] a[href]')].slice(0, 6).map((a) => a.getAttribute("href")).join(" ");
  const songsGridFor = (q) => {
    const g = $('main [role="grid"][aria-label]');
    return !!g && g.getAttribute("aria-label").toLowerCase().includes(q.toLowerCase());
  };
  R.searchSeq = 0;
  R.search = async (q, id) => {
    const my = ++R.searchSeq;
    const stale = () => my !== R.searchSeq;
    R.searching = true;
    try {
      // A start under way goes first: navigating now would cancel it.
      for (let i = 0; i < 100 && R.pending; i++) await sleep(80);
      if (stale()) return;
      const base = "/search/" + q;
      // The page may first re-show the last search's overview from its
      // cache: results count as new only once they differ from both.
      const before = onPath(base) ? null : [resultSig(), R.lastSig || ""].filter(Boolean);
      go("/search/" + encodeURIComponent(q));
      const fresh = () => before === null || !before.includes(resultSig());
      await waitFor(() => onPath(base) && ((fresh() && ($('main [data-encore-id="listRow"]') || $('[data-testid="search-tracks-result"] [data-testid="tracklist-row"]') || $('[data-testid="top-result-card"]'))) || noResults()), 9000);
      if (stale()) return;
      // Seen on a page that had just loaded (Dec 2026): the search's address was in, its
      // rows not yet (the overview read as empty while 50 rows came a moment later).
      // Its "No results found" can also show for a moment while results load: rows that
      // come in time still count.
      if (!listRows().length) await waitFor(() => listRows().length > 0 || $('[data-testid="top-result-card"]'), noResults() ? 2500 : 4000);
      if (stale()) return;
      const list = listRows().length > 0;
      // The logged-out page's shelves fill in just after its songs; the
      // logged-in list renders over a few frames: read it once it holds still.
      if (!list) await waitFor(() => $('[data-testid="albums-search-entity-shelf"] [data-encore-id="card"]') || $('[data-testid="artists-search-entity-shelf"] [data-encore-id="card"]') || noResults(), 1500);
      else {
        let seen = -1, still = 0;
        await waitFor(() => { const n = listRows().length; still = n === seen ? still + 1 : 0; seen = n; return still >= 3; }, 1500);
      }
      if (stale()) return;
      const empty = !list && !$('[data-testid="top-result-card"]') && noResults();
      R.lastSig = resultSig();
      send({
        type: "search", id, phase: 1, empty,
        results: list ? fromListRows() : {
          top: topResult(),
          tracks: rowsOf($('[data-testid="search-tracks-result"]')),
          artists: cardsOf("artists-search-entity-shelf", "artist"),
          albums: cardsOf("albums-search-entity-shelf", "album"),
          playlists: cardsOf("playlists-search-entity-shelf", "playlist"),
        },
      });
      if (empty) return;
      go("/search/" + encodeURIComponent(q) + "/tracks");
      // The grid can be reused from the last search's songs tab: its rows
      // count only once they're no longer that search's.
      const firstSong = () => ($('main [data-testid="tracklist-row"] a[href*="/track/"]') || { getAttribute: () => "" }).getAttribute("href");
      const lastSongs = R.lastSongsQ === q ? null : R.lastSongs;
      await waitFor(() => onPath(base + "/tracks") && songsGridFor(q) && document.querySelectorAll('main [data-testid="tracklist-row"]').length >= 6 && (!lastSongs || firstSong() !== lastSongs), 6000);
      await sleep(120);
      if (stale()) return;
      R.lastSongs = firstSong();
      R.lastSongsQ = q;
      send({ type: "search", id, phase: 2, results: { tracks: rowsOf($("main")) } });
    } catch (e) {
      if (!stale()) send({ type: "search", id, error: String(e) });
    } finally {
      if (!stale()) { R.searching = false; send({ type: "search_done", id }); }
    }
  };

  // ---------------------------------------------------------------- report
  let last = "";
  let lastSent = 0;
  let drm = false;
  let drmAt = 0;
  // (`quick`: only what's new. The checks and guards below go by the regular looks.)
  const report = (quick) => {
    if (!quick) tryPending();
    const m = ms && ms.metadata;
    const np = nowPlaying();
    const loggedOut = !!$('[data-testid="login-button"]');
    const userLink = $('[data-testid="user-widget-link"]');
    const pb = playback();
    // Spotify's "enable protected content" notice: the page's text is read
    // (a full layout) only while nothing plays, and at most every 10 s.
    if (pb !== "playing" && Date.now() - drmAt > 10000) {
      drmAt = Date.now();
      drm = document.body ? /protected content is not enabled|enable the Widevine/i.test(document.body.innerText.slice(0, 4000)) : false;
    } else if (pb === "playing") drm = false;
    if (!quick) {
      checkStart(pb);
      seekOnStart(pb);
      latePlay(pb);
    }
    if (pb === "playing" && !coming()) R.fastLast = null;   // (it took: the same song picked again starts over)
    const p = barPosition() || (R.pos ? { position: R.pos.position + (Date.now() - R.pos.at) / 1000, duration: R.pos.duration } : null);
    const shuffle = "shuffle" in want ? (want.shuffle === "smart" ? "smart" : want.shuffle ? "on" : "off") : (coming() && asked.shuffle) || shuffleState() || "off";
    if (Object.keys(want).length && !applying && isLoaded()) applyControls();
    const state = {
      type: "state",
      path: location.pathname,
      logged_in: userLink ? true : loggedOut ? false : null,
      account: userLink ? (userLink.getAttribute("aria-label") || "").trim() : null,
      playback: pb,
      meta: m ? { title: m.title, artist: m.artist, album: m.album, artwork: (m.artwork || []).map((a) => ({ src: a.src, sizes: a.sizes })) } : null,
      ad: adNow(np),
      remote: remoteDevice(),
      album_uri: np && np.album,
      artist_uris: np ? np.artists : [],
      track_uri: trackUri(),
      controls: { next: enabled("control-button-skip-forward"), prev: enabled("control-button-skip-back"), seek: !!$('[data-testid="playback-progressbar"] input[type="range"]:not([disabled])') },
      pos: null,
      actions: Object.keys(R.handlers).filter((k) => R.handlers[k]),
      drm_error: drm,
      // While a change asked for is on its way (Smart Shuffle can lie in
      // between), what was asked for; else what the buttons say.
      shuffle: shuffle !== "off",
      smart: shuffle === "smart",
      smart_ok: smartOk(),
      repeat: "repeat" in want ? want.repeat : repeatState() || "off",
    };
    if (!quick) {
      adGuard(state.ad, pb, np);
      stallGuard(pb, state.ad);
    }
    const remote = state.remote;
    if (remote !== (R.remote || null)) { R.remote = remote; send({ type: "remote", device: remote }); }
    // Only a change in the implied start time (seek, pause, track change)
    // or a 5 s heartbeat sends a message; Liquify interpolates in between.
    let posKey = null;
    if (p && p.duration) {
      state.pos = { duration: p.duration, position: p.position, rate: 1, at: Date.now() };
      posKey = pb === "playing" ? Math.round((Date.now() - p.position * 1000) / 1500) : Math.round(p.position * 2);
    }
    const key = JSON.stringify(Object.assign({}, state, { pos: posKey }));
    if (key !== last || Date.now() - lastSent > 5000) {
      last = key;
      lastSent = Date.now();
      console.log("LIQUIFY:" + JSON.stringify(state));
    }
    if (!coming()) upNext();
  };
  // What Spotify plays next, and what came before, in the order it really has (shuffled, songs
  // queued, its own picks after a list), whenever that changes.
  let upKey = "";
  const upNext = () => {
    const s = apiState();
    if (!s || !s.item) return;
    const q = playerApi.getQueue(), next = q.queued.concat(q.nextUp).filter((x) => x.type === "track").slice(0, 50);
    const prev = (s.previousItems || []).at(-1);
    const key = [s.item.uri, prev && prev.uri].concat(next.map((x) => x.uid + x.uri)).join();
    if (key === upKey) return;
    upKey = key;
    const brief = (x) => ({
      uri: x.uri, uid: x.uid, title: x.name, ms: x.duration && x.duration.milliseconds,
      artists: (x.artists || []).map((y) => [y.name, y.uri]), album: x.album && [x.album.name, x.album.uri],
      image: ((x.images || []).find((i) => i.width === 300) || (x.images || [])[0] || {}).url,
    });
    send({ type: "upnext", now: s.item.uri, prev: prev && prev.type === "track" ? brief(prev) : null, next: next.map(brief) });
  };
  // A report that throws (Spotify changed something the bridge reads) is
  // logged once, not silently repeated: Liquify would just stop hearing.
  const tell = (quick) => {
    try { report(quick); } catch (e) {
      if (!R.reportFailed) { R.reportFailed = true; send({ type: "bridge_error", message: String((e && e.stack) || e).slice(0, 400) }); }
    }
  };
  setInterval(() => tell(false), 500);
  // Its player says when something changed: told at once, not at the next look.
  let soon = 0;
  R.onUpdate = () => { if (!soon) soon = setTimeout(() => { soon = 0; tell(true); }, 30); };
  // A start that survived a full page load continues at once.
  try { if (sessionStorage.getItem("liquify.pending")) kick(); } catch (e) {}
  // After the ad blocker's last-resort reload, play on once the player is
  // back (its own play button, as a listener would), unless paused since.
  try {
    const at = Number(sessionStorage.getItem("liquify.resume") || 0);
    sessionStorage.removeItem("liquify.resume");
    if (at && Date.now() - at < 60000) {
      const end = Date.now() + 25000;
      const resume = setInterval(() => {
        const b = playButton();
        if (Date.now() > end || R.userPaused || R.pending || playback() === "playing") { clearInterval(resume); return; }
        if (!b || b.disabled) return;
        clearInterval(resume);
        if (R.handlers.play) { try { R.handlers.play({ action: "play" }); } catch (e) { b.click(); } } else b.click();
        send({ type: "ad_resumed" });
      }, 500);
    }
  } catch (e) {}
})();
