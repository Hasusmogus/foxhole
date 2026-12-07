# foxhole

A compatibility layer that runs an Xbox Series (Scarlett / GDK) title on
Direct3D 12, from files the user supplies. The aim is for it to run well on
**both Windows and Linux**. It is developed and measured on **Linux under
Proton** with an **NVIDIA GeForce RTX 5060 (8 GB)**.

**A new base since 2026-12-07.** foxhole now stands on the code of
[larp](https://github.com/gamingwithhomie/larp) (its `linux-test` branch at
`1ab080b8`, v1.1.9, GPL-3.0-or-later), with our own changes on top. The
layer foxhole had until then, the VIctory line it began with as `cool_fox`,
is kept on the branch
[`victory-base`](https://github.com/Hasusmogus/foxhole/tree/victory-base)
and in this branch's history.

**Why.** The old layer watched the title's memory to learn what changed;
larp hooks the title's own functions instead. In the same scene on the test
machine the old layer spent 37–38 ms of each frame preparing submissions on
the CPU and larp 4–5 ms. A played session took 64–77 ms a frame on the old
layer and about 41 ms (median) on larp. Most of what foxhole had built were
speed-ups of the watched path, which the new base does not have.

**A standalone repository.** There is no upstream to send changes to and
nothing here is released as a binary: build it from source. The crates, the
executable (`larp.exe`) and the settings (`LARP_*`) keep larp's names, so
that its fixes can be taken over as they come.

> **What is and is not in here.** No game executable, archive, key or asset:
> you need your own copy of the title. `shaders/replace/`, taken over from
> larp, holds replacement shaders for some of the title's programs, written
> from the translator's decompiled output of those programs. This project is
> not affiliated with or endorsed by the title's developer or publisher. Our
> own code is licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)).

---

## Where it stands (2026-12-07)

Test machine: Fedora, Xeon W-1390P (8 cores), 62 GB RAM, RTX 5060 8 GB,
driver 620.73.04, GE-Proton11-14. The title as a Series S at 1920x1080, DLSS
at quality, ray tracing on. Details and settings:
[docs/nvidia-8gb-proton.md](docs/nvidia-8gb-proton.md).

| Run | Frame time |
|---|---|
| 20 minutes played, no frame generation | median 40.7 ms, 90th percentile 74 ms |
| Fixed scene, idle | 32.5–36 ms in half of the 5-second blocks (the title's cap is 33.3 ms); 38–102 ms in the others while the driver compiled pipelines |
| 18 minutes played, DLSS frame generation 2x | the title's frames 60–73 ms once the card was full; ended by a driver out-of-memory line |

- **The goal is a steady 30 fps. It is not reached in play.** What is left
  is stutter from compute pipelines compiled at their first use, and the
  card's memory.
- **8 GB of card memory are full in the open world.** DLSS frame generation
  works (its generated frames are presented and right) but does not fit on
  this card at these settings.
- **Windows has not been run or measured here since the change of base.**
  larp is developed on Windows; its own guides in [docs/](docs/) describe
  that side.

## What foxhole adds to larp

- **DLSS frame generation under Proton** with the `nvngx_dlssg.dll` NVIDIA's
  Linux driver ships (310.2.1): it is given the queue, an allocator and an
  event of its own, the picture's extent, and the flags without which it
  answered success and wrote a black frame.
- **Compute pipelines of earlier sessions made ahead**
  (`LARP_DEFER_CACHED_COMPUTE=1`): about 800 MB less of the card held, without
  a world load of ten minutes.
- **Smaller texture heaps** (`LARP_TEX_HEAP_MB`), and the title's small
  streaming categories kept at their own budgets under a lowered pool
  budget, without which the map never loaded.
- **A picture as a Series S without a DLSS or FSR library**
  (`LARP_OWN_UPSCALER_PICK`).
- **Scripted keys** (`LARP_KEYS`, `LARP_KEYS_UNTIL`) for test runs nobody
  has to sit at.
- Switches for measuring: `LARP_RT_OFF`, `LARP_DLSS_LOG=2`.

All of them are listed in
[docs/environment-variables.md](docs/environment-variables.md).

## Build and run (Linux)

```sh
./linux/build.sh --install-toolchain   # the cross-build tools, then larp.exe
./linux/setup.sh                       # the Proton prefix; --dlss-dir for nvngx_dlss.dll
./linux/run.sh /path/to/game/game_scarlett_master.exe
```

[docs/linux.md](docs/linux.md) has the requirements and the details. For an
8 GB NVIDIA card, start from the settings in
[docs/nvidia-8gb-proton.md](docs/nvidia-8gb-proton.md).

## Build and run (Windows)

`cargo build --release -p larp`, then as larp's guides describe:
[docs/setup-and-quickstart.md](docs/setup-and-quickstart.md). The packaged
releases those guides mention are larp's; this repository has none.

## Documentation

| Page | What it covers |
|---|---|
| [docs/nvidia-8gb-proton.md](docs/nvidia-8gb-proton.md) | foxhole's measurements, settings for an 8 GB NVIDIA card, driver notes |
| [docs/linux.md](docs/linux.md) | Building and running under Proton |
| [docs/environment-variables.md](docs/environment-variables.md) | Every `larp.exe` command and `LARP_*` setting |
| [docs/troubleshooting-and-crashes.md](docs/troubleshooting-and-crashes.md) | Exit codes and known crashes |
| [docs/controls-and-input.md](docs/controls-and-input.md) | Mouse and keyboard, DualSense, mods |
| [docs/faq.md](docs/faq.md), [docs/releases.md](docs/releases.md), [docs/setup-and-quickstart.md](docs/setup-and-quickstart.md) | larp's own guides, as imported |
| [docs/larp-readme.md](docs/larp-readme.md) | larp's README, as imported |

The guides other than the first are larp's and speak of larp's releases and
community; they are kept because they describe the layer.

## Contributing

Pull requests go against `main`. Requests written for the old layer
(`crates/victory-*`) no longer apply; that code is on `victory-base`. No CI
runs for this repository, so say in the request what you built and ran.
A change that makes something faster or smaller needs the figures it was
measured with.

## Credits

- **larp** by gamingwithhomie and its contributors: the base since
  2026-12-07.
- **VIctory**, the original project larp and `cool_fox` both come from.
- Everyone who contributed to foxhole's first layer; their work is in this
  repository's history and on `victory-base`.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
