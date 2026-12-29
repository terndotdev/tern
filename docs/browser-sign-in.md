# CORS, cookies and sign-ins in the browser tab

What tern's browser tab does with CORS, cookies, sign-ins, storage and questions, beside the browsers a person has. The tab uses each system's own web view, WebKit on macOS (`WKWebView`) and Linux (WebKitGTK) and Chromium on Windows (WebView2), so the same page can behave differently. The plan to close the gaps is #1695, and this is its first step (#1696). It changes nothing in the app.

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

`scripts/measure-sign-ins.mjs` does every case in the tab and in other browsers, and prints the table below. It works the tab through the example `browser_probe` of `tern-preview-view`, which opens the tab of the app, not a bare web view, since what tern sets on it changes what happens.

```sh
scripts/cargo-slot cargo build -p tern-preview-view --example browser_probe --locked
node scripts/measure-sign-ins.mjs --probe target/debug/examples/browser_probe
```

- **On a person's computer** it measures the tab alone, and only on macOS: its window never shows, its pages store nothing, and it asks for nothing. WebKit and AppKit leave a list of rules and a settings file of their own in `~/Library` under the name `browser_probe`, as for any program, with nothing of the pages in them. The rest is not measured: what is there after a restart, the questions, and other browsers.
- **On a computer to throw away,** such as a CI runner, which sets `CI`, or with `--disposable`, it measures all of it. WebKit on macOS keeps what pages store in the real `~/Library` whatever `HOME` says, the questions show on the screen, and Safari has one profile, the person's.
- **What a runner needs:** on Linux the libraries of `scripts/ci-gpui-packages.sh`, a desktop such as Xvfb with a window manager and a D-Bus session, Vulkan (`mesa-vulkan-drivers`), TLS for WebKitGTK (`glib-networking`), and user namespaces for WebKitGTK's sandbox, which Ubuntu 24.04 holds back (`kernel.apparmor_restrict_unprivileged_userns=0`). For GNOME Web, `epiphany-browser` and `webkit2gtk-driver`. On macOS `sudo safaridriver --enable`. GitHub's images have Chrome and Edge with their drivers.
- **Other browsers:** `--browsers chrome,edge,safari,gnome-web`, each through its WebDriver, which has to be installed. Safari and GNOME Web run apart from their usual selves under WebDriver, so what needs no press is measured in the browser as a person starts it, over HTTP. Over HTTPS there is only WebDriver to let the certificate through.
- **HTTPS in the tab:** tern has no way past a certificate it does not trust, so the probe lets the site's own through by itself, once it saw that tern refuses it. A camera and a microphone are made up as well where the engine can.
- **`--only`** takes the cases to try, by their ids, as a later step does before and after its change. `--json` keeps the results, and `--table` makes one table of several such files. A cell where runs differ says each.
- **A press** in the tab is made as an agent makes it (`preview_act`). Where a browser does not count it as a person's, the result's `detail` in the JSON says so.

No CI job runs this. It takes a few minutes for each browser, and what it finds changes with the engine rather than with tern.

## Results

<!-- Made by `scripts/measure-sign-ins.mjs --table`. Replace it whole. -->

Only the tab on macOS is measured so far, on a Mac, where it stores nothing. Linux, Windows and the browsers beside the tab are measured on CI runners next.

| | tern, macOS |
| --- | --- |
| **HTTPS** | |
| A page whose certificate is its own | ✗ refused |
| **CORS** | |
| An API on another port of `localhost` | ✓ read |
| An API on `127.0.0.1` | ✓ read |
| An API on an address of the local network | – not tried: the site was given no such address |
| An API on `http://localhost`, from an HTTPS page | ✗ refused |
| A request that needs a preflight | ✓ read |
| A request with `credentials: "include"` | ✓ read |
| An API that does not allow the page | ✓ refused |
| **Cookies** | |
| Set and read by the page's own site | ✓ unmarked, Lax, Strict, None, Partitioned |
| The same, read on another port of `localhost` | ✓ unmarked, Lax, Strict, None, Partitioned |
| Set and read by another site, open as the page | ✓ unmarked, Lax, Strict, None, Partitioned |
| That site's, sent with a request to it | ✗ none |
| That site's, sent with an `<iframe>` of it | ✗ none |
| Set by another site's answer to a request | ✗ Partitioned |
| Set by another site in an `<iframe>` | ✗ Partitioned |
| **Sign-ins** | |
| By redirect | ✓ signed in, with the app's unmarked, Lax, None, Partitioned back |
| By redirect, with form POSTs | ✓ signed in, with the app's unmarked, None, Partitioned back |
| In a window that answers with `postMessage` | ✗ opened in the tab itself, so the page that asked is gone |
| The same, with form POSTs | ✗ nothing came back, with the tab at about:blank |
| In a window that closes itself | ✗ opened in the tab itself, so the page that asked is gone |
| The same, with form POSTs | ✗ nothing came back, with the tab at about:blank |
| In an `<iframe>` | ✗ answered, but none of its own cookies came, so it does not know the person |
| The same, with form POSTs | ✗ answered, but none of its own cookies came, so it does not know the person |
| A link with `target="_blank"` | ✗ opened in the tab itself, so the page that asked is gone |
| A window nobody pressed for | ✗ opened in the tab itself, so the page that asked is gone |
| **Kept** | |
| Stored by the page | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after a reload | ✓ cookie, session cookie, localStorage, IndexedDB, service worker |
| There after the tab was closed | – not measured |
| There after a restart | – not measured |
| **Questions** | |
| Location | – not measured |
| Camera | – not measured |
| Microphone | – not measured |
| Writing the clipboard | – not measured |
| Reading the clipboard | – not measured |
| Notifications | – not measured |
| Passkeys, as the page is told | – there, but this computer has none of its own |
| Making a passkey | – not measured |
| **Names itself** | |
| User agent | – Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3.1 Safari/605.1.15 |
| Google's sign-in page | – not measured |

