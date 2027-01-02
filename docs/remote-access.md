# Remote access

How a phone, or another computer, reaches the user's `tern-server` from outside the local network: the routes compared, what has to be proven first, and what would rule each of them out (#1675, part of #1168). It is a design to decide from. The first two stages of the plan have passed: a page joined a tailnet by itself and carried tern, on test servers and then on Tailscale's own network. In the third, the helper that tern would start on the computer did what it has to on all three systems, against test servers. That helper is in the repository now (`tailnet/`) and in every package of tern (#1955), and nothing starts it yet. It has a [direction](#the-direction-funnel-to-add-a-device-then-the-tailnet) to prove first, no route is decided to ship, and the settings and screens below do not exist yet.

Every claim is one of three, apart from what the maintainer **decided**, which [the next section](#where-things-stand) lists:

- **Confirmed.** Read in tern's code on `main` at `c37ce5457`, or in an official page or source, which is linked, or shown by [the first](#the-first-proof-the-page-as-a-device), [the second](#the-second-proof-tailscales-own-network) or [the third proof](#the-third-proof-the-shared-go-base), on the terms they name. Tailscale's source is read at v1.106.8, and every page on 2026-12-28 or 29, or for the third proof on 2027-01-01.
- **Hypothesis.** Likely, but nothing may rest on it until a test shows it.
- **Proposal.** What this page suggests. Nobody has agreed to it yet.

## Where things stand

**Decided by the maintainer:**

- tern runs no relay, tunnel broker or account system. A route that needs one is not built. An outside service with the user's own account is fine.
- The Rust server stays on the user's computer and is the only place that authorizes a client.
- On the desktop the user installs tern and nothing else. macOS, Linux and Windows count alike, and none goes first.
- On a phone, at least one route needs only the PWA.
- Only the remote listener (`--listen-remote`) is ever put behind a route. The administration listener (`--listen`) never is.

**Decided by the maintainer on 2026-12-29:**

- **The direction:** Funnel opens only while a device is being added, to hand over the PWA. The PWA then moves to the tailnet and Funnel closes. This says what to prove first, not what ships: it has to pass [every stage](#proving-it).
- A public address may ship, off by default, and only after a device can be revoked.
- Someone who uses tern for work may need a paid Tailscale plan. tern says so before they sign in.
- The tailnet through the Tailscale app stays a baseline to measure against, not a mode of tern's.
- A choice to keep the computer awake while remote access is on, off by default.
- If the browser client comes in before [the library it needs fixed](#the-page-that-hung-after-a-lock) has a release with the fix, it uses a fork in the `terndotdev` organization, as tern does for `gpui-kit`.

**Decided by the maintainer on 2027-01-01:**

- The Go helper comes in, as [the build that opens no port](#a-build-that-opens-no-port), and its memory stays under 100 MB.

**Not decided:** whether any route ships, the direction included, and whether the PWA may come from an outside host. [The questions](#questions-for-the-maintainer) say when each is settled.

### What the phone requirement changes in #1168

#1168 has two modes: tailnet only, the default, and a public address as an extra.

- **Tailnet only** needs the Tailscale app on the phone, so it cannot be the route a phone relies on. It is the baseline the other two are measured against.
- **The public address** was the extra. It is the only route to a phone that Tailscale's released software covers as it is. The direction needs it too, for the minutes it takes to add a device.
- **A third route** joins them: the PWA itself becomes a device of the tailnet, so nothing is public.
- #1168 says macOS and Linux first. All three systems ship in every release now ([Releases](release.md#platform-contract)), so each stage below covers all three.

## The three routes

```mermaid
flowchart LR
    subgraph phone["Phone"]
        pwa["tern PWA"]
        app["Tailscale app"]
        wasm["WASM client in the PWA"]
    end
    subgraph outside["Tailscale's network"]
        funnel["Funnel relay"]
        derp["Direct, or DERP relay"]
        derponly["DERP relay"]
    end
    subgraph computer["User's computer"]
        helper["Go helper (tsnet), ends TLS"]
        remote["tern-server, --listen-remote"]
        local["tern-server, --listen"]
        desktop["tern app and agents"]
    end
    pwa -->|"Route 1: Tailnet"| app --> derp --> helper
    pwa -->|"Route 2: Funnel"| funnel --> helper
    pwa -->|"Route 3: Tailnet from the PWA"| wasm --> derponly --> helper
    helper -->|loopback| remote
    desktop -->|loopback| local
```

| | 1. Tailnet (baseline) | 2. Funnel | 3. Tailnet from the PWA |
| --- | --- | --- | --- |
| Installed on the phone | PWA and the Tailscale app | PWA | PWA |
| Signs in to Tailscale on the phone | Yes | No | Yes, in the page |
| Who can reach the address | Devices of the user's tailnet | Anyone | Devices of the user's tailnet |
| What guards the server | The tailnet, then tern's pairing | tern's pairing alone | The tailnet, then tern's pairing |
| Path | [Direct if it can, else a relay][connection-types] | Always a Funnel relay | Always a DERP relay |
| Where the PWA comes from | The server | The server | The server, over Funnel, in the direction |
| New in the web client | Nothing | Nothing | A transport of its own |
| Another computer with tern (hypothesis) | Needs the helper to dial out as well | Nothing more, `wss://` works since #1470 | As route 1 |
| Meets the phone requirement | No | If proven | If proven |

On the desktop there is one helper with two ways to connect, tailnet and Funnel. Routes 1 and 3 are the same there and differ only on the phone. What the table says of routes 2 and 3 is taken apart below, claim by claim.

### Funnel

- **Confirmed** ([Funnel][funnel], last validated by Tailscale on 2026-01-20):
	- It is in beta and available on every plan.
	- It listens on ports 443, 8443 and 10000 only, over TLS only, under a `ts.net` name only.
	- Its bandwidth is limited, the limit cannot be configured, and the page gives no number.
	- It needs MagicDNS, HTTPS certificates and a `funnel` attribute in the tailnet's policy.
	- A new name can take up to 10 minutes to appear in public DNS.
	- The relay passes TLS through and cannot read it. TLS ends on the user's computer.
- **Confirmed** ([pricing][pricing]): the free Personal plan is for non-commercial use only. Someone who uses tern for paid work would need a paid Tailscale plan, for all three routes. tern says so before they sign in (decided).
- **Confirmed, as open reports that nobody here has reproduced:** a public path stuck at 20 to 40 KB/s while the private one was fast ([#22486][ts-22486]), and a public name that some DNS servers answered as missing ([#20892][ts-20892]).
- **Hypothesis:** the user can approve HTTPS and Funnel on a page tern opens, without the CLI. `tsnet` refuses to listen until both are on ([`NodeCanFunnel`][src-can-funnel]), and [`QueryFeature`][src-query-feature] returns the page to visit. Only an owner, admin or network admin of the tailnet can change its policy.

### Tailnet from the PWA

Tailscale publishes its client as WebAssembly, [`@tailscale/connect`][npm-connect]. Its own [SSH console][ssh-console] runs that way in a browser.

- **Confirmed: it cannot carry tern's connection as it is.** A page gets `run`, `login`, `logout`, `ssh` and `fetch(url)` ([source][src-wasm]). `fetch` is a GET without headers that returns text only. There is no WebSocket, no POST and no way to open a connection. The latest package on npm, 1.107.198 of 2026-12-11, has the same five.
- **Confirmed: every byte goes through a relay.** A browser has no UDP sockets, so the client sends [all peer traffic over DERP][src-no-udp].
- **Confirmed: it joins as an ephemeral node** ([source][src-ephemeral]). Tailscale removes such a node [30 to 60 minutes after its last activity][ephemeral], so a phone put away for an evening is no longer in the tailnet.
- **Confirmed: it uploads its log to Tailscale**, and the package has no switch for it ([source][src-wasm-log]).
- **Confirmed: it is large.** `main.wasm` is 28.6 MB, 7.1 MB with gzip.
- **Confirmed: tern's page policy blocks it** (`CSP` in `crates/server/src/own/web_client.rs`). `script-src` has the [`'wasm-unsafe-eval'`][csp] it needs since #1900, but `connect-src`, today the page's own server alone, needs the [control server][src-control] and the DERP relays. The second proof ran under a policy that named the control server and the 93 public relays one by one, and nothing was refused. **Proposal:** `https://*.tailscale.com wss://*.tailscale.com`, which covers every relay in the client's built-in list and outlives a change to it. A tailnet with relays of its own does not work then, and tern says so.
- **Confirmed: a build of tern's own carries it.** It needs one function that opens a connection, and changes to the browser wrapper alone ([the first proof](#the-first-proof-the-page-as-a-device)). That is a second Go program to maintain, inside the web client.
- **Confirmed: it runs in a Safari tab on an iPhone 16 Pro** for half an hour with a long thread, without being reloaded for its memory.
- **Confirmed: a person joins by signing in to Tailscale**, without an auth key, though the package's own types ask for one. tern's build joins as an ordinary device, so it stays in the tailnet while the phone is away.
- **Confirmed: as released, it can hang the page after the phone was locked.** A library below it is at fault, and [one line fixes it](#the-page-that-hung-after-a-lock).
- **Hypothesis:** it runs in Chrome on Android. Only Chromium on a Mac was tried.

#### The first proof: the page as a device

Run on 2026-12-29 (#1680) without a Tailscale account: the control server and relay of Tailscale's own tests, a helper on `tsnet`, `tern-server` at `c9e3929fc` with `--listen-remote` on scratch data, and a page with the web client's own connection, list and thread code (`web/src/rpc.ts`, `web/src/shell.ts`, `web/src/thread.ts`). Tailscale's source is v1.106.8, built with Go 1.27.5.

| To show | Result | What showed it |
| --- | --- | --- |
| It builds | **Yes** | 20 lines added and 54 removed in `wasm_js.go`, and a new file of 90 lines. No change to Tailscale's network code. 29.1 MB, 6.7 MB with gzip |
| A page joins, and is the same device after a reload | **Yes** | The same key and address, and no second sign-in |
| It carries tern | **Yes** | TLS to the helper inside the page, a code for a session, a ticket, `/ws`, the list of threads, a thread of 600 rows (5.4 MB at once, and page by page), and a new title that the list and the database then had |
| It runs on a phone | **Yes** | Safari on an iPhone 16 Pro (iOS 27.3.1) for 10 and for 30 minutes, loading that thread again every 13 seconds. No reload but the one the page asked for. WASM's own memory stayed at 24 MB in the longer run. The whole page's was not measured. Before it: headless Chromium 161 and WebKit 27.2 on a Mac, and Safari in the iOS 27.2 Simulator |

What it taught, all **confirmed**:

- One function, `dial`, is enough. HTTP and the WebSocket ran over it in about 200 lines of the page's own, and the web client's code took that socket in place of the browser's.
- The page has to bring the certificate authorities it trusts, since [Go has none in a browser][go-wasm-roots].
- Tailscale's wrapper [never releases][src-wasm-promise] the function it makes for each call, so its memory grows with every read. The build releases it since the 30 minutes. In the 10 minutes before, WASM reached 29 MB.
- Once, in the Simulator, the first connection after joining took over 5 seconds instead of under one. The cause is not known.

**True only for the test**, so not evidence: the relay had no TLS, the page came over plain HTTP into a browser tab and not into an installed app, the certificate was of an authority made for the test, and the sign-in page approved whoever opened it. For reference only, over the local network: the 5.4 MB took the iPhone 8 seconds and a browser on the Mac 1, and a small call took 10 ms.

#### The second proof: Tailscale's own network

Run on 2026-12-29 (#1685) with the same page, server and versions, and Tailscale's own control server and relays in place of the test ones. The maintainer signed in two test devices, one for the helper on a Mac and one for the page in a Safari tab on an iPhone 16 Pro (iOS 27.3.1). `tern-server` ran on scratch data and listened on loopback alone.

| To show | Result | What showed it |
| --- | --- | --- |
| Tailscale accepts the page | **Yes** | The control server and the relays answer a page from any address (`access-control-allow-origin: *`), and the page joined from one that is not theirs |
| A person signs in | **Yes** | The same steps on each device: open the link, sign in, press `Connect`, and on the phone go back to the page. No auth key. The phone was in the tailnet about 40 seconds after the page opened, sign-in included |
| It carries tern | **Yes** | Pairing, the list of threads, the thread of 600 rows, and a new title that the list then had, on Wi-Fi and on mobile data. Every byte went through a relay, almost always the one in Tokyo |
| It comes back after the phone was locked | **Only with a fix** | As released, 0 of 3 times. With the fix, 4 of 4 |
| It stays the same device | **Yes** | After 4 hours 46 minutes with the phone put away, and each of the 7 times the page was opened again. No second sign-in |

**First readings**, from one phone, one home and one mobile carrier. They are not the runs that [What to measure](#what-to-measure) asks for:

| | Wi-Fi (3 runs) | Mobile data (1 run) |
| --- | --- | --- |
| A small call on an open socket, median | 90 to 98 ms | 131 ms |
| A new connection with TLS and one request, median | 342 to 386 ms | 540 ms |
| Opening a thread at its recent part, 283 KB | 0.8 to 1.8 s | 1.5 to 2.3 s |
| The same thread whole, 5.4 MB | 9.6 to 10.7 s | 9.0 s |

| Coming back | Until tern answered again |
| --- | --- |
| From Wi-Fi to mobile data, twice | 2.6 s, on the same socket |
| From mobile data to Wi-Fi | 1.1 s, on the same socket |
| After 5, 24 and 286 minutes away, on Wi-Fi, with the fix | 6.5, 1.5 and 6.4 s |
| After 5 minutes locked, on mobile data, with the fix | 9.1 s |
| The page opened again, 7 times | 7.8 to 9.9 s, of which 5.5 to 6.8 s to join |
| The helper stopped and started | The helper joined again in 2.8 s without a sign-in, and the page followed by itself |

What it taught, all **confirmed**:

- The page reaches the computer by its name in the tailnet as well as by its address.
- Both devices got a key that is good for 180 days, Tailscale's default, so tern's own session of 30 days ends first.
- **Opening the page again is close to its limit.** [The limit](#what-to-measure) for the first connection is 10 seconds. The test page also makes a few calls that tern would not, and it loaded its WASM from the local network each time.
- With two settings, `envknob.SetNoLogsNoSupport()` and `TS_DISABLE_PORTMAPPER`, the helper uploads no log and asks the router for no open port. None of its connections sampled before and after the test went to the log server. The page asked for nothing outside its policy, which left that server out.

##### The page that hung after a lock

**Confirmed.** With the client as released, the page stopped answering on return in two of three tries. Reloading did nothing, and the tab had to be closed. In the other try the maintainer found Safari closed on return. Whether that has the same cause is not known.

- **The cause** is in [`coder/websocket`][coder-ws], the library Tailscale's client uses for WebSockets in a browser, and not in Tailscale's code, iOS or tern's. While one part of the client closes a connection and waits for the browser to say it is closed, the handler for an error waits for that part. The browser says nothing more until the handler returns, so both wait forever. A phone that slept gets there easily, since the connection died while the page could not be told.
- **What showed it:** a trace the hung iPhone left behind, whose calls match that handler, and a page with that library alone, which hangs in WebKit 27.2 on a Mac every time. Chromium 161 does not hang there. The newest release, v1.8.17, hangs as v1.8.15 does, which Tailscale v1.106.8 uses.
- **The fix** is one line: the handler closes the connection from a goroutine of its own. With it that page does not hang, and the iPhone came back 4 of 4 times, once of them on mobile data. It is reported as [coder/websocket#629][coder-ws-629]. Until a release has a fix, tern's build of the client has to carry this one. **Decided:** it comes from a fork in the `terndotdev` organization, pinned with a `replace` line in the client's `go.mod`. The fork is made when the client comes into the repository, not before, and goes once a release has the fix.

**Proposal: the client runs in a worker, not in the page.** This hang took the whole tab with it. A page can end a worker that stopped answering and start another, which costs about as much as opening the page again. Nobody has tried it yet. A worker cannot read `localStorage`, so the page has to hand it the device's key or keep that elsewhere.

**True only for the test**, so not evidence: the page came over plain HTTP from the local network into a browser tab, so it could not be opened anew away from home, and the certificate was of an authority made for the test. The tailnet did not ask to approve new devices.

**Still a hypothesis:** an installed app instead of a tab, and the memory it may use, Chrome on Android, other carriers, and a device that stays for a month.

**Where the first PWA comes from**, since the phone cannot reach the server before the PWA runs:

| Way | Kind | What it costs |
| --- | --- | --- |
| Over Funnel while a device is being added | The direction | The address is public for those minutes, and the phone has to keep the PWA afterwards |
| A static host such as GitHub Pages | Only if the direction fails | Whoever controls that host controls every phone's session. One PWA has to work with many versions of the server, while today both must speak exactly the same protocol version (`checkVersion` in `web/src/auth.ts`) |
| The server's plain HTTP address on the local network | Confirmed not to work | A PWA installs from [HTTPS or localhost only][pwa-https], also when the computer is right there |

### The direction: Funnel to add a device, then the tailnet

It joins routes 2 and 3. Joining a tailnet from a page and connecting over it have worked on Tailscale's own network. Every other step is still to be proven:

```mermaid
sequenceDiagram
    participant C as Computer
    participant P as Phone
    C->>C: "Add device" opens Funnel
    C->>P: QR code with the address
    P->>C: Loads the PWA over Funnel, installs and opens it
    C->>P: One-time code, typed into the installed app
    P->>C: Pairs over Funnel
    P->>P: Signs in to Tailscale and joins the tailnet
    P->>C: Connects again over the tailnet
    C->>C: Closes Funnel
```

**What it improves.** The address answers strangers only while someone adds a device, not all day. No outside host is needed for the first page, since the server hands it over itself.

**The handover:**

- **Confirmed: the PWA keeps its origin**, and with it the session and what it stored, since [the address](#the-address) is the same on both. The server takes a request without an `Origin`, as a connection from WASM would send it (`same_origin` in `crates/server-auth/src/remote.rs`).
- **Confirmed: Funnel closes alone.** `tsnet` keeps [a listener for each][src-funnel-only] on the same port. Closing one leaves the connections it already took open, so the helper has to end those itself.
- **Confirmed: opening it again needs no new certificate** while the last one is valid, since it is [kept on disk][src-cert-store].
- **Confirmed: on an iPhone the installed app starts empty.** Its [cookies and storage are apart from the browser's][apple-web-apps], so what was paired in Safari is not paired there. That is why the code comes after installing, and why Funnel has to stay open until the installed app has joined.
- **Hypothesis: the first time is slow.** A new name takes up to 10 minutes to appear in public DNS. **Proposal:** the QR code shows only once a public DNS server knows the name, since a phone that asks too early may remember that there is none. Whether the name stays there while Funnel is closed is not documented.
- **Decided: Funnel never opens by itself.** If the tailnet connection fails, the app says so and what to do. It cannot ask for Funnel, and only `Add device` on the computer opens it. So someone away from the computer has no way back in until they return to it.

**Living without Funnel:**

- **Confirmed: today the installed app would not start.** Its worker loads the starting page from the server every time (`web/sw.js`). Signing out, or a session that ends after 30 days, also deletes the stored scripts (`forgetShellCache` in `web/src/session.ts`). **Proposal:** the phone keeps the page, the scripts and the WASM until the app is removed. Pairing again then needs a new code but no Funnel.
- **Confirmed: the worker itself cannot be updated through the tailnet.** The browser [fetches it on its own][sw-update], outside the page's connection, and keeps the old one when that fails. Today each build writes its version and file list into the worker (`web/vite.config.ts`). **Proposal:** a worker without a version, which reads what is current from the store. The page fetches a new build over the tailnet and stores it, as it already does over HTTPS (`web/src/pwa.ts`), before the two versions have to agree on anything else.
- **Confirmed: the store can be deleted, all of it at once**, the session and the tailnet key with it.
	- iOS spares installed apps [the 7-day limit][webkit-itp], but may [clear the origin used longest ago][webkit-storage] when space runs out. An app can ask to be kept, and being installed counts in its favor.
	- Chrome decides the same request [by similar signs][chrome-persist] and rarely deletes by itself. Clearing the browser's data does.
	- **Proposal:** the app asks to be kept. When its store is gone, the phone is added again from the computer.

**Right at the computer.** A QR code holds an address and a code, not a program, so it can go straight to the tailnet only when the PWA is already installed, such as to pair again.

- **Confirmed: on Android** a link to the app's address [opens the installed app][webapk].
- **Hypothesis: on an iPhone** the camera opens the browser instead, which cannot reach the address while Funnel is closed. Apple says that [links in an email][apple-web-apps] do, in a talk mostly about web apps on the Mac, and advises a code the user types. Nothing of Apple's was found on the camera.
- **Confirmed: an installed iPhone app may use the camera** since WebKit [closed the bug][webkit-camera] that kept it out. By an [open report][webkit-camera-ask] it asks for permission at every start. **Proposal:** typing the code comes first. A scanner inside the app would be a new dependency and can come later.

### What a person has to do

#1168 aims for "turn it on, scan a QR code, use it". Every step beyond that counts against a route. **Hypothesis**, from the pages above, to be counted again in each stage:

| | 1. Tailnet | 2. Funnel | The direction |
| --- | --- | --- | --- |
| Once, on the computer | Turn it on, sign in to Tailscale, approve HTTPS | The same, and approve Funnel | As route 2 |
| Once, on the phone | Install the Tailscale app, sign in, allow the VPN, scan, pair, install the PWA | Scan, install the PWA, type the code | Scan, install the PWA, type the code, sign in to Tailscale |
| Again later | Pair again every 30 days, when tern's session ends, and sign in when a [node key expires][key-expiry], 180 days by default | The same, but sign in on the computer only | As route 1 |

## What tern has today

All **confirmed**. [The remote listener](server.md#the-remote-listener) describes the rules in full.

- **A listener for remote clients.** `--listen-remote` has a router of its own (`crates/server/src/own/remote.rs`). It has the web client, pairing, tickets, signing out, `/ws`, history, assets and the device hub, and neither `/mcp` nor any administration. It binds to loopback only and speaks plain HTTP, so something in front of it has to end TLS.
- **On and off while the server runs.** A caller on this computer starts and stops that listener, which closes the connections that came through it and leaves the agents' turns alone ([Turning the remote listener on and off](server.md#turning-the-remote-listener-on-and-off)).
- **Scopes.** Whatever a session was granted, it never administers the server there. A pairing code reads by default, `reply` is a choice, and so is `full` (`crates/server-auth/src/remote.rs`).
- **Browser clients.** The PWA trades a code for a bearer session, then a session for a ticket that lasts 5 minutes, and opens `wss://…/ws?wsTicket=…` with it (`web/src/auth.ts`). Another site's page gets 403.
- **Limits** on pairing, credentials and tickets, counted by the visitor's address (`crates/server-auth/src/remote/limits.rs`).
- **Revoking a device.** The running server lists the paired devices, revokes one and makes a pairing code, for a caller on this computer alone ([Paired devices](server.md#paired-devices)). A revoked device's connections close at once, and the addresses of files it was given stop working.
- **Signing out on the phone** ends its session on the server too, when the server can be reached (`signOut` in `web/src/session.ts`). Pairing it anew ends the session it had before in the same way (`pairAnew`). Otherwise that session lasts until it expires or is revoked on the computer.

What is missing:

- **The app never starts it.** `own_args` in `crates/connections/src/front.rs` passes `--listen` alone, and no screen calls the routes that start and stop the listener.
- **Nothing ends TLS.** The user has to run a proxy with a certificate.
- **No screen lists or revokes devices.** The server's routes for it have no caller yet, so a lost phone still keeps its session until 30 days after it paired.

## The helper

One Go program on [`tsnet`][tsnet], `tern-tailnet` in `tailnet/`, which joins the tailnet as a device of its own, without the Tailscale app. `tern-server` is to start it while remote access is on (#1997). It ends TLS and copies each connection's bytes to the remote listener. It knows nothing of pairing, sessions, tickets or scopes, so there is one place that authorizes.

### Why a process and not a library

| Reason | Kind |
| --- | --- |
| A Go panic that nobody recovers [ends the whole process][go-panics]. Inside `tern-server` it would end every agent, terminal and the database's writer with it | Confirmed |
| [`libtailscale`][libtailscale] is Go behind a C interface, which needs a C toolchain for each system. The helper needs none: two experiments built it for all three systems, on one Mac and on one Windows PC | Confirmed |
| The part that faces the network holds none of the user's credentials but its own node key. It drops the variables it was started with, but for a few it needs | Confirmed |
| [`tailscale-rs`][tailscale-rs] has no Funnel, HTTPS certificates or MagicDNS, so Rust alone is not an option yet | Confirmed |

It costs one more program to build, sign and update, 17.9 MB on macOS, 18.9 on Linux and 19.4 on Windows, stripped and without the parts tern does not need, more memory than an idle `tern-server`, and one more hop on the computer. `libtailscale` stays the fallback if a system does not let the process work.

### Starting, stopping and failing

What the helper does is in place. What the server does is a **proposal** (#1997), which follows what tern already does for `tern-server` ([How tern runs it](server.md#how-tern-runs-it)):

- **Start.** Only while remote access is on. It prints [one JSON line for each change](#what-the-helper-and-the-server-say). The server shows the pages in Settings and never logs them.
- **Stop.** The server closes its standard input. A helper whose server is gone sees the same and exits, so none is left behind.
- **Restart.** After 1, 2, 4, 8 and 16 seconds while it keeps failing. Then it stays off, and a notice says so.

| What ends | Agents' work | Remote connections | How it comes back | Kind |
| --- | --- | --- | --- | --- |
| The helper crashes | Goes on | Drop. Clients retry by themselves | The server starts it again | Proposal |
| `tern-server` stops | Turns are cut and [recovered](server-orchestration.md#recovery-in-own-mode) at the next start | Drop | tern starts the server again | Confirmed |
| The user quits tern | The server stops with it | Drop until tern is opened | By hand | Confirmed |
| The computer sleeps | Pauses | Drop | When it wakes | Hypothesis |

### What the helper and the server say

Each line, in either direction, is one JSON object. Either side ignores a field it does not know.

**Arguments:**

- `-dir <folder>` keeps the node and its key. Whoever makes the folder makes it private, and the helper keeps nothing anywhere else.
- `-target <address>:<port>` is the remote listener, on loopback. Anything else is refused.
- `-test-control <address>` and `-test-certificate <folder>` are for tests: a control server, which has to be on loopback, and a certificate of an authority made for the test.

**From the server**, on standard input:

| Line | Meaning |
| --- | --- |
| `{"secret":"<64 hex digits>"}` | The first line: 32 random bytes, new for each start |
| `{"funnel":true}`, `{"funnel":false}` | Open or close the public address, which is closed at each start. Only the last one counts when several come at once. Asked again, it answers again |
| The end of the input | End |

**From the helper**, on standard output. The name is in `event`:

| `event` | Fields | When |
| --- | --- | --- |
| `sign_in` | `url` | A person has to open this page, at the first start and when the node's key expired |
| `approve` | `feature`, `url` | The tailnet lacks `https`, without which no browser can connect, or `funnel`, and this page turns it on. After `funnel` was approved the server asks for it again |
| `state` | `state` | Tailscale's own word for it, such as `NeedsLogin`, `NeedsMachineAuth` (an administrator has to approve the device) or `Running` |
| `address` | `name`, `ips`, `https`, `expiry` | It has an address, or something about it changed. `expiry` is when the node's key ends, and is missing when it does not |
| `tailnet` | `on` | Devices of the tailnet are served |
| `funnel` | `on` | The public address is open, or closed with all its connections |
| `error` | `code`, `error` | Something failed: `start`, `command`, `sign_in`, `https`, `tailnet`, `funnel` or `tailscale`. When the helper cannot go on, it ends with 1 after this line |

- **Only `url` holds a page.** The server never logs it. The text in `error` has links taken out, so it may be logged.
- **Standard error** has nothing but what Go writes when the program breaks.
- **Each connection to the remote listener** begins with a [PROXY protocol][proxy-protocol] header, version 2, that names the visitor and carries the secret in a field of type `0xE0`. `tailnet/testdata/proxy-headers.json` has examples, for the tests of both sides. Everything after the header is the visitor's own.
- **Connections:** 16 for each visitor, 128 for the tailnet and 128 through Funnel. A visitor is an IPv4 address or an IPv6 network (/64). Devices of a tailnet share one such network, so there each address counts by itself. The server's own limits (`crates/server-auth/src/remote/limits.rs`) have to do the same (#1997).

### Building and shipping it

| | macOS (arm64) | Linux (x86_64) | Windows (x86_64) |
| --- | --- | --- | --- |
| Where it is | `Contents/MacOS/tern-tailnet`, beside `tern-server` | `/usr/lib/tern-desktop/tern-tailnet` | `tern-tailnet.exe`, beside `tern-server.exe` |
| What it needs | macOS 13 or later, as every program built with [Go 1.27][go-macos] | No library | No library |
| Signing | Developer ID, and notarized until March 2027, as `tern-server` is (`scripts/sign-macos-release.sh`) | The package's signed checksum covers it | No Authenticode signature, like tern itself. The installer's signed checksum covers it |
| At the first start | Whether a prompt appears is not known: nobody has watched one | It works without root (confirmed) | `tsnet` as it is brings a firewall prompt. [A build that opens no port](#a-build-that-opens-no-port) brought none (confirmed) |

**Confirmed: `tsnet` as it is opens ports on the computer.** One is a TCP port for calls between devices, which tern does not use ([source][src-peerapi]). On macOS and Windows it is open on every address, so whoever is on the same network can connect to it, though `tsnet` hangs up on anyone outside the tailnet. On Linux it is open on loopback alone ([source][src-peerapi-linux]). The others are UDP ports on every system, for direct connections between devices. The helper is built so that [it opens none of them](#a-build-that-opens-no-port).

`tailnet/go.mod` names the version of Go and `go.sum` the checksums of the modules. One Linux job in CI, [`common-tailnet`](ci.md#jobs), tests the helper and builds it for all three systems when its folder changes, and Dependabot follows its modules. Each release build makes its own with `scripts/bundle-tailnet.sh` and runs those tests on the one in the package, on macOS, Linux and Windows, before anything is signed ([CI](ci.md#release-workflow)). So does a pull request that changes `tailnet/`, since a new version of Tailscale could open a port on one system alone. The licenses of Go and of every module in the program are collected at each build (`scripts/go-licenses.py`) and are in the package as `licenses/TAILNET`. The user cannot update the helper alone, so a security fix in Tailscale's client means [a tern release the same day](release.md#a-security-fix-in-the-tailnet-helper).

### The third proof: the shared Go base

Run on 2027-01-01 (#1824) without a Tailscale account: the control server and relay of Tailscale's own tests, a helper on `tsnet`, and a program that starts it, signs it in and visits it, as a device of the tailnet and as Funnel's relay does. Tailscale's source is v1.106.8, built with Go 1.27.5 and no C toolchain. It ran on a Windows 11 PC by a user who was not elevated, and on GitHub's computers for all three systems, which have no Tailscale app.

| To show | macOS (arm64) | Linux (x86_64) | Windows (x86_64) |
| --- | --- | --- | --- |
| Its size, stripped, and without [the parts tern does not need](#a-build-that-opens-no-port) | 20.8 and 17.5 MB | 22.5 and 18.4 MB | 22.8 and 19.0 MB |
| It runs without the Tailscale app and a CLI | **Yes** | **Yes** | **Yes** |
| It runs without administrator rights | **Yes** | **Yes** | **Yes**, on the PC. GitHub's account is an administrator |
| A prompt at the first start, with `tsnet` as it is | **Not known.** Nobody saw the screen | **Not known.** Nobody saw the screen | **Yes**, the firewall's, once for each program file |
| It names the page to sign in, and the page to approve Funnel | **Yes** | **Yes** | **Yes** |
| Started again, it is the same device | **Yes** | **Yes** | **Yes** |
| Only the user may read its key | **Yes**, 0700 and 0600 | **Yes**, 0700 and 0600 | **Yes**, the folder's access list, which the file takes |
| The server learns the visitor's true address | **Yes** | **Yes** | **Yes** |
| One visitor cannot take every place | **Yes** | **Yes** | **Yes** |
| Closing Funnel ends its connections | **Yes**, within 29 ms | **Yes**, within 1 ms | **Yes**, within 12 ms |
| It ends when its input closes | **Yes**, within 8 ms | **Yes**, within 4 ms | **Yes**, within 17 ms |
| It ends when its parent is killed | **Yes**, within 7 ms | **Yes**, within 6 ms | **Yes**, within 19 ms |
| It comes back after a crash | **Yes** | **Yes** | **Yes** |
| It takes less memory than `tern-server` | **Not measured against it** | **Not measured against it** | **No**, against an idle one |

What it taught, all **confirmed**:

- **Sign-in.** The page to sign in comes 0.02 to 0.4 seconds after the start, as a line on standard output. The helper says when its key expires and asks for a new sign-in once it did, after which it has the same name and address.
- **`tsnet` writes that page to disk.** Its log goes through a buffer in the helper's folder also when the upload is off, and the page was in it while the sign-in waited. Built with `ts_omit_logtail` it keeps no such buffer, and neither the pages nor the secret were in any file.
- **Privacy.** Every connection the helper was seen to have, four times a second, went to the test servers.
- **The visitor's address.** With `tern-server` itself on the PC, behind a helper that copies bytes alone, a visitor who made up an `X-Forwarded-For` for each of 30 wrong codes was never told to wait. With the PROXY header and the secret, the same visitor had to wait after 5, another one did not, and the server's log named the true address.
- **The rest of the request is untouched.** `Origin` and `Host` arrive as sent, another site's page got 403, and the phone's side paired, took a ticket and opened `/ws`. Without the secret a program on the computer gets no answer.
- **The cap is needed.** Without one, a single visitor with 300 silent connections kept everyone else out of `tern-server`. With 16 for each visitor, others were served at once.
- **A crash stays small.** With the helper killed, the app's own socket to `tern-server` went on. Started again after a second, the helper served the phone 4 to 12 seconds after the crash, and the phone kept its session. A helper that cannot run was started five more times, after 1, 2, 4, 8 and 16 seconds, and then left off.
- **Memory.** Private memory on the PC was 64 to 72 MB (40 to 47 MB resident) and did not grow over 200 MB copied each way. An idle `tern-server` in release, without threads or agents, had 14 MB (32 MB resident). On GitHub's computers the helper had 36 to 59 MB on Linux and 19 to 43 MB on macOS, and `tern-server` was not run there. A tighter garbage collector (`GOGC=25`) saved about 6 MB, and leaving parts out saved nothing there.

**True only for the test**, so not evidence:

- The control server and the relay were on the same computer, and the certificate was of an authority made for the test. The program gave the sign-in and the approval, not a person.
- Funnel's visitors came from a second node that sent what Funnel's relay sends, with addresses kept for examples.
- The server's side of the header was a stand-in on GitHub's computers, and on the PC `tern-server` at `514fd6d12` with 62 added lines that are not in the repository.
- The PC has the Tailscale app. The helper did not use it, but that it runs without one rests on GitHub's computers.

**Still a hypothesis:** no prompt on macOS, certificates from Let's Encrypt, Funnel's own relay, joining the real network without UDP, sleep, and memory over hours.

#### The firewall prompt on Windows

**Confirmed**, on Windows 11 with the firewall as it comes:

- Opening the UDP ports is enough for the prompt. Keeping only the TCP port closed does not help.
- The prompt comes within seconds of the start. Windows adds two rules that block the program, one for TCP and one for UDP, before anyone answers, and removing them takes an administrator.
- Everything in the table worked with those rules in place. So a person who cancels loses nothing that was tried here, but sees a warning about a program they do not know.
- Windows Defender reported nothing.

#### A build that opens no port

**Confirmed:** a helper without UDP and without the port for calls between devices did everything above on all three systems and opened no port at all. On the PC it brought no prompt.

- **UDP** goes with a build option of Tailscale's, `ts_omit_udptransport`. All traffic then goes through a DERP relay. Phones lose nothing by it, since [Funnel](#funnel) and [the client in the PWA](#tailnet-from-the-pwa) always use a relay. The Tailscale app on a phone, and another computer with tern, could no longer connect directly.
- **The TCP port** has no option. The helper replaces a private variable of Tailscale's, `initListenConfig`, through `go:linkname`. `tsnet` then takes those calls inside its own network stack, Funnel's visitors included. **Proposal:** ask Tailscale for a setting.

Read in Tailscale's source since (#1955):

- **DNS opens UDP ports too.** Any other device of the same user may ask a node to look up a name ([source][src-peer-dns]), and it opens a UDP port for each question. `ts_omit_dns` leaves that out. The helper of the third proof still had it, and nobody asked it.
- **One UDP port stays, for a moment and on `::1` alone:** Tailscale opens and closes it to see whether the computer has IPv6. Nobody else can reach it, and no firewall asks about it.
- **Nothing fails by itself when a new version of Tailscale renames that private variable:** the program builds, and opens the port. So three things watch it. `tailnet/internal/quiet` does not compile without the build options. `scripts/check-tailnet.sh` checks, in the program of each system, that Tailscale's code and the helper use the same variable. The tests in `tailnet/e2e` watch the ports of a running helper.

## Security

### Who is calling

The limits on guessing count by the visitor's address, so that address has to be true.

- **Confirmed: copying bytes "unchanged", as #1168 says, is not enough.** The server takes the last `X-Forwarded-For` from anyone who connects over loopback (`client_ip` in `crates/server-auth/src/access/client.rs`). Behind a helper that adds none, that header is the visitor's own. With a new address in each request a visitor never has to wait.
- **What is left then is small, but real.** The limit for everyone together stays, 120 codes at once and 120 more a minute. Codes are 12 characters of 32 and last 5 minutes, so guessing one stays out of reach. The visitor could still use up pairing for everyone else.
- **Confirmed: the helper knows the address.** Funnel names the visitor on each connection ([`FunnelConn.Src`][src-funnel-conn]), and a tailnet connection has the device's own.
- **Proposal:** the helper starts each connection to the server with a [PROXY protocol][proxy-protocol] header that carries this address, and a secret made at each start, since any program on the computer can connect to loopback. In this mode the server requires the header and ignores `X-Forwarded-For`. A proxy the user runs keeps working as today.
- **Proposal: the bytes after it stay untouched**, `Host` included. The check for other sites compares `Origin` with `Host` (`same_origin` in `crates/server-auth/src/remote.rs`), so an HTTP proxy that rewrote `Host` would lock the PWA out.
- **Confirmed: one visitor can keep everyone out.** The listener serves at most 256 connections that have no open socket yet and closes a silent one after 30 seconds (`MAX_CONNECTIONS` in `crates/server/src/own/remote.rs`), and it does not count them by visitor. **Proposal:** the helper caps the connections of each visitor before they reach the server.
- **Hypothesis:** mobile carriers put many phones behind one address, so a stranger's wrong codes can delay a new pairing there for up to an hour. A device that is already paired is never kept out (confirmed).

### Pairing, devices and turning it off

- **Proposal: a list of devices in Settings**, with name, scope and last connection, all of which `auth_sessions` already keeps, and a button that revokes. The routes it needs on the running server exist ([Paired devices](server.md#paired-devices)). A revocation another process writes does not close open sockets (confirmed, `invalidated` in `access.rs`).
- **Confirmed: signing out on the phone revokes its own session**, through a route on the remote listener that can end the caller's session and no other.
- **Proposal: off means off.** Turning public access or all remote access off stops the helper's listening, ends every connection through it, and closes the remote listener. The server can open and close that listener while it runs ([Turning the remote listener on and off](server.md#turning-the-remote-listener-on-and-off)). Paired sessions stay until revoked, and the switch says so.
- **Decided: no public address before a device can be revoked**, and none unless the user turns it on. **Proposal:** where it opens, tern says that anyone can reach it, and that `reply` lets a device run code on this computer.
- **Confirmed: in route 3 the phone holds a key to the tailnet**, in [storage the page provides][src-wasm-store]. Revoking the device in tern does not remove it there. **Proposal:** the screen that revokes says so and links to the machine in Tailscale's console.

### What must stay private

- **Confirmed: the node's key is in a file**, `tailscaled.state`, mode 0600 in a folder of mode 0700 ([store][src-store], [`tsnet`][src-dir]). Whoever copies it can stand in for the computer in the tailnet.
- **Proposal: the helper keeps it in `userdata/secrets`.** tern already keeps that folder private on every system, with an access list on Windows, which has no modes (`crates/server-store/src/secrets.rs`), and leaves it out of [backups](backup.md#what-stays). A restored tern on another computer becomes a new node with a new address.
- **Confirmed: `tsnet` uploads its log to `log.tailscale.com`** [by default][src-log-default]. [`envknob.SetNoLogsNoSupport()`][src-nologs] before the start drops it. Tailscale then gives no support for the node, and a tailnet whose policy requires logs [refuses it][src-audit]. A buffer is still written to the helper's folder.
- **Confirmed: the address is public knowledge.** Each certificate puts the machine's and the tailnet's name in a [public ledger][https] for good. **Proposal:** the node is called `tern`, never after the computer, and Settings shows the name before the first certificate.
- **Proposal:** no log of tern's holds a pairing code, a ticket, or a page to sign in or approve.

## In use

### The address

The PWA belongs to its address. The session is in that origin's `localStorage`, and the client connects to `window.location.origin` alone (confirmed, `web/src/auth.ts`). With a new address the installed app only says the server cannot be reached (`web/sw.js`), and the user has to install and pair again.

- **Confirmed: changing between tailnet and Funnel keeps it.** [`ListenFunnel`][src-listen-funnel] serves both under the same name.
- **Confirmed: renaming the machine or the tailnet changes it** ([MagicDNS][magicdns], [HTTPS][https]).
- **Hypothesis: nothing else does.** Restarts, updates of tern, a renewed certificate (every 90 days) and signing in again after the node key expired all keep the name. Losing `tailscaled.state` does not: the name is taken by the old node, so the new one gets another.
- **Proposal:** tern reads when the key expires and asks the user to sign in before that, since the address stops answering at that moment.

### Sleep and coming back

- **Confirmed: tern lets an idle computer sleep, and then no route reaches it.** It keeps the computer awake [while agents work](server.md#preventing-idle-sleep), by default only on external power. A thread that waits for an approval does not count, though answering one is a main reason to pick up the phone.
- **Decided:** a separate choice to stay awake while remote access is on, off by default. **Proposal:** it names the cost in battery.
- **Confirmed:** a helper that is started again rejoins by itself, with the state it kept. **Hypothesis:** so does one that was running when the computer slept.
- **Confirmed: the web client reconnects by itself.** It pings every 10 seconds, drops a socket that was silent for 35, and retries after 0.5 to 15 seconds with a new ticket and a new snapshot (`web/src/rpc.ts`, `web/src/heartbeat.ts`).
- **Confirmed:** a browser may [freeze or discard][page-lifecycle] a page in the background, and no timer runs then. So the client does not count that time as silence. When the page is visible again or the network returns, it tries again at once, or pings an open socket and drops it after 5 seconds without an answer (15 while the first snapshot loads). To stay below the limit on tickets, such tries are at least a second apart, and when one fails, the waits go on from where they were.
- **Confirmed: route 3 comes back by itself**, in 1.5 to 9.1 seconds after the phone was locked or put away, once [the hang](#the-page-that-hung-after-a-lock) is fixed. **Hypothesis:** it is the slowest route here, since it has to bring up the relay and the tailnet before the socket, and WASM too when the page was discarded.

## Proving it

Everything in this section is a **proposal**, unless marked. Each stage is an issue of its own, opened when the one before it has its result and the maintainer says to go on. The least certain part comes first, so that nothing is built on it in vain. A stage ends with its results in this page.

| Stage | What it has to show | Stops at |
| --- | --- | --- |
| 1. The page as a device | That a page can join a tailnet by itself and carry tern, on local test servers | **Passed** on 2026-12-29 ([result](#the-first-proof-the-page-as-a-device)) |
| 2. The same on Tailscale's network | A person signs in, on the computer and on the phone. The real control server and relays, on Wi-Fi and on mobile data. The same device after a night away, and the page's return after the phone froze it | **Passed** on 2026-12-29, with [one line fixed](#the-page-that-hung-after-a-lock) in a library of the client's ([result](#the-second-proof-tailscales-own-network)) |
| 3. Shared Go base | Sign-in from tern, kept state, the visitor's true address, start, stop and crash, on macOS, Linux and Windows. A local test control server is enough for most of it | **Passed** on 2027-01-01 on test servers: no system needed a second install, administrator rights or a CLI. macOS's prompt is open, and the memory is over [the limit](#what-to-measure) ([result](#the-third-proof-the-shared-go-base)) |
| 4. Tailnet | The baseline numbers, and the PWA installed, paired and reconnecting through the Tailscale app | Nothing. It is the measure, not a candidate |
| 5. Funnel | Approval without the CLI. Quality on two Korean carriers, on LTE and 5G. The same address after restarts of the helper, tern and the computer, and after an update. Opened and closed 10 times: the name, the certificate and how long until a phone finds it | [Any reason below](#when-a-route-is-dropped) |
| 6. The handover | Install over Funnel, close it, then start, update tern and pair again over the tailnet alone | [Any reason below](#when-a-route-is-dropped) |
| 7. Comparison | One table of the numbers and of the steps a person took | The maintainer chooses |
| 8. Product | Devices and revoking first, then the listener that opens and closes while the server runs, settings and phone screens, packages for three systems | |

**What follows from stage 2:** the direction stands. Neither thing that would have stopped it happened: no auth key was needed, and the keys last longer than the 30 days of tern's own session. What is least certain now is the installed app (stage 6) and Funnel (stage 5), and both need the helper of stage 3. So stage 3 came next.

**What follows from stage 3:** nothing stopped it, and the helper came in (question 4).

- **For it:** one source built for three systems without a C toolchain, no second install and no administrator rights. A crash does not touch the server. Without ports of its own it needs no answer to a firewall.
- **Against it:** 17.5 to 19 MB more in each package, Go in the release builds, one private variable of Tailscale's to watch, and more memory than an idle `tern-server`.
- **Decided:** it comes in, as the build that opens no port. The limit for its memory is a number of its own, 100 MB, since the plan assumed a server that takes more than it does when idle.
- **Before it ships,** someone starts it once on a Mac and watches for a prompt.

### What to measure

The same iPhone, Android phone, computer and places for every route, changing the route after each run so the hour of the day does not favor one. The limits that name a file come from what the web client does today. The rest are judgments, to be corrected against stage 4.

| Measure | How | Drop the route when | Why this limit |
| --- | --- | --- | --- |
| First connection | Open the closed, paired PWA until its threads are live. 20 runs on each network | More than 1 in 20 takes over 10 s | The client gives a request 6 s and a socket 10 s, then shows it as offline (`web/src/auth.ts`, `web/src/rpc.ts`) |
| Round trip | 200 small calls on an open socket, 3 times on each network | The 95th percentile is over 1 s | About where a tap stops feeling answered |
| Throughput | A 5 MB image from the server, 10 runs on each network | The median is under 1 Mbit/s | 750 KB then still arrives within the client's 6 s |
| Recovery | Change from Wi-Fi to mobile data, end the helper, wake the computer, return after 10 minutes in the background. 10 runs each | Any run takes over 60 s or needs the user | Noticing a dead socket takes up to 45 s when neither the page nor the network changes, as when the helper ends, and the longest retry is 15 s (`web/src/rpc.ts`, `web/src/heartbeat.ts`) |
| Memory, computer | The helper with two phones, after 1 hour and after 24 | It uses more than 100 MB, or grows by over 10% between the two | Decided on 2027-01-01. The plan took `tern-server` itself as the measure, and an idle one takes less than the helper ever did. The helper starts with a first value, a soft limit of 40 MB for what Go manages (`memoryLimit` in `tailnet/main.go`). In runs of a few seconds on a Windows 11 PC, with two phones that copied 50 MB each way each, it took up to 83 MB. Neither the hour nor the day has been measured |
| Memory, phone | A long thread open for 30 minutes, 3 runs | The system reloads the page in front of the user | This is how a phone shows that a page used too much |
| Battery | 60 minutes on screen at a fixed brightness while a thread streams, 3 runs | It drains over twice what route 1 does | Route 1 is what the user would run otherwise |
| Long run | 24 hours with a thread that streams every 10 minutes, once on each phone | A message is lost or doubled, or a socket stays open but silent | One open report has a `tsnet` connection that [stops carrying data while it stays open][ts-21577] |

### What a simulator can show

Simulators prove behavior. Every number in the table above comes from a real phone.

- **Confirmed:** Apple says simulators run on the Mac and [do not replicate the performance or features of a device][apple-simulated]. Its retired guide adds that a simulator [uses the Mac's network connection][apple-sim-guide] and is no accurate test of memory or network speed.
- **Confirmed:** the Android Emulator sits [behind a virtual router on the computer][emulator-network]. It can [imitate network speeds and battery levels][emulator-controls], but these are settings and not measurements.
- **Hypothesis:** the other entries of this table. Only route 3 was run for it, and no official page was found on how a simulator suspends a web app or uses battery.

| To check | iOS Simulator | Android Emulator | Real phone |
| --- | --- | --- | --- |
| Pages, pairing, `wss://`, scopes, revoking, turning it off | Yes | Yes | Once, at the end |
| Installing the PWA, its data apart from Safari's, and starting it with Funnel closed | Yes, [Home Screen web apps can be inspected there][safari-inspect] | Yes | Once, at the end |
| Route 1 with the Tailscale app | No. [An answer on Apple's forum][apple-ne] says it cannot run VPN extensions, read as a search excerpt only | Hypothesis: images with Google Play can install it | Needed |
| Route 3 in the browser | Yes, the first proof ran in the simulator's Safari. That does not show it fits an iPhone's memory | Hypothesis: it starts in Chrome | Needed. An iPhone passed on Tailscale's own network, no Android phone was tried |
| The visitor's address and the limits | Only the Mac's own | Only the computer's own | Needed, on mobile data |
| A QR code scanned with the camera, and the store being cleared | No | No | Needed |
| Korean carriers, changing from Wi-Fi to mobile data | No | Imitated only | Needed |
| Being frozen or ended in the background | No. The retired guide lists background modes among what is missing | Partly | Needed. The hang of the second proof was found there, and imitating a sleeping phone in a browser on a Mac had not shown it |
| Memory and battery | No | No | Needed |

### When a route is dropped

**Any route**, if it needs a service tern runs, needs the user to install or run something else on the desktop, loses or doubles a message, or lets anyone between the phone and the computer read the traffic.

**Funnel**, if one of these holds:

- Approval needs the CLI or a policy edited by hand.
- The visitor's true address does not reach the server, so the limits cannot hold.
- The address changes without the user having renamed anything.
- It misses a limit above on either carrier. That rules it out for daily use, not for handing over the PWA in the direction.

**Tailnet from the PWA**, if one of these holds:

- Joining needs an auth key that stays on the phone. Whoever takes it could add devices to the tailnet.
- The user has to sign in to Tailscale on the phone more often than they have to pair again, every 30 days.
- The connection needs changes to Tailscale's network code, beyond a function added to its browser wrapper. Neither proof needed any. The one line that had to change is in `coder/websocket`, a library below that code, so this does not count, but tern carries that change until a release has it. More changes of that kind would be a reason to ask again.
- The first PWA cannot be delivered without a server of ours.
- It misses a limit above on either phone.

**The direction**, if one of these holds. Routes 2 and 3 are then judged on their own:

- The installed app does not start, or cannot pair again, while Funnel is closed.
- An update of tern does not reach it over the tailnet.
- Handing over the PWA takes over 2 minutes on either carrier. The person waits through it, and at 1 Mbit/s the 7.1 MB of WASM alone take one.
- Anything but adding a device needs Funnel open.
- A phone in ordinary use loses the stored app within 30 days, the life of a session.

| Funnel | Tailnet from the PWA | The direction | What follows (proposal) |
| --- | --- | --- | --- |
| Holds, or is only too slow for daily use | Holds | Holds | It goes to the maintainer as the one to ship |
| Holds | Holds | Dropped | Question 2 is asked again, against Funnel that stays open while remote access is on |
| Holds | Dropped | Dropped | A public address, off by default, once a device can be revoked (decided) |
| Dropped | Holds | Dropped | Nothing hands over the first PWA, so question 2 is asked again |
| Dropped | Dropped | Dropped | No route for phones. tern stays at today's remote listener behind the user's own proxy |

## Questions for the maintainer

**Answered on 2026-12-29:**

| Question | Answer |
| --- | --- |
| 1. May tern ship an address that anyone can reach? | Yes, off by default, and only after a device can be revoked. In the direction it opens only while a device is being added |
| 3. Is a paid Tailscale plan acceptable for people who use tern at work? | Yes. tern says so before they sign in |
| 5. Should the tailnet mode ship for people who already use the Tailscale app? | Not for now. It stays a baseline |
| 6. Should tern offer to keep the computer awake while remote access is on? | Yes, off by default |

**Answered on 2027-01-01:**

| Question | Answer |
| --- | --- |
| 4. May a Go program of about 20 MB, and Go in the release builds, come in? | Yes, as the build that opens no port, with its memory under 100 MB |

**Open:**

| Question | When it is asked |
| --- | --- |
| 2. May the project publish the PWA as static files on an outside host such as GitHub Pages? It would be the first thing of tern's that phones load from anywhere but the user's own server | Only if the direction cannot hand over the first page |
| 4, the rest. May the browser client come in, a second Go program and 6.7 MB for each phone to load? | When stage 6 needs it |
| 7. Which route ships, if any? | After stage 7 |

[apple-ne]: https://developer.apple.com/forums/thread/101663
[apple-sim-guide]: https://developer.apple.com/library/archive/documentation/IDEs/Conceptual/iOS_Simulator_Guide/TestingontheiOSSimulator/TestingontheiOSSimulator.html
[apple-simulated]: https://developer.apple.com/documentation/xcode/running-your-app-on-simulated-or-physical-devices
[apple-web-apps]: https://developer.apple.com/videos/play/wwdc2023/10120/
[chrome-persist]: https://web.dev/articles/persistent-storage
[coder-ws]: https://github.com/coder/websocket/blob/v1.8.15/ws_js.go#L103
[coder-ws-629]: https://github.com/coder/websocket/issues/629
[connection-types]: https://tailscale.com/docs/reference/connection-types
[csp]: https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Content-Security-Policy
[emulator-controls]: https://developer.android.com/studio/run/emulator-extended-controls
[emulator-network]: https://developer.android.com/studio/run/emulator-networking-address
[ephemeral]: https://tailscale.com/docs/features/ephemeral-nodes
[funnel]: https://tailscale.com/docs/features/tailscale-funnel
[go-macos]: https://go.dev/doc/go1.27#darwin
[go-panics]: https://go.dev/ref/spec#Handling_panics
[go-wasm-roots]: https://github.com/golang/go/blob/go1.27.5/src/crypto/x509/root_wasm.go
[https]: https://tailscale.com/docs/how-to/set-up-https-certificates
[key-expiry]: https://tailscale.com/docs/features/access-control/key-expiry
[libtailscale]: https://github.com/tailscale/libtailscale
[magicdns]: https://tailscale.com/docs/features/magicdns
[npm-connect]: https://www.npmjs.com/package/@tailscale/connect
[page-lifecycle]: https://developer.chrome.com/docs/web-platform/page-lifecycle-api
[pricing]: https://tailscale.com/pricing
[proxy-protocol]: https://www.haproxy.org/download/3.0/doc/proxy-protocol.txt
[pwa-https]: https://developer.mozilla.org/en-US/docs/Web/Progressive_web_apps/Guides/Making_PWAs_installable
[safari-inspect]: https://developer.apple.com/documentation/safari-developer-tools/inspecting-ios
[src-audit]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/ipnlocal/local.go#L2154
[src-can-funnel]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/serve.go#L657
[src-cert-store]: https://github.com/tailscale/tailscale/blob/v1.106.8/feature/acme/certstore.go#L68
[src-control]: https://github.com/tailscale/tailscale/blob/v1.106.8/control/controlhttp/client_js.go#L22
[src-dir]: https://github.com/tailscale/tailscale/blob/v1.106.8/tsnet/tsnet.go#L924
[src-ephemeral]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L160
[src-funnel-conn]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/serve.go#L105
[src-funnel-only]: https://github.com/tailscale/tailscale/blob/v1.106.8/tsnet/tsnet.go#L1586
[src-listen-funnel]: https://github.com/tailscale/tailscale/blob/v1.106.8/tsnet/tsnet.go#L1608
[src-log-default]: https://github.com/tailscale/tailscale/blob/v1.106.8/tsnet/tsnet.go#L253
[src-no-udp]: https://github.com/tailscale/tailscale/blob/v1.106.8/wgengine/magicsock/magicsock.go#L1597
[src-nologs]: https://github.com/tailscale/tailscale/blob/v1.106.8/envknob/envknob.go#L499
[src-peerapi]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/ipnlocal/peerapi.go#L122
[src-peerapi-linux]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/ipnlocal/peerapi_linux.go#L41
[src-peer-dns]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/ipnlocal/peerapi.go#L757
[src-query-feature]: https://github.com/tailscale/tailscale/blob/v1.106.8/client/local/local.go#L1420
[src-store]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/store/stores.go#L228
[src-wasm]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L176
[src-wasm-log]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L92
[src-wasm-promise]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L642
[src-wasm-store]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L581
[ssh-console]: https://tailscale.com/docs/features/tailscale-ssh/tailscale-ssh-console
[sw-update]: https://www.w3.org/TR/service-workers/#update-algorithm
[tailscale-rs]: https://github.com/tailscale/tailscale-rs#unsupported
[ts-20892]: https://github.com/tailscale/tailscale/issues/20892
[ts-21577]: https://github.com/tailscale/tailscale/issues/21577
[ts-22486]: https://github.com/tailscale/tailscale/issues/22486
[tsnet]: https://tailscale.com/docs/features/tsnet
[webapk]: https://web.dev/articles/webapks
[webkit-camera]: https://bugs.webkit.org/show_bug.cgi?id=185448
[webkit-camera-ask]: https://bugs.webkit.org/show_bug.cgi?id=327237
[webkit-itp]: https://webkit.org/tracking-prevention/
[webkit-storage]: https://webkit.org/blog/14403/updates-to-storage-policy/
