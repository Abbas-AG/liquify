// Liquify's bridge to SoundCloud's own embeddable player (w.soundcloud.com/player), for the
// songs SoundCloud hands out only encrypted: its player has the right to play them, Liquify's
// engine hasn't. Liquify loads it for one song, with what it wants in the address's #lqy=
// part, and gets the same messages as from YouTube Music's page (ytm.js), under the same names.
(() => {
  if (window.__lqy || location.host !== "w.soundcloud.com" || window.top !== window) return;
  const R = (window.__lqy = {});
  const send = (o) => console.log("LIQUIFY:" + JSON.stringify(o));
  let want = null;
  try { want = JSON.parse(decodeURIComponent(location.hash.replace(/^#lqy=/, ""))); } catch (e) {}
  if (!want) return;

  // Its sound element is never in the page: it's met when it's first played.
  let el = null;
  let done = false;
  let found = false;
  let paused = false; // by Liquify
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function () {
    // (Over, it would go on with songs of its own choosing.)
    if (done) return Promise.reject(new DOMException("over", "AbortError"));
    if (el !== this) {
      el = this;
      for (const e of ["playing", "pause", "ended", "seeked"]) el.addEventListener(e, () => report(true));
    }
    return play.apply(this, arguments);
  };

  // An ad of its own isn't as long as the song.
  const isAd = () => !!(el && want.dur && isFinite(el.duration) && el.duration > 0 && Math.abs(el.duration - want.dur) > 12);
  let heard = 0, last = "", lastAt = 0, movedTo = -1, movedAt = Date.now();
  const report = (force) => {
    if (!el || done) return;
    const t = el.currentTime, d = isFinite(el.duration) ? el.duration : 0, ad = isAd();
    if (!found && t > 0) {
      found = true;
      send({ type: "ytm_found", n: want.n, id: want.play, title: want.title, dur: d, kind: "song", ad });
    }
    if (!found) return;
    if (paused || t !== movedTo) { movedTo = t; movedAt = Date.now(); }
    const stalled = Date.now() - movedAt > 15000;
    // (Its player goes back to the start at once when the song is over.)
    const over = !ad && d > 0 && (el.ended || (el.paused && (t >= d - 0.5 || (t < 1 && heard > d - 4 && !paused))));
    heard = t;
    const st = { type: "ytm_state", n: want.n, playing: !el.paused && !el.ended, t: Math.round(t * 10) / 10, d: Math.round(d * 10) / 10, ended: over || stalled, ad };
    if (stalled && !over) st.stalled = true;
    const key = `${st.playing}|${st.ended}|${st.ad}|${Math.round(st.d)}`;
    if (force || key !== last || Date.now() - lastAt > 2000) {
      last = key;
      lastAt = Date.now();
      send(st);
    }
    if (st.ended) { done = true; el.pause(); }
  };
  setInterval(() => report(false), 500);

  R.act = (op, t) => {
    if (op === "stop") { done = true; if (el) el.pause(); return; }
    if (!el || done) return;
    if (op === "play") { paused = false; movedAt = Date.now(); el.play().catch(() => {}); }
    else if (op === "pause") { paused = true; el.pause(); }
    else if (op === "seek" && isFinite(t) && !isAd()) { movedAt = Date.now(); el.currentTime = Math.max(0, t); }
    report(true);
  };
})();
