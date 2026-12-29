# Crash reports

When a run of tern ends unexpectedly, the next launch says so and shows a report of it: what ended tern, as far as it can be told, and what the run looked like. The report stays on the user's computer. tern runs no servers and sends nothing. The user can read the report, copy it, or open a GitHub issue and paste it there.

The logic is `crates/crash-reports`, what shows is `crates/crash-reports-view`, and `crates/app/src/crash_reports.rs` connects them to the app. They work the same on macOS, Linux and Windows. Only what is each system's own is written for each: hearing that tern is asked to end (`quit_signals`), hearing a crash of native code and reading its stack (`native`), and the folders where the system keeps reports of its own (`system_reports`).

## The folder

Everything is in `crashes` in tern's data folder ([server](server.md#where-tern-keeps-its-files)), which on macOS and Linux only the user can read.

| File | Holds |
| --- | --- |
| `session-alive.json` | The run under way: the marker. |
| `session-alive-<pid>.json` | The same for a second tern on the same folder. |
| `session-alive.panics` | The latest three panics of that run. |
| `session-alive.crash` | A crash of native code in that run. Empty until then: it is open from the start, since a crashed process may not be able to open a file. |
| `report-<time>-<pid>.json` | A run that ended unexpectedly, and whether the user saw its report. The latest 20 are kept. |
| `launch.lock` | Empty. A run holds a lock on it for the moment it starts. |

## How a run is followed

- **The marker** is written at launch, then every 10 seconds, at once when tern holds a tenth and 64 MB more memory than last written, and at once when the user opens a page, a thread or a tab. A thread of its own reads the memory every 5 seconds and writes the marker, so the window never waits for the disk and a window that hangs is still followed.
- **The lock:** the run holds a lock on its marker. The system lets go of it however the process ends, so a marker nobody holds is a run that is over, and one of a tern still open is left alone. A process id would not do, since the system gives it to another process later.
- **A run that quits** removes the marker as the last step of quitting, after the files the user edited are saved and tern's server is stopped. Quit, closing the window and logging out of macOS or Windows go this way. SIGTERM, SIGINT, SIGHUP and, on Windows, Ctrl-C and closing the console remove it and end the process as before.
- **A panic** is written down by the hook at once. The hook runs for every panic, those that end nothing too: `tern-conversation` catches the ones of the Mermaid renderer, and those of the Markdown parser wherever it reads an answer, a message or a file (`markdown::parse`), as GPUI Kit does where it shows one. So the next launch takes a panic for the cause only when the marker was not written on for more than 15 seconds after it. Rust's own second panic, which says that the first one cannot unwind, is left out.
- **A crash of native code**, such as in a graphics driver, a web view or one of the system's frameworks, runs no panic hook. tern hears it from the system: SIGSEGV, SIGBUS, SIGABRT, SIGILL, SIGFPE and SIGTRAP on macOS and Linux, and an exception nothing took on Windows. It writes down what the system calls it, the address, the thread and where each frame is in its program or library, then hands the crash on to what heard it before, so the system's own report and Rust's message about a stack overflow stay as they were. A panic that nothing catches is heard here too, and is told as the panic: it ends in SIGABRT on macOS and Linux, and Windows hears it as a C++ exception (0xE06D7363), which is how Rust raises a panic there. Windows tells nobody when a program ends itself at once ("fail fast"), so that reads as a run that stopped.
- **The next launch** turns each marker nobody holds into a report, before it starts its own. A run with no panic near its end was forced to quit, or the system ended it. The report says that memory was low when under 5% of the computer's was left at the last reading, or tern held over half of it.
- **The computer went down:** when it started again after the marker was last written, it restarted or lost power. The user knows that, so the report is kept as read and nothing shows, unless memory was low.

When the folder cannot be written, tern works as always, says why on stderr and leaves no report.

### In the crashed process

The process may have broken its memory, or hold a lock for good. So `native::record` and all it calls allocate nothing and take no lock, and they write each line once they have it. What is loaded is listed beforehand, by the thread that follows the run, since asking the system for it takes a lock. Reading the stack on Linux goes through the C library, which takes no lock since glibc 2.35. If it waits for one all the same, an alarm ends tern after 5 seconds.

## The system's own report

macOS writes a report of each crash (`tern-<date>.ips`) with the names of the functions, and one each time it ends programs for their memory (`JetsamEvent-<date>.ips`), in `Library/Logs/DiagnosticReports` of the user and of the computer. tern looks there for the one with the run's process id and time, and adds what it says to the report. It looks when the user opens the report, not at launch: macOS may still be writing when tern starts again. Linux and Windows keep none that tern could read without special rights or a debugger, so a report there goes without.

