# Web client

[Run the client locally](../CONTRIBUTING.md#web-client) with Vite or open the
address of a server that ships the built client. Generate a one-time code with
`tern-server auth pairing create --base-dir <server base folder> --access reply`.
Enter that code in the browser, or add `--base-url <server HTTP address>` to
generate a link that pairs on opening. The client clears the pairing code from
the URL and saves a session for that browser origin. It requests
`orchestration:read` and `orchestration:operate`. Without `--access reply` the
code grants the first alone, and the session opens threads but cannot reply or
respond to approvals. To do so, sign out and pair again with a code that grants
both. An expired or revoked session also needs a fresh pairing code.

Signing out forgets the session in the browser at once, and asks the server to
end it too. If the server cannot be reached, the session lasts there until it
expires or is [revoked on the computer](server.md#paired-devices). Pairing
again while signed in ends the session it replaces in the same way.

The client checks the server's protocol version and fetches a fresh RPC
ticket each time it opens a WebSocket. It subscribes to the server's shell for
a snapshot and live changes. After a disconnect it retries with backoff and
loads a fresh snapshot. When the page becomes visible or the network returns,
it retries at once, or checks within 5 seconds that an open connection still
answers (15 while the first snapshot loads). Vite proxies the descriptor,
pairing, RPC ticket and WebSocket routes to the local development server, along
with history and assets.

On a window of 1,024 px or more the client is laid out as the desktop is, with
the thread list beside the conversation. Under 640 px it shows one of the two at
a time, and in between the list opens over the conversation. Text that the user
made larger in the browser moves these limits with it. The button at the top left
opens the application menu, as on Linux and Windows, since a browser has no menu
bar for tern.

The thread list is the desktop's, by the same rules and with the same words: the threads at
work on top, the pinned ones, the groups of the projects, and the snoozed and the settled
ones under them. Search finds threads by their titles and their messages. Which groups are
folded is kept in the browser. Opening a thread marks it as seen on the server, if the
session may operate.

A thread opens with a recent snapshot and follows live updates. **Load earlier
messages** fetches a page while keeping the current reading position. Expand a
tool row to see its output. The reply composer queues follow-ups during a run.
Pending approvals show the request and its available decisions. The browser
renders Markdown without embedded HTML and only loads images from the
server’s asset route.

The client uses the browser's language and color scheme.

- **Colors** are the desktop's, by the desktop's names ([Styles](#styles)). Nothing
  else names a color. The words of a thread's status, those that say what went wrong and
  the letters of a project's badge have the desktop's colors too, though in light most are
  fainter than WCAG asks of small text. They have a `data-faint` attribute, by which the
  tests in a browser leave out that one rule for them alone.
- **Icons** are Lucide's, as on the desktop, from `lucide-react`. tern's own mark
  is in `assets/icons/`, and those of the agents are the desktop's files in
  `crates/providers-view/assets/providers/`.
- **Controls** are in `web/src/controls/`, each once, with the sizes and states of
  [the UI rules](ui.md#look). Menus, dialogs, popovers, tooltips, tabs and toasts
  get their keyboard, focus and screen reader behavior from
  [Base UI](https://base-ui.com), which has no look of its own and works under
  the content security policy below. Of the libraries compared for #1910, Radix
  and React Aria add inline styles that the policy refuses.

The [protocol generator](ci.md#typescript-protocol-types) owns
`web/src/protocol/generated.ts`. TypeScript checks it together with the client.
Biome skips it so formatting cannot change the generator's output.
Vite writes production files to `web/dist/`.

## Styles

[Tailwind CSS v4](https://tailwindcss.com/docs) makes the client's stylesheet from the
classes in `web/src/`, while Vite builds. What comes out is one static file in
`web/dist/assets/`, so the content security policy below stays as it is and no style is
inline. It needs Safari 16.4, Chrome 111 or Firefox 128.

- **`web/src/theme.css`** has the colors. `scripts/web-theme.py` writes it from
  `crates/ui/themes/tern.json` as `@theme` tokens, and [CI](ci.md#jobs) fails while the two
  differ. A color of the desktop is a class by its own name: `sidebar.accent.background` is
  `bg-sidebar-accent`, `ring` is `border-ring`, and `muted.foreground` is
  `text-muted-foreground`. The 16 colors of a terminal are `terminal-red` and the like, those
  of code are `syntax-keyword` and the like, and those of the editor start with `editor`.
  Each holds its light and its dark color. Tailwind's own palette
  is taken out, so `bg-red-500` gives nothing.
- **`web/src/styles.css`** has the rest that all screens share: the sizes of
  [the UI rules](ui.md#look), the variants, such as `phone:` and `touch:`, and the looks of
  plain elements and of Markdown. One step of Tailwind's spacing is 4 px here, so `p-2` is
  8 px as on the desktop, also where the user made text larger. What has to grow with the
  text says so in `rem`. `hover:` applies only where a pointer can hover, since Safari goes
  on hovering where a finger was.
- **Everything else is classes beside the markup.** Add no stylesheet for a screen.

`npm run lint` holds the class lists to one form. Biome puts them in Tailwind's own order
(`useTailwindSortedClasses`, formerly `useSortedClasses`), and refuses a class
that is there twice, two that set the same, longer forms of a shorter class, and a name put
together from pieces, which Tailwind would not find. `npx biome check --write --unsafe`
sorts them. It looks in `className` and in `cx()`, so **write a class list nowhere else**: one in
a constant or an argument goes through `cx()` of `web/src/controls/classes.ts`.

**Do not repeat a list of classes.** What a second place needs is a control in
`web/src/controls/`: a button, a field, a row to pick, what lies over the page, tabs, a
toast. A screen puts controls together and adds classes for where things are. A control's
looks are its props, such as `look="primary"`, and a `className` it takes only places it,
since of two classes that set the same the order in the stylesheet decides and not the order
in the list. A new control goes into `web/e2e/gallery/` too, where the tests find it.

**Keep `web/src/` small and flat for now.** What a screen knows is moving into `tern-state`
([#1584](https://github.com/terndotdev/tern/issues/1584),
[#1585](https://github.com/terndotdev/tern/issues/1585)), and the screens move onto it with
[#1901](https://github.com/terndotdev/tern/issues/1901). Folders by feature come after that,
once it shows what is left on this side.

### A screen from the desktop

The desktop is the measure for a screen that the web client takes over. Before the pull request
is ready:

1. Read the GPUI code of the screen, its `-view` crate and what of it `crates/ui` draws, for its
   sizes, colors and states. Do not work from a picture alone.
2. Take a screenshot of the screen in the real desktop app, in light and in dark, with made-up
   data as [Git](git.md#screenshots) says.
3. Take the same screen of the web client with the same data, at the same window size and
   scale, in light and in dark.
4. Put the two side by side and go through them: spacing, type, colors, icons, and what shows
   while something is selected, empty, loading or failed. Fix what differs, or say in the
   pull request why a browser or a narrow window needs it. Both pictures go into the pull
   request in one table.

A change that only moves styles around is compared with the client before it in the same way.

## Addresses

Every screen has an address that opens it again, also in an installed client, and
Back and Forward go where the user was. `web/src/address.ts` reads and writes all
of them and nothing else does. It only turns an address into a screen and back.
Where the user is, `tern-state` says. `useSameThread` in `web/src/app.tsx` keeps the two at
one thread: the state goes where the address leads, and the address follows where the state
goes by itself.

| Address | Screen | From |
| --- | --- | --- |
| `/` | The list | now |
| `/threads/<id>` | A thread | now |
| `/new` | A new thread | [#1902](https://github.com/terndotdev/tern/issues/1902) |
| `/pull-requests`, `/issues`, `/workflows`, `/automations`, `/usage` | The pages of those names | [#1905](https://github.com/terndotdev/tern/issues/1905) |
| `/settings`, `/settings/<section>` | The settings | [#1906](https://github.com/terndotdev/tern/issues/1906) |

- **An address is letters, digits, `-` and `_`**, since `tern-server` and the
  service worker answer no other with the client. A thread's id can hold more, such
  as the colons in `mcp:launch:…`, so each other byte is written as `_` and two hex
  digits: `/threads/mcp_3Alaunch_3A…`.
- **A menu or a dialog has no address**, and Back does not close one.
- **An address nobody knows** shows the list, and so does what is left of a pairing
  link once its code is taken out. A thread that is gone says so.

## Tests

Each thing is tested once, where it shows best:

- **Logic, with Vitest** (`npm test`): what the client decides without a browser,
  such as when to connect again or what an address means. These tests are beside
  their code in `web/src/`.
- **What a user does, with Playwright** (`npm run test:browser`): pairing, opening a
  thread by its address, answering, replying, a lost connection, going back on a
  phone, and the keyboard alone. These are in `web/e2e/` and run in Chromium and
  WebKit on the files a release ships, under the policy `tern-server` sends. A page
  that asks for something the policy refuses fails its test.

`web/e2e/fake.ts` stands in for the server with frames recorded from a real one
(`crates/protocol/tests/fixtures`). [axe](https://github.com/dequelabs/axe-core)
checks each screen for WCAG A and AA at 1440, 820 and 390 px in light and dark.
Two things are left out, each with its reason beside it: the hidden buttons with
which Base UI keeps the focus in a dialog in Safari, and the themes' red button.
`web/e2e/gallery/` has a page of every control and those of [a terminal](#terminal),
[an editor and a diff](#editor-and-diff) and [a device](#devices) for these tests. No release has
them.

No browser in these tests has a phone's keyboard, so try a change to the composer,
the top bar or `useRoomOverKeyboard` in an iOS Simulator too, which opens a server on
this Mac at `http://localhost:<port>`. Press Cmd-K there if no keyboard comes up. In a
Safari tab and in the client installed on the Home Screen, upright and on its side, the
composer stays above the keyboard, the top bar stays in sight while there is room, and
all is as before once the keyboard is gone. Safari of each iOS version moves the page in
its own way, so try the oldest and the newest you have.

## Terminal

`web/src/terminal/` shows a shell of the server. No screen has it yet: the right panel of
[#1904](https://github.com/terndotdev/tern/issues/1904) puts it on one, and hands it a `Session`
(`session.ts`) that follows the shell's stream. `web/e2e/gallery/terminal.html` has it with a
made-up shell.

**The emulator** is [xterm.js](https://xtermjs.org) with its `fit` addon, both under the MIT
license. The desktop's, `alacritty_terminal`, does not build for a browser. These were compared
at the end of 2026, each size in gzip:

| | Size | Under the policy | On a phone | Else |
| --- | --- | --- | --- | --- |
| `@xterm/xterm` 6.0.0 | 86 KB | Its styles are refused, and go in by another way from `policy.ts` | It knows no finger, and gets Korean from iOS wrong. `touch.ts` and `typing.ts` do both | The one VS Code uses, and so the most tried |
| `@wterm/dom` 0.6.2 | 97 KB with its module | Each colored run has a `style` attribute in its markup, so it would take a changed copy | The best: the page's own scrolling and selection, and it knows the keyboards | From April 2026, with a parser of its own |
| `ghostty-web` 0.4.0 | 184 KB with its module | It loads its module from a `data:` address, which the policy refuses | It draws on a canvas, where a finger and a screen reader find no text | Ghostty's own parser |
| A fork of `alacritty_terminal` | not built | Nothing to refuse | All of the drawing, keys and scrolling would be tern's to write | The desktop's own, and a fork to keep up |

The WebGL addon of xterm.js draws faster, but takes another 36 KB, and a browser gives a page
only a few such canvases and may take them back. The elements of the page that xterm.js draws
with by itself do for what a person reads.

- **It comes when a terminal shows.** `terminal.tsx` has the component and the row of keys, and
  loads `emulator.ts` with xterm.js by `import()`. Import nothing else from that file but types.
  A client that keeps its files for offline use gets it too, after the page is there.
- **The policy stays as it is.** What xterm.js writes as `<style>` and as `style` attributes goes
  through the CSSOM instead, which the policy leaves to scripts. `policy.ts` reaches into parts
  of xterm.js that are not its public interface for that, so **its version is exact**. After an
  update, `npm run test:browser` says whether all of it still holds.
- **Colors** are the desktop's ([Terminal](ui.md#terminal)), and change with the system's.
  Text is as large as code is, in rows of 1.25 times that.
- **Keys** go to the shell as on the desktop, but for those the browser keeps, such as Ctrl
  and -, which zooms. Tab goes too, so Shift+F6 leaves the terminal for a keyboard, which its
  name says to a screen reader. A selection is copied by the browser's own command. Where that
  is Ctrl+C, the shell gets it.
- **On a phone** a row above the keyboard has Esc, Tab, Ctrl and the arrows, which go on while
  they are held. Ctrl holds for the next key. On a Korean keyboard it counts the letter that is
  on the same key, so Ctrl and ㅊ stop a program.
- **Korean on iOS** comes as a syllable taken away and a longer one put there, without the events
  of an input method, and Android rewrites whole words. `typing.ts` sends the shell the
  Backspaces and the letters that make the same of its line. After a key of the row it gives the
  field the focus anew, as iOS goes on with its last syllable otherwise.

Text cannot be selected with a finger yet, nor searched, and links are not opened. That comes
with the panel.

To try a change to `typing.ts` or `touch.ts` on a phone, run
`npx vite build -c e2e/gallery/vite.config.ts` and `PORT=4320 node e2e/server.ts` in `web/`, and
open `http://localhost:4320/gallery/terminal.html` in an iOS Simulator.

## Editor and diff

`web/src/editor/` has two parts for the right panel of
[#1904](https://github.com/terndotdev/tern/issues/1904): `Editor` shows the code of a file, which
the user can edit, and `Diff` what changed in one. No screen has them yet. The panel hands the
first a `FileText` (`file-text.ts`) that follows the file, and the second the lines that
`tern_git::diff` read. When to save, what a file that changed on disk replaces and which language
a file's name means stay the shared code's to say. `web/e2e/gallery/editor.html` and `diff.html`
have them with made-up files.

**Each comes when one shows.** `editor.tsx` and `diff.tsx` load the rest by `import()`, and the
editor then gets the parser of the file's language by itself. Import nothing else from
`code-editor.ts` and `diff-table.tsx` but types. A client that keeps its files for offline use gets
them all, after the page is there.

### The editor

It is [CodeMirror](https://codemirror.net) 6, under the MIT license. These were compared at the
start of 2027, each size in gzip, and each tried on a page with the policy of `tern-server` in
Chromium and WebKit:

| | Size | Under the policy | On a phone, with an input method, and read out | Else |
| --- | --- | --- | --- | --- |
| CodeMirror 6, `@codemirror/view` 6.44.5 | 100 KB, and 1 to 58 KB for a language | One `<style>` is refused, and goes in by another way from `policy.ts` | The page's own text, selection and caret. Another's change leaves a syllable alone | Draws only the lines in sight |
| `monaco-editor` 0.58.0 | 718 KB without a language | 8 styles refused, among them those of where its lines are | Made for a mouse, and its authors name no phone as supported | The one of VS Code |
| `ace-builds` 1.45.2 | 127 KB without a language | Nothing refused, with an option for it | Types into a hidden field, so a phone does not select the text itself | Draws only the lines in sight |
| `prism-code-editor` 5.4.1 | 9 KB with a language | Nothing refused | A plain field under the colors, which is the best for typing. Its text can only be set as a whole, which ends a syllable | Keeps every line on the page: 3,000 elements for 200 lines |
| tern's own, of a field and `tern-state`'s colors | not built | Nothing to refuse | As the one above | Undo, indenting and long files would be tern's to write |

- **The policy stays as it is.** CodeMirror writes its styles with `style-mod`, which has a way
  through the CSSOM, though only for a shadow root. `policy.ts` has it take that way for the page.
  It reaches past the public interface for that, so **every version is exact**. After an update,
  `npm run test:browser` says whether it still holds.
- **What another writes** goes in as the least that differs, so the caret, the place and the
  user's own undo stay. The desktop lets the undo go, as there it would bring all of the old text
  back. If the change is in the line where the user is composing a word, it waits for the word. Who
  reads the text meanwhile gets it with the change, so that saving does not write the old one over
  it. iOS does not tell when a Korean syllable is being composed, and takes such a change without
  losing it.
- **Line ends** are written back as they were, also where a file mixes them. A new line gets the
  one that most lines have, and so does one that undo brings back.
- **Tab** indents by what the file does, where the desktop always takes two spaces. Escape and
  then Tab leave the editor, as its name says to a screen reader.
- **A file that is only read** has no caret, and no keyboard comes up on a phone. The arrows
  scroll it.
- **Colors** are the desktop's. What counts as a type or a property can differ, as the parsers
  do, and plain names have the text's color. In dark, comments and punctuation are fainter than
  WCAG asks, and in light the line numbers are, on the desktop as here. Only the themes can change
  that, so the tests leave out these three.
- **On iOS** Enter comes later after a Korean syllable than CodeMirror waits for it, and made two
  lines. `late-keys.ts` has it count once.

Find, the minimap and going to a line come with the panel. The browser's own find sees only the
lines in sight.

### The diff

It is tern's own, a table of 2 KB with `react-virtuoso`, which the client has already. The server
gives a patch and not the two files, and the desktop draws one in a plain color:

| | Size | Under the policy | Else |
| --- | --- | --- | --- |
| tern's own | 2 KB | Nothing to refuse | Draws only the lines in sight of a long one |
| `@codemirror/merge` 6.13.0 | 85 KB, most of which the editor has too | As the editor | Needs both files whole, which the client does not get |
| `@pierre/diffs` 1.7.3, which T3 Code has | 258 KB at first | 31 styles refused | Colors the code |
| `react-diff-view` 3.3.3 | 18 KB without React | Nothing refused | Keeps every line on the page, and reads patches by rules of its own |
| `diff2html` 3.8.34 | 17 KB | Nothing refused | Makes HTML as text, with every line |

- **One column or two.** Where it has 64rem or more, the file before and after are beside each
  other. In less room one line is under the other, as on the desktop. Lines wrap in two columns and
  on a phone, and scroll sideways otherwise. The first line in sight stays as the one turns into
  the other.
- **Up to 1,000 rows** all are on the page, so the browser finds and selects in the whole diff. Of a
  longer one only those in sight are, and a selection ends with them.
- **A screen reader** finds a table with the number of all its rows, and hears "Added" or
  "Removed" with a line.
- **A selection** takes the code alone, without numbers and signs, and in two columns only the
  side where it began.
- **Colors** are the desktop's, but for the numbers of added and removed lines. Those have the
  text's color, since the desktop's has too little contrast there.

### On a phone

To try a change to either on a phone, open `http://localhost:4320/gallery/editor.html` or
`diff.html` in an iOS Simulator, served as the [terminal](#terminal)'s page is. Type Korean, take a
syllable apart with Backspace, and press Enter right after one.

## Devices

`web/src/devices/` has `DeviceScreen`, which shows the screen of a simulator or an emulator and
takes the user's input on it. No screen has it yet: the right panel of
[#1904](https://github.com/terndotdev/tern/issues/1904) puts it on one, with the rail, the tools and
the device's frame around it. `web/e2e/gallery/device.html` has it with a made-up device, whose
video the page writes itself (`h264.ts` there).

`device-screen.tsx` loads the rest by `import()` once a screen shows, which is 4 KB in gzip. With it
wired in for a try, the client's main script grew by 2 KB, half of that words. It brings no package.

### What it is handed

Every rule that the desktop has for a device is in `tern-devices`, and none is written here again.
So the component gets what those rules made, and `tern-web` is to hand it over in this form:

| Prop | What it is | From |
| --- | --- | --- |
| `feed` (`feed.ts`) | The video as pieces: a description, a keyframe or a frame between two of them, as bytes and not as JSON | `AvccDemuxer` for a simulator and `AnnexbFeed` for an emulator. `DecodeGate` says which descriptions and frames go on. Each `follow` starts with new ones of both, as its picture has no description yet |
| `feed.restart()` | The picture lost its place and needs a description and a keyframe | For a simulator the stream is opened anew. An emulator is sent `android_keyframe_request`, again each second until a keyframe is there, as on the desktop. `AnnexbFeed::restart` and a new `DecodeGate` let the description through again |
| `degrees` | How far the frames are turned | `Turns::rotation` of the feed that shows, as the hub's report can be of the other screen right after a fold. Those of an emulator come upright |
| `size`, `corners` | The shape before the first frame, and how round it is | `ScreenConfig`, and `ScreenShape::corners` or the radius of `shape_profile` |
| `input` (`input.ts`) | What takes a finger, a key, text and a paste. Left out while the device takes none | For a simulator `touch_message`, `key_messages` and `paste_message`. For an emulator `android_touch_message`, `input::key`, and `input::text` for text and for a paste |
| `lost` | The connection is gone for now | The state of the stream |

- **A finger** comes as a place on the picture as it shows, with the degrees that go with it.
  `frame_point` turns it to the frame. A `cancel`, such as of a finger that the system took away, is
  for the device an end.
- **Input that the device does not take** is for the shared code to hold back: a touch while
  `ScreenConfig::takes_touches` says no, and keys while `keyboard_unavailable` is set, for which `key`
  answers `false`.
- **The language of iOS.** The desktop sets it to that of the Mac, as iOS makes the text of the keys
  (`simulator_typing.rs`). A page is not told what the user types in. So `key` also gets what the
  keyboard typed, such as ㅎ, and the shared code is to tell Korean from English by that.
- **A device that folds** has a feed for each screen. Another `feed` is another picture, so the one
  of the screen before does not stay.
- **`AvccChunk::Seed` and `End`** are no pieces. The desktop leaves out the first too, and the second
  means that nothing comes any more.

### The video

It is decoded by [WebCodecs](https://developer.mozilla.org/en-US/docs/Web/API/WebCodecs_API), which
is in the browser, and drawn on a canvas. The other ways, at the start of 2027:

| | Size in gzip | Works over plain HTTP | Under the policy | Else |
| --- | --- | --- | --- | --- |
| WebCodecs | none | No | Nothing to refuse | Gives single frames, so late ones can go |
| A `<video>` fed with MP4 (`jmuxer` 2.1.4, MIT) | 13 KB | Yes | Its `blob:` address is refused, as no source of media is allowed | Made to play on and not to be current |
| A decoder in WebAssembly (`tinyh264` 0.0.7, Apache-2.0) | 65 KB | Yes | Allowed | Decodes the baseline profile alone, and a simulator sends the high one. Last changed in 2022 |
| The hub's MJPEG in an `<img>` | none | Yes | Allowed | Simulators alone, each frame whole, and nothing tells when one came |

**Where it works.** A browser gives WebCodecs only to a page from HTTPS or from `localhost`
([the specification](https://www.w3.org/TR/webcodecs/) has `SecureContext` on `VideoDecoder`), and
need not decode H.264 with it:

| Browser | On a computer | On a phone | Why not |
| --- | --- | --- | --- |
| Chrome and Edge | from 94 | from 94 | |
| Other builds of Chromium | some | some | H.264 comes [with Chrome alone](https://www.chromium.org/audio-video/) |
| Safari | from 16.4 | from 16.4, with every browser of iOS | |
| Firefox | from 130 | no, only in Nightly | It takes H.264 [from the system](https://developer.mozilla.org/en-US/docs/Web/Media/Guides/Formats/Video_codecs#avc_h.264), which on Linux may have none. On Android [it is off](https://github.com/mozilla-firefox/firefox/blob/main/modules/libpref/init/StaticPrefList.yaml) (`dom.media.webcodecs.enabled`) |
| Any, over plain HTTP | no | no | The page is not secure |

The versions are those of
[MDN](https://developer.mozilla.org/en-US/docs/Web/API/VideoDecoder#browser_compatibility).

**What the user sees** in place of the picture:

| When | What it says |
| --- | --- |
| Before the first frame | The screen is black with a spinner, as on the desktop |
| The connection is gone (`lost`) | The last picture, and under it that tern connects again and that input is paused |
| The video lost its place for over a second | The same, but that no new picture comes |
| The page came over plain HTTP | To open tern at an HTTPS address |
| The browser has no `VideoDecoder` | To update it or take another |
| It has one, but not for this video | To take another |
| Its decoder failed three times with hardly a picture in between | That it could not be shown, and a button that tries again |

- **Late frames go.** Of the decoded ones only the newest is drawn. Where more than 30 wait for the
  decoder, all of them go and the picture asks for a keyframe, and a keyframe takes the place of
  more than 4 that wait (`pace.ts`). A frame builds on the one before it, so they cannot go singly.
- **After an error** of the decoder it goes on from the next keyframe, which it asks for, since those
  of an idle simulator can be minutes apart. Nothing that comes before that is decoded.
- **A page out of sight** follows no video and has no decoder, as the desktop takes none for a screen
  that is not drawn, and browsers may take a decoder away there. The last picture stays, and the
  feed is followed anew once the page is back.
- **Decoders keep frames back** where a video of the high profile does not say that they come in the
  order they show (`max_num_reorder_frames` in H.264). Safari does, and Chrome may where the
  computer's own decoder does the work. A simulator's video says so. Whether every emulator's does is
  to be looked at with the panel, as an idle one would show an old picture otherwise.

### Input

- **One finger.** The desktop sends one, and `tern-devices` has a message for one alone. So a second
  finger does nothing and the first goes on. A wheel does nothing either, as on the desktop.
- **A drag** goes on beside the picture, where it stays at the edge. A picture that turns, changes
  its shape, stops or goes away lifts the finger, since a device holds one that nobody lifts.
- **Keys for a simulator** go by the desktop's names (`keys.ts`), as iOS makes the text of them. So
  the picture is no field, in which an input method would take them. On a Korean keyboard a key
  is the letter at its place. A sign that no US keyboard has, such as é or €, is not typed.
- **Keys for an emulator** go to a field that nobody sees. What an input method made goes as text
  once it is done, and keys that type nothing as keys. Such a key and a tap on the picture end the
  word in the field.
- **Shortcuts** stay the browser's: with Command on a Mac, with Control elsewhere. A paste goes to
  the device as text.
- **Tab is the device's,** so Shift+F6 leaves it, as it does a terminal. Its name says so to a screen
  reader.
- **On a phone** no keyboard comes up. The user types on the device's own, by tapping it on the
  picture. The rail is to have the switch for that of a simulator, as on the desktop.

The tests in a browser need one that decodes H.264. Playwright's Chromium is Chrome's own build and
does. A WebKit that does not leaves out the tests that need a picture, and says so.

To try a change on a phone, open `http://localhost:4320/gallery/device.html` in an iOS Simulator,
served as the [terminal](#terminal)'s page is. The line under the buttons says what the device
heard.

## Served by tern-server

Open the HTTP address printed by `tern-server --own` to load the web client.
The server also answers the existing WebSocket, auth and API routes on that
listener. The client files are public. Access to server data still requires
the existing session and scopes.

Linux packages and the Windows installer put `web/dist/` beside `tern-server`,
which on Windows is `%LOCALAPPDATA%\Programs\tern\web\dist`. On macOS it is in
`tern.app/Contents/Resources/web/dist/`. A debug server can also use the
checkout's `web/dist/` after you run `npm ci` and `npm run build` in `web/`.
Start the server again after rebuilding the client. If the browser build is
absent, the listener's root shows a plain message.

The build also writes `web/dist/THIRD-PARTY-LICENSES.txt`: the name, version,
license and full license and notice texts of every npm package in the client's
files (`licenses` in `web/vite.config.ts`). It reads them from the modules the
build bundled and the `@import`s of its stylesheets, so a new dependency is listed by itself, and one without a license
text fails the build. Packaging copies the file to `licenses/WEB-CLIENT` in
`tern.app/Contents/Resources/`, to `/usr/share/licenses/tern-desktop/WEB-CLIENT`
on Linux and to `licenses\WEB-CLIENT.txt` beside the programs on Windows. The
server does not serve it.

The server loads the entry page, the hashed assets listed by the Vite manifest,
and an optional root service worker from the installation at startup. Asset
requests with missing files get a 404. Browser navigations that accept HTML
can load the same entry at an extensionless client route. The browser may
cache hashed files for a year. The entry page and service worker use
`Cache-Control: no-store`. A build that names a kind of file the server does not
know is refused whole, and the log names that file.

Scripts and styles use a same-origin Content Security Policy, and connections
use the browser's `'self'` matching for HTTP and same-origin WebSockets. Some
older browsers differ in how they apply `'self'` to WebSockets.
[Content Security Policy Level 3](https://www.w3.org/TR/CSP3/#match-url-to-source-expression)
· [MDN browser compatibility note](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Content-Security-Policy/connect-src)

## What goes compressed

On a slow line the client waits mostly for data, so the server sends what is large
compressed (`crates/server/src/own/compression.rs`).

**Files.** `scripts/compress-web.mjs`, which `scripts/bundle-web.sh` runs, puts each
script, style, SVG and module beside itself in Brotli and in gzip, at the best level. The
server sends the first of these that the request's `Accept-Encoding` takes, else the file
as it is, with `Vary: Accept-Encoding`. Both are needed, since browsers take Brotli only
over HTTPS. The client's files go from 640 KB to 202 KB with gzip and 173 KB with Brotli,
and the packages grow by that. `npm run build` alone compresses nothing, and the server
then sends its files as they are. A request for a range gets the whole file.

**Large answers.** A snapshot of the list or of a thread, a whole item of a thread and the
found threads go in gzip when they are 16 KB or more:

- **On the socket** the client asks by `compression=gzip` in its address. Such an answer
  then comes as a binary message: the text message it stands for, in gzip. The client
  unpacks it with the browser's `DecompressionStream`, and what came after it waits for that.
  A browser without one does not ask. A client that does not ask gets text alone, as the
  desktop app does, and a server that does not know this ignores the question. So every
  version of the one works with every version of the other.
- **Over HTTP** an older page of a thread has `Content-Encoding: gzip` when the request
  takes it. The desktop app's library asks for that and unpacks it by itself.

These ways were compared for #1900:

| | The snapshot on the socket | For it | Against it |
| --- | --- | --- | --- |
| One message in gzip | as now, smaller | Only what is large pays. 20 lines in the client. Each answer is compressed by itself | The client unpacks it itself |
| `permessage-deflate`, which browsers offer on every socket | as now, smaller | Nothing to do in the client | `tungstenite` has none and refuses its frames, so tern would need its own reader and writer of frames. Browsers then compress all they send too, which the server has to unpack within limits |
| The snapshot by HTTP with `Content-Encoding`, the changes after it on the socket | gone | The browser unpacks it as it comes | A second route with its own sign-in check, one more round trip, and the gap between the two to close, for each kind of snapshot |

**What compressing can give away.** How long a compressed text is tells something of what
it holds, to whoever sees the encrypted line and can put a text of their own beside a secret.
So each answer is compressed by itself, with nothing of another request in it, and only
answers made of threads and projects are. Tokens, pairing, signed addresses, settings and
terminals go as they are.

A risk is left that was not there before. One thread can hold both a secret that a tool
printed and a page or an issue that someone else wrote. Who watches the line while that thread
is opened again and again, and can change their text each time, could test guesses of the secret
by the length of the answers. tern takes it, as all of this has to come together, and since
`permessage-deflate` and the snapshot by HTTP have it too. The way to have none of it is
to compress no thread.

**What it costs the server.** gzip at level 4, on a Mac with Apple silicon, away from the
threads that answer other requests:

| | As it is | gzip | Time |
| --- | --- | --- | --- |
| The list of 1,000 threads, with messages of random words | 2.2 MB | 377 KB | 14 ms |
| The same of a server filled with copies of five recorded threads | 1.7 MB | 55 KB | 2 ms |
| A whole thread of 200 turns | 7.2 MB | 239 KB | 11 ms |

Level 1 takes 5 ms for the first and gives 526 KB. Level 6 takes 19 ms for 370 KB. While
three snapshots were asked for again and again on one socket, another call on it was
answered after 0.3 ms in the median, compressed or not. The longest waits were 12 and 38 ms
with compression and 18 and 31 ms without, in two runs each.

## Install and use offline

On localhost or HTTPS, use the browser's install or Add to Home Screen command.
tern opens in a standalone window. Plain HTTP on a LAN still supports the
browser client. To install from another device, use an HTTPS address in front
of [the remote listener](server.md#the-remote-listener). Ways to reach it from
outside the local network are compared in [Remote access](remote-access.md).

Each build caches only its public, content-hashed scripts, styles, icons and module. What
draws [Mermaid diagrams](#mermaid-diagrams) is left out (`web/vite.config.ts`), as it loads with
the first diagram and would hold up the first opening for all.
The starting page always comes from the server, so the next online launch
uses the new build after a server upgrade. If the server is unreachable,
a previously opened app shows a retry screen. Pairing, live threads and
attachments require the server. Signing out or session expiry clears tern's
shell cache across tabs. The cache stays empty until you pair again.

## What builds for a browser

[#1894](https://github.com/terndotdev/tern/issues/1894) wants the web client to
do what the desktop does by the same code. For that, `tern-state` and the crates
under it build for `wasm32-unknown-unknown`, and the client runs on that build
([The boundary](#the-boundary)).
`tern-listings`, the rules of the Pull Requests and Issues pages, builds for it
too, ahead of the pages that will use it
([#1905](https://github.com/terndotdev/tern/issues/1905)), and so does `tern-mermaid`, as
[a module of its own](#mermaid-diagrams).

What a browser cannot run is left out of it by
`#[cfg(not(target_family = "wasm"))]`, with the crates only that needs, so no
rule stands in by an empty one:

- the connection and the programs of `tern-core` (`connection`, `transport`,
  `cli`), and all of `tern-backend`. A page has its own WebSocket.
- what sends the calls of `tern-scheduled` to a server. What is to be asked, and
  what its answer means, is there.
- starting and pairing with a server, Node and the saved servers
  (`tern-connections`)
- the emulated terminal and its streams (`tern-terminal`), the streams of
  devices (`tern-devices`), and the local `git` (`tern-git`)
- the web view of the browser preview with what it opens, and the file its
  profiles are kept in (`tern-preview`)
- the folders of the Claude accounts, the sign-in of `agy` and the check of a
  local ACP agent's path (`tern-providers`), and how much tern itself uses
  (`tern-thread-panel`)

`tern-state` uses none of these. Its tests and those of `tern-web`, `tern-mermaid`,
`tern-listings`, `tern-scheduled` and `tern-usage` pass in the browser's build as
they do natively, and [CI](ci.md#jobs) runs them there. Only the tests of
`tern-scheduled` that play a server on a real socket stay native. To run them
here, with `wasm-bindgen` of the version in `Cargo.lock`:

```sh
rustup target add wasm32-unknown-unknown
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER="node $PWD/scripts/wasm-test-runner.mjs"
WASM_BINDGEN=<path> cargo test -p tern-state -p tern-web -p tern-mermaid -p tern-listings \
  -p tern-scheduled -p tern-usage --lib --target wasm32-unknown-unknown
```

`std::time::Instant::now()` panics in a browser, so the shared crates take
`tern_core::Instant`. It is the standard library's on every other system and
[`web-time`](https://docs.rs/web-time)'s there. Code that hands a
`std::time::Instant` to those crates builds natively and fails in CI, as the two
types differ there. The time zone and random ids come from the browser by
features of `jiff` and `uuid` that `tern-core` turns on.

## The boundary

`tern-web` (`crates/web`) keeps the `State` of `tern-state` for a page, as the
desktop's workspace does for its window. Every call hands in one thing that happened,
with both clocks, and gives a `Turn`:

- **The form that pairs, the connection, and which thread is on screen** with what the top
  bar says of it, each where it changed.
- **What changed in the list.** `State::sidebar` says which rows there are. A row that
  only moved goes by the number of its old place.
- **The cards in sight that changed.** The page says which rows it shows, and
  `State::sidebar_card` says what each of these has. So what a change costs does not grow
  with the number of threads.
- **The conversation of the thread on screen**: what stands in its place while it is empty,
  whether it has earlier rows, and the rows that changed. `tern_conversation::reading` says
  which rows there are, for the desktop as well. What a step has to show crosses only while
  it is open.
- **The calls to make to the server**, each with a number. Its answer comes back by that
  number, and the state takes it in. So the page knows no method by name. What to follow comes
  the same way, each item and the end go back by the number, and a connection that comes back is
  asked for all of it anew. A page of earlier rows comes over HTTP and not by a call.
- **When to look again**, for the times on screen and what waits.
- **The names of what the state asked for that the page does not do yet**, which it
  writes to the console. Nothing is dropped unseen. The page does what is asked once
  none is left.

Everything crosses as JSON text, which a browser reads and writes natively.
`scripts/protocol-ts.py` writes the types of the page's side
(`web/src/state/generated.ts`) from `crates/web/src/wire.rs`, as it does those of the
protocol. `tern-web` compiles without a browser too, where its tests run.

React keeps the rows and the cards, gives each the same object while nothing in it
changed, and draws those in sight.

- **Which input an event of the server becomes** is `route` of `tern-state`, for the desktop
  as well, so a new event is answered once.
- **A page is on no computer of tern's.** `Launch::computer` is `None`, so no server counts as
  on it, not even one at a loopback address, and there are no Claude accounts.
- **Times of day** go by the browser's time zone, whose offset the module asks for at each time
  it writes. So it goes without the table of all time zones, which is 93 KB (gzip).
- **Words** of the sidebar are in `tern_sidebar::text` ([Text](l10n.md)). What a row says
  comes worded with the row, and the few words that stand by themselves as `Words`. What only
  the web client says, such as how to install it, is in `web/src/status.ts`, the words of
  a terminal are in `web/src/terminal/text.ts`, those of the editor and of a diff in
  `web/src/editor/text.ts`, and those of a device's screen in `web/src/devices/text.ts`.

### When the module panics

A panic ends in a trap, and the state that broke takes nothing any more. `Desk` in
`web/src/state/desk.ts` then makes another in the same module. It tells that one where the
user was, what they searched for and which shelves are open, and follows the server anew. The
page shows what it had until the threads are there, so nothing that was typed is lost and the
user sees nothing of it. The browser's console has the panic.

Only when the next state breaks too, or within a minute, does the connection line say so,
with a button that tries again. A search that broke the state is left out of the next one.
What the module only cannot read, such as an item of a newer server, it skips, as the desktop
does.

### What a session may ask

A page pairs for `orchestration:read` and `orchestration:operate`. Opening a thread has the
state ask for these, which a session that only reads may all have: the thread itself, a step
in full, a running command's output, the branch of a folder, how short the computer runs, and a
new reading of the usage limits. It may not stream how a provider's sign-in stands
(`followSetup`), which takes `providers:manage`. The page shows nothing of that yet, so it does
not ask ([#1906](https://github.com/terndotdev/tern/issues/1906)).

The screen of the conversation does not draw these rows yet. It follows its thread by itself,
so `web/src/session.ts` leaves that one stream out until it does.

### Build it

`scripts/build-web-state` builds the module into `web/src/state/pkg`, which Git ignores. Vite
takes it from there, so run it once before the client, and again after a change to `tern-web`
or a crate under it.

- It adds the `wasm32-unknown-unknown` target to Rust.
- `scripts/fetch-web-tools.sh` gets `wasm-bindgen` and Binaryen's `wasm-opt` into the target
  folder, in one version for Linux, macOS and Git Bash on Windows, checked by their SHA-256.
  `WASM_BINDGEN` and `WASM_OPT` name others.

### In a package

`scripts/bundle-web.sh` builds the module and then the client with it, for the packages of
every system. The module adds 2 min 52 s to a build on a Mac with Apple silicon that had built
none of it, almost all of it in Rust. With `TERN_WEB_MODULE=built` it takes the module that is
in `web/src/state/pkg`. [CI](ci.md#jobs) builds that once for all its jobs.
`node scripts/smoke-server.mjs … --check-web` checks that the packaged server serves the
module, and that it compiles.

### What the page may run

The policy of `tern-server` (`CSP` in `crates/server/src/own/web_client.rs`) has
`'wasm-unsafe-eval'` in `script-src`, as Chrome and WebKit both refuse to compile a module
without it:

- **It allows** compiling WebAssembly from bytes the page holds. Those can only come from
  the server itself, as `connect-src` and `script-src` stay `'self'`.
- **It does not allow** `eval`, `new Function`, inline scripts or a script from
  elsewhere. Those need `'unsafe-eval'`, `'unsafe-inline'` or another source. A module can
  do nothing but what the page's own script hands it.

So someone who can already run a script in the page gains no reach.

### Measuring

`web/measure-state.ts` serves a page that measures itself and prints what it found.
Behind it is a made-up server with 1,000 threads, each about 2 KB as a real one, with
messages of words in no order, which compress less well than sentences do. It plays a slow line
(1.6 Mbit/s with 150 ms, what developer tools call slow 4G) where a step asks for it: `slow`
with all compressed as `tern-server` does over plain HTTP, and `plain` with nothing
compressed. With the module built ([Build it](#build-it)):

```sh
cd web && npx vite build --mode state && node measure-state.ts
```

Open the address it prints. Steps are chosen with `?steps=`, such as
`?steps=follow30` for 30 minutes of following with five changes a second. To
measure a phone, add `--host` with the computer's address on the local network, and
stop it right after. `?steps=engine` tells whether the browser compiles the module
or only interprets it. Measure while nothing else builds.

Give it a certificate for that address with `--cert` and `--key` when the phone is
an iPhone. Safari runs a page it got over plain HTTP in its Enhanced Security, with
its compilers for JavaScript and WebAssembly off or held back, unless the address is
the computer's own
([`EnhancedSecurityTracking.cpp`](https://github.com/WebKit/WebKit/blob/main/Source/WebKit/UIProcess/EnhancedSecurityTracking.cpp)).
Until [a change of December 2026](https://github.com/WebKit/WebKit/commit/49933984b91ea9c3c959b92a5baef796b1bbbe3e)
all of them were off. What is measured that way says nothing of the same page over
HTTPS.

An iOS Simulator shows whether the page works in a phone's Safari. It runs at the speed
of the Mac, so its times say nothing of a phone.

### What it costs

Measured on 2027-01-02 on a Mac with Apple silicon, in Chromium 161 and Playwright's
WebKit 27.2, both without a window. Firefox did not start that way and is not measured,
nor is an Android phone. An iPhone was measured a day before, with the version that
worked out every row and card anew for each input and a module of 598 KB
([On an iPhone](#on-an-iphone)).

**Until the first list shows**, with an empty cache and 1,000 threads. Their snapshot is
2.1 MB, and 0.4 MB in gzip.

| | Chromium | WebKit |
| --- | --- | --- |
| No limit to the line | 0.2 s, the first time 0.5 s | 0.1 s, the first time 0.4 s |
| Slow 4G, files and snapshot in gzip, as `tern-server` sends them | 7.3 s, of which the module 4.2 s | 7.3 s, of which the module 4.1 s |
| Slow 4G with nothing compressed, as before #1900 | 24 s, of which the module 10.3 s | the same |

**Today's client**, which has no module, on the same line with `tern-server` itself and a
database of 1,000 threads:

| | Chromium | WebKit |
| --- | --- | --- |
| 1.20261231.1, which compresses nothing | 17.4 s | 20.0 s |
| With #1900 | 3.0 s | 5.4 s |

That database is made of copies of a few recorded threads, whose list compresses to 55 KB.
As long a list of other words takes about 1.6 s more. Chromium took the files in Brotli, as
it does on this computer, and WebKit in gzip. WebKit loads the script twice on a first
opening, with either version.

**One input**, with what crosses both ways, and 50 rows in sight or near it:

| | Chromium | WebKit |
| --- | --- | --- |
| A snapshot of 1,000 threads | 10 to 11 ms | 5 ms |
| A change to one thread, 286 rows listed | 0.6 to 0.9 ms | 0.6 to 0.8 ms |
| The same with the settled ones open, 1,021 rows | 0.6 to 1.1 ms | 0.6 to 0.9 ms |
| A second passes, or an input that changes nothing | 0.1 ms | 0.1 ms |
| 50 other rows come in sight | 0.2 to 0.3 ms | 0.1 to 0.2 ms |
| Until a change is drawn, in the median | the next frame (17 ms) | the next frame (17 ms) |

**One input of a conversation**, measured on 2027-01-03 in Node 26 on the same Mac, without what
draws it. The last answer grows, and the other rows stay:

| | The first time | Each change, in the median |
| --- | --- | --- |
| 200 items | 11 ms | 0.5 ms |
| 1,000 items | 6 ms | 0.7 ms |
| 3,000 items | 13 ms | 2.1 ms |

The first of them has the module still being compiled. A browser and a phone are measured with
the screen.

The number of threads no longer matters: with every row and card worked out anew, a
change took 2.8 to 5.2 ms in Chromium and 2.7 to 2.9 ms in WebKit with 1,021 rows.

**Memory.** Over 30 minutes and 9,000 changes the module stayed at 9.8 MB in both browsers,
and the scripts of the page in Chromium at 10 to 11 MB, which it gives only roughly.
6 MB of the module's is the room for the text of the snapshot, which it keeps for the next
one. WebKit does not say what scripts hold. The page was never held up for more than
16 ms.

### The module's size

| | As it is | gzip | Brotli |
| --- | --- | --- | --- |
| The module, small before fast (`opt-level = "s"`), which the script builds | 1.97 MB | 765 KB | 570 KB |
| The same later that day, with #1951 to #1979 | 2.01 MB | 789 KB | 581 KB |
| With the web client on it (#1901) | 2.04 MB | 802 KB | 590 KB |
| With the conversation (#1901) | 3.21 MB | 1,240 KB | 889 KB |
| For the least size (`"z"`), before the conversation | 1.68 MB | 657 KB | |
| The module a day before, without the steps of #1567 from #1576 to #1583 | 1.58 MB | 598 KB | 446 KB |
| The scripts of this page, for comparison | 306 KB | 97 KB | |

**Its limit is 1,300 KB with gzip.** `scripts/check-web-module.mjs` holds it, and CI fails
over it ([CI](ci.md#jobs)). When what makes the module larger is worth it, raise the limit in
the same pull request.

**Why it grew by 167 KB (gzip).** Those steps and #1581 moved rules from the window into
`tern-state`, and a page gets all of them, also those it has no screen for yet. Almost all
of the growth is such code. Reading and writing JSON and the libraries stayed as they
were. Before `wasm-opt`, by function:

| | Before | Now |
| --- | --- | --- |
| tern's own rules | 595 KB | 969 KB |
| of these, workflow runs and scheduled tasks | none | 111 KB |
| writing, sending and answering | none | 102 KB |
| the state itself, `tern-state` | 169 KB | 214 KB |
| the sidebar | 109 KB | 149 KB |
| devices, browser tabs, panels, side chats and subagents | 54 KB | 92 KB |
| Reading and writing JSON (`serde`) | 553 KB | 579 KB |
| Libraries, with Rust's own | 306 KB | 308 KB |
| Texts and tables | 291 KB | 297 KB |

**Why the conversation added 431 KB (gzip),** about 2 s of slow 4G on a first opening. Most of it
reads what a server sends of a thread, whose items are of many kinds, and works out its rows. What
reads Markdown is 119 KB of it. The names of an answer's links go by that, as on the desktop.

**It will grow on.** The settings (#1585) are to come, and nobody has tried them. Mermaid
diagrams would have added over 1 MB more, and are [a module of their own](#mermaid-diagrams) for
that.

**What can make it smaller**, none of it done here:

- **`opt-level = "z"`** takes off 108 KB (gzip), half a second of slow 4G. It makes a change about
  a third slower, which is 0.3 ms more on the Mac.
- **Brotli** in place of gzip takes off 208 KB, about 1 s. `tern-server` sends it to who
  takes it, which over plain HTTP nobody does.
- **Reading streams without a detour.** An item of the thread list names its kind in a
  field beside its content, so `serde` first reads it into a value of its own and then from
  that. The code for the second way is about 200 KB before `wasm-opt`. Reading the kind
  first and then the text would spare most of it and some time with each snapshot. This is
  an estimate.

### Mermaid diagrams

What draws them, `tern-mermaid` (`crates/mermaid`), takes a text and the theme's colors and
gives an SVG, and keeps nothing. So it is a module beside `tern-web`, which loads with the
first diagram. `tern-state` and the crates under it do not use it, so `tern-web` holds none of
it. Which code of a message is a diagram they do say (`tern_conversation::mermaid`).

`scripts/build-web-mermaid` builds it into `web/src/mermaid/pkg`, with the programs that
[`build-web-state`](#build-it) takes. `drawDiagram` in `web/src/mermaid/draw.ts` is the page's end
of it. No screen calls it yet, so no build of the client holds the module. The conversation
([#1903](https://github.com/terndotdev/tern/issues/1903)) will, and `scripts/bundle-web.sh` has
to build the module from then on.

**It runs in a worker**, which starts with the first diagram, for three reasons:

- **Time.** A flowchart of 500 steps in a row takes 0.7 s, one of 2,000 tangled lines 37 s, and
  one whose group has a line to itself never ends. In the page each would stop the tab. After
  10 s the page drops the worker and shows the diagram as its code.
- **Failures.** The renderer panics on some diagrams, such as a Gantt chart whose task takes a
  trillion days. The desktop catches that. A browser's build cannot, and its module is of no
  use after one. The page drops the worker, and the next diagram starts another.
- **Loading.** The page is not held up while the browser compiles the module.

| | As it is | gzip | Brotli |
| --- | --- | --- | --- |
| Small before fast (`opt-level = "s"`), which the script builds | 3.88 MB | 1,119 KB | 766 KB |
| For the least size (`"z"`) | 3.01 MB | 908 KB | 652 KB |
| `tern-web` of the same day, for comparison | 2.05 MB | 797 KB | 594 KB |

On slow 4G its 1.1 MB take about 6 s, in which the rest of the client works. `"z"` would take
off one second, and draws a large flowchart 40 to 60% slower. Diagrams of the size in these docs take
1 to 8 ms with either, and the first one 20 to 60 ms, on a Mac with Apple silicon in Node.
**Its limit is 1,200 KB with gzip**, which `scripts/check-mermaid-module.mjs` holds in CI. The
same script draws with the module as built.

**What differs from the desktop.** The renderer names a commit without an `id` by the system's
clock, which Rust has none of in a browser. There `tern-mermaid` writes such names into the
source first (`commits.rs`), so they look the same but stay the same each time.

**What showing one still needs.** The SVG can hold what anyone wrote, so it is to be shown as a
picture and not put into the page. The policy's `img-src 'self'` refuses a picture made from a
text in the page (`blob:`), so the change that shows diagrams has to allow that or find another
way.

### On an iPhone

An iPhone 16 Pro with Safari 27.3.1, on 2027-01-01, with the version before this one:

- **A change** took 0.8 ms with 286 rows and 1.8 ms with 1,021, over HTTPS, and showed in
  the next frame. The snapshot took 9 ms.
- **Over plain HTTP** it was 40 to 50 times slower: 32 and 87 ms, drawn after 33 and 93 ms,
  and 116 ms for the snapshot, as Safari holds its compilers back there
  ([Measuring](#measuring)). The limit holds for scripts too, so for today's client, where
  nobody measured what it costs.
- **The first list** showed after 0.4 s, the first time after 0.6 s.

This version is not measured on a phone yet. In Safari of an iOS 27.3 simulator it lists,
opens, searches and measures without an error.

### What the list does not have yet

| What | Where the desktop has it | Comes with |
| --- | --- | --- |
| The menu of a row, and picking several | `menus::ThreadEntry` of `tern-sidebar` and what the app makes of each. `tern-web` takes pinning and settling already | [#1902](https://github.com/terndotdev/tern/issues/1902) |
| The user's grouping, order and card layout | the preferences. The page has the defaults | [#1902](https://github.com/terndotdev/tern/issues/1902) |
| The dot of an alert that the user has not seen | `Input::Unseen`, which goes by what was notified | [#1906](https://github.com/terndotdev/tern/issues/1906) |
| The mark of a thread that weighs on the computer | `pressure` of `tern_sidebar::shown`. The state has what the server says of it, and a card has no place for it | the rest of [#1901](https://github.com/terndotdev/tern/issues/1901) |

### The decision

**The maintainer decided to go on (2027-01-01).** #1895 asked for a module that loads in
an acceptable time on a phone over a slow network, and a change drawn within a frame.

- **A change** took the phone 1 to 2 ms and showed in the next frame, over HTTPS.
- **Loading** added 3.2 s to the first opening on slow 4G then, and adds 4.1 s now. Later
  openings can take the module from the cache, as they do today's scripts, until a new
  version comes. The snapshot was the larger wait then, and today's client had that too.

It stands on these, which come with or before the next step:

1. **HTTPS for an iPhone.** Plain HTTP works but is slow there.
   [Remote access](remote-access.md) is the way to it, and today's client says so.
2. **Compressed files**, which `tern-server` sends since #1900, with the snapshot
   ([What goes compressed](#what-goes-compressed)). It serves `.wasm` and allows it
   ([What the page may run](#what-the-page-may-run)).
3. **A limit to the module's size**, which CI holds ([The module's size](#the-modules-size)).

The alternative is to write the rules again in TypeScript. On 2027-01-01 that was about
55,000 lines of Rust without their tests, and the 41,000 lines of tests that hold them in
place. The two would be kept the same by tests that run both against the same recorded
inputs, which find a difference after it was written, for each change, for as long as both
exist.
