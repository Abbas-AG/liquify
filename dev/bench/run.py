#!/usr/bin/env python3
# run.py <name> <bin> [--env K=V ...] [--samples 3,10] [--geo 1600x1000] [--fresh-cache]
import os, sys, json, subprocess, shutil
H = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
name, binp = args[0], args[1]
env, samples, geo, fresh = {}, "", "1600x1000", False
i = 2
while i < len(args):
    a = args[i]
    if a == "--env": k, v = args[i+1].split("=", 1); env[k] = v; i += 2
    elif a == "--samples": samples = args[i+1]; i += 2
    elif a == "--geo": geo = args[i+1]; i += 2
    elif a == "--fresh-cache": fresh = True; i += 1
    else: raise SystemExit("bad arg " + a)
prof = os.path.join(H, "profile")
os.makedirs(prof + "/config/liquify", exist_ok=True)
if fresh: shutil.rmtree(prof + "/cache", ignore_errors=True)
st = prof + "/config/liquify/settings.json"
s = {"music_dirs": [H + "/music"], "import_dir": H + "/music", "window_width": 1280, "window_height": 900,
     "notifications": False, "close_to_tray": False, "webplayer_idle_minutes": 0}
if os.path.exists(st):
    old = json.load(open(st)); old.update({k: s[k] for k in ("music_dirs", "import_dir", "notifications", "close_to_tray")}); old["window_width"]=1280; old["window_height"]=900; s = old
json.dump(s, open(st, "w"))
log = os.path.join(H, "logs", name + ".log"); os.makedirs(os.path.dirname(log), exist_ok=True)
subprocess.run(["dbus-run-session", "--", sys.executable, "-I", H + "/inner.py", binp, prof, log, json.dumps(env), samples, geo],
               stdout=open(log + ".dbus", "w"), stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL)
print(open(log + ".json").read() if os.path.exists(log + ".json") else "no json")
