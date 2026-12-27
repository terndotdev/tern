# Notifications

How tern tells the user that a thread finished or needs them, or that a workflow run waits for them: an in-app alert, a desktop banner on macOS, Linux or Windows, a sound on macOS, a dot on the thread's row in the sidebar and a count on the macOS Dock, the Windows taskbar or a supported Linux launcher. The code is in `crates/notifications` (what to tell and how) and `crates/notifications-view` (delivery and its text).

## When a thread tells the user

Ported from `createThreadNotificationGate` in `upstream/apps/web/src/components/ThreadNotificationCoordinator.logic.ts` and `ThreadNotificationCoordinator.tsx`:

- A thread tells the user when its run completes, fails or stops on a usage limit, and when it starts waiting for an approval or a question. Each request tells once, even as runs queue behind it.
- A run that ends but leaves work its thread waits on tells nothing: the thread shows **Waiting**, not **Done**. That work is a subagent, or a command, a monitor or a pull request watch the agent awaits. A command it only left running, such as a dev server, holds nothing back. The rule is `tern_core::waits_on_background_work`, the one the thread's row goes by ([ui.md](ui.md), "Waiting"). A failure, a usage limit, an approval and a question still tell at once.
- The thread tells that it completed once nothing it waits on is left. Mostly that is when the run the work woke ends. When the work ends without waking a run, as when the user stops it, the completion that was held back tells 5 seconds later. A run that starts in those 5 seconds tells in its place, so the moment between the end of the work and the run it wakes raises no early alert. The 5 seconds are upstream's `RELEASED_COMPLETION_GRACE_MS`. They start anew when the connection is lost meanwhile, as a run may have started unseen.
- What tern sees when it connects is not news, though a thread that waits then tells once it is done. Subagents and side chats tell their parent's view, not the user. A snoozed thread keeps its completions quiet but still says when it needs the user.
- A thread the user muted from its menu says nothing.

## When a workflow run tells the user

A run tells the user when only they can move it on (`tern_notifications::workflows`): when it asks a question, and when it pauses until they resume it, as after a step's agent failed. Upstream counts such runs on its page and notifies of none.

- Each asking of a question tells once, whatever comes in between: a reconnect, an older read of the runs, an answer that failed. A question that is asked again is a new one. The run says nothing while it works, nor when it ends.
- A pause that the server ends by itself, as on a usage limit that resets, tells nothing until it needs the user after all.
- What the runs need when tern first sees them on a server is not news, as with threads. What came up while the connection was lost is.
- The alert goes away once the run no longer needs the user for it: they answered, here or on another device, or the run went on or ended. Its toast, its banner, its place in Notification Center and its count go together.
- A click opens the run on the Workflows page of its server, whichever server showed before.
- The alert names the run's project, or its workflow when it is about none. It holds neither the run's title nor the question nor what an agent said: a title can be the prompt the run was started with, and others can read a banner.
- It sounds, shows and counts as a thread's question does, by the same settings and by the same rules below, with the run in place of the thread. Its toast's button is **Open workflow**.
- The agents of a run work in threads of its own that no list shows, so those tell nothing by themselves.

## When a coordinator's worker tells the user

