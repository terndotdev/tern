# Remote access

How a phone, or another computer, reaches the user's `tern-server` from outside the local network: the routes compared, what has to be proven first, and what would rule each of them out (#1675, part of #1168). It is a design to decide from. No route is decided to ship, and the helper, settings and screens below do not exist yet.

Every claim is one of three:

- **Confirmed.** Read in tern's code on `main` at `c37ce5457`, or in an official page or source, which is linked. Tailscale's source is read at v1.106.8 and its pages on 2026-12-28.
- **Hypothesis.** Likely, but nothing may rest on it until a test shows it.
- **Proposal.** What this page suggests. Nobody has agreed to it yet.

## Where things stand

**Decided by the maintainer:**

- tern runs no relay, tunnel broker or account system. A route that needs one is not built. An outside service with the user's own account is fine.
- The Rust server stays on the user's computer and is the only place that authorizes a client.
- On the desktop the user installs tern and nothing else. macOS, Linux and Windows count alike, and none goes first.
- On a phone, at least one route needs only the PWA.
- Only the remote listener (`--listen-remote`) is ever put behind a route. The administration listener (`--listen`) never is.

**Not decided:**

- Which of the routes ships, if any.
- Whether the Go helper comes in. It is a new dependency, which is agreed on before it lands ([Rust rules](rust.md#dependencies-and-unsafe)).
- The [questions for the maintainer](#questions-for-the-maintainer) at the end.

### What the phone requirement changes in #1168

#1168 has two modes: tailnet only, the default, and a public address as an extra.

- **Tailnet only** needs the Tailscale app on the phone, so it cannot be the route a phone relies on. Here it is the baseline the other two are measured against. Whether it also ships is open.
- **The public address** was the extra. It is now the only route to a phone whose parts all exist today, so its proof decides the most. It still stays off until the user turns it on.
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
| Where the PWA comes from | The server | The server | Somewhere else, before the tailnet is reachable |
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
- **Confirmed** ([pricing][pricing]): the free Personal plan is for non-commercial use only. Someone who uses tern for paid work would need a paid Tailscale plan, for all three routes. **Proposal:** tern says so before they sign in.
- **Confirmed, as open reports that nobody here has reproduced:** a public path stuck at 20 to 40 KB/s while the private one was fast ([#22486][ts-22486]), and a public name that some DNS servers answered as missing ([#20892][ts-20892]).
- **Hypothesis:** the user can approve HTTPS and Funnel on a page tern opens, without the CLI. `tsnet` refuses to listen until both are on ([`NodeCanFunnel`][src-can-funnel]), and [`QueryFeature`][src-query-feature] returns the page to visit. Only an owner, admin or network admin of the tailnet can change its policy.

### Tailnet from the PWA

Tailscale publishes its client as WebAssembly, [`@tailscale/connect`][npm-connect]. Its own [SSH console][ssh-console] runs that way in a browser.

- **Confirmed: it cannot carry tern's connection as it is.** A page gets `run`, `login`, `logout`, `ssh` and `fetch(url)` ([source][src-wasm]). `fetch` is a GET without headers that returns text. There is no WebSocket, no POST and no way to open a connection. The latest package on npm, 1.107.198 of 2026-12-11, has the same five.
- **Confirmed: every byte goes through a relay.** A browser has no UDP sockets, so the client sends [all peer traffic over DERP][src-no-udp].
- **Confirmed: it joins as an ephemeral node** ([source][src-ephemeral]). Tailscale removes such a node [30 to 60 minutes after its last activity][ephemeral], so a phone put away for an evening is no longer in the tailnet.
- **Confirmed: it uploads its log to Tailscale**, and the package has no switch for it ([source][src-wasm-log]).
- **Confirmed: it is large.** `main.wasm` is 28.6 MB, 7.1 MB with gzip. tern's page must also loosen its policy, which today allows no WebAssembly and no connection but to its own server (`CSP` in `crates/server/src/own/web_client.rs`).
- **Proposal:** tern builds the package itself from Tailscale's source, with a function that opens a connection, without the ephemeral flag and without the log upload. That is a second Go program to maintain, inside the web client.
- **Hypothesis:** a person can join by signing in. The source names a page to visit (`notifyBrowseToURL`), while the package's own types ask for an auth key.
- **Hypothesis:** such a build runs in Safari on an iPhone and in Chrome on Android, within the memory a page may use there.

**Where the first PWA comes from** is unsolved, since the phone cannot reach the server before the PWA runs:

| Way | Kind | What it costs |
| --- | --- | --- |
| A static host such as GitHub Pages | Proposal | Whoever controls that host controls every phone's session. One PWA has to work with many versions of the server, while today both must speak exactly the same protocol version (`checkVersion` in `web/src/auth.ts`) |
| A first visit over Funnel, turned off afterwards | Hypothesis | The address is public for a while. The service worker would have to keep the starting page, which it always loads from the server today (`web/sw.js`) |
| The server's plain HTTP address on the local network | Confirmed not to work | A PWA installs from [HTTPS or localhost only][pwa-https] |

### What a person has to do

#1168 aims for "turn it on, scan a QR code, use it". Every step beyond that counts against a route. **Hypothesis**, from the pages above, to be counted again in each stage:

| | 1. Tailnet | 2. Funnel | 3. Tailnet from the PWA |
| --- | --- | --- | --- |
| Once, on the computer | Turn it on, sign in to Tailscale, approve HTTPS | The same, and approve Funnel | As route 1 |
| Once, on the phone | Install the Tailscale app, sign in, allow the VPN, scan, pair, install the PWA | Scan, pair, install the PWA | Open the PWA's address, install it, sign in to Tailscale, scan, pair |
| Again later | Sign in when a [node key expires][key-expiry], 180 days by default | The same, on the computer only | The same, and on the phone as often as its node is removed |

## What tern has today

All **confirmed**. [The remote listener](server.md#the-remote-listener) describes the rules in full.

- **A listener for remote clients.** `--listen-remote` has a router of its own (`crates/server/src/own/remote.rs`). It has the web client, pairing, tickets, `/ws`, history, assets and the device hub, and neither `/mcp` nor any administration. It binds to loopback only and speaks plain HTTP, so something in front of it has to end TLS.
- **Scopes.** Whatever a session was granted, it never administers the server there. A pairing code reads by default, `reply` is a choice, and so is `full` (`crates/server-auth/src/remote.rs`).
- **Browser clients.** The PWA trades a code for a bearer session, then a session for a ticket that lasts 5 minutes, and opens `wss://…/ws?wsTicket=…` with it (`web/src/auth.ts`). Another site's page gets 403.
- **Limits** on pairing, credentials and tickets, counted by the visitor's address (`crates/server-auth/src/remote/limits.rs`).

What is missing:

- **The app never starts it.** `own_args` in `crates/connections/src/front.rs` passes `--listen` alone. The flag is read once at start (`crates/server/src/main.rs`), so turning remote access on or off would restart the server and cut the turns agents are in.
- **Nothing ends TLS.** The user has to run a proxy with a certificate.
- **Nobody can revoke a device.** `Access::revoke` in `crates/server-auth/src/access.rs` closes a session's sockets at once, but no route, command or screen calls it for a paired device. A lost phone keeps its session until 30 days after it paired.
- **Signing out on the phone ends nothing on the server.** `signOut` in `web/src/session.ts` deletes the session from that browser and sends no request.

## The helper

**Proposal**, following #1168: one Go program on [`tsnet`][tsnet], which joins the tailnet as a device of its own, without the Tailscale app. `tern-server` starts it while remote access is on. It ends TLS and copies each connection's bytes to the remote listener. It knows nothing of pairing, sessions, tickets or scopes, so there is one place that authorizes.

### Why a process and not a library

| Reason | Kind |
| --- | --- |
| A Go panic that nobody recovers [ends the whole process][go-panics]. Inside `tern-server` it would end every agent, terminal and the database's writer with it | Confirmed |
| [`libtailscale`][libtailscale] is Go behind a C interface, which needs a C toolchain for each system. The helper needs none: an experiment built it for all three systems on one Mac | Confirmed |
| The part that faces the network holds none of the user's credentials but its own node key | Proposal |
| [`tailscale-rs`][tailscale-rs] has no Funnel, HTTPS certificates or MagicDNS, so Rust alone is not an option yet | Confirmed |

It costs one more program to build, sign and update, 20 to 22 MB on each system (the experiment's files, stripped), and one more hop on the computer. `libtailscale` stays the fallback if a system does not let the process work.

### Starting, stopping and failing

**Proposal.** It follows what tern already does for `tern-server` ([How tern runs it](server.md#how-tern-runs-it)):

- **Start.** Only while remote access is on. It prints one JSON line for each change: the page to sign in, the page to approve, the address, an error. The server shows them in Settings and never logs the pages.
- **Stop.** The server closes its standard input. A helper whose server is gone sees the same and exits, so none is left behind.
- **Restart.** After 1, 2, 4, 8 and 16 seconds while it keeps failing. Then it stays off, and a notice says so.

| What ends | Agents' work | Remote connections | How it comes back | Kind |
| --- | --- | --- | --- | --- |
| The helper crashes | Goes on | Drop. Clients retry by themselves | The server starts it again | Proposal |
| `tern-server` stops | Turns are cut and [recovered](server-orchestration.md#recovery-in-own-mode) at the next start | Drop | tern starts the server again | Confirmed |
| The user quits tern | The server stops with it | Drop until tern is opened | By hand | Confirmed |
| The computer sleeps | Pauses | Drop | When it wakes | Hypothesis |

### Building and shipping it

| | macOS (arm64) | Linux (x86_64) | Windows (x86_64) |
| --- | --- | --- | --- |
| Where it goes (proposal) | `Contents/MacOS`, beside `tern-server` | `/usr/lib/tern-desktop` | Beside `tern-server.exe` |
| Signing (confirmed) | Developer ID, and notarized until March 2027. `scripts/sign-macos-release.sh` signs `tern-server` and the adapter's files by name, so the helper has to be added there and in `scripts/bundle-macos.sh` | The package's signed checksum covers it | No Authenticode signature, like tern itself. The installer's signed checksum covers it |
| To check (hypothesis) | No prompt for the local network or the firewall | It works without root | No firewall or antivirus warning when it starts to listen |

**Proposal** for CI: one Linux job tests the helper and builds it for all three systems when its folder changes. Each release build then packs and starts its own. Go joins the release toolchain, and Tailscale's BSD license joins `licenses/`. The user cannot update the helper alone, so a security fix in Tailscale's client means a tern release the same day.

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

- **Proposal: a list of devices in Settings**, with name, scope and last connection, all of which `auth_sessions` already keeps, and a button that revokes. The call goes to the running server. A revocation another process writes does not close open sockets (confirmed, `invalidated` in `access.rs`).
- **Proposal: signing out on the phone revokes its own session**, through a route on the remote listener that can end the caller's session and no other.
- **Proposal: off means off.** Turning public access or all remote access off stops the helper's listening, which ends every connection through it, and closes the remote listener. It needs a way to open and close that listener while the server runs. Paired sessions stay until revoked, and the switch says so.
- **Proposal: public access has a switch of its own** that says anyone can reach the address and that `reply` lets a device run code on this computer.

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

### Installing on a phone

- **Confirmed:** on iOS a Home Screen app's data is [kept apart from Safari's][webkit-itp].
- **Hypothesis:** so a scanned pairing link opens in Safari, spends its one-time code there, and leaves the installed app without a session. That would make two codes the normal case on an iPhone.
- **Proposal:** a page opened from a link offers to install first and spends the code only when the user asks it to. The installed app takes a typed code.

### Sleep and coming back

- **Confirmed: tern lets an idle computer sleep, and then no route reaches it.** It keeps the computer awake [while agents work](server.md#preventing-idle-sleep), by default only on external power. A thread that waits for an approval does not count, though answering one is a main reason to pick up the phone.
- **Proposal:** a separate choice to stay awake while remote access is on, off by default, that names the cost in battery.
- **Hypothesis:** after the computer wakes, `tsnet` rejoins by itself.
- **Confirmed: the web client reconnects by itself.** It pings every 10 seconds, drops a socket that was silent for 35, and retries after 0.5 to 15 seconds with a new ticket and a new snapshot (`web/src/rpc.ts`). It does not listen for the page becoming visible or the network coming back.
- **Confirmed:** a browser may [freeze or discard][page-lifecycle] a page in the background, and no timer runs then. **Proposal:** the client reconnects at once when the page is visible again or the network returns.
- **Hypothesis:** route 3 is slowest here, since after each return it has to bring up WASM, the relay and the tailnet before the socket.

## Proving it

Everything in this section is a **proposal**, unless marked. Each stage is an issue of its own, opened when the one before it has passed. A stage ends with its results in this page.

| Stage | What it has to show | Stops at |
| --- | --- | --- |
| 1. Shared Go base | Sign-in from tern, kept state, the visitor's true address, start, stop and crash, on macOS, Linux and Windows. A local test control server is enough for most of it | A system where it needs a second install, administrator rights or a CLI |
| 2. Tailnet | The baseline numbers, and the PWA installed, paired and reconnecting through the Tailscale app | Nothing. It is the measure, not a candidate |
| 3. Funnel | Approval without the CLI. Quality on two Korean carriers, on LTE and 5G. The same address after restarts of the helper, tern and the computer, and after an update | [Any reason below](#when-a-route-is-dropped) |
| 4. Tailnet from the PWA | In this order, each before the next: joining from a page, `wss://` and the RPC through it, the first delivery without a server of ours | The first of the three that fails |
| 5. Comparison | One table of the numbers and of the steps a person took | The maintainer chooses |
| 6. Product | The listener that opens and closes while the server runs, devices and revoking, settings and phone screens, packages for three systems | |

An experiment on 2026-12-25 ran such a helper against a local test control server only. It is not in the repository, and nothing has run against a real tailnet or a phone yet.

### What to measure

The same iPhone, Android phone, computer and places for every route, changing the route after each run so the hour of the day does not favor one. The limits that name a file come from what the web client does today. The rest are judgments, to be corrected against stage 2.

| Measure | How | Drop the route when | Why this limit |
| --- | --- | --- | --- |
| First connection | Open the closed, paired PWA until its threads are live. 20 runs on each network | More than 1 in 20 takes over 10 s | The client gives a request 6 s and a socket 10 s, then shows it as offline (`web/src/auth.ts`, `web/src/rpc.ts`) |
| Round trip | 200 small calls on an open socket, 3 times on each network | The 95th percentile is over 1 s | About where a tap stops feeling answered |
| Throughput | A 5 MB image from the server, 10 runs on each network | The median is under 1 Mbit/s | 750 KB then still arrives within the client's 6 s |
| Recovery | Change from Wi-Fi to mobile data, end the helper, wake the computer, return after 10 minutes in the background. 10 runs each | Any run takes over 60 s or needs the user | Noticing a dead socket takes up to 45 s and the longest retry is 15 s (`web/src/rpc.ts`) |
| Memory, computer | The helper with two phones, after 1 hour and after 24 | It uses more than `tern-server` itself, or grows by over 10% between the two | Copying bytes should not cost more than the server |
| Memory, phone | A long thread open for 30 minutes, 3 runs | The system reloads the page in front of the user | This is how a phone shows that a page used too much |
| Battery | 60 minutes on screen at a fixed brightness while a thread streams, 3 runs | It drains over twice what route 1 does | Route 1 is what the user would run otherwise |
| Long run | 24 hours with a thread that streams every 10 minutes, once on each phone | A message is lost or doubled, or a socket stays open but silent | One open report has a `tsnet` connection that [stops carrying data while it stays open][ts-21577] |

### What a simulator can show

Simulators prove behavior. Every number in the table above comes from a real phone.

- **Confirmed:** Apple says simulators run on the Mac and [do not replicate the performance or features of a device][apple-simulated]. Its retired guide adds that a simulator [uses the Mac's network connection][apple-sim-guide] and is no accurate test of memory or network speed.
- **Confirmed:** the Android Emulator sits [behind a virtual router on the computer][emulator-network]. It can [imitate network speeds and battery levels][emulator-controls], but these are settings and not measurements.
- **Hypothesis:** the other entries of this table. Nothing was run for it, and no official page was found on how a simulator suspends a web app or uses battery.

| To check | iOS Simulator | Android Emulator | Real phone |
| --- | --- | --- | --- |
| Pages, pairing, `wss://`, scopes, revoking, turning it off | Yes | Yes | Once, at the end |
| Installing the PWA, and its data apart from Safari's | Yes, [Home Screen web apps can be inspected there][safari-inspect] | Yes | Once, at the end |
| Route 1 with the Tailscale app | No. [An answer on Apple's forum][apple-ne] says it cannot run VPN extensions, read as a search excerpt only | Hypothesis: images with Google Play can install it | Needed |
| Route 3 in the browser | Hypothesis: it starts in the simulator's Safari. That would not show it fits an iPhone's memory | Hypothesis: it starts in Chrome | Needed |
| The visitor's address and the limits | Only the Mac's own | Only the computer's own | Needed, on mobile data |
| Korean carriers, changing from Wi-Fi to mobile data | No | Imitated only | Needed |
| Being frozen or ended in the background | No. The retired guide lists background modes among what is missing | Partly | Needed |
| Memory and battery | No | No | Needed |

### When a route is dropped

**Any route**, if it needs a service tern runs, needs the user to install or run something else on the desktop, loses or doubles a message, or lets anyone between the phone and the computer read the traffic.

**Funnel**, if one of these holds:

- Approval needs the CLI or a policy edited by hand.
- The visitor's true address does not reach the server, so the limits cannot hold.
- The address changes without the user having renamed anything.
- It misses a limit above on either carrier.

**Tailnet from the PWA**, if one of these holds:

- Joining needs an auth key that stays on the phone. Whoever takes it could add devices to the tailnet.
- The user has to sign in to Tailscale on the phone more often than they have to pair again, every 30 days.
- The connection needs changes to Tailscale's network code, beyond a function added to its browser wrapper.
- The first PWA cannot be delivered without a server of ours.
- It misses a limit above on either phone.

**Tailnet** cannot be dropped as the baseline. As a mode of its own it is dropped if the route chosen for phones also serves computers.

| Funnel | Tailnet from the PWA | What follows (proposal) |
| --- | --- | --- |
| Holds | Dropped | A public address, off by default |
| Dropped | Holds | No public address, the PWA joins the tailnet |
| Holds | Holds | The maintainer chooses. Route 3 makes nothing public, and route 2 is far less to maintain |
| Dropped | Dropped | No route for phones. tern stays at today's remote listener behind the user's own proxy |

## Questions for the maintainer

1. If only Funnel holds, may tern ship an address that anyone can reach, off by default?
2. May the project publish the PWA as static files on an outside host such as GitHub Pages? Route 3 most likely needs it. It would be the first thing of tern's that phones load from anywhere but the user's own server.
3. Is a paid Tailscale plan acceptable for people who use tern at work?
4. May a Go program of about 20 MB, and Go in the release builds, come in after stage 1?
5. Should the tailnet mode ship for people who already use the Tailscale app, or stay a baseline?
6. Should tern offer to keep the computer awake while remote access is on?

[apple-ne]: https://developer.apple.com/forums/thread/101663
[apple-sim-guide]: https://developer.apple.com/library/archive/documentation/IDEs/Conceptual/iOS_Simulator_Guide/TestingontheiOSSimulator/TestingontheiOSSimulator.html
[apple-simulated]: https://developer.apple.com/documentation/xcode/running-your-app-on-simulated-or-physical-devices
[connection-types]: https://tailscale.com/docs/reference/connection-types
[emulator-controls]: https://developer.android.com/studio/run/emulator-extended-controls
[emulator-network]: https://developer.android.com/studio/run/emulator-networking-address
[ephemeral]: https://tailscale.com/docs/features/ephemeral-nodes
[funnel]: https://tailscale.com/docs/features/tailscale-funnel
[go-panics]: https://go.dev/ref/spec#Handling_panics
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
[src-dir]: https://github.com/tailscale/tailscale/blob/v1.106.8/tsnet/tsnet.go#L924
[src-ephemeral]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L160
[src-funnel-conn]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/serve.go#L105
[src-listen-funnel]: https://github.com/tailscale/tailscale/blob/v1.106.8/tsnet/tsnet.go#L1608
[src-log-default]: https://github.com/tailscale/tailscale/blob/v1.106.8/tsnet/tsnet.go#L253
[src-no-udp]: https://github.com/tailscale/tailscale/blob/v1.106.8/wgengine/magicsock/magicsock.go#L1597
[src-nologs]: https://github.com/tailscale/tailscale/blob/v1.106.8/envknob/envknob.go#L499
[src-query-feature]: https://github.com/tailscale/tailscale/blob/v1.106.8/client/local/local.go#L1420
[src-store]: https://github.com/tailscale/tailscale/blob/v1.106.8/ipn/store/stores.go#L228
[src-wasm]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L176
[src-wasm-log]: https://github.com/tailscale/tailscale/blob/v1.106.8/cmd/tsconnect/wasm/wasm_js.go#L92
[ssh-console]: https://tailscale.com/docs/features/tailscale-ssh/tailscale-ssh-console
[tailscale-rs]: https://github.com/tailscale/tailscale-rs#unsupported
[ts-20892]: https://github.com/tailscale/tailscale/issues/20892
[ts-21577]: https://github.com/tailscale/tailscale/issues/21577
[ts-22486]: https://github.com/tailscale/tailscale/issues/22486
[tsnet]: https://tailscale.com/docs/features/tsnet
[webkit-itp]: https://webkit.org/tracking-prevention/
