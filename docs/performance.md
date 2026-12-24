# Performance

tern has no telemetry and too few users for A/B tests, so benchmarks take their place. The same fixed workloads run on the build before a change (A) and on the build after it (B), and the numbers say whether the change made tern faster or slower, and by how much. This page holds what every benchmark follows: how to run one, the format of its result, what may be compared and what a run may touch. The plan and what is still to come are in [#1202](https://github.com/terndotdev/tern/issues/1202).

No CI job runs the benchmarks yet. CI compiles them with clippy on Linux, macOS and Windows and runs the tests of `scripts/benchmark.py` ([CI](ci.md)).

## Running a benchmark

```sh
scripts/benchmark.py                         # every benchmark, as a table
scripts/benchmark.py tern-protocol/decode    # only this one, as <crate>/<target>
scripts/benchmark.py --output before.json    # keep the result in this file
```

The script works the same way on macOS, Linux and Windows (`python scripts/benchmark.py` there). It finds every `[[bench]]` target of the workspace, builds it with `cargo bench`, which optimizes as a release does, runs it, and prints a table:

- **One pass** is the work the time is for.
- **Time** is the median sample divided by its passes, so the time of one pass. **Per frame** and **Per byte** divide it by what the pass went through.
- **Spread** is how far apart the middle half of the samples is, against the median. A change smaller than the spread, or than the difference between two runs of the same build, says nothing.

The table is a view of the result, which the script keeps with every raw sample in `benchmarks/<time>.json` in the target folder, or where `--output` says. Put numbers in the issue or pull request they are for, not in the repository.

It takes one of the machine's [build slots](../CONTRIBUTING.md#build-slots) by itself. Run it with nothing else building, since a build beside it slows it down. To see only what one target prints, run it with cargo:

```sh
scripts/cargo-slot cargo bench --locked -p tern-protocol --bench decode
```

## Benchmarks

| Benchmark | Workloads | What it times |
| --- | --- | --- |
| `tern-protocol/decode` (`crates/protocol/benches/decode.rs`) | `<recording>/envelope` | `decode_frame` on each frame the server sent |
| | `<recording>/values` | the values out of those frames as their own types, as the client decodes them next |

The recordings are `shell-stream`, `thread-stream` and `shadow-turn-items` in `crates/protocol/tests/fixtures`. A workload's bytes are the bytes of its frames' text, for `values` too, so the two times of a recording add up to what decoding it costs. Its items are the stream items and call results in the frames. The benchmark checks them on every pass, and the rows tern keeps of them, so an item that decodes to one tern does not know fails the run.

## Result format

All of it is JSON. `format` is 1, and goes up when a field changes its meaning or goes away.

### What a target prints

One document on standard output, and nothing else there:

```json
{
  "format": 1,
  "benchmark": "tern-protocol/decode",
  "version": 1,
  "workloads": [
    {
      "id": "shell-stream/envelope",
      "version": 1,
      "fixture": "crates/protocol/tests/fixtures/shell-stream.jsonl",
      "counts": { "frames": 7, "bytes": 7085, "items": 9 },
      "unit": "ns",
      "warm_up": 10,
      "passes": 400,
      "samples": [13773912, 13773961, 13697090]
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `benchmark` | The target, as `<crate>/<target>`. |
| `version` | The benchmark's version. It goes up when the target times its workloads another way, such as with other work inside the timed region or another number of samples. |
| `workloads[].id` | Names the workload within its benchmark, and stays the same for as long as it asks the same question. |
| `workloads[].version` | The workload's version. It goes up when its input, its counts or its passes change. |
| `workloads[].fixture` | The file it reads, from the repository's root with `/`. A workload that makes its own input has none. |
| `workloads[].counts` | What one pass works through, as whole numbers by name. The table shows the time per frame and per byte for the names `frames` and `bytes`. |
| `workloads[].unit` | The unit of the samples: `ns`, nanoseconds. |
| `workloads[].warm_up` | How many samples ran first and were thrown away. |
| `workloads[].passes` | How many passes one sample adds up. It is fixed, not fitted to the machine, so A and B do the same work. |
| `workloads[].samples` | Every measured sample, in the order it was taken. |

### What the script keeps

| Field | Meaning |
| --- | --- |
| `format`, `started` | The format, and when the run started, in UTC. |
| `metadata` | What it was measured from and on: `commit`, `uncommitted_changes`, `rustc`, `cargo`, `compiler_flags` (`RUSTFLAGS` and `CARGO_PROFILE_*` in the environment), `python`, `os`, `arch`, `cpu`, `cores`, and `runner_image` on GitHub's hosted runners, `null` elsewhere. |
| `benchmarks` | Each valid document as printed, with the build's `profile`, and the SHA-256 of each workload's fixture as `fixture_sha256`. |
| `invalid` | Each benchmark without a result that counts, with the `reason`. |

### Invalid results

A run that crashes, does not end within 10 minutes, decodes something other than what it should or prints anything but a valid document is invalid: no samples, a sample that is not a positive number, a missing version or a count that is not a whole number are all refused. The script names the benchmark with the reason, goes on with the others and exits with 1. An invalid or missing measurement is never an improvement.

## Comparing two results

- Compare A and B only from the same OS, machine and runner image, one right after the other. No OS is the reference, and numbers from two OSes are never compared with each other. A tool that exists on one OS only is a limit of that tool, not a reason to measure on that OS alone.
- Compare a workload only with itself: the same `format`, `benchmark`, both `version`s, `id`, `unit`, `counts` and `fixture_sha256`, and the same `profile` and `compiler_flags`.
- Take the difference seriously only when it shows again in a second run of both.

## Isolation

A benchmark never reads or writes the real tern data, credentials or anyone's own files.

- Every run has a scratch `HOME`, temporary XDG directories, `TERN_KEYCHAIN=off`, and no `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. `scripts/benchmark.py` sets this for each benchmark, with the folders Windows uses (`USERPROFILE`, `APPDATA`, `LOCALAPPDATA`), and removes the scratch folder afterwards. A plain `cargo bench` does not, so set it yourself for a benchmark that starts a program or opens a profile.
- One that needs a server or a provider uses scratch base folders and fake providers, binds servers to loopback, enforces deadlines, and stops every process it started, whether it passes or fails (the pattern in `scripts/smoke-server.mjs`).
- Benchmark code stays in `benches/`, out of what tern ships, and adds no crate without the maintainer's approval ([Rust rules](rust.md#dependencies-and-unsafe)).

## Adding a benchmark

1. Add `crates/<crate>/benches/<target>.rs` and a `[[bench]]` with `harness = false` to the crate's `Cargo.toml`. Time with `std::time::Instant`, and pass inputs and results through `std::hint::black_box`.
2. Keep reading files, preparing and copying inputs, checking results, dropping them and printing outside the timed region.
3. Check what every pass gave, such as counts, the final state or a digest, against numbers written in the target, so a fast wrong answer never counts. When a check fails, print what was expected, what came and what to do on standard error, print no document, and exit with 1.
4. Refuse to run when built with debug assertions.
5. Choose the passes so that a sample takes several milliseconds, far above the clock's resolution on every OS, and the whole target a few seconds.
6. Use the same code on every OS. Only a value or an adapter that has to differ does.
7. Add it to [Benchmarks](#benchmarks) above. `scripts/benchmark.py` finds it by itself.