| Measured | System | Version | Runs |
| --- | --- | --- | --- |
| tern | macOS 27.3.1 | WebKit 22626.1.17.11.7 | 2, 2026-12-29 |

The names under Cookies are the cookies' `SameSite`: `unmarked` has none, `None` has `Secure` with it, and `Partitioned` is a `None` that also says so.

## What makes the difference

Each difference is the engine's own, or something tern can change with the API named. *Measured* is what the table shows, *read* is what the code or the engine's documentation says, and *supposed* is neither.

| What | Whose | What changes it |
| --- | --- | --- |
| A page's window opens in the tab itself, and a tab's link too | tern, on every system. *Measured* on macOS, *read* on the others | macOS: `webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:` gives back a web view made with the configuration it is handed. Linux: WebKitGTK's `create` signal gives back a view made with `related-view`. Windows: `NewWindowRequested`, as `NewWindowResponse::Create` in wry. With a macOS tab patched to do so for a trial, all four window sign-ins of the table and the link worked over HTTP |
| The same with form POSTs leaves an empty tab | tern. *Measured* on macOS: the page opens an empty window and sends its form there, so the tab goes to `about:blank` and the form nowhere | The same |
| A window opens that nobody pressed for | tern. *Measured* on macOS. *Read* for Windows, where `NewWindowRequested` comes for those too | macOS: `WKPreferences.javaScriptCanOpenWindowsAutomatically`. Linux: `javascript-can-open-windows-automatically`. Windows: `IsUserInitiated` of the request, which wry does not hand on |
| Cookies of another site stay behind, with a request to it and in an `<iframe>` of it, on `localhost` as anywhere | WebKit, whose tracking prevention holds them all back by default ([WebKit](https://webkit.org/tracking-prevention/)). *Measured* on macOS | macOS: no public API for one web view. *Read* in the macOS 27.3 SDK, whose only setting, `WKHTTPCookieStore.setCookiePolicy`, takes all cookies or none and starts with all. The `Info.plist` key `NSCrossWebsiteTrackingUsageDescription` is for a switch in the system's settings, which a Mac [did not show](https://bugs.webkit.org/show_bug.cgi?id=220190) in 2020. Whether one does now is not known. Linux: `webkit_cookie_manager_set_accept_policy` and `webkit_network_session_set_itp_enabled`. Windows: `PreferredTrackingPreventionLevel` of the profile |
| A `Partitioned` cookie of another site does come back, to the same page's site alone | WebKit. *Measured* on macOS | Nothing in tern: a server can set its cookies so |
| `Secure` cookies work on `http://localhost` | WebKit. *Measured* on macOS | Nothing to change |
| An HTTPS page cannot call `http://localhost` | WebKit, which takes it for mixed content. *Measured* on macOS. Chromium is *supposed* to let it | No public API is known |
| A certificate of its own is refused with no way on | tern. *Measured* on macOS, *read* on the others | macOS: `webView:didReceiveAuthenticationChallenge:completionHandler:`, whose challenge is a stand-in of WebKit's that `msg_send!` refuses in a debug build (`examples/browser_probe/engine.rs`). Linux: `webkit_network_session_allow_tls_certificate_for_host`. Windows: `ServerCertificateErrorDetected` |
| Location, clipboard, camera and microphone | tern on Linux and Windows, which refuse each (`permission-request`, `PermissionRequested`). *Read* | On macOS tern answers none, so WebKit decides. Camera and microphone: `webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:`. Location: `webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:`, from macOS 27 on |
| Passkeys are there, but this computer has none of its own | WebKit in an app without Apple's entitlement for browsers. *Measured* on macOS that a page is told so, *supposed* that the entitlement is why | `com.apple.developer.web-browser.public-key-credential`, which Apple gives on request |
