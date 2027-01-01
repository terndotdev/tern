# The benchmarks of `main`

Written by the workflow CI: Benchmark history. [What it means and how to read it](https://github.com/terndotdev/tern/blob/main/docs/performance.md#the-history-of-main). No number of one system says anything about another.

Every day is compared with v1.20261231.1 ([493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706)), on the same runner, since 2026-12-31: it was the latest release when the history began.

## macOS

- The benchmarks: 2027-01-01, [c512b6301](https://github.com/terndotdev/tern/commit/c512b63012137a02f646a55bf2d720ab931503bf), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53129770476)), Apple M1 (Virtual), macos26 20261215.0569.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2027-01-01, [c512b6301](https://github.com/terndotdev/tern/commit/c512b63012137a02f646a55bf2d720ab931503bf), 43 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53129770476)), Apple M1 (Virtual), macos26 20261215.0569.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

No count that could be compared differs from the release.

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | +2.3% -6.0% | 2.61 ms | 2.45 ms | -6.0% | 28.3% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | +7.8% -8.5% | 2.26 ms | 2.07 ms | -8.5% | 41.7% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | +8.9% +0.4% | 23.48 us | 23.57 us | +0.4% | 30.8% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | +6.5% +2.7% | 6.71 ms | 6.89 ms | +2.7% | 34.9% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | +11.0% +3.9% | 2.22 ms | 2.31 ms | +3.9% | 31.7% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +8.1% +0.7% | 5.47 ms | 5.51 ms | +0.7% | 49.4% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | +3.1% -7.9% | 23.68 ms | 21.80 ms | -7.9% | 56.7% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | +18.8% +0.5% | 56.15 ms | 56.43 ms | +0.5% | 58.5% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +15.4% -2.2% | 4.92 ms | 4.81 ms | -2.2% | 60.1% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | within noise | +11.7% +1.0% | 25.39 us | 25.64 us | +1.0% | 29.2% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +3.5% +3.9% | 5.01 ms | 5.21 ms | +3.9% | 35.4% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +1.5% -9.2% | 5.23 ms | 4.75 ms | -9.2% | 74.1% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | +9.0% -8.3% | 140.52 us | 128.81 us | -8.3% | 20.4% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +4.8% +2.1% | 7.47 ms | 7.62 ms | +2.1% | 53.7% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | +23.7% -2.8% | 14.41 us | 14.00 us | -2.8% | 21.8% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | the same | +0.0% +0.0% | 56.55 kB | 56.55 kB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | +24.5% -4.7% | 1.02 ms | 972.81 us | -4.7% | 26.1% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% | 3.18 MB | 3.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | +2.4% -14.5% | 76.74 us | 65.64 us | -14.5% | 50.2% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +4.9% -6.6% | 57.46 us | 53.66 us | -6.6% | 46.4% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% | 194.20 kB | 194.20 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +3.6% -4.8% | 243.90 us | 232.10 us | -4.8% | 26.4% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | +6.3% -9.6% | 20.53 ms | 18.55 ms | -9.6% | 38.9% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | +7.5% -17.0% | 600.21 us | 498.21 us | -17.0% | 94.3% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -1.9% -5.3% | 669.76 us | 634.46 us | -5.3% | 28.2% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +5.2% -6.1% | 430.48 us | 404.08 us | -6.1% | 45.7% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | +5.3% -12.9% | 920.92 us | 801.90 us | -12.9% | 63.8% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +4.7% -10.0% | 416.24 us | 374.57 us | -10.0% | 39.1% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +22.2% -8.5% | 62.71 us | 57.38 us | -8.5% | 20.2% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | +4.2% +0.2% | 43.60 us | 43.68 us | +0.2% | 47.0% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% | 169.78 kB | 169.78 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | -0.7% -7.2% | 11.97 us | 11.11 us | -7.2% | 49.2% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% +0.0% | 24.28 kB | 24.28 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | +10.0% -26.2% | 915.71 us | 675.98 us | -26.2% | 49.2% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% | 2.24 MB | 2.24 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | +4.6% -17.0% | 424.88 us | 352.54 us | -17.0% | 46.8% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | the same | +0.0% +0.0% | 881.43 kB | 881.43 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | +14.0% -0.9% | 18.97 ms | 18.80 ms | -0.9% | 33.3% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% +0.0% | 467.19 kB | 467.19 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | the same | +0.0% +0.0% | 126,975 | 126,975 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | +30.2% +8.1% | 59.32 ms | 64.11 ms | +8.1% | 60.9% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% +0.0% | 7.10 MB | 7.10 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | +12.1% -0.6% | 8.26 ms | 8.21 ms | -0.6% | 70.2% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% +0.0% | 248.00 kB | 248.00 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | +35.3% -2.4% | 2.14 ms | 2.09 ms | -2.4% | 80.9% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% +0.0% | 167.75 kB | 167.75 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | +22.7% -12.5% | 14.91 ms | 13.04 ms | -12.5% | 34.7% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% +0.0% | 285.57 kB | 285.57 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | the same | +0.0% +0.0% | 106,660 | 106,660 | +0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | +0.9% -11.3% | 31.22 ms | 27.68 ms | -11.3% | 61.7% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% +0.0% | 348.41 kB | 348.41 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | the same | +0.0% +0.0% | 103,057 | 103,057 | +0.0% | 0.0% |
| `tern-server/startup ready` | within noise | +1.8% -5.5% | 400.76 ms | 378.85 ms | -5.5% | 23.5% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | the same | +0.0% +0.0% | 20,640 | 20,640 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | -7.1% -1.7% | 10.86 ms | 10.68 ms | -1.7% | 37.3% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | -5.6% -2.0% | 11.70 ms | 11.46 ms | -2.0% | 59.3% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | +4.3% -14.7% | 13.18 ms | 11.24 ms | -14.7% | 49.5% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -1.8% -3.7% | 78.72 MB | 75.84 MB | -3.7% | 4.2% |
| `tern/memory idle/app` | within noise | -2.2% -4.3% | 49.96 MB | 47.79 MB | -4.3% | 6.1% |
| `tern/memory idle/helpers` | within noise | -0.2% +0.1% | 15.92 MB | 15.94 MB | +0.1% | 1.0% |
| `tern/memory idle/server` | within noise | -11.5% +2.8% | 11.78 MB | 12.11 MB | +2.8% | 18.7% |
| `tern/memory loaded/all` | within noise | -0.2% -1.5% | 90.14 MB | 88.79 MB | -1.5% | 3.4% |
| `tern/memory loaded/app` | within noise | -1.6% -2.6% | 62.61 MB | 60.98 MB | -2.6% | 5.3% |
| `tern/memory loaded/helpers` | within noise | -0.2% +0.1% | 15.92 MB | 15.94 MB | +0.1% | 1.0% |
| `tern/memory loaded/server` | within noise | +3.3% +1.1% | 11.70 MB | 11.83 MB | +1.1% | 7.1% |
| `tern/memory retained/all` | within noise | -0.3% -1.5% | 90.13 MB | 88.75 MB | -1.5% | 3.5% |
| `tern/memory retained/app` | within noise | -1.6% -2.5% | 62.57 MB | 60.99 MB | -2.5% | 5.5% |
| `tern/memory retained/helpers` | within noise | -0.2% +0.1% | 15.92 MB | 15.94 MB | +0.1% | 1.0% |
| `tern/memory retained/server` | within noise | +3.4% +1.0% | 11.68 MB | 11.80 MB | +1.0% | 7.0% |
| `tern/memory scrolled/all` | within noise | +1.2% +0.1% | 240.66 MB | 240.92 MB | +0.1% | 3.0% |
| `tern/memory scrolled/app` | within noise | +1.4% +0.1% | 213.40 MB | 213.65 MB | +0.1% | 3.5% |
| `tern/memory scrolled/helpers` | within noise | +0.2% -0.1% | 15.94 MB | 15.93 MB | -0.1% | 1.0% |
| `tern/memory scrolled/server` | within noise | -0.2% +2.5% | 11.36 MB | 11.64 MB | +2.5% | 5.6% |
| `tern/scrolling messages/first-view` | not compared | -11.6% - | - | 91.80 ms | - | - |
| `tern/scrolling messages/frame-median` | not compared | +0.6% - | - | 6.20 ms | - | - |
| `tern/scrolling messages/frame-p95` | not compared | -3.0% - | - | 9.94 ms | - | - |
| `tern/scrolling messages/frame-p99` | not compared | -0.9% - | - | 12.27 ms | - | - |
| `tern/scrolling messages/frames-late` | not compared | -18.2% - | - | 1.00% | - | - |
| `tern/scrolling messages/frames-over-refresh` | not compared | +0.0% - | - | 0.00% | - | - |
| `tern/scrolling messages/older-page` | not compared | +1.5% - | - | 26.95 ms | - | - |
| `tern/scrolling pages/first-view` | not compared | -9.9% - | - | 2.13 s | - | - |
| `tern/scrolling pages/frame-median` | not compared | +0.7% - | - | 5.79 ms | - | - |
| `tern/scrolling pages/frame-p95` | not compared | -0.3% - | - | 7.61 ms | - | - |
| `tern/scrolling pages/frame-p99` | not compared | -2.1% - | - | 9.12 ms | - | - |
| `tern/scrolling pages/frames-late` | not compared | +100.0% - | - | 0.40% | - | - |
| `tern/scrolling pages/frames-over-refresh` | not compared | -100.0% - | - | 0.00% | - | - |
| `tern/scrolling work/first-view` | within noise | -1.9% -8.7% | 137.10 ms | 125.20 ms | -8.7% | 56.4% |
| `tern/scrolling work/frame-median` | within noise | +1.1% +1.0% | 6.10 ms | 6.16 ms | +1.0% | 12.3% |
| `tern/scrolling work/frame-p95` | within noise | -8.0% -3.7% | 8.83 ms | 8.51 ms | -3.7% | 6.0% |
| `tern/scrolling work/frame-p99` | not assessed | -30.7% -30.8% | 14.80 ms | 10.24 ms | -30.8% | 21.1% |
| `tern/scrolling work/frames-late` | less | -72.0% -61.9% | 2.10% | 0.80% | -61.9% | 57.1% |
| `tern/scrolling work/frames-over-refresh` | within noise | -85.7% -85.7% | 0.70% | 0.10% | -85.7% | 100.0% |
| `tern/startup existing/conversation` | within noise | +1.0% -3.9% | 983.02 ms | 944.72 ms | -3.9% | 45.5% |
| `tern/startup existing/first-frame` | within noise | +2.6% -3.8% | 198.47 ms | 190.91 ms | -3.8% | 75.9% |
| `tern/startup existing/thread-list` | within noise | +1.9% -4.4% | 918.59 ms | 877.76 ms | -4.4% | 44.3% |
| `tern/startup fresh/first-frame` | within noise | +6.2% -6.6% | 205.59 ms | 191.99 ms | -6.6% | 62.7% |
| `tern/startup fresh/thread-list` | within noise | +4.5% +0.8% | 880.17 ms | 886.88 ms | +0.8% | 41.7% |
| `tern/startup restart/conversation` | within noise | +7.2% -3.6% | 1.02 s | 979.18 ms | -3.6% | 46.3% |
| `tern/startup restart/first-frame` | within noise | +5.9% -0.4% | 202.68 ms | 201.77 ms | -0.4% | 64.4% |
| `tern/startup restart/thread-list` | within noise | +9.3% -4.1% | 943.77 ms | 905.04 ms | -4.1% | 43.9% |

</details>

## Linux

- The benchmarks: 2027-01-01, [c512b6301](https://github.com/terndotdev/tern/commit/c512b63012137a02f646a55bf2d720ab931503bf), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53129770476)), AMD EPYC 9V74 80-Core Processor, ubuntu24 20261129.29.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2027-01-01, [c512b6301](https://github.com/terndotdev/tern/commit/c512b63012137a02f646a55bf2d720ab931503bf), 37 numbers, 6 without a number ([run](https://github.com/terndotdev/tern/actions/runs/53129770476)), AMD EPYC 7763 64-Core Processor, ubuntu24 20261129.29.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

No count that could be compared differs from the release.

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | -0.4% +0.1% | 1.90 ms | 1.91 ms | +0.1% | 2.3% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | -0.8% -1.1% | 1.78 ms | 1.76 ms | -1.1% | 2.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | -0.8% -0.4% | 26.61 us | 26.50 us | -0.4% | 6.4% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | -0.1% -0.8% | 5.30 ms | 5.26 ms | -0.8% | 2.3% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | -0.2% -0.4% | 1.32 ms | 1.31 ms | -0.4% | 1.1% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +0.7% -0.2% | 6.86 ms | 6.85 ms | -0.2% | 3.4% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | -0.6% -1.7% | 14.03 ms | 13.79 ms | -1.7% | 10.5% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | +1.3% +0.0% | 69.06 ms | 69.07 ms | +0.0% | 3.5% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +2.3% +0.0% | 6.22 ms | 6.22 ms | +0.0% | 0.8% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | faster | +0.2% -6.1% | 23.36 us | 21.94 us | -6.1% | 4.2% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +1.1% +0.0% | 6.44 ms | 6.44 ms | +0.0% | 0.9% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +2.4% +0.2% | 6.30 ms | 6.31 ms | +0.2% | 0.9% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | +1.6% +0.0% | 118.05 us | 118.08 us | +0.0% | 2.5% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +2.1% +0.1% | 7.70 ms | 7.71 ms | +0.1% | 0.9% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | -0.5% +0.1% | 12.03 us | 12.04 us | +0.1% | 3.0% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | the same | +0.0% +0.0% | 56.57 kB | 56.57 kB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | +0.9% -0.0% | 1.31 ms | 1.31 ms | -0.0% | 1.3% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% | 3.19 MB | 3.19 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | -0.1% -0.7% | 43.10 us | 42.79 us | -0.7% | 1.5% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +3.3% -1.3% | 64.41 us | 63.56 us | -1.3% | 1.6% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% | 194.65 kB | 194.65 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +1.5% -0.6% | 129.31 us | 128.54 us | -0.6% | 1.2% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | +0.5% -0.7% | 11.36 ms | 11.27 ms | -0.7% | 3.1% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | -2.3% +0.4% | 532.01 us | 534.11 us | +0.4% | 1.1% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -1.4% +1.5% | 588.75 us | 597.82 us | +1.5% | 2.4% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +0.0% -0.1% | 299.22 us | 298.92 us | -0.1% | 1.2% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | -0.7% -1.0% | 574.25 us | 568.64 us | -1.0% | 1.9% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | slower | +0.6% +2.4% | 383.28 us | 392.48 us | +2.4% | 2.1% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +2.1% -0.5% | 58.48 us | 58.19 us | -0.5% | 1.2% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | -3.5% +1.5% | 45.56 us | 46.23 us | +1.5% | 2.2% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% | 170.21 kB | 170.21 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | -0.1% +0.3% | 15.42 us | 15.46 us | +0.3% | 5.8% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% +0.0% | 24.30 kB | 24.30 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | slower | +1.5% +1.8% | 854.52 us | 869.75 us | +1.8% | 1.5% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% | 2.25 MB | 2.25 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | faster | +0.8% -0.9% | 481.09 us | 476.80 us | -0.9% | 0.7% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | the same | +0.0% +0.0% | 884.75 kB | 884.75 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | -0.1% -0.4% | 19.14 ms | 19.06 ms | -0.4% | 7.5% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% +0.0% | 467.19 kB | 467.19 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | the same | +0.0% +0.0% | 126,975 | 126,975 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | -0.7% +0.3% | 106.69 ms | 106.97 ms | +0.3% | 25.0% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% +0.0% | 7.10 MB | 7.10 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | -2.8% -2.3% | 9.66 ms | 9.45 ms | -2.3% | 13.1% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% +0.0% | 248.00 kB | 248.00 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | -1.2% -3.5% | 2.28 ms | 2.20 ms | -3.5% | 11.9% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% +0.0% | 167.75 kB | 167.75 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | +0.6% -0.1% | 14.33 ms | 14.31 ms | -0.1% | 7.1% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% +0.0% | 285.57 kB | 285.57 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | the same | +0.0% +0.0% | 106,660 | 106,660 | +0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | +2.6% +2.0% | 32.77 ms | 33.44 ms | +2.0% | 24.8% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% +0.0% | 348.41 kB | 348.41 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | the same | +0.0% +0.0% | 103,057 | 103,057 | +0.0% | 0.0% |
| `tern-server/startup ready` | within noise | -14.6% -0.6% | 63.01 ms | 62.64 ms | -0.6% | 12.4% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | the same | +0.0% +0.0% | 20,640 | 20,640 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | -0.0% -0.2% | 18.01 ms | 17.97 ms | -0.2% | 2.5% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | +0.2% -0.3% | 17.89 ms | 17.83 ms | -0.3% | 2.9% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | -1.3% -0.2% | 17.87 ms | 17.83 ms | -0.2% | 2.4% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -0.2% +0.0% | 134.09 MB | 134.14 MB | +0.0% | 1.2% |
| `tern/memory idle/app` | within noise | -0.1% +0.1% | 88.48 MB | 88.58 MB | +0.1% | 0.6% |
| `tern/memory idle/helpers` | within noise | +0.0% +0.1% | 11.31 MB | 11.33 MB | +0.1% | 0.5% |
| `tern/memory idle/server` | within noise | -0.2% -0.3% | 34.28 MB | 34.17 MB | -0.3% | 3.8% |
| `tern/memory loaded/all` | within noise | -0.3% -0.2% | 154.53 MB | 154.16 MB | -0.2% | 3.3% |
| `tern/memory loaded/app` | within noise | +0.2% +0.1% | 105.79 MB | 105.91 MB | +0.1% | 0.5% |
| `tern/memory loaded/helpers` | within noise | +0.0% +0.1% | 11.31 MB | 11.33 MB | +0.1% | 0.5% |
| `tern/memory loaded/server` | within noise | -0.6% -1.7% | 37.62 MB | 36.98 MB | -1.7% | 14.1% |
| `tern/memory retained/all` | within noise | -0.3% -0.2% | 154.56 MB | 154.20 MB | -0.2% | 3.3% |
| `tern/memory retained/app` | within noise | +0.2% +0.1% | 105.79 MB | 105.91 MB | +0.1% | 0.5% |
| `tern/memory retained/helpers` | within noise | +0.0% +0.1% | 11.31 MB | 11.33 MB | +0.1% | 0.5% |
| `tern/memory retained/server` | within noise | -0.7% -1.7% | 37.66 MB | 37.01 MB | -1.7% | 14.1% |
| `tern/memory scrolled/all` | within noise | +2.7% +1.4% | 461.14 MB | 467.43 MB | +1.4% | 5.7% |
| `tern/memory scrolled/app` | within noise | +3.4% +1.5% | 342.07 MB | 347.32 MB | +1.5% | 7.0% |
| `tern/memory scrolled/helpers` | within noise | +0.0% -0.0% | 80.47 MB | 80.45 MB | -0.0% | 0.5% |
| `tern/memory scrolled/server` | within noise | +1.0% +1.1% | 39.21 MB | 39.63 MB | +1.1% | 6.6% |
| `tern/scrolling messages/first-view` | within noise | +0.2% +0.8% | 258.65 ms | 260.60 ms | +0.8% | 7.1% |
| `tern/scrolling messages/frame-median` | within noise | -0.9% -3.0% | 5.58 ms | 5.41 ms | -3.0% | 13.7% |
| `tern/scrolling messages/frame-p95` | within noise | -3.1% -0.2% | 8.05 ms | 8.03 ms | -0.2% | 11.8% |
| `tern/scrolling messages/frame-p99` | not assessed | +0.2% +0.5% | 27.28 ms | 27.42 ms | +0.5% | 4.1% |
| `tern/scrolling messages/frames-late` | within noise | +7.1% -6.3% | 7.90% | 7.40% | -6.3% | 105.1% |
| `tern/scrolling messages/frames-over-refresh` | less | -11.1% -4.5% | 2.20% | 2.10% | -4.5% | 4.5% |
| `tern/scrolling messages/older-page` | within noise | -2.1% -0.9% | 63.20 ms | 62.65 ms | -0.9% | 7.7% |
| `tern/scrolling work/first-view` | within noise | -0.2% -1.2% | 301.05 ms | 297.55 ms | -1.2% | 7.4% |
| `tern/scrolling work/frame-median` | within noise | -5.5% -7.5% | 4.38 ms | 4.05 ms | -7.5% | 15.3% |
| `tern/scrolling work/frame-p95` | faster | -11.1% -22.4% | 6.45 ms | 5.01 ms | -22.4% | 9.8% |
| `tern/scrolling work/frame-p99` | not assessed | -21.5% -31.9% | 8.53 ms | 5.81 ms | -31.9% | 10.0% |
| `tern/scrolling work/frames-late` | less | -100.0% -73.3% | 3.00% | 0.80% | -73.3% | 63.3% |
| `tern/scrolling work/frames-over-refresh` | within noise | - - | 0.00% | 0.00% | - | - |
| `tern/startup existing/conversation` | within noise | -4.1% +1.4% | 655.62 ms | 664.70 ms | +1.4% | 2.3% |
| `tern/startup existing/first-frame` | within noise | -6.1% +1.7% | 175.43 ms | 178.36 ms | +1.7% | 2.2% |
| `tern/startup existing/thread-list` | within noise | -3.9% +1.5% | 422.03 ms | 428.47 ms | +1.5% | 2.7% |
| `tern/startup fresh/first-frame` | slower | -7.5% +1.8% | 203.64 ms | 207.33 ms | +1.8% | 1.8% |
| `tern/startup fresh/thread-list` | within noise | -5.7% +0.6% | 1.02 s | 1.03 s | +0.6% | 2.1% |
| `tern/startup restart/conversation` | within noise | -3.6% +1.1% | 524.23 ms | 530.02 ms | +1.1% | 5.8% |
| `tern/startup restart/first-frame` | within noise | -4.0% +1.0% | 174.61 ms | 176.28 ms | +1.0% | 2.7% |
| `tern/startup restart/thread-list` | within noise | -3.9% +0.8% | 422.20 ms | 425.50 ms | +0.8% | 3.5% |

</details>

## Windows

- The benchmarks: 2027-01-01, [c512b6301](https://github.com/terndotdev/tern/commit/c512b63012137a02f646a55bf2d720ab931503bf), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53129770476)), Intel64 Family 6 Model 207 Stepping 2, GenuineIntel, win25-vs2026 20261213.340.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2027-01-01, [c512b6301](https://github.com/terndotdev/tern/commit/c512b63012137a02f646a55bf2d720ab931503bf), 30 numbers, 13 without a number ([run](https://github.com/terndotdev/tern/actions/runs/53129770476)), AMD64 Family 25 Model 1 Stepping 1, AuthenticAMD, win25-vs2026 20261213.340.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

No count that could be compared differs from the release.

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | +2.6% +0.1% | 3.34 ms | 3.34 ms | +0.1% | 12.6% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | +2.6% +4.4% | 2.87 ms | 3.00 ms | +4.4% | 13.3% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | +0.2% +3.9% | 22.33 us | 23.19 us | +3.9% | 25.3% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | -0.0% +3.0% | 8.75 ms | 9.01 ms | +3.0% | 22.7% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | -0.8% -2.6% | 2.00 ms | 1.95 ms | -2.6% | 23.3% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +0.9% -0.9% | 8.62 ms | 8.54 ms | -0.9% | 19.5% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | -0.6% -0.9% | 19.66 ms | 19.49 ms | -0.9% | 7.9% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | -0.3% +3.0% | 87.13 ms | 89.73 ms | +3.0% | 20.3% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +1.5% +0.7% | 7.92 ms | 7.98 ms | +0.7% | 20.7% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | slower | +0.6% +28.3% | 16.19 us | 20.77 us | +28.3% | 22.2% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +1.6% +3.0% | 7.98 ms | 8.22 ms | +3.0% | 10.4% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +1.4% -0.1% | 8.22 ms | 8.21 ms | -0.1% | 20.1% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | -1.0% -0.8% | 250.91 us | 248.79 us | -0.8% | 14.1% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +0.1% -5.4% | 13.28 ms | 12.56 ms | -5.4% | 19.6% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | +4.6% -4.5% | 24.47 us | 23.37 us | -4.5% | 24.1% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | the same | +0.0% +0.0% | 56.57 kB | 56.57 kB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | -0.3% +4.5% | 1.66 ms | 1.74 ms | +4.5% | 22.1% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% | 3.19 MB | 3.19 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | +0.1% -0.3% | 88.02 us | 87.76 us | -0.3% | 3.9% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +0.5% +0.7% | 78.37 us | 78.89 us | +0.7% | 17.4% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% | 194.65 kB | 194.65 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +2.1% -0.3% | 260.96 us | 260.25 us | -0.3% | 5.0% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | -2.9% +1.7% | 22.48 ms | 22.87 ms | +1.7% | 7.4% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | +0.5% +0.2% | 1.59 ms | 1.59 ms | +0.2% | 33.1% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -0.9% -0.2% | 1.16 ms | 1.16 ms | -0.2% | 2.1% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +12.2% +0.2% | 581.29 us | 582.51 us | +0.2% | 43.8% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | -0.6% -0.2% | 1.33 ms | 1.32 ms | -0.2% | 6.9% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +3.0% -1.5% | 899.33 us | 885.68 us | -1.5% | 10.8% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +0.7% -0.7% | 92.21 us | 91.58 us | -0.7% | 28.1% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | -0.5% -1.2% | 61.26 us | 60.51 us | -1.2% | 8.5% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% | 170.21 kB | 170.21 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | +0.2% +6.0% | 21.52 us | 22.82 us | +6.0% | 11.0% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% +0.0% | 24.30 kB | 24.30 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | -0.4% +1.7% | 1.03 ms | 1.04 ms | +1.7% | 7.8% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% | 2.25 MB | 2.25 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | -0.2% -0.7% | 582.86 us | 578.87 us | -0.7% | 3.6% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | the same | +0.0% +0.0% | 884.75 kB | 884.75 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | +2.0% +1.0% | 27.22 ms | 27.50 ms | +1.0% | 30.9% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% +0.0% | 467.33 kB | 467.33 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | the same | +0.0% +0.0% | 126,975 | 126,975 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | -2.2% -5.5% | 145.09 ms | 137.07 ms | -5.5% | 20.9% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% +0.0% | 7.11 MB | 7.11 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | -3.1% -0.4% | 11.72 ms | 11.67 ms | -0.4% | 6.2% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% +0.0% | 248.14 kB | 248.14 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | +0.0% -2.0% | 2.71 ms | 2.65 ms | -2.0% | 11.2% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% +0.0% | 167.78 kB | 167.78 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | -1.4% -1.3% | 18.12 ms | 17.88 ms | -1.3% | 6.4% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% +0.0% | 285.65 kB | 285.65 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | the same | +0.0% +0.0% | 106,660 | 106,660 | +0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | -4.7% +15.2% | 36.77 ms | 42.34 ms | +15.2% | 39.0% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% +0.0% | 348.45 kB | 348.45 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | the same | +0.0% +0.0% | 103,057 | 103,057 | +0.0% | 0.0% |
| `tern-server/startup ready` | within noise | +4.4% -4.0% | 113.91 ms | 109.39 ms | -4.0% | 13.8% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | the same | +0.0% +0.0% | 20,640 | 20,640 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | +0.6% -0.2% | 27.37 ms | 27.31 ms | -0.2% | 36.7% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | +1.3% +0.2% | 14.35 ms | 14.37 ms | +0.2% | 10.4% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | +3.5% -0.2% | 14.32 ms | 14.30 ms | -0.2% | 4.9% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -1.3% -0.3% | 55.79 MB | 55.64 MB | -0.3% | 13.2% |
| `tern/memory idle/app` | within noise | -0.3% -0.0% | 17.99 MB | 17.99 MB | -0.0% | 1.0% |
| `tern/memory idle/helpers` | within noise | -0.3% +0.3% | 16.56 MB | 16.61 MB | +0.3% | 1.2% |
| `tern/memory idle/server` | within noise | -2.8% -1.4% | 21.29 MB | 20.99 MB | -1.4% | 33.7% |
| `tern/memory loaded/all` | within noise | -0.2% +0.8% | 65.55 MB | 66.04 MB | +0.8% | 3.3% |
| `tern/memory loaded/app` | within noise | -1.5% +2.0% | 29.09 MB | 29.68 MB | +2.0% | 6.4% |
| `tern/memory loaded/helpers` | within noise | -0.2% +0.4% | 16.54 MB | 16.60 MB | +0.4% | 1.3% |
| `tern/memory loaded/server` | within noise | +0.2% +0.1% | 19.88 MB | 19.90 MB | +0.1% | 3.8% |
| `tern/memory retained/all` | within noise | +0.4% +1.5% | 58.70 MB | 59.60 MB | +1.5% | 3.6% |
| `tern/memory retained/app` | within noise | -0.3% +4.7% | 23.30 MB | 24.40 MB | +4.7% | 7.7% |
| `tern/memory retained/helpers` | within noise | -0.5% +0.2% | 15.47 MB | 15.50 MB | +0.2% | 1.9% |
| `tern/memory retained/server` | within noise | +0.2% +0.2% | 19.87 MB | 19.90 MB | +0.2% | 3.7% |
| `tern/memory scrolled/all` | not compared | - - | - | 326.22 MB | - | - |
| `tern/memory scrolled/app` | not compared | - - | - | 166.45 MB | - | - |
| `tern/memory scrolled/helpers` | not compared | - - | - | 139.79 MB | - | - |
| `tern/memory scrolled/server` | not compared | - - | - | 19.66 MB | - | - |
| `tern/scrolling pages/first-view` | within noise | +8.1% | 988.95 ms | 1.07 s | +8.1% | 78.1% |
| `tern/scrolling pages/frame-median` | within noise | -0.1% | 3.19 ms | 3.19 ms | -0.1% | 41.0% |
| `tern/scrolling pages/frame-p95` | within noise | +0.1% | 4.14 ms | 4.14 ms | +0.1% | 86.6% |
| `tern/scrolling pages/frame-p99` | not assessed | +0.0% | 5.21 ms | 5.22 ms | +0.0% | 123.9% |
| `tern/scrolling pages/frames-late` | within noise | +6.2% | 6.50% | 6.90% | +6.2% | 53.8% |
| `tern/scrolling pages/frames-over-refresh` | within noise | - | 0.00% | 0.00% | - | - |
| `tern/startup existing/conversation` | within noise | +1.9% -1.3% | 565.45 ms | 558.12 ms | -1.3% | 7.5% |
| `tern/startup existing/first-frame` | within noise | -0.3% +1.2% | 128.82 ms | 130.34 ms | +1.2% | 1.9% |
| `tern/startup existing/thread-list` | within noise | +2.5% -2.5% | 440.73 ms | 429.84 ms | -2.5% | 7.5% |
| `tern/startup fresh/first-frame` | within noise | +0.4% +1.1% | 128.62 ms | 130.01 ms | +1.1% | 3.2% |
| `tern/startup fresh/thread-list` | within noise | +3.2% -0.2% | 442.24 ms | 441.35 ms | -0.2% | 7.4% |
| `tern/startup restart/conversation` | within noise | +0.9% -0.0% | 558.50 ms | 558.43 ms | -0.0% | 5.7% |
| `tern/startup restart/first-frame` | within noise | -0.3% +1.4% | 127.97 ms | 129.75 ms | +1.4% | 3.0% |
| `tern/startup restart/thread-list` | within noise | -0.3% -1.1% | 435.73 ms | 431.10 ms | -1.1% | 5.6% |

</details>
