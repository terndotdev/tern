# Results

What the benchmarks of [Performance](../performance.md) found: changes that made tern measurably faster or slower, and how `main` stands against the release it is compared with. [How they are run](../performance.md#comparing-two-builds) and [what each one measures](../performance.md#benchmarks) is described there.

**How to read it.** Each comparison builds tern twice, before a change (A) and after it (B), and runs both by turns on one machine, four turns each. Less is better in all of it.

- **A system has charts and tables of its own.** Its numbers say nothing about another system: the machines, the displays and the way memory is counted differ.
- **Noise** is how far apart the numbers of one and the same build are, and the gray part of a chart shows it around A. A change counts only when it is larger than that and every turn of one build is on the same side of every turn of the other. Only then is it in **bold**. "Within noise" means that the runs cannot tell, and not that nothing changed.
- **No number** stands where a measurement was invalid or missing, with the reason.
- **Every number comes from the samples kept beside this page.** `scripts/benchmark_results.py` draws the charts and writes the tables from them, and CI fails when the two differ. GitHub deletes the whole result of a run after 90 days.
- These are GitHub's hosted runners, which are virtual machines without a real graphics card. Compare the two builds, and do not read the times as those of your own computer.

## Changes that counted

One pull request so far has a gain that two comparisons show: [#1792](#1792-long-answers-code-and-command-output). None has a confirmed regression, and the [history of `main`](#the-history-of-main) has confirmed none either.

[#1760](https://github.com/terndotdev/tern/pull/1760), which keeps the picture of a tall agent page ready, was meant to make tern faster and was measured too. No change was larger than the noise on [macOS](https://github.com/terndotdev/tern/actions/runs/52648841331), where the runner draws one pixel to a point and the pictures are a quarter as large as on a display with two. On [Linux](https://github.com/terndotdev/tern/actions/runs/52648846385) and [Windows](https://github.com/terndotdev/tern/actions/runs/52648851478) its pages had no number. Each ran once.

### #1792, long answers, code and command output

[#1792](https://github.com/terndotdev/tern/pull/1792) lays out only the lines in view of a step's long text, and long answers a few frames before they come into view. Both comparisons took the last commit of its branch, before it was merged as [cda390b4](https://github.com/terndotdev/tern/commit/cda390b4), against the commit of `main` it started from. What it was made for is the conversation `work`, which is full of code and command output. `messages` is mostly text ([Long conversations](../performance.md#long-conversations)).

**What came of it.** On Linux the 95th percentile of the frames of `work` was shorter in both runs. On macOS fewer frames of `work` took longer than a refresh of the display or came late. That counted in the second run only, since one turn of A was far slower than the others in the first. The slowest frames (99th percentile) of `work` were shorter in every run. `messages` stayed about the same, but for slightly fewer frames over a refresh on Linux.

**Limits.**

- The 99th percentile rests on ten frames of a pass, so it is `not assessed`, however clear it looks.
- On Linux the conversation is drawn without a graphics card on a display that exists only in memory, and the slowest frames of `messages` there most likely come from [a missing Korean font](../performance.md#font-fallback-in-messages-on-linux).
- On Windows nothing is known: the two conversations were invalid in every turn of both builds, because the part of the window they show in lost height while it was measured. The reason most likely is a notice above the composer that came late ([Long conversations](../performance.md#long-conversations)).

#### macOS

<!-- result long-rows macOS -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="charts/long-rows-macOS-dark.svg">
  <img src="charts/long-rows-macOS-light.svg" alt="#1792, scrolling a conversation of code and command output, on macOS. The table below has the numbers.">
</picture>

| Measured | In | A, before the change | B, with it | Change | Noise | Samples | Assessment |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| Median frame (`tern/scrolling work/frame-median`) | 1st run | 6.21 ms | 5.99 ms | -3.5% | 11.6% | 8 + 8 | within noise |
| Median frame (`tern/scrolling work/frame-median`) | 2nd run | 5.63 ms | 5.99 ms | +6.5% | 7.5% | 8 + 8 | within noise |
| 95th percentile (`tern/scrolling work/frame-p95`) | 1st run | 8.91 ms | 8.44 ms | -5.4% | 35.0% | 8 + 8 | within noise |
| 95th percentile (`tern/scrolling work/frame-p95`) | 2nd run | 9.24 ms | 8.74 ms | -5.4% | 7.2% | 8 + 8 | within noise |
| 99th percentile (`tern/scrolling work/frame-p99`) | 1st run | 14.58 ms | 10.23 ms | -29.8% | 56.0% | 8 + 8 | not assessed |
| 99th percentile (`tern/scrolling work/frame-p99`) | 2nd run | 15.65 ms | 10.79 ms | -31.1% | 13.8% | 8 + 8 | not assessed |
| Drawn for longer than a refresh (`tern/scrolling work/frames-over-refresh`) | 1st run | 0.75% | 0.10% | -86.7% | 186.7% | 8 + 8 | within noise |
| Drawn for longer than a refresh (`tern/scrolling work/frames-over-refresh`) | 2nd run | 0.90% | 0.10% | -88.9% | 66.7% | 8 + 8 | **less** |
| Late by half a refresh or more (`tern/scrolling work/frames-late`) | 1st run | 1.85% | 0.50% | -73.0% | 89.2% | 8 + 8 | within noise |
| Late by half a refresh or more (`tern/scrolling work/frames-late`) | 2nd run | 2.10% | 0.80% | -61.9% | 38.1% | 8 + 8 | **less** |
| Messages, median frame (`tern/scrolling messages/frame-median`) | 1st run | 6.21 ms | 6.37 ms | +2.6% | 11.7% | 8 + 8 | within noise |
| Messages, median frame (`tern/scrolling messages/frame-median`) | 2nd run | 6.79 ms | 6.53 ms | -3.8% | 21.3% | 8 + 8 | within noise |
| Messages, 95th percentile (`tern/scrolling messages/frame-p95`) | 1st run | 9.87 ms | 10.15 ms | +2.8% | 18.3% | 8 + 8 | within noise |
| Messages, 95th percentile (`tern/scrolling messages/frame-p95`) | 2nd run | 11.44 ms | 10.36 ms | -9.4% | 32.8% | 8 + 8 | within noise |
| Messages, 99th percentile (`tern/scrolling messages/frame-p99`) | 1st run | 13.00 ms | 12.54 ms | -3.5% | 31.6% | 8 + 8 | not assessed |
| Messages, 99th percentile (`tern/scrolling messages/frame-p99`) | 2nd run | 14.94 ms | 12.93 ms | -13.4% | 40.6% | 8 + 8 | not assessed |
| Messages, longer than a refresh (`tern/scrolling messages/frames-over-refresh`) | 1st run | 0.20% | 0.05% | -75.0% | 450.0% | 8 + 8 | within noise |
| Messages, longer than a refresh (`tern/scrolling messages/frames-over-refresh`) | 2nd run | 0.50% | 0.40% | -20.0% | 290.0% | 8 + 8 | within noise |
| Messages, late (`tern/scrolling messages/frames-late`) | 1st run | 1.25% | 1.05% | -16.0% | 100.0% | 8 + 8 | within noise |
| Messages, late (`tern/scrolling messages/frames-late`) | 2nd run | 1.25% | 1.05% | -16.0% | 124.0% | 8 + 8 | within noise |
| Memory of tern after scrolling pages (`tern/memory scrolled/app`) | 1st run | 213.90 MB | 217.09 MB | +1.5% | 3.2% | 8 + 8 | within noise |
| Memory of tern after scrolling pages (`tern/memory scrolled/app`) | 2nd run | 215.78 MB | 214.72 MB | -0.5% | 3.1% | 8 + 8 | within noise |

Memory is the physical footprint of each process.

Frames are of a conversation 763x425 points large, at 1 pixels to a point. A refresh is at the display's 60 Hz.

Measured on:

- 1st run, the app: [b6ee8ec4a](https://github.com/terndotdev/tern/commit/b6ee8ec4ae890d0501427697227b0db13e976d62) (A) and [f0f7da6e3](https://github.com/terndotdev/tern/commit/f0f7da6e32e4cab5fe49e5363b382907b1a4a715) (B), Apple M1 (Virtual), 3 cores, macos26 20261215.0569.1, Darwin 25.6.0 arm64, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52863721763), [samples](samples/52863721763/benchmarks-desktop-macOS.json))
- 2nd run, the app: [b6ee8ec4a](https://github.com/terndotdev/tern/commit/b6ee8ec4ae890d0501427697227b0db13e976d62) (A) and [f0f7da6e3](https://github.com/terndotdev/tern/commit/f0f7da6e32e4cab5fe49e5363b382907b1a4a715) (B), Apple M1 (Virtual), 3 cores, macos26 20261215.0569.1, Darwin 25.6.0 arm64, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52880750350), [samples](samples/52880750350/benchmarks-desktop-macOS.json))
<!-- end of result -->

#### Linux

<!-- result long-rows Linux -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="charts/long-rows-Linux-dark.svg">
  <img src="charts/long-rows-Linux-light.svg" alt="#1792, scrolling a conversation of code and command output, on Linux. The table below has the numbers.">
</picture>

| Measured | In | A, before the change | B, with it | Change | Noise | Samples | Assessment |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| Median frame (`tern/scrolling work/frame-median`) | 1st run | 3.37 ms | 3.24 ms | -3.7% | 11.2% | 8 + 8 | within noise |
| Median frame (`tern/scrolling work/frame-median`) | 2nd run | 2.80 ms | 2.67 ms | -4.5% | 9.7% | 8 + 8 | within noise |
| 95th percentile (`tern/scrolling work/frame-p95`) | 1st run | 5.08 ms | 4.14 ms | -18.5% | 11.3% | 8 + 8 | **faster** |
| 95th percentile (`tern/scrolling work/frame-p95`) | 2nd run | 4.28 ms | 3.41 ms | -20.4% | 8.4% | 8 + 8 | **faster** |
| 99th percentile (`tern/scrolling work/frame-p99`) | 1st run | 6.98 ms | 4.98 ms | -28.6% | 6.5% | 8 + 8 | not assessed |
| 99th percentile (`tern/scrolling work/frame-p99`) | 2nd run | 6.08 ms | 3.87 ms | -36.4% | 6.6% | 8 + 8 | not assessed |
| Drawn for longer than a refresh (`tern/scrolling work/frames-over-refresh`) | 1st run | 0.00% | 0.00% | - | - | 8 + 8 | within noise |
| Drawn for longer than a refresh (`tern/scrolling work/frames-over-refresh`) | 2nd run | 0.00% | 0.00% | - | - | 8 + 8 | within noise |
| Late by half a refresh or more (`tern/scrolling work/frames-late`) | 1st run | 0.20% | 0.25% | +25.0% | 200.0% | 8 + 8 | within noise |
| Late by half a refresh or more (`tern/scrolling work/frames-late`) | 2nd run | 0.00% | 0.00% | - | - | 8 + 8 | within noise |
| Messages, median frame (`tern/scrolling messages/frame-median`) | 1st run | 4.39 ms | 4.46 ms | +1.4% | 13.6% | 8 + 8 | within noise |
| Messages, median frame (`tern/scrolling messages/frame-median`) | 2nd run | 3.57 ms | 3.75 ms | +5.2% | 8.3% | 8 + 8 | within noise |
| Messages, 95th percentile (`tern/scrolling messages/frame-p95`) | 1st run | 6.78 ms | 6.84 ms | +1.0% | 9.7% | 8 + 8 | within noise |
| Messages, 95th percentile (`tern/scrolling messages/frame-p95`) | 2nd run | 5.28 ms | 5.48 ms | +3.7% | 6.5% | 8 + 8 | within noise |
| Messages, 99th percentile (`tern/scrolling messages/frame-p99`) | 1st run | 21.83 ms | 21.63 ms | -0.9% | 3.0% | 8 + 8 | not assessed |
| Messages, 99th percentile (`tern/scrolling messages/frame-p99`) | 2nd run | 18.04 ms | 18.26 ms | +1.2% | 3.2% | 8 + 8 | not assessed |
| Messages, longer than a refresh (`tern/scrolling messages/frames-over-refresh`) | 1st run | 2.20% | 2.10% | -4.5% | 2.3% | 8 + 8 | **less** |
| Messages, longer than a refresh (`tern/scrolling messages/frames-over-refresh`) | 2nd run | 2.20% | 2.10% | -4.5% | 0.0% | 8 + 8 | **less** |
| Messages, late (`tern/scrolling messages/frames-late`) | 1st run | 3.11% | 3.01% | -3.2% | 18.5% | 8 + 8 | within noise |
| Messages, late (`tern/scrolling messages/frames-late`) | 2nd run | 2.20% | 2.10% | -4.5% | 4.5% | 8 + 8 | within noise |
| Memory of tern after scrolling pages (`tern/memory scrolled/app`) | 1st run | 340.27 MB | 325.51 MB | -4.3% | 6.6% | 8 + 8 | within noise |
| Memory of tern after scrolling pages (`tern/memory scrolled/app`) | 2nd run | 344.93 MB | 329.88 MB | -4.4% | 7.1% | 8 + 8 | within noise |

Memory is the resident memory without mapped files (RssAnon + RssShmem) of each process.

Frames are of a conversation 939x548 points large, at 1 pixels to a point. A refresh is at 60 Hz, which is assumed: the display names no rate.

Measured on:

- 1st run, the app: [b6ee8ec4a](https://github.com/terndotdev/tern/commit/b6ee8ec4ae890d0501427697227b0db13e976d62) (A) and [f0f7da6e3](https://github.com/terndotdev/tern/commit/f0f7da6e32e4cab5fe49e5363b382907b1a4a715) (B), AMD EPYC 9V74 80-Core Processor, 4 cores, ubuntu24 20261129.29.1, Linux 7.0.0-1020-azure x86_64, display Xvfb 1600x1000, gpu llvmpipe (LLVM 20.1.2, 256 bits), rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52863721763), [samples](samples/52863721763/benchmarks-desktop-Linux.json))
- 2nd run, the app: [b6ee8ec4a](https://github.com/terndotdev/tern/commit/b6ee8ec4ae890d0501427697227b0db13e976d62) (A) and [f0f7da6e3](https://github.com/terndotdev/tern/commit/f0f7da6e32e4cab5fe49e5363b382907b1a4a715) (B), Intel(R) Xeon(R) 6975P-C, 4 cores, ubuntu24 20261129.29.1, Linux 7.0.0-1018-aws x86_64, display Xvfb 1600x1000, gpu llvmpipe (LLVM 20.1.2, 256 bits), rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52880750350), [samples](samples/52880750350/benchmarks-desktop-Linux.json))
<!-- end of result -->

#### Windows

There is no chart, since no measurement of either run was valid.

<!-- result long-rows Windows -->
No number:

- 1st run, `tern/scrolling work/frame-median`, `tern/scrolling work/frame-p95`, `tern/scrolling work/frame-p99`, `tern/scrolling work/frames-over-refresh`, `tern/scrolling work/frames-late`, `tern/scrolling messages/frame-median`, `tern/scrolling messages/frame-p95`, `tern/scrolling messages/frame-p99`, `tern/scrolling messages/frames-over-refresh`, `tern/scrolling messages/frames-late`: the reference's 1-reference.json is invalid: tern's window changed while it scrolled, from {'width': 763.0, 'height': 534.0, 'scale': 1.0, 'refresh': 15.625, 'refresh_assumed': False} to {'width': 763.0, 'height': 468.0, 'scale': 1.0, 'refresh': 15.625, 'refresh_assumed': False}
- 2nd run, `tern/scrolling work/frame-median`, `tern/scrolling work/frame-p95`, `tern/scrolling work/frame-p99`, `tern/scrolling work/frames-over-refresh`, `tern/scrolling work/frames-late`, `tern/scrolling messages/frame-median`, `tern/scrolling messages/frame-p95`, `tern/scrolling messages/frame-p99`, `tern/scrolling messages/frames-over-refresh`, `tern/scrolling messages/frames-late`: the reference's 1-reference.json is invalid: tern's window changed while it scrolled, from {'width': 763.0, 'height': 534.0, 'scale': 1.0, 'refresh': 15.625, 'refresh_assumed': False} to {'width': 763.0, 'height': 468.0, 'scale': 1.0, 'refresh': 15.625, 'refresh_assumed': False}
- 1st run, `tern/memory scrolled/app`: the reference's 1-reference.json is invalid: tern still did not show all of what was in view after 30 seconds: t-gallery.6.2 (it has a web view of its own)
- 2nd run, `tern/memory scrolled/app`: the reference's 1-reference.json is invalid: tern still did not show all of what was in view after 30 seconds: t-gallery.6.3 (it has a web view of its own)

Measured on:

- 1st run, the app: [b6ee8ec4a](https://github.com/terndotdev/tern/commit/b6ee8ec4ae890d0501427697227b0db13e976d62) (A) and [f0f7da6e3](https://github.com/terndotdev/tern/commit/f0f7da6e32e4cab5fe49e5363b382907b1a4a715) (B), AMD64 Family 25 Model 1 Stepping 1, AuthenticAMD, 4 cores, win25-vs2026 20261213.340.1, Windows 2025Server AMD64, display 1024x768, gpu Microsoft Hyper-V Video, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52863721763), [samples](samples/52863721763/benchmarks-desktop-Windows.json))
- 2nd run, the app: [b6ee8ec4a](https://github.com/terndotdev/tern/commit/b6ee8ec4ae890d0501427697227b0db13e976d62) (A) and [f0f7da6e3](https://github.com/terndotdev/tern/commit/f0f7da6e32e4cab5fe49e5363b382907b1a4a715) (B), AMD64 Family 25 Model 1 Stepping 1, AuthenticAMD, 4 cores, win25-vs2026 20261213.340.1, Windows 2025Server AMD64, display 1024x768, gpu Microsoft Hyper-V Video, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52880750350), [samples](samples/52880750350/benchmarks-desktop-Windows.json))
<!-- end of result -->

## The history of `main`

`main` is measured once a day when it changed, beside a release that stays the same until a person accepts another one ([The history of `main`](../performance.md#the-history-of-main)). The history itself has every number of every day and is the place to look up the newest:

```sh
git fetch origin refs/benchmarks/history && git show FETCH_HEAD:README.md
```

Below are some of its workloads, the same on every system, chosen for what a person waits for: starting tern, opening and scrolling a conversation, the server's answers and the client's own work.

**What came of it.** Shown is the first measured day of the history, 2026-12-31, and **one day is no trend**. The days since are in the history itself. Two pull requests lie between the release and the `main` that was measured, [#1792](#1792-long-answers-code-and-command-output) and [#1806](https://github.com/terndotdev/tern/pull/1806), and scrolling code on macOS is the one number here that changed by more than the noise. No count, neither of what is allocated nor of what the server's database does, differed from the release on any system.

**Limits.**

- One day is one comparison of two builds. A change in it is worth a second look, and no more.
- The macOS runner varies the most: a single slow turn there can hide even a large change.
- On Windows the two long conversations have no number here either. The reason is below the chart.

### macOS

<!-- result main macOS -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="charts/main-macOS-dark.svg">
  <img src="charts/main-macOS-light.svg" alt="main against v1.20261231.1, the accepted release, on macOS. The table below has the numbers.">
</picture>

| Measured | In | A, v1.20261231.1 | B, main | Change | Noise | Samples | Assessment |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| Start, until the first frame (`tern/startup existing/first-frame`) | 2026-12-31 | 238.04 ms | 244.34 ms | +2.6% | 93.7% | 20 + 20 | within noise |
| Start, until a thread shows (`tern/startup existing/conversation`) | 2026-12-31 | 1.10 s | 1.11 s | +1.0% | 56.1% | 20 + 20 | within noise |
| Memory of tern with a thread open (`tern/memory loaded/app`) | 2026-12-31 | 63.91 MB | 62.91 MB | -1.6% | 4.9% | 8 + 8 | within noise |
| Opening 1,000 messages (`tern/scrolling messages/first-view`) | 2026-12-31 | 115.30 ms | 101.95 ms | -11.6% | 52.4% | 8 + 8 | within noise |
| Scrolling messages, 95th percentile (`tern/scrolling messages/frame-p95`) | 2026-12-31 | 10.08 ms | 9.78 ms | -3.0% | 6.6% | 8 + 8 | within noise |
| Scrolling code, 95th percentile (`tern/scrolling work/frame-p95`) | 2026-12-31 | 9.19 ms | 8.46 ms | -8.0% | 4.3% | 8 + 8 | **faster** |
| Server start, until it answers (`tern-server/startup ready`) | 2026-12-31 | 400.87 ms | 408.01 ms | +1.8% | 28.0% | 60 + 60 | within noise |
| Server, opening a thread (`tern-server/reads long-thread/bounded`) | 2026-12-31 | 18.64 ms | 21.25 ms | +14.0% | 57.1% | 120 + 120 | within noise |
| Server, a page of older turns (`tern-server/reads long-thread/history-page`) | 2026-12-31 | 8.21 ms | 9.20 ms | +12.1% | 60.7% | 120 + 120 | within noise |
| One more turn after 1,000 messages (`tern-conversation/conversation messages-1000/stream-a-turn`) | 2026-12-31 | 7.25 ms | 7.60 ms | +4.8% | 37.8% | 200 + 200 | within noise |
| Reading a patch of 40,400 lines (`tern-git/diff large-file/parse`) | 2026-12-31 | 675.65 us | 663.14 us | -1.9% | 19.8% | 200 + 200 | within noise |
| Replaying a log of 12,000 lines (`tern-terminal/emulator replay`) | 2026-12-31 | 12.17 ms | 12.70 ms | +4.3% | 59.0% | 200 + 200 | within noise |

Memory is the physical footprint of each process.

Frames are of a conversation 763x425 points large, at 1 pixels to a point. A refresh is at the display's 60 Hz.

Measured on:

- 2026-12-31, the app: [493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706) (A) and [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3) (B), Apple M1 (Virtual), 3 cores, macos26 20261215.0569.1, Darwin 25.6.0 arm64, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52900810659), [samples](samples/52900810659/benchmarks-desktop-macOS.json))
- 2026-12-31, the rest: [493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706) (A) and [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3) (B), Apple M1 (Virtual), 3 cores, macos26 20261215.0569.1, Darwin 25.6.0 arm64, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52900810659), [samples](samples/52900810659/benchmarks-macOS.json))
<!-- end of result -->

### Linux

<!-- result main Linux -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="charts/main-Linux-dark.svg">
  <img src="charts/main-Linux-light.svg" alt="main against v1.20261231.1, the accepted release, on Linux. The table below has the numbers.">
</picture>

| Measured | In | A, v1.20261231.1 | B, main | Change | Noise | Samples | Assessment |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| Start, until the first frame (`tern/startup existing/first-frame`) | 2026-12-31 | 131.64 ms | 123.68 ms | -6.1% | 6.4% | 20 + 20 | within noise |
| Start, until a thread shows (`tern/startup existing/conversation`) | 2026-12-31 | 442.22 ms | 423.89 ms | -4.1% | 7.5% | 20 + 20 | within noise |
| Memory of tern with a thread open (`tern/memory loaded/app`) | 2026-12-31 | 103.73 MB | 103.90 MB | +0.2% | 0.9% | 8 + 8 | within noise |
| Opening 1,000 messages (`tern/scrolling messages/first-view`) | 2026-12-31 | 114.25 ms | 114.45 ms | +0.2% | 14.9% | 8 + 8 | within noise |
| Scrolling messages, 95th percentile (`tern/scrolling messages/frame-p95`) | 2026-12-31 | 6.60 ms | 6.39 ms | -3.1% | 24.3% | 8 + 8 | within noise |
| Scrolling code, 95th percentile (`tern/scrolling work/frame-p95`) | 2026-12-31 | 4.59 ms | 4.08 ms | -11.1% | 31.8% | 8 + 8 | within noise |
| Server start, until it answers (`tern-server/startup ready`) | 2026-12-31 | 78.55 ms | 67.09 ms | -14.6% | 27.9% | 60 + 60 | within noise |
| Server, opening a thread (`tern-server/reads long-thread/bounded`) | 2026-12-31 | 19.23 ms | 19.22 ms | -0.1% | 7.7% | 120 + 120 | within noise |
| Server, a page of older turns (`tern-server/reads long-thread/history-page`) | 2026-12-31 | 9.52 ms | 9.25 ms | -2.8% | 18.9% | 120 + 120 | within noise |
| One more turn after 1,000 messages (`tern-conversation/conversation messages-1000/stream-a-turn`) | 2026-12-31 | 7.89 ms | 8.05 ms | +2.1% | 4.8% | 200 + 200 | within noise |
| Reading a patch of 40,400 lines (`tern-git/diff large-file/parse`) | 2026-12-31 | 622.72 us | 614.16 us | -1.4% | 7.0% | 200 + 200 | within noise |
| Replaying a log of 12,000 lines (`tern-terminal/emulator replay`) | 2026-12-31 | 18.66 ms | 18.42 ms | -1.3% | 4.1% | 200 + 200 | within noise |

Memory is the resident memory without mapped files (RssAnon + RssShmem) of each process.

Frames are of a conversation 939x548 points large, at 1 pixels to a point. A refresh is at 60 Hz, which is assumed: the display names no rate.

Measured on:

- 2026-12-31, the rest: [493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706) (A) and [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3) (B), AMD EPYC 9V74 80-Core Processor, 4 cores, ubuntu24 20261129.29.1, Linux 7.0.0-1020-azure x86_64, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52900810659), [samples](samples/52900810659/benchmarks-Linux.json))
- 2026-12-31, the app: [493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706) (A) and [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3) (B), AMD EPYC 9V45 96-Core Processor, 4 cores, ubuntu24 20261129.29.1, Linux 7.0.0-1020-azure x86_64, display Xvfb 1600x1000, gpu llvmpipe (LLVM 20.1.2, 256 bits), rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52900810659), [samples](samples/52900810659/benchmarks-desktop-Linux.json))
<!-- end of result -->

### Windows

<!-- result main Windows -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="charts/main-Windows-dark.svg">
  <img src="charts/main-Windows-light.svg" alt="main against v1.20261231.1, the accepted release, on Windows. The table below has the numbers.">
</picture>

| Measured | In | A, v1.20261231.1 | B, main | Change | Noise | Samples | Assessment |
| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |
| Start, until the first frame (`tern/startup existing/first-frame`) | 2026-12-31 | 99.46 ms | 99.12 ms | -0.3% | 12.6% | 20 + 20 | within noise |
| Start, until a thread shows (`tern/startup existing/conversation`) | 2026-12-31 | 434.66 ms | 443.04 ms | +1.9% | 16.4% | 20 + 20 | within noise |
| Memory of tern with a thread open (`tern/memory loaded/app`) | 2026-12-31 | 29.12 MB | 28.68 MB | -1.5% | 3.5% | 8 + 8 | within noise |
| Server start, until it answers (`tern-server/startup ready`) | 2026-12-31 | 88.93 ms | 92.84 ms | +4.4% | 14.4% | 60 + 60 | within noise |
| Server, opening a thread (`tern-server/reads long-thread/bounded`) | 2026-12-31 | 24.31 ms | 24.81 ms | +2.0% | 24.2% | 120 + 120 | within noise |
| Server, a page of older turns (`tern-server/reads long-thread/history-page`) | 2026-12-31 | 11.89 ms | 11.52 ms | -3.1% | 12.8% | 120 + 120 | within noise |
| One more turn after 1,000 messages (`tern-conversation/conversation messages-1000/stream-a-turn`) | 2026-12-31 | 11.63 ms | 11.64 ms | +0.1% | 3.0% | 200 + 200 | within noise |
| Reading a patch of 40,400 lines (`tern-git/diff large-file/parse`) | 2026-12-31 | 758.35 us | 751.57 us | -0.9% | 1.5% | 200 + 200 | within noise |
| Replaying a log of 12,000 lines (`tern-terminal/emulator replay`) | 2026-12-31 | 12.98 ms | 13.43 ms | +3.5% | 10.2% | 200 + 200 | within noise |

Memory is the private working set of each process.

No number:

- 2026-12-31, `tern/scrolling messages/first-view`, `tern/scrolling messages/frame-p95`, `tern/scrolling work/frame-p95`: the reference's 1-reference.json is invalid: tern's window changed while it scrolled, from {'width': 763.0, 'height': 534.0, 'scale': 1.0, 'refresh': 15.625, 'refresh_assumed': False} to {'width': 763.0, 'height': 468.0, 'scale': 1.0, 'refresh': 15.625, 'refresh_assumed': False}

Measured on:

- 2026-12-31, the rest: [493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706) (A) and [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3) (B), AMD64 Family 25 Model 17 Stepping 1, AuthenticAMD, 4 cores, win25-vs2026 20261213.340.1, Windows 2025Server AMD64, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52900810659), [samples](samples/52900810659/benchmarks-Windows.json))
- 2026-12-31, the app: [493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706) (A) and [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3) (B), AMD64 Family 25 Model 17 Stepping 1, AuthenticAMD, 4 cores, win25-vs2026 20261213.340.1, Windows 2025Server AMD64, display 1024x768, gpu Microsoft Hyper-V Video, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, 4 + 4 turns ([run](https://github.com/terndotdev/tern/actions/runs/52900810659), [samples](samples/52900810659/benchmarks-desktop-Windows.json))
<!-- end of result -->
