#!/usr/bin/env python3
"""Drives liquify-player against tests/bridge_test.html served over local HTTP,
exactly as Liquify does over stdin/stdout. Audio goes to a temporary null sink."""
import http.server, json, os, subprocess, sys, threading, time, tempfile, select

HERE = os.path.dirname(os.path.abspath(__file__))
BIN = sys.argv[1]
HTML = open(os.path.join(HERE, "bridge_test.html"), "rb").read()

class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers(); self.wfile.write(HTML)
    def log_message(self, *a): pass
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
port = srv.server_address[1]

mod = subprocess.run(["pactl", "load-module", "module-null-sink", "sink_name=liquify_bridge_test", "sink_properties=device.description=LiquifyTest"], capture_output=True, text=True).stdout.strip()
tmp = tempfile.mkdtemp()
env = dict(os.environ, QT_QPA_PLATFORM="offscreen", PULSE_SINK="liquify_bridge_test", LIQUIFY_WEB_REST_MS="4000", LIQUIFY_WEB_DEV="1",
           LIQUIFY_WEB_DATA=tmp + "/data", LIQUIFY_WEB_CACHE=tmp + "/cache",
           LIQUIFY_WEB_TEST_URL=f"http://127.0.0.1:{port}/album/AAAAAAAAAAAAAAAAAAAAAA")
p = subprocess.Popen([BIN], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, text=True, bufsize=1)
state = {}
events = []
# Raw reads, split into lines here: a select() then readline() on the
# buffered pipe left a second line that arrived in the same write unseen
# until more output came (the helper writes ad_start and a state together).
inbuf = [b""]
def pump(secs):
    end = time.time() + secs
    while time.time() < end:
        r, _, _ = select.select([p.stdout], [], [], 0.1)
        if not r: continue
        chunk = os.read(p.stdout.fileno(), 65536)
        if not chunk: return
        inbuf[0] += chunk
        *lines, inbuf[0] = inbuf[0].split(b"\n")
        for line in lines:
            if not line.strip(): continue
            e = json.loads(line); events.append(e)
            if e.get("type") == "state": state.update(e)
def cmd(o): p.stdin.write(json.dumps(o) + "\n"); p.stdin.flush()
ok = True
nev = [0]
def ev(js):
    nev[0] += 1; i = str(nev[0]); cmd({"cmd": "eval", "id": i, "js": js})
    end = time.time() + 5
    while time.time() < end:
        pump(0.1)
        for e in reversed(events):
            if e.get("type") == "eval" and e.get("id") == i: return e.get("result")
    return None
def check(name, cond):
    global ok; ok &= bool(cond); print(("PASS " if cond else "FAIL ") + name)

