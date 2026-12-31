# CORS, cookies and sign-ins in the browser tab

What tern's browser tab does with CORS, cookies, sign-ins, storage and questions, beside the browsers a person has. The tab uses each system's own web view, WebKit on macOS (`WKWebView`) and Linux (WebKitGTK) and Chromium on Windows (WebView2), so the same page can behave differently. The plan to close the gaps is #1695. Its first step (#1696) measured them, and the second (#1697) gave pages their windows and tabs ([Windows and tabs a page opens](#windows-and-tabs-a-page-opens)). The third (#1698) is about the [cookies of another site](#cookies-of-another-site).

## Who can read a saved sign-in

**Linux.** [WebKitGTK in tern](../crates/preview-view/src/host/linux/storage.rs) keeps persistent cookies in `$XDG_DATA_HOME/tern/preview/cookies.sqlite` for the original profile. A named profile uses `preview-<id>` in place of `preview`. The cache has the same folder name under `$XDG_CACHE_HOME/tern`. The two roots default to `~/.local/share` and `~/.cache`. Private tabs use an ephemeral session.

The cookies are **unencrypted**. A test with WebKitGTK 2.54.6 found the value of a made-up persistent cookie in plain text in the SQLite file after exit. A program running as you can read it. On a drive with Unix permissions, tern creates both profile folders with mode `0700` and tightens existing folders the first time it opens that profile, before handing them to WebKit. Other ordinary users cannot enter them, even if the file itself is `0644`. This leaves the files in place. A profile you have yet to reopen can still have the old permissions. Where the drive cannot keep that mode, tern logs a warning and other users may be able to read the data.

