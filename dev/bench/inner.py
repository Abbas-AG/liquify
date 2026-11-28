#!/usr/bin/env python3
# Runs inside dbus-run-session: nested KWin (virtual) + Liquify with an isolated profile.
# argv: <liquify bin> <profile dir> <log file> <json env> <sample spec "t1,t2,..."> <W>x<H>
import os, sys, json, subprocess, time, signal
binp, prof, logf, envj, samples, geo = sys.argv[1:7]
W, H = geo.split("x")
sock = "rtp%d" % os.getpid()
rt = "/run/user/1000"
kw = subprocess.Popen(["kwin_wayland", "--virtual", "--no-lockscreen", "--width", W, "--height", H, "--socket", sock],
                      stdout=open(logf + ".kwin", "w"), stderr=subprocess.STDOUT)
for _ in range(100):
    if os.path.exists(os.path.join(rt, sock)): break
    time.sleep(0.05)
time.sleep(float(os.environ.get("KWIN_SETTLE", "2.5")))
env = dict(os.environ)
for k in ("DISPLAY",): env.pop(k, None)
env.update({"WAYLAND_DISPLAY": sock, "XDG_CONFIG_HOME": prof + "/config", "XDG_DATA_HOME": prof + "/data",
            "XDG_CACHE_HOME": prof + "/cache", "XDG_STATE_HOME": prof + "/state", "LIQUIFY_INSTANCE": "perf" + str(os.getpid()),
            "RUST_LOG": "warn,liquify=info"})
env.update(json.loads(envj))
t0 = time.time()
p = subprocess.Popen([binp], env=env, stdout=open(logf, "w"), stderr=subprocess.STDOUT)
res = {"samples": []}
def mem(pid):
    d = {}
    try:
        for line in open(f"/proc/{pid}/smaps_rollup"):
            k, v = line.split(":", 1)
            if k in ("Rss", "Pss", "Private_Dirty", "Private_Clean", "Anonymous"): d[k] = int(v.split()[0]) // 1024
        st = open(f"/proc/{pid}/stat").read().split(")")[-1].split()
        d["cpu_s"] = (int(st[11]) + int(st[12])) / os.sysconf("SC_CLK_TCK")
        d["threads"] = int(st[17])
    except Exception as e:
        d["err"] = str(e)
    return d
for t in [float(x) for x in samples.split(",") if x]:
    while time.time() - t0 < t and p.poll() is None: time.sleep(0.02)
    if p.poll() is not None: break
    m = mem(p.pid); m["t"] = t; res["samples"].append(m)
try: p.wait(timeout=120)
except subprocess.TimeoutExpired: p.send_signal(signal.SIGTERM); p.wait(10)
res["exit"] = p.returncode; res["wall"] = round(time.time() - t0, 2)
kw.terminate()
try: kw.wait(10)
except Exception: kw.kill()
open(logf + ".json", "w").write(json.dumps(res))