try:
    pump(6)
    check("ready event", any(e.get("type") == "ready" for e in events))
    check("bridge reports login state", state.get("logged_in") is True)
    check("media handlers captured", {"play", "pause", "nexttrack", "seekto"} <= set(state.get("actions", [])))
    cmd({"cmd": "open", "path": "/track/BBBBBBBBBBBBBBBBBBBBBB", "play": True})
    pump(7)
    # (LIQUIFY_WEB_REST_MS after starting (45 s normally, 4 s here), the player rests on a light page.)
    check("open + play button -> playing", state.get("playback") == "playing" and any(e.get("type") == "started" for e in events))
    check("rests on a light page after starting", state.get("path") == "/preferences")
    check("now-playing metadata", (state.get("meta") or {}).get("title") == "Bridge Test 1")
    si = json.loads(subprocess.run(["pactl", "-f", "json", "list", "sink-inputs"], capture_output=True, text=True).stdout or "[]")
    sinks = {s["index"]: s["name"] for s in json.loads(subprocess.run(["pactl", "-f", "json", "list", "sinks"], capture_output=True, text=True).stdout)}
    ours = [s for s in si if sinks.get(s.get("sink")) == "liquify_bridge_test"]
    check("real audio stream on the (silent) test sink", len(ours) >= 1 and not ours[0].get("corked", True))
    cmd({"cmd": "media", "action": "nexttrack"}); pump(1.5)
    check("next track", (state.get("meta") or {}).get("title") == "Bridge Test 2")
    cmd({"cmd": "media", "action": "seekto", "seekTime": 12}); pump(1.5)
    check("seek", abs(((state.get("pos") or {}).get("position") or 0) - 12) < 1.5)
    cmd({"cmd": "media", "action": "pause"}); pump(1.5)
    check("pause", state.get("playback") == "paused")
    # Play state comes from the player's button, not mediaSession.playbackState.
    cmd({"cmd": "media", "action": "play"}); pump(1.5)
    check("play state from the player's button", state.get("playback") == "playing")
    check("album/artist identity", state.get("album_uri") == "spotify:album:AAAAAAAAAAAAAAAAAAAAAA" and state.get("artist_uris") == ["spotify:artist:RRRRRRRRRRRRRRRRRRRRRR"])
    check("account name", state.get("account") == "Test User")
    # Start a list at an exact row, checking the track expected there.
    row4 = "spotify:track:" + "T4".ljust(22, "x")
    cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": 4, "uri": row4}); pump(3)
    check("started at the clicked row", any(e.get("type") == "started" and e.get("index") == 4 for e in events))
    seen = ((state.get("meta") or {}).get("title"), state.get("track_uri"), state.get("path"))
    check("row's track playing and identified" + ("" if seen[:2] == ("Row 4", row4) else f" (saw {seen})"), seen[:2] == ("Row 4", row4))
    log = lambda: ev("JSON.stringify(__log)")
    count = lambda kind: sum(1 for e in events if e.get("type") == kind)
    seen = json.loads(log() or "[]")
    check("the list's own row, not the Recommended one with that number" + ("" if seen and seen[-1].startswith("row:4") else f" (saw {seen[-3:]})"), bool(seen) and seen[-1].startswith("row:4"))
    # A press Spotify ignores (nothing changes at all) gets one more, later.
    cmd({"cmd": "media", "action": "pause"}); pump(0.5)
    ev("window.ignoreNext = true; 1")
    # (11 s: the test's 4 s rest has left the list by the second press.)
    cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": 6, "uri": "spotify:track:" + "T6".ljust(22, "x")}); pump(11)
    seen = ((state.get("meta") or {}).get("title"), state.get("playback"), count("pressed_again"))
    check("an ignored press is pressed once more" + ("" if seen == ("Row 6", "playing", 1) else f" (saw {seen})"), seen == ("Row 6", "playing", 1))
    # A relinked song (not available here; Spotify plays another version):
    # the list shows it under the other version's ID. It starts at its row at
    # once, without the "playlist changed" wait and notice.
    n_notice = count("notice")
    row5 = "spotify:track:" + "T5".ljust(22, "x")
    cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": 5, "uri": "spotify:track:" + "OR".ljust(22, "x"), "linked": [row5]}); pump(2.5)
    seen = ((state.get("meta") or {}).get("title"), count("notice") - n_notice)
    check("a relinked song starts at its row at once" + ("" if seen == ("Row 5", 0) else f" (saw {seen})"), seen == ("Row 5", 0))
    # A song Liquify asked for alone stops right before its end (30 s here): what comes after
    # it is Liquify's, not Spotify's autoplay. Any other plays to its end.
    for row, alone in ((3, True), (7, False)):
        cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": row, "uri": "spotify:track:" + f"T{row}".ljust(22, "x"), "alone": alone}); pump(2.5)
        cmd({"cmd": "media", "action": "seekto", "seekTime": 28}); pump(3.5)
        seen = ev("[a.paused, a.ended, a.currentTime > 29.2].join()")
        check(f"a song played {'alone stops before its end' if alone else 'in a list plays to its end'}" + ("" if seen == f"true,{str(not alone).lower()},true" else f" (saw {seen})"), seen == f"true,{str(not alone).lower()},true")
    # A list started with its play button from another list's page: the old
    # page is still showing for a moment after the address changes (live:
    # the old list was started or paused); the press waits for the new one.
    q = "/playlist/" + "Q" * 22
    cmd({"cmd": "open", "path": q, "play": True}); pump(4)
    seen = json.loads(log() or "[]")
    check("a list's play button is pressed on its own page" + ("" if seen and seen[-1] == "pb@List QQQQ" else f" (saw {seen[-3:]})"), bool(seen) and seen[-1] == "pb@List QQQQ")
    # Playing it again while it plays: its button says Pause, so it isn't pressed.
    n0 = len(seen)
    cmd({"cmd": "open", "path": q, "play": True}); pump(2)

    seen = json.loads(log() or "[]")
    check("a list that's playing isn't paused by playing it again" + ("" if len(seen) == n0 and state.get("playback") == "playing" else f" (saw {seen[n0:]} {state.get('playback')})"), len(seen) == n0 and state.get("playback") == "playing" and any(e.get("type") == "started" and e.get("already") for e in events))
    # An advertisement (track 3 in the fixture): flagged, skip controls off.
    cmd({"cmd": "media", "action": "nexttrack"}); pump(1.5)  # fixture track 3 = an ad
    seen = (state.get("ad"), state.get("album_uri"), (state.get("meta") or {}).get("title"), ev("track"), ev("document.getElementById('npw').getAttribute('aria-label')"), ev("JSON.stringify(window.__liquify && [document.getElementById('fwd').disabled])"))
    check("ad detected" + ("" if seen[:2] == (True, None) else f" (saw {seen} {[e for e in events if e.get('type') == 'bridge_error']})"), seen[:2] == (True, None))
    check("Spotify's disabled controls during an ad", (state.get("controls") or {}).get("next") is False and (state.get("controls") or {}).get("prev") is False)
    cmd({"cmd": "media", "action": "nexttrack"}); pump(1.5)  # track 4: music again
    check("ad over", state.get("ad") is False and (state.get("controls") or {}).get("next") is True)
    # A pause while a start is still on its way (the listener switched to
    # local music before Spotify got to the row) cancels that start, and
    # pausing with nothing to pause is not an error.
    cmd({"cmd": "media", "action": "pause"}); pump(1.5)
    count = lambda kind: sum(1 for e in events if e.get("type") == kind)
    started0, errors0 = count("started"), count("error")
    cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": 2})
    cmd({"cmd": "media", "action": "pause"}); pump(6)
    seen = (count("started") - started0, state.get("playback"), state.get("path"))
    check("pause cancels a start still on its way" + ("" if seen[:2] == (0, "paused") else f" (saw {seen})"), seen[:2] == (0, "paused"))
    check("that pause raises no error", count("error") == errors0)
    # Spotify can undo a start while it settles it (live: playing at 0:00,
    # then paused): the bridge presses play once more...
    undo = "/track/" + "U" * 22
    cmd({"cmd": "open", "path": undo, "play": True}); pump(5)
    seen = (state.get("playback"), count("resumed"), (state.get("meta") or {}).get("title"), (state.get("pos") or {}).get("position"))
    check("a start Spotify undoes plays again" + ("" if seen[:2] == ("playing", 1) else f" (saw {seen})"), seen[:2] == ("playing", 1))
    # ...but a pause Liquify asks for right after a start stays a pause. (This
    # also caught a stale navigation fallback reloading the page onto an
    # old path when a start followed the previous start's rest.)
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    cmd({"cmd": "open", "path": "/track/" + "V" * 22, "play": True}); pump(1.5)
    cmd({"cmd": "media", "action": "pause"}); pump(5)
    seen = (state.get("playback"), count("resumed"), count("started") - started0)
    check("a pause asked for right after a start is kept" + ("" if seen[:2] == ("paused", 1) else f" (saw {seen})"), seen[:2] == ("paused", 1))
    # A start that takes Spotify seconds: nothing is pressed meanwhile (a
    # press then resumed the previous song, seen live on a cold start).
    resumed0 = count("resumed")
    cmd({"cmd": "open", "path": "/track/" + "S" * 22, "play": True}); pump(3)
    early = state.get("playback")
    pump(4)
    seen = (early, state.get("playback"), (state.get("meta") or {}).get("title"), count("resumed") - resumed0)
    check("a slow start isn't pre-empted by the previous song" + ("" if seen == ("paused", "playing", "Bridge Test 7", 0) else f" (saw {seen})"), seen == ("paused", "playing", "Bridge Test 7", 0))
    # Shuffle asked for with a start: Spotify keeps shuffle per list, so it
    # is pressed once the new list is in, not on the one before.
    cmd({"cmd": "open", "path": "/playlist/" + "W" * 22, "play": True, "index": 1, "uri": "spotify:track:" + "T1".ljust(22, "x")})
    cmd({"cmd": "shuffle", "on": True}); pump(4)
    seen = json.loads(log() or "[]")
    order = [x.split("@")[0] for x in seen if x.startswith(("row:1@List WWWW", "shuffle@", "alt-s@"))][-2:]
    check("shuffle with a start is set after the start" + ("" if order == ["row:1", "alt-s"] else f" (saw {seen[-4:]})"), order == ["row:1", "alt-s"])
    cmd({"cmd": "shuffle", "on": False}); pump(2.5)
    # Shuffle and repeat with the player's own buttons, read back from them.
    cmd({"cmd": "shuffle", "on": True}); pump(1.5)
    check("shuffle on", state.get("shuffle") is True)
    cmd({"cmd": "shuffle", "on": False}); pump(2)
    check("shuffle off in one step (no Smart Shuffle on the way)", state.get("shuffle") is False and ev("shuffleMode") == 0 and "shuffle@" not in "".join(json.loads(log() or "[]")[-3:]))
    pump(2.5)   # (the bridge watches a while for Spotify undoing it)
    ev("shuffleMode = 1; document.getElementById('shuf').click(); 1"); pump(1.2)
    check("Smart Shuffle counts as on", state.get("shuffle") is True)
    check("Smart Shuffle reported as such", state.get("smart") is True and state.get("smart_ok") is True)
    cmd({"cmd": "shuffle", "on": False}); pump(1.5)
    check("off from Smart Shuffle in one press", state.get("shuffle") is False and ev("shuffleMode") == 0)
    # Smart Shuffle asked for: from off, the shortcut to shuffle, then the
    # button on to Smart Shuffle (the shortcut only toggles plain shuffle).
    pump(2.5)
    cmd({"cmd": "shuffle", "on": True, "smart": True}); pump(6)
    seen = (state.get("shuffle"), state.get("smart"), ev("shuffleMode"))
    check("Smart Shuffle on from off" + ("" if seen == (True, True, 2) else f" (saw {seen})"), seen == (True, True, 2))
    cmd({"cmd": "shuffle", "on": True, "smart": False}); pump(6)
    seen = (state.get("shuffle"), state.get("smart"), ev("shuffleMode"))
    check("back to plain shuffle from Smart Shuffle" + ("" if seen == (True, False, 1) else f" (saw {seen})"), seen == (True, False, 1))
    # A list without Smart Shuffle: shuffled instead, and said so.
    cmd({"cmd": "shuffle", "on": False}); pump(3)
    ev("noSmart = true; 1")
    n_notice = count("notice")
    cmd({"cmd": "shuffle", "on": True, "smart": True}); pump(8)
    seen = (state.get("shuffle"), state.get("smart"), state.get("smart_ok"), count("notice") - n_notice)
    check("no Smart Shuffle on this list: plain shuffle, said once" + ("" if seen == (True, False, False, 1) else f" (saw {seen})"), seen == (True, False, False, 1))
    cmd({"cmd": "shuffle", "on": False}); pump(3)
    ev("noSmart = false; 1")
    # A player that ignores the shortcut: the button still does it (here
    # through Smart Shuffle, a press settling at a time).
    ev("noKeys = true; 1")
    cmd({"cmd": "shuffle", "on": True}); pump(4)
    cmd({"cmd": "shuffle", "on": False}); pump(5)
    seen = (state.get("shuffle"), ev("shuffleMode"))
    check("without the shortcut, the button" + ("" if seen == (False, 0) else f" (saw {seen})"), seen == (False, 0))
    cmd({"cmd": "repeat", "mode": "one"}); pump(2)
    check("repeat one (two presses)" + ("" if state.get("repeat") == "one" else f" (saw {state.get('repeat')})"), state.get("repeat") == "one")
    cmd({"cmd": "repeat", "mode": "all"}); pump(2.5)
    check("repeat all (round the cycle)" + ("" if state.get("repeat") == "all" else f" (saw {state.get('repeat')})"), state.get("repeat") == "all")
    cmd({"cmd": "repeat", "mode": "off"}); pump(1.5)
    check("repeat off", state.get("repeat") == "off")
    # A song whose clock stops while it plays (playback rate 0 here) is
    # nudged after 12 s.
    cmd({"cmd": "media", "action": "play"}); pump(1)
    ev("track = 2; meta(); a.currentTime = 5; a.play(); a.playbackRate = 0; 1"); pump(14)
    seen = (count("stall"), count("stall_reload"))
    check("a song that stops moving is nudged" + ("" if seen == (1, 0) else f" (saw {seen})"), seen == (1, 0))
    ev("a.playbackRate = 1; 1"); pump(1)
    # Ad blocker (on only when switched on): an ad that still plays is
    # muted and run to its end; the sound is back for the next song.
    ev("track = 2; meta(); a.currentTime = 0; a.play(); 1"); pump(1)
    cmd({"cmd": "adblock", "on": True}); pump(0.5)
    cmd({"cmd": "media", "action": "nexttrack"}); pump(2)
    seen = (count("ad_start"), ev("a.muted"), ev("a.currentTime"))
    check("an ad that gets through is muted and skipped" + ("" if seen[0] >= 1 and seen[1] is True and (seen[2] or 0) > 25 else f" (saw {seen})"), seen[0] >= 1 and seen[1] is True and (seen[2] or 0) > 25)
    cmd({"cmd": "media", "action": "nexttrack"}); pump(1.5)
    check("sound back after the ad", ev("a.muted") is False)
    # An audio ad as the live player plays one (an MP3 in its own media
    # element): swapped for half a second of silence, so it ends at once
    # and the player moves on; the page still reads back the address it set.
    ev("playAd()"); pump(3)
    seen = (count("ad_swapped"), "ad-ended" in "".join(json.loads(log() or "[]")[-3:]), ev("adEl.src").startswith("https://adstudio"), ev("adEl.currentSrc").startswith("blob:"), (state.get("meta") or {}).get("title"), state.get("ad"))
    check("an ad's audio is swapped for silence and ends at once" + ("" if seen == (1, True, True, True, "Bridge Test 4", False) else f" (saw {seen})"), seen == (1, True, True, True, "Bridge Test 4", False))
    # An ad whose end the player misses (live: its silence ended, the player
    # stayed "playing" on the ad): the silence is played again, so the end is heard.
    ev("playAdMissed(false)"); pump(4)
    seen = (count("ad_replay"), (state.get("meta") or {}).get("title"), state.get("ad"), "ad-ended-again" in "".join(json.loads(log() or "[]")[-4:]))
    check("an ad whose end the player missed ends again" + ("" if seen == (1, "Bridge Test 4", False, True) else f" (saw {seen} {json.loads(log() or '[]')[-8:]} {[e['type'] for e in events if e.get('type','').startswith('ad_')][-8:]})"), seen == (1, "Bridge Test 4", False, True))
    # ...and when the player ignores that too: pause and play on its own controls.
    ev("playAdMissed(true)"); pump(8)
    seen = (count("ad_kick"), (state.get("meta") or {}).get("title"), state.get("ad"), "ad-kick" in "".join(json.loads(log() or "[]")[-4:]))
    check("an ad still stuck gets pause and play" + ("" if seen[0] >= 1 and seen[1:] == ("Bridge Test 4", False, True) else f" (saw {seen} {json.loads(log() or '[]')[-8:]} {[e['type'] for e in events if e.get('type','').startswith('ad_')][-8:]})"), seen[0] >= 1 and seen[1:] == ("Bridge Test 4", False, True))
    # No false alarms: a title with "Sponsored" in it, and a song whose
    # links are missing for a moment while it loads (seen live: a new song
    # counted as an ad and was muted), are songs.
    starts0 = count("ad_start")
    ev("track = 4; meta(); document.getElementById('npw').setAttribute('aria-label', 'Now playing: Sponsored by Liquify'); a.currentTime = 0; a.play(); 1"); pump(1.5)
    ev("document.getElementById('albumlink').removeAttribute('href'); document.getElementById('artistlink').removeAttribute('href'); setTimeout(() => meta(), 1000); 1"); pump(2.5)
    seen = (count("ad_start") - starts0, state.get("ad"), ev("a.muted"))
    check("songs aren't taken for ads" + ("" if seen == (0, False, False) else f" (saw {seen})"), seen == (0, False, False))
    # An ad marked the way the live player marks one: muted, run to its end.
    ev("adStyle = 'marked'; track = 3; meta(); a.currentTime = 0; a.play(); 1"); pump(2)
    seen = (count("ad_start") - starts0, state.get("ad"), ev("a.muted"), ev("a.currentTime"))
    check("Spotify's own ad marker" + ("" if seen[:3] == (1, True, True) and (seen[3] or 0) > 25 else f" (saw {seen})"), seen[:3] == (1, True, True) and (seen[3] or 0) > 25)
    # An ad the player leaves paused (the listener didn't pause it): the
    # bridge presses play.
    ev("a.currentTime = 2; a.play(); 1"); pump(1)
    ev("a.pause(); 1"); pump(9)
    seen = (count("ad_stuck"), count("ad_press_play"), ev("a.paused"))
    check("a paused ad gets play pressed" + ("" if seen[1] >= 1 and seen[2] is False else f" (saw {seen})"), seen[1] >= 1 and seen[2] is False)
    # ...but one the listener paused stays paused.
    presses0 = count("ad_press_play")
    cmd({"cmd": "media", "action": "pause"}); pump(9)
    seen = (count("ad_press_play") - presses0, ev("a.paused"))
    check("an ad the listener paused stays paused" + ("" if seen == (0, True) else f" (saw {seen})"), seen == (0, True))
    cmd({"cmd": "media", "action": "nexttrack"}); pump(1.5)
    check("ad break over, sound back", state.get("ad") is False and ev("a.muted") is False and count("ad_end") >= 1)
    # An ad that can't go on at all: after 30 s the page reloads and plays on.
    ev("stuck = true; track = 3; meta(); a.currentTime = 2; a.play(); setTimeout(() => a.pause(), 300); 1"); pump(40)
    seen = (count("ad_reload"), count("ad_resumed"), state.get("playback"), state.get("ad"))
    check("a stuck ad reloads the page, which plays on" + ("" if seen == (1, 1, "playing", False) else f" (saw {seen})"), seen == (1, 1, "playing", False))
    cmd({"cmd": "adblock", "on": False}); pump(0.5)
    check("blocker off reported", any(e.get("type") == "adblock" and e.get("on") is False for e in events))
    seen = ev("(() => { const v = document.createElement('video'); v.preload = 'none'; v.src = 'https://adstudio-assets.scdn.co/mp3/' + '1'.repeat(40) + '.mp3'; return v.currentSrc + '|' + v.getAttribute('src'); })()")
    check("with the blocker off an ad's audio is left alone" + ("" if "blob:" not in (seen or "") else f" (saw {seen})"), "blob:" not in (seen or "") and "adstudio" in (seen or ""))
    # Play after Liquify stopped the idle player: a new one resumes. Spotify
    # restored the same song (paused elsewhere): sought to where Liquify was, played.
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("track = 9; title = 'Bridge Test 9'; meta(); a.currentTime = 4; a.pause(); pos(); 1"); pump(1)
    n_started = count("started")
    cmd({"cmd": "resume", "title": "Bridge Test 9", "pos": 21.5, "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "index": 7, "uri": "spotify:track:" + "T7".ljust(22, "x"), "linked": []}); pump(2.5)
    seen = ((state.get("meta") or {}).get("title"), state.get("playback"), round(((state.get("pos") or {}).get("position") or 0)), count("started") - n_started)
    check("resume: the restored song plays on from where it was" + ("" if seen[:2] == ("Bridge Test 9", "playing") and 21 <= seen[2] <= 25 and seen[3] == 1 else f" (saw {seen})"), seen[:2] == ("Bridge Test 9", "playing") and 21 <= seen[2] <= 25 and seen[3] == 1)
    # Spotify restored another song: the one wanted starts in its list, then the seek.
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("track = 2; title = 'Bridge Test 2'; meta(); a.currentTime = 0; a.pause(); pos(); 1"); pump(1)
    cmd({"cmd": "resume", "title": "Row 7", "pos": 15, "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "index": 7, "uri": "spotify:track:" + "T7".ljust(22, "x"), "linked": []}); pump(5)
    seen = ((state.get("meta") or {}).get("title"), state.get("playback"), round(((state.get("pos") or {}).get("position") or 0)))
    check("resume: another song restored, so the wanted one starts in its list and is sought" + ("" if seen[:2] == ("Row 7", "playing") and 15 <= seen[2] <= 20 else f" (saw {seen})"), seen[:2] == ("Row 7", "playing") and 15 <= seen[2] <= 20)
    # Someone is at Liquify (pre-warm): the restored song is made ready (sought
    # while paused), nothing plays; play then starts it at once.
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("track = 8; title = 'Bridge Test 8'; meta(); a.currentTime = 0; a.pause(); pos(); 1"); pump(1)
    cmd({"cmd": "resume", "prime": True, "title": "Bridge Test 8", "pos": 17, "linked": []}); pump(2)
    pr = [e for e in events if e.get("type") == "primed"]
    # (The fixture's reported position runs on while paused: its audio is read instead.)
    seen = (state.get("playback"), ev("a.paused"), round(ev("a.currentTime") or 0), pr[-1].get("same") if pr else None)
    check("prime: the restored song is sought while paused, and doesn't play" + ("" if seen == ("paused", True, 17, True) else f" (saw {seen})"), seen == ("paused", True, 17, True))
    cmd({"cmd": "resume", "title": "Bridge Test 8", "pos": 17, "linked": []}); pump(1)
    seen = (state.get("playback"), round(((state.get("pos") or {}).get("position") or 0)))
    check("prime then play: plays from there" + ("" if seen[0] == "playing" and 17 <= seen[1] <= 19 else f" (saw {seen})"), seen[0] == "playing" and 17 <= seen[1] <= 19)
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    n_pr = count("primed")
    cmd({"cmd": "resume", "prime": True, "title": "Something Else", "pos": 40, "linked": []}); pump(6)
    pr = [e for e in events if e.get("type") == "primed"]
    seen = (state.get("playback"), ev("a.paused"), round(ev("a.currentTime") or 0), count("primed") - n_pr, pr[-1].get("same") if pr else None)
    check("prime: another song restored is left alone and said" + ("" if seen[:2] == ("paused", True) and seen[2] < 30 and seen[2] != 40 and seen[3:] == (1, False) else f" (saw {seen})"), seen[:2] == ("paused", True) and seen[2] != 40 and seen[3:] == (1, False))
    # A pause pressed while a resume waits for the player cancels it.
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("window.__holdPlay = R0 = window.__liquify.handlers.play; window.__liquify.handlers.play = null; 1")
    cmd({"cmd": "resume", "title": "Row 7", "pos": 30, "linked": []}); pump(0.6)
    cmd({"cmd": "media", "action": "pause"}); pump(0.3)
    ev("window.__liquify.handlers.play = window.__holdPlay; 1"); pump(2)
    check("resume: a pause meanwhile cancels it" + ("" if state.get("playback") == "paused" else f" (saw {state.get('playback')})"), state.get("playback") == "paused")
    # A pause pressed while Spotify still carries out an earlier play: that late play is paused again.
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("playDelay = 2500; 1")
    cmd({"cmd": "media", "action": "play"}); pump(0.8)
    cmd({"cmd": "media", "action": "pause"}); pump(4.5)
    ev("playDelay = 0; 1")
    seen = (ev("a.paused"), state.get("playback"), count("late_play_paused"))
    check("a pause isn't undone by a play Spotify carries out late" + ("" if seen[:2] == (True, "paused") and seen[2] >= 1 else f" (saw {seen})"), seen[:2] == (True, "paused") and seen[2] >= 1)
    # A start sent right as the page loads waits for Spotify's session restore
    # (live, a row pressed before it was undone by it and the old song played).
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("sessionStorage.setItem('restoreTest', '1'); setTimeout(() => location.reload(), 50); 1"); pump(0.8)
    cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": 3, "uri": "spotify:track:" + "T3".ljust(22, "x")}); pump(5)
    seen = json.loads(log() or "[]")
    order = [x.split("@")[0] for x in seen if x.startswith("restored") or x.startswith("row:3")]
    check("a start right after loading waits for the session restore" + ("" if order[:2] == ["restored", "row:3"] and (state.get("meta") or {}).get("title") == "Row 3" else f" (saw {order} {(state.get('meta') or {}).get('title')})"), order[:2] == ["restored", "row:3"] and (state.get("meta") or {}).get("title") == "Row 3")
    # Another device plays (this page is only a remote for it): a play here
    # brings the playback here first, then plays here (live, Dec 2026: the
    # phone's Liquify "played" a song while the PC's played it).
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("setRemote('Web Player (Chrome)'); 1"); pump(1)
    check("another device playing is noticed", any(e.get("type") == "remote" and e.get("device") == "Web Player (Chrome)" for e in events))
    n0 = len(json.loads(log() or "[]"))
    cmd({"cmd": "media", "action": "play"}); pump(3)
    seen = [x.split("@")[0] for x in json.loads(log() or "[]")[n0:]]
    good = "transfer" in seen and "remote:play" not in seen and state.get("playback") == "playing" and ev("a.paused") is False and count("took_over") == 1
    check("play brings the playback here, then plays here" + ("" if good else f" (saw {seen} {state.get('playback')} {count('took_over')})"), good)
    # Getting ready ahead of play never touches another device's song.
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    ev("setRemote('Phone'); 1"); pump(0.6)
    t0 = ev("a.currentTime") or 0
    n0 = len(json.loads(log() or "[]"))
    n_pr = count("primed")
    cmd({"cmd": "resume", "prime": True, "title": (state.get("meta") or {}).get("title") or "", "pos": 25, "linked": []}); pump(3)
    seen = [x.split("@")[0] for x in json.loads(log() or "[]")[n0:]]
    pr = [e for e in events if e.get("type") == "primed"]
    good = count("primed") - n_pr == 1 and pr[-1].get("remote") == "Phone" and pr[-1].get("same") is None and not seen and abs((ev("a.currentTime") or 0) - t0) < 1
    check("getting ready leaves another device's song alone" + ("" if good else f" (saw {seen} {pr[-1:]} {t0} {ev('a.currentTime')})"), good)
    # A start of a row while another device plays: brought here, then the row.
    n0 = len(json.loads(log() or "[]"))
    row2 = "spotify:track:" + "T2".ljust(22, "x")
    cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": 2, "uri": row2}); pump(5)
    seen = [x.split("@")[0] for x in json.loads(log() or "[]")[n0:]]
    good = seen[-2:] == ["transfer", "row:2"] and not any(x.startswith("remote:") for x in seen) and (state.get("meta") or {}).get("title") == "Row 2" and state.get("playback") == "playing"
    check("a start brings the playback here, then starts here" + ("" if good else f" (saw {seen} {(state.get('meta') or {}).get('title')})"), good)
    # Pause goes wherever it plays (what Liquify shows).
    ev("setRemote('Phone'); 1"); pump(0.6)
    n0 = len(json.loads(log() or "[]"))
    cmd({"cmd": "media", "action": "pause"}); pump(1)
    seen = [x.split("@")[0] for x in json.loads(log() or "[]")[n0:]]
    check("pause goes to the device that plays" + ("" if seen == ["remote:pause"] else f" (saw {seen})"), seen == ["remote:pause"])
    ev("setRemote(null); 1"); pump(0.6)
    # Through the page's own interface: only the song asked for is heard.
    ev("fakeApi(); 1"); pump(6)   # (it looks for one every 5 s)
    def starts(name, want, then=(), gap=0.0, undo=False):
        ev(f"oldList({str(undo).lower()}); 1"); pump(0.5)
        ev(f"undoNext = {str(undo).lower()}; if (undoNext) navigator.mediaSession.metadata = null; heardRows.length = 0; 1")
        cmd({"cmd": "open", "path": "/playlist/PPPPPPPPPPPPPPPPPPPPPP", "play": True, "index": 2, "uri": "spotify:track:" + "N2".ljust(22, "x")})
        pump(gap)
        for x in then: cmd({"cmd": "media", "action": x}); pump(0.1)
        pump(6)
        rows = json.loads(ev("JSON.stringify(heardRows)") or "[]")
        if not undo and rows[:1] == ["Row O0"]: rows = rows[1:]   # (what played before, until the click)
        good = rows[-1:] == [want] and not any(x.startswith("Row O") for x in rows)
        check(name + ("" if good else f" (heard {rows})"), good)
    starts("a start through the interface", "Row N2")
    starts("Next right after a pick goes on from it", "Row N3", ["nexttrack"])
    starts("three quick Nexts all count", "Row N5", ["nexttrack"] * 3)
    ev("location.reload(); 1"); pump(5); ev("fakeApi(); 1"); pump(1)
    starts("the last session put back over a start isn't played", "Row N2", undo=True)
    errs = [e.get("message") for e in events if e.get("type") == "bridge_error"]
    check("no bridge errors" + ("" if not errs else f" ({errs})"), not errs)
    cmd({"cmd": "open", "path": "/../../etc/passwd", "play": True}); pump(1)
    check("rejects bad paths", any(e.get("type") == "error" and e.get("message") == "bad path" for e in events))
finally:
    cmd({"cmd": "quit"})
    try: p.wait(5)
    except Exception: p.kill()
    if mod: subprocess.run(["pactl", "unload-module", mod])
    srv.shutdown()
print("ALL PASS" if ok else "SOME FAILED")
sys.exit(0 if ok else 1)