In the [#1809](https://github.com/terndotdev/tern/issues/1809) check, a loopback site set a synthetic persistent cookie in original and named profiles. With umask `022` a second unprivileged UID in a Linux user namespace could read the old `0644` file through `0755` folders. After restart with the fix, the same read failed with `EACCES` on the same file. With `077` the read failed both times. In all four cases the site received the cookie again without setting it again. Fresh profiles also had `0700` data and cache folders under both masks.

**Files beside the profiles.** In [tern's data folder](../crates/core/src/dirs.rs), [the profile list](../crates/preview/src/profiles.rs) (`preview-profiles.json`) holds labels, IDs, the selection and pending removals. [Certificate exceptions](../crates/preview/src/access/certificates.rs) (`preview-certificates.json` or `preview-certificates-<id>.json`) pair hosts with leaf certificates. Neither holds cookies. Both are written through temporary files outside the profile folders. On Linux their modes depend on the umask, so another user who can traverse the enclosing folders may be able to read those names and hosts.

**macOS.** [tern](../crates/preview-view/src/host/mac.rs) uses the default [WebKit store](https://developer.apple.com/documentation/webkit/wkwebsitedatastore), an identified store per named profile on macOS 14 or later and a nonpersistent one for private tabs. [WebKit's Cocoa implementation](https://github.com/WebKit/WebKit/blob/main/Source/WebKit/UIProcess/WebsiteData/Cocoa/WebsiteDataStoreCocoa.mm) places persistent data under the user's Library, normally closed to other users. The exact location depends on the app and its container. This was a code review only. File permissions, access by another account and encryption were not measured on a Mac.

**Windows.** [tern](../crates/preview-view/src/host/windows.rs) gives WebView2 `%LOCALAPPDATA%\tern\preview` for the original profile and [a separate folder](../crates/preview-view/src/host/webview_folder.rs) under `%LOCALAPPDATA%\tern` for each named profile. In the [#1702](https://github.com/terndotdev/tern/issues/1702) check on Windows 11 with WebView2 159.0.4402.78, a scratch original profile's cookie file granted read access to the test user, a system or administrator principal and a Windows capability. No read grant appeared for Everyone, Authenticated Users or the built-in Users group. The check did not test another account's effective access, the usual installation location or named profiles. The test value did not appear literally in the file, which alone cannot establish encryption.

## The test site

```sh
node scripts/sign-in-site.mjs
```

It prints an address for HTTP and one for HTTPS. Open either in any browser, or in tern's tab, and press what to try. Each row says what happened, with ✓ for what a page hopes for, ✗ for what it does not and – for what cannot be judged. Ctrl-C closes it.

- **Two sites:** the app is on `localhost`. Its API is on another port of `localhost`, which is the same site, and on `127.0.0.1`, which browsers take for another one. `127.0.0.1` also plays the sign-in provider, whose only person is made up: nothing on the site takes a password.
- **Loopback alone:** nobody else on the network reaches it. To try an API on an address of the local network, pass `--lan` with an address that something else forwards to the site's API, on the second of its four ports.
- **A certificate of its own:** it signs one when it starts and keeps the key in memory. It adds nothing to what the system trusts, so every browser warns or refuses.
- **What it tries:** `scripts/sign-in-site/page/cases.mjs` lists the cases, and `page/steps.mjs` does them.

## Measuring

`scripts/measure-sign-ins.mjs` does every case in the tab and in other browsers, and prints the tables below. It works the tab through the example `browser_probe` of `tern-preview-view`, which opens the tab of the app, not a bare web view, since what tern sets on it changes what happens.

```sh
scripts/cargo-slot cargo build -p tern-preview-view --example browser_probe --locked
node scripts/measure-sign-ins.mjs --probe target/debug/examples/browser_probe
```

- **On a person's computer** it measures the tab alone, and only on macOS: its window never shows, its pages store nothing, and it asks for nothing. WebKit and AppKit leave a list of rules and a settings file of their own in `~/Library` under the name `io.github.terndotdev.browser-probe`, as for any program, with nothing of the pages in them. The rest is not measured: what is there after a restart, the questions, and other browsers.
- **On a computer to throw away,** such as a CI runner, where `CI` or `GITHUB_ACTIONS` is `true`, or with `--disposable`, it measures all of it. WebKit on macOS keeps what pages store in the real `~/Library` whatever `HOME` says, the questions show on the screen, and Safari has one profile, the person's.
- **What a runner needs:** on Linux the libraries of `scripts/ci-gpui-packages.sh`, a desktop such as Xvfb with a window manager and a D-Bus session, Vulkan (`mesa-vulkan-drivers`), TLS for WebKitGTK (`glib-networking`), and user namespaces for WebKitGTK's sandbox, which Ubuntu 24.04 holds back (`kernel.apparmor_restrict_unprivileged_userns=0`). For GNOME Web, `epiphany-browser` and `webkit2gtk-driver`. On macOS `sudo safaridriver --enable`. GitHub's images have Chrome and Edge with their drivers. Give a second run on one computer other ports (`--port`), so nothing a browser kept of the first is there.
- **Other browsers:** `--browsers chrome,edge,safari,gnome-web`, each through its WebDriver, which has to be installed. Safari and GNOME Web run apart from their usual selves under WebDriver, which also says yes to a camera and a microphone for the person. So what needs no press is measured in the browser as a person starts it, over HTTP. What needs one is measured under WebDriver, and so is HTTPS, where nothing else lets the certificate through.
- **GNOME Web 46's WebDriver cannot press,** so a script presses there, which GNOME Web does not count as a person's press.
- **HTTPS in the tab:** tern has no way past a certificate it does not trust, so the probe lets the site's own through by itself, once it saw that tern refuses it. On Windows a switch of WebView2 does, which goes in the machine's policy for as long as this runs: WebView2 takes no switch from its environment where an administrator runs it, as on a runner.
- **Camera and microphone:** a runner has neither. Chromium and the tab on Linux get made-up ones, and ask or refuse as with real ones. Safari and GNOME Web, as a person starts them, have none to ask about. On macOS the tab gets none either: with a made-up one WebKit no longer looks whether the app may use a real one. There the probe runs from a bundle with tern's own `Info.plist` and hardened runtime, which say what tern may ask for, and on a runner `open` starts it as the Finder starts tern. Started by a shell it could use the camera and the microphone, since macOS lets a program do what the one that started it may.
- **`--only`** takes the cases to try, by their ids, as a later step does before and after its change. What a case needs, such as a cookie an earlier one sets, is tried with it. `--json` keeps the results, and `--table` makes the tables of several such files. A cell where runs differ says each.
- **A press** in the tab is made as an agent makes it (`preview_act`), which WebKit counts as a person's, after the page got the keys as a person's press gives them. On Windows the press goes through WebView2's DevTools as a person's, so what a person gets is measured whatever tern tells WebView2 of an agent's (`crates/preview-view/src/host/windows/scripts.rs`). Where a browser does not count a press, the cell says so, and a failure after it is not judged.
- **A closed tab:** tern's is closed before the next one opens, as when a person closes the last tab. Another browser ends with its last tab, so there the next one opens first.

No CI job runs this. It takes a few minutes for each browser, and what it finds changes with the engine rather than with tern.

## Results

<!-- `node scripts/measure-sign-ins.mjs --table <file>...` prints all from "### macOS" to the last "Measured on". -->

Measured on GitHub's runners, each four times with the same results but for one cell, which says both. Google's sign-in page was opened once by each browser, as far as it asks who signs in: nobody signed in, and whether Google refuses a browser later is not known.

The names under Cookies are the cookies' `SameSite`: `unmarked` has none, `None` has `Secure` with it, `Insecure` is a `None` without it, and `Partitioned` is a `None` that also says so. ✓ is what a page hopes for, ✗ is not, and – cannot be judged. "No answer in 10 s" means the measurement stopped waiting. It cannot tell whether a prompt appeared.

### macOS

| | tern | Safari | Chrome |
| --- | --- | --- | --- |
| **HTTPS** | | | |
| A page whose certificate is its own | ✗ refused | ✗ did not open by itself | ✗ "Privacy error" came in its place |
| **CORS** | | | |
| An API on another port of `localhost` | ✓ read | ✓ read | ✓ read |
| An API on `127.0.0.1` | ✓ read | ✓ read | ✓ read |
| An API on an address of the local network | ✓ read | ✓ read | ✓ read |
| An API on `http://localhost`, from an HTTPS page | ✗ refused | ✗ refused | ✓ read |
| A request that needs a preflight | ✓ read | ✓ read | ✓ read |
| A request with `credentials: "include"` | ✓ read | ✓ read | ✓ read |
| An API that does not allow the page | ✓ refused | ✓ refused | ✓ refused |
| **Cookies** | | | |
| Set and read by the page's own site | HTTP: ✗ unmarked, Lax, Strict, Insecure<br>HTTPS: ✓ unmarked, Lax, Strict, None, Insecure, Partitioned | HTTP: ✗ unmarked, Lax, Strict, Insecure<br>HTTPS: ✓ unmarked, Lax, Strict, None, Insecure, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| The same, read on another port of `localhost` | HTTP: ✗ unmarked, Lax, Strict, Insecure<br>HTTPS: ✓ unmarked, Lax, Strict, None, Insecure, Partitioned | HTTP: ✗ unmarked, Lax, Strict, Insecure<br>HTTPS: ✓ unmarked, Lax, Strict, None, Insecure, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| Set and read by another site, open as the page | HTTP: ✗ unmarked, Lax, Strict, Insecure<br>HTTPS: ✓ unmarked, Lax, Strict, None, Insecure, Partitioned | HTTP: ✗ unmarked, Lax, Strict, Insecure<br>HTTPS: ✓ unmarked, Lax, Strict, None, Insecure, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| That site's, sent with a request to it | ✗ none | ✗ none | ✓ None |
| That site's, sent with an `<iframe>` of it | ✗ none | ✗ none | ✓ None |
| Set by another site's answer to a request | HTTP: ✗ none<br>HTTPS: ✗ Partitioned | HTTP: ✗ none<br>HTTPS: ✗ Partitioned | ✓ None, Partitioned |
| Set by another site in an `<iframe>` | HTTP: ✗ none<br>HTTPS: ✗ Partitioned | HTTP: ✗ none<br>HTTPS: ✗ Partitioned | ✓ None, Partitioned |
| **Sign-ins** | | | |
| By redirect | HTTP: ✓ signed in, with the app's unmarked, Lax, Insecure back<br>HTTPS: ✓ signed in, with the app's unmarked, Lax, None, Insecure, Partitioned back | HTTP: ✓ signed in, with the app's unmarked, Lax, Insecure back<br>HTTPS: ✓ signed in, with the app's unmarked, Lax, None, Insecure, Partitioned back | ✓ signed in, with the app's unmarked, Lax, None, Partitioned back |
| By redirect, with form POSTs | HTTP: ✓ signed in, with the app's unmarked, Insecure back<br>HTTPS: ✓ signed in, with the app's unmarked, None, Insecure, Partitioned back | HTTP: ✓ signed in, with the app's unmarked, Insecure back<br>HTTPS: ✓ signed in, with the app's unmarked, None, Insecure, Partitioned back | ✓ signed in, with the app's unmarked, None, Partitioned back |
| In a window that answers with `postMessage` | ✗ opened in the tab itself, so the page that asked is gone | ✓ answered | ✓ answered |
| The same, with form POSTs | ✗ nothing came back, with the tab at about:blank | ✓ answered | ✓ answered |
| In a window that closes itself | ✗ opened in the tab itself, so the page that asked is gone | ✓ closed, and the page is signed in | ✓ closed, and the page is signed in |
| The same, with form POSTs | ✗ nothing came back, with the tab at about:blank | ✓ closed, and the page is signed in | ✓ closed, and the page is signed in |
| In an `<iframe>` | ✗ answered, but none of its own cookies came, so it does not know the person | ✗ answered, but none of its own cookies came, so it does not know the person | ✓ answered, and knew the person |
| The same, with form POSTs | ✗ answered, but none of its own cookies came, so it does not know the person | ✗ answered, but none of its own cookies came, so it does not know the person | ✓ answered, and knew the person |
| A link with `target="_blank"` | ✗ opened in the tab itself, so the page that asked is gone | ✓ opened in a tab of its own | ✓ opened in a tab of its own |
| A window nobody pressed for | ✗ opened in the tab itself, so the page that asked is gone | ✓ no window opened | ✓ no window opened |
| **Kept** | | | |
| Stored by the page | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after a reload | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after the tab was closed | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | HTTP: – not measured: no program closes a tab of it as a person has it<br>HTTPS: – not measured: under WebDriver it starts with nothing kept | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after a restart | HTTP: ✓ cookie, localStorage, IndexedDB, service worker<br>HTTPS: ✓ cookie, localStorage, IndexedDB, service worker, in another run ✗ localStorage, IndexedDB, service worker | HTTP: ✓ cookie, localStorage, IndexedDB, service worker<br>HTTPS: – not measured: under WebDriver it starts with nothing kept | ✓ cookie, localStorage, IndexedDB, service worker |
| **Questions** | | | |
| Location | ✗ refused | – no answer in 10 s | – not refused, but no position came |
| Camera | ✗ not there | – this computer has no camera | – no answer in 10 s |
| Microphone | ✗ not there | – no answer in 10 s | – no answer in 10 s |
| Writing the clipboard | ✓ allowed | ✓ allowed | ✓ allowed |
| Reading the clipboard | ✗ refused | ✓ allowed | – no answer in 10 s |
| Notifications | ✗ refused | – no answer in 10 s | – no answer in 10 s |
| Passkeys, as the page is told | – there, but this computer has none of its own | – there, but this computer has none of its own | – there, but this computer has none of its own |
| Making a passkey | ✗ refused | – no answer in 10 s | – no answer in 10 s |
| **Names itself** | | | |
| User agent | – Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Safari/605.1.15 | – Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.2 Safari/605.1.15 | – Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36 |
| Google's sign-in page | ✓ opened, and asks who signs in | ✓ opened, and asks who signs in | ✓ opened, and asks who signs in |

Measured on macOS 26.7.3, 2026-12-29: tern WebKit 21624.5.1.11.3 (4 runs), Safari 27.2 (4 runs), Chrome 159.0.8154.59 (4 runs).

### Linux

| | tern | GNOME Web | Chrome |
| --- | --- | --- | --- |
| **HTTPS** | | | |
| A page whose certificate is its own | ✗ refused | ✗ did not open by itself | ✗ "Privacy error" came in its place |
| **CORS** | | | |
| An API on another port of `localhost` | ✓ read | ✓ read | ✓ read |
| An API on `127.0.0.1` | ✓ read | ✓ read | ✓ read |
| An API on an address of the local network | ✓ read | ✓ read | ✓ read |
| An API on `http://localhost`, from an HTTPS page | ✗ refused | ✗ refused | ✓ read |
| A request that needs a preflight | ✓ read | ✓ read | ✓ read |
| A request with `credentials: "include"` | ✓ read | ✓ read | ✓ read |
| An API that does not allow the page | ✓ refused | ✓ refused | ✓ refused |
| **Cookies** | | | |
| Set and read by the page's own site | HTTP: ✗ unmarked, Lax, Strict<br>HTTPS: ✓ unmarked, Lax, Strict, None, Partitioned | HTTP: ✗ unmarked, Lax, Strict<br>HTTPS: ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| The same, read on another port of `localhost` | HTTP: ✗ unmarked, Lax, Strict<br>HTTPS: ✓ unmarked, Lax, Strict, None, Partitioned | HTTP: ✗ unmarked, Lax, Strict<br>HTTPS: ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| Set and read by another site, open as the page | HTTP: ✗ unmarked, Lax, Strict<br>HTTPS: ✓ unmarked, Lax, Strict, None, Partitioned | HTTP: ✗ unmarked, Lax, Strict<br>HTTPS: ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| That site's, sent with a request to it | HTTP: ✗ none<br>HTTPS: ✓ None, Partitioned | ✗ none | ✓ None |
| That site's, sent with an `<iframe>` of it | HTTP: ✗ none<br>HTTPS: ✓ None, Partitioned | ✗ none | ✓ None |
| Set by another site's answer to a request | HTTP: ✗ none<br>HTTPS: ✓ None, Partitioned | ✗ none | ✓ None, Partitioned |
| Set by another site in an `<iframe>` | HTTP: ✗ none<br>HTTPS: ✓ None, Partitioned | ✗ none | ✓ None, Partitioned |
| **Sign-ins** | | | |
| By redirect | HTTP: ✓ signed in, with the app's unmarked, Lax back<br>HTTPS: ✓ signed in, with the app's unmarked, Lax, None, Partitioned back | HTTP: ✓ signed in, with the app's unmarked, Lax back<br>HTTPS: ✓ signed in, with the app's unmarked, Lax, None, Partitioned back | ✓ signed in, with the app's unmarked, Lax, None, Partitioned back |
| By redirect, with form POSTs | HTTP: ✗ signed in, but with none of the app's own cookies back<br>HTTPS: ✓ signed in, with the app's None, Partitioned back | HTTP: ✗ signed in, but with none of the app's own cookies back<br>HTTPS: ✓ signed in, with the app's None, Partitioned back | ✓ signed in, with the app's unmarked, None, Partitioned back |
| In a window that answers with `postMessage` | ✗ no window opened | ✓ answered, after a press the browser did not count as a person's | ✓ answered |
| The same, with form POSTs | ✗ opened in the tab itself, so the page that asked is gone | ✓ answered, after a press the browser did not count as a person's | ✓ answered |
| In a window that closes itself | ✗ no window opened | ✓ closed, and the page is signed in, after a press the browser did not count as a person's | ✓ closed, and the page is signed in |
| The same, with form POSTs | ✗ opened in the tab itself, so the page that asked is gone | ✓ closed, and the page is signed in, after a press the browser did not count as a person's | ✓ closed, and the page is signed in |
| In an `<iframe>` | HTTP: ✗ answered, but none of its own cookies came, so it does not know the person<br>HTTPS: ✓ answered, and knew the person | ✗ answered, but none of its own cookies came, so it does not know the person | ✓ answered, and knew the person |
| The same, with form POSTs | HTTP: ✗ answered, but none of its own cookies came, so it does not know the person<br>HTTPS: ✓ answered, and knew the person | ✗ answered, but none of its own cookies came, so it does not know the person | ✓ answered, and knew the person |
| A link with `target="_blank"` | ✗ opened in the tab itself, so the page that asked is gone | – nothing opened, after a press the browser did not count as a person's | ✓ opened in a tab of its own |
| A window nobody pressed for | ✓ no window opened | ✗ opened in a window that can answer the page | ✓ no window opened |
| **Kept** | | | |
| Stored by the page | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after a reload | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after the tab was closed | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | HTTP: – not measured: no program closes a tab of it as a person has it<br>HTTPS: – not measured: under WebDriver it starts with nothing kept | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after a restart | ✓ cookie, localStorage, IndexedDB, service worker | HTTP: ✓ cookie, localStorage, IndexedDB, service worker<br>HTTPS: – not measured: under WebDriver it starts with nothing kept | ✓ cookie, localStorage, IndexedDB, service worker |
| **Questions** | | | |
| Location | ✗ refused | – no answer in 10 s | – not refused, but no position came |
| Camera | ✗ refused | – this computer has no camera | – no answer in 10 s |
| Microphone | ✗ refused | – this computer has no microphone | – no answer in 10 s |
| Writing the clipboard | ✓ allowed | – refused, after a press the browser did not count as a person's | ✓ allowed |
| Reading the clipboard | ✗ refused | – refused, after a press the browser did not count as a person's | – no answer in 10 s |
| Notifications | ✗ refused | – refused, after a press the browser did not count as a person's | – no answer in 10 s |
| Passkeys, as the page is told | ✗ not there | ✗ not there | – there, but this computer has none of its own |
| Making a passkey | ✗ not there | – not there, after a press the browser did not count as a person's | – no answer in 10 s |
| **Names itself** | | | |
| User agent | – Mozilla/5.0 (X11; Ubuntu; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/60.5 Safari/605.1.15 | – Mozilla/5.0 (X11; Ubuntu; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/60.5 Safari/605.1.15 | – Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36 |
| Google's sign-in page | ✓ opened, and asks who signs in | ✓ opened, and asks who signs in | ✓ opened, and asks who signs in |

Measured on Linux (Ubuntu 24.04.5 LTS), 2026-12-29: tern WebKitGTK 2.52.6 (4 runs), GNOME Web 46.5 (4 runs), Chrome 158.0.8127.88 (4 runs). What another site sets in tern is from after #1698 (6 runs). Before it none was kept.

### Windows

| | tern | Edge | Chrome |
| --- | --- | --- | --- |
| **HTTPS** | | | |
| A page whose certificate is its own | ✗ refused | ✗ "Privacy error" came in its place | ✗ "Privacy error" came in its place |
| **CORS** | | | |
| An API on another port of `localhost` | ✓ read | ✓ read | ✓ read |
| An API on `127.0.0.1` | ✓ read | ✓ read | ✓ read |
| An API on an address of the local network | ✓ read | ✓ read | ✓ read |
| An API on `http://localhost`, from an HTTPS page | ✓ read | ✓ read | ✓ read |
| A request that needs a preflight | ✓ read | ✓ read | ✓ read |
| A request with `credentials: "include"` | ✓ read | ✓ read | ✓ read |
| An API that does not allow the page | ✓ refused | ✓ refused | ✓ refused |
| **Cookies** | | | |
| Set and read by the page's own site | ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| The same, read on another port of `localhost` | ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| Set and read by another site, open as the page | ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned | ✓ unmarked, Lax, Strict, None, Partitioned |
| That site's, sent with a request to it | ✓ None | HTTP: ✓ None<br>HTTPS: ✓ unmarked, None | ✓ None |
| That site's, sent with an `<iframe>` of it | ✓ None | HTTP: ✓ None<br>HTTPS: ✓ unmarked, None | ✓ None |
| Set by another site's answer to a request | ✓ None, Partitioned | ✓ None, Partitioned | ✓ None, Partitioned |
| Set by another site in an `<iframe>` | ✓ None, Partitioned | ✓ None, Partitioned | ✓ None, Partitioned |
| **Sign-ins** | | | |
| By redirect | ✓ signed in, with the app's unmarked, Lax, None, Partitioned back | ✓ signed in, with the app's unmarked, Lax, None, Partitioned back | ✓ signed in, with the app's unmarked, Lax, None, Partitioned back |
| By redirect, with form POSTs | ✓ signed in, with the app's unmarked, None, Partitioned back | ✓ signed in, with the app's unmarked, None, Partitioned back | ✓ signed in, with the app's unmarked, None, Partitioned back |
| In a window that answers with `postMessage` | ✗ opened in the tab itself, so the page that asked is gone | ✓ answered | ✓ answered |
| The same, with form POSTs | ✗ opened in the tab itself, so the page that asked is gone | ✓ answered | ✓ answered |
| In a window that closes itself | ✗ opened in the tab itself, so the page that asked is gone | ✓ closed, and the page is signed in | ✓ closed, and the page is signed in |
| The same, with form POSTs | ✗ opened in the tab itself, so the page that asked is gone | ✓ closed, and the page is signed in | ✓ closed, and the page is signed in |
| In an `<iframe>` | ✓ answered, and knew the person | ✓ answered, and knew the person | ✓ answered, and knew the person |
| The same, with form POSTs | ✓ answered, and knew the person | ✓ answered, and knew the person | ✓ answered, and knew the person |
| A link with `target="_blank"` | ✗ opened in the tab itself, so the page that asked is gone | ✓ opened in a tab of its own | ✓ opened in a tab of its own |
| A window nobody pressed for | ✗ opened in the tab itself, so the page that asked is gone | ✓ no window opened | ✓ no window opened |
| **Kept** | | | |
| Stored by the page | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after a reload | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after the tab was closed | ✓ cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after a restart | ✓ cookie, localStorage, IndexedDB, service worker | ✓ cookie, localStorage, IndexedDB, service worker | ✓ cookie, localStorage, IndexedDB, service worker |
| **Questions** | | | |
| Location | ✗ refused | – not refused, but no position came | – not refused, but no position came |
| Camera | ✗ refused | – no answer in 10 s | – no answer in 10 s |
| Microphone | ✗ refused | – no answer in 10 s | – no answer in 10 s |
| Writing the clipboard | ✓ allowed | ✓ allowed | ✓ allowed |
| Reading the clipboard | ✗ refused | – no answer in 10 s | – no answer in 10 s |
| Notifications | ✗ refused | – no answer in 10 s | – no answer in 10 s |
| Passkeys, as the page is told | – there, but this computer has none of its own | – there, but this computer has none of its own | – there, but this computer has none of its own |
| Making a passkey | – no answer in 10 s | – no answer in 10 s | – no answer in 10 s |
| **Names itself** | | | |
| User agent | – Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.0.0 Safari/537.36 Edg/158.0.0.0 | – Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36 Edg/159.0.0.0 | – Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36 |
| Google's sign-in page | ✓ opened, and asks who signs in | ✓ opened, and asks who signs in | ✓ opened, and asks who signs in |

Measured on Windows 10.0.26100, 2026-12-29: tern WebView2 158.0.4370.61 (4 runs), Edge 159.0.4402.55 (4 runs), Chrome 159.0.8154.59 (4 runs).

## What makes the difference

Each difference is the engine's own, or something tern can change with the API named. *Measured* is what the tables show, or a trial that is named, *read* is what the code or the engine's documentation says, and *supposed* is neither.

### Windows and tabs a page opens

The tables above are from before #1697, when no sign-in in a window worked in tern on any system and all of them did in Safari, Edge, Chrome and GNOME Web. *Measured.* The window's address loaded in the tab itself on macOS and Windows, with the page that asked gone, and nothing opened on Linux. A link with `target="_blank"` loaded in the tab itself everywhere, and a window nobody pressed for took the tab with it on macOS and Windows.

Since #1697 all six cases work on macOS, Linux and Windows: the four sign-ins in a window, with form POSTs and without, the link, which opens in a tab of its own, and the window nobody pressed for, which does not open. *Measured.*

Measured over HTTP and HTTPS, 2026-12-30, with the same results each time: macOS 27.3.1 (WebKit 22626.1.17.11.7, four runs), Ubuntu 24.04 (WebKitGTK 2.52.6, two runs) and Windows Server 2025 (WebView2 158.0.4370.61, three runs).

What opens is one rule for every system (`crates/preview/src/opening.rs`, [ui](ui.md)). What each engine adds is in its `host/`:

- **macOS:** `webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:` gives back a web view made with the configuration it is handed, which ties the two pages together. `WKPreferences.javaScriptCanOpenWindowsAutomatically` is on for an app and tern turns it off, so WebKit asks only after a press. *Measured,* also for a link and a form that a script sends late. WebKit takes every script of the app's for a press, also what a timer or a request of it does soon after. So tern notes which scripts are none, an agent's hover and `preview_evaluate`, and opens nothing for them until somebody presses (`Presses`). One press opens any number of windows in WebKit, *measured,* so tern stops at four in a tab.
- **Linux:** the `create` signal gives back a view made with `related-view`, and `ready-to-show` says how large it should be. `javascript-can-open-windows-automatically` is off, and scripts that are no press are told apart as on macOS. The window is drawn as a tab is, from a display of tern's own.
- **Windows:** `NewWindowRequested` waits while tern makes a web view from the same environment and hands it over with `SetNewWindow`. tern hears the event beside wry, which does not hand on `IsUserInitiated`. An agent's press runs with `userGesture`, without which WebView2 takes it for nobody's.
- **What the engines do not say** is in [ui](ui.md): on Windows a sign-in that calls `window.open` with neither a name nor features gets a tab that cannot answer.

### Cookies of another site

| | tern | The system's browser | Chrome |
| --- | --- | --- | --- |
| macOS | None is sent, over HTTP or HTTPS | Safari: the same | Sent |
| Linux | Over HTTPS, sent when the site set them while it was open itself. Those it sets from inside another site's page are kept, and sent, while a page that is being developed is open | GNOME Web: none is sent | Sent, and kept |
| Windows | Sent, and kept | Edge: the same | Sent, and kept |

*Measured.* Chromium sends and keeps those with `SameSite=None; Secure` alone, and Edge also sent `unmarked` ones over HTTPS.

- **macOS:** WebKit's tracking prevention holds them all back, on `localhost` as anywhere ([WebKit](https://webkit.org/tracking-prevention/)). There is no public API for one web view. *Read* in the macOS 27.3 SDK, whose only setting, `WKHTTPCookieStore.setCookiePolicy`, takes all cookies or none and starts with all. The `Info.plist` key `NSCrossWebsiteTrackingUsageDescription` is for a switch in the system's settings, which a Mac [did not show](https://bugs.webkit.org/show_bug.cgi?id=220190) in 2020. Whether one does now is not known.
	- **In the console:** tern writes one line in a page's own console when WebKit held back the cookies of a frame in it, at most once in a page, also in a window the page opened (`crates/preview-view/src/host/mac/cookies.rs`). It does so only where that is certain: WebKit has a `Secure` cookie for the frame's address that is neither `Lax`, `Strict` nor `Partitioned`, the frame is over HTTPS and of another site, and it has no access to its cookies. The page can read neither the line nor how it came, and nothing in it counts as pressed for that. *Measured* in a trial. WebKit takes a cookie without `SameSite` for `None` and tells an app the same, so the line comes for such a one as well, which Chromium would hold back too.
	- **What the console does not say:** a cookie that another site sets from inside the page is dropped without a word, since WebKit takes `Set-Cookie` out of the answers it shows an app. So is one held back from a request of a script: whether the request asked for cookies is seen only by changing the page's own `fetch` and `XMLHttpRequest`, which the page could tell. *Measured* in a trial for the first, *read* for the second.
	- **What works instead:** cookies the server sets as `Partitioned` (below), or an app and an API on one site, such as two ports of `localhost`, or a development server that passes requests on to the API.
- **Linux:** `webkit_cookie_manager_set_accept_policy` starts with `NO_THIRD_PARTY`, which keeps nothing another site sets from inside a page. `ALWAYS` keeps those with `SameSite=None; Secure` over HTTPS, also from an API over HTTPS in a page of `http://localhost`. *Measured.*
	- **When tern allows them:** while a tab shows a page of `localhost`, loopback or the private network (`tern_preview::servers::is_local_url`), and not otherwise (`crates/preview-view/src/host/linux/storage.rs`).
	- **A window the page opens** counts as a tab does, and shares its cookies either way. *Measured.*
	- **Why not always:** it would let a site that a person never opened follow them through all the others, which GNOME Web and the tab as it was do not. Most of what a tab opens besides a page being developed is the web at large, where nobody looks for a missing cookie.
	- **What that leaves open:** WebKitGTK has one policy for the whole session, not one for each page. So while a page being developed is open, the pages of other tabs keep such cookies as well. What was kept stays when the policy goes back, and is sent from any page until tern quits. *Measured.*
	- **After a restart** WebKitGTK sends another site none of the cookies it kept, with either policy, until the site sets them again. Opened itself, the site gets them. *Measured,* and why is not known. Neither policy removes a cookie or a sign-in that is there, *measured* over a restart with each.
	- **Tracking prevention** (`webkit_network_session_set_itp_enabled`) is off, and tern leaves it so. GNOME Web is *supposed* to turn it on.
- **Windows:** nothing to change. `PreferredTrackingPreventionLevel` of the profile is at its default, which let them all through here.
- **`Partitioned` cookies** are the one kind of another site's that comes back in WebKit on macOS, over HTTPS and inside the same page's site alone. A server can set its cookies so (`Set-Cookie: session=...; Path=/; Secure; SameSite=None; Partitioned`), and Chromium takes them too. WebKitGTK 2.52 treats them as any other of another site's. *Measured.*

### `http://localhost`

- **`Secure` cookies:** WebKit refuses them there on macOS 26.7.3 and in WebKitGTK 2.52, in Safari and GNOME Web too, where Chromium takes them. *Measured.* So a `SameSite=None; Secure` cookie, the only kind Chromium sends to another site, does not exist there. WebKit on macOS 27.3.1 takes them, *measured* in a trial on a Mac. Nothing in tern changes it: a page over HTTPS does.
- **An answer by form POST,** as SAML and `response_mode=form_post` send, brings none of the app's cookies back on Linux over HTTP, since WebKitGTK holds back a cookie without `SameSite` as it does a `Lax` one. The sign-in cannot check its `state` then. *Measured,* the same in GNOME Web. The others send `unmarked` ones.
- **From an HTTPS page** WebKit refuses a request to `http://localhost` as mixed content, on macOS and Linux and in Safari and GNOME Web too. Chromium allows it. *Measured.* No public API changes it.

### A certificate of its own

The following measurements of certificates and questions describe step 1, before [the changes to the tab](#the-tabs-questions-after-step-1).

tern refuses the page on every system, with no way on. *Measured.* The other browsers show a warning that a person can pass. What changes it is tern's:

- macOS: `webView:didReceiveAuthenticationChallenge:completionHandler:`. Its challenge is a stand-in of WebKit's that `msg_send!` refuses in a debug build (`examples/browser_probe/engine.rs`).
- Linux: `webkit_network_session_allow_tls_certificate_for_host`.
- Windows: `ServerCertificateErrorDetected`.

The probe lets the test site's pages into the tab by the first two, *measured.*

### Questions

- **Location:** tern refuses it on every system. *Measured.* Safari and GNOME Web wait for the person, and Edge and Chrome did not refuse it on Windows. On macOS WebKit refuses it for an app that does not answer `webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:`, which is there from macOS 27 on and *supposed* to need `NSLocationUsageDescription` and `com.apple.security.personal-information.location` as well. Elsewhere tern itself says no, to `permission-request` on Linux and `PermissionRequested` on Windows.
- **Camera and microphone:** on Linux and Windows tern says no by the same signal and event. On macOS a page has no `navigator.mediaDevices` at all, because tern's `Info.plist` gives no reason for them. *Measured,* and in a trial with two bundles they were there once it did. It takes:
	- `NSCameraUsageDescription` and `NSMicrophoneUsageDescription` in `scripts/bundle-macos.sh`.
	- The entitlements of the hardened runtime for them, `com.apple.security.device.camera` and `com.apple.security.device.audio-input` ([Apple](https://developer.apple.com/documentation/security/hardened-runtime)).
	- `webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:`, or WebKit asks by itself.
- **Reading the clipboard:** refused on every system, on Linux and Windows by the same signal and event. *Measured.* On macOS WebKit refuses it, and why is not known.
- **Writing the clipboard** works on every system after a press. *Measured.*
- **Notifications** are refused on every system. *Measured.*

### The tab's questions after step 1

**How far an answer goes.** A tab asks for its committed HTTP or HTTPS origin. The tab's own UI takes the answer. A script, a page dialog and a tool cannot grant it. The choice belongs to one profile until quit or profile removal. A certificate exception keeps the host and exact public leaf in a file per profile. Incognito keeps both decisions in memory until its last tab and window close. It covers HTTPS and WSS on all ports. The engine must identify an eligible error. A reported revocation always fails. This does not add a system trust anchor or perform independent online revocation checks.

**Measured again on Linux.** WebKitGTK 2.54.6, an isolated Xvfb display, the loopback test site, mock capture devices and a synthetic clipboard. Before this change the probe refused the site's own certificate, camera, microphone, location, clipboard read and notifications. Writing the clipboard worked. The probe used the tab menu and, with no tabs open, the browser data row from settings. Pointer presses in the virtual display chose the actions and confirmed or cancelled the dialog.

- The page waited for approval, then loaded again and after a restart, and opened a secure WebSocket. A replacement certificate prompted again. Cancelling the dialog and clearing only the HTTP cache both retained the exception, cookies and local storage. Clearing site data and waiting for the network process to exit blocked both the original page and its socket until another approval. This also worked with no tab open.
- Camera, microphone and reading the clipboard followed both choices. Camera and clipboard read followed the same choice on a second request without a question. Reading used a pointer press in the virtual display. A scripted press could still be refused. Denying location gave a refusal. Allowing it reached the unavailable location service, so this run obtained no coordinates. Writing still worked. Notifications were denied.
- [WebKitGTK's exception](https://webkitgtk.org/reference/webkitgtk/stable/method.NetworkSession.allow_tls_certificate_for_host.html) lives in a network session. A fresh session alone still resumed TLS in the same [network process](https://github.com/WebKit/WebKit/blob/main/Source/WebKit/UIProcess/WebsiteData/WebsiteDataStore.cpp#L302-L316). A filter limited to one port let an isolated page connect through the second port. The tab now waits for filters on existing isolated pages and other profiles, and new ones get them before loading. Another profile can be blocked from that host until the shared network process exits. With the filter on the host, neither a new nor an existing isolated page reached its HTTPS resources or secure sockets on either port. Ordinary HTTP on the site continued to work.
- After granting an exception, tern tracks its own network child by a Linux pidfd. On clearing site data, tabs release their views and popups before waiting for that handle to report exit. A missing handle or an isolated page keeping the process alive can require restarting tern. Saved exceptions are removed, the isolated pages keep their filters and browser tabs stay blocked. No process is signalled. With no used exception, clearing site data needs no such wait.
- WebKitGTK does not identify a requesting frame, so the tab declines permissions once it has seen a subframe response. Clipboard requests first appeared in 2.42.

**Other systems, from public APIs.** No new Windows or macOS runtime measurements were made here. On Windows, WebView2 supplies the requesting URI and a permission deferral. The tab disables saving the decision in the profile. [Certificate actions](https://learn.microsoft.com/en-us/microsoft-edge/webview2/reference/win32/icorewebview2_14) have their own asynchronous clear operation. Each profile has its own WebView2 data folder because certificate actions apply to a whole environment. A hidden InPrivate tab keeps its controller to preserve the session. On macOS, the [public WebKit delegate](https://github.com/WebKit/WebKit/blob/main/Source/WebKit/UIProcess/API/Cocoa/WKUIDelegate.h) supports media and adds location in macOS 27. The bundle has a [location purpose string](https://developer.apple.com/documentation/bundleresources/information-property-list/nslocationusagedescription). Whether a hardened, unsandboxed bundle also needs the location entitlement still needs a Mac.

WebKit checks [transient activation and clipboard changes](https://github.com/WebKit/WebKit/blob/main/Source/WebCore/Modules/async-clipboard/Clipboard.cpp#L118-L159) and on macOS handles [paste access itself](https://github.com/WebKit/WebKit/blob/main/Source/WebKit/UIProcess/mac/WebViewImpl.mm#L5191-L5238). There is no corresponding public permission delegate to override that decision. Which check refused the step 1 read remains unknown. The tab uses no private preference or injected clipboard bridge.

### Passkeys

The tab leaves WebAuthn to the web view. A page can check for `PublicKeyCredential` and `navigator.credentials.create` and `get` before offering a passkey. If they are missing, offer another sign-in right away. Keep that option available if a request fails or the person cancels. A [platform authenticator check](https://www.w3.org/TR/webauthn-3/#sctn-isUserVerifyingPlatformAuthenticatorAvailable) of `false` still leaves room for a phone or a security key. A [`NotAllowedError`](https://www.w3.org/TR/webauthn-3/#sctn-getAssertion) can have several causes, including cancellation.

An agent can read the page and press a site's sign-in button. Only the person can answer a system prompt. The tab has no tool to approve it, handle a PIN or retrieve a private key. After a sign-in the agent can still work with the signed-in page.

**Step 1, from the tables above.** WebView2 158 on Windows exposed the API. Creation had no answer in ten seconds, as in Edge. That alone cannot show whether a system prompt appeared. On macOS 26.7.3, WKWebView exposed the API but immediately rejected creation with `NotAllowedError`. Safari waited. WebKitGTK 2.52.6 on Linux exposed no `PublicKeyCredential`, as in GNOME Web. Step 1 did not try using a passkey.

[Apple describes WebKit handling page requests](https://developer.apple.com/documentation/authenticationservices/passkey-use-in-web-browsers) and a [managed entitlement for browser apps](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.web-browser.public-key-credential) to request credentials for arbitrary relying parties. tern's `scripts/tern.entitlements` does not include it. The cause of the refusal is unconfirmed. No change to signing or JavaScript bridge was needed to let the page see the refusal.

**Checked again for #1703.** Two runs each in the tab's `browser_probe` on a secure `http://localhost` page, using only the local provider. Both runs on each system gave the same results.

- **Linux, WebKitGTK 2.54.6 under Xvfb.** Before and after the test page change, the constructor and both methods were absent. The new registration and use rows both reported the missing API without a request. **Sign in by redirect** signed in the made-up account.
- **Windows 11, WebView2 159.0.4402.78 in an offline VM.** The constructor and both methods were present. `isUserVerifyingPlatformAuthenticatorAvailable()` returned `false`. **Sign in by redirect** worked. Neither registration nor use was requested.
- **macOS** was not measured again. A system prompt, its cancellation and a completed registration and assertion still need a person on a supporting device. The tests in `scripts/test_sign_in_site.py` use stand-ins for these answers.

#### Trying a passkey by hand

1. Use a disposable system with a test authenticator and no personal accounts or sync. Run `node scripts/sign-in-site.mjs` and open the printed HTTP address on `localhost` in the tab. Leave the system's trust settings alone. The authenticator may keep a test passkey even after clearing the tab's data.
2. Under **Questions**, try **Passkeys, as the page is told**, then **Making a passkey** for Ada. Only the person answers the system. After it says **made**, try **Using the passkey just made** in the same page. Repeat that row to request a fresh assertion. Try cancelling the system prompt as well.
3. If support is absent, a request is refused or cancelled, or no answer comes, press **Sign in by redirect**. Check **By redirect** under **Sign-ins**. This uses the site's made-up provider and requires no password.
4. **Forget the results** or leave the page to drop the credential ID. To repeat from the start, make a new test passkey. Remove test passkeys from the test authenticator when finished.

The page requests a discoverable credential with user verification. Each use has a fresh challenge and allows only the ID just returned. The page checks that an assertion came back for that ID. It does no server-side signature verification and grants no session for that result. Only the outcome goes to the measurement table. The page stops waiting after 90 seconds by hand or ten seconds under measurement. On a disposable runner, `--only passkey-support,passkey-use` includes creation and skips use if creation did not succeed. The measurement tool never answers the system prompt.

### What a closed tab and a restart leave

Cookies with an end, `localStorage`, IndexedDB and service workers are there after a closed tab and after a restart, on every system. But on macOS one run of four came back over HTTPS without the cookie, and with the rest. Why is not known, so a later step that keeps a sign-in should try this more than once. Session cookies end with a restart, as in the other browsers. On Windows they also end when the last tab closes, since WebView2 ends with it. *Measured.*

### How the tab names itself

As the system's usual browser: Safari on macOS, GNOME Web on Linux and Edge on Windows. *Measured.* Google opened its sign-in page in each and refused none of them there.
