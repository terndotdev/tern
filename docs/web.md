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

A thread opens with a recent snapshot and follows live updates. **Load earlier
messages** fetches a page while keeping the current reading position. Expand a
tool row to see its output. The reply composer queues follow-ups during a run.
Pending approvals show the request and its available decisions. The browser
renders Markdown without embedded HTML and only loads images from the
server’s asset route.

The shell uses the browser's language and color scheme. Its icons come from
`assets/icons/` and its colors follow the desktop palettes in
`crates/ui/themes/tern.json`.

`web/src/controls/` has the controls that the coming screens are made of, each
once, with the sizes and states of [the UI rules](ui.md#look). Their colors are
the desktop's: `scripts/web-theme.py` writes `web/src/theme.css` from
`crates/ui/themes/tern.json`, with a variable for each color, and
[CI](ci.md#jobs) fails while the two differ. Their icons are Lucide's, as on the
desktop, from `lucide-react`. Menus, dialogs, popovers, tooltips, tabs and toasts
get their keyboard, focus and screen reader behavior from
[Base UI](https://base-ui.com), which has no look of its own and works under the
content security policy below. Of the libraries compared for #1910, Radix and
React Aria add inline styles that the policy refuses.

The [protocol generator](ci.md#typescript-protocol-types) owns
`web/src/protocol/generated.ts`. TypeScript checks it together with the client.
Biome skips it so formatting cannot change the generator's output.
Vite writes production files to `web/dist/`.

## Tests

Each thing is tested once, where it shows best:

- **Logic, with Vitest** (`npm test`): what the client decides without a browser,
  such as when to connect again. These tests are beside their code in `web/src/`.
- **What a user does, with Playwright** (`npm run test:browser`): pairing, opening a
  thread, answering, replying, a lost connection, and going back on a phone. These
  are in `web/e2e/` and run in Chromium and WebKit on the files a release ships,
  under the policy `tern-server` sends. A page that asks for something the policy
  refuses fails its test.

`web/e2e/fake.ts` stands in for the server with frames recorded from a real one
(`crates/protocol/tests/fixtures`). `web/e2e/gallery/` is a page of every control,
which [axe](https://github.com/dequelabs/axe-core) checks for WCAG A and AA in light
and dark. No release has it. Two things are left out, each with its reason beside
it: the hidden buttons with which Base UI keeps the focus in a dialog in Safari, and
the themes' red button.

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