Of the crash, only the kind, the reason, the name of an Objective-C exception and the backtrace are taken. What an exception says can quote the user's text, so it is left out.

## Reading a backtrace without names

A frame reads `tern + 0x856760`: its place from the start of the program or library in memory. The names are in the program of the release the report gives:

- macOS: `atos -o tern.app/Contents/MacOS/tern -offset 0x856760`
- Linux: `addr2line -Cfe /usr/lib/tern-desktop/tern 0x856760`
- Windows: the release has no names, since they are in a separate `tern.pdb`. Build the report's commit, open its `tern.exe` in WinDbg and run `ln tern+0x856760`

## What a report holds

The rule is that a report never holds a credential, a token, anything from a conversation, or the path of a home folder. It is built from facts that have none, and what is left goes through a filter.

- **In it:** tern's version and commit, the system and its architecture, when the run started and ended, the kind of page that showed, how many threads and panel tabs were open, what the user last did as one of a few kinds ("opened another thread"), the memory over the last 30 readings with its peak, for a panic its message, source line, thread, memory and backtrace, and for a crash of native code its name, address, thread and backtrace with what the system says of it. Threads, projects, servers and files are only counted, never named.
- **A panic's message** can quote anything: a slice cut in the middle of a character prints the text it was cut from. A message written out in the source is kept. One put together as tern ran is kept only when it is made of numbers and the words of the standard library's own messages, such as "index out of bounds: the len is 3 but the index is 7". Of any other, only such a beginning is kept ("called `Result::unwrap()` on an `Err` value"), and the rest reads "[left out for privacy]". The source line says which one it was.
- **The filter** (`redact`) goes over the message, the source line and the backtrace: home folders of any user on any system become `~`, a URL keeps only its scheme and host, and tokens by their usual beginnings, email addresses and long ids become `[redacted]`. A secret can hold spaces, quotes and line breaks, so after a name such as `token` or `password` that a value follows, and after `Bearer`, the rest of the text is left out. It would rather hide too much.

Whoever adds a fact to a report adds it as a number, one of a few kinds, or a name from tern's source.

The commit is what the bundle scripts pass in `TERN_COMMIT` when they build tern. A build without it leaves the commit out.

## What shows

A card above the sidebar's footer, as the one for resource pressure, says "tern이 예기치 않게 종료됐어요" with "보고서 보기" under it, on the warning color at 12%. It moves nothing else and takes no focus. Its × puts the reports away. A click opens the latest in a dialog: why it ended in a sentence, when, and the whole report as it is copied, in English for whoever reads the issue, in a box that scrolls with GPUI Kit's own scrollbar. With more than one, arrows step through them. Its × closes it, as Esc, Enter and a click outside it do, and its buttons are "보고서 복사" and a primary "GitHub 이슈 열기", which copies the whole report, says so with the keys that paste it, and opens a new issue in the browser ([below](#the-issue)). Opening the dialog or the card's × marks every report as read, so none comes up at the next launch.

`cargo run -p tern-crash-reports-view --example crash_report` shows both with made-up reports.

## The issue

The whole report does not fit in the address that fills in an issue: Windows opens none over 2,083 characters, counted once it is percent-encoded, and every system keeps to that so that an issue reads the same from each. So the address carries what helps most (`issue`), and the clipboard the rest. The issue's text has three headings, all of which show in GitHub's editor, its preview and an issue filed as it is:

- **What were you doing?** Empty, for the user to answer.
- **What happened:** how the run ended, the page that showed, what the user last did, and the top of the backtrace as far as it fits: some 40 frames that give only a place in a program or library, or around 10 with the names of the functions.
- **Full crash report:** asks to paste the report there, with ⌘V on macOS and Ctrl+V on Windows and Linux.

The title and the summary are cut to a share of the address each, so a long message leaves room for the rest. All of it comes from the report as it was kept, after the filter, so the address holds nothing that the report in the dialog does not.

## Trying it

Point `HOME` at a scratch folder and set `TERN_KEYCHAIN=off`, as for any test. End tern with `kill -9` and start it again for a run that stopped without a panic, or with `kill -SEGV` for a crash of native code. macOS then keeps a report of its own in your real home folder, whatever `HOME` says, and tern looks for it in the scratch one. The unit tests take each folder as an argument and read neither the user's home nor tern's own folder. The ones that crash do so in a process of their own, which ends before the system hears of it, so they leave no report there.
