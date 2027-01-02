// Louder than 100 % in a page: gain with a look-ahead limiter before the speakers, step for
// step the one in src/playback/louder.rs (which says why). It comes before the page's own
// bridge. bridge.js puts it at the end of its sound graph; the other pages are below.
(() => {
  if (window.__liquifyLouder || window.top !== window) return;
  const L = (window.__liquifyLouder = { gain: 1, ceiling: 1 });
  const send = (o) => console.log("LIQUIFY:" + JSON.stringify(o));

  const limiter = `registerProcessor("liquify-louder", class extends AudioWorkletProcessor {
    constructor(o) {
      super();
      const long = Math.floor(sampleRate * 5 / 1000), of = (s) => 1 - Math.exp(-1 / (s * sampleRate));
      this.line = [new Float32Array(long), new Float32Array(long)];
      this.gains = new Float64Array(long).fill(1);
      this.lowAt = new Float64Array(long + 2); this.lowBy = new Float64Array(long + 2); this.first = 0; this.count = 0;
      this.long = this.sum = long; this.at = this.frames = 0;
      this.gain = this.to = this.ceiling = this.held = this.usual = 1;
      this.step = [of(0.02), of(0.05), of(0.3)];
      this.port.onmessage = (e) => { [this.to, this.ceiling] = e.data; };
    }
    process([input], [out]) {
      const { line, gains, lowAt, lowBy, long, step } = this, size = long + 2, sides = out.length;
      for (let i = 0; i < out[0].length; i++) {
        this.gain += (this.to - this.gain) * step[0];
        if (Math.abs(this.to - this.gain) < 1e-5) this.gain = this.to;
        let peak = 0;
        for (let c = 0; c < sides; c++) {
          const from = input[c] || input[0], x = from ? from[i] * this.gain : 0;
          peak = Math.max(peak, Math.abs(x));
          out[c][i] = line[c][this.at];
          line[c][this.at] = x;
        }
        const needs = this.gain > 1 && peak > this.ceiling ? this.ceiling / peak : 1;
        while (this.count && lowBy[(this.first + this.count - 1) % size] >= needs) this.count--;
        const last = (this.first + this.count++) % size;
        lowAt[last] = this.frames; lowBy[last] = needs;
        if (lowAt[this.first] + long < this.frames) { this.first = (this.first + 1) % size; this.count--; }
        this.frames++;
        const low = lowBy[this.first];
        this.usual += (low - this.usual) * step[2];
        if (1 - this.usual < 1e-5) this.usual = 1;
        const back = Math.min(low, this.usual);
        if (low <= this.held) this.held = low;
        else if (back > this.held) this.held = back - this.held < 1e-5 ? back : this.held + (back - this.held) * step[1];
        this.sum += this.held - gains[this.at];
        gains[this.at] = this.held;
        if (++this.at === long) { this.at = 0; this.sum = gains.reduce((a, b) => a + b, 0); }
        const gain = this.sum / long;
        for (let c = 0; c < sides; c++) out[c][i] *= gain;
      }
      return true;
    }
  });`;

  const wire = AudioNode.prototype.connect; // (SoundCloud's page gets another, see below)
  const ends = []; // { ctx, input, tell }: what a graph's sound goes into instead of the speakers
  const build = async (end) => {
    const { ctx, input } = end;
    end.tell = () => {};
    let first, last;
    try {
      await ctx.audioWorklet.addModule(URL.createObjectURL(new Blob([limiter], { type: "text/javascript" })));
      first = last = new AudioWorkletNode(ctx, "liquify-louder", { outputChannelCount: [2] });
      end.tell = () => first.port.postMessage([L.gain, L.ceiling]);
    } catch (e) {
      // YouTube Music's page allows no worklet: the browser's compressor, set hard. It adds
      // gain of its own (0.6 of what it takes from full scale), which is taken back.
      first = ctx.createGain(); last = ctx.createGain();
      const comp = ctx.createDynamicsCompressor();
      comp.knee.value = 0; comp.ratio.value = 20; comp.attack.value = 0.001; comp.release.value = 0.25;
      first.connect(comp); comp.connect(last);
      end.tell = () => {
        const t = ctx.currentTime, down = Math.min(3, 20 * Math.log10(L.gain));
        first.gain.setTargetAtTime(L.gain, t, 0.02);
        comp.threshold.setTargetAtTime(-down, t, 0.02);
        last.gain.setTargetAtTime(Math.pow(10, (-0.6 * 0.95 * down) / 20) * Math.min(1, L.ceiling / 0.89), t, 0.02);
      };
    }
    end.tell();
    input.disconnect();
    input.connect(first);
    wire.call(last, ctx.destination);
  };
  L.out = (ctx) => {
    let end = ends.find((e) => e.ctx === ctx);
    if (!end) {
      ends.push((end = { ctx, input: ctx.createGain(), tell: null }));
      wire.call(end.input, ctx.destination);
      if (L.gain > 1) build(end);
    }
    return end.input;
  };
  L.set = (gain, ceiling) => {
    (L.gain = gain), (L.ceiling = ceiling);
    if (gain > 1) L.join();
    for (const end of ends) { if (end.tell) end.tell(); else if (gain > 1) build(end); }
  };

  // ------------------------------------------- pages without a sound graph of Liquify's
  // YouTube Music's video joins one when it's needed.
  const played = new Set(), joined = new WeakSet();
  let own = null;
  const attach = (el) => {
    if (joined.has(el)) return;
    own ||= new AudioContext({ latencyHint: "playback" });
    const join = () => {
      if (joined.has(el) || own.state !== "running") return;
      joined.add(el);
      // (`muted` isn't carried into the graph by every browser: an ad's sound is muted that way.)
      const gain = own.createGain(), sync = () => { gain.gain.value = el.muted ? 0 : 1; };
      sync();
      el.addEventListener("volumechange", sync);
      own.createMediaElementSource(el).connect(gain).connect(L.out(own));
      send({ type: "fx_graph", why: "louder than 100 %" });
    };
    if (own.state === "running") join(); else own.resume().then(join, () => {});
  };
  L.join = () => { for (const el of played) if (!el.paused) attach(el); };
  if (location.host === "music.youtube.com") {
    document.addEventListener("playing", (e) => { played.add(e.target); if (L.gain > 1) L.join(); }, true);
  }
  // SoundCloud's player has a graph itself: what it sends to the speakers comes here first.
  if (location.host === "w.soundcloud.com") {
    for (const name of ["connect", "disconnect"]) {
      const was = AudioNode.prototype[name];
      AudioNode.prototype[name] = function (to, ...rest) {
        if (!(to instanceof AudioDestinationNode && this.context instanceof AudioContext)) return was.apply(this, arguments);
        was.call(this, L.out(this.context), ...rest);
        return name === "connect" ? to : undefined;
      };
    }
  }
  // (A page that has just loaded doesn't know the volume: Liquify answers.)
  send({ type: "louder" });
})();
