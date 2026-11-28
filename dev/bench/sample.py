#!/usr/bin/env python3
# sample.py <exe path> <out file> [start delay s] [duration s]
# Poor man's profiler for the bench: finds the running Liquify whose /proc exe is
# <exe path> (run it with LIQUIFY_ALLOW_PTRACE=1) and snapshots its main thread
# with eu-stack as fast as it can. Aggregate with: sample.py --report <out file>.
import os, sys, time, subprocess, collections, re

def report(path, top=45):
    samples = open(path).read().split("\n=====\n")
    samples = [s for s in samples if s.strip()]
    incl, self_ = collections.Counter(), collections.Counter()
    for s in samples:
        names = []
        for line in s.splitlines():
            m = re.match(r"#\d+\s+0x[0-9a-f]+\s+(?:- 1\s+)?(.*)", line.strip())
            if m:
                n = re.sub(r"::h[0-9a-f]{16}$", "", m.group(1).strip())
                n = re.sub(r"<[^<>]*>", "<>", n) if len(n) > 140 else n
                names.append(n[:160])
        if not names:
            continue
        self_[names[0]] += 1
        for n in set(names):
            incl[n] += 1
    n = len(samples)
    print(f"{n} samples\n--- inclusive")
    for k, v in incl.most_common(top):
        print(f"{100*v/n:5.1f}%  {k}")
    print("--- self")
    for k, v in self_.most_common(25):
        print(f"{100*v/n:5.1f}%  {k}")

if sys.argv[1] == "--report":
    report(sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 45)
    raise SystemExit
exe, out = os.path.realpath(sys.argv[1]), sys.argv[2]
delay = float(sys.argv[3]) if len(sys.argv) > 3 else 0
dur = float(sys.argv[4]) if len(sys.argv) > 4 else 10
pid = None
for _ in range(400):
    for p in os.listdir("/proc"):
        if p.isdigit():
            try:
                if os.readlink(f"/proc/{p}/exe") == exe:
                    pid = int(p)
            except OSError:
                pass
    if pid:
        break
    time.sleep(0.05)
if not pid:
    raise SystemExit("no process")
time.sleep(delay)
t0 = time.time()
with open(out, "w") as f:
    while time.time() - t0 < dur:
        r = subprocess.run(["eu-stack", "-p", str(pid), "-1", "-i", "-n", "80"], capture_output=True, text=True)
        if r.returncode == 2 and not os.path.exists(f"/proc/{pid}"):
            break
        f.write(r.stdout + "\n=====\n")
