# The benchmarks of `main`

Written by the workflow CI: Benchmark history. [What it means and how to read it](https://github.com/terndotdev/tern/blob/main/docs/performance.md#the-history-of-main). No number of one system says anything about another.

Every day is compared with v1.20261231.1 ([493682e16](https://github.com/terndotdev/tern/commit/493682e16c5968e63e4e02f65a56b986217c3706)), on the same runner, since 2026-12-31: it was the latest release when the history began.

## macOS

- The benchmarks: 2027-01-02, [011dbb613](https://github.com/terndotdev/tern/commit/011dbb6133c9716493f82aaddb4479173e84fd5a), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53284389793)), Apple M1 (Virtual), macos26 20261215.0569.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2027-01-02, [011dbb613](https://github.com/terndotdev/tern/commit/011dbb6133c9716493f82aaddb4479173e84fd5a), 43 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53284389793)), Apple M1 (Virtual), macos26 20261215.0569.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

### Counts that rose, confirmed by a second run

| Count | Commits | Issue | Still there | Before | After |
| --- | --- | --- | --- | ---: | ---: |
| `tern-server/startup ready/steps` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2039 | yes | 20,640 | 20,644 |
| `tern-server/reads long-thread/bounded/steps` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2038 | yes | 126,975 | 126,987 |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2037 | yes | 881.43 kB | 881.48 kB |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2036 | yes | 3.18 MB | 3.18 MB |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2035 | yes | 56.55 kB | 56.65 kB |

### Counts that differ from the release

| Count | Release | Now | Change |
| --- | ---: | ---: | ---: |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | 56.55 kB | 56.65 kB | +0.2% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | 3.18 MB | 3.18 MB | +0.0% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | 881.43 kB | 881.48 kB | +0.0% |
| `tern-server/reads long-thread/bounded/steps` | 126,975 | 126,987 | +0.0% |
| `tern-server/reads shell/resume/steps` | 106,660 | 106,658 | -0.0% |
| `tern-server/startup first-shell/steps` | 103,057 | 103,055 | -0.0% |
| `tern-server/startup ready/steps` | 20,640 | 20,644 | +0.0% |

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | +2.3% -6.0% +5.8% | 2.60 ms | 2.75 ms | +5.8% | 47.1% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% +0.0% +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | +7.8% -8.5% +2.0% | 2.24 ms | 2.29 ms | +2.0% | 74.3% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% +0.0% +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | +8.9% +0.4% +12.4% | 24.11 us | 27.10 us | +12.4% | 62.4% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% +0.0% +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | +6.5% +2.7% +5.6% | 6.79 ms | 7.17 ms | +5.6% | 59.9% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | +11.0% +3.9% +9.0% | 2.09 ms | 2.28 ms | +9.0% | 30.7% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% +0.0% +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +8.1% +0.7% -2.8% | 5.03 ms | 4.89 ms | -2.8% | 45.3% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% +0.0% +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | +3.1% -7.9% +1.7% | 22.42 ms | 22.80 ms | +1.7% | 30.2% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% +0.0% +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | +18.8% +0.5% +8.5% | 48.64 ms | 52.76 ms | +8.5% | 20.9% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% +0.0% +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +15.4% -2.2% +7.1% | 4.58 ms | 4.91 ms | +7.1% | 69.8% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% +0.0% +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | within noise | +11.7% +1.0% +6.6% | 23.58 us | 25.13 us | +6.6% | 22.2% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - - - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - - - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +3.5% +3.9% +2.3% | 4.83 ms | 4.94 ms | +2.3% | 35.7% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% +0.0% +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +1.5% -9.2% -5.1% | 4.87 ms | 4.62 ms | -5.1% | 63.2% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% +0.0% +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | +9.0% -8.3% -0.1% | 134.79 us | 134.59 us | -0.1% | 44.3% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +4.8% +2.1% -2.0% | 7.39 ms | 7.24 ms | -2.0% | 48.4% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | +23.7% -2.8% +1.4% | 14.40 us | 14.61 us | +1.4% | 58.0% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | more | +0.0% +0.0% +0.2% | 56.55 kB | 56.65 kB | +0.2% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% +0.0% +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | +24.5% -4.7% +3.7% | 1.05 ms | 1.08 ms | +3.7% | 56.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | more | +0.0% +0.0% +0.0% | 3.18 MB | 3.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | +2.4% -14.5% +3.1% | 65.81 us | 67.87 us | +3.1% | 34.5% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% +0.0% +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +4.9% -6.6% +7.2% | 51.47 us | 55.19 us | +7.2% | 61.1% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 194.20 kB | 194.20 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +3.6% -4.8% -1.6% | 239.08 us | 235.23 us | -1.6% | 23.4% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% +0.0% +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | +6.3% -9.6% -1.6% | 18.48 ms | 18.18 ms | -1.6% | 24.3% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% +0.0% +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | +7.5% -17.0% +9.9% | 499.41 us | 548.69 us | +9.9% | 32.6% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% +0.0% +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -1.9% -5.3% +5.0% | 643.26 us | 675.43 us | +5.0% | 23.6% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% +0.0% +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +5.2% -6.1% +3.0% | 386.79 us | 398.30 us | +3.0% | 23.0% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% +0.0% +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | +5.3% -12.9% +8.4% | 760.49 us | 824.68 us | +8.4% | 31.5% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% +0.0% +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +4.7% -10.0% +14.1% | 379.75 us | 433.45 us | +14.1% | 44.1% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +22.2% -8.5% -9.0% | 66.27 us | 60.29 us | -9.0% | 73.7% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% +0.0% +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | +4.2% +0.2% +10.5% | 39.87 us | 44.06 us | +10.5% | 28.0% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 169.78 kB | 169.78 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | -0.7% -7.2% +6.1% | 10.96 us | 11.63 us | +6.1% | 34.4% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 24.28 kB | 24.28 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% +0.0% +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | +10.0% -26.2% +8.7% | 641.65 us | 697.50 us | +8.7% | 32.1% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.24 MB | 2.24 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | +4.6% -17.0% +6.3% | 359.10 us | 381.61 us | +6.3% | 27.4% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | more | +0.0% +0.0% +0.0% | 881.43 kB | 881.48 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% +0.0% +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | +14.0% -0.9% -0.5% | 19.82 ms | 19.72 ms | -0.5% | 20.4% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% +0.0% +0.0% | 467.19 kB | 467.19 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% +0.0% +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | more | +0.0% +0.0% +0.0% | 126,975 | 126,987 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | +30.2% +8.1% +7.8% | 58.98 ms | 63.59 ms | +7.8% | 16.3% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% +0.0% +0.0% | 7.10 MB | 7.10 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% +0.0% +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% +0.0% +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | +12.1% -0.6% +14.7% | 8.52 ms | 9.77 ms | +14.7% | 35.8% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% +0.0% +0.0% | 248.00 kB | 248.00 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% +0.0% +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% +0.0% +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | +35.3% -2.4% +1.5% | 1.95 ms | 1.97 ms | +1.5% | 48.3% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% +0.0% +0.0% | 167.75 kB | 167.75 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% +0.0% +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | +22.7% -12.5% +0.2% | 13.64 ms | 13.67 ms | +0.2% | 27.2% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% +0.0% +0.0% | 285.57 kB | 285.57 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% +0.0% +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | fewer | +0.0% +0.0% -0.0% | 106,660 | 106,658 | -0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | +0.9% -11.3% +19.3% | 26.15 ms | 31.18 ms | +19.3% | 76.5% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% +0.0% +0.0% | 348.41 kB | 348.41 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | fewer | +0.0% +0.0% -0.0% | 103,057 | 103,055 | -0.0% | 0.0% |
| `tern-server/startup ready` | within noise | +1.8% -5.5% +3.1% | 380.20 ms | 391.82 ms | +3.1% | 22.5% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% +0.0% +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% +0.0% +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | more | +0.0% +0.0% +0.0% | 20,640 | 20,644 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | -7.1% -1.7% +14.4% | 10.48 ms | 11.99 ms | +14.4% | 83.1% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | -5.6% -2.0% +13.8% | 10.70 ms | 12.18 ms | +13.8% | 86.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | +4.3% -14.7% +6.0% | 11.35 ms | 12.04 ms | +6.0% | 72.8% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -1.8% -3.7% +0.7% | 78.72 MB | 79.28 MB | +0.7% | 4.0% |
| `tern/memory idle/app` | within noise | -2.2% -4.3% -1.5% | 51.62 MB | 50.87 MB | -1.5% | 8.2% |
| `tern/memory idle/helpers` | within noise | -0.2% +0.1% +0.5% | 15.84 MB | 15.92 MB | +0.5% | 1.4% |
| `tern/memory idle/server` | within noise | -11.5% +2.8% +4.2% | 11.55 MB | 12.04 MB | +4.2% | 13.0% |
| `tern/memory loaded/all` | within noise | -0.2% -1.5% +0.7% | 90.87 MB | 91.49 MB | +0.7% | 2.9% |
| `tern/memory loaded/app` | within noise | -1.6% -2.6% +0.1% | 63.83 MB | 63.90 MB | +0.1% | 4.6% |
| `tern/memory loaded/helpers` | within noise | -0.2% +0.1% +0.5% | 15.84 MB | 15.92 MB | +0.5% | 1.4% |
| `tern/memory loaded/server` | within noise | +3.3% +1.1% +2.9% | 11.40 MB | 11.73 MB | +2.9% | 7.0% |
| `tern/memory retained/all` | within noise | -0.3% -1.5% +0.7% | 90.86 MB | 91.47 MB | +0.7% | 3.8% |
| `tern/memory retained/app` | within noise | -1.6% -2.5% -0.1% | 63.91 MB | 63.86 MB | -0.1% | 5.6% |
| `tern/memory retained/helpers` | within noise | -0.2% +0.1% +0.5% | 15.84 MB | 15.92 MB | +0.5% | 1.4% |
| `tern/memory retained/server` | within noise | +3.4% +1.0% +3.4% | 11.36 MB | 11.74 MB | +3.4% | 6.1% |
| `tern/memory scrolled/all` | within noise | +1.2% +0.1% -0.2% | 244.53 MB | 243.93 MB | -0.2% | 3.2% |
| `tern/memory scrolled/app` | within noise | +1.4% +0.1% -0.4% | 217.11 MB | 216.19 MB | -0.4% | 3.5% |
| `tern/memory scrolled/helpers` | within noise | +0.2% -0.1% +0.2% | 15.88 MB | 15.91 MB | +0.2% | 0.8% |
| `tern/memory scrolled/server` | within noise | -0.2% +2.5% +2.6% | 11.43 MB | 11.72 MB | +2.6% | 5.1% |
| `tern/scrolling messages/first-view` | within noise | -11.6% - -23.4% | 28.21 s | 21.61 s | -23.4% | 106.3% |
| `tern/scrolling messages/frame-median` | within noise | +0.6% - -1.0% | 6.22 ms | 6.16 ms | -1.0% | 5.7% |
| `tern/scrolling messages/frame-p95` | within noise | -3.0% - +0.1% | 9.71 ms | 9.72 ms | +0.1% | 25.3% |
| `tern/scrolling messages/frame-p99` | not assessed | -0.9% - -6.3% | 12.11 ms | 11.34 ms | -6.3% | 31.0% |
| `tern/scrolling messages/frames-late` | within noise | -18.2% - -25.0% | 1.60% | 1.20% | -25.0% | 137.5% |
| `tern/scrolling messages/frames-over-refresh` | within noise | +0.0% - -100.0% | 0.10% | 0.00% | -100.0% | 600.0% |
| `tern/scrolling messages/older-page` | within noise | +1.5% - -5.5% | 27.95 ms | 26.40 ms | -5.5% | 16.3% |
| `tern/scrolling pages/first-view` | within noise | -9.9% - -59.7% | 39.04 s | 15.73 s | -59.7% | 90.9% |
| `tern/scrolling pages/frame-median` | within noise | +0.7% - -0.8% | 5.98 ms | 5.94 ms | -0.8% | 15.7% |
| `tern/scrolling pages/frame-p95` | within noise | -0.3% - -0.6% | 7.58 ms | 7.54 ms | -0.6% | 3.1% |
| `tern/scrolling pages/frame-p99` | not assessed | -2.1% - -0.4% | 8.92 ms | 8.88 ms | -0.4% | 20.7% |
| `tern/scrolling pages/frames-late` | within noise | +100.0% - +50.0% | 0.20% | 0.30% | +50.0% | 250.0% |
| `tern/scrolling pages/frames-over-refresh` | within noise | -100.0% - - | 0.00% | 0.00% | - | - |
| `tern/scrolling work/first-view` | faster | -1.9% -8.7% -99.5% | 33.14 s | 178.85 ms | -99.5% | 85.6% |
| `tern/scrolling work/frame-median` | within noise | +1.1% +1.0% +1.5% | 5.99 ms | 6.08 ms | +1.5% | 12.6% |
| `tern/scrolling work/frame-p95` | within noise | -8.0% -3.7% -4.5% | 9.04 ms | 8.63 ms | -4.5% | 7.0% |
| `tern/scrolling work/frame-p99` | not assessed | -30.7% -30.8% -30.5% | 15.02 ms | 10.45 ms | -30.5% | 15.1% |
| `tern/scrolling work/frames-late` | less | -72.0% -61.9% -59.1% | 2.20% | 0.90% | -59.1% | 40.9% |
| `tern/scrolling work/frames-over-refresh` | less | -85.7% -85.7% -85.7% | 0.70% | 0.10% | -85.7% | 57.1% |
| `tern/startup existing/conversation` | within noise | +1.0% -3.9% -1.8% | 1.14 s | 1.12 s | -1.8% | 64.1% |
| `tern/startup existing/first-frame` | within noise | +2.6% -3.8% -6.7% | 256.03 ms | 238.99 ms | -6.7% | 105.5% |
| `tern/startup existing/thread-list` | within noise | +1.9% -4.4% -2.4% | 1.06 s | 1.03 s | -2.4% | 64.2% |
| `tern/startup fresh/first-frame` | within noise | +6.2% -6.6% -3.9% | 245.72 ms | 236.04 ms | -3.9% | 78.4% |
| `tern/startup fresh/thread-list` | within noise | +4.5% +0.8% -3.6% | 1.04 s | 998.82 ms | -3.6% | 55.7% |
| `tern/startup restart/conversation` | within noise | +7.2% -3.6% +1.9% | 1.15 s | 1.17 s | +1.9% | 44.1% |
| `tern/startup restart/first-frame` | within noise | +5.9% -0.4% +6.1% | 245.15 ms | 260.19 ms | +6.1% | 72.9% |
| `tern/startup restart/thread-list` | within noise | +9.3% -4.1% +4.1% | 1.04 s | 1.08 s | +4.1% | 45.6% |

</details>

### Series that started anew

- 2027-01-02, since the workload changed: `tern/memory idle/all`, `tern/memory idle/app`, `tern/memory idle/helpers`, `tern/memory idle/server`, `tern/memory loaded/all`, `tern/memory loaded/app`, `tern/memory loaded/helpers`, `tern/memory loaded/server`, `tern/memory retained/all`, `tern/memory retained/app`, `tern/memory retained/helpers`, `tern/memory retained/server` and 23 more

## Linux

- The benchmarks: 2027-01-02, [011dbb613](https://github.com/terndotdev/tern/commit/011dbb6133c9716493f82aaddb4479173e84fd5a), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53284389793)), AMD EPYC 7763 64-Core Processor, ubuntu24 20261129.29.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2027-01-02, [011dbb613](https://github.com/terndotdev/tern/commit/011dbb6133c9716493f82aaddb4479173e84fd5a), 37 numbers, 6 without a number ([run](https://github.com/terndotdev/tern/actions/runs/53284389793)), AMD EPYC 9V45 96-Core Processor, ubuntu24 20261129.29.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

### Counts that rose, confirmed by a second run

| Count | Commits | Issue | Still there | Before | After |
| --- | --- | --- | --- | ---: | ---: |
| `tern-server/startup ready/steps` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2039 | yes | 20,640 | 20,644 |
| `tern-server/reads long-thread/bounded/steps` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2038 | yes | 126,975 | 126,987 |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2037 | yes | 884.75 kB | 884.80 kB |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2036 | yes | 3.19 MB | 3.19 MB |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2035 | yes | 56.57 kB | 56.66 kB |

### Counts that differ from the release

| Count | Release | Now | Change |
| --- | ---: | ---: | ---: |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | 56.57 kB | 56.66 kB | +0.2% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | 3.19 MB | 3.19 MB | +0.0% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | 884.75 kB | 884.80 kB | +0.0% |
| `tern-server/reads long-thread/bounded/steps` | 126,975 | 126,987 | +0.0% |
| `tern-server/reads shell/resume/steps` | 106,660 | 106,658 | -0.0% |
| `tern-server/startup first-shell/steps` | 103,057 | 103,055 | -0.0% |
| `tern-server/startup ready/steps` | 20,640 | 20,644 | +0.0% |

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | -0.4% +0.1% -0.0% | 2.59 ms | 2.59 ms | -0.0% | 0.8% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% +0.0% +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | slower | -0.8% -1.1% +1.2% | 2.39 ms | 2.42 ms | +1.2% | 0.8% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% +0.0% +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | -0.8% -0.4% +0.8% | 37.23 us | 37.54 us | +0.8% | 1.7% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% +0.0% +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | slower | -0.1% -0.8% +1.5% | 7.11 ms | 7.22 ms | +1.5% | 1.2% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | -0.2% -0.4% +0.8% | 1.78 ms | 1.79 ms | +0.8% | 1.3% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% +0.0% +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +0.7% -0.2% +0.4% | 9.01 ms | 9.04 ms | +0.4% | 0.8% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% +0.0% +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | within noise | -0.6% -1.7% +2.3% | 18.30 ms | 18.73 ms | +2.3% | 10.6% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% +0.0% +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | +1.3% +0.0% +0.4% | 90.31 ms | 90.67 ms | +0.4% | 0.8% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% +0.0% +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +2.3% +0.0% +0.5% | 8.22 ms | 8.26 ms | +0.5% | 1.7% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% +0.0% +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | within noise | +0.2% -6.1% +1.3% | 30.19 us | 30.57 us | +1.3% | 3.0% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - - - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - - - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +1.1% +0.0% +0.5% | 8.55 ms | 8.59 ms | +0.5% | 1.7% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% +0.0% +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +2.4% +0.2% -0.3% | 8.39 ms | 8.36 ms | -0.3% | 2.6% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% +0.0% +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | +1.6% +0.0% -1.8% | 185.63 us | 182.28 us | -1.8% | 5.1% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +2.1% +0.1% -0.6% | 11.88 ms | 11.81 ms | -0.6% | 1.6% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | -0.5% +0.1% +1.3% | 15.63 us | 15.83 us | +1.3% | 5.8% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | more | +0.0% +0.0% +0.2% | 56.57 kB | 56.66 kB | +0.2% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% +0.0% +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | +0.9% -0.0% +1.5% | 1.62 ms | 1.64 ms | +1.5% | 2.3% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | more | +0.0% +0.0% +0.0% | 3.19 MB | 3.19 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | -0.1% -0.7% -1.8% | 58.14 us | 57.09 us | -1.8% | 28.3% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% +0.0% +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +3.3% -1.3% +0.9% | 81.34 us | 82.04 us | +0.9% | 3.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 194.65 kB | 194.65 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +1.5% -0.6% +0.4% | 168.70 us | 169.37 us | +0.4% | 1.7% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% +0.0% +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | +0.5% -0.7% -1.7% | 15.34 ms | 15.08 ms | -1.7% | 4.6% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% +0.0% +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | -2.3% +0.4% -0.7% | 651.32 us | 646.72 us | -0.7% | 1.2% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% +0.0% +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -1.4% +1.5% -0.3% | 729.83 us | 727.37 us | -0.3% | 1.6% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% +0.0% +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | slower | +0.0% -0.1% +2.8% | 399.49 us | 410.69 us | +2.8% | 2.7% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% +0.0% +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | -0.7% -1.0% +0.3% | 765.94 us | 768.11 us | +0.3% | 2.3% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% +0.0% +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +0.6% +2.4% -0.0% | 556.86 us | 556.84 us | -0.0% | 1.5% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +2.1% -0.5% +0.2% | 78.93 us | 79.05 us | +0.2% | 8.7% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% +0.0% +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | -3.5% +1.5% +1.2% | 56.00 us | 56.65 us | +1.2% | 2.6% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 170.21 kB | 170.21 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | -0.1% +0.3% -0.3% | 19.83 us | 19.77 us | -0.3% | 2.8% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 24.30 kB | 24.30 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% +0.0% +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | +1.5% +1.8% +0.7% | 1.03 ms | 1.04 ms | +0.7% | 2.4% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.25 MB | 2.25 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | +0.8% -0.9% +0.3% | 590.18 us | 591.90 us | +0.3% | 2.2% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | more | +0.0% +0.0% +0.0% | 884.75 kB | 884.80 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% +0.0% +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | -0.1% -0.4% -1.9% | 23.53 ms | 23.08 ms | -1.9% | 5.3% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% +0.0% +0.0% | 467.19 kB | 467.19 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% +0.0% +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | more | +0.0% +0.0% +0.0% | 126,975 | 126,987 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | -0.7% +0.3% -0.8% | 115.42 ms | 114.55 ms | -0.8% | 27.2% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% +0.0% +0.0% | 7.10 MB | 7.10 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% +0.0% +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% +0.0% +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | -2.8% -2.3% +6.5% | 11.44 ms | 12.19 ms | +6.5% | 13.6% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% +0.0% +0.0% | 248.00 kB | 248.00 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% +0.0% +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% +0.0% +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | -1.2% -3.5% +0.3% | 2.80 ms | 2.80 ms | +0.3% | 14.1% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% +0.0% +0.0% | 167.75 kB | 167.75 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% +0.0% +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | +0.6% -0.1% -2.1% | 17.49 ms | 17.12 ms | -2.1% | 8.2% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% +0.0% +0.0% | 285.57 kB | 285.57 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% +0.0% +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | fewer | +0.0% +0.0% -0.0% | 106,660 | 106,658 | -0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | +2.6% +2.0% +6.8% | 42.30 ms | 45.18 ms | +6.8% | 29.0% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% +0.0% +0.0% | 348.41 kB | 348.41 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | fewer | +0.0% +0.0% -0.0% | 103,057 | 103,055 | -0.0% | 0.0% |
| `tern-server/startup ready` | within noise | -14.6% -0.6% +0.7% | 91.39 ms | 92.04 ms | +0.7% | 10.2% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% +0.0% +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% +0.0% +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | more | +0.0% +0.0% +0.0% | 20,640 | 20,644 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | -0.0% -0.2% -1.0% | 21.87 ms | 21.65 ms | -1.0% | 3.8% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | +0.2% -0.3% -0.8% | 21.79 ms | 21.62 ms | -0.8% | 3.6% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | -1.3% -0.2% -0.3% | 21.80 ms | 21.74 ms | -0.3% | 3.7% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -0.2% +0.0% +0.6% | 133.68 MB | 134.48 MB | +0.6% | 0.7% |
| `tern/memory idle/app` | within noise | -0.1% +0.1% +0.3% | 88.31 MB | 88.58 MB | +0.3% | 0.4% |
| `tern/memory idle/helpers` | within noise | +0.0% +0.1% -0.2% | 11.33 MB | 11.31 MB | -0.2% | 0.3% |
| `tern/memory idle/server` | within noise | -0.2% -0.3% +1.7% | 34.15 MB | 34.73 MB | +1.7% | 2.4% |
| `tern/memory loaded/all` | within noise | -0.3% -0.2% +0.4% | 152.06 MB | 152.60 MB | +0.4% | 1.7% |
| `tern/memory loaded/app` | within noise | +0.2% +0.1% +0.8% | 103.10 MB | 103.90 MB | +0.8% | 1.4% |
| `tern/memory loaded/helpers` | within noise | +0.0% +0.1% -0.2% | 11.33 MB | 11.31 MB | -0.2% | 0.3% |
| `tern/memory loaded/server` | within noise | -0.6% -1.7% -2.3% | 38.20 MB | 37.33 MB | -2.3% | 7.6% |
| `tern/memory retained/all` | within noise | -0.3% -0.2% +0.3% | 152.06 MB | 152.45 MB | +0.3% | 1.4% |
| `tern/memory retained/app` | within noise | +0.2% +0.1% +0.8% | 103.10 MB | 103.91 MB | +0.8% | 1.4% |
| `tern/memory retained/helpers` | within noise | +0.0% +0.1% -0.2% | 11.33 MB | 11.31 MB | -0.2% | 0.3% |
| `tern/memory retained/server` | within noise | -0.7% -1.7% -2.9% | 38.21 MB | 37.11 MB | -2.9% | 7.6% |
| `tern/memory scrolled/all` | within noise | +2.7% +1.4% -2.6% | 467.55 MB | 455.41 MB | -2.6% | 4.2% |
| `tern/memory scrolled/app` | within noise | +3.4% +1.5% -2.3% | 346.59 MB | 338.56 MB | -2.3% | 5.6% |
| `tern/memory scrolled/helpers` | within noise | +0.0% -0.0% -0.1% | 80.89 MB | 80.83 MB | -0.1% | 0.7% |
| `tern/memory scrolled/server` | within noise | +1.0% +1.1% -0.3% | 39.31 MB | 39.20 MB | -0.3% | 9.6% |
| `tern/scrolling messages/first-view` | within noise | +0.2% +0.8% +1.2% | 112.20 ms | 113.50 ms | +1.2% | 47.1% |
| `tern/scrolling messages/frame-median` | within noise | -0.9% -3.0% -0.4% | 4.96 ms | 4.94 ms | -0.4% | 21.7% |
| `tern/scrolling messages/frame-p95` | within noise | -3.1% -0.2% -1.9% | 7.42 ms | 7.28 ms | -1.9% | 20.0% |
| `tern/scrolling messages/frame-p99` | not assessed | +0.2% +0.5% -0.1% | 19.15 ms | 19.14 ms | -0.1% | 10.2% |
| `tern/scrolling messages/frames-late` | within noise | +7.1% -6.3% -9.7% | 3.10% | 2.80% | -9.7% | 32.3% |
| `tern/scrolling messages/frames-over-refresh` | within noise | -11.1% -4.5% -4.5% | 2.20% | 2.10% | -4.5% | 18.2% |
| `tern/scrolling messages/older-page` | within noise | -2.1% -0.9% -1.0% | 40.20 ms | 39.80 ms | -1.0% | 8.1% |
| `tern/scrolling work/first-view` | within noise | -0.2% -1.2% +2.2% | 144.20 ms | 147.40 ms | +2.2% | 9.9% |
| `tern/scrolling work/frame-median` | within noise | -5.5% -7.5% -8.0% | 3.91 ms | 3.60 ms | -8.0% | 26.7% |
| `tern/scrolling work/frame-p95` | within noise | -11.1% -22.4% -19.0% | 5.51 ms | 4.46 ms | -19.0% | 20.8% |
| `tern/scrolling work/frame-p99` | not assessed | -21.5% -31.9% -28.5% | 7.22 ms | 5.16 ms | -28.5% | 17.9% |
| `tern/scrolling work/frames-late` | within noise | -100.0% -73.3% -33.3% | 0.30% | 0.20% | -33.3% | 200.0% |
| `tern/scrolling work/frames-over-refresh` | within noise | - - - | 0.00% | 0.00% | - | - |
| `tern/startup existing/conversation` | within noise | -4.1% +1.4% +2.6% | 440.58 ms | 451.97 ms | +2.6% | 8.3% |
| `tern/startup existing/first-frame` | within noise | -6.1% +1.7% +1.6% | 133.87 ms | 136.01 ms | +1.6% | 11.9% |
| `tern/startup existing/thread-list` | within noise | -3.9% +1.5% +1.9% | 332.78 ms | 339.04 ms | +1.9% | 9.8% |
| `tern/startup fresh/first-frame` | within noise | -7.5% +1.8% +2.4% | 161.26 ms | 165.18 ms | +2.4% | 15.0% |
| `tern/startup fresh/thread-list` | within noise | -5.7% +0.6% +0.7% | 548.25 ms | 551.88 ms | +0.7% | 12.6% |
| `tern/startup restart/conversation` | within noise | -3.6% +1.1% -0.0% | 418.01 ms | 417.88 ms | -0.0% | 8.7% |
| `tern/startup restart/first-frame` | within noise | -4.0% +1.0% +1.3% | 133.42 ms | 135.12 ms | +1.3% | 9.8% |
| `tern/startup restart/thread-list` | within noise | -3.9% +0.8% +0.6% | 331.16 ms | 333.15 ms | +0.6% | 9.8% |

</details>

### Series that started anew

- 2027-01-02, since the workload changed: `tern/memory idle/all`, `tern/memory idle/app`, `tern/memory idle/helpers`, `tern/memory idle/server`, `tern/memory loaded/all`, `tern/memory loaded/app`, `tern/memory loaded/helpers`, `tern/memory loaded/server`, `tern/memory retained/all`, `tern/memory retained/app`, `tern/memory retained/helpers`, `tern/memory retained/server` and 17 more

## Windows

- The benchmarks: 2027-01-02, [011dbb613](https://github.com/terndotdev/tern/commit/011dbb6133c9716493f82aaddb4479173e84fd5a), 127 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53284389793)), AMD64 Family 25 Model 17 Stepping 1, AuthenticAMD, win25-vs2026 20261213.340.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1
- The app: 2027-01-02, [011dbb613](https://github.com/terndotdev/tern/commit/011dbb6133c9716493f82aaddb4479173e84fd5a), 43 numbers ([run](https://github.com/terndotdev/tern/actions/runs/53284389793)), AMD64 Family 26 Model 2 Stepping 1, AuthenticAMD, win25-vs2026 20261213.340.1, rustc 1.99.1 (58cf8f9c3 2026-10-13), Node v26.13.1, beside v1.20261231.1

### Counts that rose, confirmed by a second run

| Count | Commits | Issue | Still there | Before | After |
| --- | --- | --- | --- | ---: | ---: |
| `tern-server/startup ready/steps` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2039 | yes | 20,640 | 20,644 |
| `tern-server/reads long-thread/bounded/steps` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2038 | yes | 126,975 | 126,987 |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2037 | yes | 884.75 kB | 884.80 kB |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2036 | yes | 3.19 MB | 3.19 MB |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | [c512b6301...011dbb613](https://github.com/terndotdev/tern/compare/c512b63012137a02f646a55bf2d720ab931503bf...011dbb6133c9716493f82aaddb4479173e84fd5a) | #2035 | yes | 56.57 kB | 56.66 kB |

### Counts that differ from the release

| Count | Release | Now | Change |
| --- | ---: | ---: | ---: |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | 56.57 kB | 56.66 kB | +0.2% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | 3.19 MB | 3.19 MB | +0.0% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | 884.75 kB | 884.80 kB | +0.0% |
| `tern-server/reads long-thread/bounded/steps` | 126,975 | 126,987 | +0.0% |
| `tern-server/reads shell/resume/steps` | 106,660 | 106,658 | -0.0% |
| `tern-server/startup first-shell/steps` | 103,057 | 103,055 | -0.0% |
| `tern-server/startup ready/steps` | 20,640 | 20,644 | +0.0% |

<details><summary>Every number against the release</summary>

| Workload | Assessment | Last 7 measured days | Release | Now | Change | Noise |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `tern-command-output/output command-step/256-byte-frames` | within noise | +2.6% +0.1% -0.5% | 3.10 ms | 3.09 ms | -0.5% | 5.0% |
| `tern-command-output/output command-step/256-byte-frames/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.69 MB | 2.69 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/256-byte-frames/allocations` | the same | +0.0% +0.0% +0.0% | 41,958 | 41,958 | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames` | within noise | +2.6% +4.4% +0.3% | 2.68 ms | 2.69 ms | +0.3% | 5.9% |
| `tern-command-output/output command-step/4096-byte-frames/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.55 MB | 2.55 MB | +0.0% | 0.0% |
| `tern-command-output/output command-step/4096-byte-frames/allocations` | the same | +0.0% +0.0% +0.0% | 37,796 | 37,796 | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled` | within noise | +0.2% +3.9% -1.2% | 23.72 us | 23.44 us | -1.2% | 5.5% |
| `tern-command-output/output command-step/styled/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 311.14 kB | 311.14 kB | +0.0% | 0.0% |
| `tern-command-output/output command-step/styled/allocations` | the same | +0.0% +0.0% +0.0% | 21 | 21 | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks` | within noise | -0.0% +3.0% -0.5% | 8.20 ms | 8.15 ms | -0.5% | 6.9% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 7.82 MB | 7.82 MB | +0.0% | 0.0% |
| `tern-command-output/output docker-log/4096-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 113,351 | 113,351 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search` | within noise | -0.8% -2.6% -1.6% | 1.83 ms | 1.80 ms | -1.6% | 2.9% |
| `tern-conversation/conversation find-100/search/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.42 MB | 2.42 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/search/allocations` | the same | +0.0% +0.0% +0.0% | 19,705 | 19,705 | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments` | within noise | +0.9% -0.9% -0.2% | 7.87 ms | 7.86 ms | -0.2% | 3.7% |
| `tern-conversation/conversation find-100/segments/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.48 MB | 26.48 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-100/segments/allocations` | the same | +0.0% +0.0% +0.0% | 42,051 | 42,051 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search` | faster | -0.6% -0.9% -2.9% | 18.92 ms | 18.37 ms | -2.9% | 1.4% |
| `tern-conversation/conversation find-1000/search/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 24.37 MB | 24.37 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/search/allocations` | the same | +0.0% +0.0% +0.0% | 197,005 | 197,005 | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments` | within noise | -0.3% +3.0% +0.4% | 79.43 ms | 79.75 ms | +0.4% | 3.2% |
| `tern-conversation/conversation find-1000/segments/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 264.80 MB | 264.80 MB | +0.0% | 0.0% |
| `tern-conversation/conversation find-1000/segments/allocations` | the same | +0.0% +0.0% +0.0% | 420,501 | 420,501 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images` | within noise | +1.5% +0.7% -0.5% | 7.35 ms | 7.31 ms | -0.5% | 1.2% |
| `tern-conversation/conversation markdown/answer-images/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.18 MB | 26.18 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/answer-images/allocations` | the same | +0.0% +0.0% +0.0% | 39,150 | 39,150 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/composed` | within noise | +0.6% +28.3% +0.5% | 21.17 us | 21.27 us | +0.5% | 5.4% |
| `tern-conversation/conversation markdown/link-labels/composed/allocated-bytes` | the same | - - - | 0 B | 0 B | - | - |
| `tern-conversation/conversation markdown/link-labels/composed/allocations` | the same | - - - | 0 | 0 | - | - |
| `tern-conversation/conversation markdown/link-labels/decomposed` | within noise | +1.6% +3.0% +0.7% | 7.52 ms | 7.58 ms | +0.7% | 2.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.24 MB | 26.24 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/link-labels/decomposed/allocations` | the same | +0.0% +0.0% +0.0% | 39,200 | 39,200 | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text` | within noise | +1.4% -0.1% -1.4% | 7.57 ms | 7.46 ms | -1.4% | 2.1% |
| `tern-conversation/conversation markdown/plain-text/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 26.29 MB | 26.29 MB | +0.0% | 0.0% |
| `tern-conversation/conversation markdown/plain-text/allocations` | the same | +0.0% +0.0% +0.0% | 41,400 | 41,400 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn` | within noise | -1.0% -0.8% +1.2% | 215.03 us | 217.54 us | +1.2% | 2.7% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 302.29 kB | 302.29 kB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-100/stream-a-turn/allocations` | the same | +0.0% +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn` | within noise | +0.1% -5.4% -1.9% | 11.64 ms | 11.41 ms | -1.9% | 2.3% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.79 MB | 2.79 MB | +0.0% | 0.0% |
| `tern-conversation/conversation messages-1000/stream-a-turn/allocations` | the same | +0.0% +0.0% +0.0% | 416 | 416 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/apply` | within noise | +4.6% -4.5% +7.9% | 19.94 us | 21.52 us | +7.9% | 20.4% |
| `tern-conversation/conversation thread-stream/apply/allocated-bytes` | more | +0.0% +0.0% +0.2% | 56.57 kB | 56.66 kB | +0.2% | 0.0% |
| `tern-conversation/conversation thread-stream/apply/allocations` | the same | +0.0% +0.0% +0.0% | 249 | 249 | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply` | within noise | -0.3% +4.5% +2.9% | 1.59 ms | 1.63 ms | +2.9% | 2.9% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocated-bytes` | more | +0.0% +0.0% +0.0% | 3.19 MB | 3.19 MB | +0.0% | 0.0% |
| `tern-conversation/conversation thread-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% +0.0% | 14,431 | 14,431 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply` | within noise | +0.1% -0.3% +0.7% | 82.49 us | 83.10 us | +0.7% | 8.5% |
| `tern-core/shell shell-stream/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 9.22 kB | 9.22 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/apply/allocations` | the same | +0.0% +0.0% +0.0% | 256 | 256 | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply` | within noise | +0.5% +0.7% +0.2% | 80.39 us | 80.57 us | +0.2% | 0.6% |
| `tern-core/shell shell-stream/decode-and-apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 194.65 kB | 194.65 kB | +0.0% | 0.0% |
| `tern-core/shell shell-stream/decode-and-apply/allocations` | the same | +0.0% +0.0% +0.0% | 640 | 640 | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply` | within noise | +2.1% -0.3% +2.1% | 255.03 us | 260.46 us | +2.1% | 12.2% |
| `tern-core/shell threads-100/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 91.58 kB | 91.58 kB | +0.0% | 0.0% |
| `tern-core/shell threads-100/apply/allocations` | the same | +0.0% +0.0% +0.0% | 6,105 | 6,105 | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply` | within noise | -2.9% +1.7% +3.2% | 21.99 ms | 22.70 ms | +3.2% | 17.1% |
| `tern-core/shell threads-1000/apply/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 8.95 MB | 8.95 MB | +0.0% | 0.0% |
| `tern-core/shell threads-1000/apply/allocations` | the same | +0.0% +0.0% +0.0% | 596,550 | 596,550 | +0.0% | 0.0% |
| `tern-git/diff large-file/lines` | within noise | +0.5% +0.2% +0.7% | 1.01 ms | 1.02 ms | +0.7% | 2.4% |
| `tern-git/diff large-file/lines/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 5.24 MB | 5.24 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/lines/allocations` | the same | +0.0% +0.0% +0.0% | 15 | 15 | +0.0% | 0.0% |
| `tern-git/diff large-file/parse` | within noise | -0.9% -0.2% -1.4% | 760.22 us | 749.57 us | -1.4% | 2.0% |
| `tern-git/diff large-file/parse/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.08 MB | 2.08 MB | +0.0% | 0.0% |
| `tern-git/diff large-file/parse/allocations` | the same | +0.0% +0.0% +0.0% | 12 | 12 | +0.0% | 0.0% |
| `tern-git/diff many-files/lines` | within noise | +12.2% +0.2% +5.7% | 471.84 us | 498.65 us | +5.7% | 25.6% |
| `tern-git/diff many-files/lines/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.76 MB | 1.76 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/lines/allocations` | the same | +0.0% +0.0% +0.0% | 3,400 | 3,400 | +0.0% | 0.0% |
| `tern-git/diff many-files/parse` | within noise | -0.6% -0.2% -0.3% | 964.34 us | 961.73 us | -0.3% | 4.7% |
| `tern-git/diff many-files/parse/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.64 MB | 1.64 MB | +0.0% | 0.0% |
| `tern-git/diff many-files/parse/allocations` | the same | +0.0% +0.0% +0.0% | 14,011 | 14,011 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope` | within noise | +3.0% -1.5% +26.5% | 631.19 us | 798.75 us | +26.5% | 64.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 4.39 MB | 4.39 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 1,156 | 1,156 | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values` | within noise | +0.7% -0.7% -0.5% | 72.27 us | 71.92 us | -0.5% | 13.1% |
| `tern-protocol/decode shadow-turn-items/values/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 1.09 MB | 1.09 MB | +0.0% | 0.0% |
| `tern-protocol/decode shadow-turn-items/values/allocations` | the same | +0.0% +0.0% +0.0% | 546 | 546 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope` | within noise | -0.5% -1.2% -3.3% | 63.61 us | 61.50 us | -3.3% | 6.9% |
| `tern-protocol/decode shell-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 170.21 kB | 170.21 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 597 | 597 | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values` | within noise | +0.2% +6.0% -1.9% | 20.09 us | 19.70 us | -1.9% | 2.3% |
| `tern-protocol/decode shell-stream/values/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 24.30 kB | 24.30 kB | +0.0% | 0.0% |
| `tern-protocol/decode shell-stream/values/allocations` | the same | +0.0% +0.0% +0.0% | 39 | 39 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope` | within noise | -0.4% +1.7% -0.5% | 1.06 ms | 1.06 ms | -0.5% | 2.2% |
| `tern-protocol/decode thread-stream/envelope/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 2.25 MB | 2.25 MB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/envelope/allocations` | the same | +0.0% +0.0% +0.0% | 11,069 | 11,069 | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values` | within noise | -0.2% -0.7% +0.2% | 548.71 us | 549.66 us | +0.2% | 1.0% |
| `tern-protocol/decode thread-stream/values/allocated-bytes` | more | +0.0% +0.0% +0.0% | 884.75 kB | 884.80 kB | +0.0% | 0.0% |
| `tern-protocol/decode thread-stream/values/allocations` | the same | +0.0% +0.0% +0.0% | 3,112 | 3,112 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded` | within noise | +2.0% +1.0% +3.7% | 24.90 ms | 25.82 ms | +3.7% | 14.1% |
| `tern-server/reads long-thread/bounded/answer-bytes` | the same | +0.0% +0.0% +0.0% | 467.33 kB | 467.33 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/statements` | the same | +0.0% +0.0% +0.0% | 430 | 430 | +0.0% | 0.0% |
| `tern-server/reads long-thread/bounded/steps` | more | +0.0% +0.0% +0.0% | 126,975 | 126,987 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete` | within noise | -2.2% -5.5% -5.4% | 149.47 ms | 141.46 ms | -5.4% | 8.0% |
| `tern-server/reads long-thread/complete/answer-bytes` | the same | +0.0% +0.0% +0.0% | 7.11 MB | 7.11 MB | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/statements` | the same | +0.0% +0.0% +0.0% | 22 | 22 | +0.0% | 0.0% |
| `tern-server/reads long-thread/complete/steps` | the same | +0.0% +0.0% +0.0% | 45,332 | 45,332 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page` | within noise | -3.1% -0.4% +4.4% | 12.80 ms | 13.36 ms | +4.4% | 17.1% |
| `tern-server/reads long-thread/history-page/answer-bytes` | the same | +0.0% +0.0% +0.0% | 248.14 kB | 248.14 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/statements` | the same | +0.0% +0.0% +0.0% | 14 | 14 | +0.0% | 0.0% |
| `tern-server/reads long-thread/history-page/steps` | the same | +0.0% +0.0% +0.0% | 39,432 | 39,432 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume` | within noise | +0.0% -2.0% -2.3% | 2.28 ms | 2.23 ms | -2.3% | 12.6% |
| `tern-server/reads long-thread/resume/answer-bytes` | the same | +0.0% +0.0% +0.0% | 167.78 kB | 167.78 kB | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/statements` | the same | +0.0% +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/reads long-thread/resume/steps` | the same | +0.0% +0.0% +0.0% | 5,253 | 5,253 | +0.0% | 0.0% |
| `tern-server/reads shell/resume` | within noise | -1.4% -1.3% +3.0% | 17.44 ms | 17.96 ms | +3.0% | 11.0% |
| `tern-server/reads shell/resume/answer-bytes` | the same | +0.0% +0.0% +0.0% | 285.65 kB | 285.65 kB | +0.0% | 0.0% |
| `tern-server/reads shell/resume/statements` | the same | +0.0% +0.0% +0.0% | 13 | 13 | +0.0% | 0.0% |
| `tern-server/reads shell/resume/steps` | fewer | +0.0% +0.0% -0.0% | 106,660 | 106,658 | -0.0% | 0.0% |
| `tern-server/startup first-shell` | within noise | -4.7% +15.2% +4.7% | 36.11 ms | 37.81 ms | +4.7% | 30.2% |
| `tern-server/startup first-shell/answer-bytes` | the same | +0.0% +0.0% +0.0% | 348.45 kB | 348.45 kB | +0.0% | 0.0% |
| `tern-server/startup first-shell/statements` | the same | +0.0% +0.0% +0.0% | 9 | 9 | +0.0% | 0.0% |
| `tern-server/startup first-shell/steps` | fewer | +0.0% +0.0% -0.0% | 103,057 | 103,055 | -0.0% | 0.0% |
| `tern-server/startup ready` | within noise | +4.4% -4.0% -2.0% | 93.23 ms | 91.39 ms | -2.0% | 14.3% |
| `tern-server/startup ready/answer-bytes` | the same | +0.0% +0.0% +0.0% | 92 B | 92 B | +0.0% | 0.0% |
| `tern-server/startup ready/statements` | the same | +0.0% +0.0% +0.0% | 64 | 64 | +0.0% | 0.0% |
| `tern-server/startup ready/steps` | more | +0.0% +0.0% +0.0% | 20,640 | 20,644 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks` | within noise | +0.6% -0.2% +1.1% | 19.54 ms | 19.76 ms | +1.1% | 18.5% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/1024-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks` | within noise | +1.3% +0.2% +3.0% | 14.45 ms | 14.88 ms | +3.0% | 9.7% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator feed/65536-byte-chunks/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern-terminal/emulator replay` | within noise | +3.5% -0.2% +1.8% | 14.22 ms | 14.47 ms | +1.8% | 10.0% |
| `tern-terminal/emulator replay/allocated-bytes` | the same | +0.0% +0.0% +0.0% | 29.83 MB | 29.83 MB | +0.0% | 0.0% |
| `tern-terminal/emulator replay/allocations` | the same | +0.0% +0.0% +0.0% | 10,005 | 10,005 | +0.0% | 0.0% |
| `tern/memory idle/all` | within noise | -1.3% -0.3% +2.3% | 55.41 MB | 56.66 MB | +2.3% | 6.5% |
| `tern/memory idle/app` | more | -0.3% -0.0% +1.2% | 17.94 MB | 18.16 MB | +1.2% | 1.1% |
| `tern/memory idle/helpers` | within noise | -0.3% +0.3% -0.2% | 16.60 MB | 16.57 MB | -0.2% | 0.9% |
| `tern/memory idle/server` | within noise | -2.8% -1.4% +4.5% | 20.95 MB | 21.90 MB | +4.5% | 16.7% |
| `tern/memory loaded/all` | within noise | -0.2% +0.8% +0.4% | 65.37 MB | 65.60 MB | +0.4% | 1.8% |
| `tern/memory loaded/app` | within noise | -1.5% +2.0% +1.7% | 28.80 MB | 29.29 MB | +1.7% | 3.8% |
| `tern/memory loaded/helpers` | within noise | -0.2% +0.4% -0.1% | 16.58 MB | 16.57 MB | -0.1% | 1.3% |
| `tern/memory loaded/server` | within noise | +0.2% +0.1% -0.1% | 19.74 MB | 19.72 MB | -0.1% | 3.5% |
| `tern/memory retained/all` | within noise | +0.4% +1.5% +1.3% | 58.49 MB | 59.25 MB | +1.3% | 2.1% |
| `tern/memory retained/app` | within noise | -0.3% +4.7% +4.1% | 23.07 MB | 24.01 MB | +4.1% | 4.1% |
| `tern/memory retained/helpers` | within noise | -0.5% +0.2% -0.2% | 15.50 MB | 15.47 MB | -0.2% | 1.1% |
| `tern/memory retained/server` | within noise | +0.2% +0.2% -0.1% | 19.72 MB | 19.70 MB | -0.1% | 3.2% |
| `tern/memory scrolled/all` | within noise | - - +0.1% | 323.90 MB | 324.13 MB | +0.1% | 1.8% |
| `tern/memory scrolled/app` | within noise | - - +0.1% | 166.44 MB | 166.54 MB | +0.1% | 0.3% |
| `tern/memory scrolled/helpers` | within noise | - - +0.2% | 137.81 MB | 138.10 MB | +0.2% | 4.2% |
| `tern/memory scrolled/server` | within noise | - - +3.1% | 19.36 MB | 19.96 MB | +3.1% | 4.3% |
| `tern/scrolling messages/first-view` | within noise | -9.0% | 81.45 ms | 74.10 ms | -9.0% | 59.3% |
| `tern/scrolling messages/frame-median` | within noise | -4.9% | 4.60 ms | 4.37 ms | -4.9% | 40.9% |
| `tern/scrolling messages/frame-p95` | within noise | -4.3% | 7.31 ms | 6.99 ms | -4.3% | 41.2% |
| `tern/scrolling messages/frame-p99` | not assessed | -5.1% | 9.20 ms | 8.74 ms | -5.1% | 61.6% |
| `tern/scrolling messages/frames-late` | within noise | +4.7% | 21.10% | 22.10% | +4.7% | 64.0% |
| `tern/scrolling messages/frames-over-refresh` | within noise | - | 0.00% | 0.00% | - | - |
| `tern/scrolling messages/older-page` | within noise | -6.1% | 35.05 ms | 32.90 ms | -6.1% | 42.1% |
| `tern/scrolling pages/first-view` | within noise | +8.1% -1.0% | 777.55 ms | 769.65 ms | -1.0% | 12.0% |
| `tern/scrolling pages/frame-median` | within noise | -0.1% +12.0% | 2.65 ms | 2.97 ms | +12.0% | 50.7% |
| `tern/scrolling pages/frame-p95` | within noise | +0.1% +7.9% | 3.57 ms | 3.85 ms | +7.9% | 42.2% |
| `tern/scrolling pages/frame-p99` | not assessed | +0.0% +1.6% | 4.65 ms | 4.72 ms | +1.6% | 45.3% |
| `tern/scrolling pages/frames-late` | within noise | +6.2% -4.8% | 22.70% | 21.60% | -4.8% | 45.8% |
| `tern/scrolling pages/frames-over-refresh` | within noise | - - | 0.00% | 0.00% | - | - |
| `tern/scrolling work/first-view` | within noise | +0.4% | 119.25 ms | 119.75 ms | +0.4% | 13.5% |
| `tern/scrolling work/frame-median` | within noise | -7.1% | 3.89 ms | 3.62 ms | -7.1% | 37.7% |
| `tern/scrolling work/frame-p95` | faster | -31.2% | 7.03 ms | 4.84 ms | -31.2% | 25.9% |
| `tern/scrolling work/frame-p99` | not assessed | -38.6% | 12.17 ms | 7.47 ms | -38.6% | 23.8% |
| `tern/scrolling work/frames-late` | within noise | -10.4% | 24.90% | 22.30% | -10.4% | 41.4% |
| `tern/scrolling work/frames-over-refresh` | within noise | -100.0% | 0.10% | 0.00% | -100.0% | 100.0% |
| `tern/startup existing/conversation` | within noise | +1.9% -1.3% +1.2% | 388.61 ms | 393.38 ms | +1.2% | 11.4% |
| `tern/startup existing/first-frame` | within noise | -0.3% +1.2% +3.3% | 89.60 ms | 92.59 ms | +3.3% | 11.4% |
| `tern/startup existing/thread-list` | within noise | +2.5% -2.5% +4.7% | 296.00 ms | 309.94 ms | +4.7% | 11.7% |
| `tern/startup fresh/first-frame` | within noise | +0.4% +1.1% +3.6% | 89.41 ms | 92.64 ms | +3.6% | 16.0% |
| `tern/startup fresh/thread-list` | within noise | +3.2% -0.2% +13.9% | 316.66 ms | 360.69 ms | +13.9% | 12.7% |
| `tern/startup restart/conversation` | within noise | +0.9% -0.0% +4.1% | 372.52 ms | 387.92 ms | +4.1% | 12.2% |
| `tern/startup restart/first-frame` | within noise | -0.3% +1.4% +5.2% | 88.80 ms | 93.40 ms | +5.2% | 13.1% |
| `tern/startup restart/thread-list` | within noise | -0.3% -1.1% +3.7% | 296.16 ms | 307.24 ms | +3.7% | 9.5% |

</details>

### Series that started anew

- 2027-01-02, since the workload changed: `tern/memory idle/all`, `tern/memory idle/app`, `tern/memory idle/helpers`, `tern/memory idle/server`, `tern/memory loaded/all`, `tern/memory loaded/app`, `tern/memory loaded/helpers`, `tern/memory loaded/server`, `tern/memory retained/all`, `tern/memory retained/app`, `tern/memory retained/helpers`, `tern/memory retained/server` and 10 more
