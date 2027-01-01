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

A thread opens with a recent snapshot and follows live updates. **Load earlier
messages** fetches a page while keeping the current reading position. Expand a
tool row to see its output. The reply composer queues follow-ups during a run.
Pending approvals show the request and its available decisions. The browser
renders Markdown without embedded HTML and only loads images from the
server’s asset route.

The client uses the browser's language and color scheme.

- **Colors** are the desktop's. `scripts/web-theme.py` writes
  `web/src/theme.css` from `crates/ui/themes/tern.json`, with a variable for
  each color, and [CI](ci.md#jobs) fails while the two differ. Nothing else names
  a color. The themes' red, orange, green and blue are too faint for small words
  in light, so a status has its color in its mark and its words in the color of
  text.
- **Icons** are Lucide's, as on the desktop, from `lucide-react`. tern's own mark
  is in `assets/icons/`.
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

## Addresses

Every screen has an address that opens it again, also in an installed client, and
Back and Forward go where the user was. `web/src/address.ts` reads and writes all
of them and nothing else does. It only turns an address into a screen and back.
Where the user is becomes the business of `tern-state` with
[#1901](https://github.com/terndotdev/tern/issues/1901).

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
`web/e2e/gallery/` is a page of every control for these tests. No release has it.

No browser in these tests has a phone's keyboard, so try a change to the composer,
the top bar or `useRoomOverKeyboard` in an iOS Simulator too, which opens a server on
this Mac at `http://localhost:<port>`. Press Cmd-K there if no keyboard comes up. In a
Safari tab and in the client installed on the Home Screen, upright and on its side, the
composer stays above the keyboard, the top bar stays in sight while there is room, and
all is as before once the keyboard is gone. Safari of each iOS version moves the page in
its own way, so try the oldest and the newest you have.

## Served by tern-server

Open the HTTP address printed by `tern-server --own` to load the web client.
The server also answers the existing WebSocket, auth and API routes on that
listener. The client files are public. Access to server data still requires
the existing session and scopes.

Linux packages put `web/dist/` beside `tern-server`. On macOS it is in
`tern.app/Contents/Resources/web/dist/`. A debug server can also use the
checkout's `web/dist/` after you run `npm ci` and `npm run build` in `web/`.
Start the server again after rebuilding the client. If the browser build is
absent, the listener's root shows a plain message.

The build also writes `web/dist/THIRD-PARTY-LICENSES.txt`: the name, version,
license and full license and notice texts of every npm package in the client's
files (`licenses` in `web/vite.config.ts`). It reads them from the modules the
build bundled, so a new dependency is listed by itself, and one without a license
text fails the build. Packaging copies the file to `licenses/WEB-CLIENT` in
`tern.app/Contents/Resources/` and to `/usr/share/licenses/tern-desktop/WEB-CLIENT`
on Linux. The server does not serve it.

The server loads the entry page, the hashed assets listed by the Vite manifest,
and an optional root service worker from the installation at startup. Asset
requests with missing files get a 404. Browser navigations that accept HTML
can load the same entry at an extensionless client route. The browser may
cache hashed files for a year. The entry page and service worker use
`Cache-Control: no-store`.

Scripts and styles use a same-origin Content Security Policy, and connections
use the browser's `'self'` matching for HTTP and same-origin WebSockets. Some
older browsers differ in how they apply `'self'` to WebSockets.
[Content Security Policy Level 3](https://www.w3.org/TR/CSP3/#match-url-to-source-expression)
· [MDN browser compatibility note](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Content-Security-Policy/connect-src)

## Install and use offline

On localhost or HTTPS, use the browser's install or Add to Home Screen command.
tern opens in a standalone window. Plain HTTP on a LAN still supports the
browser client. To install from another device, use an HTTPS address in front
of [the remote listener](server.md#the-remote-listener). Ways to reach it from
outside the local network are compared in [Remote access](remote-access.md).

Each build caches only its public, content-hashed scripts, styles and icons.
The starting page always comes from the server, so the next online launch
uses the new build after a server upgrade. If the server is unreachable,
a previously opened app shows a retry screen. Pairing, live threads and
attachments require the server. Signing out or session expiry clears tern's
shell cache across tabs. The cache stays empty until you pair again.

## What builds for a browser

[#1894](https://github.com/terndotdev/tern/issues/1894) wants the web client to
do what the desktop does by the same code. For that, `tern-state` and the crates
under it build for `wasm32-unknown-unknown`. One page uses that build, which no
release carries ([The boundary](#the-boundary)): `npm run build` leaves it out.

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

`tern-state` uses none of these. Its tests and those of `tern-web` pass in the
browser's build as they do natively, and [CI](ci.md#jobs) runs them there. To run them here, with
`wasm-bindgen` of the version in `Cargo.lock`:

```sh
rustup target add wasm32-unknown-unknown
export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER="node $PWD/scripts/wasm-test-runner.mjs"
WASM_BINDGEN=<path> cargo test -p tern-state -p tern-web --lib --target wasm32-unknown-unknown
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

- **What changed in the list.** `State::sidebar` says which rows there are. A row that
  only moved goes by the number of its old place.
- **The cards in sight that changed.** The page says which rows it shows, and
  `State::sidebar_card` says what each of these has. So what a change costs does not grow
  with the number of threads.
- **The calls to make to the server**, each with a number. Its answer comes back by that
  number, and the state takes it in. So the page knows no method by name.
- **When to look again**, for the times on screen and what waits.
- **The names of what the state asked for that the page does not do yet**, which it
  writes to the console. Nothing is dropped unseen. The page does what is asked once
  none is left.

Everything crosses as JSON text, which a browser reads and writes natively.
`scripts/protocol-ts.py` writes the types of the page's side
(`web/src/state/generated.ts`) from `crates/web/src/wire.rs`, as it does those of the
protocol. `tern-web` compiles without a browser too, where its tests run.

React keeps the rows and the cards, gives each the same object while nothing in it
changed, and draws those in sight. The words of the list are the desktop's, written again
in `web/src/state/words.ts` until their table is in a crate without GPUI.

### Run it

`scripts/build-web-state` builds the module. It needs `wasm-bindgen` of the version in
`Cargo.lock`, and makes a smaller one with Binaryen's `wasm-opt`.

```sh
rustup target add wasm32-unknown-unknown
WASM_BINDGEN=<path> WASM_OPT=<path> scripts/build-web-state
```

Then start a server and the client as in [Web client](../CONTRIBUTING.md#web-client),
connect, and open `/state.html` there. It lists the threads of that server as the
desktop's sidebar does with its default settings, folds, searches, pins and settles.
`npx vite build --mode state` builds the same page into `web/dist-state`.

### What the page may run

The policy of `tern-server` (`CSP` in `crates/server/src/own/web_client.rs`) lets no page
compile WebAssembly. Chrome and WebKit both refuse the module under it. A release with
the module needs `'wasm-unsafe-eval'` in `script-src`:

- **It allows** compiling WebAssembly from bytes the page holds. Those can only come from
  the server itself, as `connect-src` and `script-src` stay `'self'`.
- **It does not allow** `eval`, `new Function`, inline scripts or a script from
  elsewhere. Those need `'unsafe-eval'`, `'unsafe-inline'` or another source. A module can
  do nothing but what the page's own script hands it.

So someone who can already run a script in the page gains no reach. The server does not
say it yet, as nothing it serves needs it.
