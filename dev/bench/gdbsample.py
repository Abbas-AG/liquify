# gdb -p <pid> -batch -x gdbsample.py   (env: SAMPLE_OUT, SAMPLE_SECS, SAMPLE_HZ)
# Persistent-attach poor man's profiler: a thread interrupts the inferior with
# SIGINT (not passed on) at SAMPLE_HZ while gdb's `continue` blocks; each stop
# records the main thread's backtrace. Report with: sample.py --report <out>.
import gdb, os, signal, time

out = open(os.environ.get("SAMPLE_OUT", "gdb.samples"), "w")
secs = float(os.environ.get("SAMPLE_SECS", "10"))
hz = float(os.environ.get("SAMPLE_HZ", "100"))
pid = gdb.selected_inferior().pid
for cmd in ("set pagination off", "set print frame-arguments none", "set print entry-values no",
            "handle SIGINT stop print nopass", "handle SIGPIPE nostop noprint pass",
            "handle SIG32 nostop noprint pass", "handle SIG33 nostop noprint pass",
            "handle SIG34 nostop noprint pass", "handle SIGUSR1 nostop noprint pass",
            "handle SIGUSR2 nostop noprint pass", "handle SIGCHLD nostop noprint pass"):
    gdb.execute(cmd)
# The ticker is its own process: gdb holds Python's lock while `continue`
# blocks, so a thread here would never run. One byte per resume.
import subprocess, sys
tick = subprocess.Popen([sys.executable if sys.executable and "python" in sys.executable else "python3", "-I", "-c",
    "import os,sys,time,signal\npid=int(sys.argv[1]);d=1.0/float(sys.argv[2])\n"
    "while sys.stdin.buffer.read(1):\n time.sleep(d)\n try: os.kill(pid,signal.SIGINT)\n except ProcessLookupError: break\n",
    str(pid), str(hz)], stdin=subprocess.PIPE)
t0 = time.time()
n = 0
while time.time() - t0 < secs:
    try:
        threads = gdb.selected_inferior().threads()
        if not threads:
            break
        main = min(threads, key=lambda t: t.num)
        main.switch()
        lines = []
        f = gdb.newest_frame()
        i = 0
        while f is not None and i < 70:
            name = f.name() or "??"
            lines.append(f"#{i} 0x{f.pc():x} {name}")
            f = f.older()
            i += 1
        out.write("\n".join(lines) + "\n=====\n")
        n += 1
        tick.stdin.write(b"x"); tick.stdin.flush()
        gdb.execute("continue", to_string=True)
    except gdb.error as e:
        print("gdb error:", e)
        break
tick.stdin.close()
out.close()
try:
    gdb.execute("detach")
except gdb.error:
    pass
print(f"{n} samples")
