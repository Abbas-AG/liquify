// Liquify Jam's relay: passes what the host plays to the guests, and what guests ask for to
// the host. No accounts, no music, no log; a room is deleted when its Jam ends.
import { DurableObject } from "cloudflare:workers";

const CODE = /^[A-HJ-NP-Z2-9]{8}$/;
const MAX_PEOPLE = 32;
const MAX_BYTES = 64 * 1024;
const MAX_PER_ADDRESS = 10; // a household or a party behind one router
const LONGEST = 12 * 60 * 60 * 1000; // no Jam goes on for ever
const HOST_GRACE = 5 * 60 * 1000; // the host's connection may drop this long

const reply = (status, text) => new Response(text, { status, headers: { "content-type": "text/plain; charset=utf-8" } });

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    const [, kind, code] = url.pathname.split("/");
    if (req.method !== "GET" || req.url.length > 900) return reply(400, "No");
    if (kind === "room" && CODE.test(code ?? "")) {
      if (req.headers.get("upgrade")?.toLowerCase() !== "websocket") return reply(426, "WebSocket only");
      // Liquify sends no Origin; every browser does: no web page can use its visitors to join.
      if (req.headers.has("origin")) return reply(403, "Liquify only");
      const who = req.headers.get("cf-connecting-ip") ?? "local";
      if (!(await env.JOINS.limit({ key: who })).success) return reply(429, "Slow down");
      if (url.searchParams.has("key") && !(await env.STARTS.limit({ key: who })).success) return reply(429, "Slow down");
      return env.ROOMS.get(env.ROOMS.idFromName(code)).fetch(req);
    }
    if (kind === "j" && CODE.test(code ?? "")) return page(code);
    return reply(404, "Not found");
  },
};

// `code` has passed CODE: nothing in it needs escaping.
const page = (code) => new Response(`<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Join a Liquify Jam</title>
<style>body{margin:0;min-height:100vh;display:grid;place-items:center;font:17px/1.5 system-ui;background:#0f1526;color:#fff}main{padding:24px;max-width:22em}
b{display:block;font:700 34px ui-monospace,monospace;letter-spacing:.12em;margin:12px 0 20px}a{color:#0b0c12;background:#a9c4ff;padding:14px 22px;border-radius:26px;text-decoration:none;font-weight:700;display:inline-block}</style>
<main>You're invited to a Jam. The code is <b>${code}</b><a href="liquify://jam?c=${code}">Open in Liquify</a>
<p>Or open Liquify, choose Jam, and type the code.</p></main></html>`,
  { headers: { "content-type": "text/html; charset=utf-8", "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'", "referrer-policy": "no-referrer" } });

export class Room extends DurableObject {
  async fetch(req) {
    const q = new URL(req.url).searchParams;
    const id = (q.get("id") ?? "").slice(0, 40);
    const name = (q.get("name") ?? "").trim().slice(0, 40) || "Someone";
    const key = q.get("key") ?? "";
    const pic = /^https:\/\/(i\.scdn\.co|[a-z0-9-]+\.(googleusercontent|ggpht|sndcdn)\.com)\/[\w\-./=]{1,250}$/.test(q.get("pic") ?? "") ? q.get("pic") : "";
    let hostKey = await this.ctx.storage.get("key");
    if (!hostKey) {
      // Only a host opens a room: a wrong code finds nothing.
      if (key.length < 20 || key.length > 100) return reply(404, "No such Jam");
      hostKey = key;
      await this.ctx.storage.put({ key, until: Date.now() + LONGEST });
      await this.ctx.storage.setAlarm(Date.now() + LONGEST);
    } else if (key && key !== hostKey) return reply(409, "Taken");
    if (!id) return reply(400, "No id");
    const host = key === hostKey;
    // The same person again (their connection dropped): the old one goes.
    for (const ws of this.ctx.getWebSockets()) {
      const p = ws.deserializeAttachment();
      if (p.id === id && p.host === host) this.drop(ws, 4000, "Replaced");
    }
    const from = req.headers.get("cf-connecting-ip") ?? "local";
    const here = this.live().map((ws) => ws.deserializeAttachment());
    if (!host && (here.length >= MAX_PEOPLE || here.filter((p) => p.ip === from).length >= MAX_PER_ADDRESS)) return reply(403, "This Jam is full");
    const [client, server] = Object.values(new WebSocketPair());
    server.serializeAttachment({ id, name, pic, host, listening: host, ip: from, from: Date.now(), n: 0, bytes: 0 });
    this.ctx.acceptWebSocket(server);
    if (host) await this.ctx.storage.setAlarm(await this.ctx.storage.get("until"));
    server.send(JSON.stringify({ t: "welcome", now: Date.now(), state: (await this.ctx.storage.get("state")) ?? null }));
    this.tell_people();
    return new Response(null, { status: 101, webSocket: client });
  }

