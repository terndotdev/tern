# Window state

**Merged through [step 8](https://github.com/terndotdev/tern/issues/1575) of 18, and [step 12](https://github.com/terndotdev/tern/issues/1579).** All that changes the state goes through one way in, `Workspace::take`, and what a server sends through `route`. `tern-state` holds the window's own fields, which are its language, whether it is active, its clock and the connect form, the servers it follows with their connection, rows, config, notifiers, terminals and the setup of their providers, what failed last, where the window is on the server on screen, which is a thread, a new one or neither, what opens there by itself, what the user did to its threads that waits for an answer or can be undone, the Git status of the thread there with the action that runs on it, the stashes of its folder, where a new thread works, on which branch and on which model, the models there are, which thread the server streams to the main conversation and what else that and the controls of its composer are given, which picker is open, whether the thread panel is open and how much of its subagents it shows, what the server streams for that panel and the sidebar, when each server reads its usage limits again, what the sidebar's footer says, which Claude accounts there are on this computer and what is done with them, and what is new since. Everything else is still in `Workspace`, its `Server`, `ThreadView` and `SettingsPage`. This page describes the complete design in [#1567](https://github.com/terndotdev/tern/issues/1567), and [As far as it goes today](#as-far-as-it-goes-today) says what of it is there.

The window has one queue of inputs and one place that changes what it knows, `State::apply`. This keeps decisions together even when a server event, a click and a timer all affect the same thread. A test can give the state those inputs and a time, then check what follows without opening a window.

## One input at a time

```mermaid
flowchart TD
    Event[Server event] --> Route[route]
    Route -->|state changes| Queue[Input queue]
    Route -->|items, output, frames| Views
    Queue --> Apply[State::apply]
    Apply --> Open
    Apply --> Request
    Apply --> Effect
    Open -->|edits from a closing view| Queue
    Request -->|answer| Queue
    Apply -->|queue empty| Shown
    Apply -->|queue empty| Wakes
    Shown -->|changed values| Views
    Wakes -->|time is up| Queue
    Views -->|asks, measurements, reports| Queue
```

`State::apply(input, now) -> Out` runs four steps in order.

1. **End what is over.** Expire a notice, a question or the one-second clock, as the state wakes for it (`Woke`). This part only changes what shows. It has no access to `Out`, so it cannot issue a request.
2. **Apply the input.** Change the state for this event, action, answer or wake.
3. **Act on what follows.** Open a thread that just started, then leave one that disappeared. Handle timeouts that call for work here, such as a side chat that failed to start or a run to resume. An answer that arrives just in time takes effect first.
4. **Compare what to ask.** Derive `Followed` from the new state and compare it with the requests already made. For example, changing the selection changes which Git status the window needs. The action that changes the selection has no refresh call to remember.

After **each input**, `Desk` applies `Open` (which views and connections must exist), starts each `Request` (work with an answer), then carries out each `Effect` (such as focus or a toast). Edits returned by a closing view go back into the queue.

Once **the queue is empty**, `Desk` drops unneeded connections, works out `Shown` and `Wakes` once, sends changed values to the views and schedules the next wake. A batch of 256 events draws once. A thread that ends and restarts in that batch still gets a new stream.

`route` sends conversation items, terminal output and device frames straight to their views. Two kinds of input come back only when they differ from the last report.

- `Drawn` carries a measurement only a frame knows.
- `Told` carries what a conversation knows about itself, such as whether it is working or waiting on a question. The state takes that report before the next event.

### As far as it goes today

Each part comes in with its first user, so some are not there yet:

- **`Out`** carries what an answer to a command leads to: its `Effect`s, and where the user did what the server refused. `changed` tells the old code whether a row changed or a server became reachable, which only the state still knows. `moved` names the projects a server says are in another folder now, and the old code takes along what it keeps by the folder.
- **`Request`** is what the state asks a server. A card's check of a provider and the No project have an answer of their own, which goes by its `Ticket`: one that comes for the server paired there before ends nothing. The others have none and say how they went by an event, as a command does.
- **`Place`** is a thread, a new one or neither, so there is never both a selected thread and a new one. Selecting is an input, and only one that leads elsewhere gives `Effect::Moved`, with which the conversation, the panel and the rest follow in `Workspace::follow_selection`. Each part has a line there, which goes as the part moves. A page is left before the input, as the pages are not in the state: that happens also when the thread is the one under the page.
- **What opens by itself** is `Openings`: a thread that was started and is not listed yet, a new thread that waits for the No project, and the thread whose work a new one carries on. The state decides on each change of the rows what opens or is left, in that order, and says so by `Effect::Open`, `Effect::OpenDraft` and `Effect::LeaveGone`. The window then selects as if the user had, and these three run at the place they had in `Workspace::shell_came`, before the event ends. What comes before that place still goes by where the window was: which alerts of a step show is decided there. Once the pages are in the state ([step 11](https://github.com/terndotdev/tern/issues/1578)), so is what an alert goes by, and `apply` can go there itself.
- **`Actions`** is what the user did to threads: what waits for its answer, what can be undone and until when, and the titles asked for. The state sends the commands itself, so it notes each before it goes. `Effect::OpenAfter` still has the window say which thread comes after a settled one, as that goes by what the sidebar shows, which moves in [step 14](https://github.com/terndotdev/tern/issues/1581).
- **`At`** is what the user asks of the thread on screen without naming it: to settle, pin or name it anew. It carries the `PlaceId` that was drawn last, which `Workspace::place` holds. Each part that moves adds what its view asks to `Ask`. A rename names its thread, so what was typed is never dropped. An area with several kinds adds one with its own inside, as `Ask::Terminals`. The controls of the terminals send theirs by `Asks`, with the `PlaceId` they were drawn for. The commands for terminals and the buttons that do the same name no thread, so they go with `State::place`, where the window is by then: whoever changes the thread and opens a terminal at once means the new one's. Where the keys go comes back as `Effect::Refocus`, and whoever sent the input has the window and gives them at once.
- **`Seen`** says that the user sees the thread on screen, which goes by the pages too. The state decides from it which visits the server hears of. One that the throttle holds back is due by a time in `OnThread`, so it goes as the thread is left. `Effect::VisitDue` then has the window look again.
- **`Followed`** holds which providers' setup and which thread's items the server on screen was last asked to send. It is compared after each input, so no change of the config or the selection has to remember it, and a thread that the window only passes through is asked for as well. It is the server's, as the backend asks again by itself after a lost connection. Asking once more then would cut the thread's stream and start another.
- **The models** are a `Memo` over the config, which is a `Kept`. `State::compare` works them out for the server on screen, and `Memo::known` lends the result to whoever has only `&State`: `None`, never an old one, where the config changed since.
- **What a thread runs on** the user picks by `Input::Set`, which names it: the one on screen, that of the conversation beside it, or the one a dialog asked about. For a new thread they pick by `Ask::StartOn`, which never reaches a thread: the menu can still be open as the first message has the thread open in its place. What is chosen for a new thread is in its `Draft`, and goes with it. Another takes it along only as `Input::Draft` hands it on. What the new subagent beside a thread starts on is in the window until [step 10](https://github.com/terndotdev/tern/issues/1577).
- **The controls of a composer** show one value, `Controls` of `tern-providers`: the model with its picker, the modes and why the provider cannot run. `Shown` holds that of the main composer with its place, and `Stage.pickers` the model picker as an entity, which is given it and asks by `Asks`. So a pick goes to the thread that was drawn, and to none once another place shows. Which picker is open is in `ForWindow`, for the shortcut that closes it. The mode menu and the workspace menu give the keys back in the listener that closes them, so where these were is in `Stage.pickers`. For two pickers the window still works the value out, in `Workspace::show`: that of the composer beside, until what it sends to is in the state ([step 10](https://github.com/terndotdev/tern/issues/1577)), and that of a workflow's step, which asks for that step wherever the window is, until the pages are ([step 11](https://github.com/terndotdev/tern/issues/1578)).
- **An attachment** the user opens waits in `ForWindow`, also while another server is on screen. Its bytes go past the state, which says by `Out::opening` whose panel they are for. An image that a conversation shows comes the same way and has none.
- **`OnLink`** holds what was read of Git: the status of the folder the thread on screen works in, and the branches the other threads are on. After each input it is compared with the connection to the server on screen, so another server or a connection that drops ends it whole, and what answers for the one before finds nothing that waits.
- **The Git status** is asked for in one place, `State::follow_git`, at the end of `apply`. What the thread on screen calls for is its folder as of the end of its last run, and what was read last is in `GitReads`. Where the same folder is to be read again, `State::reread_git` forgets that it was read: as the window comes to the front, as an action ends, as a branch read by itself is not the one of the status, as a command on the stashes moved files, and as the thread panel opens. So several of these in one input ask once. The answers come over the server's channel by the number of their request.
- **The thread panel** is open or not for the whole window (`Input::ThreadPanel`), and `OnThread` holds how much of the thread's subagents it shows. Whether it is pinned is a preference. Where its card shows goes by the pages and the layout too, so `Workspace::thread_panel_flags` works it out as the window is drawn. `Stage.chrome` holds the `Card`, which has the popover's focus and closes it 100 ms after the pointer left: such a wait is part of the view, and whoever opens, closes or pins the panel ends it. The card draws the sections it is given and asks by `Asks`. Two kinds of these differ: the card's own are of the window, while a section's name the `PlaceId` they are drawn for.
- **What a server streams while it shows** is in `Watches`, a part of `OnLink`: how much the thread on screen uses, for the thread panel, and how short the computer runs, for the sidebar. `Open` names each stream by its `WatchId` and `Runs` holds the task that takes it in, so a stream ends as nothing shows it, and what comes late changes nothing. It is asked for once the server said on that connection what it can run (`Connected`), as only then there is a session to ask on. Unlike `Followed` it is not compared after each input but as an update of the window ends: `Workspace::show` sends `Input::UpdateEnded` where `State::watches_lag`. So a thread that the window only passes through is not asked about, and one it comes back to within the update goes on. `PanelAround` tells the state whether something covers the thread and whether the user has the section show, until the pages ([step 11](https://github.com/terndotdev/tern/issues/1578)) and the preferences are there.
- **The usage limits** of a server come with its providers. `Limits`, a part of `Server`, holds them as they came, the read that is out and when the next window resets, which goes on while the connection is down. `Connected` holds when the server reads them again by itself, also off screen, and the question whether it may read a provider's usage. That question has an `AccessId`, and counts until the connection drops or what the user reviews of it changes. The window keeps the connection it was asked for in the server's `Run`, as another one may be up before the state hears of it, and the answer goes over that one or not at all. As limits come, the Claude accounts note theirs before a window that reset shows as empty.
- **`Notice`** is news in the sidebar's footer, such as a title that was kept, with the email in it that shows masked. It is in `ForWindow` and stays over a change of server. The window says it in words (`Workspace::say`), as the state has no text of its own.
- **The Claude accounts** are one list for all servers on this computer, so `ClaudeAccounts` is in `ForWindow` ([accounts](accounts.md)). The state reads no disk. `Launch` tells it where Claude's homes are, and what a step does to the list and the folders goes to the window with a copy of the list (`AccountRequest::Step`), which goes on to its end (`Ticket::write`) and takes the place of the list then, but for limits that came meanwhile. There is one step at a time, which the controls wait for. Keeping an account whose sign-in ended must not be dropped, so it waits its turn. When the window looks at the files of the sign-in, every other second, it takes that in by `Workspace::take_again`, which draws only what is another then.
- **Switching between the accounts** is in `Switching`, a part of `ClaudeAccounts`, around the rules in `tern_providers::claude_auto_switch`. Whether a switch is owed is decided only where something came that it goes by: the threads or the limits of a server on this computer, a look at the sign-in, the last check of the accounts, a step that ended, the soonest reset with every account at its limit. It is not decided after each input, and a setting that changes decides nothing by itself. A run that goes on costs the user's usage, so there are three ways and no other: at once, a moment after a switch (`Resume`, which the next switch replaces) and a little later for one that stopped just after a switch (`Late`). `State::resume_runs` looks at each again right before, by its server, its thread, its run and who made the switch. What the user hears is an `AccountNews` that the window words. That Claude waits to go back to an account is worded with the day, so `Workspace::show` compares the words with those the state was told last. `Open::awake` keeps tern out of App Nap while it waits for a reset.
- **Setting Claude Code up** is in `claude_setup.rs`. The install of Claude Code is in `ForWindow` with the server that it began on, whose card alone shows it. It ends as that server lists Claude Code, however that got there, or is removed. The server's answer to a look goes by no `Ticket`: of an install that was stopped meanwhile the user still hears why the look failed. A message that waits for the Claude Agent SDK is held by the server's key, so it waits on as the server is paired again. It goes once the server has the SDK, or comes back once by `Effect::HeldBack` with the reason, also as the server is removed or the window locks. Whether the question about it is open, `Stage.modals` knows: one covers every message.
- **A setup terminal** is one in which an agent is set up on a server: the sign-in of an account that is added, or the installer of Claude Code. It is no thread's. The state names it by a `SetupTerminalId` and says what runs in it, and `Stage.terminals.setup` holds its view for as long as `Open` names it.
- **A Git action** says itself where it is for (`GitTarget`), so what the user typed for it goes nowhere else. The state says what they have to confirm by `GitEffect::Confirm`, and the window opens the dialog once its update is over.
- **The stashes** are asked of this computer's `git`, not of a server (`Request::Stash`). They are kept by folder, so another thread there shows what was read. A read ends with its folder or the server. A command goes on to its end (`Ticket::write`), and names the thread and the folder it is for (`StashPlace`): what a dialog asked about is done there, wherever the window is as the user confirms. Whether the tab shows, the window says at the places where another thread or folder may show (`StashChange::Show`), until the panels are in the state ([step 9](https://github.com/terndotdev/tern/issues/1576)). Where the `git` is stays in `Stage`, as looking for it reads the disk.
- **`NewThread`** is where a new thread works, the branches there are to pick from and the checkout under way for it. It lasts until another new thread begins or the window leaves the server, not until a thread is selected: a checkout goes on then, and the user hears if it fails. After each input `State::follow_draft` compares the folder it works in with the one whose branches were read.
- **Runs, steps and workers** that ask for the user are not in the state yet. The window reads them where they are and hands the state what they ask, as `RunsWait`, `StepsAsk` and `WorkersAsk`.
- **`Input::Terminals`** is one kind of input with the terminals' own kinds inside, `TerminalChange`, which `State::change_terminals` takes in a file of their own. An area with several kinds comes in this way, so `Input` and `apply` have one line for it. The window tells two of these kinds for now: which terminal shows, until the panels are in the state ([step 9](https://github.com/terndotdev/tern/issues/1576)), and that it draws the thread whose drawer opens again on launch, until the pages are ([step 11](https://github.com/terndotdev/tern/issues/1578)).
- **`Open`** names the connections, the streams and the views there have to be. `Workspace::runs` holds a connection for each server, and drops those it no longer names after each input. What of a server has not moved is in `Run::old`, so it ends with the connection, as the whole server did. `Stage.terminals` holds a view for each terminal that showed, by its `TerminalId`, and drops it as the terminal ends. A view follows its shell once it is drawn, so its first output finds it there. The state keeps the folder the shell starts in, which is the thread's as the terminal first showed. It follows a project that has another folder now, not a thread that goes on in another worktree.
- **`Out::news`** is what servers have to tell the user. The state decides what is news. Whether it shows goes by the thread, the page and the run on screen, which are not in the state yet, so the window tells it at once, before what else follows from the input: the user saw a thread end that was on screen until this event opened the next. That decision moves with the selection and the pages.
- **`Shown`** counts the half minutes, which the Workflows page draws its times ago by, and holds what the line under the composer shows of a new thread. The line is an entity in `Stage.pickers`, as its picker works out its list as it draws and gives the keys back at once. The place is part of the value, so the line of another new thread is another one though it shows the same. It also holds what the main conversation is given besides its items (`Conversation`): the row of its thread, and what the provider and the server can. `Stage.conversations` holds the view. Three things of it stay in the window for now. Its folder is set as the thread opens. The tabs of the changes and the files follow it by an observer, until the panel is in the state ([step 9](https://github.com/terndotdev/tern/issues/1576)). And it is drawn again with the window, whose controls its composer draws, until it is given those too ([step 16](https://github.com/terndotdev/tern/issues/1584)).
- **`Wakes`** names when the clock goes on: each second while a thread works or something on screen counts them, else each half minute. It also names when the end of a thread is due that was held back while its work went on. That time is in `Connected`, so it goes as the connection drops. And it names when the visit of `Seen` is due when the latest actions can no longer be undone, when the report of the last Git action goes, and when a server reads its usage limits again, as five minutes are over or a window of them reset, and when something of the Claude accounts is due, such as a run that goes on after a switch. Only `Woke` ends what is over, and its time stays in `Wakes` until then. The window draws nothing for some inputs (`Workspace::take_quietly`): one that ended a second or the time to undo would put the wake off, and the window would go on to show what is over.
- **The globals that the settings read**, `ProvidersShown`, `AccountsShown`, `ClaudeAddShown` and `ClaudeInstallShown`, stay until [step 17](https://github.com/terndotdev/tern/issues/1585). `Workspace::show` alone sets them, where their part of `Shown` differs, so who reads one before the update ends has the last value. The providers are large, so `Shown` has `ProvidersAsOf` in their place: the revisions of what they are made of, and which connection it is. A dialog that is open about an instance must not go on with one that was removed and made again, which may be over within one update. So the server keeps which registration each instance is (`Server::registrations`).
- **`Counts`** is what else counts the seconds. The parts it is read from are not in the state, so `Workspace::show` reads all of it in one place and tells the state when it changed. Each step that moves one of those parts takes its field out.
- **No leftovers.** Nothing an input leads to puts another at the end of a queue yet, so `take` works off one input at a time.

One event can have parts on both sides. `Workspace::take_in` gives the state its part first, then runs the old handler with what `route` says is `Left` of it, and carries out the state's effects last, but for what a change of the rows opens or leaves, as said above. Rows, a config and providers are too large to have twice, so the state has them alone and the old handler reads them there. `CommandFailed` has parts on both sides: the state ends the wait for the answer and what the action had ended can be undone again, and the window says why where the user acted.

`Workspace::show` runs where an update of the window ends: whenever the window is to be drawn again, and after each batch of events. No change has to call it.

`Door` enters the workspace through its window, so the window is under update while an event is taken in. Updating it by its handle then fails without a word, and `cx.defer` is the way.

## Where the pieces live

| Layer | Crate | Responsibility |
| --- | --- | --- |
| Core | `tern-core` | Identities, revisions, memoized values and requests |
| Foundation | `tern-ui` | `Sends<T>`, which lets any view send a request |
| Feature | Logic crates such as `tern-git` | Feature decisions and the type of value a view draws |
| Feature | View crates such as `tern-git-view` | Draw the value and send actions through `Asks` |
| App | `tern-state` in `crates/state` | `State`, `Input`, `apply`, `Open`, `Shown` and `Wakes`. No GPUI, async code or view dependencies |
| App | `tern` | `Desk`, `Stage`, `route`, `Door` and the window frame |

`tern-state` belongs to the App layer because it knows every feature. A feature never depends on the window. The [crate rules](crates.md) also apply during the move.

## Group fields by lifetime

`State` holds `window: ForWindow`, `servers: Servers<Server>` and `on_screen: Option<OnScreen>`. `Servers`, of `tern-connections`, keeps their order and which one the window works on, and says which is next once that one goes. Each group owns its fields privately in one file. Its constructor names every field. No group derives `Default`, so adding a field requires deciding how it starts.

| Group | Ends when | Examples |
| --- | --- | --- |
| `ForWindow` | The window closes | File saves, Claude accounts, language |
| `Server` | The server is removed | Threads, terminals, configuration |
| `Connected` | The connection drops | A question about spending usage |
| `OnScreen` | The window switches servers | Selected rows, archive, side chats, panels |
| `OnLink` | The window switches servers or the connection drops | Git reads |
| `OnThread`, `Draft` | The selection changes to another thread | Folds, visits, last command error |
| `OnStream` | The selection changes or the stream restarts | A stop in progress, answers given |
| `OnSection` | The settings section changes | Theme being edited, shortcut being recorded |
| `Panel` | Its thread disappears | Open files. A draft becoming a thread keeps its panel number |
| `Asked<T>` | An answer arrives or its owner goes away | A single pending request |

A switch replaces the whole group with `Some(OnScreen::new(id))`. That drops all of the previous server's selection and pending reads together. `ServerKey` identifies a server across pairings. A fresh `ServerId` identifies one following of it, which is one backend: pairing again makes another, and what the one before still sends is dropped. A connection that is lost and comes back by itself keeps its `ServerId`, and what ends with it is in `Connected`. A fresh `StreamId` tells a view when its stream starts over.

## Identities, derived values and work

- `Unique::fresh()` supplies a process-wide identity. Window IDs such as `ServerId`, `PlaceId` and `Slot` wrap one. Callers cannot construct one from a number.
- `Kept<T>::get` borrows the value. `change` assigns a fresh revision before lending it mutably. Replacing a value also gives it a distinct revision. Keep cells, atomics and anything else mutable through a shared reference out of it.
- Use `Memo<I, V>` for costly results such as sidebar rows and the model list. Its inputs are one `Kept` or nested pairs of them. `of` reuses the last result while all revisions match. The plain function in `Memo::new` cannot capture a local. It must also avoid reading globals.
- `Asked::new` returns the question to keep and the `Ticket` to send. Only the original question opens the resulting `Answer`, including an error. A late answer cannot satisfy a new request of the same type.
- `Ticket::read` and `Ticket::write` produce a `Job` that maps the answer to an input. Dropping the question cancels a read. A write runs to completion even if its owner leaves, so switching threads does not interrupt a file save. `Door` waits to deliver a result while the window is busy and stops when it closes.

## Views and the window

A view receives one complete value, including its language, before it draws for the first time. It names every field as it draws. Entity views receive their values when the queue empties. For parts of the frame it draws itself, `Desk` derives a value from `&State` as it draws.

A view's `Asks` exposes the actions it can send. `Sends<T>` wraps an action immediately and defers delivery until the sending update ends. For a click, `Input::At(PlaceId, Ask)` carries the place **last drawn**. If the window moves on before delivery, the state drops the click. An entity keeps its `Asks` until it is given others, so what they name, such as the place, is compared together with what it shows. Compared alone, a value that is the same at the next place would leave it asking for the one before. An edit that must survive a move, such as a typed title, names its target directly.

The old host callbacks have four roles.

| Role | How the view gets it |
| --- | --- |
| Actions and values, such as the sidebar footer, side chats and thread panel sections | A value and `Asks` |
| An immediate answer, such as the top bar's `may_close` | A callback from `Desk`. The buttons still send actions |
| A row in sight or a menu as it opens | A function that builds one row's value |
| A drag, popover or dialog, such as the thread panel's card | An entity or controller in `Stage` that sends its decisions through `Asks` |

The conversation, composer and settings sections follow the same rules. `Layers` keeps focus from returning to a page that has gone away. Preferences, the theme and app-wide UI settings remain globals. When a preference affects a decision, its change enters the queue as an input.

`Desk` holds `state`, `stage`, `open`, `shown`, `runs` (connections), `wake`, `place`, `asks`, `door` and the window's subscriptions. `Stage` groups the GPUI objects into `conversations`, `pages`, `pickers`, `panels`, `terminals`, `devices`, `chrome` and `modals`.

The window's presence, which each connection reports to its server, stays in `Stage`. It hears of every move of the pointer, and as an input each would draw the window again. Whether the window is active, which decides about alerts, is in the state.

## Checks and migration

The app is linted in its shipping configuration and with `--no-default-features`, which compiles the state as a private app module. The [second check](ci.md#the-apps-second-check) catches public methods nobody calls and inputs nobody sends.

`crates/app/clippy.toml` bans `Context::entity`, `Context::weak_entity`, `AnyWindowHandle::update` and `WindowHandle::update` to prevent a window update from re-entering itself. Code that has not moved yet says so with `#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]` at the top of its file. Once a file no longer calls them, the build fails until that line goes. A file with modules of its own besides its tests puts `#[expect]` on the statement instead, or on the function where a statement cannot take it, since the line at its top would let those modules off too. Code that runs outside every update gives that as the reason.

Name every case in `route` and `apply`. Take apart `Followed`, `Open`, `Shown`, `Wakes` and view values by name. Avoid `_ =>`, `..` and `field: _`. Explain intentional no-ops in a comment. The compiler catches a missing choice. Review and tests still check lifetimes, routing, ordering, hidden mutation, global reads and cycles between views.

Each step preserves visible behavior and adds each part of the flow with its first caller. Check for overlapping pull requests first and let them land. Move each field in full, removing it from `Workspace` or its `Server` in the same change. New window state goes straight to its lifetime group in `tern-state`. `scripts/old-state.txt` lists the fields still to move and [only shrinks](crates.md#the-windows-old-fields).

During the move, old code reads through `&State` and sends inputs for changes. It keeps no second copy. For a shared event, `State::apply` runs first, then the remaining handler in its original order. Tests move with their logic into plain state tests. Wiring tests stay in the app. Keep this page and the crate map current as each step lands.
