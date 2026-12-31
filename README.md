# The benchmarks of `main`

Written by the workflow CI: Benchmark history. [What it means and how to read it](https://github.com/terndotdev/tern/blob/main/docs/performance.md#the-history-of-main). No number of one system says anything about another.

Every day is compared with v1.20261231.1 ([493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706)), on the same runner, since 2026-12-31: it was the latest release when the history began.

## macOS

- The benchmarks: 2026-12-31, [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/52900810659)), Apple M1 (Virtual), macos26 20261215.0569.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2026-12-31, [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3), 43 numbers ([run](https://github.com/terndotdev/tern/actions/runs/52900810659)), Apple M1 (Virtual), macos26 20261215.0569.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

No count that could be compared differs from the release.

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | +2.3% | 2.48 ms | 2.53 ms | +2.3% | 27.3% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | +7.8% | 2.22 ms | 2.40 ms | +7.8% | 38.7% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | +8.9% | 22.73 us | 24.74 us | +8.9% | 43.0% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | +6.5% | 6.62 ms | 7.05 ms | +6.5% | 31.1% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | +11.0% | 2.15 ms | 2.38 ms | +11.0% | 46.5% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +8.1% | 4.95 ms | 5.35 ms | +8.1% | 56.3% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | +3.1% | 22.67 ms | 23.37 ms | +3.1% | 27.4% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | +18.8% | 49.69 ms | 59.05 ms | +18.8% | 48.6% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +15.4% | 4.77 ms | 5.51 ms | +15.4% | 56.6% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | within noise | +11.7% | 23.51 us | 26.26 us | +11.7% | 35.4% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +3.5% | 4.79 ms | 4.96 ms | +3.5% | 57.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +1.5% | 4.68 ms | 4.75 ms | +1.5% | 64.7% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | +9.0% | 132.91 us | 144.89 us | +9.0% | 34.5% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +4.8% | 7.25 ms | 7.60 ms | +4.8% | 37.8% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | +23.7% | 13.67 us | 16.91 us | +23.7% | 51.0% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | the same | +0.0% | 56.55 kB | 56.55 kB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | +24.5% | 1.02 ms | 1.27 ms | +24.5% | 58.1% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | the same | +0.0% | 3.18 MB | 3.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | +2.4% | 68.11 us | 69.77 us | +2.4% | 31.7% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +4.9% | 51.07 us | 53.58 us | +4.9% | 43.6% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% | 194.20 kB | 194.20 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +3.6% | 229.36 us | 237.57 us | +3.6% | 38.2% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | +6.3% | 17.84 ms | 18.97 ms | +6.3% | 36.8% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | +7.5% | 512.80 us | 551.04 us | +7.5% | 27.4% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -1.9% | 675.65 us | 663.14 us | -1.9% | 19.8% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +5.2% | 387.89 us | 407.98 us | +5.2% | 32.2% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | +5.3% | 770.74 us | 811.51 us | +5.3% | 40.0% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +4.7% | 433.41 us | 453.68 us | +4.7% | 42.1% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +22.2% | 62.86 us | 76.80 us | +22.2% | 72.8% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | +4.2% | 41.64 us | 43.40 us | +4.2% | 49.5% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% | 169.78 kB | 169.78 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | -0.7% | 11.43 us | 11.35 us | -0.7% | 60.9% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% | 24.28 kB | 24.28 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | +10.0% | 696.13 us | 765.89 us | +10.0% | 46.5% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% | 2.24 MB | 2.24 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | +4.6% | 394.29 us | 412.54 us | +4.6% | 64.5% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | the same | +0.0% | 881.43 kB | 881.43 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | +14.0% | 18.64 ms | 21.25 ms | +14.0% | 57.1% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% | 467.19 kB | 467.19 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | the same | +0.0% | 126,975 | 126,975 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | +30.2% | 60.68 ms | 79.00 ms | +30.2% | 64.3% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% | 7.10 MB | 7.10 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | +12.1% | 8.21 ms | 9.20 ms | +12.1% | 60.7% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% | 248.00 kB | 248.00 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | +35.3% | 2.08 ms | 2.81 ms | +35.3% | 67.2% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% | 167.75 kB | 167.75 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | +22.7% | 13.21 ms | 16.21 ms | +22.7% | 64.2% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% | 285.57 kB | 285.57 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | the same | +0.0% | 106,660 | 106,660 | +0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | +0.9% | 37.43 ms | 37.78 ms | +0.9% | 34.8% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% | 348.41 kB | 348.41 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | the same | +0.0% | 103,057 | 103,057 | +0.0% | 0.0% |
| `tern-server/startup ready` | within noise | +1.8% | 400.87 ms | 408.01 ms | +1.8% | 28.0% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | the same | +0.0% | 20,640 | 20,640 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | -7.1% | 12.02 ms | 11.16 ms | -7.1% | 45.8% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | -5.6% | 11.98 ms | 11.31 ms | -5.6% | 56.3% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | +4.3% | 12.17 ms | 12.70 ms | +4.3% | 59.0% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -1.8% | 80.02 MB | 78.57 MB | -1.8% | 3.5% |
| `tern/memory idle/app` | within noise | -2.2% | 51.42 MB | 50.30 MB | -2.2% | 6.8% |
| `tern/memory idle/helpers` | within noise | -0.2% | 15.84 MB | 15.81 MB | -0.2% | 1.3% |
| `tern/memory idle/server` | within noise | -11.5% | 13.29 MB | 11.77 MB | -11.5% | 23.1% |
| `tern/memory loaded/all` | within noise | -0.2% | 90.42 MB | 90.28 MB | -0.2% | 3.4% |
| `tern/memory loaded/app` | within noise | -1.6% | 63.91 MB | 62.91 MB | -1.6% | 4.9% |
| `tern/memory loaded/helpers` | within noise | -0.2% | 15.84 MB | 15.81 MB | -0.2% | 1.3% |
| `tern/memory loaded/server` | within noise | +3.3% | 11.30 MB | 11.67 MB | +3.3% | 7.2% |
| `tern/memory retained/all` | within noise | -0.3% | 90.45 MB | 90.22 MB | -0.3% | 3.5% |
| `tern/memory retained/app` | within noise | -1.6% | 63.92 MB | 62.91 MB | -1.6% | 4.9% |
| `tern/memory retained/helpers` | within noise | -0.2% | 15.84 MB | 15.81 MB | -0.2% | 1.3% |
| `tern/memory retained/server` | within noise | +3.4% | 11.26 MB | 11.64 MB | +3.4% | 6.6% |
| `tern/memory scrolled/all` | within noise | +1.2% | 240.86 MB | 243.77 MB | +1.2% | 2.6% |
| `tern/memory scrolled/app` | within noise | +1.4% | 213.63 MB | 216.54 MB | +1.4% | 3.2% |
| `tern/memory scrolled/helpers` | within noise | +0.2% | 15.80 MB | 15.83 MB | +0.2% | 1.1% |
| `tern/memory scrolled/server` | within noise | -0.2% | 11.40 MB | 11.38 MB | -0.2% | 12.0% |
| `tern/scrolling messages/first-view` | within noise | -11.6% | 115.30 ms | 101.95 ms | -11.6% | 52.4% |
| `tern/scrolling messages/frame-median` | within noise | +0.6% | 6.13 ms | 6.17 ms | +0.6% | 7.4% |
| `tern/scrolling messages/frame-p95` | within noise | -3.0% | 10.08 ms | 9.78 ms | -3.0% | 6.6% |
| `tern/scrolling messages/frame-p99` | not assessed | -0.9% | 12.25 ms | 12.15 ms | -0.9% | 7.0% |
| `tern/scrolling messages/frames-late` | within noise | -18.2% | 2.20% | 1.80% | -18.2% | 95.5% |
| `tern/scrolling messages/frames-over-refresh` | within noise | +0.0% | 0.10% | 0.10% | +0.0% | 200.0% |
| `tern/scrolling messages/older-page` | within noise | +1.5% | 26.95 ms | 27.35 ms | +1.5% | 37.5% |
| `tern/scrolling pages/first-view` | within noise | -9.9% | 2.35 s | 2.12 s | -9.9% | 42.6% |
| `tern/scrolling pages/frame-median` | within noise | +0.7% | 5.93 ms | 5.97 ms | +0.7% | 5.5% |
| `tern/scrolling pages/frame-p95` | within noise | -0.3% | 7.59 ms | 7.57 ms | -0.3% | 6.3% |
| `tern/scrolling pages/frame-p99` | not assessed | -2.1% | 9.47 ms | 9.28 ms | -2.1% | 6.1% |
| `tern/scrolling pages/frames-late` | within noise | +100.0% | 0.30% | 0.60% | +100.0% | 366.7% |
| `tern/scrolling pages/frames-over-refresh` | within noise | -100.0% | 0.10% | 0.00% | -100.0% | 100.0% |
| `tern/scrolling work/first-view` | within noise | -1.9% | 153.80 ms | 150.85 ms | -1.9% | 28.2% |
| `tern/scrolling work/frame-median` | within noise | +1.1% | 5.92 ms | 5.99 ms | +1.1% | 8.3% |
| `tern/scrolling work/frame-p95` | faster | -8.0% | 9.19 ms | 8.46 ms | -8.0% | 4.3% |
| `tern/scrolling work/frame-p99` | not assessed | -30.7% | 15.39 ms | 10.67 ms | -30.7% | 13.6% |
| `tern/scrolling work/frames-late` | less | -72.0% | 2.50% | 0.70% | -72.0% | 40.0% |
| `tern/scrolling work/frames-over-refresh` | less | -85.7% | 0.70% | 0.10% | -85.7% | 28.6% |
| `tern/startup existing/conversation` | within noise | +1.0% | 1.10 s | 1.11 s | +1.0% | 56.1% |
| `tern/startup existing/first-frame` | within noise | +2.6% | 238.04 ms | 244.34 ms | +2.6% | 93.7% |
| `tern/startup existing/thread-list` | within noise | +1.9% | 1.00 s | 1.02 s | +1.9% | 61.0% |
| `tern/startup fresh/first-frame` | within noise | +6.2% | 237.45 ms | 252.25 ms | +6.2% | 82.3% |
| `tern/startup fresh/thread-list` | within noise | +4.5% | 990.67 ms | 1.04 s | +4.5% | 46.3% |
| `tern/startup restart/conversation` | within noise | +7.2% | 1.07 s | 1.15 s | +7.2% | 45.7% |
| `tern/startup restart/first-frame` | within noise | +5.9% | 238.95 ms | 252.95 ms | +5.9% | 65.2% |
| `tern/startup restart/thread-list` | within noise | +9.3% | 982.25 ms | 1.07 s | +9.3% | 46.8% |

</details>

## Linux

- The benchmarks: 2026-12-31, [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/52900810659)), AMD EPYC 9V74 80-Core Processor, ubuntu24 20261129.29.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2026-12-31, [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3), 37 numbers, 6 without a number ([run](https://github.com/terndotdev/tern/actions/runs/52900810659)), AMD EPYC 9V45 96-Core Processor, ubuntu24 20261129.29.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

No count that could be compared differs from the release.

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | -0.4% | 1.99 ms | 1.98 ms | -0.4% | 10.3% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | -0.8% | 1.82 ms | 1.80 ms | -0.8% | 7.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | -0.8% | 27.07 us | 26.86 us | -0.8% | 12.2% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | -0.1% | 5.36 ms | 5.35 ms | -0.1% | 8.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | -0.2% | 1.36 ms | 1.36 ms | -0.2% | 5.5% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +0.7% | 7.17 ms | 7.22 ms | +0.7% | 7.2% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | -0.6% | 14.14 ms | 14.05 ms | -0.6% | 9.1% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | +1.3% | 71.51 ms | 72.47 ms | +1.3% | 4.5% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +2.3% | 6.42 ms | 6.57 ms | +2.3% | 2.9% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | within noise | +0.2% | 24.17 us | 24.23 us | +0.2% | 5.5% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +1.1% | 6.67 ms | 6.75 ms | +1.1% | 4.8% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +2.4% | 6.47 ms | 6.62 ms | +2.4% | 3.2% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | +1.6% | 122.16 us | 124.13 us | +1.6% | 5.2% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +2.1% | 7.89 ms | 8.05 ms | +2.1% | 4.8% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | -0.5% | 12.53 us | 12.46 us | -0.5% | 9.5% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | the same | +0.0% | 56.57 kB | 56.57 kB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | +0.9% | 1.34 ms | 1.36 ms | +0.9% | 5.8% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | the same | +0.0% | 3.19 MB | 3.19 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | -0.1% | 44.22 us | 44.19 us | -0.1% | 5.0% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +3.3% | 65.74 us | 67.89 us | +3.3% | 6.8% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% | 194.65 kB | 194.65 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +1.5% | 133.57 us | 135.59 us | +1.5% | 5.6% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | +0.5% | 11.67 ms | 11.74 ms | +0.5% | 5.8% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | -2.3% | 558.01 us | 544.97 us | -2.3% | 4.7% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -1.4% | 622.72 us | 614.16 us | -1.4% | 7.0% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +0.0% | 310.30 us | 310.32 us | +0.0% | 6.3% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | -0.7% | 600.05 us | 595.93 us | -0.7% | 6.2% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +0.6% | 395.46 us | 397.98 us | +0.6% | 9.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +2.1% | 58.90 us | 60.12 us | +2.1% | 10.0% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | -3.5% | 48.40 us | 46.73 us | -3.5% | 5.8% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% | 170.21 kB | 170.21 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | -0.1% | 16.23 us | 16.20 us | -0.1% | 5.9% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% | 24.30 kB | 24.30 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | +1.5% | 883.91 us | 897.26 us | +1.5% | 5.4% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% | 2.25 MB | 2.25 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | +0.8% | 491.23 us | 495.35 us | +0.8% | 6.4% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | the same | +0.0% | 884.75 kB | 884.75 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | -0.1% | 19.23 ms | 19.22 ms | -0.1% | 7.7% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% | 467.19 kB | 467.19 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | the same | +0.0% | 126,975 | 126,975 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | -0.7% | 108.47 ms | 107.68 ms | -0.7% | 23.6% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% | 7.10 MB | 7.10 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | -2.8% | 9.52 ms | 9.25 ms | -2.8% | 18.9% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% | 248.00 kB | 248.00 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | -1.2% | 2.31 ms | 2.28 ms | -1.2% | 20.3% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% | 167.75 kB | 167.75 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | +0.6% | 14.34 ms | 14.42 ms | +0.6% | 18.4% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% | 285.57 kB | 285.57 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | the same | +0.0% | 106,660 | 106,660 | +0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | +2.6% | 33.49 ms | 34.35 ms | +2.6% | 26.6% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% | 348.41 kB | 348.41 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | the same | +0.0% | 103,057 | 103,057 | +0.0% | 0.0% |
| `tern-server/startup ready` | within noise | -14.6% | 78.55 ms | 67.09 ms | -14.6% | 27.9% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | the same | +0.0% | 20,640 | 20,640 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | -0.0% | 18.53 ms | 18.53 ms | -0.0% | 10.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | +0.2% | 18.44 ms | 18.48 ms | +0.2% | 5.1% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | -1.3% | 18.66 ms | 18.42 ms | -1.3% | 4.1% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -0.2% | 133.29 MB | 133.08 MB | -0.2% | 1.3% |
| `tern/memory idle/app` | within noise | -0.1% | 88.33 MB | 88.25 MB | -0.1% | 0.2% |
| `tern/memory idle/helpers` | within noise | +0.0% | 11.33 MB | 11.33 MB | +0.0% | 0.3% |
| `tern/memory idle/server` | within noise | -0.2% | 33.62 MB | 33.56 MB | -0.2% | 4.9% |
| `tern/memory loaded/all` | within noise | -0.3% | 152.01 MB | 151.48 MB | -0.3% | 1.7% |
| `tern/memory loaded/app` | within noise | +0.2% | 103.73 MB | 103.90 MB | +0.2% | 0.9% |
| `tern/memory loaded/helpers` | within noise | +0.0% | 11.33 MB | 11.33 MB | +0.0% | 0.3% |
| `tern/memory loaded/server` | within noise | -0.6% | 37.22 MB | 36.98 MB | -0.6% | 5.5% |
| `tern/memory retained/all` | within noise | -0.3% | 152.03 MB | 151.52 MB | -0.3% | 1.7% |
| `tern/memory retained/app` | within noise | +0.2% | 103.73 MB | 103.90 MB | +0.2% | 0.9% |
| `tern/memory retained/helpers` | within noise | +0.0% | 11.33 MB | 11.33 MB | +0.0% | 0.3% |
| `tern/memory retained/server` | within noise | -0.7% | 37.26 MB | 37.01 MB | -0.7% | 5.5% |
| `tern/memory scrolled/all` | within noise | +2.7% | 459.72 MB | 471.91 MB | +2.7% | 8.0% |
| `tern/memory scrolled/app` | within noise | +3.4% | 341.18 MB | 352.89 MB | +3.4% | 10.8% |
| `tern/memory scrolled/helpers` | within noise | +0.0% | 80.78 MB | 80.82 MB | +0.0% | 0.3% |
| `tern/memory scrolled/server` | within noise | +1.0% | 38.38 MB | 38.75 MB | +1.0% | 3.7% |
| `tern/scrolling messages/first-view` | within noise | +0.2% | 114.25 ms | 114.45 ms | +0.2% | 14.9% |
| `tern/scrolling messages/frame-median` | within noise | -0.9% | 4.12 ms | 4.08 ms | -0.9% | 33.8% |
| `tern/scrolling messages/frame-p95` | within noise | -3.1% | 6.60 ms | 6.39 ms | -3.1% | 24.3% |
| `tern/scrolling messages/frame-p99` | not assessed | +0.2% | 17.30 ms | 17.34 ms | +0.2% | 19.6% |
| `tern/scrolling messages/frames-late` | within noise | +7.1% | 2.80% | 3.00% | +7.1% | 39.3% |
| `tern/scrolling messages/frames-over-refresh` | within noise | -11.1% | 1.80% | 1.60% | -11.1% | 77.8% |
| `tern/scrolling messages/older-page` | within noise | -2.1% | 37.85 ms | 37.05 ms | -2.1% | 10.8% |
| `tern/scrolling work/first-view` | within noise | -0.2% | 146.55 ms | 146.20 ms | -0.2% | 7.8% |
| `tern/scrolling work/frame-median` | within noise | -5.5% | 3.21 ms | 3.03 ms | -5.5% | 40.1% |
| `tern/scrolling work/frame-p95` | within noise | -11.1% | 4.59 ms | 4.08 ms | -11.1% | 31.8% |
| `tern/scrolling work/frame-p99` | not assessed | -21.5% | 6.08 ms | 4.77 ms | -21.5% | 27.6% |
| `tern/scrolling work/frames-late` | within noise | -100.0% | 0.20% | 0.00% | -100.0% | 450.0% |
| `tern/scrolling work/frames-over-refresh` | within noise | - | 0.00% | 0.00% | - | - |
| `tern/startup existing/conversation` | within noise | -4.1% | 442.22 ms | 423.89 ms | -4.1% | 7.5% |
| `tern/startup existing/first-frame` | within noise | -6.1% | 131.64 ms | 123.68 ms | -6.1% | 6.4% |
| `tern/startup existing/thread-list` | within noise | -3.9% | 333.80 ms | 320.62 ms | -3.9% | 6.9% |
| `tern/startup fresh/first-frame` | within noise | -7.5% | 160.57 ms | 148.48 ms | -7.5% | 10.0% |
| `tern/startup fresh/thread-list` | within noise | -5.7% | 533.96 ms | 503.61 ms | -5.7% | 9.1% |
| `tern/startup restart/conversation` | within noise | -3.6% | 415.43 ms | 400.35 ms | -3.6% | 5.1% |
| `tern/startup restart/first-frame` | within noise | -4.0% | 131.27 ms | 125.99 ms | -4.0% | 8.9% |
| `tern/startup restart/thread-list` | within noise | -3.9% | 336.41 ms | 323.19 ms | -3.9% | 8.3% |

</details>

## Windows

- The benchmarks: 2026-12-31, [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/52900810659)), AMD64 Family 25 Model 17 Stepping 1, AuthenticAMD, win25-vs2026 20261213.340.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2026-12-31, [0add23755](https://github.com/terndotdev/tern/commit/0add237553e3a800f98001a8433f7497a5509fc3), 24 numbers, 1 without a number ([run](https://github.com/terndotdev/tern/actions/runs/52900810659)), AMD64 Family 25 Model 17 Stepping 1, AuthenticAMD, win25-vs2026 20261213.340.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

No count that could be compared differs from the release.

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | +2.6% | 3.09 ms | 3.17 ms | +2.6% | 2.0% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | +2.6% | 2.64 ms | 2.71 ms | +2.6% | 7.6% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | +0.2% | 25.10 us | 25.16 us | +0.2% | 6.6% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | -0.0% | 8.13 ms | 8.13 ms | -0.0% | 4.6% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | -0.8% | 1.84 ms | 1.83 ms | -0.8% | 2.5% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +0.9% | 7.89 ms | 7.96 ms | +0.9% | 3.5% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | -0.6% | 19.07 ms | 18.95 ms | -0.6% | 2.5% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | -0.3% | 77.87 ms | 77.65 ms | -0.3% | 5.2% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +1.5% | 7.40 ms | 7.51 ms | +1.5% | 3.7% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | within noise | +0.6% | 21.07 us | 21.20 us | +0.6% | 5.6% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +1.6% | 7.63 ms | 7.75 ms | +1.6% | 2.8% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +1.4% | 7.53 ms | 7.63 ms | +1.4% | 4.6% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | -1.0% | 219.16 us | 217.02 us | -1.0% | 2.8% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +0.1% | 11.63 ms | 11.64 ms | +0.1% | 3.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | +4.6% | 20.41 us | 21.35 us | +4.6% | 12.1% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | the same | +0.0% | 56.57 kB | 56.57 kB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | -0.3% | 1.61 ms | 1.60 ms | -0.3% | 2.9% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | the same | +0.0% | 3.19 MB | 3.19 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | +0.1% | 82.44 us | 82.49 us | +0.1% | 1.6% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +0.5% | 80.28 us | 80.65 us | +0.5% | 3.1% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% | 194.65 kB | 194.65 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +2.1% | 258.91 us | 264.46 us | +2.1% | 12.5% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | -2.9% | 23.24 ms | 22.56 ms | -2.9% | 12.0% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | +0.5% | 1.01 ms | 1.01 ms | +0.5% | 2.5% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -0.9% | 758.35 us | 751.57 us | -0.9% | 1.5% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +12.2% | 479.71 us | 538.14 us | +12.2% | 24.5% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | -0.6% | 973.85 us | 967.95 us | -0.6% | 10.7% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +3.0% | 713.79 us | 734.93 us | +3.0% | 27.8% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +0.7% | 72.09 us | 72.58 us | +0.7% | 2.7% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | -0.5% | 63.70 us | 63.36 us | -0.5% | 3.0% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% | 170.21 kB | 170.21 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | +0.2% | 19.98 us | 20.02 us | +0.2% | 6.8% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% | 24.30 kB | 24.30 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | -0.4% | 1.07 ms | 1.06 ms | -0.4% | 2.5% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% | 2.25 MB | 2.25 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | -0.2% | 546.73 us | 545.87 us | -0.2% | 1.6% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | the same | +0.0% | 884.75 kB | 884.75 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | +2.0% | 24.31 ms | 24.81 ms | +2.0% | 24.2% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% | 467.33 kB | 467.33 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | the same | +0.0% | 126,975 | 126,975 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | -2.2% | 139.27 ms | 136.15 ms | -2.2% | 5.3% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% | 7.11 MB | 7.11 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | -3.1% | 11.89 ms | 11.52 ms | -3.1% | 12.8% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% | 248.14 kB | 248.14 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | +0.0% | 2.22 ms | 2.23 ms | +0.0% | 11.7% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% | 167.78 kB | 167.78 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | -1.4% | 17.15 ms | 16.92 ms | -1.4% | 12.8% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% | 285.65 kB | 285.65 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | the same | +0.0% | 106,660 | 106,660 | +0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | -4.7% | 37.57 ms | 35.81 ms | -4.7% | 22.3% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% | 348.45 kB | 348.45 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | the same | +0.0% | 103,057 | 103,057 | +0.0% | 0.0% |
| `tern-server/startup ready` | within noise | +4.4% | 88.93 ms | 92.84 ms | +4.4% | 14.4% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | the same | +0.0% | 20,640 | 20,640 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | +0.6% | 19.31 ms | 19.43 ms | +0.6% | 19.4% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | +1.3% | 13.77 ms | 13.95 ms | +1.3% | 7.9% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | +3.5% | 12.98 ms | 13.43 ms | +3.5% | 10.2% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -1.3% | 55.83 MB | 55.10 MB | -1.3% | 16.1% |
| `tern/memory idle/app` | within noise | -0.3% | 17.94 MB | 17.89 MB | -0.3% | 0.8% |
| `tern/memory idle/helpers` | within noise | -0.3% | 16.56 MB | 16.51 MB | -0.3% | 0.7% |
| `tern/memory idle/server` | within noise | -2.8% | 21.33 MB | 20.75 MB | -2.8% | 40.9% |
| `tern/memory loaded/all` | within noise | -0.2% | 65.61 MB | 65.46 MB | -0.2% | 1.8% |
| `tern/memory loaded/app` | within noise | -1.5% | 29.12 MB | 28.68 MB | -1.5% | 3.5% |
| `tern/memory loaded/helpers` | within noise | -0.2% | 16.54 MB | 16.50 MB | -0.2% | 0.7% |
| `tern/memory loaded/server` | within noise | +0.2% | 20.07 MB | 20.10 MB | +0.2% | 5.3% |
| `tern/memory retained/all` | within noise | +0.4% | 58.80 MB | 59.04 MB | +0.4% | 1.8% |
| `tern/memory retained/app` | within noise | -0.3% | 23.48 MB | 23.42 MB | -0.3% | 4.3% |
| `tern/memory retained/helpers` | within noise | -0.5% | 15.44 MB | 15.36 MB | -0.5% | 0.9% |
| `tern/memory retained/server` | within noise | +0.2% | 20.05 MB | 20.08 MB | +0.2% | 5.3% |
| `tern/memory scrolled/all` | not compared | - | - | 327.14 MB | - | - |
| `tern/memory scrolled/app` | not compared | - | - | 166.17 MB | - | - |
| `tern/memory scrolled/helpers` | not compared | - | - | 140.60 MB | - | - |
| `tern/memory scrolled/server` | not compared | - | - | 19.64 MB | - | - |
| `tern/startup existing/conversation` | within noise | +1.9% | 434.66 ms | 443.04 ms | +1.9% | 16.4% |
| `tern/startup existing/first-frame` | within noise | -0.3% | 99.46 ms | 99.12 ms | -0.3% | 12.6% |
| `tern/startup existing/thread-list` | within noise | +2.5% | 339.72 ms | 348.16 ms | +2.5% | 17.2% |
| `tern/startup fresh/first-frame` | within noise | +0.4% | 98.23 ms | 98.62 ms | +0.4% | 8.4% |
| `tern/startup fresh/thread-list` | within noise | +3.2% | 366.49 ms | 378.24 ms | +3.2% | 14.8% |
| `tern/startup restart/conversation` | within noise | +0.9% | 434.19 ms | 437.94 ms | +0.9% | 20.0% |
| `tern/startup restart/first-frame` | within noise | -0.3% | 98.54 ms | 98.25 ms | -0.3% | 12.8% |
| `tern/startup restart/thread-list` | within noise | -0.3% | 338.38 ms | 337.27 ms | -0.3% | 21.7% |

</details>
