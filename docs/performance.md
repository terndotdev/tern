# Performance

tern has no telemetry and too few users for A/B tests, so benchmarks take their place. The same fixed workloads run on the build before a change (A) and on the build after it (B), and the numbers say whether the change made tern faster or slower, or allocate more or less, and by how much. **[What came of it](performance/results.md)** has the charts and the numbers of each system. This page holds what every benchmark follows: how to run one, the format of its result, what may be compared and what a run may touch. Why it is done this way is in [#1202](https://github.com/terndotdev/tern/issues/1202).

The [CI: Benchmarks workflow](ci.md#ci-benchmarks) compares two builds on macOS, Linux and Windows, by hand, for a pull request with the [`benchmark` label](ci.md#the-benchmark-label), and once a day for [`main`](#the-history-of-main). No other pull request runs it: `check` compiles the benchmarks with clippy on each system and runs the tests of the scripts below ([CI](ci.md)).

## Running a benchmark

```sh
scripts/benchmark.py                         # every benchmark, as tables
scripts/benchmark.py tern-protocol/decode    # only this one, as <crate>/<target>
scripts/benchmark.py --output before.json    # keep the result in this file
```

The script works the same way on macOS, Linux and Windows (`python scripts/benchmark.py` there). It finds every `[[bench]]` target of the workspace, builds it with `cargo bench`, which optimizes as a release does, runs it, and prints a table for each of three measures: the time, the allocations and the [allocated bytes](#what-it-allocates). The [server benchmarks](#server-benchmarks) are not such targets: for them it builds `tern-server` as it ships and runs a script that drives it, which needs Node 22.13 or later on `PATH` or named by `TERN_NODE`. Beside their times they have tables of [what the database does](#what-the-database-does).

- **One pass** is the work the numbers are for.
- **Median** is the median sample divided by its passes, so the time of one pass or what it allocates, or the memory or the share of frames of a [desktop benchmark](#desktop-benchmarks). **Per frame** and **Per byte** divide it by what the pass went through.
- **Spread** is how far apart the middle half of the samples is, against the median. A change smaller than the spread, or than the difference between two runs of the same build, says nothing. For a count it is `none`, or how far it varies.

The tables are a view of the result, which the script keeps with every raw sample in `benchmarks/<time>.json` in the target folder, or where `--output` says. Put numbers in the issue or pull request they are for. The repository takes only the few that [are published](#publishing-a-result).

It takes one of the machine's [build slots](../CONTRIBUTING.md#build-slots) by itself. Run it with nothing else building, since a build beside it slows it down. To see only what one target prints, run it with cargo:

```sh
scripts/cargo-slot cargo bench --locked -p tern-protocol --bench decode
```

## Comparing two builds

To see what a change did on another system, put the [`benchmark` label](ci.md#the-benchmark-label) on its pull request, or start the [CI: Benchmarks workflow](ci.md#ci-benchmarks) with the change's branch. It runs the same two scripts as this does on one computer, given a checkout of the build before the change (A, the reference) and one of the build after it (B, the candidate):

```sh
git worktree add --detach ../tern-before "$(git merge-base origin/main HEAD)"
results=$(mktemp -d)
scripts/benchmark.py --ab ../tern-before . --output "$results"
scripts/benchmark_report.py --reference "$results"/*-reference.json --candidate "$results"/*-candidate.json
git worktree remove --force ../tern-before    # with what was built in it
```

`scripts/benchmark.py --ab` builds both checkouts first, each in a target folder of its own (`benchmark-ab/reference` and `benchmark-ab/candidate` in the checkout's own), and then runs them by turns: A B B A, twice. What an earlier comparison built there of tern's own crates is removed first, and only the dependencies are used again: cargo names a crate by its place in the workspace and takes a source file older than its last build for unchanged, so another checkout's program would pass for this one's. Both sides then run equally often and, on average, equally early, so a machine that slows down over the run favors neither. Each turn's result is a file of its own, `1-reference.json` to `8-reference.json`, in a folder that has to be new or empty. The benchmark each side runs is its own checkout's, and the scripts are the ones of the checkout they are started from, so both sides are measured the same way. The script that drives `tern-server` and the data it loads are among them, so a build from before they were added is measured too.

`scripts/benchmark_report.py` prints the machine, both commits, how long each took to build and to measure, every count that rose, and a table for each measure, the counts before the times and the memory. Only a count that rose is a warning: a time by itself is none, on any system. With `--changes <file>` it also keeps the numbers of the tables as JSON, which the comment on a pull request is made of.

- **Reference** and **Candidate** are the time of one pass, what it allocates, the memory a process holds or a share of frames: the median of all samples of all runs of that side. **Change** is the candidate's less the reference's, so a time with a minus is faster.
- **Noise** is how far apart the middle half of a side's samples is, or the medians of its runs, whichever is most on either side. A count, of [allocations](#what-it-allocates) or of [what a database does](#what-the-database-does), has none unless the work itself varies, and then it is how far apart any two passes of a side are.
- **Assessment** says **slower** or **faster**, **more** or **fewer** allocations, statements or steps, or **more** or **less** bytes or of a share, only when the change is larger than the noise and every run of one side is on the same side of every run of the other. Anything else is within noise, or `the same` when every pass of both sides gave one count. With a single run of a side it says that it needs a second one, since one run does not show how far two of the same build differ. A number that rests on too little for a verdict, such as [the slowest frames](#long-conversations), is `not assessed`.

What cannot be compared ([Comparing two results](#comparing-two-results)) is listed under the tables with the reason and has no numbers, and the script then exits with 1. A slower candidate does not: the assessment is advice for the person who reads it, and its limits are still to be calibrated from the noise of each system ([#1202](https://github.com/terndotdev/tern/issues/1202)).

## Benchmarks

| Benchmark | Workloads | What it measures |
| --- | --- | --- |
| `tern-protocol/decode` (`crates/protocol/benches/decode.rs`) | `<recording>/envelope` | `decode_frame` on each frame the server sent |
| | `<recording>/values` | the values out of those frames as their own types, as the client decodes them next |
| `tern-core/shell` (`crates/core/benches/shell.rs`) | `shell-stream/apply` | `Shell::apply` on the recorded items, decoded before, 64 times over |
| | `shell-stream/decode-and-apply` | the same items once, from the text of their frames |
| | `threads-<count>/apply` | `Shell::apply` on a change to every thread of a list, then a tenth archived and as many new ones |
| `tern-conversation/conversation` (`crates/conversation/benches/conversation.rs`) | `thread-stream/apply` | `Thread::apply` on the recorded events, decoded before |
| | `thread-stream/decode-and-apply` | everything in the recording, from the text of its frames |
| | `messages-<count>/stream-a-turn` | `Thread::apply` on the events of one more turn in a conversation that long: the last turn is rolled back, and the new one is steered and then streams its answer in 40 parts |
| | `markdown/plain-text`, `markdown/answer-images` | `plain_text` and `answer_images` on 50 answers |
| | `markdown/link-labels/composed`, `.../decomposed` | `composed_link_labels` on answers with nothing to compose, and on ones with a file name in decomposed Hangul |
| | `find-<count>/segments` | reading every message into the segments find searches |
| | `find-<count>/search` | `find_in` for five queries over all of them: English, Korean, an accent with Hangul and an emoji, code, and one that is nowhere |
| `tern-git/diff` (`crates/git/benches/diff.rs`) | `many-files/parse`, `large-file/parse` | `Patch::parse` on a patch of 1,200 files, and on one file of 40,400 lines |
| | `many-files/lines`, `large-file/lines` | `Patch::lines` on every file of that patch |
| `tern-command-output/output` (`crates/command-output/benches/output.rs`) | `command-step/<size>-byte-frames` | `CommandOutput::apply` on a build log of 4,000 lines in frames of that size |
| | `docker-log/<size>-byte-chunks` | `CommandOutput::push` on one of 12,000 lines, with the limit of the Docker tab |
| | `command-step/styled` | `CommandOutput::styled` on what the step kept |
| `tern-terminal/emulator` (`crates/terminal/benches/emulator.rs`) | `feed/<size>-byte-chunks` | `Emulator::feed` on the log of 12,000 lines in chunks of that size |
| | `replay` | `Emulator::replay` on the same log at once |

What they read:

- **Recordings.** `shell-stream`, `thread-stream` and `shadow-turn-items` in `crates/protocol/tests/fixtures`. A workload's bytes are the bytes of its frames' text, for `values` too, so the two times of a recording in `tern-protocol/decode` add up to what decoding it costs. Its items are the stream items and call results in the frames. `decode` checks them on every pass, and the rows tern keeps of them, so an item that decodes to one tern does not know fails the run. The benchmarks that apply a recording check the state it ends in: a thread equal to the server's last snapshot, and an empty shell, whose rows are also counted after each change in a first, untimed walk.
- **Made input.** Long lists and conversations are copies of the recorded rows with ids, places and texts of their own (`crates/conversation/benches/support`), so no wire JSON is written by hand. What each has to end as is put together from the same copies, without the code that is measured. The patches are written as `git diff` writes them, and git reads the same counts out of them. The build log has colors, Hangul and progress lines written over themselves (`crates/protocol/benches/support/log.rs`), and is longer than each place keeps. However it is cut up, every line kept has to be the one it left, in its styles. None of it depends on the time, the machine or a random number.

### What it allocates

Each workload above is measured three times over: `<workload>` is its time, `<workload>/allocations` how often one pass asks for memory, and `<workload>/allocated-bytes` how much it asks for in all. A time changes with whatever else the machine does. These two change only with the code, its input and the compiler, so they show a change far too small for the time to show, on every system alike. They say nothing about how long it takes, though: fewer allocations are often faster, and not always.

- Every target allocates through a counter around the system's own allocator (`crates/protocol/benches/support/allocations.rs`), the same code on every system. A request counts with the size it asks for, before the allocator rounds it up. Growing or shrinking an allocation is one more request, for its whole new size, and giving memory back is none. So the bytes are what was asked for over the whole pass, not what was held at once.
- Only what the measured region does is counted, on every thread, and nothing of preparing the input or checking the result.
- Counting takes time, so it has 10 passes of its own, which run after the timed ones. What a program allocates once, at its first use, is there by then. In the timed passes the counter is off, and a request looks at one flag. Still, the times moved when the counter came ([#1208](https://github.com/terndotdev/tern/issues/1208)): on the Linux runner 7 of the 33 workloads took up to a tenth less or more time with it, one that allocates nothing among them, while the median change of all was 0.1%. So every `version` went to 2, and a build from before it has no times to compare with.
- A workload that does not allocate the same each time, for example because a hash map gets a new random seed, has samples that differ, and both scripts say by how much it varies. A change has to be larger than that to count.

### Why no instructions are counted

How many instructions a workload runs would vary far less than its time, but no one tool counts them on every system, and a measure that cannot be taken on all of them is left out on all of them. So a tool for each was tried on 2026-12-29, on the runner images of the [CI: Benchmarks workflow](ci.md#ci-benchmarks) ([#1208](https://github.com/terndotdev/tern/issues/1208)). Each workload ran by itself with one pass and with 3 to 51, so that the difference leaves out the start of the program, and all of that three times over with one build:

| System | Tool | What came of it |
| --- | --- | --- |
| Linux (`ubuntu-24.04`) | Valgrind 3.22.0, Cachegrind | It counted all 33 workloads in 8 minutes, and the three counts of each were within 0.04% of each other. |
| macOS (`macos-26`, arm64) | Valgrind's [fork for Apple silicon](https://github.com/LouisBrunner/valgrind-macos), built from commit `e5da40c1e` | It stopped with an internal error on 3 of the 10 workloads tried: the system's `malloc` calls a Mach trap the fork does not know (`mach_vm_reclaim_update_kernel_accounting_trap`). A [fix](https://github.com/LouisBrunner/valgrind-macos/pull/220) for macOS 27 was open. The counts of the other 7 were 3% to 61% apart. |
| Windows (`windows-2025-vs2026`) | DynamoRIO 11.3.0-1, `drmemtrace` with `basic_counts` | A run took 1.5 to 4.5 minutes, so only 6 workloads were done after nearly two hours, when the trial was stopped. Their counts were 0.07% to 19% apart. A newer weekly build was not reached. |

It is worth another try once the fork runs on the macOS of the runners and there is a faster counter for Windows. `gungraun` is no way around it, since it does not run on Windows, and GitHub's virtual machines are reported not to offer hardware counters on Linux and macOS.

### Server benchmarks

These time what a client waits for from `tern-server`, from outside the program, and count [what the database does](#what-the-database-does) for it:

| Benchmark | Workloads | What it times |
| --- | --- | --- |
| `tern-server/startup` | `ready` | from the start of the process until a client with the app's session gets an answer (`server.probe`) |
| | `first-shell` | that client's first `subscribeShell`, until it is synchronized |
| `tern-server/reads` | `long-thread/bounded` | `subscribeThread` as tern opens a thread: its 10 newest turns, and its questions |
| | `long-thread/complete` | `subscribeThread` for every turn, without the questions |
| | `long-thread/resume` | `subscribeThread` from a sequence 120 events back, which the server answers with those events |
| | `long-thread/history-page` | the page of 20 turns before the 10 newest, over HTTP |
| | `shell/resume` | `subscribeShell` from a sequence 500 events back |

`scripts/benchmark-server.mjs` drives the server, and `scripts/benchmark.py` runs it once for each benchmark (`DRIVEN` there), with the `tern-server` it built with `cargo build --release`. They are not `[[bench]]` targets of `crates/server`, because such a target comes with its own checkout: a build from before it would have nothing to compare, and a change to it would measure the two sides in two ways. To see only what the script prints, build the server and run it:

```sh
scripts/cargo-slot cargo build --release --locked -p tern-server
node scripts/benchmark-server.mjs target/release/tern-server reads
```

**The data.** The rows of `crates/server/tests/fixtures/own-thread-reads.json`, which the tests of the same reads load, are copied under new ids until there are 20 projects, 201 threads, 950 turns, 2,200 messages and 4,700 rows of conversation, about 100 MB (`scripts/benchmark-server/dataset.mjs`). 200 of the threads are 50 copies of four recorded ones. The last, the long thread of `tern-server/reads`, repeats the turns of `t-show` to 200 turns, with 600 messages and 1,800 rows. The recording's `t-question` is left out, since its turn still runs and every start would have to end it.

- Each server makes its own tables, and the rows are then loaded into them, with 36,573 events. It starts once more before anything is timed, and closes the 151 sessions the recording left open, as after a crash, with an event for each. What it leaves is the data, with 36,724 events, and each measured start gets a copy of it.
- The `counts` of a workload are read from the data after that start, so a build that leaves something else is not compared with one that does not. Those of `long-thread/bounded` have the questions that came, which a server from before [#1656](https://github.com/terndotdev/tern/pull/1656) does not send, and those of the two `resume` how many things or threads the missed events were about.
- The projects' folders do not exist, so the time of Git is in no number. Every provider is off, and nothing is fetched. The server still asks the first `codex` on its `PATH` for its version as it starts, which here is a stand-in that exits at once.

**The times.**

- A time ends when the last byte of the answer is there, for a stream the frame that says `synchronized`. The answer is parsed and compared with the database after that: the ids of the projects, the threads and the rows, the things the missed events were about, and how many of everything else a snapshot has. One that differs makes the run invalid, and so does a server that exits, takes over a minute for an answer or does not stop.
- `ready` holds what the server does before it accepts a client: it reads the `PATH` of a login shell with a profile of one line (outside Windows), opens the database, reads the system's TLS roots and recovers what an earlier process left. It reads the stored projections as they are and rebuilds none from the events, so it is a start, not a replay. The file cache is warm, so it is no cold start either.
- `tern-server/reads` asks one server again and again, so its caches are warm, while `first-shell` is the first read a server makes.
- No turn runs. The recording's provider, `devReplay`, was upstream's and is not in `tern-server`, and the time of a turn is mostly its provider's.

### What the database does

The times of the server vary far too much on the hosted runners to show a small change. So each of its workloads also has three counts, which follow from the data and the code alone:

| Workload | Unit | What it counts | What a rise shows |
| --- | --- | --- | --- |
| `<workload>/statements` | `statements` | the SQL statements that ended, `BEGIN` and `COMMIT` among them | a query that now runs once for each row, or twice |
| `<workload>/steps` | `steps` | the steps SQLite's virtual machine took for them (`SQLITE_STMTSTATUS_VM_STEP`) | a query that reads more rows, scans a table or lost its index, with as many statements as before |
| `<workload>/answer-bytes` | `bytes` | the bytes of the answer as they reach the client | an answer that grew |

**What they miss** is everything outside the database: building the answer, writing it as JSON and sending it. Nor is a step a measure of time. One can compare two numbers or read a long text from the disk, and pull a value out of a large JSON payload. So fewer steps are often faster, and not always, and a change in how the server builds an answer shows in its time alone.

**How they are taken.** With `TERN_DATABASE_WORK=1` every connection of the server's database counts what ends on it (`crates/server-store/src/work.rs`), and the server prints three numbers, the statements a client waited for, the steps of those and the statements of its own work, once before it listens and once for each line on its standard input. It never prints the text of a query, a parameter, a path or anything a person wrote. Without the variable no connection has a callback, and nothing is counted or printed. Counting takes time, so nothing is timed on a server that counts: `tern-server/reads` has one for 10 passes of each read, and `tern-server/startup` starts 5 more.

- **Only what a client waits for** counts: the reads the workloads ask for with the check of the session, and what the server's start waits for. The code marks each of them (`awaited`). Everything else is the server's own work, such as its timers, which look at the database every few seconds. A pass that any of it went along with is thrown away and made again. After three times as many passes as are needed, the workload is invalid with that reason. A read that is moved out of its mark is the server's own too, so it is refused and not lost, but for the end of a start.
- **`ready`** counts what the server does from opening the database until it can take clients, and the client's connection. The timers have their first round just then, and what they do is in none of its counts. So of work outside a mark only what was done before the server listened makes a start invalid. Some that came later would be missing from the counts without a word. Its answer is that of `server.probe`.
- **`first-shell`** is asked once the first round of the timers is over, which is not waited for when it is timed.
- **A statement that is kept and run again** adds to its counter of steps, so what it counted before is taken off. One of the server's transactions is three statements or more: its begin, its reads and its end.
- **The answer** is counted without the number of the request and without the scratch folder, whose name is in every project's. The times and ids the server makes anew are as long each time. The first `shell/resume` of a server is shorter than those after it, because the server looks the projects' repositories up only then and adds what it found from the next one on. So each read is made once, and the server left to settle, before it is counted.
- **Not counted** are the databases that are not the server's own: the lock on its folder (`crates/server/src/own/lock.rs`) and those of the agents.
- A build from before [#1704](https://github.com/terndotdev/tern/issues/1704) does not count. Its statements and steps are named with that reason, and its times and the bytes of its answers compare as before.

As with every number here, two builds are compared on one system. The systems need not agree with each other: the paths of the projects are in the data, and Windows writes a path differently.

## Result format

All of it is JSON. `format` is 1, and goes up when a field changes its meaning or goes away.

### What a target prints

One document on standard output, and nothing else there:

```json
{
  "format": 1,
  "benchmark": "tern-protocol/decode",
  "version": 2,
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
    },
    {
      "id": "shell-stream/envelope/allocated-bytes",
      "version": 1,
      "fixture": "crates/protocol/tests/fixtures/shell-stream.jsonl",
      "counts": { "frames": 7, "bytes": 7085, "items": 9 },
      "unit": "bytes",
      "measure": "allocated bytes",
      "warm_up": 0,
      "passes": 1,
      "samples": [169783, 169783, 169783]
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `benchmark` | The target, as `<crate>/<target>`. |
| `version` | The benchmark's version. It goes up when the target times its workloads another way, such as with other work inside the timed region or another number of samples. The harness sets the warm-up and the samples of every target, so a change to either, or to what counts as an allocation, raises all of their versions. |
| `workloads[].id` | Names the workload within its benchmark, and what is measured of it when that is not its time. It stays the same for as long as it asks the same question. |
| `workloads[].version` | The workload's version. It goes up when its input, its counts or its passes change, also when that input comes from a file several targets share, such as the build log. |
| `workloads[].fixture` | The file it reads, or makes its input from, from the repository's root with `/`. A workload that makes all of its own input has none. |
| `workloads[].counts` | What one pass works through, as whole numbers by name. The tables divide a pass by the ones named `frames` and `bytes`. |
| `workloads[].unit` | The unit of the samples: `ns`, nanoseconds, `allocations`, `statements` or `steps` of a database, `bytes`, or `share`, a part of what the pass went through, from 0 to 1. |
| `workloads[].measure` | For `bytes`, what they are of: `allocated bytes`, `answer bytes`, or how a process's memory was measured. |
| `workloads[].view` | For the frames of a window, what they were drawn on: the `width` and `height` of the conversation in points, the `scale`, the `refresh` in milliseconds, and `refresh_assumed` when the display names none. |
| `workloads[].frames` | Every frame behind the samples, in nanoseconds, a list for each sample. |
| `workloads[].assessed` | `false` where the samples rest on too little to call a change of them faster or slower. A comparison then gives the change and its noise alone. |
| `workloads[].warm_up` | How many samples ran first and were thrown away. |
| `workloads[].passes` | How many passes one sample adds up. It is fixed, not fitted to the machine, so A and B do the same work. |
| `workloads[].samples` | Every measured sample, in the order it was taken. |
| `invalid` | Only there when a workload has no number: the `workload` and the `reason` of each. |

### What the script keeps

| Field | Meaning |
| --- | --- |
| `format`, `started` | The format, and when the run started, in UTC. |
| `metadata` | What it was measured from and on: `commit`, `uncommitted_changes`, `rustc`, `cargo`, `compiler_flags` (`RUSTFLAGS` and `CARGO_PROFILE_*` in the environment), `python`, `node` (`null` without one), `os`, `arch`, `cpu`, `cores`, and `runner_image` on GitHub's hosted runners, `null` elsewhere. |
| `benchmarks` | Each valid document as printed, with the build's `profile`, how long cargo took to build it and the program to run as `build_seconds` and `run_seconds`, and the SHA-256 of each workload's fixture as `fixture_sha256`. A build that found everything compiled takes about a second. |
| `invalid` | Each benchmark without a result that counts, with the `reason`. With a `workload`, only that one has none, and the others of its benchmark are in `benchmarks`. Those a target names itself are here, and not with what it printed. |

### Invalid results

A run that crashes, does not end within 10 minutes, decodes something other than what it should or prints anything but a valid document is invalid: no samples, a time that is not a positive number, a share that is not from 0 to 1, a missing version or a count that is not a whole number are all refused. The script names the benchmark with the reason, goes on with the others and exits with 1. An invalid or missing measurement is never an improvement.

## Comparing two results

`scripts/benchmark_report.py` refuses what breaks the first two of these, and names it.

- Compare A and B only from the same OS, machine and runner image, one right after the other. No OS is the reference, and numbers from two OSes are never compared with each other. A tool that exists on one OS only is a limit of that tool, not a reason to measure on that OS alone.
- Compare a workload only with itself: the same `format`, `benchmark`, both `version`s, `id`, `unit`, `measure`, `counts`, `passes` and `fixture_sha256`, and the same `profile` and `compiler_flags`. A script's own time is part of what it measures of a program, so the server benchmarks need the same `node` too. A benchmark or workload only one side has, or that is invalid in any run, has no comparison.
- Take the difference seriously only when it shows again in a second run of both.
- For a [desktop benchmark](#desktop-benchmarks) the display and the GPU have to be the same too, for memory the `measure`, and for frames the `view`.

## The history of `main`

Once a day the [CI: Benchmark history workflow](ci.md#the-benchmark-history) runs every benchmark on `main` when it changed, and keeps the numbers of each system apart. `scripts/benchmark_history.py` decides what to measure and what a result means, and `README.md` in `refs/benchmarks/history` shows it.

**What a day is compared with.** Two things, for two questions:

- **The accepted release** stays the same until a person accepts another one, and is built and measured beside `main` on the same runner each day. It shows what came together over weeks, however slowly. The first was the latest release when the history began. To accept another, start the workflow with its tag as `baseline` and a `reason`, which the history keeps. Do so when a [version](#what-a-target-prints) of a benchmark went up, since the old release then has nothing to compare, or when a rise since then is meant to stay. A new release changes nothing by itself.
- **The level of a count** is its last value that nothing speaks against, with its commit. It shows the day a count rose.

**Counts are reported, times are not.** [What is allocated](#what-it-allocates) and [what the database does](#what-the-database-does) change only with the code, its input and the compiler. Two commits of 2026-12-29 and 30 gave the same 87 counts on Linux, and on Windows, where the runners had different processors.

1. A count above its level, by more than it varies, is **suspected**. The level stays.
2. The commit of the level and the new one are **measured again** on one runner of that system. When the count does not rise there, it was a blip, and nothing changes but a level that turns out to have been the odd one, and a rise that seemed to end with it. When the comparison has no result, the next day above the level is suspected again.
3. A rise this **confirms** gets an issue, one for each workload and range of commits. Another system that shows it, and its end, are added there. The level is then the new count, so the next issue is about the next rise. Nothing is closed by itself.

A failed run, a workload without a number, a rise that is not confirmed and a runner that is another one never move a level.

**Times, memory and frames are for reference.** They are kept with their noise. One that is worse than in the release, beyond the noise, on three measured days in a row is listed under "Times and memory to look at", for a person. It opens no issue, on any system.

**Series.** Numbers belong together while the toolchain (`rustc` and Node), the runner and the workload are the same. When one changes, a series starts, and the page says when and why.

- A new toolchain or a new version of a workload has nothing before it, so its counts start from what they are. `rust-toolchain.toml` names no patch release, so a new one does this without a commit. A rise of that day shows only beside the release.
- On another runner, another image such as `macos-27` or another architecture, both commits are measured again there before a count goes on from the new value. The version of an image, which moves about weekly, and the processor, which differs from run to run, start no series: every time is compared on one runner, and a count that one of them did change is put right when it is measured again.

**What the ref holds.** `README.md` for a person, `state.json` with the levels, the rises and what is still to be checked, and `<system>/<month>.jsonl` with a line for each result: the day, the commit and its place on `main`, the release's commit, the run, the machine, and for each workload the list of `main`'s number for one pass, the release's or `null`, the noise, the assessment, the table it is in, a digest that changes with the workload, and how far apart `main`'s own samples are. A day without a result has a line with the reason. The samples behind them are in the run's artifacts for 90 days.

## Publishing a result

[Results](performance/results.md) shows the changes that counted and how `main` stands, for people who do not read runs. A change belongs there when two comparisons of it show the same gain, or when the [history](#the-history-of-main) confirmed what it made worse. A day of the history belongs there when it says something new, such as after a release. Nobody types its numbers in: `scripts/benchmark_results.py` computes them from samples that stay in the repository, since GitHub deletes the artifacts of a run after 90 days.

1. Add the result to `docs/performance/results.json`: its `comparisons`, each a run of [CI: Benchmarks](ci.md#ci-benchmarks) or of the history with a label, and its workloads. Those in `panels` are drawn, each panel on one axis, and those in `table_only` are not. Name the workloads before you look at what they say, and the same ones for every system. A `relative` panel shows the change against A, for workloads whose units or sizes differ.
2. Add a part to `docs/performance/results.md` that says what the change was, what came of it and the limits, with these two lines for each system:

	```html
	<!-- result <name> <system> -->
	<!-- end of result -->
	```

3. Keep the samples, and draw:

	```sh
	gh run download <run> -D <an empty folder>
	scripts/benchmark_results.py keep <run> <that folder>
	scripts/benchmark_results.py draw
	```

4. Look at every chart, light and dark.

`keep` copies the workloads named in `results.json`, with every sample, the reasons of those without a number and what each turn was measured on, and leaves out the time of every single frame. `draw` compares them with the rules of `scripts/benchmark_report.py`, so a verdict is the one the run gave. It writes an SVG for each system and theme and everything between the two lines, and nothing else of the page. A system gets charts of its own because its numbers compare with no other's. `draw --check` says what is not as the samples have it, and `scripts/test_benchmark_results.py` runs it in CI. Earlier results stay: add to them, and do not replace them.

## Desktop benchmarks

These start the app itself and measure how soon it can be used, how much memory it holds, and how long conversations open and scroll. `scripts/benchmark-desktop.py` runs them, apart from `scripts/benchmark.py`, since they open tern's window again and again, which takes the keyboard's focus: leave the computer alone meanwhile. It works the same way on macOS, Linux and Windows, and nothing is clicked.

```sh
scripts/benchmark-desktop.py                                          # all, of this checkout
scripts/benchmark-desktop.py startup                                  # only this one, or memory or scrolling
scripts/benchmark-desktop.py --ab ../tern-before . --output "$results"  # two builds by turns
scripts/benchmark-desktop.py --display <id>                           # on this display
```

It builds `tern` and `tern-server` with `cargo build --release`, packs the Claude adapter as the bundles do, which needs bash and npm, and runs them with the Node on `PATH`. With `--ab` each side is built in a folder of its own, `benchmark-desktop/<side>` in the target folder, and always compiles tern's own crates anew there, [as `scripts/benchmark.py` does](#comparing-two-builds). The results have the [format](#result-format) above, and `scripts/benchmark_report.py` compares them.

| Benchmark | Workloads | What it measures |
| --- | --- | --- |
| `tern/startup` | `<profile>/first-frame` | from the start of the process until the window's first frame is drawn |
| | `<profile>/thread-list` | until the first frame with the server's projects and threads |
| | `<profile>/conversation` | until the first frame with the thread that is opened as soon as the list is there |
| `tern/memory` | `<moment>/<process>` | the memory of a tern on an `existing` profile |
| `tern/scrolling` | `<conversation>/first-view` | from the request for a conversation until the first frame in which every row in view shows all it holds |
| | `messages/older-page` | from tern asking for a page of older messages until the first frame with them |
| | `<conversation>/frame-median`, `.../frame-p95`, `.../frame-p99` | how long tern takes to draw a frame while the conversation scrolls |
| | `<conversation>/frames-over-refresh` | the share of frames that took longer than the display shows one |
| | `<conversation>/frames-late` | the share that came more than one and a half refreshes after the frame before |

**The profiles.** `fresh` is an empty home, where tern makes its folders and its server the database. `existing` holds 10 projects and 200 threads, as this build left it when it was last closed, copied anew for each start. `restart` starts tern on it once more, right after it was closed. The files a start reads are in the system's cache by then, so none of them is a cold start.

- The threads are copies of the rows in `crates/server/tests/fixtures/own-thread-reads.json`, added to the database each build made itself (`scripts/desktop_profile.py`). The one that opens has 12 turns with an answer of about 3.5 kB of Markdown each: headings, lists, a table and code. tern loads the 10 newest turns of a thread of any length, so a longer one opens the same way.
- The projects' folders do not exist, so no time of Git's is in a number.
- `claude` on `PATH` is the fake one of the adapter's tests, and `codex` and `agy` only fail, so tern checks its agents at start as it does for a person, and starts the Claude adapter, but no agent runs. Everything that would be fetched is sent to a proxy that is not there. What tern can still reach is below.

**The times.** The script takes the time as each line of tern's frame log arrives (`TERN_FRAME_LOG=1`, `crates/app/src/perf.rs`), counted from just before it starts the process, so they hold loading the program too. Without that variable tern times and prints nothing.

- A frame is noted at the end of its drawing, right before it goes to the GPU. When it is on the screen is not measured. The frame after a milestone is the one that counts, such as the first after the threads arrived.
- `conversation` is the first frame with the rows of the thread. All the text of this thread is drawn with it, since tern parses an answer of up to 4 kB on the spot. How conversations with longer ones fill and scroll is `tern/scrolling`, [below](#long-conversations).
- The thread is opened by a line on tern's standard input, `open <thread>`, which it reads only with the frame log on, and `close` goes back to the start screen. So `conversation` holds the trip of that line too, the same in both builds.

**The memory.** It is read ten times in five seconds, ten seconds after the thread list shows (`idle`), after the thread does (`loaded`) and after the start screen is back (`retained`), and the median of the ten is a sample. `scrolled` is read of another tern the same way, after it scrolled up through a thread with twelve pages, each as tall as those [below](#long-conversations), and back down. One more tern opens that thread first and does not count: the first page a new Windows runner showed took longer than tern waits for its picture in every run up to 2027-01-01, most likely since the system's web view is slow the first time it starts there. It holds what tern keeps of pages that are out of view: their pictures, up to a limit of 128 MiB (`PICTURES` in `crates/preview-view/src/pages.rs`), and the parts of them that stay ready for the GPU, up to 48 MiB (`UNSEEN` in `crates/ui/src/textures.rs`). Twelve pages pass the second on every display, and the first only on one with two pixels to a point. A GPU with memory of its own keeps those parts there, where the measures of Linux and Windows below do not see them. The runners have none, and draw in memory that counts. `app` is tern, `server` its `tern-server`, `helpers` every other process under them, such as the Claude adapter, and `all` the sum. What processes share can be in the sum more than once.

Each system has its own measure of the memory a process owns. It is the one tern shows in its own window (`tern-process-memory`), the result names it as `measure`, and only results with the same one are compared:

| System | Measure |
| --- | --- |
| macOS | the physical footprint |
| Linux | the resident memory that no file backs, `RssAnon` and `RssShmem`. PSS would add a share of the files a process maps, which depends on what else runs and which the other two leave out |
| Windows | the private working set |

**What counts.** A run is invalid when tern lists another number of threads than there are, shows fewer rows of the thread than its turns have or not the same number each time, runs without its server, ends by itself, or leaves a process behind. The script asks tern to end, with a signal, or by closing its window on Windows. It waits for the server and the adapter to end too, and ends what is left when something fails.

A build from before [#1213](https://github.com/terndotdev/tern/issues/1213) reads no requests, and one from before [#1214](https://github.com/terndotdev/tern/issues/1214) scrolls nothing, so `tern/scrolling` as a whole is reported as invalid with that reason. The `scrolled` workloads of either, and the former's `conversation`, `loaded` and `retained`, are reported as invalid with that reason, and the others are measured. It does not say how many threads it lists either, so **that one check is left out for it**: its `thread-list` and `idle` count 200 threads because the profile holds them, and a list that came up short would go unnoticed.

**The display.** The windows open beside the main display when there is another one, so the main one stays free, and on it otherwise. `--display` names one, and an id that is none of them stops the script before anything is built and prints those there are. On Linux tern cannot choose: an X11 screen spans all displays, and a Wayland desktop places the windows. Before it builds, the script also asks the system for its displays and GPU, and the `metadata` of the result names both as `display` and `gpu`, `null` when the system does not. A Linux without a display gets a virtual one (Xvfb with openbox, 1600x1000). Without a GPU, tern draws in software where the system has a renderer for it: Mesa's Vulkan device on Linux, which has to be installed (`mesa-vulkan-drivers`), and the one that comes with Windows. macOS has none. Where tern draws no frame, for want of a display or a renderer, the run is invalid, with what tern printed last.

**What tern can reach.** The script gives tern an environment made for it (`scripts/desktop_profile.py`), with only those of your variables that name the machine, the language and the display. Its `PATH` has stand-ins for `claude`, `codex` and `agy`, then the system's own programs. tern is built, and its adapter packed, with your own environment. Of what the script uses only the frame log is in what tern ships, and it is off. The systems let through a little that no variable moves:

- Windows keeps `PATH` in the registry too, and `tern-server` looks there after the one it is given (`crates/server-paths/src/programs/windows.rs`). So on a computer with the real `claude`, `codex` or `agy` they are on its `PATH`, behind the stand-ins, which are the ones that run.
- The system's notifications are left alone with `TERN_NOTIFICATIONS=off` ([Notifications](notifications.md#permission)). On Windows they need a shortcut in your Start menu, and Windows names that folder whatever the environment says. A build from before [#1213](https://github.com/terndotdev/tern/issues/1213) does not know the switch, so on Windows the script does not start one, and says so as the reason its benchmarks are invalid.
- macOS keeps a program's settings in your `~/Library/Preferences` whatever its home is. GPUI looks for one there as it starts, `NSAutoFillHeuristicControllerEnabled`, and saves it when there is none. The script answers it with an argument to tern, which holds for that launch alone, so nothing is saved.

Each turn starts tern 29 times: six rounds of the three profiles, the first of which does not count, two starts for the memory, which take a minute and a half in all, most of it to let it settle, one that does not count and two more for the memory after a scroll, and two for each long conversation, which take over two minutes at 60 Hz. The benchmarks run the same build, so only the first in a result has its `build_seconds`, and the others 0.

### Long conversations

`tern/scrolling` opens three threads that are added to an `existing` profile, each in a new tern, and scrolls them (`scripts/desktop_threads.py`, `scripts/desktop_scroll.py`):

| Conversation | What it is made of | How it is scrolled |
| --- | --- | --- |
| `messages` | 1,000 messages of text and Markdown, in English and Korean. Every 25th answer is over 4 kB, the newest among them | up to the first message, which reads the 490 turns tern does not load at first, 20 at a time. Then, timed, 60,000 pixels down and back |
| `work` | ten turns of 60 commands with 60 lines of colored output, 30 changed files, 30 files read, and answers with code in three languages. Every turn and step is opened first, as a press on each does, since tern folds them | 60,000 pixels up from its end and back |
| `pages` | two pages in one turn, each 2,504 CSS pixels tall with eight screenshots, two side by side, as in [#1088](https://github.com/terndotdev/tern/issues/1088) and [#1136](https://github.com/terndotdev/tern/issues/1136) | 4,800 pixels up, to the top of the first page, and back, 13 times |

Their rows are copies of a recorded turn, and their texts, outputs and pictures are made by the script, the same each time.

**On Linux `pages` has no numbers for now**, and the desktop benchmarks end as failed there. tern takes an agent's word for the height of a page up to 2,000 pixels, and lays a taller one out again once it has measured it. On Linux it can picture the page before WebKitGTK drew it at its new height, and the end then stays blank, below 2,000 pixels here. The check refuses that: so it did in all 12 turns of builds that were not broken on purpose, on a runner on 2026-12-29. It is a fault of tern's, not of the benchmark's ([#1958](https://github.com/terndotdev/tern/issues/1958)), and the other two conversations are measured.

**The scroll.** The script asks tern for it on standard input, `scroll <pixels> <frames>`. Before each frame tern hands its window two wheel events of 60 pixels each, the way GPUI hands it a person's, so all of tern's own code runs: the list, the pages that load near the top, the pictures of the agents' pages. 1,000 frames are timed in each conversation, and 1,040 of `pages`.

- Every frame goes 120 pixels, however long the last one took, so both builds draw the same rows. A person's scroll goes on by the clock, and jumps further after a slow frame.
- What the system does before GPUI is not in it: how a trackpad's or a wheel's events come, how they speed up and run out.
- The real pointer stays where it is. Once a thread is asked for, tern takes it to be outside its window, and beside the rows while it scrolls. So no row shows what it does under a pointer, and no agent's page gets a web view of its own. A wheel over such a page goes another way (`crates/preview/src/wheel.rs`), which is not measured.

**The times.** They are tern's own, from its log.

- `frame-*` is from the first of the frame's two wheel events to the end of its drawing, right before it goes to the GPU. `frames-over-refresh` is the share of these over one refresh of the display.
- `frame-p99` rests on just ten frames of a pass. A large row coming into view or [font fallback on Linux](#font-fallback-in-messages-on-linux) can account for them. A comparison gives the change and noise and calls it `not assessed`. In a trial with a single pass a turn, a build made 1.5 ms slower a frame was slower in the median and the p95 of `work`, and 10% faster in its p99.
- `frames-late` counts from the end of one frame's drawing to the end of the next. So it also holds what tern did in between, such as handing the frame to the GPU, and the wait for the display. When a frame shows on the screen is in neither.
- Where the display does not say how often it refreshes, as an X11 one never does and a virtual one may not, 60 Hz are assumed. The line under the table then says so, and so does the `view` of the result.
- `older-page` is the median of the 25 pages, and is in no frame's time: tern reads ahead, and when the reader still gets to the top first, the wheel stands still until the page is there.
- Before a conversation is opened, tern rests for three seconds after its thread list. Its server lists the agents it found a moment after it started. The threads' agent, `devReplay`, is none of them, so tern then shows a notice above the composer, which leaves the conversation less height. On the Windows runner the height fell by 66 points while a conversation was measured. That the notice did it, coming late, follows from its height and the code, and was not seen. The rest is no guarantee, and what is checked below still holds.
- `first-view` of `messages` waits for its newest answer to be parsed, and that of `pages` for the page in view to be drawn by the web view that pictures it.

**What counts.** After each scroll the script asks tern what it has loaded and what it shows, and holds it against what the conversation is made of. A conversation has no numbers in a turn, and the reason instead, when

- a message, a step or a page is missing or out of its order anywhere in what is loaded, which is all of the conversation once it is timed,
- a text does not end as it was written, or a step does not show its output or its change once it is opened,
- the part of the window it shows in changed its size or its display after it was opened, which the reason names with the size before and after,
- there is a gap between two rows in view, or one is less tall than its lines,
- a page in view shows as something else, is less tall than it is, or has a picture that lacks a color anywhere down the page, as one that is cut off does,
- any timed frame went another distance than the wheel turned, or had a row in view that did not show all it holds, such as a page whose picture was not drawn in it,
- any frame on the way up to the first message of `messages` went another distance than the wheel turned, or further than that where it ended at the first row loaded by then. A build from before [#1736](https://github.com/terndotdev/tern/issues/1736) does not say which frames did, so **that one check is left out for it**, or
- the conversation did not come back to where the scroll started, or had other rows than in the pass before.

How many rows there are is among the `counts`, and for `older-page` how many pages they came in, so a build that loads the conversation another way is not compared with one that does not. tern has ten minutes for all it does in one start.

Only the pixels of a page's picture are looked at, as tern hands them to the GPU. For the rest it is what tern says it drew.

#### Font fallback in `messages` on Linux

Check that a font on the machine covers Hangul (`fc-list :lang=ko`). Without one, the CPU can spend most of a frame trying other fonts for the Korean paragraphs, even with a GPU. Keep the fonts the same on both sides of a comparison.

Across the [first comparison](https://github.com/terndotdev/tern/actions/runs/52863721763) and the [second](https://github.com/terndotdev/tern/actions/runs/52880750350) for [#1792](https://github.com/terndotdev/tern/pull/1792), the same 21 of 1,000 frames took over 16.67 ms in all 16 Linux passes of the candidate. All were on the way down, after all 25 older pages had arrived. No frame of `work` did. The runs did not record the installed fonts.

On 2026-12-31 a release build of `0add2375` reproduced exactly those 21 frames in both passes on Xvfb with Openbox and Mesa llvmpipe. Its isolated font directory held 22 DejaVu, 12 Liberation and 95 Noto Sans files, none covering Hangul. Two more passes sampled the UI thread every 0.5 ms. Between the wheel and the end of paint, 1,402 of 1,981 samples in those frames were in `cosmic_text::shape::shape_fallback`, including 1,058 building a HarfRust shaping plan. That fallback took 0.6% of samples in the other frames on the way down.

A separate pass asked which rows were visible after each 120-pixel step. Fifteen slow frames coincided with a short Korean answer entering the view. In the other six, the answer was still below the view, within the 400 pixels GPUI measures ahead. Frames 49, 140, 322 and 413 came two or three steps before long answers 25, 50, 100 and 125. Frames 112 and 187 came four steps before short answers 38 and 56, which cost another slow frame each on entry (116 and 191). Replacing just the Korean paragraphs of those six answers with English in a test copy left the visible rows and their positions and heights unchanged through all 500 steps down. Exactly those eight frames fell below 16.67 ms in both passes. The other 13 stayed over it.

Each cell gives the two passes of `tern/scrolling` without profiling. “Yes” adds one file to that directory, `NotoSansCJK-Regular.ttc`. Xvfb and a separate XWayland window running Openbox both had a 939 by 548 view at scale 1 and assumed 60 Hz. Wayland had a view of about 898 by 507 at scale 1.5 and reported 120 Hz. The Intel Lunar Lake GPU ran Mesa 26.3.3 Vulkan on Wayland and XWayland. A native Xorg session was not tested.

| Display and Vulkan device | Conversation | Hangul | p99 (ms) | Over refresh | Late |
| --- | --- | --- | ---: | ---: | ---: |
| Xvfb, llvmpipe | `messages` | No | 20.11 / 25.40 | 2.10% / 2.10% | 12.42% / 10.42% |
| Xvfb, llvmpipe | `messages` | Yes | 13.05 / 12.53 | 0.10% / 0.00% | 9.02% / 8.22% |
| Xvfb, llvmpipe | `work` | No | 8.56 / 9.79 | 0.00% / 0.00% | 0.50% / 2.51% |
| Xvfb, llvmpipe | `work` | Yes | 8.37 / 8.11 | 0.00% / 0.00% | 0.90% / 0.80% |
| XWayland, Intel | `messages` | No | 22.32 / 22.13 | 2.30% / 2.50% | 2.61% / 2.81% |
| XWayland, Intel | `messages` | Yes | 14.59 / 13.42 | 0.80% / 0.30% | 1.40% / 0.50% |
| XWayland, Intel | `work` | No | 10.46 / 10.72 | 0.40% / 0.60% | 0.40% / 0.60% |
| XWayland, Intel | `work` | Yes | 9.72 / 9.15 | 0.30% / 0.30% | 0.40% / 0.30% |
| Wayland, Intel | `messages` | No | 19.41 / 18.14 | 5.40% / 4.10% | 30.46% / 16.03% |
| Wayland, Intel | `messages` | Yes | 10.98 / 9.38 | 2.90% / 1.70% | 22.85% / 15.23% |
| Wayland, Intel | `work` | No | 6.47 / 9.25 | 0.20% / 2.10% | 4.31% / 27.25% |
| Wayland, Intel | `work` | Yes | 6.92 / 6.89 | 0.50% / 0.40% | 16.53% / 6.51% |

Both XWayland passes without the font exceeded 16.67 ms at all 21 positions as well. The font changes where lines wrap, so compare the same rows too. On Xvfb the short Korean answers grew from 135 to 158 pixels. Of the 15 that entered on a slow frame, 14 still came into view during the scroll. All 14 took over 16.67 ms on entry in both passes without the font, and none did with it. Sampling the instruction pointer every 0.25 ms in two more passes each found the UI thread building a HarfRust shaping plan in 754 of 2,593 samples on those entries without the font and 3 of 860 with it.

On Wayland the two passes had 21 frames over 16.67 ms in common without the font and none with it. Other frames can still miss a refresh, especially at 120 Hz.

## Isolation

A benchmark never reads or writes the real tern data, credentials or anyone's own files.

- Every run has a scratch `HOME`, temporary XDG directories, `TERN_KEYCHAIN=off`, and no `CLAUDE_CONFIG_DIR` or `CODEX_HOME`. `scripts/benchmark.py` sets this for each benchmark, with the folders Windows uses (`USERPROFILE`, `APPDATA`, `LOCALAPPDATA`) and a temporary folder, and removes the scratch folder afterwards. A plain `cargo bench` does not, so set it yourself for a benchmark that starts a program or opens a profile.
- One that needs a server or a provider uses scratch base folders and fake providers, binds servers to loopback, enforces deadlines, and stops every process it started, whether it passes or fails (the pattern in `scripts/smoke-server.mjs`). `scripts/benchmark-server/server.mjs` does so for `tern-server`, with an environment it makes itself, whose `PATH` has stand-ins for the agents, `git` and `gh` before the system's own programs. On Windows the server also looks for agents in the folders the registry lists for the machine and the person, which no variable turns off, but only after its own `PATH`, so the stand-ins come first there too.
- Benchmark code stays in `benches/` and `scripts/`, out of what tern ships, and adds no crate without the maintainer's approval ([Rust rules](rust.md#dependencies-and-unsafe)).

## Adding a benchmark

1. Add `crates/<crate>/benches/<target>.rs` and a `[[bench]]` with `harness = false` to the crate's `Cargo.toml`. Include `crates/protocol/benches/support/harness.rs` as a module by its path, as the others do: it runs the warm-up and the samples, counts what a pass allocates and prints the document. Measure with its `Region`, which is what gives a pass its cost, and pass inputs and results through `std::hint::black_box`.
2. Keep reading files, preparing and copying inputs, checking results, dropping them and printing outside the measured region.
3. Check what every pass gave against numbers written in the target or a result put together without the code it measures, so a fast wrong answer never counts. Compare the whole of it, such as the final state with every field, style and place, or a digest: a count or a title lets an answer through that left out the rest. When the end does not show a step, such as a row that came and went, stop the clock and look in between. Return what was expected and what came as the error. The harness then prints it with what to do on standard error, prints no document and exits with 1. Break the code it measures, leaving out one thing after the other, and see that it does.
4. Start it through the harness's `Benchmark::run`, which refuses to run when built with debug assertions.
5. Choose the passes so that a sample takes several milliseconds, far above the clock's resolution on every OS, and the whole target less than half a minute.
6. Use the same code on every OS. Only a value or an adapter that has to differ does.
7. When both scripts say that what it allocates varies, find out why. A random seed in the code it measures is a reason, and one in the input is not: make that the same every time.
8. Add it to [Benchmarks](#benchmarks) above. `scripts/benchmark.py` finds it by itself.

A benchmark of a whole program is a script in `scripts/` instead, which gets the program to run and prints the same document. Add it to `DRIVEN` in `scripts/benchmark.py`, and keep the rules above that are not about cargo.