An agent can start other threads, its workers ([ui.md](ui.md#coordinators-and-their-workers)). A worker with a place in the thread lists tells the user as any thread does. One that `delegate_task` made has none, and would wait for an answer nobody knows it needs. So it tells the user when it asks for an approval or an answer, and of nothing else: how it ends is for the thread that gave it its task (`tern_notifications::coordination`).

- Each request tells once, and what is open when tern first sees the server's coordinators is not news.
- The alert goes away once the worker asks for nothing any more, wherever it was answered. A click opens the worker, where the user answers.
- It names the worker's title, as a thread's alert does, and never what is asked.
- While a coordinator is open on the Workflows page of the active server, it counts as showing each of its threads, so opening it clears their alerts too.

## Sound and banner

The notification mode in Settings, Notifications picks a sound, a desktop banner, both or neither, as upstream's `notificationMode`. Where the user is decides the rest (`tern_notifications::present`):

| Where the user is | Sound | Banner |
| --- | --- | --- |
| Another app is in front | as the mode says | as the mode says |
| tern is in front, showing another thread or page, or another of its windows is active | as the mode says | none |
| tern is in front, its main window active and showing that thread | none | none |

- Upstream plays the sound wherever the user is and shows a desktop notification only while none of its windows has focus. The last row is tern's own: the user watches that thread finish or ask, so a sound or banner about it only repeats what is on screen. "Showing that thread" means the thread is open on the active server, with no settings page, archive or new thread's draft in front of it.
- "tern is in front" is the app, not one window: a screen popped out into a window of its own, a sheet or a panel in front counts too (`Focus::of`). With one of those active the thread in the main window may be covered, so its sound still plays.
- macOS asks tern before it shows each notification, and tern answers with none while it is in front. This catches a notification handed to macOS just as the user came back, and those that waited for the user's answer about notifications (see Permission).
- The sound comes from tern (`NSSound`), not from the notification, so it plays even where macOS does not allow notifications.

## In-app notifications

**In-app notifications** in Settings, Notifications is a separate switch, off by default as upstream's `inAppNotificationsEnabled`. It works with every desktop notification mode, including Off and Sound only, and requires no system permission.

With the switch on, a toast appears in the front tern window when the user is on another thread, on a page or in a separate tern window. Its icon and title distinguish completion, failure, usage limit, approval and input. The second line names the thread. A completion closes after five seconds. Its timer pauses when the window is inactive or the stack is hovered or focused. The other alerts stay until dismissed.

The toasts stack downward from the top right, under the top bar. While find is open over a conversation (Cmd-F) and its bar is in their way, they stack below the bar, so it can still be typed in and closed, and they move back up when it closes (`toast::keep_clear`).

The alert of a workflow run is a toast of the same kind, which stays until it is dismissed or the run no longer needs the user.

**Open thread** opens the named thread on its server. Opening the thread by another route, muting it, removing its server or turning off in-app notifications also clears the affected toasts. Upstream can stack several alerts for one thread. tern replaces the earlier alert for the same thread on the same server. A toast does not count on the Dock badge.

## Linux banners

- Tern sends a silent banner through the session's freedesktop notification service. A session without that service shows no banner. Linux does not yet play tern's notification sounds.
- Desktops that support notification actions can open the thread on its server. On Wayland the desktop supplies an activation token when it allows the window to take focus. Without a token, the thread opens in tern without raising the window. With no action support the banner still shows the alert.
- A banner closes when its thread's alert goes, as listed under [What clears an alert](#what-clears-an-alert). A thread the user saw while its banner was still on the way does not count.
- Launchers that advertise the Unity LauncherEntry interface, including Plasma’s Icons-only Task Manager, can show the unseen count on the `io.github.terndotdev.tern.desktop` entry. The launcher update carries the desktop entry, count and visibility. If the launcher restarts, the next successful banner for an unseen thread restores the count, even for a thread already counted. Banners work independently of launcher support.

## Permission

On Windows, tern shows a silent system toast under `dev.tern.tern`. The installed shortcut carries that same app ID. A ZIP copy with no installed shortcut prepares a temporary `tern` shortcut in its own Start menu folder at launch. On normal exit, tern removes the shortcut it created if it still owns it and its contents match. Clicking a toast opens its thread or workflow in the running app. Windows notification settings still apply. A toast leaves the screen and the notification center when its alert goes ([What clears an alert](#what-clears-an-alert)).

- tern asks macOS for leave to show notifications and badge its Dock icon the first time it needs to: when the user picks a mode that shows notifications, or when the first notification is due. macOS asks the user only once; after that it answers with what the user chose then or since in System Settings.
- A mode that shows notifications applies only once macOS allows them, as upstream's settings ask the browser first.
- A notification due while macOS asks waits for the answer. If the user allows them once back in tern, it shows no banner, as the user is in tern, and its thread counts until they see it. If they refuse, it leaves the count.
- tern reads whether macOS allows its notifications at launch, when Settings opens and whenever its window comes back to the front, since the user can change it in System Settings at any time.
- While macOS does not allow them, the Notifications setting says so in place of its help and shows **Open System Settings**, which opens tern's page in System Settings, Notifications. Sound only still works.
- Notifications need an app bundle with a bundle identifier (`scripts/bundle-macos.sh`). A bare `cargo run` binary shows none and asks nothing; the sounds and the Dock badge still work there, though nothing counts on the badge without a notification.

## Sidebar dots and app badges

tern keeps one set of the alerts the user has not seen (`notify::Unseen`, by the rules in `tern_notifications::badge`). Everything that shows them reads that set, so they always agree:

- The sidebar marks each thread in it with a dot before the title ([ui.md](ui.md#sidebar)).
- The app icon shows how many it holds: threads, and with them workflow questions and pauses. macOS puts the count on the Dock, Windows on the taskbar and Linux on launchers that can show it. Only the drawing differs by platform.

The threads are what upstream counts: `ThreadNotificationCoordinator.tsx` keeps each desktop notification it shows in `pending`, keyed by its thread's tag, and hands `pending.size` to `setNotificationBadge`, which the desktop app puts on the Dock with `app.setBadgeCount` (`apps/desktop/src/ipc/methods/notificationBadge.ts`). So:

- A thread counts when tern shows a notification for it, whatever it announced: a completion, a failure, a usage limit, an approval or a question. It counts once however many notifications it sent.
- Two questions of one workflow run count as two. A run has no dot of its own: the Workflows tab marks the runs that need the user.
- A thread that only played a sound does not count, nor does one whose desktop notification failed. On Linux, a successful banner reply counts even after the banner expires.
- Since banners show only while no window of tern is in front, the count only grows while the user is away.
- A thread in a folded project, in Snoozed or in Settled counts while its row, and so its dot, is out of sight.

### What clears an alert

An alert's dot, its place in the count and its notification go together, the notification also from the system's notification center:

- **The user sees what it is about.** The main window is active and shows the thread, the workflow run or the coordinator of the worker, with no settings, Usage, other page or new thread's draft in front of it. Switching to a thread clears that thread's alert and no other.
- **The user comes back to tern.** Only what the window shows is cleared, 300ms after it comes to the front (`SEEN_AFTER`): a click on a notification can bring the window forward a moment before it opens its thread, and the thread that showed until then went unseen.
- **The user clicks the notification**, even where the desktop does not bring tern to the front. A click closes a Usage page that covers the thread.
- **The user deals with the thread elsewhere.** They read or settled it, here or in another client, or it was archived or deleted (`Notifier::dealt_with`).
- **The run or worker no longer needs the user**, as when a question is answered, whoever answers it, or a paused run goes on.
- **The user mutes the thread, removes its server or changes the notification mode.** The first two are as upstream drops the notifications of hidden threads and removed environments, the last as its `applyMode` clears them all.
- **Nothing in tern shows what it is about.** With a server's workflows off, no page lists its runs or the workers the thread lists leave out. Their alerts go once the user is back in tern, or the count would never reach zero.

What an earlier launch left in Notification Center goes when tern starts, since the set starts empty.

### Where tern differs from upstream

- Upstream clears every notification and the count when its window gets the focus. tern keeps each until the user sees what it is about, as the user asked (#1549), and shows which threads those are.
- A visit is recorded on the server only while the thread is in view: the window is active and nothing covers the thread. This is upstream's `viewingAtom`. Were a visit recorded behind another app, the thread would read as seen and lose its dot at once.
