# Bench harness (nested KWin, isolated profile)

    python3 seed.py music            # 144 silent tagged MP3s with covers (needs ffmpeg + Pillow)
    python3 run.py <name> <liquify binary> --env LIQUIFY_TEST_...=... --samples 1,8 [--geo 1600x1000]

run.py keeps an isolated profile in ./profile, writes logs/<name>.log (+ .json with RSS/PSS/CPU samples).
inner.py waits KWIN_SETTLE (2.5 s) after the socket appears: launching earlier adds ~1 s to "first frame".
Resize benchmark: LIQUIFY_FRAME_STATS=1 LIQUIFY_TEST_RESIZE=<steps>[@ms] LIQUIFY_TEST_QUIT=1.
Page switches: LIQUIFY_TEST_NAVLOOP=<n> (Home ↔ Local, 700 ms apart, then quits). Tray: LIQUIFY_TEST_HIDE=<ms>.
Playback cost: LIQUIFY_TEST_PLAY='local#<row>' with PULSE_SINK=<null sink> (pactl load-module module-null-sink …)
and LIQUIFY_FRAME_STATS=verbose, which logs frames/s, render ms and position ticks every 5 s.
LIQUIFY_FRAME_STATS=frames logs every frame's CPU ms and the window size (with LIQUIFY_TEST_UI steps
in the same log, each action's frames; with LIQUIFY_FBO_LOG=1, the surfaces each frame creates).
Song change: LIQUIFY_TEST_UI=next@<ms> (rows 11→12 cross an album, so the cover changes too).

Profiling (build with `cargo build --profile profiling`; run Liquify with LIQUIFY_ALLOW_PTRACE=1 so a
non-parent may attach, Yama ptrace_scope is 1 here):

    gdb -q -p <pid> -batch -x gdbsample.py      # env SAMPLE_OUT, SAMPLE_SECS, SAMPLE_HZ (≈75 samples/s)
    python3 sample.py <exe> <out> <delay> <secs> # eu-stack instead (≈4 samples/s)
    python3 sample.py --report <out> [top]       # inclusive and self counts of either

The gdb sampler interrupts the process to take each sample, so frame timings measured at the same
time are meaningless (use separate runs for those). LIQUIFY_FBO_LOG=1 lists every framebuffer,
transient image and shadow created (with RUST_LOG=warn,liquify=info,femtovg=info).
