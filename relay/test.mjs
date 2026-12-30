// The relay end to end: `npx wrangler dev --port 8799` in this folder, then `node test.mjs`.
import assert from "node:assert/strict";
const base = process.env.RELAY ?? "ws://127.0.0.1:8799";
const code = Array.from({ length: 8 }, () => "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"[Math.floor(Math.random() * 32)]).join("");
const key = crypto.randomUUID();
const join = (q) => new Promise((ok, no) => {
  const ws = new WebSocket(`${base}/room/${code}?${new URLSearchParams(q)}`);
  const got = [], waiting = [];
  ws.onmessage = (e) => { got.push(JSON.parse(e.data)); waiting.splice(0).forEach((f) => f()); };
  ws.onclose = () => { ws.gone = true; waiting.splice(0).forEach((f) => f()); };
  ws.want = async (t, is = () => true) => {
    const end = Date.now() + 5000;
    for (;;) {
      const i = got.findIndex((m) => m.t === t && is(m));
      if (i >= 0) return got.splice(i, 1)[0];
      if (Date.now() > end) throw new Error(`no "${t}" (have ${JSON.stringify(got)})`);
      await Promise.race([new Promise((r) => waiting.push(r)), new Promise((r) => setTimeout(r, 200))]);
    }
  };
  ws.say = (m) => ws.send(JSON.stringify(m));
  ws.onopen = () => ok(ws);
  ws.onerror = () => no(new Error("refused"));
});
await assert.rejects(join({ id: "g", name: "Nobody" }), "a wrong code finds nothing");
const h = await join({ id: "h", name: "Host", key });
assert.equal((await h.want("welcome")).state, null);
h.say({ t: "state", state: { pos: 5, playing: true } });
await new Promise((r) => setTimeout(r, 200));
const g = await join({ id: "g", name: "Guest" });
assert.deepEqual((await g.want("welcome")).state, { pos: 5, playing: true });
assert.equal((await h.want("people", (m) => m.people.length === 2)).people.find((p) => p.id === "g").listening, false);
g.say({ t: "listening", on: true });
await h.want("people", (m) => m.people.some((p) => p.id === "g" && p.listening));
g.say({ t: "ask", ask: { add: { title: "X" } } });
const asked = await h.want("asked");
assert.equal(asked.name, "Guest"); assert.equal(asked.ask.add.title, "X");
// A guest can't pass for the host.
g.say({ t: "state", state: { pos: 999 } }); g.say({ t: "end" });
await assert.rejects(join({ id: "x", name: "Thief", key: crypto.randomUUID() }), "a wrong key");
const c = Date.now(); g.say({ t: "ping", c });
assert.equal((await g.want("pong")).c, c);
h.say({ t: "state", state: { pos: 7 } });
assert.equal((await g.want("state")).state.pos, 7);
// Pictures only from the accounts' own places; and the host can show someone out.
const pic = "https://i.scdn.co/image/ab6775700000ee85", cloud = "https://i1.sndcdn.com/avatars-000012345678-abcdef-t500x500.jpg";
const q = await join({ id: "q", name: "Q", pic }), z = await join({ id: "z", name: "Z", pic: "https://evil.example/a.png" }), y = await join({ id: "y", name: "Y", pic: cloud });
const seen = (await h.want("people", (m) => m.people.length === 5)).people;
assert.equal(seen.find((p) => p.id === "q").pic, pic); assert.equal(seen.find((p) => p.id === "z").pic, ""); assert.equal(seen.find((p) => p.id === "y").pic, cloud);
q.say({ t: "remove", id: "z" }); h.say({ t: "remove", id: "h" });
h.say({ t: "remove", id: "q" }); await q.want("removed"); z.close(); y.close();
await h.want("people", (m) => m.people.length === 2);
// The host drops and is back: the Jam goes on.
h.close(); await g.want("people", (m) => m.people.length === 1);
const h2 = await join({ id: "h", name: "Host", key });
assert.equal((await h2.want("welcome")).state.pos, 7);
h2.say({ t: "end" }); await g.want("over");
await new Promise((r) => setTimeout(r, 300));
await assert.rejects(join({ id: "g", name: "Guest" }), "an ended Jam is gone");
// ---- attacks (they use this minute's allowance up: last)
if (process.argv[2] === "attacks") {
  const http = base.replace(/^ws/, "http");
  const { request } = await import(http.startsWith("https") ? "node:https" : "node:http");
  const up = (path, headers = {}) => new Promise((ok) => {
    const r = request(http + path, { headers: { connection: "Upgrade", upgrade: "websocket", "sec-websocket-version": "13", "sec-websocket-key": "dGhlIHNhbXBsZSBub25jZQ==", ...headers } });
    r.on("response", (a) => { a.resume(); ok(a.statusCode); }); r.on("upgrade", (a, s) => { s.destroy(); ok(101); }); r.on("error", () => ok(0)); r.end();
  });
  assert.equal(await up(`/room/${code}?id=a`, { origin: "https://evil.example" }), 403, "a web page");
  const c2 = code.split("").reverse().join("");
  const flood = await new Promise((ok) => {
    const ws = new WebSocket(`${base}/room/${c2}?id=h&name=F&key=${key}`);
    ws.onopen = () => { for (let i = 0; i < 200; i++) ws.send('{"t":"ping"}'); };
    ws.onclose = (e) => ok(e.code);
  });
  assert.equal(flood, 1008, "a flood is cut off");
  const codes = await Promise.all(Array.from({ length: 80 }, (_, i) => up(`/room/${code.slice(0, 6)}${"ABCDEFGHJK"[i % 10]}${"ABCDEFGH"[i >> 3 & 7]}?id=${i}`)));
  assert(codes.includes(429), `guessing codes is slowed (${codes})`);
  console.log("attacks ok:", codes.filter((x) => x === 429).length, "of 80 guesses turned away unread");
}
console.log("relay ok"); process.exit(0);