  live() { return this.ctx.getWebSockets().filter((ws) => ws.readyState === 1 && !ws.deserializeAttachment().gone); }
  people() { return this.live().map((ws) => { const { id, name, pic, host, listening } = ws.deserializeAttachment(); return { id, name, pic, host, listening }; }); }
  drop(ws, code, why) { ws.serializeAttachment({ ...ws.deserializeAttachment(), gone: true }); try { ws.close(code, why); } catch {} }
  all(m, to = () => true) {
    const s = JSON.stringify(m);
    for (const ws of this.live()) if (to(ws.deserializeAttachment())) try { ws.send(s); } catch {}
  }
  tell_people() { this.all({ t: "people", people: this.people() }); }

  async webSocketMessage(ws, raw) {
    const p = ws.deserializeAttachment();
    if (p.gone) return;
    if (typeof raw !== "string" || raw.length > MAX_BYTES) return this.drop(ws, 1009, "Too big");
    // At most 60 messages and 300 KB in 10 s from one person.
    const now = Date.now();
    if (now - p.from > 10000) { p.from = now; p.n = 0; p.bytes = 0; }
    p.bytes += raw.length;
    if (++p.n > 60 || p.bytes > 300 * 1024) return this.drop(ws, 1008, "Too many messages");
    ws.serializeAttachment(p);
    let m;
    try { m = JSON.parse(raw); } catch { return; }
    if (m?.t === "ping") return ws.send(JSON.stringify({ t: "pong", c: m.c, s: Date.now() }));
    if (m?.t === "state" && p.host && m.state && typeof m.state === "object") {
      await this.ctx.storage.put("state", m.state);
      this.all({ t: "state", state: m.state }, (q) => !q.host);
    } else if (m?.t === "ask" && !p.host) {
      this.all({ t: "asked", id: p.id, name: p.name, ask: m.ask }, (q) => q.host);
    } else if (m?.t === "listening" && !p.host) {
      ws.serializeAttachment({ ...p, listening: m.on === true });
      this.tell_people();
    } else if (m?.t === "remove" && p.host) {
      for (const o of this.live()) {
        const q = o.deserializeAttachment();
        if (q.id !== m.id || q.host) continue;
        try { o.send(JSON.stringify({ t: "removed" })); } catch {}
        this.drop(o, 4003, "Removed");
      }
      this.tell_people();
    } else if (m?.t === "end" && p.host) await this.over();
  }

  async webSocketClose(ws) { await this.left(ws); }
  async webSocketError(ws) { await this.left(ws); }
  async left(ws) {
    const p = ws.deserializeAttachment();
    if (p.gone) return;
    this.drop(ws, 1000, "Bye");
    if (p.host && (await this.ctx.storage.get("key"))) await this.ctx.storage.setAlarm(Math.min(Date.now() + HOST_GRACE, await this.ctx.storage.get("until")));
    this.tell_people();
  }
  async alarm() {
    const until = (await this.ctx.storage.get("until")) ?? 0;
    if (Date.now() >= until || !this.people().some((p) => p.host)) await this.over();
    else await this.ctx.storage.setAlarm(until);
  }
  async over() {
    this.all({ t: "over" });
    for (const ws of this.live()) this.drop(ws, 4001, "Over");
    await this.ctx.storage.deleteAlarm();
    await this.ctx.storage.deleteAll();
  }
}
