# An 8 GB NVIDIA card under Proton: what was measured

This is foxhole's own page. Everything on it was measured on one machine:
Fedora, Xeon W-1390P (8 cores), 62 GB RAM, GeForce RTX 5060 (8 GB), NVIDIA
driver 620.73.04, GE-Proton11-14, the title as a Series S at 1920x1080.
Nothing here has been run on Windows or on an AMD card.

The runs were started by a script of ours that sets what `linux/run.sh` sets
on an NVIDIA card, in our own Proton prefix; `linux/run.sh` itself was not
used for them.

## Settings the runs used

```sh
LARP_DEFER_CACHED_COMPUTE=1 \
LARP_RESOLUTION=1920x1080 \
LARP_TEX_HEAP_MB=16 \
LARP_KEPT_MIPS_MB=0 \
LARP_RT_POSITIONS_MB=128 \
LARP_UPSCALER=dlss LARP_UPSCALER_SCALE=quality \
./linux/run.sh /path/to/game_scarlett_master.exe -- --console series-s --stream-budget 2500 --card-budget 5000
```

- `--stream-budget 2500` is the only streaming budget at which the map opened
  in a car loaded here. With 1,500 and 2,000 the screen stayed grey.
- `LARP_DEFER_CACHED_COMPUTE=1` keeps about 800 MB of compute pipelines off
  the card. Each one a session uses for the first time is then compiled at
  its first dispatch, a stall of seconds, once per pipeline; later starts
  make those ahead (`used-compute.txt`).
- `LARP_WINE_NO_SPARSE=0` (reserved buffers on, see below) was added in the
  later runs.

## Results

| Run | What | Result |
|---|---|---|
| 20 minutes played, no frame generation | settings above | median 40.7 ms a frame, 90th percentile 74 ms; the card at its ceiling (7,757 MiB) in the second half; no driver error. Stutter from compute pipelines compiled at first use. |
| Fixed scene, idle, 110 s | settings above with reserved buffers | 32.5–36 ms in half of the 5-second blocks (the title's cap is 33.3 ms), 38–102 ms in the others while the driver was still compiling pipelines. |
| 18 minutes played, DLSS frame generation 2x | settings above with reserved buffers | the card at its ceiling two minutes in; the title's frames 46 ms before that and 60–73 ms after; ended by a driver out-of-memory line. |

- **The goal is a steady 30 fps. It is not reached in play.**
- **DLSS frame generation does not fit on 8 GB at these settings.** Its
  generated frames are presented and right (checked with the diagnostics
  build), but it needs about 340 MB more than a game that already ends at
  the card's ceiling without it.
- **Reserved buffers.** larp makes ray tracing structure memory, the
  positions pool and the streamed geometry buffers whole on NVIDIA under
  Wine (`LARP_WINE_NO_SPARSE` defaults to `1` there). With `=0` they take
  memory only where used: about 290 MB less in the fixed scene (ray tracing's
  share 261 MB instead of 454–502). Four idle runs and one played session
  ran with it. The played one is the frame generation run above, which
  ended on a driver memory line with the card full, so reserved buffers are
  not yet shown to be safe in play by themselves.
- **Without a DLSS or FSR library** the title, as a Series S, picks
  FidelityFX, whose shaders do not translate: the world was black. The
  title's own upscaler is now answered instead (`LARP_OWN_UPSCALER_PICK`).

## The driver

- NVIDIA's open kernel modules 620.x can crash or hang the PC at the game's
  exit after a `Failed to insert new mapping node` line in the kernel log.
  The fix is NVIDIA/open-gpu-kernel-modules pull request 1542; the test
  machine runs 620.73.04 built with it.
- When the card is full the driver logs `NV_ERR_NO_MEMORY`. A session that
  ran on through such lines left the next start without a D3D12 device until
  a reboot. The runs here are stopped at the first such line by a watcher of
  the kernel log.
- The driver's shader memory outside the layer's pools grows in steps (128,
  256, 512 MB) with the number of compute pipelines kept; `larp.exe
  nv-profile` is the Windows side of that.

## Under Wine in general

- **Thread priorities.** Wine sets the niceness a thread's priority asks for
  only if the process may raise priority (a hard `RLIMIT_NICE` above 20,
  `ulimit -He`); otherwise all threads run alike.
- **A run that exits with no log and no core dump:** check
  `grep 'realtime timeout' /proc/<pid>/limits`. Some applications pass on an
  `RLIMIT_RTTIME` hard limit of 0 to what they start, and then the first
  CPU-time timer on a thread kills the process.
- **Slow starts.** Some starts compile every pipeline again in the driver
  (minutes at the menu) although its cache holds them. What switches that is
  not found; a change between the plain and the diagnostics build is the
  current lead.

## Unattended test runs

`LARP_KEYS` and `LARP_KEYS_UNTIL`
([environment-variables.md](environment-variables.md)) let the exe press
`Enter` by itself, with or without focus, until a script sees the world draw.
